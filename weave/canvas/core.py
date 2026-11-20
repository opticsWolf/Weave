# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Weave: Canvas Core — Production Grade
=====================================
A high-performance PySide6 node-graph canvas with state-machine-based
interaction, atomic state transitions, and O(1) port dimming.
"""

from typing import Dict, Optional, Tuple, List, Type
import itertools
import uuid

from PySide6.QtCore import Qt, QRectF, QPointF, Signal, QTimer
from PySide6.QtWidgets import (
    QGraphicsScene, QGraphicsItem, QGraphicsSceneContextMenuEvent, QGraphicsSceneMouseEvent,
)
from PySide6.QtGui import QPainter, QTransform, QColor, QPen, QKeyEvent

from weave.canvas.grid import GridRenderer, GridType
from weave.canvas.orchestrator import CanvasOrchestrator
from weave.canvas.node_manager import NodeManager
from weave.canvas.menu import ContextMenuProvider
from weave.canvas.states import (
    CanvasInteractionState, create_state_factory, get_movable_nodes
)
from weave.node.port_utils import PortUtils, ConnectionFactory
from weave.node.port import NodePort
from weave.node.trace import NodeTrace, DragTrace
from weave.canvas.undo_commands import (
    get_node_uid, AddNodeCommand, capture_node_snapshot, AddConnectionCommand
)
from weave.canvas.undo_manager import create_undo_manager, default_registry_map
from weave.themes.styles import StyleManager, StyleCategory
from weave.evalcontext import EvaluationContext
from weave.engine.scene_scheduler import SceneScheduler
from weave.logger import get_logger

from weave.canvas.interaction_router import InteractionRouter

log = get_logger("Canvas")

_DEFAULT_BG_COLOR = QColor(30, 33, 40)
_DEFAULT_GRID_COLOR = QColor(50, 55, 62)
_PEN_KEYS = (
    'grid_color', 'grid_line_width', 'grid_line_major_width',
    'grid_dot_width', 'grid_dot_major_width'
)

class Canvas(QGraphicsScene):
    """
    High-performance node graph canvas with state-machine-based interaction.
    """

    node_added = Signal(QGraphicsItem)
    node_removed = Signal(QGraphicsItem)
    connection_created = Signal(object, object)
    selection_changed_custom = Signal(list)
    eval_fence_idle = Signal()

    def __init__(self, parent=None, config=None):
        super().__init__(parent)

        # Single owner of the eval fence + restore flag for this scene.
        # eval_fence_idle stays as a canvas-level signal for existing
        # listeners (e.g. UndoManager); it simply mirrors context.idle.
        self.eval_context = EvaluationContext(self)
        self.eval_context.idle.connect(self.eval_fence_idle)

        # On the engine (WEAVE_RUST_CANVAS unset with weave_rs built, or =1):
        # evaluations run as weave_core jobs and node results live in the
        # engine (docs/RUST_UNTANGLE_PLAN.md R5c, RUST_APP_PLAN.md M1).
        self.canvas_engine = None
        from weave.canvas.rust_canvas import available as _rust_canvas, rust_canvas_requested
        if rust_canvas_requested():
            if _rust_canvas():
                from weave.canvas.rust_canvas import CanvasEngine
                self.canvas_engine = CanvasEngine(self)
            else:
                log.warning("WEAVE_RUST_CANVAS=1 but weave_rs is not built; "
                            "evaluating in Python")

        # Topologically ordered batch evaluation for dirty nodes.
        self.scheduler = SceneScheduler(self)

        # Undo/redo is a document-level concern, owned by the Canvas.
        # (Historically it lived on the ContextMenuProvider; the
        # provider now aliases this instance.)
        self.undo_manager = create_undo_manager(self, default_registry_map)

        self._style_manager = StyleManager.instance()
        self._sync_style_cache()
        self._update_grid_pen()

        self._orchestrator = CanvasOrchestrator(
            self,
            margin=self._cached_margin,
            min_width=self._cached_min_width,
            min_height=self._cached_min_height,
            debounce_ms=50,
            snap_radius=self._cached_connection_snap_radius,
        )

        self._node_manager = NodeManager(
            self, z_order_manager=self._orchestrator, grid_spacing=self._cached_grid_spacing,
        )

        self._context_menu_provider = ContextMenuProvider(self)
        self._grid_renderer = GridRenderer()

        # --- Interaction Router ---
        # Polices are resolved dynamically via ContractRegistry/WidgetCore auto-registration
        self.interaction_router = InteractionRouter(self)

        # --- State machine ---
        self.state_factory = create_state_factory()
        self._current_state: CanvasInteractionState = self.state_factory.create("default", self)

        self._in_press_dispatch = False
        self._in_move_dispatch = False
        self._dimmed_ports_cache: List[NodePort] = []
        self._dimming_source_port: Optional[NodePort] = None

        self.setBackgroundBrush(self._cached_bg_color)
        self.changed.connect(self._orchestrator.schedule_resize)
        self.selectionChanged.connect(self._on_selection_changed)
        self._orchestrator.recalculate_bounds()
        self._style_manager.register(self, StyleCategory.CANVAS)
        self._style_manager.theme_changed.connect(self._on_theme_changed)

        if config:
            self._style_manager.update(StyleCategory.CANVAS, **config)

    def _sync_style_cache(self):
        canvas_styles = self._style_manager.get_all(StyleCategory.CANVAS)
        self._cached_bg_color = canvas_styles.get('bg_color', _DEFAULT_BG_COLOR)
        self._cached_grid_color = canvas_styles.get('grid_color', _DEFAULT_GRID_COLOR)
        self._cached_grid_spacing = canvas_styles.get('grid_spacing', 20)
        self._cached_grid_line_width = canvas_styles.get('grid_line_width', 1.0)
        self._cached_grid_line_major_width = canvas_styles.get('grid_line_major_width', 2.0)
        self._cached_grid_dot_width = canvas_styles.get('grid_dot_width', 2.0)
        self._cached_grid_dot_major_width = canvas_styles.get('grid_dot_major_width', 3.0)
        self._cached_margin = canvas_styles.get('margin', 500)
        self._cached_min_width = canvas_styles.get('min_width', 3000)
        self._cached_min_height = canvas_styles.get('min_height', 2000)
        self._cached_snapping_enabled = canvas_styles.get('snapping_enabled', True)
        self._cached_connection_snap_radius = canvas_styles.get('connection_snap_radius', 25.0)
        self._cached_shake_to_disconnect = canvas_styles.get('shake_to_disconnect', True)
        self._cached_max_visible_grid_lines = canvas_styles.get('max_visible_grid_lines', 5000)

        grid_type_value = canvas_styles.get('grid_type', GridType.DOTS)
        if isinstance(grid_type_value, int):
            try:
                self._cached_grid_type = GridType(grid_type_value)
            except ValueError:
                self._cached_grid_type = GridType.DOTS
        else:
            self._cached_grid_type = grid_type_value

    def _update_grid_pen(self):
        color = self._cached_grid_color
        self._grid_line_pen = QPen(color)
        self._grid_line_pen.setWidthF(self._cached_grid_line_width)
        self._grid_line_pen.setCapStyle(Qt.PenCapStyle.RoundCap)

        self._grid_line_major_pen = QPen(color)
        self._grid_line_major_pen.setWidthF(self._cached_grid_line_major_width)
        self._grid_line_major_pen.setCapStyle(Qt.PenCapStyle.RoundCap)

        self._grid_dot_pen = QPen(color)
        self._grid_dot_pen.setWidthF(self._cached_grid_dot_width)
        self._grid_dot_pen.setCapStyle(Qt.PenCapStyle.RoundCap)

        self._grid_dot_major_pen = QPen(color)
        self._grid_dot_major_pen.setWidthF(self._cached_grid_dot_major_width)
        self._grid_dot_major_pen.setCapStyle(Qt.PenCapStyle.RoundCap)

    def on_style_changed(self, category, changes):
        if category != StyleCategory.CANVAS: return
        self._sync_style_cache()
        if 'bg_color' in changes:
            self.setBackgroundBrush(self._cached_bg_color)
        if any(k in changes for k in _PEN_KEYS):
            self._update_grid_pen()
        if any(k in changes for k in ('margin', 'min_width', 'min_height')):
            self._orchestrator.recalculate_bounds()
        if 'connection_snap_radius' in changes:
            self._orchestrator.snap_radius = self._cached_connection_snap_radius
        self.update()

    def apply_new_theme(self, theme_name: str):
        self._style_manager.apply_theme(theme_name)

    def _on_theme_changed(self, theme_name: str) -> None:
        self._node_manager.refresh_all_styles(self._style_manager)
        self.update()

    def set_state(self, state: CanvasInteractionState) -> None:
        old_state = self._current_state
        try:
            old_state.on_exit()
        except Exception as e:
            log.error(f"State exit failed for {old_state.__class__.__name__}: {e}")

        self._current_state = state

        try:
            self._current_state.on_enter()
        except Exception as e:
            log.error(f"State enter failed for {state.__class__.__name__}: {e}")

    @property
    def style_manager(self): return self._style_manager
    @property
    def shake_to_disconnect(self) -> bool: return self._cached_shake_to_disconnect
    @property
    def grid_spacing(self) -> int: return self._cached_grid_spacing
    @property
    def snapping_enabled(self) -> bool: return self._cached_snapping_enabled
    @property
    def connection_snap_radius(self) -> float: return self._cached_connection_snap_radius

    def set_config(self, **kwargs) -> None:
        self._style_manager.update(StyleCategory.CANVAS, **kwargs)

    def add_node(self, node: QGraphicsItem, pos: Tuple[float, float] = (0, 0)) -> None:
        if not getattr(node, 'unique_id', None):
            node.unique_id = node.get_uuid_string() if hasattr(node, 'get_uuid_string') else str(uuid.uuid4())
        self._node_manager.add_node(node, pos)
        self._orchestrator.schedule_resize()
        self.node_added.emit(node)

    def remove_node(self, node: QGraphicsItem) -> None:
        """Take *node* off the canvas for good and delete it.

        A removed node is never put back: undo and hot reload build a new
        one from a snapshot.  So once ``node_removed`` has told the
        listeners, its C++ side is deleted now.  Left alone, the node's
        reference cycles keep it until a later garbage collection, which
        tears its widget tree down in no particular order -- a splitter in
        a node body died in a pure virtual call that way
        (``suite_loader._release``).  Code still holding the node after
        this gets a ``RuntimeError``, not a crash.
        """
        try:
            nm = getattr(self, '_node_manager', None)
            if nm:
                nm.remove_node(node)
            else:
                self.removeItem(node)
        finally:
            self.node_removed.emit(node)
        if node.scene() is None:
            from weave.engine.suite_loader import delete_now
            delete_now(node)

    def spawn_node(self, node_cls: Type[QGraphicsItem], pos: QPointF) -> None:
        if getattr(node_cls, "node_deprecated", False):
            log.warning("Adding a deprecated node: %s is kept for saved "
                        "scenes only", getattr(node_cls, "node_name", None)
                        or node_cls.__name__)
        try:
            node = node_cls()
            self.add_node(node, (pos.x(), pos.y()))

            uid, cls_name, state, npos = capture_node_snapshot(node)
            self.undo_manager.push(
                AddNodeCommand(cls_name, state, uid, npos, default_registry_map()))
        except Exception as e:
            log.error(f"Failed to spawn {node_cls.__name__}: {e}")

    def clone_nodes(self, nodes: List[QGraphicsItem],
                    clone_map: Optional[Dict[QGraphicsItem, QGraphicsItem]] = None,
                    ) -> List[QGraphicsItem]:
        return self._node_manager.clone_nodes(nodes, clone_map)

    def drawBackground(self, painter: QPainter, rect: QRectF) -> None:
        super().drawBackground(painter, rect)
        grid_type = self._cached_grid_type
        spacing = self._cached_grid_spacing
        max_lines = self._cached_max_visible_grid_lines

        if not self._grid_renderer.should_render(rect, spacing, max_lines, grid_type):
            return

        painter.save()
        try:
            if grid_type in (GridType.DOTS, GridType.DOTS_ACCENT):
                pen = self._grid_dot_pen
                major_pen = self._grid_dot_major_pen
            else:
                pen = self._grid_line_pen
                major_pen = self._grid_line_major_pen

            self._grid_renderer.draw_grid(painter, rect, spacing, pen, grid_type, major_pen)
        finally:
            painter.restore()

    def contextMenuEvent(self, event: QGraphicsSceneContextMenuEvent) -> None:
        if event.modifiers() & Qt.KeyboardModifier.ControlModifier:
            event.ignore()
            return

        item = self.itemAt(event.scenePos(), QTransform())
        if isinstance(item, (NodeTrace, DragTrace)):
            item = None

        try:
            menu = self._context_menu_provider.create_menu(event.scenePos(), item)
            if menu:
                menu.exec(event.screenPos())
            event.accept()
        except Exception as e:
            log.error(f"Context menu failed: {e}")
            event.accept()

    def mousePressEvent(self, event: QGraphicsSceneMouseEvent) -> None:
        self._drop_stale_grab(event)

        if self._current_state.on_mouse_press(event):
            event.accept()
            return

        self._in_press_dispatch = True
        try:
            super().mousePressEvent(event)
        finally:
            self._in_press_dispatch = False
        self._current_state.after_scene_press(event)

    def _drop_stale_grab(self, event: QGraphicsSceneMouseEvent) -> None:
        """Release a mouse grab left over from an earlier gesture.

        A press with no other button already held must start a *fresh* grab.
        Qt, however, delivers a press straight to an existing mouse grabber
        **without** re-storing that grabber's button-down positions, so a grab
        that outlived its release (a gesture whose release never reached the
        scene — window focus loss, the cursor leaving the view, a synthetic
        press/release pair that lost its second half) makes the stale item
        teleport by the distance between the old and new press points on the
        first move, while the item actually clicked stays put.

        Weave never grabs the mouse explicitly, but Qt does: an embedded
        popup (a ``QComboBox`` dropdown inside a ``QGraphicsProxyWidget``
        becomes a child proxy item) grabs the mouse for as long as it is
        open, which is exactly how it receives the click that picks an
        item.  Dropping that grab left the popup hovering — the highlight
        still followed the cursor, because hover needs no grab — while the
        click that should have committed a selection and closed it went
        nowhere.  Qt marks such items as panels and nothing in Weave's own
        item tree is one, so ``isPanel()`` separates Qt's deliberate grab
        from the implicit press grab this method exists to clean up.

        Multi-button gestures (a second button pressed while the first is
        held) legitimately have a live grab and are left alone.
        """
        if event.buttons() != event.button():
            return  # another button is already down — the grab is genuine

        grabber = self.mouseGrabberItem()
        if grabber is None:
            return

        if grabber.isPanel():
            return  # an open popup — Qt grabbed this on purpose

        try:
            grabber.ungrabMouse()
        except RuntimeError:
            pass  # item already destroyed; the grab dies with it
        log.debug("Dropped a stale mouse grab before a fresh press.")

    def mouseDoubleClickEvent(self, event: QGraphicsSceneMouseEvent) -> None:
        if self._current_state.on_mouse_double_click(event):
            event.accept()
            return

        self._in_press_dispatch = True
        try:
            super().mouseDoubleClickEvent(event)
        finally:
            self._in_press_dispatch = False

    def mouseReleaseEvent(self, event: QGraphicsSceneMouseEvent) -> None:
        if self._current_state.on_mouse_release(event):
            event.accept()
            return

        super().mouseReleaseEvent(event)

        if self.interaction_router.is_widget_active():
            self.interaction_router.request_update()

    def mouseMoveEvent(self, event: QGraphicsSceneMouseEvent) -> None:
        if self._in_press_dispatch or self._in_move_dispatch:
            return

        self._in_move_dispatch = True
        try:
            if self._current_state.on_mouse_move(event):
                event.accept()
                return

            super().mouseMoveEvent(event)

            router = self.interaction_router
            if router.is_widget_active():
                router.request_update()

            # Snapping is gated on gesture *ownership*, not on widget focus:
            # the scene focuses the node's proxy on any press over the widget
            # area (even a passive label that let the node take the drag), so
            # gating on is_widget_active() silently dropped snapping for those
            # node drags.
            if not router.owns_mouse_gesture():
                self._current_state.apply_grid_snapping(event)
        finally:
            self._in_move_dispatch = False

    def keyPressEvent(self, event: QKeyEvent) -> None:
        if self.interaction_router.route_key_event(event):
            event.accept()
            return

        if self.interaction_router.is_widget_active() or self.interaction_router.is_text_editing():
            super().keyPressEvent(event)
            event.accept()
            self.interaction_router.request_update()
            return

        mod = event.modifiers()
        ctrl = bool(mod & Qt.KeyboardModifier.ControlModifier)
        alt = bool(mod & Qt.KeyboardModifier.AltModifier)

        if ctrl and not alt and event.key() == Qt.Key.Key_Z:
            if self._current_state.keyPressEvent(event):
                event.accept()
                return

        if self._current_state.keyPressEvent(event):
            event.accept()
            return

        super().keyPressEvent(event)

    def _duplicate_selected_nodes(self) -> None:
        selected_nodes = get_movable_nodes(self.selectedItems())
        if selected_nodes:
            self._node_manager.clone_nodes(selected_nodes)

    def _select_all_nodes(self) -> None:
        for item in get_movable_nodes(self.items()):
            item.setSelected(True)

    def _create_connection(self, start: NodePort, end: NodePort) -> Optional[NodeTrace]:
        # An input takes one wire, and a new one replaces it
        # (NodePort.add_trace). That removal is recorded first, in one macro
        # with the connect, so one undo puts the old wire back.
        displaced = self._displaced_connection(start, end)
        if displaced is not None:
            trace, conn = displaced
            self.undo_manager.begin_macro("Replace Connection")
            ConnectionFactory.remove(trace, trigger_compute=False)
            from weave.canvas.undo_commands import RemoveConnectionsCommand
            self.undo_manager.push(RemoveConnectionsCommand([conn]))
        try:
            return self._connect_and_record(start, end)
        finally:
            if displaced is not None:
                self.undo_manager.end_macro()

    @staticmethod
    def _displaced_connection(start: NodePort, end: NodePort):
        """The wire a connection from *start* to *end* would replace on its
        input, as ``(trace, (src_uid, output, dst_uid, input))``, or None."""
        if not PortUtils.are_compatible(start, end):
            return None
        _out, inp = PortUtils.order_ports(PortUtils.resolve_alias(start), PortUtils.resolve_alias(end))
        for trace in list(getattr(inp, 'connected_traces', ())):
            src = getattr(trace, 'source', None)
            src_node, dst_node = getattr(src, 'node', None), getattr(inp, 'node', None)
            if src_node is not None and dst_node is not None:
                return trace, (get_node_uid(src_node), getattr(src, 'name', ''),
                               get_node_uid(dst_node), getattr(inp, 'name', ''))
        return None

    def _connect_and_record(self, start: NodePort, end: NodePort) -> Optional[NodeTrace]:
        result = ConnectionFactory.create(self, start, end, validate=True, trigger_compute=True)
        if result:
            # The drag may start on either end, and an alias port stands in
            # for its member: the trace holds the ports actually joined,
            # output first, which is the order the undo record means.
            source, target = result.source, result.target
            self.connection_created.emit(source, target)
            src_node = getattr(source, 'node', None)
            dst_node = getattr(target, 'node', None)
            if src_node and dst_node:
                conn_tuple = (get_node_uid(src_node), getattr(source, 'name', ''),
                              get_node_uid(dst_node), getattr(target, 'name', ''))
                self.undo_manager.push(AddConnectionCommand(conn_tuple))
        return result

    def show_compatible_node_menu(self, source_port: NodePort, scene_pos: QPointF) -> None:
        provider = getattr(self, '_context_menu_provider', None)
        if provider is None: return
        views = self.views()
        view = views[0] if views else None
        if view is None: return
        view_pos = view.mapFromScene(scene_pos)
        screen_pos = view.mapToGlobal(view_pos)
        provider.show_compatible_node_menu(source_port, scene_pos, screen_pos)

    def _set_global_port_dimming(self, active: bool, source_port: Optional[NodePort]) -> None:
        if not hasattr(self, '_node_manager'): return

        if active:
            if self._dimmed_ports_cache and self._dimming_source_port is source_port:
                return
            self._dimmed_ports_cache.clear()
            self._dimming_source_port = source_port
            for node in self._node_manager.nodes:
                inputs = getattr(node, 'inputs', ())
                outputs = getattr(node, 'outputs', ())
                s_in = getattr(node, '_summary_input', None)
                s_out = getattr(node, '_summary_output', None)
                summaries = (p for p in (s_in, s_out) if p is not None)
                ports = itertools.chain(inputs, outputs, summaries)

                for port in ports:
                    if port == source_port: continue
                    if not PortUtils.are_compatible(source_port, port):
                        set_conn = getattr(port, 'set_connection_state', None)
                        if set_conn: set_conn(False)
                        self._dimmed_ports_cache.append(port)
        else:
            for port in self._dimmed_ports_cache:
                reset_conn = getattr(port, 'reset_connection_state', None)
                if reset_conn: reset_conn()
            self._dimmed_ports_cache.clear()
            self._dimming_source_port = None

    def _on_selection_changed(self) -> None:
        QTimer.singleShot(0, self._defer_z_order)
        selected = self.selectedItems()
        self._current_state.on_selection_changed(selected)
        self.selection_changed_custom.emit(selected)

    def _defer_z_order(self) -> None:
        valid_items = [item for item in self.selectedItems() if item.scene() is self]
        if not valid_items: return
        if hasattr(self._orchestrator, 'bring_items_to_front'):
            self._orchestrator.bring_items_to_front(valid_items)
        else:
            for item in valid_items:
                self._orchestrator.bring_to_front(item)

    @property
    def bg_color(self) -> QColor: return self._cached_bg_color
    @property
    def grid_color(self) -> QColor: return self._cached_grid_color
    @property
    def margin(self) -> int: return self._cached_margin
    @property
    def min_width(self) -> int: return self._cached_min_width
    @property
    def min_height(self) -> int: return self._cached_min_height
    @property
    def grid_type(self) -> GridType: return self._cached_grid_type
    @property
    def grid_line_width(self) -> float: return self._cached_grid_line_width
    @property
    def grid_line_major_width(self) -> float: return self._cached_grid_line_major_width
    @property
    def grid_dot_width(self) -> float: return self._cached_grid_dot_width
    @property
    def grid_dot_major_width(self) -> float: return self._cached_grid_dot_major_width
