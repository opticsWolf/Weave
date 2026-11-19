# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Node Management: Handles node addition, removal, cloning, and z-ordering.
Fixed implementation with proper node tracking to prevent garbage collection.

V4 (Contract-First) refactor — clone path
-----------------------------------------
``clone_nodes`` is structurally an in-memory deserialize: instantiate,
replay state via ``get_state`` / ``restore_state``, then rewire traces.
Three V4 alignments compared with the previous implementation:

* The legacy ``get_widget_state`` / ``set_widget_state`` bridge that
  used to live in Strategy 1 is gone.  ``BaseControlNode.get_state()``
  already delegates widget I/O to ``WidgetCore.get_state()`` (under
  the ``"widget_data"`` key) and ``restore_state()`` round-trips it
  symmetrically — there is nothing left for the old bridge to do.

* ``restore_state`` is wrapped in ``WidgetCore.suppress_signals()``
  per R14.2.  The whole clone batch is also wrapped in a
  scene-level restore batch (``EvaluationContext.restore_batch``) so ``ThreadedNode`` workers and the
  stream/pulse dispatchers stay quiet until traces are reconstructed.

* ``_reconstruct_connections`` resolves ports by **name on both
  sides** (input and output).  Index-based pairing of input ports
  was unsafe whenever a node had dynamic ports added/removed — index
  positions shift but names are stable.

