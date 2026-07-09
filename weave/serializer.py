# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

Serializer — Graph serialization and deserialization.

This module handles saving and loading complete graph state to/from JSON,
ensuring all nodes, connections, and properties are preserved correctly.

V4 (Contract-First) refactor
----------------------------
Aligned with the Contract-First node architecture:

* ``BaseControlNode.get_state()`` / ``restore_state()`` is the single
  source of truth for per-node state.  It already covers position,
  ports, ``widget_data`` (via ``WidgetCore.get_state()``), and
  dataflow metadata — the serializer relies on it without poking at
  internal widget state directly.

* The pre-V4 ``_eval_pending = True`` hack used to suppress eval
  storms during restore is removed.  Instead, the canvas-level
  ``_restoring`` flag is toggled around the whole deserialize batch.
  ``ThreadedNode.set_dirty`` and ``BaseControlNode._on_stream_dispatch``
  already honour ``_is_restoring()``, which gates worker dispatch and
  stream fan-out without lying to the per-node fence.

* Widget restoration is wrapped in ``WidgetCore.suppress_signals()``
  per R14.2, so widget-driven ``value_changed`` emissions stay quiet
  while ``apply_port_value`` walks the bindings.

* Position is read back from the live node via ``node.pos()`` after
  ``restore_state`` rather than from the saved dict — this avoids
  encoding assumptions about where ``pos`` lives in the state schema
  and lets ``Node.restore_state()`` remain the canonical authority.
