# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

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
  storms during restore is removed.  Instead, the scene-level
  ``EvaluationContext.restore_batch()`` wraps the whole deserialize batch.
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

from PySide6.QtCore import QPointF

# Import required types conditionally to prevent circular imports
if TYPE_CHECKING:
    from weave.canvas import QtNodeCanvas  # noqa: F401
    from PySide6.QtWidgets import QGraphicsView  # noqa: F401

from weave.logger import get_logger
log = get_logger("Serializer")

from weave.node.core import Node
from weave.engine.migration import (
    DEFAULT_NODE_VERSION,
    DEFAULT_STATE_API,
    LoadReport,
    Outcome,
    build_supersedes_index,
    resolve_node,
    suggest_degraded_state,
)

#: Attribute stashed on a node whose class could not restore the saved
#: state (DEGRADED).  Holds the original record so a re-save is lossless
#: even though the live node never absorbed it.
DEGRADED_RECORD_ATTR = "_weave_degraded_record"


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


def _named_port(node, side: str, name: str):
    """The port called *name* on *side* (``'inputs'``/``'outputs'``).

    A name the node no longer has is looked up in its class's
    ``node_renamed_ports``, so a wire saved into a port that was renamed
    or merged lands on the successor rather than being dropped.
    """
    ports = list(getattr(node, side, []) or [])
    renamed = getattr(type(node), 'node_renamed_ports', None) or {}
    for candidate in (name, renamed.get(name)):
        if candidate:
            found = next((p for p in ports
                          if getattr(p, 'name', '') == candidate), None)
            if found is not None:
                return found
    return None


