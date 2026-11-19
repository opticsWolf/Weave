# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

EvaluationContext — the single owner of scene-wide evaluation state.

Historically the eval fence (``scene._eval_fence``) and the restore
flag (``scene._restoring``) were ad-hoc attributes injected onto the
``QGraphicsScene`` and read with ``getattr`` defaults from eleven
different modules.  This class encapsulates both with real invariants:

* ``hold(owner, label)`` — one evaluation's :class:`FenceHold`. It is
  released by ``release()``, by leaving a ``with`` block, or when the
  hold is collected; releasing twice is harmless, so one path can never
  release another's token. Each hold records its owner, what it is for
  and since when (:meth:`EvaluationContext.holders`).
* ``acquire()`` / ``release()`` — the older anonymous counter, kept for
  callers outside Weave. ``release()`` never lets it go negative.
* :attr:`released` fires on every release, :attr:`idle` when the fence
  returns to zero.
* ``restore_batch()`` — re-entrant context manager marking a batch
  restore (deserialize, clone, undo/redo) so restore-aware code can
  suppress premature evaluations.
* ``force_reset()`` — circuit-breaker escape hatch for a leaked
  fence; logs loudly so leaks stay visible.

The context lives on the scene as ``scene.eval_context``.  Use
:func:`ensure_eval_context` from code that may run on a plain
``QGraphicsScene`` (tests, demos) — it attaches a context on demand.
"""

from __future__ import annotations

import itertools
import time
import weakref
from contextlib import contextmanager
from typing import Any, Callable, Dict, Iterator, List, Optional, Tuple

from PySide6.QtCore import QObject, Signal

from weave.logger import get_logger

log = get_logger("EvalContext")


def _describe(owner: Any) -> str:
    """``"Title (a3f2c1d0)"`` for a node, the class name otherwise."""
    if owner is None:
        return "host"
    try:
        getter = getattr(owner, "_get_title_text", None)
        candidates = (getter() if callable(getter) else None,
                      getattr(owner, "name", None), getattr(owner, "title", None))
        title = next((v for v in candidates if isinstance(v, str) and v), "")
        uid = owner.get_uuid_string()[:8] if hasattr(owner, "get_uuid_string") else ""
    except (RuntimeError, AttributeError):
        title, uid = "", ""
    name = title or type(owner).__name__
    return f"{name} ({uid})" if uid else name


class FenceHold:
    """One evaluation's hold on an :class:`EvaluationContext` fence.

    Released by :meth:`release`, by leaving a ``with`` block, or -- as a
    safety net -- when the hold itself is collected. Releasing is
    idempotent: a second release, or a release after a ``force_reset``,
    does nothing, so no path can release a token it does not own.
    """

    __slots__ = ("_ctx_ref", "id", "label", "__weakref__")

    def __init__(self, ctx: Optional["EvaluationContext"], hold_id: int, label: str) -> None:
        self._ctx_ref = weakref.ref(ctx) if ctx is not None else None
        self.id = hold_id
        self.label = label

    @classmethod
    def none(cls) -> "FenceHold":
        """A hold on nothing (a node outside any scene)."""
        return cls(None, -1, "")

    @property
    def held(self) -> bool:
        ctx = self._ctx_ref() if self._ctx_ref is not None else None
        return ctx is not None and ctx._has(self.id)

    def release(self) -> bool:
        """Give the token back; ``True`` if this call released it."""
        ref, self._ctx_ref = self._ctx_ref, None
        ctx = ref() if ref is not None else None
        if ctx is None:
            return False
        try:
            return ctx._drop(self.id)
        except RuntimeError:          # the scene's C++ half is gone
            return False

    def __enter__(self) -> "FenceHold":
        return self

    def __exit__(self, *exc: Any) -> None:
        self.release()

    def __del__(self) -> None:
        if self._ctx_ref is not None:
            try:
                if self.release():
                    log.warning("fence hold '%s' was released by collection; "
                                "its owner never released it", self.label)
            except Exception:          # noqa: BLE001 - never raise from __del__
                pass


class EvaluationContext(QObject):
    """Owns the eval fence and the batch-restore flag for one scene."""

    #: Emitted when the fence count returns to zero.
    idle = Signal()
    #: Emitted on every release: something finished (undo wakes on it).
    released = Signal()

    def __init__(self, parent: Optional[QObject] = None) -> None:
        super().__init__(parent)
        self._raw: int = 0
        # hold id -> (owner weakref or None, owner class name, label, since);
        # the full description is built only when someone asks (holders()).
        self._holds: Dict[int, Tuple[Optional[weakref.ref], str, str, float]] = {}
        self._ids = itertools.count()
        self._restore_depth: int = 0
        # An attached weave_rs.Engine whose job tokens are part of this
        # fence (WEAVE_RUST_CANVAS), and how to find the node of a token.
        self._engine: Any = None
        self._node_of: Callable[[str], Any] = lambda uid: None
        # Engine releases inside a synchronous pull, told once at its end.
        self._release_batch: int = 0
        self._release_pending: bool = False

    # ── Fence ────────────────────────────────────────────────────────

    @property
    def count(self) -> int:
        """Number of currently held fence tokens."""
        return self._raw + len(self._holds) + self._engine_count()

    # ── engine jobs (WEAVE_RUST_CANVAS) ──────────────────────────────

    def attach_engine(self, engine: Any, node_of: Callable[[str], Any]) -> None:
        """Count *engine*'s job tokens as part of this fence.

        A job's token is released when the job is finished or abandoned
        (``weave_core::fence``): it cannot leak. *node_of* maps a token's
        node uid to the canvas node, for attribution and scoping.
        """
        self._engine = engine
        self._node_of = node_of

    def _engine_count(self) -> int:
        engine = self._engine
        return engine.fence_count() if engine is not None else 0

    def _engine_tokens(self) -> List[Tuple[Optional[str], str, float]]:
        engine = self._engine
        return engine.fence_tokens() if engine is not None else []

    def engine_released(self) -> None:
        """An engine job was finished or abandoned: wake the waiters."""
        if self._release_batch:
            self._release_pending = True
            return
        self._released()

    def begin_release_batch(self) -> None:
        """Hold back the engine releases until :meth:`end_release_batch`,
        then tell the waiters once.

        A synchronous pull runs one job after another on this thread: no
        waiter can run between them, so N ``released`` / ``idle`` signals
        tell it nothing one would not (the Python path takes no token for
        a synchronous evaluate and emits none). Nests; only the outermost
        end emits. Plain calls, not a context manager: this is on the
        per-node path of every pull. Pair them with ``try`` / ``finally``.
        """
        self._release_batch += 1

    def end_release_batch(self) -> None:
        self._release_batch -= 1
        if not self._release_batch and self._release_pending:
            self._release_pending = False
            self._released()

    def engine_tokens_of(self, owner: Any) -> int:
        """Engine job tokens held for *owner*."""
        return sum(1 for uid, *_ in self._engine_tokens()
                   if uid is not None and self._node_of(uid) is owner)

    @property
    def is_idle(self) -> bool:
        return self.count == 0

    def hold(self, owner: Any = None, label: str = "evaluate") -> FenceHold:
        """Hold the fence for *owner* until the returned hold is released."""
        hold_id = next(self._ids)
        try:
            ref: Optional[weakref.ref] = weakref.ref(owner) if owner is not None else None
        except TypeError:
            ref = None
        kind = type(owner).__name__ if owner is not None else "host"
        self._holds[hold_id] = (ref, kind, label, time.monotonic())
        return FenceHold(self, hold_id, label)

    def _has(self, hold_id: int) -> bool:
        return hold_id in self._holds

    def _drop(self, hold_id: int) -> bool:
        if self._holds.pop(hold_id, None) is None:
            return False
        self._released()
        return True

    def _released(self) -> None:
        self.released.emit()
        if self.count == 0:
            self.idle.emit()

    def count_where(self, keep: Callable[[Any], bool]) -> int:
        """Tokens that *keep* accepts, by owner (a scoped fence).

        *keep* sees each live owner. Anonymous tokens, host holds (no
        owner) and holds whose owner has died always count: nothing is
        known about what they hold up.
        """
        n = self._raw
        for ref, *_ in self._holds.values():
            owner = ref() if ref is not None else None
            if owner is None or keep(owner):
                n += 1
        for uid, *_ in self._engine_tokens():
            owner = self._node_of(uid) if uid is not None else None
            if owner is None or keep(owner):
                n += 1
        return n

    def held_by(self, owner: Any) -> int:
        """How many holds *owner* has (the node's ``_fence_token``)."""
        return sum(1 for ref, *_ in self._holds.values()
                   if ref is not None and ref() is owner)

    def release_owner(self, owner: Any) -> int:
        """Release every hold of *owner* (a node being removed)."""
        ids = [i for i, (ref, *_) in self._holds.items()
               if ref is not None and ref() is owner]
        for i in ids:
            self._holds.pop(i, None)
        if ids:
            self._released()
        return len(ids)

    def holders(self) -> List[Dict[str, Any]]:
        """Who holds the fence, longest-held first.

        ``owner_alive`` is ``False`` for a hold whose owner has been
        collected -- a provable leak. Anonymous ``acquire()`` tokens are
        reported as one entry with ``owner`` ``None``.
        """
        now = time.monotonic()
        out = []
        for ref, kind, label, since in self._holds.values():
            owner = ref() if ref is not None else None
            alive = ref is None or owner is not None
            desc = _describe(owner) if owner is not None else kind
            out.append({"owner": desc, "label": label, "held_for": now - since,
                        "owner_alive": alive})
        for uid, label, held_for in self._engine_tokens():
            owner = self._node_of(uid) if uid is not None else None
            out.append({"owner": _describe(owner) if owner is not None else "engine",
                        "label": label, "held_for": held_for, "owner_alive": True})
        out.sort(key=lambda h: -h["held_for"])
        if self._raw:
            out.append({"owner": None, "label": f"{self._raw} anonymous token(s)",
                        "held_for": None, "owner_alive": False})
        return out

    def describe_holders(self, limit: int = 5) -> str:
        """``"Fetch (a3f2c1d0) worker 9.8s, 2 anonymous token(s)"``."""
        parts = []
        for h in self.holders()[:limit]:
            if h["owner"] is None:
                parts.append(h["label"])
            else:
                dead = "" if h["owner_alive"] else ", owner gone"
                parts.append(f"{h['owner']} {h['label']} {h['held_for']:.1f}s{dead}")
        return ", ".join(parts) or "nobody"

    def acquire(self) -> None:
        """Take one anonymous fence token. Prefer :meth:`hold`."""
        self._raw += 1

    def release(self) -> None:
        """Return one anonymous token; emits :attr:`idle` at zero.

        Releasing with no anonymous token held is logged (it indicates an
        acquire/release imbalance) but does not go negative.
        """
        if self._raw <= 0:
            log.warning("EvaluationContext.release() called while idle — "
                        "acquire/release imbalance upstream.")
            self._raw = 0
            return
        self._raw -= 1
        self._released()

    def reclaim_leaks(self, scene: Any = None, reason: str = "") -> int:
        """Release exactly the tokens that provably hold nothing up.

        A spent fence budget used to walk the scene and, if no node in it
        counted a token, zero the whole fence. Every hold now says whose it
        is, so the repair can be exact. Reclaimed:

        * anonymous ``acquire()`` tokens (nothing says what they are for);
        * holds whose owner has been collected;
        * holds of a node that is no longer in *scene* (a removed node's
          holds are released when it leaves; one still held is stranded).

        Kept: holds of live nodes in the scene (a long compute is not a
        leak) and engine job tokens (released with their job; they cannot
        leak). Returns how many were reclaimed.
        """
        dead = []
        for hold_id, (ref, _kind, _label, _since) in self._holds.items():
            if ref is None:
                continue
            owner = ref()
            if owner is None:
                dead.append(hold_id)
                continue
            if scene is not None:
                try:
                    home = owner.scene() if hasattr(owner, "scene") else scene
                except RuntimeError:
                    home = None
                if home is not scene:
                    dead.append(hold_id)
        count = self._raw + len(dead)
        if count == 0:
            return 0
        log.error("EvaluationContext.reclaim_leaks: releasing %d stranded fence "
                  "token(s)%s [%s]", count, f" ({reason})" if reason else "",
                  self.describe_holders())
        self._raw = 0
        for hold_id in dead:
            self._holds.pop(hold_id, None)
        self._released()
        return count

    def force_reset(self, reason: str = "") -> None:
        """Circuit breaker: zero a leaked fence and emit :attr:`idle`.

        Only for recovery paths (e.g. UndoManager's stuck-fence
        breaker).  Logs at error level so leaks remain visible. Holds
        dropped here release as no-ops later.
        """
        leaked = self._raw + len(self._holds)
        if leaked != 0:
            # Engine job tokens are not touched: they belong to running jobs
            # and are released when those finish (they cannot leak).
            log.error("EvaluationContext.force_reset: clearing %d leaked "
                      "fence token(s)%s [%s]", leaked,
                      f" ({reason})" if reason else "", self.describe_holders())
            self._raw = 0
            self._holds.clear()
            self._released()

    # ── Restore flag ─────────────────────────────────────────────────

    @property
    def is_restoring(self) -> bool:
        return self._restore_depth > 0

    @contextmanager
    def restore_batch(self) -> Iterator[None]:
        """Mark a batch restore; re-entrant (nested batches stack)."""
        self._restore_depth += 1
        try:
            yield
        finally:
            self._restore_depth -= 1


def get_eval_context(scene: Optional[QObject]) -> Optional[EvaluationContext]:
    """Return the scene's :class:`EvaluationContext`, or ``None``."""
    if scene is None:
        return None
    ctx = getattr(scene, "eval_context", None)
    return ctx if isinstance(ctx, EvaluationContext) else None


def ensure_eval_context(scene: QObject) -> EvaluationContext:
    """Return the scene's context, attaching a new one if absent.

    Lets fence-aware nodes work on plain ``QGraphicsScene`` instances
    (tests, demos) that were never constructed as a weave ``Canvas``.
    """
    ctx = get_eval_context(scene)
    if ctx is None:
        ctx = EvaluationContext(scene)
        # Dynamic attribute by design: plain scenes gain the context.
        scene.eval_context = ctx  # type: ignore[attr-defined]
    return ctx