Removed duplicate code (now in qt_portutils):
- ``_create_connection`` -> ``ConnectionFactory.create``
"""

import sys
import uuid
from contextlib import contextmanager
from typing import Any, Tuple, Dict, List, Optional, Set
from PySide6.QtCore import QPointF, qInstallMessageHandler
from PySide6.QtWidgets import QGraphicsItem, QGraphicsScene

# Import consolidated port utilities
from weave.engine.scene_scheduler import get_scene_scheduler
from weave.node.port_utils import ConnectionFactory
from weave.themes.core_theme import StyleCategory

from weave.logger import get_logger
log = get_logger("NodeManager")

# Graceful import handling for external node components
HAS_NODE_COMPONENTS = True

# Qt's complaint when ``removeItem`` is handed an item already out of
# the scene -- which is exactly what ``_release_binding_refs`` does.
_DETACHED_REMOVE_WARNING = "QGraphicsScene::removeItem: item "


@contextmanager
def _quiet_detached_removes():
    """Drop Qt's detached-``removeItem`` warning for the duration.

    Every other message goes on to the handler that was installed
    before (or to stderr, as Qt's default handler would print it).
    """
    previous = None

    def handler(mode, context, message):
        if message.startswith(_DETACHED_REMOVE_WARNING):
            return
        if previous is not None:
            previous(mode, context, message)
        else:
            sys.stderr.write(message + "\n")

    previous = qInstallMessageHandler(handler)
    try:
        yield
    finally:
        qInstallMessageHandler(previous)


class NodeManager:
    """
    Manages node lifecycle: creation, cloning, removal, and z-ordering.

    Maintains strong references to all managed nodes to prevent
    garbage collection issues.
    """

    def __init__(
        self,
        scene: QGraphicsScene,
        z_order_manager: Any,
        grid_spacing: int = 20,
    ) -> None:
        """
        Initializes the NodeManager.

        Args:
            scene: The QGraphicsScene to manage.
            z_order_manager: Object responsible for handling item stacking.
            grid_spacing: Offset distance used for placing cloned nodes.
        """
        self._scene = scene
        self._z_order_manager = z_order_manager
        self._grid_spacing = grid_spacing

        # CRITICAL: Keep strong references to all managed nodes.
        # This prevents garbage collection from removing nodes
        # unexpectedly.
        self._managed_nodes: List[QGraphicsItem] = []

    @property
    def nodes(self) -> List[QGraphicsItem]:
        """Returns a copy of the managed nodes list."""
        return list(self._managed_nodes)

    def add_node(self, node: QGraphicsItem, pos: Tuple[float, float] = (0, 0)) -> None:
        """
        Add a node to the scene at the specified position.

        Args:
            node: The QGraphicsItem to add.
            pos: ``(x, y)`` coordinates for the node position.
        """
        # Add to scene if not already there
        if node.scene() != self._scene:
            self._scene.addItem(node)

        node.setPos(pos[0], pos[1])
        self._z_order_manager.bring_to_front(node)

        # Keep strong reference to prevent garbage collection
        if node not in self._managed_nodes:
            self._managed_nodes.append(node)

    def remove_node(self, node: QGraphicsItem) -> None:
        """Remove a node from the scene and clean up traces and threads."""
        # Removed from the engine by the document already (an agent's or the
        # control API's removal): drop the link before the teardown reads it.
        canvas_engine = getattr(self._scene, 'canvas_engine', None)
        if canvas_engine is not None:
            canvas_engine.release_if_gone(node)
        if hasattr(node, 'inputs') and hasattr(node, 'outputs'):
            node.clear_ports()

        # Trigger the cleanup lifecycle to kill active ThreadedNode
        # workers and sever tracked signal connections (§15 Aggressive
        # Cleanup).
        if hasattr(node, 'cleanup') and callable(node.cleanup):
            try:
                node.cleanup()
            except Exception as e:
                log.error(f"Error during node cleanup: {e}")

        # A node still queued for evaluation keeps the scheduler — and so
        # the scene — pointing at an item that is on its way out.
        scheduler = get_scene_scheduler(self._scene)
        if scheduler is not None:
            scheduler.cancel(node)

        if node in self._managed_nodes:
            self._managed_nodes.remove(node)

        if node.scene() == self._scene:
            self._scene.removeItem(node)
            self._release_binding_refs(node)

    def _release_binding_refs(self, node: QGraphicsItem) -> None:
        """Drop the scene's Python references to *node*'s child items.

        ``addItem`` makes the binding hold a reference to every item that
        entered the scene, children included; ``removeItem`` gives back
        only the one it was handed.  The children keep pointing at their
        node, so the scene keeps the whole detached subtree alive and the
        two are freed together as one cycle -- and whichever half the
        collector clears first leaves the other deleting an object that
        is already gone.  Handing each child back individually is a no-op
        for Qt (they left with their parent) but releases the reference.
        Qt warns about each such no-op, so the warning is muted here;
        no other call drops the reference (re-setting the parent item,
        for one, leaves it in place).

        The subtree itself is untouched: parents, children and widgets
        all survive, which is what undo needs to put the node back.
        """
        pending = list(node.childItems())
        with _quiet_detached_removes():
            while pending:
                child = pending.pop()
                pending.extend(child.childItems())
                try:
                    self._scene.removeItem(child)
                except RuntimeError:      # already gone; nothing to release
                    pass

    def bring_to_front(self, node: QGraphicsItem) -> None:
        """
        Bring a node to the front of the z-order.

        Args:
            node: The item to promote to the top layer.
        """
        self._z_order_manager.bring_to_front(node)

    # =========================================================================
    # CLONE
    # =========================================================================

    def clone_nodes(self, nodes: List[QGraphicsItem],
                    clone_map: Optional[Dict[QGraphicsItem, QGraphicsItem]] = None,
                    ) -> List[QGraphicsItem]:
        """
        Clone a list of nodes using state serialization.

        Preserves visual style, port configuration, widget values
        (via ``BaseControlNode.get_state`` / ``restore_state``), and
        internal topology between the cloned nodes themselves.

        The whole batch runs inside the scene's ``restore_batch()`` so:

        * ``ThreadedNode.set_dirty`` short-circuits — no worker is
          started while ports are still being wired up.
        * ``BaseControlNode._on_stream_dispatch`` ignores any stream
          frames that escape during init.
        * ``ThreadedManualNode.execute`` no-ops if a stray pulse
          arrives mid-batch.

        Once the flag is lifted, each clone's queued
        ``_post_init_eval`` fires normally and the dependency barrier
        in ``_fenced_evaluate`` orders eval so upstream clones
        compute first.

        Args:
            nodes: List of nodes to be cloned.
            clone_map: If given, filled with original → clone for every
                node cloned (duplicating a group needs to know which
                clone is whose).

        Returns:
            List of newly created and positioned node clones.
        """
        if not nodes:
            return []

        log.info(f"Cloning {len(nodes)} nodes...")

        # Mapping: Original Instance -> New Instance for connection
        # reconstruction.
        original_to_clone: Dict[QGraphicsItem, QGraphicsItem] = {}

        # Calculate offset (down and right)
        offset_val = self._grid_spacing * 2
        offset = QPointF(offset_val, offset_val)

        new_nodes: List[QGraphicsItem] = []

        # Mark the whole clone batch as a restore on the scene's
        # evaluation context (re-entrant, so nested clone calls are
        # safe).  The flag is lifted before this method returns so the
        # _post_init_eval timers queued during clone see the scene in
        # its normal state when they fire.
        from weave.evalcontext import ensure_eval_context

        with ensure_eval_context(self._scene).restore_batch():
            # PASS 1: Instantiation & State Restoration
            for original in nodes:
                clone = self._clone_single_node(original, offset)
                if clone is not None:
                    original_to_clone[original] = clone
                    new_nodes.append(clone)
                    log.debug(f"Cloned: {type(original).__name__}")

            # PASS 2: Connection (Trace) Reconstruction
            if len(new_nodes) > 1:
                log.debug(f"Reconstructing connections for {len(new_nodes)} nodes...")
                self._reconstruct_connections(original_to_clone)

        if clone_map is not None:
            clone_map.update(original_to_clone)

        # Update UI selection to the new clones
        self._scene.clearSelection()
        for node in new_nodes:
            node.setSelected(True)
            # Ensure visibility by bringing to front
            self._z_order_manager.bring_to_front(node)

        # Notify listeners (e.g. UndoManager) about cloned nodes.
        # clone_nodes bypasses the canvas-level add_node that normally
        # emits node_added, so emit it explicitly here so undo
        # tracking, widget-core wiring, and baseline snapshots are
        # set up for the clones.
        if hasattr(self._scene, 'node_added'):
            for node in new_nodes:
                self._scene.node_added.emit(node)

        log.debug(f"Clone complete: {len(new_nodes)} nodes created")
        return new_nodes

    def _clone_single_node(
        self,
        original: QGraphicsItem,
        offset: QPointF,
    ) -> Optional[QGraphicsItem]:
        """
        Clone a single node via its state protocol.

        Cloning strategies, in order of preference:

        1. ``get_state`` / ``restore_state`` — the canonical
           Contract-First path.  ``BaseControlNode.get_state`` covers
           position, ports, ``widget_data`` (via ``WidgetCore``), and
           dataflow metadata in a single call; restore_state replays
           it under ``WidgetCore.suppress_signals()`` per R14.2.
        2. Custom ``clone()`` method — escape hatch for non-V4
           items.
        3. ``serialize`` / ``deserialize`` protocol — legacy
           pre-Contract-First.
        4. Bare instantiation — last resort.
        """
        clone: Optional[QGraphicsItem] = None

        # ── Strategy 1: State protocol (preferred — V4 canonical) ──
        if hasattr(original, 'get_state') and hasattr(original, 'restore_state'):
            try:
                clone = type(original)()
                state = original.get_state()
                self._restore_clone_state(clone, state)
            except Exception as e:
                log.error(
                    f"State-based clone failed for {type(original).__name__}: {e}"
                )
                clone = None

        # ── Strategy 2: clone() method ─────────────────────────────
        if clone is None and hasattr(original, 'clone'):
            try:
                clone = original.clone()
            except Exception as e:
                log.error(
                    f"clone() method failed for {type(original).__name__}: {e}"
                )
                clone = None

        # ── Strategy 3: Serialize/deserialize protocol ─────────────
        if clone is None and hasattr(original, 'serialize') \
                and hasattr(type(original), 'deserialize'):
            try:
                data = original.serialize()
                clone = type(original).deserialize(data)
            except Exception as e:
                log.error(
                    f"Serialization clone failed for {type(original).__name__}: {e}"
                )
                clone = None

        # ── Strategy 4: Bare instantiation (last resort) ───────────
        if clone is None:
            try:
                clone = type(original)()
                if hasattr(original, 'node_name') and hasattr(clone, 'set_name'):
                    clone.set_name(original.node_name)
            except Exception as e:
                log.error(
                    f"Basic clone failed for {type(original).__name__}: {e}"
                )
                return None

        if clone is None:
            return None

        # Force a fresh UUID — clones must not collide with originals.
        # restore_state will have copied the original's UUID across,
        # which would corrupt the UndoManager / Serializer keying.
        if hasattr(clone, 'unique_id'):
            clone.unique_id = str(uuid.uuid4())

        # Position with offset.  The pos baked into the cloned state
        # was the original's pos — apply our visual offset on top.
        new_pos = original.pos() + offset
        clone.setPos(new_pos)

        # Register in scene and tracking via add_node so the strong
        # reference is held and z-ordering is normalised.
        self.add_node(clone, (new_pos.x(), new_pos.y()))

        return clone

    def _restore_clone_state(self, clone: QGraphicsItem, state: Dict[str, Any]) -> None:
        """Call ``clone.restore_state(state)`` under WidgetCore signal
        suppression where available (R14.2).

        This mirrors ``GraphSerializer._restore_node_state`` — the
        clone path is structurally identical to a deserialize and
        benefits from the same suppression discipline.
        """
        wc = getattr(clone, '_widget_core', None)
        if wc is not None and hasattr(wc, 'suppress_signals'):
            with wc.suppress_signals():
                clone.restore_state(state)
        else:
            clone.restore_state(state)

    def _reconstruct_connections(
        self,
        original_to_clone: Dict[QGraphicsItem, QGraphicsItem],
    ) -> None:
        """
        Reconstruct connections between cloned nodes using
        **name-based port resolution on both sides**.

        Only creates connections where both endpoints are in the
        clone set — cloned node groups are independent from
        originals.

        Index-based pairing was unsafe with dynamic ports: positions
        shift when a node adds or removes ports during its lifetime,
        but names are stable.
        """
        if not HAS_NODE_COMPONENTS:
            log.debug("No node components available for trace reconstruction")
            return

        created_connections: Set[Tuple[int, int]] = set()
        connections_created = 0

        for original, clone in original_to_clone.items():
            original_inputs = getattr(original, 'inputs', [])
            if not original_inputs:
                continue

            # Build a name-keyed view of the clone's inputs once per
            # node so each trace lookup is O(1) instead of O(n).
            clone_inputs_by_name = {
                getattr(p, 'name', ''): p
                for p in getattr(clone, 'inputs', [])
            }

            for orig_input in original_inputs:
                in_name = getattr(orig_input, 'name', '')
                if not in_name:
                    continue
                clone_input = clone_inputs_by_name.get(in_name)
                if clone_input is None:
                    continue

                connected_traces = getattr(orig_input, 'connected_traces', None) or []

                for trace in list(connected_traces):
                    source_port = getattr(trace, 'source', None)
                    if source_port is None:
                        continue

                    source_node = getattr(source_port, 'node', None)
                    if source_node is None or source_node not in original_to_clone:
                        continue

                    cloned_source_node = original_to_clone[source_node]

                    # Source-side name resolution
                    src_name = getattr(source_port, 'name', None)
                    if not src_name:
                        continue

                    cloned_source_port = next(
                        (p for p in getattr(cloned_source_node, 'outputs', [])
                         if getattr(p, 'name', '') == src_name),
                        None,
                    )
                    if cloned_source_port is None:
                        continue

                    # Avoid duplicate connections
                    connection_key = (id(cloned_source_port), id(clone_input))
                    if connection_key in created_connections:
                        continue
                    created_connections.add(connection_key)

                    # Skip validation + skip compute trigger: the
                    # batch-level _restoring flag plus the
                    # _post_init_eval cascade handles eval correctly
                    # once the scene exits the restoring state.
                    result = ConnectionFactory.create(
                        self._scene,
                        cloned_source_port,
                        clone_input,
                        validate=False,
                        trigger_compute=False,
                    )

                    if result:
                        connections_created += 1

        if connections_created > 0:
            log.debug(f"Reconstructed {connections_created} connections")

    # =========================================================================
    # STYLE REFRESH
    # =========================================================================

    def refresh_all_styles(self, style_manager) -> None:
        """
        Force-refresh styles on all managed nodes and their
        sub-elements (ports, traces).  Called after a theme switch
        to ensure every item in the scene picks up the new
        colours/metrics — even items that are not registered as
        StyleManager subscribers.

        Args:
            style_manager: The StyleManager instance to pull current
                styles from.
        """
        node_styles = style_manager.get_all(StyleCategory.NODE)
        port_styles = style_manager.get_all(StyleCategory.PORT)
        trace_styles = style_manager.get_all(StyleCategory.TRACE)

        # Track traces we've already refreshed (each trace is shared
        # by two ports).
        refreshed_traces: Set[int] = set()

        for node in self._managed_nodes:
            # --- Refresh the node itself ---
            self._refresh_item(node, StyleCategory.NODE, node_styles)

            # --- Refresh every port on the node ---
            for port_attr in ('inputs', 'outputs'):
                for port in getattr(node, port_attr, []):
                    self._refresh_item(port, StyleCategory.PORT, port_styles)

                    # --- Refresh traces connected to this port ---
                    connected = getattr(port, 'connected_traces', None) or []
                    for trace in list(connected):
                        trace_id = id(trace)
                        if trace_id not in refreshed_traces:
                            refreshed_traces.add(trace_id)
                            self._refresh_item(
                                trace, StyleCategory.TRACE, trace_styles,
                            )

        if self._managed_nodes:
            log.debug(
                f"Style refresh complete: {len(self._managed_nodes)} nodes, "
                f"{len(refreshed_traces)} traces"
            )

    @staticmethod
    def _refresh_item(item: Any, category: StyleCategory, styles: Dict[str, Any]) -> None:
        """
        Push the full current style dict into a single scene item.

        Tries ``on_style_changed(category, styles)`` first (the same
        interface StyleManager subscribers use), then falls back to
        ``refresh_style()`` for simpler components.
        """
        try:
            if hasattr(item, 'on_style_changed'):
                item.on_style_changed(category, styles)
            elif hasattr(item, 'refresh_style'):
                item.refresh_style()
        except RuntimeError:
            pass                    # C++ object already deleted
        except Exception as e:
            log.debug(f"Style refresh failed for {type(item).__name__}: {e}")

    # =========================================================================
    # CLEANUP
    # =========================================================================

    def clear_all(self) -> None:
        """
        Remove all managed nodes from the scene.

        Through the scene's own ``remove_node`` when it has one, so
        ``node_removed`` fires for every node exactly as a delete does.
        Its listeners are what let go of a node everywhere else: the
        engine canvas removes the engine node, the undo manager and the
        panels drop theirs.  Removing the items here directly left the
        engine holding every cleared node, so File -> Open's document load
        collided on their uids and fell back to adding a second set --
        which the next save wrote out twice.
        """
        remove = getattr(self._scene, "remove_node", None)
        # Create a copy of the list since we're modifying it
        nodes_to_remove = list(self._managed_nodes)

        for node in nodes_to_remove:
            if callable(remove):
                remove(node)
            else:
                self.remove_node(node)

    def get_node_count(self) -> int:
        """Returns the number of managed nodes."""
        return len(self._managed_nodes)
