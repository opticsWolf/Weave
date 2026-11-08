# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The canvas undo manager on the Rust history (R5a, ``WEAVE_RUST_UNDO=1``).

``UndoManager`` is two things in one class:

* **wiring**: it connects every node's ``WidgetCore.value_changed`` and
  turns edits into ``WidgetValueCommand``s against per-widget baselines,
  follows ports and late-registered widgets, and re-wires nodes a
  restore brought back;
* **the state machine**: when the auto macro closes (fence idle, two
  stable ticks), what merges (the 600 ms window, ``coalesce_undo`` runs),
  what is dropped or deferred while an undo settles, the revision and
  the clean mark, and the fence-wait budget.

:class:`RustUndoManager` keeps the wiring (it *is* an ``UndoManager``)
and hands the state machine to ``weave_rs.History``. The commands stay
Python: they act on ``QGraphicsItem``s, and moving them to
``weave_core::document`` is the next step. The six bare
``QTimer.singleShot`` callbacks and the merge timer collapse into one
timer that steps the history clock, owned by this object and inert once
the scene is gone.

The private attributes tests and tools read (``_undo_stack``,
``_restoring``, ``_in_macro``, ...) are kept as read views, so the
existing suites run unchanged against either manager.
"""
from __future__ import annotations

import os
import time
from typing import Any, Callable, Dict, Iterable, List, Optional, Set, Tuple

from PySide6.QtCore import QTimer

from weave.canvas.undo_commands import (
    AddConnectionCommand, AddNodeCommand, AddPortCommand, AddPortsCommand, CompoundCommand,
    MoveNodesCommand, RemoveNodesCommand,
    NodePropertyCommand, NodeTitleCommand, RemoveConnectionsCommand, RemovePortCommand,
    ResizeNodeCommand, ToggleMinimizeCommand, UndoCommand, WidgetValueCommand, get_node_uid,
    resolve_node_by_uuid,
)
from weave.canvas.undo_manager import (
    UndoManager, _FENCE_WAIT_INTERVAL_MS, _dbg, log,
)

try:  # the compiled extension (rust/crates/weave-py)
    import weave_rs
except ImportError:  # pragma: no cover - exercised when not built
    weave_rs = None

__all__ = ["RustUndoManager", "available"]

#: The Python manager's fence-wait budget: 20 retries of 500 ms. In the
#: history it is a budget *without progress*: any change of the fence count
#: or growth of the macro restarts it.
_DEFAULT_FENCE_RETRIES = 20

#: However much a wait progresses, it ends after this (the Python
#: docstring's ~120 s circuit breaker; a node re-firing forever).
_FENCE_HARD_LIMIT_MS = 120_000

#: How often a busy fence is re-read while a macro or restore waits on it.
#: Only a fallback: every release (EvaluationContext.released) wakes the
#: history at once, so progress is never missed between polls.
_FENCE_POLL_MS = 500


def _scoped_by_default() -> bool:
    """``WEAVE_UNDO_SCOPED_FENCE=0`` waits on the whole fence again."""
    return os.environ.get("WEAVE_UNDO_SCOPED_FENCE", "1") != "0"


def available() -> bool:
    return weave_rs is not None and hasattr(weave_rs, "History")


def _classify(cmd: UndoCommand) -> Tuple[str, Optional[str], Optional[str], str]:
    """``(kind, node, name, coalesce)`` of *cmd* for the history."""
    if isinstance(cmd, WidgetValueCommand):
        if not cmd.coalesce:
            coalesce = "window"
        else:
            coalesce = "run" if UndoManager._continues_run(cmd) else "run_break"
        return "value", cmd.node_uuid, cmd.port_name, coalesce
    if not getattr(cmd, "affects_dataflow", True):
        return "ui", None, None, "window"
    return "structure", None, None, "window"


class _StackView:
    """``_undo_stack`` / ``_redo_stack`` as the Python manager kept them:
    one command per entry, a ``CompoundCommand`` for a macro."""

    def __init__(self, manager: "RustUndoManager", redo: bool) -> None:
        self._m = manager
        self._redo = redo

    def _items(self) -> List[UndoCommand]:
        return [self._m._entry_command(e) for e in self._m._h.entries(redo=self._redo)]

    def __len__(self) -> int:
        h = self._m._h
        return h.redo_len if self._redo else h.undo_len

    def __bool__(self) -> bool:
        return len(self) > 0

    def __getitem__(self, index):
        return self._items()[index]

    def __iter__(self):
        return iter(self._items())

    @property
    def maxlen(self) -> int:
        return self._m._h.max_steps

    def append(self, cmd: UndoCommand) -> None:
        """Seed an already-applied command (no new revision)."""
        if self._redo:
            raise NotImplementedError("the redo stack is filled by undo()")
        kind, node, name, coalesce = _classify(cmd)
        self._m._h.inject(cmd, cmd.description, kind, node, name, coalesce)


_DocOp = getattr(weave_rs, "DocOp", None) if weave_rs is not None else None


def _is_group_command(cmd: UndoCommand) -> bool:
    from weave.group.commands import GroupNodesCommand, UngroupCommand
    return isinstance(cmd, (GroupNodesCommand, UngroupCommand))


def _is_doc_op(op: Any) -> bool:
    return _DocOp is not None and isinstance(op, _DocOp)


def _all_adds(cmd: UndoCommand) -> bool:
    """A compound of node additions (duplicating several nodes)."""
    children = getattr(cmd, "_children", None) if isinstance(cmd, CompoundCommand) else None
    return bool(children) and all(isinstance(c, AddNodeCommand) for c in children)


def _color_of(state: Any) -> Optional[int]:
    """The header colour a node's saved state carries (a palette position)."""
    colors = state.get("colors") if isinstance(state, dict) else None
    index = colors.get("header_color_index") if isinstance(colors, dict) else None
    return index if isinstance(index, int) else None


def _live_color(node: Any) -> Optional[int]:
    """A live node's header colour as the document keeps it."""
    index = getattr(node, "_header_color_index", None)
    return index if isinstance(index, int) else None


def _title_of(state: Any) -> str:
    """The title a node's saved state holds, if it holds one."""
    if isinstance(state, dict):
        for key in ("title", "name"):
            value = state.get(key)
            if isinstance(value, str):
                return value
    return ""


