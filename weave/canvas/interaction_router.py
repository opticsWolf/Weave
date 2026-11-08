# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only
"""

from enum import Enum
from typing import Dict, Optional, Type, Any
from PySide6.QtWidgets import QWidget, QGraphicsItem, QGraphicsProxyWidget, QGraphicsTextItem
from PySide6.QtCore import Qt
from PySide6.QtGui import QKeyEvent

from weave.widgetcore.interaction_contracts import InteractionPolicy

class LockReason(Enum):
    WIDGET_FOCUS = "widget_focus"
    WIDGET_DRAG = "widget_drag"

class DragContextTracker:
    def __init__(self):
        self.active_widget: Optional[QWidget] = None
        self.is_dragging: bool = False

    def start_drag(self, widget: QWidget):
        self.active_widget = widget
        self.is_dragging = True

    def end_drag(self):
        self.active_widget = None
        self.is_dragging = False

class PolicyRegistry:
    def __init__(self):
        self._policies: Dict[Type[QWidget], InteractionPolicy] = {}

    def register(self, widget_type: Type[QWidget], policy: InteractionPolicy):
        policy.widget_type = widget_type
        self._policies[widget_type] = policy

    def get_policy(self, widget_type: Type[QWidget]) -> Optional[InteractionPolicy]:
        if widget_type in self._policies:
            return self._policies[widget_type]

        # Fallback to the global ContractRegistry
        from weave.widgetcore.interaction_contracts import ContractRegistry
        contract = ContractRegistry.get_contract(widget_type)
        if contract:
            return contract.policy

        for registered_type, policy in self._policies.items():
            if issubclass(widget_type, registered_type):
                return policy
        return None

    def resolve_policy_at(
        self,
        leaf: Optional[QWidget],
        stop_at: Optional[QWidget],
    ) -> "tuple[Optional[InteractionPolicy], Optional[QWidget]]":
        """Resolve the interaction policy for the widget actually under the cursor.

        Walk ``leaf`` → ``parentWidget()`` up to (and including) ``stop_at``
        (the proxy root container); the first widget whose *type* resolves via
        :meth:`get_policy` wins.  Returns ``(policy, owner)`` — the owner is the
        ancestor the policy came from — or ``(None, None)``.

        This mirrors ``WidgetCore.binding_for_widget``: the leaf under the
        cursor is rarely the widget that carries the contract (e.g. a
        ``pyqtgraph.PlotWidget``'s leaf is its scroll-area *viewport*, a plain
        ``QWidget`` that matches no contract; the contract lives on the
        ``PlotWidget`` ancestor).  Without the walk, composite / view-like
        widgets misresolve to ``None`` and the whole policy system is bypassed.

        Boundary check: the walk MUST strictly terminate at ``stop_at`` so it
        can never bubble past the proxy into the canvas/scene background and
        accidentally resolve a canvas-level policy.
        """
        widget = leaf
        while widget is not None:
            policy = self.get_policy(type(widget))
            if policy is not None:
                return policy, widget
            if widget is stop_at:
                break
            widget = widget.parentWidget()
        return None, None

class InteractionRouter:
    """
    Centralized event router handling policy-driven focus and interaction.
    Eliminates ad-hoc widget logic and the 'suppressed node' anti-pattern.
    """
    def __init__(self, canvas: Any):
        self.canvas = canvas
        self.registry = PolicyRegistry()
        self.drag_tracker = DragContextTracker()
        self._locked_nodes: Dict[QGraphicsItem, LockReason] = {}
        self._active_widget: Optional[QWidget] = None  # Track explicit interaction

    def register_policy(self, widget_type: Type[QWidget], policy: InteractionPolicy):
        self.registry.register(widget_type, policy)

    def lock_node_mobility(self, node: QGraphicsItem, reason: LockReason):
        if not node or not (node.flags() & QGraphicsItem.GraphicsItemFlag.ItemIsMovable):
            return
        node.setFlag(QGraphicsItem.GraphicsItemFlag.ItemIsMovable, False)
        self._locked_nodes[node] = reason

    def unlock_node_mobility(self, node: QGraphicsItem):
        if node in self._locked_nodes:
            try:
                node.setFlag(QGraphicsItem.GraphicsItemFlag.ItemIsMovable, True)
            except RuntimeError:
                pass
            del self._locked_nodes[node]

    def unlock_all(self):
        self._active_widget = None  # Clear explicit tracker
        for node in list(self._locked_nodes.keys()):
            self.unlock_node_mobility(node)

    def owns_mouse_gesture(self) -> bool:
        """True if an embedded widget owns the *current mouse gesture*.

        Only the explicit trackers count: a widget claimed the press via its
        interaction policy (``_active_widget``) or the node's mobility was
        locked for it (``_locked_nodes``).  Both are armed on press and cleared
        on release, so this is strictly per-gesture.

        Deliberately **not** ``is_widget_active()``: that one also reports the
        scene's focus item, and ``QGraphicsScene`` hands focus to the topmost
        *focusable* item under a press — which is the node's proxy for any
        click over the widget area, even a passive label that ignored the
        press and let the node take the drag.  Gating drag-time canvas
        behaviour (grid snapping, shake) on focus therefore disables it for
        perfectly ordinary node drags.
        """
        return self._active_widget is not None or bool(self._locked_nodes)

    def is_widget_active(self) -> bool:
        # Primary: Explicit interaction trackers (mouse/drags)
        if self.owns_mouse_gesture():
            return True

        # Fallback: Native scene focus (covers Tab traversal & programmatic focus)
        focus_item = self.canvas.focusItem()
        if isinstance(focus_item, QGraphicsProxyWidget):
            # Guard against stale/detached proxies
            return focus_item.scene() == self.canvas and focus_item.isVisible()

        return False

    def is_text_editing(self) -> bool:
        """True while a text item on the canvas (a node title) is being
        edited: its keys, Backspace and Delete included, are its own."""
        focus_item = self.canvas.focusItem()
        return (isinstance(focus_item, QGraphicsTextItem)
                and bool(focus_item.textInteractionFlags() & Qt.TextInteractionFlag.TextEditable))

    def get_active_proxy(self) -> Optional[QGraphicsProxyWidget]:
        for node in self._locked_nodes:
            core = getattr(node, '_widget_core', None)
            if core is not None:
                proxy = core.get_proxy()
                if proxy is not None:
                    return proxy
        focus_item = self.canvas.focusItem()
        if isinstance(focus_item, QGraphicsProxyWidget):
            return focus_item
        return None

    def get_active_widget(self) -> Optional[QWidget]:
        proxy = self.get_active_proxy()
        if proxy is not None:
            container = proxy.widget()
            if container:
                return container.focusWidget() or container
        return None

    def route_key_event(self, event: QKeyEvent) -> bool:
        if not self.is_widget_active():
            return False

        widget = self.get_active_widget()
        if widget:
            policy = self.registry.get_policy(type(widget))
            if policy and not policy.captures_keyboard:
                return False

        if event.key() == Qt.Key.Key_Escape:
            self.exit_widget_editing()
            return True

        return False # Route to widget natively

    def exit_widget_editing(self):
        self.unlock_all()
        focus_item = self.canvas.focusItem()
        if hasattr(focus_item, "clearFocus"):
            focus_item.clearFocus()

    def process_mouse_press(self, event, node: QGraphicsItem, widget: QWidget) -> bool:
        # Resolve the policy from the leaf up to the proxy root, so composite /
        # view-like widgets (whose leaf is a contract-less viewport) engage
        # their ancestor's contract instead of being silently bypassed.
        proxy = self.get_proxy_for_node(node)
        stop_at = proxy.widget() if proxy is not None else None
        policy, owner = self.registry.resolve_policy_at(widget, stop_at)
        if not policy:
            return False

        if event.button() in policy.native_buttons:
            self._active_widget = owner  # Mark as actively interacting

            if policy.suppresses_node_drag:
                self.lock_node_mobility(node, LockReason.WIDGET_FOCUS)
            if policy.needs_focus:
                if proxy:
                    proxy.setFocus(Qt.FocusReason.MouseFocusReason)
            return False

        return False

    def get_proxy_for_node(self, node) -> Optional[QGraphicsProxyWidget]:
        core = getattr(node, '_widget_core', None)
        return core.get_proxy() if core else None

    def request_update(self):
        proxy = self.get_active_proxy()
        if proxy is not None:
            proxy.update()
