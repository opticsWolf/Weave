# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only
"""

from __future__ import annotations
from typing import Optional

from PySide6.QtWidgets import (
    QGraphicsItem,
    QGraphicsProxyWidget,
    QGraphicsSceneMouseEvent,
)
from PySide6.QtCore import Qt, QPointF, QRectF
from PySide6.QtGui import QKeyEvent

from weave.logger import get_logger
from weave.canvas.states.base import CanvasInteractionState, InteractionHandler
from weave.canvas.states.utils import (
    ItemResolver, OptimizedShakeRecognizer, StylableStateMixin, get_movable_nodes
)
from weave.canvas.commands import CanvasCommandsMixin
from weave.node.port_utils import ConnectionFactory, PortUtils
from weave.node.port import NodePort
from weave.node.subcomponents import ResizeHandle
from weave.node.trace import DragTrace, NodeTrace
from weave.canvas.undo_commands import get_node_uid
from weave.canvas.states.shake_gesture import ShakeGestureRouter

log = get_logger("DefaultState")

_SHORTCUTS = (
    (Qt.Key.Key_Delete, False, False, False, "cmd_delete_selected"),
    (Qt.Key.Key_Backspace, False, False, False, "cmd_disconnect_selected"),
    (Qt.Key.Key_D, True, False, False, "cmd_duplicate_selected"),
    (Qt.Key.Key_A, True, False, False, "cmd_select_all"),
    (Qt.Key.Key_G, True, True, False, "cmd_ungroup_selected"),
    (Qt.Key.Key_G, True, False, False, "cmd_group_selected"),
    (Qt.Key.Key_S, True, True, False, "cmd_save_as"),
    (Qt.Key.Key_S, True, False, False, "cmd_save"),
    (Qt.Key.Key_N, True, False, False, "cmd_new"),
    (Qt.Key.Key_O, True, False, False, "cmd_open"),
    (Qt.Key.Key_C, True, True, False, "cmd_clear_canvas"),
)

class ProxyWidgetHandler:
    def try_handle(
        self,
        event: QGraphicsSceneMouseEvent,
        state: "DefaultInteractionState",
    ) -> bool:
        scene_pos = event.scenePos()
        if not state._is_interactive_widget_click(scene_pos):
            return False
        state._ensure_node_selected(scene_pos, event)
        return state._yield_to_proxy(scene_pos, event)


class PortHandler:
    def try_handle(self, event: QGraphicsSceneMouseEvent, state: "DefaultInteractionState") -> bool:
        if event.button() != Qt.MouseButton.LeftButton:
            return False

        port = ItemResolver.resolve_port_at(state.canvas, event.scenePos())
        if port is None:
            return False

        if getattr(port, "is_summary_port", False):
            return False

        # A group's alias port drags from the member port behind it; the
        # alias itself stays the pressed port for the detach distance.
        real = PortUtils.resolve_alias(port)
        if not real.is_output and real.connected_traces:
            trace = real.connected_traces[0]
            source = trace.source
            if source:
                state.request_transition(
                    "connection_drag",
                    start_port=source,
                    pending_detach_port=port,
                    pending_detach_trace=trace,
                )
                event.accept()
                return True

        state.request_transition("connection_drag", start_port=real)
        event.accept()
        return True


class NodeButtonHandler:
    _HIT_PAD_BTN = 5
    _HIT_PAD_SLIDER = 3

    def try_handle(self, event: QGraphicsSceneMouseEvent, state: "DefaultInteractionState") -> bool:
        if event.button() != Qt.MouseButton.LeftButton:
            return False

        node = ItemResolver.resolve_node_at(state.canvas, event.scenePos())
        if node is None:
            return False

        local_pos = node.mapFromScene(event.scenePos())
        header = node.header
        uid = get_node_uid(node)

        # Header buttons with their own action (a group's); the minimize
        # button has none -- it is handled below, with undo.
        if hasattr(header, "button_at"):
            button = header.button_at(local_pos, self._HIT_PAD_BTN)
            if button is not None and button.on_click is not None:
                button.click()
                return True

        if hasattr(header, "get_minimize_btn_rect"):
            btn = header.get_minimize_btn_rect()
            if not btn.isEmpty():
                hit = btn.adjusted(-self._HIT_PAD_BTN, -self._HIT_PAD_BTN, self._HIT_PAD_BTN, self._HIT_PAD_BTN)
                if hit.contains(local_pos):
                    # Shift, not Ctrl: Ctrl+double-click clones the node.
                    # (The view adds Ctrl to a Shift press for selection.)
                    if event.modifiers() & Qt.KeyboardModifier.ShiftModifier:
                        self._toggle_ports_collapsed(node, uid, state)
                    else:
                        self._step_minimize(node, uid, state)
                    return True

        if hasattr(header, "get_state_slider_rect"):
            slider = header.get_state_slider_rect()
            if not slider.isEmpty():
                hit = slider.adjusted(-self._HIT_PAD_SLIDER, -self._HIT_PAD_SLIDER, self._HIT_PAD_SLIDER, self._HIT_PAD_SLIDER)
                if hit.contains(local_pos):
                    from weave.canvas.undo_commands import NodePropertyCommand
                    # A group's slider sets its members' states: record those,
                    # all in one command.
                    targets = node.state_targets() if hasattr(node, "state_targets") else [node]
                    olds = [(t, getattr(t, "_state", None)) for t in targets]
                    node.cycle_state()
                    changes = [(get_node_uid(t), old, getattr(t, "_state", None)) for t, old in olds]
                    changes = [c for c in changes if c[1] != c[2]]
                    if changes:
                        state._push_cmd(NodePropertyCommand(changes, "set_state", "Cycle state"))
                    return True

        return False

    @staticmethod
    def _step_minimize(node, uid, state: "DefaultInteractionState") -> None:
        """The minimize button's cycle: full node, ports collapsed into
        the header, minimized, and back to the full node."""
        from weave.canvas.undo_commands import CollapsePortsCommand, ToggleMinimizeCommand
        if not node.is_minimized and not getattr(node, "ports_collapsed", True):
            node.set_ports_collapsed(True)
            state._push_cmd(CollapsePortsCommand([(uid, True)]))
        elif not node.is_minimized:
            node.toggle_minimize()
            state._push_cmd(ToggleMinimizeCommand([(uid, True)]))
        else:
            mgr = getattr(state.canvas, "undo_manager", None)
            if mgr is not None:
                mgr.begin_macro("Expand node")
            try:
                if getattr(node, "ports_collapsed", False):
                    node.set_ports_collapsed(False)
                    state._push_cmd(CollapsePortsCommand([(uid, False)]))
                node.toggle_minimize()
                state._push_cmd(ToggleMinimizeCommand([(uid, False)]))
            finally:
                if mgr is not None:
                    mgr.end_macro()

    @staticmethod
    def _toggle_ports_collapsed(node, uid, state: "DefaultInteractionState") -> None:
        """Shift+click on the minimize button: between the full node and
        its ports collapsed, never minimizing.  A minimized node expands
        with its ports collapsed."""
        from weave.canvas.undo_commands import CollapsePortsCommand, ToggleMinimizeCommand
        if not hasattr(node, "set_ports_collapsed"):
            return
        if not node.is_minimized:
            collapsed = not node.ports_collapsed
            node.set_ports_collapsed(collapsed)
            state._push_cmd(CollapsePortsCommand([(uid, collapsed)]))
            return
        mgr = getattr(state.canvas, "undo_manager", None)
        if mgr is not None:
            mgr.begin_macro("Expand node")
        try:
            if not node.ports_collapsed:
                node.set_ports_collapsed(True)
                state._push_cmd(CollapsePortsCommand([(uid, True)]))
            node.toggle_minimize()
            state._push_cmd(ToggleMinimizeCommand([(uid, False)]))
        finally:
            if mgr is not None:
                mgr.end_macro()


class ResizeHandleHandler:
    def try_handle(self, event: QGraphicsSceneMouseEvent, state: "DefaultInteractionState") -> bool:
        if event.button() != Qt.MouseButton.LeftButton:
            return False

        pos = event.scenePos()
        pad = self._hit_pad(state.canvas, event)
        node = self._node_with_handle_at(state.canvas, pos, pad)
        if node is None:
            return False

        state._begin_resize(node, event)
        event.accept()
        return True

    # A grip narrower than this many screen pixels is widened to it.
    MIN_SCREEN_PAD = 6.0

    def _hit_pad(self, canvas, event: QGraphicsSceneMouseEvent) -> Optional[float]:
        """The grip's hit half-width in scene units: the theme's hover
        width, or wider when zoomed out so it never shrinks on screen."""
        widget = event.widget()
        view = widget.parentWidget() if widget is not None else None
        if view not in canvas.views():
            view = next(iter(canvas.views()), None)
        if view is None:
            return None
        scale = view.transform().m11()
        if scale <= 0:
            return None
        return self.MIN_SCREEN_PAD / scale

    def _node_with_handle_at(self, canvas, pos: QPointF, pad: Optional[float]):
        """The node whose resize grip is under *pos*, or None.

        The grip reaches past the node's outline, where a press resolves
        to no node at all, so grips are looked up near *pos* rather than
        through the node under it.  A node lying over the grip wins.
        """
        front = ItemResolver.resolve_node_at(canvas, pos)
        reach = 40.0 + (pad or 0.0)
        area = QRectF(pos.x() - reach, pos.y() - reach, 2 * reach, 2 * reach)
        for item in canvas.items(area, Qt.ItemSelectionMode.IntersectsItemBoundingRect,
                                 Qt.SortOrder.DescendingOrder):
            if not isinstance(item, ResizeHandle) or not item.isVisible():
                continue
            node = item._node
            if front is not None and front is not node:
                continue
            if getattr(node, "is_minimized", False):
                continue
            theme_pad = node._config['resize_handle_hover_width']
            if item.contains_scene_pos(pos, max(theme_pad, pad or 0.0)):
                return node
        return None


class DefaultInteractionState(StylableStateMixin, CanvasInteractionState):

    def __init__(self, canvas):
        super().__init__(canvas)
        self._init_style_cache()

        self._shake_recognizer = OptimizedShakeRecognizer(
            threshold=self._shake_threshold,
            min_changes=self._shake_min_changes,
            timeout_ms=self._shake_timeout_ms,
        )

        self._is_dragging = False
        self._drag_started_pos: Optional[QPointF] = None
        self._last_mouse_pos: Optional[QPointF] = None
        self._drag_start_positions: dict = {}

        # Whether the last press landed on an interactive widget.
        self._press_on_widget = False

        self._resize_node: Optional[QGraphicsItem] = None
        self._resize_start_scene_pos: Optional[QPointF] = None
        self._resize_start_size: tuple = (0.0, 0.0)

        self._press_handlers: list[InteractionHandler] = [
            ProxyWidgetHandler(),
            PortHandler(),
            ResizeHandleHandler(),
            NodeButtonHandler(),
        ]

    def _on_style_cache_updated(self) -> None:
        rec = getattr(self, "_shake_recognizer", None)
        if rec is not None:
            rec.threshold = self._shake_threshold
            rec.min_changes = self._shake_min_changes
            rec.timeout_ms = self._shake_timeout_ms

    @property
    def suppressed_node(self) -> Optional[QGraphicsItem]:
        router = getattr(self.canvas, "interaction_router", None)
        if router and router._locked_nodes:
            return next(iter(router._locked_nodes.keys()), None)
        return None

    def exit_widget_editing(self) -> None:
        router = getattr(self.canvas, "interaction_router", None)
        if router:
            router.exit_widget_editing()

    def _is_interactive_widget_click(self, scene_pos: QPointF) -> bool:
        node = ItemResolver.resolve_node_at(self.canvas, scene_pos)
        if node is None:
            return False
        core = getattr(node, "_widget_core", None)
        if core is None:
            return False
        return core.is_interactive_at(scene_pos)

    def _yield_to_proxy(self, scene_pos: QPointF, event: QGraphicsSceneMouseEvent) -> bool:
        node = ItemResolver.resolve_node_at(self.canvas, scene_pos)
        if node is None:
            return False

        core = getattr(node, "_widget_core", None)
        if core is None:
            return False

        if core.activate_at(scene_pos):
            return True

        hit = core.widget_at(scene_pos)
        if hit is not None:
            leaf_widget, _ = hit
            router = getattr(self.canvas, "interaction_router", None)
            if router:
                return router.process_mouse_press(event, node, leaf_widget)

        return False

    def _ensure_node_selected(self, scene_pos: QPointF, event: QGraphicsSceneMouseEvent) -> None:
        node = ItemResolver.resolve_node_at(self.canvas, scene_pos)
        if node is None or node.isSelected():
            return
        additive = Qt.KeyboardModifier.ControlModifier | Qt.KeyboardModifier.ShiftModifier
        if not (event.modifiers() & additive):
            self.canvas.clearSelection()
        node.setSelected(True)

    def _begin_resize(self, node: QGraphicsItem, event: QGraphicsSceneMouseEvent) -> None:
        self._resize_node = node
        self._resize_start_scene_pos = event.scenePos()
        self._resize_start_size = (node._width, node._total_height)
        node.handle.set_active(True)

    def _end_resize(self) -> None:
        node = self._resize_node
        if node is not None and hasattr(node, "handle"):
            try:
                node.handle.set_active(False)
            except RuntimeError:
                pass
        self._resize_node = None
        self._resize_start_scene_pos = None
        self._resize_start_size = (0.0, 0.0)

    def _resolve_effective_snap(self, event: QGraphicsSceneMouseEvent) -> bool:
        effective = self.canvas.snapping_enabled
        if event.modifiers() & Qt.KeyboardModifier.ShiftModifier:
            effective = not effective
        return effective

    def after_scene_press(self, event: QGraphicsSceneMouseEvent) -> None:
        """Keep keyboard focus off a node's widgets after a press that
        missed them.  The scene focuses the topmost focusable item under
        a press, which is the node's proxy anywhere over its widget area,
        a passive label included; the proxy then hands focus to its last
        focused widget, and Delete (and every other shortcut) goes to the
        widget instead of the canvas."""
        if self._press_on_widget:
            return
        focus_item = self.canvas.focusItem()
        if isinstance(focus_item, QGraphicsProxyWidget):
            focus_item.clearFocus()

    def on_mouse_press(self, event: QGraphicsSceneMouseEvent) -> bool:
        # Pre-check: Is this click targeting an interactive widget region?
        is_widget_click = self._is_interactive_widget_click(event.scenePos())
        self._press_on_widget = is_widget_click

        router = getattr(self.canvas, "interaction_router", None)

        # Only clear router tracking & focus if clicking canvas/background/node
        # body, header buttons, ports or the resize handle included.
        if not is_widget_click:
            if router:
                router.unlock_all()

            focus_item = self.canvas.focusItem()
            if isinstance(focus_item, QGraphicsProxyWidget):
                focus_item.clearFocus()

        for handler in self._press_handlers:
            if handler.try_handle(event, self):
                return True

        self._shake_recognizer.reset()
        self._is_dragging = False
        self._drag_started_pos = None
        self._last_mouse_pos = None

        if event.button() != Qt.MouseButton.LeftButton:
            return False

        # If an embedded widget claimed this press via its interaction policy
        # (a native-button gesture — plot pan, slider, …), the widget owns the
        # drag. Don't arm node-drag bookkeeping or shake tracking: the node
        # must not move, and no zero-distance "drag" may produce a
        # MoveNodesCommand. The proxy grab / mobility lock already stops motion;
        # this keeps the state machine's own drag path out of the way too.
        # Non-widget clicks (canvas background, node body/header) are untouched,
        # so click-to-deselect and rubber-band still work.
        if is_widget_click and router is not None and router.is_widget_active():
            return False

        self._is_dragging = True
        self._drag_start_positions = {
            id(item): item.pos()
            for item in get_movable_nodes(self.canvas.selectedItems())
        }

        item_under = ItemResolver.resolve_node_at(self.canvas, event.scenePos())
        if (
            item_under is not None
            and id(item_under) not in self._drag_start_positions
            and (item_under.flags() & QGraphicsItem.GraphicsItemFlag.ItemIsMovable)
            and not isinstance(item_under, (NodeTrace, DragTrace))
        ):
            self._drag_start_positions[id(item_under)] = item_under.pos()

        return False

    def on_mouse_move(self, event: QGraphicsSceneMouseEvent) -> bool:
        # 1. Active resize takes absolute priority (ignore widget focus)
        if self._resize_node is not None:
            if not (event.buttons() & Qt.MouseButton.LeftButton):
                self._end_resize()
                return False
            self._apply_resize_move(event)
            return True

        # 2. Clean up drag state if mouse button was released
        if not (self._is_dragging and (event.buttons() & Qt.MouseButton.LeftButton)):
            self._drag_started_pos = None
            self._last_mouse_pos = None
            return False

        # 3. If a widget owns this gesture, yield idle mouse moves to Qt.
        # This prevents the canvas from processing shakes or background drags
        # while the user is editing text/interacting with a widget.  Ownership
        # (not focus) is the test: the scene focuses the node's proxy for any
        # press over the widget area, so focus would also disable the shake for
        # ordinary node drags started on a passive widget.
        router = getattr(self.canvas, "interaction_router", None)
        if router and router.owns_mouse_gesture():
            return False

        # 4. Shake gesture detection (only active when dragging & no widget focused)
        if not self._shake_enabled:
            return False

        curr = event.scenePos()
        if self._drag_started_pos is None:
            self._drag_started_pos = curr
            self._last_mouse_pos = curr
            self._shake_recognizer.reset()
            return False

        if (curr - self._drag_started_pos).manhattanLength() <= 3.0:
            return False

        if self._last_mouse_pos is not None:
            delta = curr - self._last_mouse_pos
            if self._shake_recognizer.update(delta):
                log.info("Shake gesture detected!")
                ShakeGestureRouter.trigger_shake_disconnect(
                    self.canvas, self._drag_started_pos, self._build_safe_tuples, self._push_cmd
                )
                return True

        self._last_mouse_pos = curr
        return False

    def _apply_resize_move(self, event: QGraphicsSceneMouseEvent) -> None:
        node = self._resize_node
        if node is None:
            return

        delta = event.scenePos() - self._resize_start_scene_pos
        base_w, base_h = self._resize_start_size
        target_w = base_w + delta.x()
        target_h = base_h + delta.y()

        if self._resolve_effective_snap(event):
            grid = getattr(self.canvas, "grid_spacing", 10)
            target_w = round(target_w / grid) * grid
            target_h = round(target_h / grid) * grid

        node.apply_resize(target_w, target_h)

    def on_mouse_release(self, event: QGraphicsSceneMouseEvent) -> bool:
        router = getattr(self.canvas, "interaction_router", None)
        if router:
            router.unlock_all()

        if self._resize_node is not None:
            node = self._resize_node
            old_w, old_h = self._resize_start_size
            new_w, new_h = node._width, node._total_height

            if abs(new_w - old_w) > 0.1 or abs(new_h - old_h) > 0.1:
                from weave.canvas.undo_commands import ResizeNodeCommand
                uid = get_node_uid(node)
                if uid:
                    self._push_cmd(ResizeNodeCommand(uid, old_w, old_h, new_w, new_h))

            self._end_resize()
            return True

        if self._is_dragging and self._drag_start_positions:
            from weave.canvas.undo_commands import MoveNodesCommand
            moves = {}
            for item in self.canvas.selectedItems():
                old_pos = self._drag_start_positions.get(id(item))
                uid = get_node_uid(item)
                if uid and old_pos is not None and item.pos() != old_pos:
                    moves[uid] = (old_pos, item.pos())
            if moves:
                self._push_cmd(MoveNodesCommand(moves))

        self._shake_recognizer.reset()
        self._is_dragging = False
        self._drag_started_pos = None
        self._last_mouse_pos = None
        self._drag_start_positions = {}
        return False

    def on_mouse_double_click(self, event: QGraphicsSceneMouseEvent) -> bool:
        if self._is_interactive_widget_click(event.scenePos()):
            self._ensure_node_selected(event.scenePos(), event)
            return self._yield_to_proxy(event.scenePos(), event)

        node = ItemResolver.resolve_node_at(self.canvas, event.scenePos())
        if node is not None and hasattr(node, "header") and hasattr(node.header, "_title"):
            local_title = node.header._title.mapFromParent(
                node.header.mapFromParent(node.mapFromScene(event.scenePos()))
            )
            if node.header._title.contains(local_title):
                node.header._title.unlock_interaction()
                event.accept()
                return True

        return self._handle_double_click_interactions(event)

    def _handle_double_click_interactions(self, event: QGraphicsSceneMouseEvent) -> bool:
        if (event.modifiers() & Qt.KeyboardModifier.ControlModifier
            and event.button() == Qt.MouseButton.LeftButton):
            target = ItemResolver.resolve_node_at(self.canvas, event.scenePos())
            if target is not None:
                self._execute_clone(target)
                return True

        port = ItemResolver.resolve_port_at(self.canvas, event.scenePos())
        if port is not None and event.button() == Qt.MouseButton.LeftButton:
            self._clear_port_connections(port)
            return True

        return False

    def _execute_clone(self, target_node: QGraphicsItem) -> None:
        provider = getattr(self.canvas, "_context_menu_provider", None)
        if provider is None:
            return
        if target_node.isSelected():
            provider.cmd_duplicate_selected()
        else:
            provider.cmd_duplicate(target_node)

    def _build_safe_tuples(self, traces: list) -> list:
        from weave.canvas.undo_commands import get_node_uid
        tuples = []
        for t in traces:
            src, dst = getattr(t, 'source', None), getattr(t, 'target', None)
            if src and dst and getattr(src, 'node', None) and getattr(dst, 'node', None):
                tuples.append((
                    get_node_uid(src.node), getattr(src, 'name', ''),
                    get_node_uid(dst.node), getattr(dst, 'name', '')
                ))
        return tuples

    def _clear_port_connections(self, port: NodePort) -> None:
        from weave.canvas.undo_commands import RemoveConnectionsCommand
        traces = list(port.connected_traces) if port.is_output else (
            [port.connected_traces[0]] if port.connected_traces else []
        )
        tuples = self._build_safe_tuples(traces)
        for trace in traces:
            ConnectionFactory.remove(trace)
        if tuples:
            self._push_cmd(RemoveConnectionsCommand(tuples))

    def apply_grid_snapping(self, event: QGraphicsSceneMouseEvent) -> None:
        if not (event.buttons() & Qt.MouseButton.LeftButton):
            return

        movable = [item for item in self.canvas.selectedItems()
                   if item.flags() & QGraphicsItem.GraphicsItemFlag.ItemIsMovable]
        if not movable:
            return

        if self._resolve_effective_snap(event):
            self.canvas._orchestrator.snap_items_to_grid(movable, self.canvas.grid_spacing)
        else:
            for item in movable:
                self._update_node_traces(item)

    @staticmethod
    def _update_node_traces(node: QGraphicsItem) -> None:
        if hasattr(node, '_update_all_connected_traces'):
            node._update_all_connected_traces()
        else:
            for port in getattr(node, "inputs", []) + getattr(node, "outputs", []):
                for trace in getattr(port, "connected_traces", []):
                    if hasattr(trace, 'update_path'):
                        trace.update_path()

    def keyPressEvent(self, event: QKeyEvent) -> bool:
        mod = event.modifiers()
        key = event.key()
        ctrl = bool(mod & Qt.KeyboardModifier.ControlModifier)
        shift = bool(mod & Qt.KeyboardModifier.ShiftModifier)
        alt = bool(mod & Qt.KeyboardModifier.AltModifier)

        if ctrl and not alt and key == Qt.Key.Key_Z:
            self._cmd("cmd_redo" if shift else "cmd_undo")
            return True

        router = getattr(self.canvas, "interaction_router", None)
        if router and router.is_widget_active():
            return False

        for sc_key, sc_ctrl, sc_shift, sc_alt, cmd_name in _SHORTCUTS:
            if key == sc_key and ctrl == sc_ctrl and shift == sc_shift and alt == sc_alt:
                self._cmd(cmd_name)
                return True

        # Ctrl+1…9: the file's session layouts (commands/layouts.py).
        if ctrl and not (alt or shift) and Qt.Key.Key_1 <= key <= Qt.Key.Key_9:
            self._cmd("cmd_apply_layout_by_index", key - Qt.Key.Key_1)
            return True

        if alt and Qt.Key.Key_1 <= key <= Qt.Key.Key_9:
            self._cmd("cmd_open_recent_by_index", key - Qt.Key.Key_1)
            return True

        return False

    def _cmd(self, method_name: str, *args) -> None:
        provider: Optional[CanvasCommandsMixin] = getattr(self.canvas, "_context_menu_provider", None)
        if provider is None:
            return
        fn = getattr(provider, method_name, None)
        if fn is None:
            return
        fn(*args)

    def _push_cmd(self, cmd) -> None:
        mgr = getattr(self.canvas, "undo_manager", None)
        if mgr is not None:
            mgr.push(cmd)
