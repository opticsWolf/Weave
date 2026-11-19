# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

UndoManager — Command-pattern undo/redo with compute-fence tracking.

Waits for the canvas eval fence to settle before closing macros or
finishing a restore.  Fence wakeup is event-driven (canvas
``eval_fence_idle`` / per-node ``compute_finished``) with a 250ms
slow-poll safety net, a post-restore quiescence period, and a circuit
breaker (~120s) that resets a stuck or oscillating fence so a single
leak cannot cascade into every subsequent undo/redo operation.
"""

from __future__ import annotations

import os
from collections import deque
from typing import Any, Callable, Dict, List, Optional, Tuple, Set

from PySide6.QtCore import QTimer
from PySide6.QtWidgets import QGraphicsItem

from weave.canvas.undo_commands import (
    UndoCommand, WidgetValueCommand, CompoundCommand,
    AddNodeCommand, RemoveNodesCommand, get_node_uid,
)
from weave.logger import get_logger

log = get_logger("UndoManager")

_DEBUG = os.environ.get("WEAVE_UNDO_DEBUG", "0") == "1"

if _DEBUG:
    # Debug lines carry non-ASCII ("\u2192" arrows); on Windows a redirected
    # stdout is encoded with the locale codec (cp1252), where a raw print()
    # raises UnicodeEncodeError and — because _dbg runs inside the undo
    # push path — would fail every node spawn.  Escaped output keeps the
    # debug stream alive without ever breaking the program.
    try:
        import sys as _sys
        _stream = _sys.stdout
        if _stream is not None and _stream.encoding.lower().replace("-", "") != "utf8":
            _stream.reconfigure(errors="backslashreplace")
    except (AttributeError, ValueError, OSError):
        pass  # non-reconfigurable stream — log.debug below still records it


def default_registry_map() -> Dict[str, type]:
    """Return ``{class_name: cls}`` for node re-instantiation by undo
    commands, sourced from the global ``NODE_REGISTRY``."""
    try:
        from weave.registry import NODE_REGISTRY
        return {cls.__name__: cls for cls in NODE_REGISTRY.get_all_nodes()}
    except ImportError:
        return {}

# Slow-poll fallback interval used when waiting for the canvas eval_fence to
# drop. Event-driven wakeups (Option A: canvas.eval_fence_idle, Option B:
# node.compute_finished) are the primary signal — this poll only exists as
# a safety net for cases where neither signal fires (e.g. fence leak,
# external fence manipulation, canvas without the signal defined).
_FENCE_WAIT_INTERVAL_MS = 500

def _dbg(msg: str) -> None:
    if not _DEBUG:
        return
    print(f"[UndoManager] {msg}", flush=True)
    log.debug(msg)


# Graceful degradation for shiboken6, as in ``panel/node_binding_mixin``.
try:
    from shiboken6 import isValid as _cpp_is_valid
except ImportError:                         # pragma: no cover - PySide always has it
    def _cpp_is_valid(obj) -> bool:
        return True


class UndoManager:
    """Command-stack undo/redo with compute-fence-based macro support."""

    def __init__(
        self,
        canvas,
        get_registry_map: Callable[[], Dict[str, type]],
        max_steps: int = 100,
        merge_window_ms: int = 600,
    ) -> None:
        self._canvas = canvas
        self._get_registry_map = get_registry_map

        self._undo_stack: deque[UndoCommand] = deque(maxlen=max_steps)
        self._redo_stack: deque[UndoCommand] = deque(maxlen=max_steps)
        self._restoring: bool = False

        self._merge_open: bool = False
        # The (node, port) whose coalescing run the top entry holds, while
        # the run is unbroken.  Undo, redo, save and any other entry end it.
        self._coalesce_key: Optional[Tuple[str, str]] = None

        self._merge_window_ms = merge_window_ms
        self._merge_timer = QTimer()
        self._merge_timer.setSingleShot(True)
        self._merge_timer.timeout.connect(self._close_merge_window)

        self._connected_cores: Dict[int, Tuple[Any, Any]] = {}
        self._port_slots: Dict[int, Tuple[Any, Any, Any]] = {}
        # id(node) -> (wc, registered slot, unregistered slot): baselines for
        # widgets a node registers after it was wired (dynamic controls).
        self._registration_slots: Dict[int, Tuple[Any, Any, Any]] = {}

        self._active_node_uuids: Set[str] = set()
        self._widget_baselines: Dict[Tuple[str, str], Any] = {}

        self._in_macro: bool = False
        self._macro_label: str = ""
        self._macro_stack: List[UndoCommand] = []
        self._macro_check_scheduled: bool = False
        self._macro_stability_counter: int = 0
        self._last_macro_size: int = 0

        self._restore_check_scheduled: bool = False

        # ── the derived dirty flag (HOT_RELOAD_PLAN §3.12) ────────────────
        # Weave had no modified/unsaved tracking at all, and every part of
        # session snapshots depends on knowing whether the session differs
        # from what is on disk.  It is *derived* rather than maintained by
        # hand: push() is the single funnel every graph mutation passes
        # through, so a revision counter moved by commit/undo/redo and a
        # remembered clean revision answer the question exactly — including
        # the part a boolean flag always gets wrong, that undoing back to
        # the saved state is clean again.
        self._revision: int = 0
        self._clean_revision: Optional[int] = 0
        # Up on every change of content, never back (see ``generation``).
        self._generation: int = 0
        self._change_listeners: List[Callable[["UndoManager"], None]] = []

        self._quiescence_pending: bool = False
        # Structural commands pushed during a restore window; replayed
        # once quiescence exits (see push()).
        self._deferred_pushes: List[UndoCommand] = []
        self._pending_widget_signals: int = 0

        # BOUNDED FENCE WAIT: the fence being >0 usually means a worker
        # is legitimately computing — possibly one this undo/redo did
        # not even touch (e.g. an LLM node mid-generation).  We wait a
        # short budget (~10s: 20 retries × 500ms) for cascades from the
        # restore itself to settle, then finalize anyway with a warning
        # instead of stalling the undo pipeline (and dropping user
        # input) for the worker's whole runtime.  The fence is NEVER
        # force-reset here — it is owned by whoever acquired it.
        self._restore_retry_count: int = 0
        self._max_fence_retries: int = 20
        self._macro_fence_retry_count: int = 0

        # Event-driven fence wakeup (Options A + B).
        # _fence_wakeup_pending dedupes the case where many nodes finish
        # compute simultaneously — we only schedule one wakeup per pending
        # check, no matter how many signals fire.
        self._fence_wakeup_pending: bool = False
        self._compute_finished_slots: Dict[int, Tuple[Any, Callable]] = {}

        if hasattr(canvas, 'node_added'):
            canvas.node_added.connect(self._on_node_added)
        if hasattr(canvas, 'node_removed'):
            canvas.node_removed.connect(self._on_node_removed)

        # Option A: subscribe to canvas-level fence-idle signal if defined.
        # The signal mirrors EvaluationContext.idle: emitted whenever the
        # canvas eval fence returns to 0. Graceful no-op
        # if the canvas class doesn't declare the signal.
        idle_sig = getattr(canvas, 'eval_fence_idle', None)
        if idle_sig is not None:
            try:
                idle_sig.connect(self._on_fence_idle)
                _dbg("connected to canvas.eval_fence_idle (Option A)")
            except (RuntimeError, TypeError):
                pass

    def _eval_fence(self) -> int:
        """Read the scene-level pending-evaluation counter."""
        from weave.evalcontext import get_eval_context
        ctx = get_eval_context(self._canvas)
        return ctx.count if ctx is not None else 0

    # ── Event-driven fence wakeup (Options A + B) ─────────────────────
    #
    # Polling at _FENCE_WAIT_INTERVAL_MS is only a fallback. The common
    # case is woken by these slots: canvas eval_fence_idle (A) or per-node
    # compute_finished (B). Both route through _request_fence_wakeup,
    # which is intentionally minimal (no synchronous fence work) so it
    # adds zero latency to the emitting path.

    def _on_fence_idle(self) -> None:
        """Slot for canvas.eval_fence_idle — fence just hit 0."""
        _dbg("event: canvas.eval_fence_idle fired")
        self._request_fence_wakeup()

    def _on_compute_finished(self) -> None:
        """Slot for node.compute_finished — a worker just released its fence."""
        _dbg("event: node.compute_finished fired")
        self._request_fence_wakeup()

    def _request_fence_wakeup(self) -> None:
        """Queue an immediate fence re-check if one is currently pending.

        Lightweight by design: no fence read, no work — just sets a flag
        and posts a 0ms timer. Multiple simultaneous emissions (e.g. 100
        nodes finishing at once) dedupe to a single scheduled wakeup via
        _fence_wakeup_pending.
        """
        if self._fence_wakeup_pending:
            return
        if not (self._macro_check_scheduled or self._restore_check_scheduled):
            # Nothing waiting on the fence — nothing to wake up.
            return
        self._fence_wakeup_pending = True
        QTimer.singleShot(0, self._do_fence_wakeup)

    def _canvas_alive(self) -> bool:
        """False once the scene's C++ half has been destroyed.

        Every deferred callback below is a bare ``QTimer.singleShot``
        bound to a method of this object, so it survives the scene it
        was scheduled for and fires afterwards regardless.  Touching the
        canvas then raises out of a timer callback — which, if the
        collector happens to be running, is a fatal error rather than an
        exception.  A window closed while a restore was still settling
        is enough to reach it.
        """
        canvas = self._canvas
        return canvas is not None and _cpp_is_valid(canvas)

    def _do_fence_wakeup(self) -> None:
        """Run any pending fence checks now that an event indicated progress.

        The pending 250ms slow-poll timers will still fire later, but the
        _in_macro / _restoring guards at the top of each check method
        make those redundant invocations safe no-ops. The check methods
        also reset their own *_check_scheduled flags at entry, so we do
        not need to clear them here.
        """
        self._fence_wakeup_pending = False
        if not self._canvas_alive():
            return
        if self._in_macro and self._macro_check_scheduled:
            self._try_close_macro()
        if self._restoring and self._restore_check_scheduled:
            self._try_finish_restore()

    @property
    def next_undo_description(self) -> str:
        """User-friendly description of the next action to be undone."""
        return self._undo_stack[-1].description if self._undo_stack else ""

    @property
    def next_redo_description(self) -> str:
        """User-friendly description of the next action to be redone."""
        return self._redo_stack[-1].description if self._redo_stack else ""

    def push(self, cmd: UndoCommand) -> None:
        """Record a command. Auto-opens a macro to capture cascades."""
        if self._restoring or self._quiescence_pending:
            # WidgetValueCommands arriving here are restore-triggered
            # signal cascades — dropping them is the point of the guard.
            # Structural commands (node/connection add & remove, moves)
            # are genuine user actions that happen to land inside a
            # restore window — e.g. deleting a node while a previous
            # undo still waits on a running compute's fence.  Dropping
            # those loses the action from history (the classic symptom:
            # a deleted running node that undo can't bring back), so
            # they are deferred and replayed after quiescence exits.
            if isinstance(cmd, WidgetValueCommand):
                _dbg(f"push BLOCKED (restore/quiescence): {cmd.description}")
                return
            _dbg(f"push DEFERRED (restore/quiescence): {cmd.description}")
            self._deferred_pushes.append(cmd)
            return

        prev_undo_len = len(self._undo_stack)

        _dbg(f"push: {cmd.description}  macro={self._in_macro}  "
             f"fence={self._eval_fence()}")

        if self._merge_open and self._undo_stack:
            top = self._undo_stack[-1]
            if top.try_merge(cmd):
                _dbg(f"  → merged into: {top.description}")
                self._restart_merge_window()
                if isinstance(cmd, WidgetValueCommand):
                    key = (cmd.node_uuid, cmd.port_name)
                    self._widget_baselines[key] = cmd.new_value
                self._invalidate_clean_on_merge()
                return

        if not self._in_macro:
            self._begin_auto_macro(f"Auto: {cmd.description}")

        self._macro_stack.append(cmd)
        _dbg(f"  → macro stack (depth={len(self._macro_stack)})")

        self._macro_stability_counter = 0
        self._schedule_macro_check()

        if (len(self._undo_stack) == self._undo_stack.maxlen and
            prev_undo_len == self._undo_stack.maxlen and
            len(self._widget_baselines) > len(self._connected_cores) * 2):
            _dbg("  → undo stack full, triggering baseline GC")
            self._gc_widget_baselines()

    def begin_macro(self, label: str = "") -> None:
        """Open an explicit macro. Ignored if one is already open."""
        if self._in_macro:
            _dbg(f"begin_macro IGNORED (already open): '{label}'")
            return
        self._close_merge_window()
        self._in_macro = True
        self._macro_label = label
        self._macro_stack = []
        self._macro_check_scheduled = False
        self._macro_stability_counter = 0
        self._macro_fence_retry_count = 0
        _dbg(f"begin_macro: '{label}'")

    def end_macro(self) -> None:
        """Signal that the explicit macro body is done."""
        if not self._in_macro:
            return
        _dbg(f"end_macro: scheduling check for '{self._macro_label}'")
        self._schedule_macro_check()

    def _begin_auto_macro(self, label: str) -> None:
        """Open a macro automatically from push()."""
        if self._in_macro:
            return
        self._close_merge_window()
        self._in_macro = True
        self._macro_label = label
        self._macro_stack = []
        self._macro_check_scheduled = False
        self._macro_stability_counter = 0
        self._macro_fence_retry_count = 0
        _dbg(f"auto_macro OPEN: '{label}'")

    def _schedule_macro_check(self) -> None:
        """Schedule a fence+stability check on the next tick."""
        if not self._macro_check_scheduled:
            self._macro_check_scheduled = True
            QTimer.singleShot(0, self._try_close_macro)

    def _try_close_macro(self) -> None:
        """Close the macro when fence==0 and stable for 2 consecutive ticks."""
        self._macro_check_scheduled = False
        if not self._canvas_alive():
            return
        if not self._in_macro:
            return

        fence = self._eval_fence()
        size = len(self._macro_stack)

        _dbg(f"_try_close_macro: fence={fence}, size={size}, "
             f"stability={self._macro_stability_counter}")

        if fence > 0:
            self._macro_stability_counter = 0
            self._macro_fence_retry_count += 1
            if self._macro_fence_retry_count > self._max_fence_retries:
                waited_s = (self._macro_fence_retry_count
                            * _FENCE_WAIT_INTERVAL_MS / 1000.0)
                log.warning(
                    f"UndoManager: fence still {fence} after ~{waited_s:.0f}s "
                    f"while closing macro '{self._macro_label}' — a "
                    f"long-running compute is in flight. Closing the macro "
                    f"without waiting for it."
                )
                self._audit_fence_holders(fence, "_try_close_macro")
                self._macro_fence_retry_count = 0
                self._finalize_macro()
                return
            _dbg(f"  → fence > 0, rescheduling in {_FENCE_WAIT_INTERVAL_MS}ms")
            # Slow-poll fallback. Event-driven wakeup via compute_finished /
            # eval_fence_idle will fire the check sooner if it can.
            self._macro_check_scheduled = True
            QTimer.singleShot(_FENCE_WAIT_INTERVAL_MS, self._try_close_macro)
            return

        self._macro_fence_retry_count = 0
        self._macro_stability_counter += 1

        if self._macro_stability_counter < 2:
            _dbg(f"  → fence=0, stability={self._macro_stability_counter}, need 2")
            self._schedule_macro_check()
            return

        if size > self._last_macro_size:
            self._last_macro_size = size
            self._macro_stability_counter = 0
            _dbg("  → macro grew, resetting stability")
            self._schedule_macro_check()
            return

        _dbg("  → stable for 2 ticks, finalizing")
        self._finalize_macro()

    def _finalize_macro(self) -> None:
        """Wrap collected commands into CompoundCommand and push."""
        self._in_macro = False
        self._macro_check_scheduled = False
        self._macro_stability_counter = 0
        self._macro_fence_retry_count = 0
        self._last_macro_size = 0

        children = self._macro_stack
        self._macro_stack = []
        label = self._macro_label
        self._macro_label = ""

        if not children:
            _dbg("_finalize_macro: empty")
            return

        if len(children) == 1:
            cmd = children[0]
            _dbg(f"_finalize_macro: unwrapped → {cmd.description}")
        else:
            cmd = CompoundCommand(children, label)
            _dbg(f"_finalize_macro: Compound({len(children)}) '{label}' "
                 f"→ {[c.description for c in children]}")

        if self._try_coalesce(cmd):
            return

        if self._merge_open and self._undo_stack:
            top = self._undo_stack[-1]
            if top.try_merge(cmd):
                _dbg(f"  → merged into: {top.description}")
                self._restart_merge_window()
                self._invalidate_clean_on_merge()
                return

        # The clean state sat in the redo branch this push discards: no
        # undo or redo reaches it any more.
        if (self._redo_stack and self._clean_revision is not None
                and self._clean_revision > self._revision):
            self._clean_revision = None
        self._redo_stack.clear()
        was_full = len(self._undo_stack) == self._undo_stack.maxlen
        self._undo_stack.append(cmd)
        self._coalesce_key = self._coalesce_lead(cmd)
        self._commit_revision(dropped_oldest=was_full)
        _dbg(f"  → undo stack (depth={len(self._undo_stack)}/{self._undo_stack.maxlen})")

        # A coalescing port merges by its own rule; the time window would
        # fold in a change the rule wants kept apart.
        if isinstance(cmd, WidgetValueCommand) and not cmd.coalesce:
            self._open_merge_window()

    @staticmethod
    def _coalesce_lead(cmd: UndoCommand) -> Optional[Tuple[str, str]]:
        """The (node, port) of a coalescing change *cmd* leads with, if any.

        An entry leads with the change that opened its macro -- the user's
        action; whatever follows in the same macro is its cascade.
        """
        lead = cmd
        if isinstance(cmd, CompoundCommand):
            lead = cmd.children[0] if cmd.children else None
        if isinstance(lead, WidgetValueCommand) and lead.coalesce:
            return (lead.node_uuid, lead.port_name)
        return None

    @staticmethod
    def _continues_run(cmd: UndoCommand) -> bool:
        """Ask the binding's rule whether *cmd*'s lead change joins the run.

        The rule sees the value the run had reached and the new one.  A
        rule that raises is read as "no": a spare undo step beats a lost one.
        """
        lead = cmd.children[0] if isinstance(cmd, CompoundCommand) else cmd
        rule = lead.coalesce
        if not callable(rule):
            return True
        try:
            return bool(rule(lead.old_value, lead.new_value))
        except Exception as e:
            log.warning(f"coalesce_undo rule for '{lead.port_name}' "
                        f"raised {e!r}; starting a new undo entry")
            return False

    def _try_coalesce(self, cmd: UndoCommand) -> bool:
        """Fold *cmd* into the top entry if both belong to one unbroken run.

        No time window: a run of selection clicks is one step of history
        however slowly it is browsed.  Two bare changes merge as a slider
        drag does; otherwise the top becomes a compound of both, whose
        reverse-order undo still lands on the value before the run.
        """
        key = self._coalesce_lead(cmd)
        if key is None or key != self._coalesce_key or not self._undo_stack:
            return False
        top = self._undo_stack[-1]
        if self._coalesce_lead(top) != key:
            return False
        if not self._continues_run(cmd):
            return False

        if (isinstance(top, WidgetValueCommand)
                and isinstance(cmd, WidgetValueCommand)):
            top.mergeWith(cmd)
        else:
            def _parts(c):
                return c.children if isinstance(c, CompoundCommand) else [c]
            self._undo_stack[-1] = CompoundCommand(
                _parts(top) + _parts(cmd), top.description)
        _dbg(f"  → coalesced into: {top.description}")
        self._invalidate_clean_on_merge()
        return True

    def _force_close_macro(self) -> None:
        """Immediately finalize any open macro."""
        if self._in_macro:
            _dbg("_force_close_macro")
            self._finalize_macro()

    def undo(self) -> bool:
        self._close_merge_window()
        self._coalesce_key = None
        self._force_close_macro()

        if not self._undo_stack:
            _dbg("undo: nothing")
            return False

        cmd = self._undo_stack.pop()
        self._restoring = True
        self._restore_check_scheduled = False
        self._quiescence_pending = False
        self._restore_retry_count = 0  # Reset retry counter
        _dbg(f"undo START: {cmd.description}")

        self._refresh_baselines_for_command(cmd)

        try:
            cmd.undo(self._canvas)
            self._redo_stack.append(cmd)
            self._revision -= 1
            self._generation += 1
            self._notify_change()
            _dbg(f"undo OK: {cmd.description}")
            return True
        except Exception as e:
            log.error(f"Undo failed: {e}")
            _dbg(f"undo FAILED: {e}")
            return False
        finally:
            self._schedule_restore_check(
                wait_for_fence=getattr(cmd, "affects_dataflow", True))

    def redo(self) -> bool:
        self._close_merge_window()
        self._coalesce_key = None
        self._force_close_macro()

        if not self._redo_stack:
            _dbg("redo: nothing")
            return False

        cmd = self._redo_stack.pop()
        self._restoring = True
        self._restore_check_scheduled = False
        self._quiescence_pending = False
        self._restore_retry_count = 0  # Reset retry counter
        _dbg(f"redo START: {cmd.description}")

        self._refresh_baselines_for_command(cmd)

        try:
            cmd.redo(self._canvas)
            self._undo_stack.append(cmd)
            self._revision += 1
            self._generation += 1
            self._notify_change()
            _dbg(f"redo OK: {cmd.description}")
            return True
        except Exception as e:
            log.error(f"Redo failed: {e}")
            _dbg(f"redo FAILED: {e}")
            return False
        finally:
            self._schedule_restore_check(
                wait_for_fence=getattr(cmd, "affects_dataflow", True))

    def _schedule_restore_check(self, wait_for_fence: bool = True) -> None:
        """Schedule a fence check for restore completion.

        Pure UI commands (``affects_dataflow = False``) skip the fence
        wait entirely: their undo/redo cannot start a compute, so an
        unrelated in-flight worker holding the fence must not stall
        them (or drop the user's next inputs behind ``_restoring``).

        Note: the retry counter is reset by undo()/redo() at restore start
        (once per restore operation). It must NOT be reset here — it must
        accumulate across reschedules so the wait budget covers fence
        oscillation (0 → >0 → 0 → ...), not just a stuck-high fence.
        """
        if self._restore_check_scheduled:
            return
        self._restore_check_scheduled = True
        if wait_for_fence:
            QTimer.singleShot(0, self._try_finish_restore)
        else:
            QTimer.singleShot(0, self._finish_restore_ui_only)

    def _finish_restore_ui_only(self) -> None:
        """Finalize a UI-only restore without consulting the fence."""
        self._restore_check_scheduled = False
        if not self._canvas_alive():
            return
        if not self._restoring:
            return
        _dbg("restore finish: UI-only command, skipping fence wait")
        self._enter_quiescence()

    def _audit_fence_holders(self, fence: int, where: str) -> None:
        """Check whether any live node actually accounts for the fence count.

        Every node fence token is a ``FenceHold`` attributed to its node
        (``BaseControlNode._hold_eval_fence``; ``_fence_token`` counts them,
        and removing a node releases them). So if the context reports a
        positive count but **no node in the scene holds a token**, the
        tokens are provably leaked — and without repair every future
        restore degrades to a breaker timeout (~10 s each) during which
        user widget edits are silently dropped. Repair via
        ``force_reset`` (logs at error level so the leak stays visible).
        """
        from weave.evalcontext import get_eval_context
        try:
            ctx = get_eval_context(self._canvas)
        except Exception:
            return
        if ctx is None or ctx.count <= 0:
            return

        held = 0
        holders = []
        for item in self._canvas.items():
            tok = getattr(item, '_fence_token', 0)
            if tok:
                held += tok
                holders.append(f"{type(item).__name__}(x{tok})")

        if held == 0:
            ctx.force_reset(f"{where}: {fence} token(s) with no live holder")
        else:
            log.warning(
                f"UndoManager: fence={fence} legitimately held by "
                f"{ctx.describe_holders()} — waiting out a live compute.")

    def _trip_fence_circuit_breaker(self, fence: int, where: str) -> bool:
        """Increment retry counter; if the wait budget is exhausted,
        finalize the restore without waiting further.

        Returns True if the budget tripped (caller MUST return
        immediately).  Returns False to continue the normal wait path.

        The fence is deliberately NOT reset: a fence > 0 here almost
        always belongs to a legitimately running worker (long compute,
        possibly unrelated to this undo).  Its results will land
        through the normal evaluation path after quiescence — the same
        thing that happens when a compute finishes during ordinary
        editing.  A genuine fence leak stays visible through this
        warning recurring on every restore plus EvaluationContext's
        own imbalance warnings.
        """
        self._restore_retry_count += 1
        if self._restore_retry_count > self._max_fence_retries:
            waited_s = self._restore_retry_count * _FENCE_WAIT_INTERVAL_MS / 1000.0
            log.warning(
                f"UndoManager: fence still {fence} after ~{waited_s:.0f}s "
                f"in {where} — a long-running compute is in flight. "
                f"Finalizing restore without waiting for it."
            )
            self._audit_fence_holders(fence, where)
            self._restore_retry_count = 0
            self._enter_quiescence()
            return True
        return False

    def _try_finish_restore(self) -> None:
        """Clear _restoring when fence==0 + 1 stable tick."""
        self._restore_check_scheduled = False
        if not self._canvas_alive():
            return
        if not self._restoring:
            return

        fence = self._eval_fence()
        _dbg(f"_try_finish_restore: fence={fence}, "
             f"retry={self._restore_retry_count}")

        if fence > 0:
            if self._trip_fence_circuit_breaker(fence, "_try_finish_restore"):
                return
            _dbg(f"  → fence > 0, rescheduling in {_FENCE_WAIT_INTERVAL_MS}ms "
                 f"(retry {self._restore_retry_count})")
            # Slow-poll fallback. compute_finished / eval_fence_idle will
            # wake us sooner if the fence drops naturally.
            self._restore_check_scheduled = True
            QTimer.singleShot(_FENCE_WAIT_INTERVAL_MS, self._try_finish_restore)
            return

        # Fence is 0 — one more tick for deferred widget updates.
        # NOTE: do NOT reset _restore_retry_count here — the breaker must
        # accumulate ticks across the full restore so fence oscillation
        # (0 → >0 → 0 → ...) can also be detected.
        _dbg("  → fence=0, one more check")
        self._restore_check_scheduled = True
        QTimer.singleShot(0, self._restore_final_check)

    def _restore_final_check(self) -> None:
        """Second check: if fence still 0, clear restore."""
        self._restore_check_scheduled = False
        if not self._canvas_alive():
            return
        if not self._restoring:
            return

        fence = self._eval_fence()
        _dbg(f"_restore_final_check: fence={fence}, "
             f"retry={self._restore_retry_count}")

        if fence > 0:
            if self._trip_fence_circuit_breaker(fence, "_restore_final_check"):
                return
            _dbg(f"  → fence > 0 again, rescheduling in {_FENCE_WAIT_INTERVAL_MS}ms")
            # Oscillation case: fence dropped, we scheduled this final
            # check, but fence came back up. Slow-poll until it settles.
            # Event-driven wakeup will pre-empt this if compute completes.
            self._restore_check_scheduled = True
            QTimer.singleShot(_FENCE_WAIT_INTERVAL_MS, self._try_finish_restore)
            return

        self._enter_quiescence()

    def _enter_quiescence(self) -> None:
        """Enter a quiescence period after restore to let signals settle."""
        self._quiescence_pending = True
        _dbg("_enter_quiescence: entering quiescence period")
        QTimer.singleShot(0, self._exit_quiescence)

    def _exit_quiescence(self) -> None:
        """Exit quiescence and finalize the restore operation.

        Re-wires any nodes that were restored while ``_restoring``
        was True.  ``_on_node_added`` skips wiring during restore to
        avoid capturing transient signal emissions as undo commands.
        Once the restore is complete we must reconnect the WidgetCore
        ``value_changed`` slots so future edits are tracked again.
        """
        self._quiescence_pending = False
        self._restoring = False
        if not self._canvas_alive():
            return
        self._restore_retry_count = 0  # Reset for next time

        # Re-wire nodes that appeared during the restore phase.
        # _on_node_added() bailed out for these because _restoring was
        # True, so their WidgetCore.value_changed is not connected yet.
        self.wire_existing_nodes()

        self.snapshot_widget_baselines()
        _dbg("_exit_quiescence: _restoring=False, nodes re-wired, "
             "baselines refreshed, quiescence ended")

        # Replay structural commands that arrived during the restore
        # window (e.g. the user deleted a node while a previous undo
        # was still waiting on a running compute's fence).
        if self._deferred_pushes:
            deferred = self._deferred_pushes
            self._deferred_pushes = []
            _dbg(f"replaying {len(deferred)} deferred push(es)")
            for cmd in deferred:
                self.push(cmd)

    @property
    def can_undo(self) -> bool:
        return bool(self._undo_stack)

    # ── the dirty flag ────────────────────────────────────────────────────

    @property
    def is_dirty(self) -> bool:
        """Whether the session differs from the last save or open."""
        return (self._clean_revision is None
                or self._revision != self._clean_revision)

    @property
    def revision(self) -> int:
        """How many committed commands deep the session currently is."""
        return self._revision

    @property
    def generation(self) -> int:
        """Up on every change of content -- a commit, a merge, an undo, a
        redo -- and never back, not even across a clear. The revision is a
        depth (undo lowers it, a merge keeps it), so two states can share
        one; a generation names one state. Autosave keys off it (C1)."""
        return self._generation

    @property
    def in_macro(self) -> bool:
        """Whether a compound edit is still being collected.

        A snapshot taken here would capture half of one user action, so
        autosave asks before it writes (§3.12).
        """
        return self._in_macro

    def mark_clean(self) -> None:
        """Declare the current state to be what is on disk.

        Called by save and by open — the only two moments the document
        and the file are known to agree.  Nothing else has to remember
        anything.
        """
        self._clean_revision = self._revision
        # A later change must not rewrite the entry the file matches.
        self._coalesce_key = None
        self._notify_change()

    def mark_dirty(self) -> None:
        """Declare the session different from disk, unconditionally.

        For the changes that never reach ``push`` — a recovered session,
        which is by definition unsaved work the file does not have.
        """
        self._clean_revision = None
        self._notify_change()

    def add_change_listener(
            self, callback: Callable[["UndoManager"], None]) -> None:
        """Call *callback* whenever the revision or the clean mark moves.

        Every change, not only dirty/clean transitions: autosave needs
        to know that *something* happened, and a window-title marker can
        simply set the same value twice.
        """
        if callback not in self._change_listeners:
            self._change_listeners.append(callback)

    def remove_change_listener(
            self, callback: Callable[["UndoManager"], None]) -> None:
        if callback in self._change_listeners:
            self._change_listeners.remove(callback)

    def _notify_change(self) -> None:
        for callback in list(self._change_listeners):
            try:
                callback(self)
            except Exception as exc:   # noqa: BLE001 — a listener bug must
                # not break undo itself, which is the one thing standing
                # between the user and their last edit.
                log.error(f"Dirty-state listener failed: {exc}")

    def _commit_revision(self, dropped_oldest: bool) -> None:
        """One command landed on the undo stack.

        *dropped_oldest* says the bounded stack pushed its oldest command
        out.  If the clean state sat below the new floor it can no longer
        be reached by undoing, so the session is dirty from here on —
        the same concession ``QUndoStack`` makes when an undo limit is
        set.
        """
        self._revision += 1
        self._generation += 1
        if (self._clean_revision is not None
                and dropped_oldest
                and self._clean_revision < self._revision - len(self._undo_stack)):
            self._clean_revision = None
        self._notify_change()

    def _invalidate_clean_on_merge(self) -> None:
        """A merge rewrote the top command in place.

        The state the clean mark pointed at was the one *after* that
        command, and that state no longer exists — undoing now lands on
        the state before it.  Marking the session dirty is the honest
        answer; claiming it still matches the file is not.
        """
        if self._clean_revision == self._revision:
            self._clean_revision = None
        self._generation += 1
        self._notify_change()

    @property
    def can_redo(self) -> bool:
        return bool(self._redo_stack)

    def clear(self) -> None:
        self._close_merge_window()
        self._coalesce_key = None
        self._in_macro = False
        self._macro_stack.clear()
        self._macro_check_scheduled = False
        self._macro_stability_counter = 0
        self._last_macro_size = 0
        self._restoring = False
        self._restore_check_scheduled = False
        self._quiescence_pending = False
        self._restore_retry_count = 0  # Reset circuit breaker
        self._fence_wakeup_pending = False  # Reset event-driven wakeup state
        self._deferred_pushes.clear()
        self._undo_stack.clear()
        self._redo_stack.clear()
        # A cleared history belongs to a new or freshly loaded document,
        # which is by definition what is on disk.
        self._revision = 0
        self._clean_revision = 0
        self._generation += 1
        self._disconnect_all_cores()
        self._widget_baselines.clear()
        self._active_node_uuids.clear()

    @property
    def registry_map(self) -> Dict[str, type]:
        return self._get_registry_map()

    @staticmethod
    def of(canvas) -> Optional["UndoManager"]:
        provider = getattr(canvas, "_context_menu_provider", None)
        return getattr(provider, "_undo_manager", None) if provider else None

    def _gc_widget_baselines(self) -> None:
        """Remove baselines for nodes no longer connected."""
        self._active_node_uuids.clear()
        for wc, _slot in self._connected_cores.values():
            node_ref = getattr(wc, '_node_ref', None)
            if node_ref is not None:
                try:
                    uid = get_node_uid(node_ref)
                    if uid:
                        self._active_node_uuids.add(uid)
                except (RuntimeError, AttributeError):
                    pass

        dead_keys = [
            key for key in self._widget_baselines
            if key[0] not in self._active_node_uuids
        ]

        for key in dead_keys:
            del self._widget_baselines[key]
            _dbg(f"GC baseline: {key[0][:8]}:{key[1]}")

        if dead_keys:
            _dbg(f"GC complete: removed {len(dead_keys)} orphaned baselines, "
                 f"remaining {len(self._widget_baselines)}")

    def _refresh_baselines_for_command(self, cmd: UndoCommand) -> None:
        """Pre-emptively update baselines affected by a command."""
        if isinstance(cmd, WidgetValueCommand):
            key = (cmd.node_uuid, cmd.port_name)
            self._widget_baselines[key] = cmd.old_value

        elif isinstance(cmd, CompoundCommand):
            for child in cmd.children:
                self._refresh_baselines_for_command(child)

        elif isinstance(cmd, (AddNodeCommand, RemoveNodesCommand)):
            self._gc_widget_baselines()

    def _open_merge_window(self) -> None:
        self._merge_open = True
        self._merge_timer.start(self._merge_window_ms)

    def _restart_merge_window(self) -> None:
        if self._merge_open:
            self._merge_timer.start(self._merge_window_ms)

    def _close_merge_window(self) -> None:
        self._merge_timer.stop()
        self._merge_open = False

    def wire_existing_nodes(self) -> None:
        for item in self._canvas.items():
            if not (item.flags() & QGraphicsItem.GraphicsItemFlag.ItemIsMovable):
                continue
            if id(item) in self._connected_cores:
                continue
            self._wire_node(item)

    def wire_node(self, node) -> None:
        if id(node) in self._connected_cores:
            return
        self._wire_node(node)

    def _wire_node(self, node) -> None:
        wc = getattr(node, '_widget_core', None)
        if wc is None or not hasattr(wc, 'value_changed'):
            return
        try:
            node_uuid = get_node_uid(node)
            if not node_uuid:
                return

            self._active_node_uuids.add(node_uuid)

            for port_name in wc.bindings():
                try:
                    val = wc.get_port_value(port_name)
                    self._widget_baselines[(node_uuid, port_name)] = val
                except Exception:
                    pass

            slot = self._make_widget_slot(node_uuid, wc)
            wc.value_changed.connect(slot)
            self._connected_cores[id(node)] = (wc, slot)

            # Option B: subscribe to compute_finished if the node defines it.
            # ThreadedNode emits this in _cleanup_after_worker, AFTER the
            # fence has been released, making it a reliable "fence may have
            # just dropped" hint. The slot is intentionally minimal — it
            # only flags a wakeup, never does fence work synchronously, so
            # it cannot add latency to compute completion.
            if hasattr(node, 'compute_finished'):
                try:
                    node.compute_finished.connect(self._on_compute_finished)
                    self._compute_finished_slots[id(node)] = (
                        node, self._on_compute_finished
                    )
                    _dbg("  → connected compute_finished (Option B)")
                except (RuntimeError, TypeError):
                    pass

            if hasattr(node, 'port_added'):
                pa_slot = self._make_port_added_slot(node_uuid, wc)
                node.port_added.connect(pa_slot)
                self._port_slots[id(node)] = (node, pa_slot, None)

            if hasattr(node, 'port_removed'):
                pr_slot = self._make_port_removed_slot(node_uuid)
                node.port_removed.connect(pr_slot)
                existing = self._port_slots.get(id(node), (node, None, None))
                self._port_slots[id(node)] = (node, existing[1], pr_slot)

            if hasattr(wc, 'widget_registered') and hasattr(wc, 'widget_unregistered'):
                reg_slot = self._make_widget_registered_slot(node_uuid, wc)
                unreg_slot = self._make_widget_unregistered_slot(node_uuid)
                wc.widget_registered.connect(reg_slot)
                wc.widget_unregistered.connect(unreg_slot)
                self._registration_slots[id(node)] = (wc, reg_slot, unreg_slot)

            _dbg(f"_wire_node: {node_uuid[:8]} "
                 f"bindings={list(wc.bindings().keys())}")
        except (RuntimeError, TypeError):
            pass

    def _make_widget_slot(self, node_uuid: str, wc):
        """Push WidgetValueCommands into the current macro."""
        def _on_value_changed(port_name: str = ""):
            if not port_name:
                return

            # DISPLAY-role widgets are computed read-only outputs
            # (progress bars, status labels).  Their value changes are
            # engine-driven, not user edits — recording them would fill
            # the undo stack with one command per streamed frame.
            coalesce = False
            try:
                binding = wc.get_binding(port_name)
                if getattr(getattr(binding, 'role', None), 'name', '') == 'DISPLAY':
                    return
                coalesce = getattr(binding, 'coalesce_undo', False) or False
            except Exception:
                pass

            if self._restoring or self._quiescence_pending:
                _dbg(f"value_changed during restore/quiescence: {node_uuid[:8]}:{port_name} "
                     f"— baseline updated, no command")
                try:
                    new_value = wc.get_port_value(port_name)
                    key = (node_uuid, port_name)
                    self._widget_baselines[key] = new_value
                except Exception:
                    pass
                return

            key = (node_uuid, port_name)
            try:
                new_value = wc.get_port_value(port_name)
            except Exception:
                return

            old_value = self._widget_baselines.get(key)

            if old_value is None:
                self._widget_baselines[key] = new_value
                _dbg(f"value_changed: {node_uuid[:8]}:{port_name} "
                     f"— no baseline, stored")
                return

            if old_value == new_value:
                return

            self._widget_baselines[key] = new_value

            _dbg(f"value_changed: {node_uuid[:8]}:{port_name} "
                 f"{repr(old_value)[:40]} → {repr(new_value)[:40]}")

            cmd = WidgetValueCommand(node_uuid, port_name,
                                     old_value, new_value, coalesce=coalesce)
            self.push(cmd)

        return _on_value_changed

    def _make_port_added_slot(self, node_uuid: str, wc):
        def _on_port_added(port):
            port_name = getattr(port, 'name', '')
            if not port_name or wc is None:
                return
            try:
                if hasattr(wc, 'has_binding') and wc.has_binding(port_name):
                    val = wc.get_port_value(port_name)
                    self._widget_baselines[(node_uuid, port_name)] = val
                    _dbg(f"port_added baseline: "
                         f"{node_uuid[:8]}:{port_name} = {val!r}")
            except Exception:
                pass

        return _on_port_added

    def _make_widget_registered_slot(self, node_uuid: str, wc):
        """Baseline a widget registered after the node was wired.

        Without one, the widget's first edit only *stores* a baseline and
        records no command (see ``_make_widget_slot``), so the first change
        to a control a node adds at runtime — a dynamic count's value rows,
        a slicer's per-dimension controls — could not be undone.  The
        ``port_added`` slot only covers bindings named after a port.
        """
        def _on_widget_registered(port_name: str = ""):
            if not port_name or wc is None:
                return
            try:
                val = wc.get_port_value(port_name)
            except Exception:
                return
            self._widget_baselines[(node_uuid, port_name)] = val
            _dbg(f"widget_registered baseline: {node_uuid[:8]}:{port_name} = {val!r}")

        return _on_widget_registered

    def _make_widget_unregistered_slot(self, node_uuid: str):
        def _on_widget_unregistered(port_name: str = ""):
            if port_name:
                self._widget_baselines.pop((node_uuid, port_name), None)

        return _on_widget_unregistered

    def _disconnect_registration_slots(self, key: int) -> None:
        entry = self._registration_slots.pop(key, None)
        if entry is None:
            return
        wc, reg_slot, unreg_slot = entry
        for signal_name, slot in (("widget_registered", reg_slot),
                                  ("widget_unregistered", unreg_slot)):
            try:
                getattr(wc, signal_name).disconnect(slot)
            except (RuntimeError, TypeError, AttributeError):
                pass

    def _make_port_removed_slot(self, node_uuid: str):
        def _on_port_removed(port):
            port_name = getattr(port, 'name', '')
            if not port_name:
                return
            removed = self._widget_baselines.pop(
                (node_uuid, port_name), None)
            if removed is not None:
                _dbg(f"port_removed baseline: "
                     f"{node_uuid[:8]}:{port_name} cleared")

        return _on_port_removed

    def _disconnect_all_cores(self) -> None:
        for key in list(self._registration_slots):
            self._disconnect_registration_slots(key)
        for wc, slot in self._connected_cores.values():
            try:
                wc.value_changed.disconnect(slot)
            except (RuntimeError, TypeError):
                pass
        self._connected_cores.clear()

        # Option B: disconnect compute_finished slots
        for node_ref, cf_slot in self._compute_finished_slots.values():
            if node_ref is None:
                continue
            try:
                node_ref.compute_finished.disconnect(cf_slot)
            except (RuntimeError, TypeError):
                pass
        self._compute_finished_slots.clear()

        for node_ref, pa_slot, pr_slot in self._port_slots.values():
            if node_ref is None:
                continue
            if pa_slot is not None and hasattr(node_ref, 'port_added'):
                try:
                    node_ref.port_added.disconnect(pa_slot)
                except (RuntimeError, TypeError):
                    pass
            if pr_slot is not None and hasattr(node_ref, 'port_removed'):
                try:
                    node_ref.port_removed.disconnect(pr_slot)
                except (RuntimeError, TypeError):
                    pass
        self._port_slots.clear()

    def _on_node_added(self, node) -> None:
        if self._restoring:
            return
        self._wire_node(node)

    def _on_node_removed(self, node) -> None:
        self._disconnect_registration_slots(id(node))
        entry = self._connected_cores.pop(id(node), None)
        if entry is not None:
            wc, slot = entry
            try:
                wc.value_changed.disconnect(slot)
            except (RuntimeError, TypeError):
                pass

            try:
                node_uuid = get_node_uid(node)
                dead_keys = [k for k in self._widget_baselines if k[0] == node_uuid]
                for key in dead_keys:
                    del self._widget_baselines[key]
                    _dbg(f"node_removed: cleared baseline {key[0][:8]}:{key[1]}")
                self._active_node_uuids.discard(node_uuid)
            except (RuntimeError, AttributeError):
                pass

        # Option B: disconnect compute_finished
        cf_entry = self._compute_finished_slots.pop(id(node), None)
        if cf_entry is not None:
            _node_ref, cf_slot = cf_entry
            try:
                node.compute_finished.disconnect(cf_slot)
            except (RuntimeError, TypeError):
                pass

        port_entry = self._port_slots.pop(id(node), None)
        if port_entry is not None:
            _node_ref, pa_slot, pr_slot = port_entry
            if pa_slot is not None and hasattr(node, 'port_added'):
                try:
                    node.port_added.disconnect(pa_slot)
                except (RuntimeError, TypeError):
                    pass
            if pr_slot is not None and hasattr(node, 'port_removed'):
                try:
                    node.port_removed.disconnect(pr_slot)
                except (RuntimeError, TypeError):
                    pass

    def snapshot_widget_baselines(self) -> None:
        """Full refresh of all widget baselines."""
        self._widget_baselines.clear()
        self._active_node_uuids.clear()

        for wc, _slot in self._connected_cores.values():
            node_ref = getattr(wc, '_node_ref', None)
            if node_ref is None:
                continue
            try:
                uid = get_node_uid(node_ref)
                if not uid:
                    continue
                self._active_node_uuids.add(uid)
                for port_name in wc.bindings():
                    try:
                        val = wc.get_port_value(port_name)
                        self._widget_baselines[(uid, port_name)] = val
                    except Exception:
                        pass
            except (RuntimeError, AttributeError):
                pass

        _dbg(f"snapshot_baselines: {len(self._widget_baselines)} entries "
             f"for {len(self._active_node_uuids)} nodes")


def rust_undo_requested() -> bool:
    """Whether the canvas history runs on ``weave_core`` (docs/RUST_APP_PLAN.md M1).

    ``WEAVE_RUST_UNDO=1`` asks for it (a warning and the Python manager
    when ``weave_rs`` is not built), ``=0`` keeps the Python manager.
    Unset (or ``auto``), the Rust history is used whenever it is built.
    """
    flag = os.environ.get("WEAVE_RUST_UNDO", "auto").strip().lower()
    if flag in ("", "auto"):
        from weave.canvas import rust_undo_manager
        return rust_undo_manager.available()
    return flag == "1"


def create_undo_manager(canvas, get_registry_map: Callable[[], Dict[str, type]],
                        **kwargs: Any) -> "UndoManager":
    """The canvas's undo manager: :class:`UndoManager`, or with
    ``WEAVE_RUST_UNDO=1`` the same manager on the Rust history
    (``weave.canvas.rust_undo_manager``, docs/RUST_UNTANGLE_PLAN.md R5a).

    Falls back to the Python manager, with a warning, when the extension
    is not built.
    """
    if rust_undo_requested():
        from weave.canvas import rust_undo_manager
        if rust_undo_manager.available():
            return rust_undo_manager.RustUndoManager(canvas, get_registry_map, **kwargs)
        log.warning("WEAVE_RUST_UNDO=1 but weave_rs.History is not built; "
                    "using the Python undo manager")
    return UndoManager(canvas, get_registry_map, **kwargs)