def _legacy_views(label: str, inverse: List[Any], forward: List[Any]) -> List[UndoCommand]:
    """The commands a native change replaced (R5d), rebuilt from its ops to
    describe it on the stack views. They are descriptions: undo and redo go
    through the history. Each is marked ``_native``."""
    from PySide6.QtCore import QPointF
    from weave.engine.enums import NodeState
    kinds = {op.kind for op in forward}
    views: List[UndoCommand] = []
    if kinds == {"set_param"}:
        old = {(op.uid, op.name): op.value for op in inverse}
        views = [WidgetValueCommand(op.uid, op.name, old.get((op.uid, op.name)), op.value)
                 for op in forward]
    elif kinds == {"connect"}:
        views = [AddConnectionCommand(tuple(op.connection)) for op in forward]
    elif kinds == {"disconnect"}:
        removed = [tuple(op.connection) for op in inverse if op.kind == "connect"]
        views = [RemoveConnectionsCommand(removed)]
    elif kinds == {"set_title"}:
        old = {op.uid: op.title for op in inverse}
        views = [NodeTitleCommand(op.uid, old.get(op.uid, ""), op.title) for op in forward]
    elif kinds == {"set_state"}:
        old = {op.uid: op.state for op in inverse}
        changes = [(op.uid, NodeState[old[op.uid]], NodeState[op.state])
                   for op in forward if op.uid in old]
        views = [NodePropertyCommand(changes, "set_state", label)]
    elif kinds == {"set_meta"}:
        old = {op.uid: op.meta for op in inverse}
        moves, toggles = {}, []
        for op in forward:
            (pos, size, minimized), before = op.meta, old.get(op.uid)
            if before is None:
                continue
            (old_pos, old_size, old_min) = before
            if size is not None and old_size is not None and size != old_size:
                views.append(ResizeNodeCommand(op.uid, *old_size, *size))
            elif minimized != old_min:
                toggles.append((op.uid, minimized))
            else:
                moves[op.uid] = (QPointF(*old_pos), QPointF(*pos))
        if moves:
            views.append(MoveNodesCommand(moves))
        if toggles:
            views.append(ToggleMinimizeCommand(toggles))
    elif kinds == {"set_color"}:
        old = {op.uid: op.color for op in inverse}
        changes = [(op.uid, old.get(op.uid), op.color) for op in forward]
        views = [NodePropertyCommand(changes, "set_header_color_by_index", label)]
    elif kinds == {"add_node"}:
        views = [AddNodeCommand(op.class_name, op.node_state, op.uid, op.meta[0], {})
                 for op in forward]
    elif kinds == {"add_group"}:
        from weave.group.commands import GroupNodesCommand
        from weave.group.model import GroupSpec
        views = [GroupNodesCommand(GroupSpec.from_dict(op.spec)) for op in forward]
    elif kinds == {"remove_group"}:
        from weave.group.commands import UngroupCommand
        from weave.group.model import GroupSpec
        views = [UngroupCommand(GroupSpec.from_dict(op.spec)) for op in inverse
                 if op.kind == "add_group"]
    elif kinds == {"remove_node"}:
        snapshots = [(op.uid, op.class_name, op.node_state, op.meta[0])
                     for op in inverse if op.kind == "add_node"]
        connections = [tuple(op.connection) for op in inverse if op.kind == "connect"]
        views = [RemoveNodesCommand(snapshots, connections, {})]
    if not views:
        views = [DocChange(label, inverse[0], forward[0])]
    for view in views:
        view._native = True
    return views


class DocChange(UndoCommand):
    """A history change made of native document ops (R5d), as the stack
    views and the undo loop see it. Undo and redo go through the history,
    which applies the ops to the engine; this object only describes them."""

    def __init__(self, label: str, inverse: Any, forward: Any) -> None:
        super().__init__()
        self._label = label
        self.inverse = inverse
        self.forward = forward

    @property
    def description(self) -> str:
        return self._label

    def undo(self, canvas: Any) -> None:  # pragma: no cover - never called
        raise RuntimeError("a native change is undone by its history")

    def redo(self, canvas: Any) -> None:  # pragma: no cover - never called
        raise RuntimeError("a native change is redone by its history")

    def get_affected_node_uuids(self) -> Set[str]:
        return set(self.inverse.get_affected_node_uuids()) | set(
            self.forward.get_affected_node_uuids())

    # The WidgetValueCommand view of a set_param change: the stack views
    # keep the legacy shape, and callers read these off an entry.
    @property
    def node_uuid(self) -> Optional[str]:
        return self.forward.uid

    @property
    def port_name(self) -> Optional[str]:
        return self.forward.name

    @property
    def old_value(self) -> Any:
        return self.inverse.value

    @property
    def new_value(self) -> Any:
        return self.forward.value


