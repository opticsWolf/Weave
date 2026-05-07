# -*- coding: utf-8 -*-
"""
Weave: Canvas Core — Production Grade
=====================================
A high-performance PySide6 node-graph canvas with state-machine-based
interaction, atomic state transitions, and O(1) port dimming.

Merges:
  • Smart proxy repaint filtering (Qwen) to avoid unnecessary paint cycles.
  • Live-selection deferred z-order + guaranteed signal emission (Gemini).
  • Clean sectioning, explicit docstrings, and single-statement lines.
  • Dead-code removal and tightened import surface.
"""

from typing import Optional, Tuple, List, Type
import itertools
import uuid

from PySide6.QtCore import Qt, QRectF, QPointF, Signal, QTimer
from PySide6.QtWidgets import (
    QGraphicsScene, QGraphicsItem, QGraphicsProxyWidget, QGraphicsTextItem,
    QGraphicsSceneContextMenuEvent, QGraphicsSceneMouseEvent,
    QLineEdit, QTextEdit, QPlainTextEdit, QAbstractSpinBox,
)
from PySide6.QtGui import QPainter, QTransform, QColor, QPen, QKeyEvent

from weave.canvas.canvas_grid import GridRenderer, GridType
from weave.canvas.canvas_orchestrator import CanvasOrchestrator
from weave.canvas.canvas_nodemanager import NodeManager
from weave.canvas.canvas_menu import ContextMenuProvider
from weave.canvas.canvas_states import (
    CanvasInteractionState, create_state_factory, get_movable_nodes,
)
from weave.portutils import PortUtils, ConnectionFactory
from weave.node.node_port import NodePort
from weave.node.node_trace import NodeTrace, DragTrace
from weave.canvas.undo_commands import (
    get_node_uid, AddNodeCommand, capture_node_snapshot, AddConnectionCommand
)
from weave.stylemanager import StyleManager, StyleCategory
from weave.logger import get_logger

log = get_logger("Canvas")

# -----------------------------------------------------------------------------
# Constants
# -----------------------------------------------------------------------------
_DEFAULT_BG_COLOR = QColor(30, 33, 40)
_DEFAULT_GRID_COLOR = QColor(50, 55, 62)
_PEN_KEYS = (
    'grid_color', 'grid_line_width', 'grid_line_major_width',
    'grid_dot_width', 'grid_dot_major_width'
)
# Fast widget type checking in hot repaint paths
_TEXT_INPUT_WIDGETS = (QLineEdit, QTextEdit, QPlainTextEdit, QAbstractSpinBox)


