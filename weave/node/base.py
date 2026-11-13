# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

BaseControlNode: dataflow logic (dirty propagation, caching, state
handling, streaming/pulse channels) layered on top of the visual Node.
"""

from __future__ import annotations

import os
import sys
import time
import weakref
from typing import Any, Dict, List, Optional, ClassVar, Callable, Tuple, Type, TYPE_CHECKING

from pathlib import Path

from PySide6.QtCore import Qt, Signal, Slot, QTimer, QObject
from PySide6.QtWidgets import QApplication, QGraphicsScene, QGraphicsView
from PySide6.QtGui import QColor, QPainter

from weave.contracts import StreamReceiver, PulseReceiver, WidgetCoreLike
from weave.evalcontext import (
    EvaluationContext, FenceHold, ensure_eval_context, get_eval_context,
)
from weave.engine.scene_scheduler import get_scene_scheduler
from weave.node.core import Node
from weave.node.enums import NodeState, VerticalSizePolicy, DisabledBehavior
from weave.panel.dock_properties import DockProperties

if TYPE_CHECKING:
    from weave.node.port_registry import PortType

# ─────────────────────────────────────────────────────────────────────────────
# EXPORT FACADE
# ─────────────────────────────────────────────────────────────────────────────
__all__ = [
    # Core Base Classes
    "BaseControlNode",
    "ActiveNode",
    "ManualNode",

    # Re-exported structural enums for clean facade imports by node authors
    "NodeState",
    "VerticalSizePolicy",
    "DisabledBehavior",
]

from weave.logger import get_logger
log = get_logger("BaseNode")

_DEBUG = os.environ.get("WEAVE_DEBUG", "0") == "1"

#: Dependency-barrier fallback re-check interval (P4.1).  A node waiting for
#: upstream to finish wakes event-driven off the upstream's ``compute_finished``
#: signal; this per-node timer is the safety net for non-threaded blockers and
#: any missed signal, so a blocked node re-checks at most ~4×/s instead of the
#: old ~60×/s poll.
_BARRIER_FALLBACK_MS = 250

def _dbg(msg: str) -> None:
    """Module-local debug printer for verbose evaluation tracking."""
    if _DEBUG:
        print(f"[BaseNode] {msg}", flush=True)
    log.debug(msg)


# The dataflow semantics live in the Qt-free engine core; the Qt layer
# subclasses it.  CacheEntry and DisabledMarker are re-exported here so
# existing `from weave.node.base import CacheEntry` imports keep working.
from weave.engine.dataflow import CacheEntry, DataFlowCore, DisabledMarker, is_exec_port  # noqa: F401


class NodeDataFlow(DataFlowCore):
    """Qt-layer name for :class:`weave.engine.dataflow.DataFlowCore`.

    Kept as a distinct subclass so existing imports, subclass checks
    (e.g. ``isinstance(src_node, NodeDataFlow)``), and
    ``NodeDataFlow.set_dirty(self, ...)`` super-calls in
    ``ThreadedNode`` continue to work unchanged.
    """


# ─────────────────────────────────────────────────────────────────────────────
# Streaming + pulse cross-thread bouncer
# ─────────────────────────────────────────────────────────────────────────────

class _StreamSignaller(QObject):
    """Bounces ``emit_stream`` and ``pulse`` calls from any thread → main thread.

    Both signals are connected via ``Qt.QueuedConnection`` on the owning
    node so dispatch always lands in the main thread's event loop —
    safe to call from a ``ThreadedNode`` worker, a sync slot, or
    anywhere else.
    """
    streamed = Signal(str, object)   # (port_name, value)
    pulsed = Signal(str, object)     # (port_name, payload)


class BaseControlNode(Node, NodeDataFlow):
    """Hybrid Node: Combines UI (Node) with Logic (NodeDataFlow).

    Class-Level Metadata (override in subclasses):
        node_class:        Category string for registry tree (e.g. "Math").
        node_subclass:     Subcategory string (e.g. "Trigonometry").
        node_name:         Human-readable display name shown in menus.
                           Falls back to ``__name__`` if ``None``.
        node_description:  Short one-liner describing what the node does.
                           Searched by the registry and shown in tooltips.
        node_tags:         List of keywords for search relevance.

        node_icon:         Icon name to be provided to Node Icon Provider
        node_class_icon:   Class-level icon name
        node_subclass_icon: Subclass-level icon name
        node_icon_path:    Base path for node icons, can be set individually
                           by costume nodes
        dock_properties:   Optional ``DockProperties`` instance that defines
                           allowed dock areas, size constraints, and dock
                           feature flags for static dock panels created
                           from this node.  ``None`` means all defaults.
        node_deprecated:   True when the node is kept only so saved scenes keep loading
                           (it is hidden from the add-node palette and the linter warns).
                           Remove the class in the release after.
        vertical_size_policy:
                           Controls whether the node shrinks vertically
                           when content is removed.
                           ``VerticalSizePolicy.GROW_ONLY`` (default) —
                           height only increases, user-set height is
                           preserved.
                           ``VerticalSizePolicy.FIT`` — height always
                           matches the minimum required, so removing
                           a port or hiding a widget shrinks the node.

    Example::

        @register_node
        class ImageBlurNode(ThreadedNode):
            node_class       = "Image"
            node_subclass    = "Filter"
            node_name        = "Gaussian Blur"
            node_description = "Applies a gaussian blur to the input image."
            node_tags        = ["blur", "smooth", "filter", "gaussian"]
            node_icon        = "blur"
            node_class_icon  = "class_icon"
            node_subclass_icon  = "sub_class_icon"
            node_icon_path   =   r"path/to/icon"
            dock_properties  = DockProperties(
                allowed_areas=Qt.DockWidgetArea.LeftDockWidgetArea
                            | Qt.DockWidgetArea.RightDockWidgetArea,
                min_width=250,
                preferred_area=Qt.DockWidgetArea.RightDockWidgetArea,
            )
            # Node shrinks when ports are removed or hidden
            vertical_size_policy = VerticalSizePolicy.FIT
    """
    node_class: ClassVar[str] = "Basic"
    node_subclass: ClassVar[str] = "Basic"
    node_name: ClassVar[Optional[str]] = None
    node_description: ClassVar[Optional[str]] = None
    node_tags: ClassVar[Optional[List[str]]] = None
    node_icon: ClassVar[Optional[str]] = "node"
    node_class_icon: ClassVar[Optional[str]] = "node"
    node_subclass_icon: ClassVar[Optional[str]] = "node"
    # parent.parent → the top-level ``weave`` package dir; this module moved
    # from the flat root into weave/node/ (25288ef) and the single ``.parent``
    # silently pointed at the nonexistent weave/node/resources ever since.
    node_icon_path: ClassVar[Optional[str]] = str(Path(__file__).parent.parent / "resources" / "node_icons")
    dock_properties: ClassVar[Optional[DockProperties]] = None
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY
    #: Kept only for saved scenes: the add-node palette skips it, the
    #: linter warns (WV523), and the class goes away one release later.
    node_deprecated: ClassVar[bool] = False

    # ── Version metadata (docs/HOT_RELOAD_PLAN.md §3.1) ─────────────
    # Defaults describe today's behaviour, so every existing node class
    # stays valid without being touched and every pre-versioning file
    # loads EXACT.  Override in a subclass only when its state changes.
    #
    #   node_version    monotonic int, bumped on ANY change worth naming
    #                   (behaviour, layout, docs).  Never parsed, only
    #                   compared: older, same, or newer.
    #   node_state_api  the *compatibility* number, bumped ONLY when
    #                   previously saved state can no longer be restored
    #                   as-is.  A file is compatible iff its state_api
    #                   equals the class's; anything else routes through
    #                   migrate_state().
    #   node_supersedes old class names this class adopts, so a rename is
    #                   a migration rather than a disappearance.
    #   node_renamed_ports  old port name -> the port that replaced it, so
    #                   a saved wire into a renamed or merged port lands on
    #                   its successor instead of being dropped.  Several
    #                   old names may share one successor; the wires they
    #                   carried then collapse into one.  The saved port
    #                   list is the node's own business: migrate_state()
    #                   must rewrite it, or the old port is rebuilt.
    node_version: ClassVar[int] = 1
    node_state_api: ClassVar[int] = 1
    node_supersedes: ClassVar[Tuple[str, ...]] = ()
    node_renamed_ports: ClassVar[Dict[str, str]] = {}

    data_updated = Signal()

    # ── Streaming + pulse public signals ───────────────────────────
    # Local listeners (node body widgets, panel mirrors) can subscribe
    # to these to react to stream/pulse events without participating
    # in the graph dispatch.
    node_streamed = Signal(str, object)   # (port_name, value)
    node_pulsed = Signal(str, object)     # (port_name, payload)

    #: Emitted on the main thread when compute() raises.  Carries a
    #: short error message; the full traceback is on ``last_error``.
    node_error = Signal(str)

    def __init__(self, title: str, **kwargs):
        Node.__init__(self, title, **kwargs)
        NodeDataFlow.__init__(self)

        self._vertical_size_policy = type(self).vertical_size_policy

        # Optional WidgetCore; node subclasses assign it when they
        # build their widget layout.
        self._widget_core: Optional[WidgetCoreLike] = getattr(
            self, '_widget_core', None)

        # Fence holds are FenceHold objects owned by whoever runs the
        # evaluation (a with-block, a worker); the context attributes them
        # to this node (_fence_token counts them). The legacy
        # _increment/_decrement pair keeps its holds in a stack here.
        self._eval_pending: bool = False
        self._legacy_fence_holds: List[Any] = []
        # Weak ref to the EvaluationContext we acquired from, so we can
        # release even after removal from the scene.
        self._fence_ctx_ref: Optional[weakref.ref] = None

        # Dependency-barrier wait state (P4.1): upstream nodes whose
        # ``compute_finished`` we are subscribed to while blocked, plus a
        # lazily-created per-node fallback timer.  See _defer_at_barrier.
        self._barrier_waits: List[Any] = []
        self._barrier_timer: Optional[QTimer] = None

        # ── Streaming + pulse infrastructure ─────────────────────
        # Both channels share one QObject so cross-thread bouncing is
        # done by Qt's queued-connection machinery exactly once.
        self._stream_signaller = _StreamSignaller()
        self._stream_signaller.streamed.connect(
            self._on_stream_dispatch,
            Qt.ConnectionType.QueuedConnection,
        )
        self._stream_signaller.pulsed.connect(
            self._on_pulse_dispatch,
            Qt.ConnectionType.QueuedConnection,
        )
        self._stream_throttle: Dict[str, float] = {}     # port_name → last emit ms
        self._stream_min_interval_ms: int = 50            # default ~20 fps

        self.port_removed.connect(self._on_port_removed)
        QTimer.singleShot(0, self._post_init_eval)

    def _post_init_eval(self) -> None:
        if not self._is_scene_valid():
            return
        if not self._manual_mode:
            self.set_dirty("init")

    def _is_scene_valid(self) -> bool:
        try:
            return self.scene() is not None
        except RuntimeError:
            return False

    def _is_restoring(self) -> bool:
        """Whether the owning canvas is in the middle of a state restore.

        Read once at the top of any code path that could schedule
        evaluation, dispatch a stream/pulse frame, or react to user
        input — those paths must short-circuit while the canvas is
        replaying serialized state so that batch deserialize / clone /
        undo-redo don't trip a storm of premature evaluations.

        The flag lives on the scene's :class:`EvaluationContext`
        rather than on individual nodes because restore is a scene-
        wide event: the serializer enters ``restore_batch()`` once for
        the whole batch.  If the node has no scene yet (e.g. a
        free-floating clone before ``add_node``) we treat that as
        "not restoring" — restore-aware suppression only matters once
        the node is wired into the scene.

        Returns:
            ``True`` if a scene is attached and its evaluation context
            is inside a restore batch; ``False`` otherwise (including
            when the C++ scene side has been deleted out from under us).
        """
        try:
            ctx = get_eval_context(self.scene())
        except RuntimeError:
            return False
        return ctx.is_restoring if ctx is not None else False

    def _update_colors(self, is_selected: bool):
        super()._update_colors(is_selected)
        wc = getattr(self, '_widget_core', None)
        if wc is not None:
            wc.apply_node_palette(
                self.header._bg_color,
                self.body._bg_color,
            )

    def set_state(self, state: NodeState) -> None:
        """Override to integrate state changes with dataflow logic.

        IMPORTANT: Do NOT set self._state here before calling super().
        NodePortsMixin.set_state() owns the self._state assignment and uses
        the current (old) value to detect whether a real transition is
        occurring.  If we stomp self._state first, its guard:

            if old_state == state: return

        evaluates True immediately and the entire visual pipeline is skipped:
        _apply_state_visuals(), sync_state_slider() (animation + color), and
        all update() calls are never reached.

        Execution order:
        1. Guard + capture old_state (we read self._state while it is still OLD).
        2. Pre-transition dataflow work that must happen BEFORE the visual update.
        3. super().set_state(state) — sets self._state, applies visuals, animates
           the slider, emits state_changed.
        4. Post-transition dataflow logic that needs the new self._state in place.
        5. Notify downstream nodes.
        """
        if self._state == state:
            return

        old_state = self._state
        # NOTE: Do NOT write self._state here.  super().set_state() owns that
        # assignment (NodePortsMixin line: self._state = state).

        # --- STEP 2: Pre-transition work ---

        # Pulse animation from NodePulseAnimMixin (always in Node's MRO)
        if state == NodeState.COMPUTING:
            self._start_computing_pulse()
        elif old_state == NodeState.COMPUTING:
            self._stop_computing_pulse()

        # Preserve cache snapshot before entering DISABLED so that
        # USE_LAST_VALID can serve the final good values downstream.
        if state == NodeState.DISABLED:
            self._preserve_valid_values()  # From NodeDataFlow

        # --- STEP 3: Visual update (sets self._state, animates slider, repaints) ---
        super().set_state(state)

        # --- STEP 4: Post-transition dataflow logic ---
        self._handle_state_transition(old_state, state)

        # --- STEP 5: Notify downstream nodes ---
        self._notify_downstream_state_change(state)

    def _set_derived_state(self, state: NodeState) -> None:
        """Visual-only switch to/from a derived state (ERROR).

        Runs the ``NodePortsMixin`` visual pipeline (overlay, slider,
        ``state_changed``) but bypasses this class's dataflow cascade
        (``_handle_state_transition`` / downstream notification) — a
        derived state describes the last run's outcome, it must not
        re-schedule evaluations.
        """
        if self._state == state:
            return
        # Bypass BaseControlNode.set_state — go straight to the visual layer.
        super().set_state(state)

    def _handle_state_transition(self, old_state: NodeState, new_state: NodeState) -> None:
        """Handle specific state transition logic.

        State Transition Matrix:
        ┌──────────────┬────────────────┬────────────────┬────────────────┐
        │ FROM | TO    │ NORMAL         │ DISABLED       │ PASSTHROUGH    │
        ├──────────────┼────────────────┼────────────────┼────────────────┤
        │ NORMAL       │ -              │ preserve+notify│ clear+reeval   │
        │ DISABLED     │ restore+reeval │ -              │ restore+reeval │
        │ PASSTHROUGH  │ clear+reeval   │ preserve+notify│ -              │
        └──────────────┴────────────────┴────────────────┴────────────────┘

        State transitions unconditionally force ``_is_dirty = True`` and
        schedule ``_fenced_evaluate`` directly, bypassing ``set_dirty``
        whose ``NodeDataFlow.set_dirty`` guard (``if _is_dirty: return``)
        would swallow the request when the node is already dirty.  The
        cache clear + mode switch MUST trigger a fresh evaluation.
        """

        # DISABLED -> anything else: Restore and re-evaluate
        if old_state == NodeState.DISABLED:
            self._is_dirty = True
            if not self._manual_mode:
                self._schedule_eval()

        # anything -> DISABLED: Already preserved, notify downstream
        elif new_state == NodeState.DISABLED:
            self._mark_downstream_dirty("upstream_disabled")

        # NORMAL <-> PASSTHROUGH: Clear cache and re-evaluate
        elif (old_state == NodeState.NORMAL and new_state == NodeState.PASSTHROUGH) or \
             (old_state == NodeState.PASSTHROUGH and new_state == NodeState.NORMAL):
            self._cached_values.clear()
            self._is_dirty = True
            if not self._manual_mode:
                self._schedule_eval()

    def _safe_evaluate(self) -> None:
        """Evaluate with safety checks for Qt deletion."""
        if self._is_scene_valid():
            self.evaluate()

    # ==================================================================
    # Evaluation scheduling
    # ==================================================================

    def _eval_entrypoint(self) -> None:
        """The scheduled evaluation entry for this node type.

        ``BaseControlNode`` runs the fenced synchronous path;
        ``ThreadedNode`` overrides this to start its worker instead.
        Called by the scene's :class:`SceneScheduler` (or a fallback
        timer) — never call directly; go through ``_schedule_eval``.
        """
        self._fenced_evaluate()

    def _schedule_eval(self) -> None:
        """Queue this node for evaluation.

        Routes through the scene's :class:`SceneScheduler` when one
        exists (topologically ordered batch evaluation); falls back to
        a per-node 0ms timer on plain scenes.  Dependency-barrier waits
        no longer schedule here — they wait event-driven in
        :meth:`_defer_at_barrier` and re-enter through this method only
        once an upstream has actually finished.

        No scene, no evaluation.  Construction (``on_ui_change``),
        direct ``apply_port_value`` calls and widget edits on a node
        that lives outside any canvas would otherwise queue real
        worker evaluations into the void: nothing downstream to feed,
        nothing on screen to show, and a result that delivers into
        widgets the collector may already have taken by the time the
        loop pumps.  A node constructed scene-less and added to a
        canvas in the same event-loop turn is picked up by the
        ``_post_init_eval`` queued in ``__init__`` — the same gate,
        one tick later.  (``add_node`` itself does not dirty; that
        timer is what recovers the node.)

        The return sits *above* ``_eval_pending`` deliberately, so
        nothing latches.  A canvas node's construction-time
        ``on_ui_change`` reaches this method before the node has a
        scene; were the flag left set, ``_post_init_eval``'s
        ``set_dirty`` would find the node already pending and skip
        scheduling it, and the node would never evaluate at all.
        """
        if not self._is_scene_valid():
            return
        self._eval_pending = True
        try:
            scene = self.scene()
        except RuntimeError:
            return
        scheduler = get_scene_scheduler(scene)
        if scheduler is not None:
            scheduler.request_eval(self)
        else:
            QTimer.singleShot(0, self._eval_entrypoint)

    # ==================================================================
    # Fence & Barrier Management
    # ==================================================================

    def _hold_eval_fence(self, label: str = "evaluate") -> FenceHold:
        """Hold the scene's evaluation fence; the hold names this node.

        Release it with ``hold.release()`` or a ``with`` block. A hold that
        is never released is released when it is collected, and removing
        the node releases all of its holds.
        """
        try:
            scene = self.scene()
        except RuntimeError:
            return FenceHold.none()
        if scene is None:
            return FenceHold.none()
        ctx = ensure_eval_context(scene)
        # Weak ref lets cleanup release later even if the node has been
        # removed from the scene in the meantime.
        self._fence_ctx_ref = weakref.ref(ctx)
        hold = ctx.hold(self, label)
        if _DEBUG:  # hot path: skip the f-string + get_uuid_string() when off
            _dbg(f"fence hold '{label}': count={ctx.count} "
                 f"(node holds {ctx.held_by(self)}, uuid={self.get_uuid_string()[:8]})")
        return hold

    def _fence_context(self) -> Optional[EvaluationContext]:
        ctx = self._fence_ctx_ref() if self._fence_ctx_ref is not None else None
        if ctx is None:
            try:
                ctx = get_eval_context(self.scene())
            except RuntimeError:
                ctx = None
        return ctx

    @property
    def _fence_token(self) -> int:
        """Holds this node has on the fence (read by the undo leak audit)."""
        ctx = self._fence_context()
        if ctx is None:
            return 0
        try:
            return ctx.held_by(self) + ctx.engine_tokens_of(self)
        except RuntimeError:
            return 0

    def _release_all_eval_fences(self) -> None:
        """Removal: give back every hold this node has, whoever keeps it."""
        self._legacy_fence_holds.clear()
        ctx = self._fence_context()
        if ctx is not None:
            try:
                ctx.release_owner(self)
            except RuntimeError:
                pass
        self._fence_ctx_ref = None

    def _increment_eval_fence(self) -> None:
        """Legacy: take one hold, released by :meth:`_decrement_eval_fence`.

        Prefer :meth:`_hold_eval_fence`, whose hold cannot be released by
        the wrong caller.
        """
        self._legacy_fence_holds.append(self._hold_eval_fence("legacy"))

    def _decrement_eval_fence(self) -> None:
        """Legacy: release the most recent :meth:`_increment_eval_fence` hold."""
        if self._legacy_fence_holds:
            self._legacy_fence_holds.pop().release()

    def _barrier_blockers(self) -> List[Any]:
        """Upstream nodes currently preventing this node from evaluating.

        An upstream blocks if it is computing, queued for evaluation, or
        marked dirty (and will auto-evaluate).  Disabled upstreams never
        compute, so they never block.  Exec inputs carry pulses, not
        values, so their sources never block either.
        """
        blockers: List[Any] = []
        for port in self.inputs:
            if is_exec_port(port):
                continue
            for trace in port.connected_traces:
                src_port = trace.source
                if src_port is None:
                    continue
                src_node = src_port.node
                if not isinstance(src_node, DataFlowCore):
                    continue
                # 1. Disabled nodes won't compute. Safe to proceed.
                if src_node._state == NodeState.DISABLED:
                    continue
                # 2. Running / queued, or 3. dirty (about to be queued).
                if (src_node._is_computing
                        or getattr(src_node, '_eval_pending', False)
                        or (src_node._is_dirty and not src_node._manual_mode)):
                    blockers.append(src_node)
        return blockers

    def _are_inputs_ready(self) -> bool:
        """Dependency Synchronization Barrier.

        Ensures this node waits until ALL upstream dependencies have
        finished evaluating before it attempts to compute.
        """
        return not self._barrier_blockers()

    # ── Event-driven barrier wait (P4.1) ─────────────────────────────

    def _defer_at_barrier(self) -> None:
        """Wait for blocking upstreams to finish, event-driven.

        Subscribes once to each *threaded* blocker's ``compute_finished``
        (which fires on success, error, and cancel alike) so this node
        wakes the instant an upstream worker exits — instead of re-ticking
        the scheduler ~60×/s while a long worker runs.  A per-node fallback
        timer re-checks at ``_BARRIER_FALLBACK_MS`` to cover non-threaded
        blockers and any missed signal, guaranteeing forward progress.

        Note: this node is left *not* ``_eval_pending`` while it waits, so a
        normal ``set_dirty`` cascade (e.g. a sync upstream finishing and
        marking us dirty) also wakes us promptly; duplicate wakes coalesce
        in the scheduler's pending set.
        """
        self._clear_barrier_wait()
        for up in self._barrier_blockers():
            # Threaded upstreams expose compute_finished; sync ones don't
            # (they resolve via the fallback / set_dirty cascade instead).
            sig = getattr(up, 'compute_finished', None)
            if sig is not None:
                try:
                    sig.connect(self._on_barrier_wake,
                                Qt.ConnectionType.UniqueConnection)
                    self._barrier_waits.append(up)
                except (RuntimeError, TypeError):
                    pass  # already connected, or C++ side gone
        if self._barrier_timer is None:
            self._barrier_timer = QTimer(self)
            self._barrier_timer.setSingleShot(True)
            self._barrier_timer.timeout.connect(self._on_barrier_wake)
        self._barrier_timer.start(_BARRIER_FALLBACK_MS)

    def _on_barrier_wake(self) -> None:
        """A blocking upstream finished (or the fallback fired): re-check."""
        self._clear_barrier_wait()
        self._schedule_eval()

    def _clear_barrier_wait(self) -> None:
        """Drop active barrier subscriptions and stop the fallback timer."""
        for up in self._barrier_waits:
            try:
                up.compute_finished.disconnect(self._on_barrier_wake)
            except (RuntimeError, TypeError):
                pass  # already disconnected, or C++ side gone
        self._barrier_waits.clear()
        if self._barrier_timer is not None:
            self._barrier_timer.stop()

    def _fenced_evaluate(self) -> None:
        """Run evaluate with guaranteed fence cleanup and barrier synchronization.

        When the barrier is not ready the node reschedules itself for
        the next event-loop tick instead of silently dropping.  A silent
        drop would leave the node dirty with ``_eval_pending = False`` —
        if the upstream ``_mark_downstream_dirty`` recovery is never
        reached (e.g. upstream ``compute()`` throws), the node would be
        stuck showing stale cached data forever.
        """
        self._eval_pending = False
        self._clear_barrier_wait()  # drop any stale wait from a prior defer

        if not self._is_dirty or self._state == NodeState.DISABLED:
            return

        # Synchronization Barrier: wait for upstream nodes to finish.
        # If upstream is still busy, wait event-driven on their completion
        # (with a slow fallback re-check) instead of polling every frame.
        if not self._are_inputs_ready():
            self._defer_at_barrier()
            return

        with self._hold_eval_fence("evaluate"):
            self._safe_evaluate()

    def set_dirty(self, reason: str = "value_change") -> None:
        """Mark dirty with improved fence handling and dependency barrier.

        Short-circuits while the canvas is restoring (batch
        deserialize, clone, undo-redo): re-evaluating mid-restore
        would race against the connection-rebuild pass and produce
        spurious results.  Each node's ``_post_init_eval`` will
        re-fire after the canvas lifts ``_restoring``, kicking a
        coherent fresh evaluation pass through the whole graph.
        """
        if self._is_restoring():
            log.debug("set_dirty: skipped, canvas is restoring")
            return

        NodeDataFlow.set_dirty(self, reason)

        if not self._manual_mode and not self._eval_pending:
            # Fence increment happens inside _fenced_evaluate so we don't
            # hold it while waiting at the dependency barrier.
            self._schedule_eval()
        elif self._manual_mode:
            self.update()

    @classmethod
    def register_port_type(cls,
                           name: str,
                           color_index: Optional[int] = None,
                           type_id: Optional[int] = None,
                           python_type: Optional[Type] = None,
                           base_type_id: int = -1,
                           default: Any = None,
                           validator: Optional[Callable[[Any], bool]] = None,
                           formatter: Optional[Callable[[Any], str]] = None,
                           casts_to: Optional[Dict[Any, Callable[[Any], Any]]] = None) -> "PortType":
        """Register a custom port type with the global :class:`PortRegistry`.

        Thin convenience wrapper so subclasses don't have to import
        ``PortRegistry`` directly.  All arguments are forwarded verbatim.

        Args:
            name:         Unique human-readable type name (e.g. ``"Vector3"``).
            color_index:  Index into the active theme's
                          ``trace_color_palette`` (``StyleCategory.TRACE``).
                          Built-in types occupy 0–255; custom types should
                          use indices ≥256, or pass ``None`` to auto-assign
                          from the next free slot.
            type_id:      Unique numeric ID.  ``None`` auto-assigns from 200+.
            python_type:  Python type the port carries.
            base_type_id: Parent type ID for upcasting (``-1`` = no parent).
            default:      Default value or zero-arg factory.
            validator:    ``Callable[[Any], bool]`` validating values.
            formatter:    ``Callable[[Any], str]`` for UI display.
            casts_to:     ``{target_id_or_name: converter_fn}`` explicit
                          outbound casts from this type.

        Returns:
            The newly registered :class:`PortType`.

        Raises:
            ValueError: If ``name`` or ``type_id`` is already registered.
        """
        from weave.node.port_registry import PortRegistry
        return PortRegistry.register(
            name=name,
            color_index=color_index,
            type_id=type_id,
            python_type=python_type,
            base_type_id=base_type_id,
            default=default,
            validator=validator,
            formatter=formatter,
            casts_to=casts_to,
        )

    def on_port_connection_changed(self, port) -> None:
        """
        Mediator callback: Triggered by NodePort when traces are added/removed.
        Translates graph topology changes into UI state changes.
        """
        # Only input ports trigger auto-disable
        if port.is_output:
            return

        link = self._engine_state
        if link is not None:
            # The engine's wires follow the canvas at once (R5c-3), for
            # linked and foreign nodes alike (R5c-5).
            try:
                link.wires_changed(self)
            except Exception as exc:  # noqa: BLE001 - a gather wires again
                log.warning("engine: rewiring %s failed: %s", link.uid, exc)

        wc = self._widget_core
        if wc is None:
            return

        # Ask WidgetCore if this port has a matching UI widget
        binding = wc.get_binding(port.name)
        if binding is not None:
            role_name = getattr(binding.role, 'name', '')

            # If the widget acts as a fallback for an input, auto-disable it!
            if role_name in ('BIDIRECTIONAL', 'INPUT'):
                has_connections = len(port.connected_traces) > 0
                wc.set_port_enabled(port.name, not has_connections)

    def _on_port_removed(self, port) -> None:
        """Clean up dataflow artifacts with fence-tracked dirty."""
        name = getattr(port, 'name', None)
        if name is None:
            return

        # Purge dataflow caches
        self._cached_values.pop(name, None)
        self._last_valid_values.pop(name, None)
        self._port_defaults.pop(name, None)

        # Only mark dirty if the node is still in a valid scene and not computing
        if not self._is_computing and self.scene() is not None:
            self.set_dirty("port_removed")

    def on_evaluate_finished(self) -> None:
        """Callback after compute() completes."""
        if not self._is_scene_valid():
            return

        self.data_updated.emit()
        self.update()

    def on_compute_error(self, error: Exception) -> None:
        """Surface a compute() failure to UI listeners via ``node_error``."""
        if not self._is_scene_valid():
            return
        try:
            self.node_error.emit(str(error))
        except RuntimeError:
            pass

    def on_upstream_state_change(self, upstream_node: 'NodeDataFlow', new_state: NodeState) -> None:
        """React to upstream node state changes."""
        if new_state == NodeState.DISABLED:
            # Upstream disabled - we need to re-evaluate with disabled values
            self.set_dirty("upstream_disabled")
        else:
            # Upstream re-enabled or changed mode - re-evaluate
            self.set_dirty(f"upstream_{new_state.name.lower()}")

    def on_ui_change(self) -> None:
        """Hook for internal widgets to request updates."""
        self.set_dirty("ui_change")

    def on_upstream_stream(self, port_name: str, value: Any) -> None:
        """Hook: an upstream node pushed a streaming preview for the input
        bound to *port_name*.

        Default behavior: if a widget is registered for *port_name* and
        its :class:`BindingPolicy` accepts streams (the default), write
        the value into the widget without triggering ``compute()`` or
        the eval fence.

        **Subclassing for stream transformers.**  A node that wants to
        reshape an upstream stream and re-emit it (e.g. a markdown node
        that accumulates LLM tokens and emits parsed blocks) overrides
        this method, processes ``value``, and calls :meth:`emit_stream`
        on its own output port.  The node does not need to be a
        :class:`ThreadedNode` — sync transformers are first-class.

        Streaming values are **previews, never truth**.  The canonical
        value arrives through the normal evaluation path when the
        upstream worker finishes.

        Bypasses:
            * the dataflow cache (intermediate values would otherwise be
              overwritten by the final ``compute()`` result anyway).
            * the eval fence (streaming is not a graph computation).
            * ``port_value_written`` (no eval cascade).

        Honors:
            * ``BindingPolicy.accepts_stream`` on the receiving binding
              (default ``True``).  Set ``False`` to opt out per-binding.
        """
        wc = self._widget_core
        if wc is None:
            return
        try:
            wc.apply_stream(port_name, value)
        except RuntimeError:
            # WidgetCore may have been deleted during teardown.
            pass

    # ══════════════════════════════════════════════════════════════════
    # Streaming + pulse — producer side
    # ══════════════════════════════════════════════════════════════════

    def emit_stream(
        self,
        port_name: str,
        value: Any,
        throttle_ms: Optional[int] = None,
    ) -> None:
        """Push a streaming preview value through *port_name* to downstream
        subscribers.

        Safe to call from any thread — the signaller bounces dispatch
        onto the main thread via a queued connection.

        * Does **not** update this node's cache.
        * Does **not** trigger downstream ``compute()``.
        * Throttled per-port to avoid drowning the event loop;
          override ``throttle_ms`` for a specific call (``0`` disables
          throttling for this call only), or set
          ``self._stream_min_interval_ms`` to change the default.

        Use for live UI feedback during long-running computations
        (e.g. progressive parser output to a downstream display node).
        Final values still arrive through the normal evaluation path
        when the worker completes.
        """
        interval = throttle_ms if throttle_ms is not None else self._stream_min_interval_ms
        if interval > 0:
            now_ms = time.monotonic() * 1000.0
            last = self._stream_throttle.get(port_name, 0.0)
            if (now_ms - last) < interval:
                return
            self._stream_throttle[port_name] = now_ms
        signaller = self._stream_signaller
        if signaller is None:
            return
        try:
            signaller.streamed.emit(port_name, value)
        except RuntimeError:
            # Signaller's C++ side deleted (teardown while a worker that
            # ignores cancellation is still streaming) — drop the frame.
            pass

    def pulse(self, port_name: str, payload: Any = None) -> None:
        """Fire an edge-trigger event on output *port_name*.

        Each downstream node connected to this port receives an
        :meth:`on_pulse` call on the main thread.  The default
        downstream behavior is to invalidate the cache and request
        re-evaluation; :class:`ManualNode` and :class:`ThreadedManualNode`
        override :meth:`on_pulse` to start their compute cycle, so
        upstream pulses can wake manual-style nodes.

        Safe to call from any thread.  Unlike :meth:`emit_stream`,
        pulses are **not** throttled — they're discrete events.

        ``payload`` is an optional value carried alongside the event;
        pass a bool, a tuple, an enum, or whatever fits the receiver's
        :meth:`on_pulse` override.  Pass ``None`` (the default) for a
        purely void trigger.
        """
        signaller = self._stream_signaller
        if signaller is None:
            return
        try:
            signaller.pulsed.emit(port_name, payload)
        except RuntimeError:
            # Signaller's C++ side deleted during teardown — drop.
            pass

    def on_pulse(
        self,
        port_name: str,
        sender: 'BaseControlNode',
        payload: Any = None,
    ) -> None:
        """Hook: an upstream node fired :meth:`pulse` targeting our
        input *port_name*.

        Default behavior: mark this node dirty under reason
        ``f"pulse:{port_name}"``.  Auto-evaluating nodes
        (:class:`ActiveNode`, :class:`ThreadedNode`) will then run
        through their normal eval path.  Manual-style nodes override
        this to call ``self.execute()`` directly.

        Pulses always run on the main thread.  Subclasses may inspect
        ``sender`` (the originating node) and ``payload`` to decide
        what to do.
        """
        self.set_dirty(f"pulse:{port_name}")

    # ── Internal dispatch (main-thread slots) ─────────────────────

    @Slot(str, object)
    def _on_stream_dispatch(self, port_name: str, value: Any) -> None:
        """Main-thread fan-out for :meth:`emit_stream`.

        Subclasses can override to add gating (see
        :class:`ThreadedNode`, which gates on ``_is_computing``).
        """
        if self._is_restoring():
            return
        self._fan_out_stream(port_name, value)

    def _fan_out_stream(self, port_name: str, value: Any) -> None:
        """Walk *port_name*'s outgoing traces; invoke each downstream
        :meth:`on_upstream_stream` (main thread)."""
        # Local listeners (node body widgets, panel mirrors)
        self.node_streamed.emit(port_name, value)

        output_port = self._find_output_port(port_name)
        if output_port is None:
            return

        for trace in output_port.connected_traces:
            target_port = trace.target
            if target_port is None or target_port.node is None:
                continue
            target_node = target_port.node
            if not isinstance(target_node, StreamReceiver):
                continue
            try:
                target_node.on_upstream_stream(target_port.name, value)
            except Exception as e:
                log.warning(
                    f"Stream handler failed on {type(target_node).__name__}: {e}"
                )

    @Slot(str, object)
    def _on_pulse_dispatch(self, port_name: str, payload: Any) -> None:
        """Main-thread fan-out for :meth:`pulse`."""
        if self._is_restoring():
            return

        # Local listeners
        self.node_pulsed.emit(port_name, payload)

        output_port = self._find_output_port(port_name)
        if output_port is None:
            return

        for trace in output_port.connected_traces:
            target_port = trace.target
            if target_port is None or target_port.node is None:
                continue
            target_node = target_port.node
            if not isinstance(target_node, PulseReceiver):
                continue
            try:
                target_node.on_pulse(target_port.name, self, payload)
            except Exception as e:
                log.warning(
                    f"Pulse handler failed on {type(target_node).__name__}: {e}"
                )

    def _find_output_port(self, port_name: str):
        """Locate an output port by name. Override if your port lookup differs."""
        for port in self.outputs:
            if port.name == port_name:
                return port
        return None

    def cleanup(self) -> None:
        """Aggressive teardown: sever signals, clear caches, release fence (§7).

        Provides the base cleanup target that ThreadedNode.cleanup() and
        NodeManager.remove_node() expect.  Guards the super() call since
        Node (from weave.node.core) may not define cleanup() either.
        """
        # 1. Disconnect the port_removed signal we connected in __init__
        try:
            self.port_removed.disconnect(self._on_port_removed)
        except (RuntimeError, TypeError):
            pass

        # 1b. Tear down the stream signaller and its queued connections
        sig = getattr(self, '_stream_signaller', None)
        if sig is not None:
            for src, slot in (
                (getattr(sig, 'streamed', None), self._on_stream_dispatch),
                (getattr(sig, 'pulsed', None), self._on_pulse_dispatch),
            ):
                if src is None:
                    continue
                try:
                    src.disconnect(slot)
                except (RuntimeError, TypeError):
                    pass
            try:
                sig.deleteLater()
            except (RuntimeError, AttributeError):
                pass
            self._stream_signaller = None
            self._stream_throttle.clear()

        # 1c. Drop any dependency-barrier subscriptions + fallback timer
        self._clear_barrier_wait()

        # 2. Release ALL held eval-fence holds so UndoManager isn't stuck
        self._release_all_eval_fences()

        # 3. Sever WidgetCore Qt signal bindings and event filters (§7)
        wc = self._widget_core
        if wc is not None:
            try:
                wc.cleanup()
            except Exception as e:
                log.error(f"WidgetCore cleanup error in {self.__class__.__name__}: {e}")

        # 4. Clear dataflow caches to break potential reference cycles
        self._cached_values.clear()
        self._last_valid_values.clear()
        self._port_defaults.clear()

        # 5. Propagate to parent classes (Node may define its own cleanup)
        if hasattr(super(), 'cleanup'):
            super().cleanup()

    def get_state(self) -> Dict[str, Any]:
        '''Full node state: GUI (super) + widget data + dataflow metadata.

        Serialisation boundary:
            Node.get_state()          → pos, size, colors, ports, minimized
            BaseControlNode.get_state() → above + widget_data + dataflow
        '''
        state = super().get_state()

        # Widget state — exclusively via WeaveWidgetCore
        if self._widget_core is not None:
            state["widget_data"] = self._widget_core.get_state()
        else:
            state["widget_data"] = {}

        # Dataflow metadata
        state["dataflow"] = {
            "manual_mode": self._manual_mode,
            "disabled_behavior": self._disabled_behavior.name,
            "port_defaults": self._port_defaults.copy(),
        }

        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        '''Restore full node state: GUI (super) + widget data + dataflow metadata.'''
        # 1. Restore GUI state (position, size, colors, ports, minimized)
        super().restore_state(state)

        # 2. Restore widget state — exclusively via WeaveWidgetCore
        widget_data = state.get("widget_data")
        if widget_data and self._widget_core is not None:
            self._widget_core.set_state(widget_data)

        # 3. Restore dataflow metadata
        df = state.get("dataflow", {})
        if "manual_mode" in df:
            self._manual_mode = df["manual_mode"]
        if "disabled_behavior" in df:
            try:
                self._disabled_behavior = DisabledBehavior[df["disabled_behavior"]]
            except KeyError:
                pass
        if "port_defaults" in df:
            self._port_defaults = df["port_defaults"]


# ------------------------------------------------------------------------------
# Concrete Implementations
# ------------------------------------------------------------------------------

class ActiveNode(BaseControlNode):
    """Automatically updates and propagates changes immediately.

    Uses ``FIT`` policy so the node shrinks when ports are removed.
    """
    vertical_size_policy = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Active Node", **kwargs):
        super().__init__(title, **kwargs)
        self._manual_mode = False

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Example compute implementation."""
        in_val = inputs.get("in", 0)
        return {"out": (in_val or 0) * 2}