class RustUndoManager(UndoManager):
    """``UndoManager`` with its state machine in ``weave_core::history``."""

    def __init__(
        self,
        canvas,
        get_registry_map: Callable[[], Dict[str, type]],
        max_steps: int = 100,
        merge_window_ms: int = 600,
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        if not available():
            raise ImportError("weave_rs.History is not available: build rust/crates/weave-py")
        # Not UndoManager.__init__: its state-machine fields would shadow
        # the views below. Only the wiring state is set up here.
        self._canvas = canvas
        self._get_registry_map = get_registry_map
        self._clock = clock
        config = dict(
            max_steps=max_steps, merge_window_ms=merge_window_ms, stable_ticks=2,
            fence_budget_ms=_DEFAULT_FENCE_RETRIES * _FENCE_WAIT_INTERVAL_MS,
            fence_hard_limit_ms=_FENCE_HARD_LIMIT_MS)
        canvas_engine = getattr(canvas, "canvas_engine", None)
        if canvas_engine is not None and hasattr(weave_rs.History, "on_engine"):
            # The canvas engine's document history (R5d): commands that have
            # moved to native ops record them here, and undo applies them
            # to the engine; every other command is a host op, as before.
            from weave.canvas.rust_canvas import _weak
            self._h = weave_rs.History.on_engine(
                canvas_engine.engine, factory=_weak(canvas_engine, "factory"), **config)
        else:
            self._h = weave_rs.History(**config)

        self._connected_cores: Dict[int, Tuple[Any, Any]] = {}
        self._port_slots: Dict[int, Tuple[Any, Any, Any]] = {}
        self._registration_slots: Dict[int, Tuple[Any, Any, Any]] = {}
        self._compute_finished_slots: Dict[int, Tuple[Any, Callable]] = {}
        self._active_node_uuids = set()
        self._widget_baselines: Dict[Tuple[str, str], Any] = {}
        self._change_listeners: List[Callable[[UndoManager], None]] = []

        # Kept for code that sets them; the history does not read them.
        self._macro_check_scheduled = False
        self._restore_check_scheduled = False
        self._fence_wakeup_pending = False

        #: Wait only for the evaluations the pending edits set off
        #: (weave.canvas.fence_scope), not every compute in the graph.
        self.scoped_fence = _scoped_by_default()

        self._timer = QTimer()
        self._timer.setSingleShot(True)
        self._timer.timeout.connect(self._step)
        self.ticks = 0

        if hasattr(canvas, 'node_added'):
            canvas.node_added.connect(self._on_node_added)
        if hasattr(canvas, 'node_removed'):
            canvas.node_removed.connect(self._on_node_removed)
        idle_sig = getattr(canvas, 'eval_fence_idle', None)
        if idle_sig is not None:
            try:
                idle_sig.connect(self._on_fence_idle)
            except (RuntimeError, TypeError):
                pass
        self._released_ctx = None
        self._watch_releases()

    def _watch_releases(self) -> None:
        """Wake on every fence release, not only at zero: a release is
        progress, and progress restarts the history's fence budget."""
        from weave.evalcontext import get_eval_context
        try:
            ctx = get_eval_context(self._canvas)
        except RuntimeError:
            return
        if ctx is None or ctx is self._released_ctx:
            return
        try:
            ctx.released.connect(self._on_fence_released)
            self._released_ctx = ctx
        except (RuntimeError, TypeError, AttributeError):
            pass

    def _on_fence_released(self) -> None:
        self._request_fence_wakeup()

    # ── the clock ─────────────────────────────────────────────────────

    def _now(self) -> int:
        return int(self._clock() * 1000)

    def _busy(self) -> bool:
        h = self._h
        return h.restoring or (h.in_macro and not h.awaiting_end_macro)

    def _poke(self) -> None:
        """Step the history soon (an edit, a fence drop, a macro end)."""
        if self._canvas_alive():
            self._timer.start(0)

    def _step(self) -> None:
        """One history tick: close settled macros, settle restores."""
        if not self._canvas_alive():
            self._timer.stop()
            return
        self.ticks += 1
        self._watch_releases()
        fence = self._wait_fence()
        self._h.tick(self._now(), fence)
        self._drain(fence)
        if self._busy():
            self._timer.start(_FENCE_POLL_MS if fence > 0 else 0)

    def _wait_fence(self) -> int:
        """The fence count the history waits on this tick.

        Scoped: only the holds of the cascade the open macro and the
        restoring entry touch (and every hold nothing is known about), so
        an unrelated long compute does not hold this undo step.
        """
        if not self.scoped_fence:
            return self._eval_fence()
        from weave.evalcontext import get_eval_context
        from weave.canvas.fence_scope import scoped_fence
        ctx = get_eval_context(self._canvas)
        if ctx is None:
            return 0
        pending = self._h.pending_ops()
        if not pending:
            return ctx.count
        try:
            return scoped_fence(ctx, self._canvas, pending)
        except Exception as e:  # noqa: BLE001 - never let scoping break undo
            log.warning(f"UndoManager: scoping the fence failed ({e!r}); "
                        f"waiting on the whole fence")
            return ctx.count

    def _drain(self, fence: Optional[int] = None) -> None:
        """React to what the history did: listeners, audits, re-wiring."""
        for event in self._h.take_events():
            what = event[0]
            if what == "changed":
                self._notify_change()
            elif what == "macro_closed":
                _, label, changes, forced = event
                _dbg(f"macro closed: '{label}' ({changes} change(s), forced={forced})")
                if forced:
                    self._on_budget_spent(f"closing macro '{label}'", fence)
            elif what == "restore_settled":
                _, replayed, forced = event
                _dbg(f"restore settled: replayed={replayed}, forced={forced}")
                if forced:
                    self._on_budget_spent("finishing a restore", fence)
                if self._canvas_alive():
                    # Nodes the restore brought back were not wired while
                    # it ran (_on_node_added skips them); edits from here
                    # on must be tracked against fresh baselines.
                    self.wire_existing_nodes()
                    self.snapshot_widget_baselines()

    def _on_budget_spent(self, where: str, fence: Optional[int]) -> None:
        from weave.evalcontext import get_eval_context
        fence = self._eval_fence() if fence is None else fence
        ctx = get_eval_context(self._canvas) if self._canvas_alive() else None
        holders = ctx.describe_holders() if ctx is not None else "unknown"
        log.warning(
            f"UndoManager: fence still {fence} with no progress for "
            f"~{self._h.fence_budget_ms / 1000.0:.1f}s (or past the "
            f"{self._h.fence_hard_limit_ms / 1000.0:.0f}s limit) while {where}; "
            f"held by {holders}. Continuing without waiting for it.")
        # Every hold names its owner, so the repair is exact: anonymous
        # tokens and holds of dead or departed nodes are released; a live
        # compute and every engine job are left alone. (The Python
        # manager's _audit_fence_holders walked the scene and zeroed the
        # whole fence when no node counted a token.)
        if ctx is not None:
            ctx.reclaim_leaks(self._canvas, where)

    # Event-driven wakeups: the slots the base class connects.
    def _request_fence_wakeup(self) -> None:
        if self._busy():
            self._poke()

    def _schedule_macro_check(self) -> None:
        self._poke()

    def _schedule_restore_check(self, wait_for_fence: bool = True) -> None:
        self._poke()

    # The Python manager's deferred callbacks, one tick each now. Kept so
    # anything that held a reference (or a test) can still call them.
    _do_fence_wakeup = _step
    _try_close_macro = _step
    _finish_restore_ui_only = _step
    _try_finish_restore = _step
    _restore_final_check = _step
    _exit_quiescence = _step

    # ── recording ─────────────────────────────────────────────────────

    def push(self, cmd: UndoCommand) -> None:
        kind, node, name, coalesce = _classify(cmd)
        result = None
        if isinstance(cmd, WidgetValueCommand):
            result = self._push_value_natively(cmd, kind, node, name, coalesce)
        elif isinstance(cmd, (AddConnectionCommand, RemoveConnectionsCommand)):
            result = self._push_wires_natively(cmd, kind)
        elif isinstance(cmd, NodeTitleCommand):
            result = self._push_title_natively(cmd, kind)
        elif isinstance(cmd, NodePropertyCommand) and cmd._method == "set_state":
            result = self._push_states_natively(cmd, kind)
        elif isinstance(cmd, NodePropertyCommand) and cmd._method == "set_header_color_by_index":
            result = self._push_colors_natively(cmd, kind)
        elif isinstance(cmd, (MoveNodesCommand, ResizeNodeCommand, ToggleMinimizeCommand)):
            result = self._push_layout_natively(cmd, kind)
        elif isinstance(cmd, (AddPortCommand, AddPortsCommand, RemovePortCommand)):
            result = self._push_ports_natively(cmd, kind)
        elif isinstance(cmd, (AddNodeCommand, RemoveNodesCommand)) or _all_adds(cmd):
            result = self._push_nodes_natively(cmd, kind)
        elif _is_group_command(cmd):
            result = self._push_groups_natively(cmd, kind)
        if result is None:
            result = self._h.push(cmd, cmd.description, kind, node, name, coalesce, self._now())
        _dbg(f"push: {cmd.description} → {result}  fence={self._eval_fence()}")
        if result == "merged" and isinstance(cmd, WidgetValueCommand):
            self._widget_baselines[(cmd.node_uuid, cmd.port_name)] = cmd.new_value
        if result == "collected":
            self._poke()
        self._drain()
        h = self._h
        if (h.undo_len == h.max_steps
                and len(self._widget_baselines) > len(self._connected_cores) * 2):
            self._gc_widget_baselines()

    def _push_value_natively(self, cmd: WidgetValueCommand, kind: str, node: Optional[str],
                             name: Optional[str], coalesce: str) -> Optional[str]:
        """Record a widget edit as a ``SetParam`` op (R5d-2), or ``None`` to
        record the command itself.

        The edit has already happened in the widget. The engine parameter is
        put at the command's old value (the manager's baseline, which is what
        the command would undo to) and the op moves it to the new one, so
        the recorded inverse is exactly the command's. The engine's own
        event for this write is dropped: the widget already shows it.
        """
        if not self._h.on_document:
            return None
        from weave.engine.engine_link import EngineLink
        canvas_engine = getattr(self._canvas, "canvas_engine", None)
        target = resolve_node_by_uuid(self._canvas, cmd.node_uuid) if canvas_engine else None
        link = getattr(target, "_engine_link", None)
        if not isinstance(link, EngineLink) or link.engine is not canvas_engine.engine:
            return None
        engine = link.engine
        try:
            link._sync_params(target)
            if cmd.port_name not in engine.params(link.id):
                return None              # a control the engine holds no parameter for
            engine.set_param_quiet(link.id, cmd.port_name, cmd.old_value)
            op = weave_rs.DocOp.set_param(link.uid, cmd.port_name, cmd.new_value)
            result = self._h.edit([op], cmd.description, kind, node, name, coalesce, self._now())
        except Exception as exc:  # noqa: BLE001 - recording must not lose the edit
            log.warning(f"UndoManager: recording {cmd.description} as an op failed ({exc}); "
                        "recording the command")
            return None
        finally:
            canvas_engine.discard_events()
        return result

    def _push_wires_natively(self, cmd: UndoCommand, kind: str) -> Optional[str]:
        """Record a connection edit as ``Connect`` / ``Disconnect`` ops (R5d-3),
        or ``None`` to record the command itself.

        The scene has already changed, and the engine with it (its wires
        follow the scene, R5c-3). Each wire is put back as it was before
        the edit, then the ops move it again: so the recorded inverse is
        the engine's own record of what was there.
        """
        if not self._h.on_document:
            return None
        canvas_engine = getattr(self._canvas, "canvas_engine", None)
        if canvas_engine is None:
            return None
        adding = isinstance(cmd, AddConnectionCommand)
        connections = [cmd._connection] if adding else list(cmd._connections)
        engine = canvas_engine.engine
        wires = []
        for src_uid, output, dst_uid, input_name in connections:
            src = resolve_node_by_uuid(self._canvas, src_uid)
            dst = resolve_node_by_uuid(self._canvas, dst_uid)
            src_state = getattr(src, "_engine_state", None)
            dst_state = getattr(dst, "_engine_state", None)
            if (src_state is None or dst_state is None or src_state.engine is not engine
                    or dst_state.engine is not engine):
                return None              # an end the engine does not hold
            wires.append((src_state, output, dst_state, input_name))
        try:
            ops = []
            for src_state, output, dst_state, input_name in wires:
                if adding:
                    engine.disconnect(dst_state.id, input_name)
                    ops.append(weave_rs.DocOp.connect(src_state.uid, output, dst_state.uid, input_name))
                else:
                    engine.connect(src_state.id, output, dst_state.id, input_name, False)
                    ops.append(weave_rs.DocOp.disconnect(dst_state.uid, input_name))
            result = self._h.edit(ops, cmd.description, kind, None, None, "window", self._now())
        except Exception as exc:  # noqa: BLE001 - recording must not lose the edit
            log.warning(f"UndoManager: recording {cmd.description} as ops failed ({exc}); "
                        "recording the command")
            # The scene is the truth: the engine follows it again.
            for _s, _o, dst_state, _i in wires:
                dst = canvas_engine.node_by_id(dst_state.id)
                if dst is not None:
                    dst_state.wires_changed(dst)
            return None
        finally:
            canvas_engine.discard_events()
        return result

    def _held(self, uid: str) -> Optional[Any]:
        """The engine state of the node *uid* when this canvas engine holds
        it and the history is on it; else ``None`` (record the command)."""
        canvas_engine = getattr(self._canvas, "canvas_engine", None)
        if canvas_engine is None or not self._h.on_document or not uid:
            return None
        node = resolve_node_by_uuid(self._canvas, uid)
        state = getattr(node, "_engine_state", None)
        if state is None or state.engine is not canvas_engine.engine:
            return None
        return state

    def _record_ops(self, cmd: UndoCommand, kind: str, ops: List[Any],
                    rewind: Callable[[], None], settle: Callable[[], None]) -> Optional[str]:
        """Rewind the engine/document to before *cmd*, record *ops* (which
        redo it), then *settle* back to what the scene shows. ``None`` when
        that fails: the command is recorded instead."""
        canvas_engine = self._canvas.canvas_engine
        try:
            rewind()
            result = self._h.edit(ops, cmd.description, kind, None, None, "window", self._now())
            settle()
        except Exception as exc:  # noqa: BLE001 - recording must not lose the edit
            log.warning(f"UndoManager: recording {cmd.description} as ops failed ({exc}); "
                        "recording the command")
            try:
                settle()
            except Exception:  # noqa: BLE001
                pass
            return None
        finally:
            canvas_engine.discard_events()
        return result

    def _push_title_natively(self, cmd: NodeTitleCommand, kind: str) -> Optional[str]:
        """A rename as a ``SetTitle`` op (R5d-4)."""
        state = self._held(cmd.node_uuid)
        if state is None:
            return None
        engine = state.engine
        return self._record_ops(
            cmd, kind, [weave_rs.DocOp.set_title(state.uid, cmd.new_title)],
            rewind=lambda: engine.set_title(state.id, cmd.old_title),
            settle=lambda: None)

    def _push_states_natively(self, cmd: NodePropertyCommand, kind: str) -> Optional[str]:
        """State changes as ``SetState`` ops (R5d-4).

        The nodes already show the new states. The engine is put at the
        old ones so each op records the right inverse -- a host-driven
        engine only *asks* for a state, it does not set it -- and then back
        at the new ones, which a linked node reads its state from."""
        states = []
        for uid, old, new in cmd._changes:
            state = self._held(uid)
            if state is None or not hasattr(old, "name") or not hasattr(new, "name"):
                return None
            states.append((state, old.name, new.name))
        engine = self._canvas.canvas_engine.engine

        def put(index):
            for state, *names in states:
                engine.set_state_quiet(state.id, names[index])

        ops = [weave_rs.DocOp.set_state(state.uid, new) for state, _old, new in states]
        return self._record_ops(cmd, kind, ops, rewind=lambda: put(0), settle=lambda: put(1))

    def _push_colors_natively(self, cmd: NodePropertyCommand, kind: str) -> Optional[str]:
        """Header colour changes as ``SetColor`` ops (R5d-7, C1).

        The nodes already show the new colours. The document is told each
        node's old colour, then the ops set the new ones."""
        changes = []
        for uid, old, new in cmd._changes:
            state = self._held(uid)
            if state is None or not all(c is None or isinstance(c, int) for c in (old, new)):
                return None
            changes.append((state.uid, old, new))

        def rewind():
            for uid, old, _new in changes:
                self._h.set_color_quiet(uid, old)

        ops = [weave_rs.DocOp.set_color(uid, new) for uid, _old, new in changes]
        return self._record_ops(cmd, kind, ops, rewind=rewind, settle=lambda: None)

    def _push_layout_natively(self, cmd: UndoCommand, kind: str) -> Optional[str]:
        """Moves, resizes and minimize toggles as ``SetMeta`` ops (R5d-4).

        The document is told each node's layout before the edit, then the
        ops set the layout after it. A move leaves the size alone (``None``).
        """
        before: List[Tuple[str, Tuple[float, float], Any, bool]] = []
        after: List[Tuple[str, Tuple[float, float], Any, bool]] = []
        if isinstance(cmd, MoveNodesCommand):
            for uid, (old_pos, new_pos) in cmd._moves.items():
                node = resolve_node_by_uuid(self._canvas, uid)
                minimized = bool(getattr(node, "is_minimized", False))
                before.append((uid, (old_pos.x(), old_pos.y()), None, minimized))
                after.append((uid, (new_pos.x(), new_pos.y()), None, minimized))
        elif isinstance(cmd, ResizeNodeCommand):
            node = resolve_node_by_uuid(self._canvas, cmd._uid)
            if node is None:
                return None
            pos = (node.pos().x(), node.pos().y())
            minimized = bool(getattr(node, "is_minimized", False))
            before.append((cmd._uid, pos, cmd._old_size, minimized))
            after.append((cmd._uid, pos, cmd._new_size, minimized))
        else:
            for uid, now_minimized in cmd._toggles:
                node = resolve_node_by_uuid(self._canvas, uid)
                if node is None:
                    return None
                pos = (node.pos().x(), node.pos().y())
                before.append((uid, pos, None, not now_minimized))
                after.append((uid, pos, None, bool(now_minimized)))
        states = [self._held(uid) for uid, *_ in after]
        if not after or any(state is None for state in states):
            return None

        def rewind():
            for (_uid, pos, size, minimized), state in zip(before, states, strict=False):
                self._h.set_meta_quiet(state.uid, pos, size, minimized)

        ops = [weave_rs.DocOp.set_meta(state.uid, pos, size, minimized)
               for (_uid, pos, size, minimized), state in zip(after, states, strict=False)]
        return self._record_ops(cmd, kind, ops, rewind=rewind, settle=lambda: None)

    def _push_ports_natively(self, cmd: UndoCommand, kind: str) -> Optional[str]:
        """Port edits as ``AddPort`` / ``RemovePort`` ops (R5d-5).

        The scene has the edit already. The engine is brought to the scene
        before it (the port back, with the wires a removal saved), then the
        ops make the edit, so a removal's inverse brings the port and its
        wires back."""
        from weave.engine.engine_link import EngineLink, _datatype
        state = self._held(cmd._node_uuid)
        node = resolve_node_by_uuid(self._canvas, cmd._node_uuid)
        if not isinstance(state, EngineLink) or node is None:
            return None
        engine = state.engine
        if isinstance(cmd, RemovePortCommand):
            if not cmd._port_name:
                return None
            ends = []
            for src_uid, out, dst_uid, inp in cmd._saved_connections:
                src_state, dst_state = self._held(src_uid), self._held(dst_uid)
                if src_state is None or dst_state is None:
                    return None
                ends.append((src_state, out, dst_state, inp))
            output = bool(cmd._is_output)
            datatype = str(cmd._port_state.get("datatype", "any") or "any")
            description = str(cmd._port_state.get("description", "") or "")

            def rewind():
                state.sync_ports(node)
                engine.add_port(state.id, cmd._port_name, datatype, output)
                for src_state, out, dst_state, inp in ends:
                    engine.connect(src_state.id, out, dst_state.id, inp, False)

            ops = [weave_rs.DocOp.remove_port(state.uid, cmd._port_name, output, description)]
        else:
            configs = ([{"name": cmd._port_name, "is_output": cmd._is_output}]
                       if isinstance(cmd, AddPortCommand) else list(cmd._port_configs))
            ops, added = [], []
            for config in configs:
                output = bool(config.get("is_output", False))
                side = node.outputs if output else node.inputs
                port = next((p for p in side if p.name == config["name"]), None)
                if port is None:
                    return None
                added.append((config["name"], output))
                ops.append(weave_rs.DocOp.add_port(state.uid, config["name"], _datatype(port), output,
                                                   str(config.get("description", "") or "")))

            def rewind():
                state.sync_ports(node)
                for name, output in added:
                    engine.remove_port(state.id, name, output)

        return self._record_ops(cmd, kind, ops, rewind=rewind, settle=state.forget_ports)

    # -- nodes (R5d-6) ----------------------------------------------------

    def _push_nodes_natively(self, cmd: UndoCommand, kind: str) -> Optional[str]:
        """Node adds and removals as ``AddNode`` / ``RemoveNode`` ops (R5d-6).

        The scene has made the edit, and the commands carry all of it:
        class, the node's own state, uid, position and (for a removal) its
        connections. So both directions are recorded as they are --
        nothing to rewind. Undo and redo then go through the document: it
        makes or removes the engine node, and the canvas builds or drops
        the Qt node and binds it (:meth:`_materialize`, :meth:`_drop`)."""
        canvas_engine = getattr(self._canvas, "canvas_engine", None)
        if canvas_engine is None or not self._h.on_document:
            return None
        DocOp = weave_rs.DocOp
        if isinstance(cmd, RemoveNodesCommand):
            snapshots, connections = cmd._nodes, cmd._connections
            if any(cls not in self._get_registry_map() for _u, cls, _s, _p in snapshots):
                return None
            forward = [DocOp.remove_node(uid) for uid, _c, _s, _p in snapshots]
            inverse = [DocOp.add_node(uid, cls, _title_of(state), state, tuple(pos),
                                      color=_color_of(state))
                       for uid, cls, state, pos in snapshots]
            inverse += [DocOp.connect(*conn) for conn in connections]
        else:
            adds = [cmd] if isinstance(cmd, AddNodeCommand) else list(cmd._children)
            registry = self._get_registry_map()
            if any(a._cls_name not in registry for a in adds):
                return None
            forward = [DocOp.add_node(a._uid, a._cls_name, _title_of(a._state), a._state,
                                      tuple(a._pos), color=_color_of(a._state)) for a in adds]
            inverse = [DocOp.remove_node(a._uid) for a in reversed(adds)]
        try:
            return self._h.record(forward, inverse, cmd.description, kind, None, None,
                                  "window", self._now())
        except Exception as exc:  # noqa: BLE001 - recording must not lose the edit
            log.warning(f"UndoManager: recording {cmd.description} as ops failed ({exc}); "
                        "recording the command")
            return None

    def _push_groups_natively(self, cmd: UndoCommand, kind: str) -> Optional[str]:
        """Grouping and ungrouping as ``AddGroup`` / ``RemoveGroup`` ops (C2).

        The scene has made the group (or dissolved it). The document is put
        where it was before -- no such group, or the group as it was
        dissolved -- and the op records the change; undo and redo then go
        through the document, and the canvas builds or dissolves the group
        node (:meth:`_show_group`)."""
        from weave.group.commands import GroupNodesCommand
        spec = cmd.spec
        if any(self._held(uid) is None for uid in spec.members):
            return None
        data = spec.to_dict()
        if isinstance(cmd, GroupNodesCommand):
            ops = [weave_rs.DocOp.add_group(data)]
            rewind = lambda: self._h.drop_group_quiet(spec.uuid)  # noqa: E731
        else:
            ops = [weave_rs.DocOp.remove_group(spec.uuid)]
            rewind = lambda: self._h.set_group_quiet(data)  # noqa: E731
        return self._record_ops(cmd, kind, ops, rewind=rewind, settle=lambda: None)

    def _show_op(self, op: Any) -> None:
        """Make the scene follow an applied native op: the node it made or
        removed, the values, wires, titles and states the engine reports,
        and the layout, colour, ports and groups the document holds."""
        if op.kind == "add_node":
            self._materialize(op)
        elif op.kind == "remove_node":
            self._drop(op.uid)
        self._pump()
        if op.kind == "set_meta":
            # Layout is the document's alone: no engine event.
            self._canvas.canvas_engine.show_layout(op.uid, op.meta)
        elif op.kind == "set_color":
            self._canvas.canvas_engine.show_color(op.uid, op.color)
        elif op.kind in ("add_port", "remove_port"):
            self._show_ports(op)
        elif op.kind in ("add_group", "remove_group"):
            self._show_group(op)

    def sync_engine(self, uids: Optional[Iterable[str]] = None) -> None:
        """Bring the canvas nodes' ports and widget values into the engine
        (all nodes, or *uids*): what another client reads or edits next is
        what the scene shows."""
        canvas_engine = self._canvas.canvas_engine
        nodes = ([canvas_engine.node_of(u) for u in uids] if uids is not None
                 else canvas_engine.nodes())
        for node in nodes:
            link = getattr(node, "_engine_link", None) if node is not None else None
            if link is None:
                continue
            try:
                link.sync_ports(node)
                link._sync_params(node)
            except Exception as exc:  # noqa: BLE001 - the next gather syncs it
                log.debug(f"UndoManager: syncing {link.uid[:8]} failed ({exc})")
        canvas_engine.discard_events()

    def apply_ops(self, label: str, ops: List[Any], kind: Tuple[str, ...] = ("structure",)) -> None:
        """Apply native ops another client sent (the control API, P3), one
        by one, the scene following each, and record them as one change:
        the client's edit is undone like the user's. A failing op undoes
        the ops before it and raises."""
        self._h.force_close_macro()
        self._drain()
        applied: List[Any] = []
        inverses: List[List[Any]] = []

        def show(op: Any) -> None:
            self._show_op(op)
            if op.kind == "add_node":
                node = self._canvas.canvas_engine.node_of(op.uid)
                if node is None:
                    raise LookupError(f"no canvas node class '{op.class_name}'")
                if op.title and op.title != node._get_title_text():
                    # A title the client chose (the class's own is the node's).
                    from weave.canvas.undo_commands import NodeTitleCommand
                    NodeTitleCommand(op.uid, op.title, op.title)._apply_title(self._canvas, op.title)
                self.sync_engine([op.uid])

        try:
            for op in ops:
                if op.kind == "remove_node":
                    self._before_remove(op)
                inverse = self._h.apply_inverse(op)
                applied.append(op)
                inverses.append(inverse)
                show(op)
        except Exception:
            for inverse in reversed(inverses):
                for undo_op in inverse:
                    try:
                        if undo_op.kind == "remove_node":
                            self._before_remove(undo_op)
                        self._h.apply(undo_op)
                        show(undo_op)
                    except Exception as exc:  # noqa: BLE001 - keep putting back
                        log.error(f"UndoManager: putting back {undo_op.kind} failed: {exc}")
            self._drain()
            raise
        inverse = [op for inv in reversed(inverses) for op in inv]
        what, node, name, coalesce = (tuple(kind) + (None, None, "window"))[:4]
        self._h.record(applied, inverse, label, what, node, name, coalesce or "window", self._now())
        if not self._h.awaiting_end_macro:
            self._h.force_close_macro()
        self._drain()
        self._poke()

    def _show_group(self, op: Any) -> None:
        """Make the scene match an applied group op (C2): build the group
        node from the spec, or dissolve the group node -- what
        ``GroupNodesCommand`` / ``UngroupCommand`` did."""
        from weave.group.commands import _regroup
        from weave.group.model import GroupSpec
        from weave.group.ops import find_group, ungroup
        if op.kind == "add_group":
            if find_group(self._canvas, op.uid) is None:
                _regroup(self._canvas, GroupSpec.from_dict(op.spec))
        else:
            group = find_group(self._canvas, op.uid)
            if group is not None:
                ungroup(self._canvas, group)

    def _before_remove(self, op: Any) -> None:
        """What the document's snapshot of a node needs and cannot ask the
        node for under the engine lock: its state, layout and title."""
        canvas_engine = self._canvas.canvas_engine
        node = canvas_engine.node_of(op.uid)
        state = getattr(node, "_engine_state", None)
        if node is None or state is None:
            return
        kernel = getattr(state, "kernel", None)
        if kernel is not None:
            kernel.cached_state = node.get_state() if hasattr(node, "get_state") else {}
        pos = node.pos()
        self._h.set_meta_quiet(op.uid, (pos.x(), pos.y()), None,
                               bool(getattr(node, "is_minimized", False)))
        self._h.set_color_quiet(op.uid, _live_color(node))
        try:
            state.engine.set_title(state.id, node._get_title_text())
        except Exception:  # noqa: BLE001 - a title is cosmetic
            pass

    def _materialize(self, op: Any) -> None:
        """Build the canvas node a document ``AddNode`` made the engine node
        for, and bind it (R5d-6) -- what AddNodeCommand.redo did."""
        from weave.canvas.undo_commands import _post_scene_geometry_refresh
        cls = self._get_registry_map().get(op.class_name)
        if cls is None:
            log.warning(f"UndoManager: '{op.class_name}' not in registry")
            return
        (x, y), _size, _minimized = op.meta
        try:
            node = cls()
            node.unique_id = op.uid
            if hasattr(node, "_eval_pending"):
                node._eval_pending = True
            state = op.node_state
            if state and hasattr(node, "restore_state"):
                node.restore_state(state)
            if hasattr(self._canvas, "add_node"):
                self._canvas.add_node(node, (x, y))        # attach binds it by uid
            else:
                self._canvas.addItem(node)
                node.setPos(x, y)
            _post_scene_geometry_refresh(node)
            if hasattr(node, "_eval_pending"):
                node._eval_pending = False
        except Exception as exc:  # noqa: BLE001 - one node must not abort the batch
            log.error(f"UndoManager: failed to restore {op.class_name} ({op.uid[:8]}): {exc}")

    def _drop(self, uid: str) -> None:
        """Remove the canvas node of a node the document removed (R5d-6)."""
        node = self._canvas.canvas_engine.node_of(uid)
        if node is None:
            return
        if hasattr(self._canvas, "remove_node"):
            self._canvas.remove_node(node)
        else:
            self._canvas.removeItem(node)

    def _show_ports(self, op: Any) -> None:
        """Make the scene's port match an applied port op (R5d-5): the port
        added at the end of its side, or removed with its traces."""
        node = self._canvas.canvas_engine.node_of(op.uid)
        if node is None:
            return
        name, datatype, output, description = op.port
        side = node.outputs if output else node.inputs
        present = any(p.name == name for p in side)
        if op.kind == "add_port" and not present:
            getattr(node, "add_output" if output else "add_input")(name, datatype, description)
        elif op.kind == "remove_port" and present:
            node.remove_port(name, is_output=output)
        link = getattr(node, "_engine_link", None)
        if link is not None:
            link.forget_ports()

    def _pump(self) -> None:
        """Widgets follow the parameters an applied op set (R5d-2)."""
        canvas_engine = getattr(self._canvas, "canvas_engine", None)
        if canvas_engine is None:
            return
        for node, name, value in canvas_engine.pump():
            uid = get_node_uid(node)
            if uid:
                self._widget_baselines[(uid, name)] = value

    def _refresh_baselines_for_command(self, cmd: UndoCommand) -> None:
        # A native value change is shown as a WidgetValueCommand, which the
        # base class handles; a bare DocChange is its fallback.
        if isinstance(cmd, DocChange):
            # As for a WidgetValueCommand: the baseline is the old value.
            if cmd.inverse.kind == "set_param":
                self._widget_baselines[(cmd.inverse.uid, cmd.inverse.name)] = cmd.inverse.value
            return
        super()._refresh_baselines_for_command(cmd)

    def begin_macro(self, label: str = "") -> None:
        self._h.begin_macro(label)

    def end_macro(self) -> None:
        self._h.end_macro()
        self._poke()

    def _begin_auto_macro(self, label: str) -> None:
        self._h.begin_macro(label)
        self._h.end_macro()

    def _force_close_macro(self) -> None:
        self._h.force_close_macro()
        self._drain()

    _finalize_macro = _force_close_macro

    def _close_merge_window(self) -> None:
        self._h.close_merge_window()

    def _open_merge_window(self) -> None:  # the history opens it itself
        pass

    _restart_merge_window = _open_merge_window

    # ── undo / redo ───────────────────────────────────────────────────

    @staticmethod
    def _entry_command(entry) -> UndoCommand:
        """One command for one history entry, as the Python stack held it.

        A merged change keeps its first command as the inverse and the
        latest as the forward operation; folding the latter into the
        former (``mergeWith``) is what the Python manager did in place.
        """
        label, pairs = entry
        commands = []
        for inverse, forward in pairs:
            if isinstance(inverse, list):
                # A change made of native ops (R5d): shown as the command it
                # replaced, so the stack keeps its shape.
                commands.extend(_legacy_views(label, inverse, forward))
                continue
            if forward is not inverse:
                inverse.try_merge(forward)
            commands.append(inverse)
        if len(commands) == 1:
            return commands[0]
        return CompoundCommand(commands, label)

    def _apply(self, redo: bool) -> bool:
        self._h.force_close_macro()
        self._drain()
        entries = self._h.entries(redo=redo)
        if not entries:
            _dbg(f"{'redo' if redo else 'undo'}: nothing")
            return False
        cmd = self._entry_command(entries[-1])
        ops = self._h.redo(self._now()) if redo else self._h.undo(self._now())
        if ops is None:
            return False
        self._refresh_baselines_for_command(cmd)
        from contextlib import nullcontext
        from weave.evalcontext import ensure_eval_context
        # Bringing nodes back runs inside a restore batch, as
        # RemoveNodesCommand.undo did: no evaluation storm before their
        # connections are rebuilt; their _post_init_eval runs after it.
        rebuilding = not redo and any(_is_doc_op(op) and op.kind == "add_node" for op in ops)
        batch = (ensure_eval_context(self._canvas).restore_batch() if rebuilding
                 else nullcontext())
        try:
            with batch:
                for op in ops:
                    if _is_doc_op(op):
                        # A native op (R5d): the history applies it to the
                        # engine, with the engine locked for this op alone;
                        # then the scene follows what it changed.
                        if op.kind == "remove_node":
                            self._before_remove(op)
                        self._h.apply(op)
                        self._show_op(op)
                    elif redo:
                        op.redo(self._canvas)
                    else:
                        op.undo(self._canvas)
        except Exception as e:
            log.error(f"{'Redo' if redo else 'Undo'} failed: {e}")
            if redo:
                self._h.redo_failed()
            else:
                self._h.undo_failed()
            self._drain()
            return False
        _dbg(f"{'redo' if redo else 'undo'} OK: {cmd.description}")
        self._drain()
        self._poke()
        return True

    def undo(self) -> bool:
        return self._apply(redo=False)

    def redo(self) -> bool:
        return self._apply(redo=True)

    # ── state ─────────────────────────────────────────────────────────

    @property
    def next_undo_description(self) -> str:
        return self._h.next_undo_label

    @property
    def next_redo_description(self) -> str:
        return self._h.next_redo_label

    @property
    def can_undo(self) -> bool:
        return self._h.can_undo

    @property
    def can_redo(self) -> bool:
        return self._h.can_redo

    @property
    def is_dirty(self) -> bool:
        return self._h.is_dirty

    @property
    def generation(self) -> int:
        return self._h.generation

    @property
    def revision(self) -> int:
        return self._h.revision

    @property
    def in_macro(self) -> bool:
        return self._h.in_macro

    def mark_clean(self) -> None:
        self._h.mark_clean()
        self._drain()

    def mark_dirty(self) -> None:
        self._h.mark_dirty()
        self._drain()

    def clear(self) -> None:
        self._timer.stop()
        self._h.clear()
        self._disconnect_all_cores()
        self._widget_baselines.clear()
        self._active_node_uuids.clear()

    # ── views of the Python manager's fields ──────────────────────────

    @property
    def _undo_stack(self) -> _StackView:
        return _StackView(self, redo=False)

    @property
    def _redo_stack(self) -> _StackView:
        return _StackView(self, redo=True)

    @property
    def _deferred_pushes(self) -> List[UndoCommand]:
        return self._h.deferred()

    @property
    def _restoring(self) -> bool:
        return self._h.restoring

    @_restoring.setter
    def _restoring(self, value: bool) -> None:
        """Ignored: the history alone decides when a restore ends."""

    # The Python manager's quiescence tick is the history's last restore
    # phase; both read as "restoring".
    _quiescence_pending = _restoring

    @property
    def _in_macro(self) -> bool:
        return self._h.in_macro

    @_in_macro.setter
    def _in_macro(self, value: bool) -> None:
        if value:
            self._h.begin_macro("")
        else:
            self._force_close_macro()

    @property
    def _merge_open(self) -> bool:
        return self._h.merge_window_open

    @property
    def _max_fence_retries(self) -> int:
        return self._h.fence_budget_ms // _FENCE_WAIT_INTERVAL_MS

    @_max_fence_retries.setter
    def _max_fence_retries(self, retries: int) -> None:
        self._h.fence_budget_ms = int(retries) * _FENCE_WAIT_INTERVAL_MS