# -----------------------------------------------------------------------------
# Canvas
# -----------------------------------------------------------------------------
class Canvas(QGraphicsScene):
    """
    High-performance node graph canvas with state-machine-based interaction.
    """

    node_added = Signal(QGraphicsItem)
    node_removed = Signal(QGraphicsItem)
    connection_created = Signal(object, object)  # (source_port, target_port)
    selection_changed_custom = Signal(list)
    eval_fence_idle = Signal()

    def __init__(self, parent=None, config=None):
        super().__init__(parent)

        self._eval_fence: int = 0
        self._style_manager = StyleManager.instance()

        # --- Cached style parameters ---
        self._cached_bg_color = _DEFAULT_BG_COLOR
        self._cached_grid_color = _DEFAULT_GRID_COLOR
        self._cached_grid_type = GridType.DOTS
        self._cached_grid_spacing = 20
        self._cached_grid_line_width = 1.0
        self._cached_grid_line_major_width = 2.0
        self._cached_grid_dot_width = 2.0
        self._cached_grid_dot_major_width = 3.0
        self._cached_margin = 500
        self._cached_min_width = 3000
        self._cached_min_height = 2000
        self._cached_snapping_enabled = True
        self._cached_connection_snap_radius = 25.0
        self._cached_shake_to_disconnect = False
        self._cached_max_visible_grid_lines = 5000

        self._grid_line_pen = None
        self._grid_line_major_pen = None
        self._grid_dot_pen = None
        self._grid_dot_major_pen = None

        self._sync_style_cache()
        self._update_grid_pen()

        # --- Subsystems ---
        self._orchestrator = CanvasOrchestrator(
            self,
            margin=self._cached_margin,
            min_width=self._cached_min_width,
            min_height=self._cached_min_height,
            debounce_ms=50,
            snap_radius=self._cached_connection_snap_radius,
        )

        self._node_manager = NodeManager(
            self,
            z_order_manager=self._orchestrator,
            grid_spacing=self._cached_grid_spacing,
        )

        self._context_menu_provider = ContextMenuProvider(self)
        self._grid_renderer = GridRenderer()

        # --- State machine ---
        self.state_factory = create_state_factory()
        self._current_state: CanvasInteractionState = self.state_factory.create("default", self)

        # --- Re-entrancy guards ---
        self._in_press_dispatch = False
        self._in_move_dispatch = False

        # --- Port dimming cache (O(1) drag path) ---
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

    # =========================================================================
    # Style & Theme
    # =========================================================================

    def _sync_style_cache(self):
        """Pull all canvas-relevant styles into local cache."""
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
        """Rebuild QPen objects after style changes."""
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
        """React to live style updates from the StyleManager."""
        if category != StyleCategory.CANVAS:
            return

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
        """Switch the global theme."""
        self._style_manager.apply_theme(theme_name)

    def _on_theme_changed(self, theme_name: str) -> None:
        """Refresh all node styles when the theme changes."""
        self._node_manager.refresh_all_styles(self._style_manager)
        self.update()

    # =========================================================================
    # State Machine
    # =========================================================================

    def set_state(self, state: CanvasInteractionState) -> None:
        """
        Atomic state transition with lifecycle safety.
        Ensures on_exit/on_enter are called and exceptions are logged.
        """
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

    # =========================================================================
    # Configuration API
    # =========================================================================

    @property
    def style_manager(self):
        return self._style_manager

    @property
    def shake_to_disconnect(self) -> bool:
        return self._cached_shake_to_disconnect

    @property
    def grid_spacing(self) -> int:
        return self._cached_grid_spacing

    @property
    def snapping_enabled(self) -> bool:
        return self._cached_snapping_enabled

    @property
    def connection_snap_radius(self) -> float:
        return self._cached_connection_snap_radius

    def set_config(self, **kwargs) -> None:
        self._style_manager.update(StyleCategory.CANVAS, **kwargs)

    # =========================================================================
    # Node Management
    # =========================================================================

    def add_node(self, node: QGraphicsItem, pos: Tuple[float, float] = (0, 0)) -> None:
        """Add a node to the scene, assigning a unique ID if absent."""
        if not getattr(node, 'unique_id', None):
            node.unique_id = node.get_uuid_string() if hasattr(node, 'get_uuid_string') else str(uuid.uuid4())

        self._node_manager.add_node(node, pos)
        self._orchestrator.schedule_resize()
        self.node_added.emit(node)

    def remove_node(self, node: QGraphicsItem) -> None:
        """Remove a node, guaranteeing the node_removed signal is emitted."""
        try:
            nm = getattr(self, '_node_manager', None)
            if nm:
                nm.remove_node(node)
            else:
                self.removeItem(node)
        finally:
            self.node_removed.emit(node)

    def spawn_node(self, node_cls: Type[QGraphicsItem], pos: QPointF) -> None:
        """Instantiate, place, and register undo for a new node."""
        try:
            node = node_cls()
            self.add_node(node, (pos.x(), pos.y()))

            provider = getattr(self, '_context_menu_provider', None)
            undo_manager = getattr(provider, '_undo_manager', None) if provider else None

            if undo_manager:
                uid, cls_name, state, npos = capture_node_snapshot(node)
                cmd = AddNodeCommand(
                    cls_name, state, uid, npos,
                    provider._get_registry_map(),
                )
                undo_manager.push(cmd)
        except Exception as e:
            log.error(f"Failed to spawn {node_cls.__name__}: {e}")

    def clone_nodes(self, nodes: List[QGraphicsItem]) -> List[QGraphicsItem]:
        return self._node_manager.clone_nodes(nodes)

    # =========================================================================
    # Rendering
    # =========================================================================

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

            self._grid_renderer.draw_grid(
                painter, rect, spacing, pen, grid_type, major_pen
            )
        finally:
            painter.restore()

    # =========================================================================
    # Context Menu
    # =========================================================================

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

    # =========================================================================
    # Mouse Event Handlers
    # =========================================================================

    def mousePressEvent(self, event: QGraphicsSceneMouseEvent) -> None:
        if self._current_state.on_mouse_press(event):
            event.accept()
            return

        self._in_press_dispatch = True
        try:
            super().mousePressEvent(event)
        finally:
            self._in_press_dispatch = False

        if self._is_widget_editing():
            self._ensure_proxy_focus()

    def mouseDoubleClickEvent(self, event: QGraphicsSceneMouseEvent) -> None:
        if self._current_state.on_mouse_double_click(event):
            event.accept()
            return

        self._in_press_dispatch = True
        try:
            super().mouseDoubleClickEvent(event)
        finally:
            self._in_press_dispatch = False

        if self._is_widget_editing():
            self._ensure_proxy_focus()

    def mouseReleaseEvent(self, event: QGraphicsSceneMouseEvent) -> None:
        if self._current_state.on_mouse_release(event):
            event.accept()
            return

        super().mouseReleaseEvent(event)

        if self._is_widget_editing():
            self._update_editing_proxy()

    def mouseMoveEvent(self, event: QGraphicsSceneMouseEvent) -> None:
        if self._in_press_dispatch or self._in_move_dispatch:
            return

        self._in_move_dispatch = True
        try:
            if self._current_state.on_mouse_move(event):
                event.accept()
                return

            super().mouseMoveEvent(event)

            if self._current_state.suppressed_node is not None:
                self._update_editing_proxy()
                return

            self._current_state.apply_grid_snapping(event)
        finally:
            self._in_move_dispatch = False

    # =========================================================================
    # Keyboard Event Handling
    # =========================================================================

    def keyPressEvent(self, event: QKeyEvent) -> None:
        # Widget guard FIRST to preserve native text-edit shortcuts (Ctrl+Z, etc.)
        if self._is_widget_editing():
            if event.key() == Qt.Key.Key_Escape:
                self._exit_widget_editing()
                event.accept()
                return

            super().keyPressEvent(event)
            event.accept()
            self._update_editing_proxy()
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

    # =========================================================================
    # Widget-Editing Helpers
    # =========================================================================

    def _is_widget_editing(self) -> bool:
        if self._current_state.suppressed_node is not None:
            return True

        focus = self.focusItem()
        if isinstance(focus, QGraphicsProxyWidget):
            return True

        if isinstance(focus, QGraphicsTextItem):
            return bool(focus.textInteractionFlags() & Qt.TextInteractionFlag.TextEditable)

        return False

    def _get_editing_proxy(self) -> Optional[QGraphicsProxyWidget]:
        node = self._current_state.suppressed_node
        if node is not None:
            core = getattr(node, '_widget_core', None)
            if core is not None:
                proxy = core.get_proxy()
                if proxy is not None:
                    return proxy

        focus_item = self.focusItem()
        if isinstance(focus_item, QGraphicsProxyWidget):
            return focus_item

        return None

    def _ensure_proxy_focus(self) -> None:
        proxy = self._get_editing_proxy()
        if proxy is not None and not proxy.hasFocus():
            proxy.setFocus(Qt.FocusReason.OtherFocusReason)

    def _update_editing_proxy(self) -> None:
        """
        Force a repaint of the proxy widget only when the inner focused
        widget is a text input. Avoids unnecessary paint cycles for
        sliders, buttons, etc.
        """
        proxy = self._get_editing_proxy()
        if proxy is None:
            return

        container = proxy.widget()
        if container is None:
            return

        focus_widget = container.focusWidget()
        if isinstance(focus_widget, _TEXT_INPUT_WIDGETS):
            proxy.update()

    def _exit_widget_editing(self) -> None:
        self._current_state.exit_widget_editing()

        focus_item = self.focusItem()
        if isinstance(focus_item, (QGraphicsProxyWidget, QGraphicsTextItem)):
            focus_item.clearFocus()

    def _duplicate_selected_nodes(self) -> None:
        selected_nodes = get_movable_nodes(self.selectedItems())
        if selected_nodes:
            self._node_manager.clone_nodes(selected_nodes)

    def _select_all_nodes(self) -> None:
        for item in get_movable_nodes(self.items()):
            item.setSelected(True)

    # =========================================================================
    # Connection Helpers
    # =========================================================================

    def _create_connection(self, start: NodePort, end: NodePort) -> Optional[NodeTrace]:
        result = ConnectionFactory.create(
            self, start, end,
            validate=True,
            trigger_compute=True,
        )
        if result:
            self.connection_created.emit(start, end)

            provider = getattr(self, '_context_menu_provider', None)
            if provider is not None and hasattr(provider, '_undo_manager'):
                src_node = getattr(start, 'node', None)
                dst_node = getattr(end, 'node', None)
                if src_node and dst_node:
                    conn_tuple = (
                        get_node_uid(src_node), getattr(start, 'name', ''),
                        get_node_uid(dst_node), getattr(end, 'name', '')
                    )
                    provider._undo_manager.push(AddConnectionCommand(conn_tuple))

        return result

    def show_compatible_node_menu(self, source_port: NodePort, scene_pos: QPointF) -> None:
        provider = getattr(self, '_context_menu_provider', None)
        if provider is None:
            return

        views = self.views()
        view = views[0] if views else None
        if view is None:
            return

        view_pos = view.mapFromScene(scene_pos)
        screen_pos = view.mapToGlobal(view_pos)
        provider.show_compatible_node_menu(source_port, scene_pos, screen_pos)

    def _set_global_port_dimming(self, active: bool, source_port: Optional[NodePort]) -> None:
        """
        Dim incompatible ports during connection drag.

        Optimized to eliminate dynamic list allocations, minimize double
        getattr/hasattr lookups, and cache dimmed ports for O(1)
        performance on continuous drag moves.
        """
        if not hasattr(self, '_node_manager'):
            return

        if active:
            # Skip re-evaluation if we've already cached for this source port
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
                    if port == source_port:
                        continue

                    if not PortUtils.are_compatible(source_port, port):
                        set_conn = getattr(port, 'set_connection_state', None)
                        if set_conn:
                            set_conn(False)
                        self._dimmed_ports_cache.append(port)
        else:
            for port in self._dimmed_ports_cache:
                reset_conn = getattr(port, 'reset_connection_state', None)
                if reset_conn:
                    reset_conn()

            self._dimmed_ports_cache.clear()
            self._dimming_source_port = None

    # =========================================================================
    # Selection & Deferred Depth
    # =========================================================================

    def _on_selection_changed(self) -> None:
        # Defer to avoid event-loop stalls; fetch live selection at call time
        QTimer.singleShot(0, self._defer_z_order)

        selected = self.selectedItems()
        self._current_state.on_selection_changed(selected)
        self.selection_changed_custom.emit(selected)

    def _defer_z_order(self) -> None:
        """
        Execute depth sorting asynchronously.

        Uses the absolute latest selection state at execution time and
        leverages bulk bring-to-front when available.
        """
        valid_items = [
            item for item in self.selectedItems()
            if item.scene() is self
        ]

        if not valid_items:
            return

        if hasattr(self._orchestrator, 'bring_items_to_front'):
            self._orchestrator.bring_items_to_front(valid_items)
        else:
            for item in valid_items:
                self._orchestrator.bring_to_front(item)

    # =========================================================================
    # Property Getters
    # =========================================================================

    @property
    def bg_color(self) -> QColor:
        return self._cached_bg_color

    @property
    def grid_color(self) -> QColor:
        return self._cached_grid_color

    @property
    def margin(self) -> int:
        return self._cached_margin

    @property
    def min_width(self) -> int:
        return self._cached_min_width

    @property
    def min_height(self) -> int:
        return self._cached_min_height

    @property
    def grid_type(self) -> GridType:
        return self._cached_grid_type

    @property
    def grid_line_width(self) -> float:
        return self._cached_grid_line_width

    @property
    def grid_line_major_width(self) -> float:
        return self._cached_grid_line_major_width

    @property
    def grid_dot_width(self) -> float:
        return self._cached_grid_dot_width

    @property
    def grid_dot_major_width(self) -> float:
        return self._cached_grid_dot_major_width