class GraphSerializer:
    """
    Comprehensive serializer for the entire Node Canvas application state.
    """

    # Bumped to 4.0 to track Contract-First produced state.  The wire
    # format is unchanged, so files written under "3.0" still load
    # correctly — the deserializer doesn't gate behaviour on version.
    # 4.1 adds the "groups" list (docs/NODE_GROUPS_PLAN.md §5); a file
    # without it simply has no groups.  4.2 adds "panels": the open dock
    # panels, their pane layouts and the dock layout (NODE_GROUPS_PLAN §9).
    FORMAT_VERSION = "4.3"

    def __init__(self, registry_map: Dict[str, type]) -> None:
        """
        Args:
            registry_map: Map of class name strings to their Python types.
                          e.g. ``{'FloatNode': FloatNode, 'IntNode': IntNode}``
        """
        self.node_registry = registry_map
        #: Report of the most recent deserialize — outcome counts, the
        #: nodes needing attention and any dropped connections.  Read by
        #: the load summary dialog and by the protected-save check.
        self.last_report: LoadReport = LoadReport()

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
        # On a canvas on the engine, the session is the document's own
        # file (C1, weave.canvas.document_session); a canvas holding a
        # node the engine does not keeps the canvas format.
        from weave.canvas import document_session
        if canvas is not None and document_session.can_save(canvas):
            return document_session.save(self, canvas, view)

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
        from weave.group.node import is_group_node
        from weave.group.ops import groups_on
        node_id_map: Dict[Any, str] = {}
        for item in canvas.items():
            # Group nodes are views over their members, which are saved
            # as ordinary nodes (at their place inside the group); the
            # group itself is its spec, in "groups".
            if is_group_node(item):
                continue
            if isinstance(item, Node) and hasattr(item, 'get_state'):
                serialized_node = self._serialize_node(item)
                data["nodes"].append(serialized_node)

                # Keep mapping of node instances to their IDs
                node_id_map[item] = serialized_node["id"]

        # Serialize connections using the unified map
        data["connections"] = self._serialize_connections(canvas, node_id_map)
        data["groups"] = [g.current_spec().to_dict() for g in groups_on(canvas)]
        panels = self._serialize_panels(canvas)
        if panels is not None:
            data["panels"] = panels

        return self._format_output(data)

    @staticmethod
    def _panel_provider(canvas):
        """The object holding *canvas*'s dock-panel commands, or None."""
        if canvas is None:
            return None
        from weave.canvas.session import commands_for
        provider = commands_for(canvas)
        if provider is None or not hasattr(provider, "get_panel_state"):
            return None
        return provider

    def _serialize_panels(self, canvas) -> Optional[Dict[str, Any]]:
        """The open dock panels: mirrors, inspectors and where they sit.

        Part of the document (docs/NODE_GROUPS_PLAN.md §9), so a save, an
        autosave and a relaunch all carry it.  None without a command
        provider (a bare canvas); a failure costs the panels, never the
        graph.
        """
        provider = self._panel_provider(canvas)
        if provider is None:
            return None
        try:
            state = provider.get_panel_state()
            layouts = getattr(provider, "get_layout_state", None)
            if callable(layouts):
                state.update(layouts())
            return state
        except Exception as e:  # noqa: BLE001 — the graph matters, not the panels
            log.warning(f"Could not serialize the dock panels: {e}")
            return None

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

    def _node_identity(self, node) -> Dict[str, Any]:
        """Class name, suite and version metadata for one node record.

        A node may answer for a class other than its own: a GhostNode
        stands in for an absent class and must write *that* name, or the
        first re-save makes the loss permanent.  Everything else reports
        itself.

        ``suite`` is derived from ``__module__``, never authored — it is
        what turns "class TextNode unknown" into "install
        weave.plugins.foo" (§3.3).  It cannot be backfilled into files
        already written, which is why it goes in now.
        """
        identity_fn = getattr(node, "get_record_identity", None)
        if callable(identity_fn):
            try:
                identity = dict(identity_fn())
                if identity.get("class"):
                    return identity
            except Exception as e:
                log.warning(f"get_record_identity failed on {node}: {e}")

        degraded = getattr(node, DEGRADED_RECORD_ATTR, None)
        if isinstance(degraded, dict) and degraded.get("identity"):
            return dict(degraded["identity"])

        cls = node.__class__
        identity = {"class": cls.__name__}
        module = getattr(cls, "__module__", "") or ""
        if module:
            identity["suite"] = module
        identity["version"] = int(
            getattr(cls, "node_version", DEFAULT_NODE_VERSION))
        identity["state_api"] = int(
            getattr(cls, "node_state_api", DEFAULT_STATE_API))
        return identity

    def _serialize_node(self, node) -> Dict[str, Any]:
        """Serialize a single node using unified UUID handling.

        Delegates fully to ``node.get_state()``.  For
        ``BaseControlNode`` subclasses this is the canonical V4 path:
        position + ports + ``widget_data`` (via WidgetCore) + dataflow
        metadata in a single call.
        """
        node_data = {"id": _get_node_id(node)}
        node_data.update(self._node_identity(node))

        degraded = getattr(node, DEGRADED_RECORD_ATTR, None)
        if isinstance(degraded, dict) and "state" in degraded:
            # The live node never absorbed this state — it could not.
            # Emit what the file said, with only the geometry the user
            # can actually have changed refreshed, so the data survives
            # until the plugin that understands it is back.
            state = dict(degraded["state"])
            try:
                state["pos"] = (node.pos().x(), node.pos().y())
            except Exception:
                pass
            node_data["state"] = state
            return node_data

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
            from weave.node.trace import NodeTrace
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
        """Where the user was looking, and how close.

        Two numbers and a point, deliberately: zoom and the scene
        coordinate at the centre of the viewport.  Storing the raw
        ``QTransform`` or the scrollbar values instead would tie the file
        to the window size it was saved at, and reopening it on another
        monitor would land somewhere else.  A centre point is the same
        place at any viewport size.
        """
        try:
            center = view.mapToScene(view.viewport().rect().center())
            zoom = getattr(view, "_current_zoom", None)
            if not zoom:
                zoom = view.transform().m11()
            return {"zoom": float(zoom),
                    "center": [float(center.x()), float(center.y())]}
        except Exception as e:  # noqa: BLE001 - the graph matters, not the view
            log.warning(f"Could not serialize the viewport: {e}")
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
    ) -> LoadReport:
        """
        Restore the graph state from a JSON string.

        Returns a :class:`~weave.engine.migration.LoadReport` describing
        how every node resolved against the running code (§3.2) — also
        available afterwards as ``self.last_report``.  Callers that
        ignore it behave exactly as before, which is what keeps this
        additive.

        The whole batch (nodes + connections + view) is wrapped in the
        scene's ``EvaluationContext.restore_batch()``.  Every
        restore-aware code path on ``BaseControlNode`` honors the flag
        via ``_is_restoring()`` — defined on the base class and
        inherited by every node type — so during the batch window:

        * ``BaseControlNode.set_dirty`` and ``ThreadedNode.set_dirty``
          both return immediately.  No ``_fenced_evaluate`` runs, no
          worker is started, and no downstream nodes are woken up
          while ports are still being wired.
        * ``BaseControlNode._on_stream_dispatch`` /
          ``_on_pulse_dispatch`` discard any stream / pulse frames
          that escape during init.
        * ``ThreadedManualNode.execute`` no-ops if invoked directly.

        When the batch exits,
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
        report = LoadReport()
        self.last_report = report
        try:
            parsed_data = json.loads(data)
        except Exception as e:
            log.error(f"Failed to parse JSON data: {e}")
            return report

        # A document session (C1): restored into the engine document when
        # the canvas has one, read as a canvas graph either way.
        from weave.canvas import document_session
        if document_session.is_document(parsed_data):
            return document_session.load(self, data, parsed_data, canvas, view, report)
        return self._deserialize_parsed(parsed_data, canvas, view, report)

    def _deserialize_parsed(self, parsed_data: Dict[str, Any], canvas, view,
                            report: LoadReport) -> LoadReport:
        """The canvas-format load of :meth:`deserialize`, on parsed data."""
        # Mark the whole batch as a restore on the scene's evaluation
        # context; restore_batch() is re-entrant so nested restores are
        # safe.  The flag is lifted before this function returns so the
        # _post_init_eval timers queued during restore see the canvas
        # in its normal state when they fire.
        from contextlib import nullcontext
        from weave.evalcontext import ensure_eval_context

        batch = (ensure_eval_context(canvas).restore_batch()
                 if canvas is not None else nullcontext())

        # Built once per load rather than rescanned per node: a rename
        # is resolved through this map, so a 500-node graph costs one
        # pass over the registry instead of 500.
        supersedes = build_supersedes_index(self.node_registry)

        with batch:
            # Deserialize nodes first (in dependency-agnostic order;
            # the dependency barrier handles eval ordering after).
            node_map: Dict[str, Any] = {}
            for n_data in parsed_data.get("nodes", []):
                node = self._restore_node(
                    canvas, n_data, report=report, supersedes=supersedes)
                if node is not None:
                    node_map[n_data["id"]] = node

            # Restore connections using the mapping
            self._restore_connections(
                parsed_data.get("connections", []), canvas, node_map,
                report=report,
            )

            # Groups last: they need their members and the wiring.
            if canvas is not None:
                from weave.group.persist import restore_groups
                restore_groups(canvas, parsed_data.get("groups", []), node_map,
                               report.group_notes)

            # Restore view state if provided
            if "view" in parsed_data and view is not None:
                self._restore_view(view, parsed_data["view"])

        # Panels after the batch: they mirror live widgets, and a panel
        # built inside the restore would see the graph half-woken.
        self._restore_panels(canvas, parsed_data.get("panels"), node_map)

        for line in report.summary_lines():
            log.warning(line)

        return report

    def _restore_node(
        self,
        canvas,
        n_data: Dict[str, Any],
        report: Optional[LoadReport] = None,
        supersedes: Optional[Dict[str, type]] = None,
    ) -> Optional[Any]:
        """Restore a single node ensuring UUID consistency.

        Every record resolves to exactly one of the five outcomes
        (§3.2) and **every outcome produces a node**.  An unknown class
        becomes a ghost, an unmigratable state becomes an inert node
        holding its data verbatim; neither is dropped, because a dropped
        node silently takes its connections with it and the next save
        makes that permanent.
        """
        cls_name = n_data.get("class")
        state = n_data.get("state", {})

        resolution = resolve_node(
            cls_name,
            n_data.get("version"),
            n_data.get("state_api"),
            state,
            self.node_registry,
            supersedes_index=supersedes,
            suite=n_data.get("suite"),
        )
        if report is not None:
            report.add(resolution)

        if resolution.outcome is Outcome.MISSING:
            node = self._build_ghost(canvas, n_data, resolution)
            if node is None:
                log.warning(f"Unknown node class '{cls_name}' in saved data")
            return node

        node_class = resolution.target_cls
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
        if resolution.outcome is Outcome.DEGRADED:
            self._apply_degraded(node, n_data, resolution)
        else:
            self._restore_node_state(node, resolution.state, cls_name)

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

    def _build_ghost(self, canvas, n_data: Dict[str, Any], resolution) -> Optional[Any]:
        """Create the placeholder for a class this session does not have.

        The ghost rebuilds the saved ports, so ``_restore_connections``
        finds every port by name and the wires survive; it holds the
        record verbatim, so a re-save loses nothing.
        """
        try:
            from weave.node.ghost import GhostNode
        except Exception as e:
            log.error(f"GhostNode unavailable, node dropped: {e}")
            return None

        try:
            ghost = GhostNode()
            ghost.adopt(
                resolution.cls_name,
                resolution.original_state,
                suite=resolution.suite,
                version=resolution.from_version,
                state_api=resolution.from_state_api,
                note=resolution.note,
            )
        except Exception as e:
            log.error(f"Failed to build ghost for '{resolution.cls_name}': {e}")
            return None

        node_id = n_data.get("id")
        if node_id:
            try:
                ghost.unique_id = node_id
            except Exception as e:
                log.warning(f"Failed to set unique_id on ghost: {e}")

        if canvas is not None:
            try:
                pos_qpf = ghost.pos()
                if hasattr(canvas, 'add_node'):
                    canvas.add_node(ghost, (pos_qpf.x(), pos_qpf.y()))
                else:
                    canvas.addItem(ghost)
            except Exception as e:
                log.warning(f"Failed to add ghost to scene: {e}")

        return ghost

    def _apply_degraded(self, node, n_data: Dict[str, Any], resolution) -> None:
        """Give a node its shape back without letting it absorb state it
        cannot read.

        Only the GUI half of restore runs — geometry, colours and the
        saved port list — because the port list is what keeps the
        connections.  The record is stashed for a lossless re-save and
        the node is parked in PASSTHROUGH or DISABLED depending on
        whether passing data through would be honest (§3.2).
        """
        try:
            Node.restore_state(node, resolution.original_state)
        except Exception as e:
            log.warning(
                f"Degraded node '{resolution.cls_name}' could not rebuild "
                f"its shape: {e}")

        identity = {"class": resolution.cls_name}
        if resolution.suite:
            identity["suite"] = resolution.suite
        identity["version"] = resolution.from_version
        identity["state_api"] = resolution.from_state_api
        setattr(node, DEGRADED_RECORD_ATTR, {
            "identity": identity,
            "state": resolution.original_state,
            "note": resolution.note,
        })

        placement = suggest_degraded_state(resolution.original_state)
        try:
            from weave.node.enums import NodeState
            node.set_state(NodeState[placement])
        except Exception as e:
            log.warning(f"Failed to park degraded node: {e}")

        try:
            node.setToolTip(
                f"{resolution.note}\n"
                f"Saved data is preserved and will be written back "
                f"unchanged on save."
            )
        except Exception:
            pass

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
        report: Optional[LoadReport] = None,
    ) -> None:
        """Restore all connections using the node mapping.

        A connection that cannot be rebuilt is **named** in the report
        rather than silently skipped: an edge disappearing without a
        word is the same class of bug as a node disappearing.
        """
        try:
            from weave.node.trace import NodeTrace  # noqa: F401
        except ImportError:
            log.warning("Could not import NodeTrace. Connections will not be restored.")
            return

        for conn_data in connections_data:
            src_id = conn_data.get("source_node_id")
            tgt_id = conn_data.get("target_node_id")

            if src_id not in node_map or tgt_id not in node_map:
                if report is not None:
                    report.dropped_connections.append(
                        f"{conn_data.get('source_port_name', src_id)} → "
                        f"{conn_data.get('target_port_name', tgt_id)}: "
                        f"one end could not be restored"
                    )
                continue

            src_node = node_map[src_id]
            tgt_node = node_map[tgt_id]

            try:
                src_port = None
                tgt_port = None

                # Name-based resolution (preferred — stable across
                # dynamic port additions/removals).
                if "source_port_name" in conn_data and "target_port_name" in conn_data:
                    src_port = _named_port(
                        src_node, 'outputs', conn_data["source_port_name"])
                    tgt_port = _named_port(
                        tgt_node, 'inputs', conn_data["target_port_name"])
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

                if report is not None and not (src_port and tgt_port):
                    missing = "source" if not src_port else "target"
                    report.dropped_connections.append(
                        f"{conn_data.get('source_port_name', '?')} → "
                        f"{conn_data.get('target_port_name', '?')}: "
                        f"{missing} port no longer exists"
                    )

                # Only create trace if both ports exist -- and only once:
                # wires saved into ports that have since merged
                # (node_renamed_ports) arrive here as duplicates.
                if src_port and tgt_port and not any(
                        getattr(t, 'target', None) is tgt_port
                        for t in getattr(src_port, 'connected_traces', ())):
                    from weave.node.port_utils import ConnectionFactory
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

    def _restore_panels(self, canvas, panels, node_map: Dict[str, Any]) -> None:
        """Reopen the saved dock panels, after the nodes and groups.

        With session layouts (commands/layouts.py) the provider takes the
        file's layouts too, and opens the active one's panels; it is
        called even without a panels section, so the previous document's
        layouts go.
        """
        provider = self._panel_provider(canvas)
        if provider is None:
            return
        try:
            restore_document = getattr(provider, "restore_document_panels", None)
            if callable(restore_document):
                restore_document(panels, node_map)
            elif isinstance(panels, dict):
                provider.restore_panel_state(panels, node_map)
        except Exception as e:  # noqa: BLE001 — the graph is loaded either way
            log.warning(f"Could not restore the dock panels: {e}")

    def _restore_view(self, view, view_data) -> None:
        """Put the viewport back where it was.

        Clamped to the view's own zoom limits, and skipped entirely if
        anything is missing or unusable: a file written by an older
        Weave has no ``view`` section at all, and a nonsensical zoom
        would otherwise leave the user staring at a blank field with no
        idea where the graph went.  The graph is what was restored; the
        viewport is a convenience and must never cost more than it is
        worth.
        """
        if not isinstance(view_data, dict) or not view_data:
            return

        center = view_data.get("center")
        zoom = view_data.get("zoom")
        try:
            x, y = float(center[0]), float(center[1])
            zoom = float(zoom)
        except (TypeError, ValueError, IndexError):
            log.warning("Ignoring an unreadable viewport section")
            return
        if not zoom > 0:
            return

        config = getattr(view, "_config", None) or {}
        zoom = max(float(config.get("zoom_min", 0.05)),
                   min(zoom, float(config.get("zoom_max", 10.0))))

        point = QPointF(x, y)
        try:
            if hasattr(view, "_perform_safe_zoom_and_center"):
                # The view's own path, so ``_current_zoom`` stays in step
                # with the transform — wheel zoom reads it afterwards.
                view._perform_safe_zoom_and_center(zoom, point)
            else:
                view.resetTransform()
                view.scale(zoom, zoom)
                view.centerOn(point)
        except Exception as e:  # noqa: BLE001
            log.warning(f"Could not restore the viewport: {e}")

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