"""

import uuid
from datetime import datetime, timezone
from typing import Dict, List, Any, Optional, TYPE_CHECKING

# Import required types conditionally to prevent circular imports
if TYPE_CHECKING:
    from weave.canvas import QtNodeCanvas  # noqa: F401
    from PySide6.QtWidgets import QGraphicsView  # noqa: F401

from weave.logger import get_logger
log = get_logger("Serializer")

# Import NodePort and Node to ensure compatibility
try:
    from weave.node.node_port import NodePort
except ImportError:
    NodePort = Any

try:
    from weave.node.node_core import Node
except ImportError:
    Node = Any


def _get_node_id(node) -> str:
    """
    Extract node ID using unified UUID interface.

    Provides a consistent way to retrieve or generate a unique
    identifier for nodes, prioritizing the UUIDMixin approach.

    Args:
        node: The Node instance to get the ID from.

    Returns:
        A string representation of the node's unique identifier.
    """
    # Priority: get_uuid_string (UUIDMixin standard)
    if hasattr(node, 'get_uuid_string'):
        uid = node.get_uuid_string()
        if uid:
            return uid

    # Fallback: unique_id property
    uid = getattr(node, 'unique_id', None)
    if uid:
        return str(uid)

    # Generate new UUID if none exists (this should not normally happen
    # with proper Node construction)
    new_uid = str(uuid.uuid4())
    if hasattr(node, 'unique_id'):
        node.unique_id = new_uid
    return new_uid


class GraphSerializer:
    """
    Comprehensive serializer for the entire Node Canvas application state.
    """

    # Bumped to 4.0 to track Contract-First produced state.  The wire
    # format is unchanged, so files written under "3.0" still load
    # correctly — the deserializer doesn't gate behaviour on version.
    FORMAT_VERSION = "4.0"

    def __init__(self, registry_map: Dict[str, type]) -> None:
        """
        Args:
            registry_map: Map of class name strings to their Python types.
                          e.g. ``{'FloatNode': FloatNode, 'IntNode': IntNode}``
        """
        self.node_registry = registry_map

    # =======================================================================
    # SERIALIZE (Save)
    # =======================================================================

    def serialize(
        self,
        canvas,
        view=None,
    ) -> str:
        """
        Serialize the graph state to a JSON string.

        Per-graph state only — workspace preferences (theme, grid type,
        trace style, snapping, minimap) are persisted separately via
        StyleManager / QSettings and are NOT included here.

        Args:
            canvas:  The QtNodeCanvas (QGraphicsScene subclass).
            view:    Optional QGraphicsView (QtCanvasView) for viewport state.

        Returns:
            A JSON string representing the graph state.
        """
        data: Dict[str, Any] = {
            "meta": self._serialize_meta(),
            "canvas": self._serialize_canvas(canvas),
            "nodes": [],
            "connections": [],
        }

        # Optional sections
        if view is not None:
            data["view"] = self._serialize_view(view)

        # Serialize nodes
        node_id_map: Dict[Any, str] = {}
        for item in canvas.items():
            if isinstance(item, Node) and hasattr(item, 'get_state'):
                serialized_node = self._serialize_node(item)
                data["nodes"].append(serialized_node)

                # Keep mapping of node instances to their IDs
                node_id_map[item] = serialized_node["id"]

        # Serialize connections using the unified map
        data["connections"] = self._serialize_connections(canvas, node_id_map)

        return self._format_output(data)

    def _serialize_meta(self) -> Dict[str, Any]:
        """Serialize metadata about the graph.

        ``exported_at`` is an ISO-8601 UTC timestamp — useful for
        auditing and diffing saves.  (The pre-V4 implementation
        stuffed a uuid hex here, which was almost certainly a
        copy-paste bug.)
        """
        return {
            "version": self.FORMAT_VERSION,
            "exported_at": datetime.now(timezone.utc).isoformat(),
        }

    def _serialize_canvas(self, canvas) -> Dict[str, Any]:
        """Serialize canvas-specific properties (if any)."""
        # Placeholder. Add specific canvas state here if needed.
        return {}

    def _serialize_node(self, node) -> Dict[str, Any]:
        """Serialize a single node using unified UUID handling.

        Delegates fully to ``node.get_state()``.  For
        ``BaseControlNode`` subclasses this is the canonical V4 path:
        position + ports + ``widget_data`` (via WidgetCore) + dataflow
        metadata in a single call.
        """
        node_data = {
            "id": _get_node_id(node),
            "class": node.__class__.__name__,
        }

        try:
            if hasattr(node, 'get_state'):
                node_data["state"] = node.get_state()
            else:
                log.warning(f"Node {node} does not have get_state() method")
                node_data["state"] = {}
        except Exception as e:
            log.error(f"Error serializing node {node}: {e}")
            node_data["state"] = {}

        return node_data

    def _serialize_connections(
        self, canvas, node_id_map: Dict[Any, str]
    ) -> List[Dict[str, Any]]:
        """Serialize all NodeTrace connections in the scene."""
        connections: List[Dict[str, Any]] = []

        try:
            from weave.node.node_trace import NodeTrace
        except ImportError:
            log.warning("Could not import NodeTrace. Connections will not be saved.")
            return connections

        for item in canvas.items():
            if not isinstance(item, NodeTrace):
                continue

            src = getattr(item, "source", None)
            dst = getattr(item, "target", None)
            if not (src and dst):
                continue

            src_node = getattr(src, "node", None)
            dst_node = getattr(dst, "node", None)

            # Verify the nodes are in our node_id_map
            if src_node not in node_id_map or dst_node not in node_id_map:
                continue

            try:
                # Serialize by port name instead of array index for
                # dynamic-port stability.
                src_name = getattr(src, "name", "")
                dst_name = getattr(dst, "name", "")

                connections.append({
                    "source_node_id": node_id_map[src_node],
                    "target_node_id": node_id_map[dst_node],
                    "source_port_name": src_name,
                    "target_port_name": dst_name,
                    "type": type(item).__name__,
                })

            except Exception as e:
                log.warning(f"Could not serialize connection: {e}")
                continue

        return connections

    def _serialize_view(self, view) -> Dict[str, Any]:
        """Serialize viewport state."""
        # Placeholder for future implementation
        return {}

    def _format_output(self, data: Dict[str, Any]) -> str:
        """Format the final output string as pretty-printed JSON."""
        import json
        return json.dumps(data, indent=2)

    # =======================================================================
    # DESERIALIZE (Load)
    # =======================================================================

    def deserialize(
        self,
        data: str,
        canvas,
        view=None,
    ) -> None:
        """
        Restore the graph state from a JSON string.

        The whole batch (nodes + connections + view) is wrapped in a
        ``canvas._restoring = True`` toggle.  Every restore-aware
        code path on ``BaseControlNode`` honors the flag via
        ``_is_restoring()`` — now defined on the base class and
        inherited by every node type — so during the toggled window:

        * ``BaseControlNode.set_dirty`` and ``ThreadedNode.set_dirty``
          both return immediately.  No ``_fenced_evaluate`` runs, no
          worker is started, and no downstream nodes are woken up
          while ports are still being wired.
        * ``BaseControlNode._on_stream_dispatch`` /
          ``_on_pulse_dispatch`` discard any stream / pulse frames
          that escape during init.
        * ``ThreadedManualNode.execute`` no-ops if invoked directly.

        When the flag is lifted in this method's ``finally`` clause,
        each node's ``_post_init_eval`` timer (queued during
        ``__init__``) fires through the now-unblocked ``set_dirty``
        path and propagates dirtiness across the complete graph;
        the dependency barrier in ``_fenced_evaluate`` orders the
        resulting evaluation pass so upstream nodes compute first.

        Note:
            ``_is_restoring()`` previously lived only on
            ``ThreadedNode``.  That left ``BaseControlNode.set_dirty``
            unguarded for non-threaded nodes — ``ActiveNode`` would
            queue one spurious ``_fenced_evaluate`` per node during
            restore — and made ``_on_stream_dispatch`` /
            ``_on_pulse_dispatch`` crash with ``AttributeError`` for
            any sync stream transformer (e.g. an ``ActiveNode``
            token-to-markdown renderer per §10.4 of the node-author
            rules).  Both gaps closed when the method was lifted to
            ``BaseControlNode``.

        Args:
            data: JSON string representing the graph state.
            canvas: The QtNodeCanvas (QGraphicsScene subclass) to restore into.
            view: Optional QGraphicsView for viewport restoration.
        """
        import json
        try:
            parsed_data = json.loads(data)
        except Exception as e:
            log.error(f"Failed to parse JSON data: {e}")
            return

        # Toggle the canvas-level restoring flag for the whole batch.
        # Use ``getattr`` with a default so we restore the previous
        # value (rather than blindly setting False) — this keeps
        # nested restores safe.
        prev_restoring = getattr(canvas, '_restoring', False)
        if canvas is not None:
            canvas._restoring = True

        try:
            # Deserialize nodes first (in dependency-agnostic order;
            # the dependency barrier handles eval ordering after).
            node_map: Dict[str, Any] = {}
            for n_data in parsed_data.get("nodes", []):
                node = self._restore_node(canvas, n_data)
                if node is not None:
                    node_map[n_data["id"]] = node

            # Restore connections using the mapping
            self._restore_connections(
                parsed_data.get("connections", []), canvas, node_map,
            )

            # Restore view state if provided
            if "view" in parsed_data and view is not None:
                self._restore_view(view, parsed_data["view"])

        finally:
            # Lift the flag *before* the function returns so the
            # _post_init_eval timers queued during restore see the
            # canvas in its normal state when they fire.
            if canvas is not None:
                canvas._restoring = prev_restoring

    def _restore_node(self, canvas, n_data: Dict[str, Any]) -> Optional[Any]:
        """Restore a single node ensuring UUID consistency."""
        cls_name = n_data.get("class")

        # Get the class from registry
        node_class = self.node_registry.get(cls_name)
        if not node_class:
            log.warning(f"Unknown node class '{cls_name}' in saved data")
            return None

        try:
            # Create instance (title restored via state)
            node = node_class()
        except Exception as e:
            log.error(f"Error instantiating node {cls_name}: {e}")
            return None

        # Set the UUID using the unified setter BEFORE restore_state runs,
        # so any uuid-keyed restore logic (e.g. dynamic port factories
        # that hash on UUID) sees the final value.
        node_id = n_data.get("id")
        if node_id and hasattr(node, 'unique_id'):
            try:
                node.unique_id = node_id
            except Exception as e:
                log.warning(f"Failed to set unique_id on {cls_name}: {e}")

        # Restore state from saved data, with R14.2-compliant signal
        # suppression on the WidgetCore side.
        state = n_data.get("state", {})
        self._restore_node_state(node, state, cls_name)

        if canvas is not None:
            try:
                # Route through the canvas's add_node so node_added
                # fires for tracking listeners (UndoManager, baseline
                # snapshots, dock-panel registry, …).  Position was
                # already applied by Node.restore_state(); read it
                # back from the live node rather than the state dict
                # so we don't second-guess the framework's schema.
                pos_qpf = node.pos()
                pos = (pos_qpf.x(), pos_qpf.y())

                if hasattr(canvas, 'add_node'):
                    canvas.add_node(node, pos)
                else:
                    canvas.addItem(node)
                    node.setPos(pos[0], pos[1])
            except Exception as e:
                log.warning(f"Failed to add restored node to scene: {e}")

        # ── POST-SCENE GEOMETRY REFRESH ──────────────────────────────
        # restore_state() executed before the node had a scene, so every
        # prepareGeometryChange() call inside it was a no-op.  Qt's
        # scene manager therefore has no bounding-rect history for port
        # labels or sub-components.  Without this forced refresh, stale
        # label positions are never invalidated and appear as ghost
        # artefacts until the next canvas interaction.
        # The duplicate (clone) path does not suffer from this because
        # the node is already in a scene when its geometry is
        # calculated.
        if node.scene() is not None:
            try:
                node.prepareGeometryChange()
                if hasattr(node, '_recalculate_paths'):
                    node._recalculate_paths()
                if hasattr(node, 'update_geometry'):
                    node.update_geometry()
                node.update()
            except Exception as e:
                log.debug(f"Geometry refresh skipped on {cls_name}: {e}")

        return node

    def _restore_node_state(self, node, state: Dict[str, Any], cls_name: str) -> None:
        """Call ``node.restore_state(state)`` under WidgetCore signal
        suppression where available.

        Per R14.2, widget-data restoration must be wrapped in
        ``WidgetCore.suppress_signals()`` to prevent inner-widget
        change signals from being interpreted as user edits during
        the restore (which would also generate spurious undo entries
        if undo capture is active).

        Nodes that don't expose a ``_widget_core`` (legacy or
        non-Contract-First items) restore unwrapped.
        """
        if not (hasattr(node, 'restore_state') and callable(node.restore_state)):
            return

        wc = getattr(node, '_widget_core', None)
        try:
            if wc is not None and hasattr(wc, 'suppress_signals'):
                with wc.suppress_signals():
                    node.restore_state(state)
            else:
                node.restore_state(state)
        except Exception as e:
            log.warning(f"Failed to restore state for {cls_name}: {e}")

    def _restore_connections(
        self,
        connections_data: List[Dict[str, Any]],
        canvas,
        node_map: Dict[str, Any],
    ) -> None:
        """Restore all connections using the node mapping."""
        try:
            from weave.node.node_trace import NodeTrace  # noqa: F401
        except ImportError:
            log.warning("Could not import NodeTrace. Connections will not be restored.")
            return

        for conn_data in connections_data:
            src_id = conn_data.get("source_node_id")
            tgt_id = conn_data.get("target_node_id")

            if src_id not in node_map or tgt_id not in node_map:
                continue

            src_node = node_map[src_id]
            tgt_node = node_map[tgt_id]

            try:
                src_port = None
                tgt_port = None

                # Name-based resolution (preferred — stable across
                # dynamic port additions/removals).
                if "source_port_name" in conn_data and "target_port_name" in conn_data:
                    src_name = conn_data["source_port_name"]
                    tgt_name = conn_data["target_port_name"]
                    src_port = next(
                        (p for p in getattr(src_node, 'outputs', [])
                         if getattr(p, 'name', '') == src_name),
                        None,
                    )
                    tgt_port = next(
                        (p for p in getattr(tgt_node, 'inputs', [])
                         if getattr(p, 'name', '') == tgt_name),
                        None,
                    )
                else:
                    # Legacy index fallback for pre-name save files.
                    src_idx = conn_data.get("source_port_index", 0)
                    tgt_idx = conn_data.get("target_port_index", 0)

                    outputs = getattr(src_node, 'outputs', [])
                    inputs = getattr(tgt_node, 'inputs', [])

                    out_list = (
                        list(outputs.values()) if isinstance(outputs, dict)
                        else list(outputs)
                    )
                    in_list = (
                        list(inputs.values()) if isinstance(inputs, dict)
                        else list(inputs)
                    )

                    if 0 <= src_idx < len(out_list):
                        src_port = out_list[src_idx]
                    if 0 <= tgt_idx < len(in_list):
                        tgt_port = in_list[tgt_idx]

                # Only create trace if both ports exist
                if src_port and tgt_port:
                    from weave.portutils import ConnectionFactory
                    # Skip validation + skip compute trigger: the
                    # batch-level restoring flag plus the
                    # _post_init_eval cascade handles eval correctly
                    # once the canvas exits the restoring state.
                    ConnectionFactory.create(
                        canvas, src_port, tgt_port,
                        validate=False, trigger_compute=False,
                    )

            except Exception as e:
                log.warning(f"Failed to restore connection: {e}")

    def _restore_view(self, view, view_data) -> None:
        """Restore viewport state."""
        # Placeholder for future implementation
        pass

    # =======================================================================
    # FILE I/O METHODS
    # =======================================================================

    def save_to_file(self, filepath: str, canvas, view=None) -> bool:
        """
        Save the graph state to a JSON file.

        Args:
            filepath: Path where the file should be saved.
            canvas: The QtNodeCanvas (QGraphicsScene subclass).
            view: Optional QGraphicsView for viewport state.

        Returns:
            True if successful, False otherwise.
        """
        try:
            json_string = self.serialize(canvas, view)
            with open(filepath, 'w', encoding='utf-8') as f:
                f.write(json_string)
            return True
        except Exception as e:
            log.error(f"Failed to save to file {filepath}: {e}")
            return False

    def load_from_file(self, filepath: str, canvas, view=None) -> bool:
        """
        Load graph state from a JSON file.

        Args:
            filepath: Path of the file to load.
            canvas: The QtNodeCanvas (QGraphicsScene subclass).
            view: Optional QGraphicsView for viewport restoration.

        Returns:
            True if successful, False otherwise.
        """
        try:
            with open(filepath, 'r', encoding='utf-8') as f:
                content = f.read()

            self.deserialize(content, canvas, view)

            # ── FULL CANVAS REFRESH ──
            if hasattr(canvas, 'update'):
                canvas.update()

            return True

        except Exception as e:
            log.error(f"Failed to load from file {filepath}: {e}")
            return False