class ManualNode(BaseControlNode):
    """Requires explicit trigger to process."""

    def __init__(self, title: str = "Manual Node", **kwargs):
        super().__init__(title, **kwargs)
        self._manual_mode = True

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Example compute for manual node."""
        return {"out": "Manual Result"}

    def execute(self) -> None:
        """Public slot to trigger execution."""
        self.trigger()

    def on_pulse(
        self,
        port_name: str,
        sender: 'BaseControlNode',
        payload: Any = None,
    ) -> None:
        """An upstream pulse on a manual node fires its execute() so the
        node's compute runs as if the user clicked it.

        Override further if you only want pulses on specific ports to
        fire execution; the default treats any upstream pulse as a
        ``go`` signal.
        """
        self.execute()


class PassthroughTestNode(BaseControlNode):
    """Node specifically designed to test passthrough behavior."""

    def __init__(self, title: str = "Passthrough Test", **kwargs):
        super().__init__(title, **kwargs)
        self._manual_mode = False
        # Start in passthrough mode
        self.set_state(NodeState.PASSTHROUGH)

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """This should not be called in passthrough mode."""
        in_val = inputs.get("in", 0)
        return {"out": f"COMPUTED: {in_val}"}


# ------------------------------------------------------------------------------
# Test / Demo
# ------------------------------------------------------------------------------

if __name__ == "__main__":
    app = QApplication.instance() or QApplication(sys.argv)

    scene = QGraphicsScene()
    scene.setSceneRect(0, 0, 800, 600)
    scene.setBackgroundBrush(QColor(30, 30, 30))

    view = QGraphicsView(scene)
    view.setRenderHint(QPainter.RenderHint.Antialiasing)
    view.resize(1000, 700)

    # Create test nodes
    node_active = ActiveNode("Auto Processor")
    node_active.setPos(100, 100)
    scene.addItem(node_active)

    node_manual = ManualNode("Heavy Task")
    node_manual.setPos(350, 100)
    scene.addItem(node_manual)

    # Test state changes
    print("Testing state transitions...")

    print(f"Initial state: {node_active._state}")
    node_active.set_state(NodeState.DISABLED)
    print(f"After disable: {node_active._state}")
    print(f"Last valid values preserved: {node_active._last_valid_values}")

    node_active.set_state(NodeState.NORMAL)
    print(f"After re-enable: {node_active._state}")

    node_active.set_state(NodeState.PASSTHROUGH)
    print(f"After passthrough: {node_active._state}")

    view.show()
    sys.exit(app.exec())
