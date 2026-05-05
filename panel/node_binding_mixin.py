# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

node_binding_mixin.py
Mixin for managing node binding and lifecycle.
"""

from __future__ import annotations
import logging
from typing import Optional, TYPE_CHECKING

from PySide6.QtCore import QObject, Slot
from PySide6.QtWidgets import QWidget, QGraphicsItem
#from PySide6.QtGui import QGraphicsItem

if TYPE_CHECKING:
    from weave.node.node_core import Node

# Graceful degradation for shiboken6
try:
    from shiboken6 import isValid as _cpp_is_valid
except ImportError:
    def _cpp_is_valid(obj) -> bool:
        return True

log = logging.getLogger("NodePanel")


class NodeBindingMixin:
    """
    Mixin responsible for binding to a Node, managing static/dynamic modes, 
    pinning, and watching node lifetime.
    
    Expects the host class to provide:
        - self._node (Optional[Node])
        - self._static (bool)
        - self._pinned (bool)
        - self._watching_lifetime (bool)
        - self._header (PanelHeader instance)
        - Signals: node_bound, node_unbound, linked_node_lost, pin_changed, dock_title_changed
    """

    def bind_node(self, node: "Node", *, static: bool = False) -> None:
        """Bind to *node* — populate the panel with mirror widgets."""
        if self._node is node:
            return
            
        # Check locks
        if (self._static or self._pinned) and self._node is not None:
            log.debug(
                "Panel is locked (static=%s, pinned=%s) — ignoring bind_node() for '%s'.",
                self._static, self._pinned, self._node_title(node),
            )
            return

        # Unbind previous if exists
        if self._node is not None:
            self._unbind_internal()

        wc = getattr(node, "_widget_core", None)
        if wc is None:
            log.warning(
                f"Node '{self._node_title(node)}' has no _widget_core; panel will be empty."
            )

        self._node = node
        self._static = static
        
        # Update Header UI
        title = self._node_title(node)
        if not static:
            self._header.set_static_mode(False)
            self._header.set_title(title)
            self._header.update_node_icon(type(node))
            self._header.set_pin_visible(True)
            self._header.set_pin_checked(False)
        else:
            self._header.set_static_mode(True)
            self._header.set_title("")
            self._header.clear_node_icon()
            self._header.set_pin_visible(False)
            self.dock_title_changed.emit(title)

        # Build Mirrors (Delegated to MirrorManagerMixin)
        if hasattr(self, '_build_mirrors'):
            self._build_mirrors()

        # Show state badge
        state = getattr(node, "_state", None)
        if state is not None:
            name = state.name if hasattr(state, "name") else str(state)
            self._header.set_state_text(name)

        self._pinned = False

        # Connect WidgetCore signals
        if wc is not None:
            wc.value_changed.connect(self._on_node_value_changed)
            wc.port_value_written.connect(self._on_node_value_changed)
            wc.port_enabled_changed.connect(self._on_port_enabled_changed)
            wc.widget_registered.connect(self._on_widget_registered)
            wc.widget_unregistered.connect(self._on_widget_unregistered)
            wc.widget_visibility_changed.connect(self._on_widget_visibility_changed)
            # NEW in V5: Cosmetic push_display updates bypassing the eval fence
            wc.widget_display_pushed.connect(self._on_widget_display_pushed)

        # Connect Node signals
        if hasattr(node, "state_changed"):
            try:
                node.state_changed.connect(self._on_node_state_changed)
            except (RuntimeError, TypeError):
                pass
                
        if hasattr(node, "title_changed"):
            try:
                node.title_changed.connect(self._on_node_title_changed)
            except (RuntimeError, TypeError):
                pass

        # Streaming preview pipe — node_streamed carries values that
        # bypass the WidgetCore eval signals (they're previews, not
        # truth), so the panel must subscribe directly on the node.
        if hasattr(node, "node_streamed") and hasattr(self, "_on_node_streamed"):
            try:
                node.node_streamed.connect(self._on_node_streamed)
            except (RuntimeError, TypeError):
                pass

        # Watch lifetime in static mode
        if static:
            self._watch_node_lifetime(node)

        self.node_bound.emit(node)

    def unbind(self) -> None:
        """Public unbind — releases the static lock too."""
        self._static = False
        self._unbind_internal()

    def _unbind_internal(self) -> None:
        """Core unbind logic."""
        if self._node is None:
            return
            
        node = self._node
        wc = getattr(node, "_widget_core", None)

        # Disconnect WidgetCore signals
        if wc is not None:
            for sig_name, slot in [
                ("value_changed", self._on_node_value_changed),
                ("port_value_written", self._on_node_value_changed),
                ("port_enabled_changed", self._on_port_enabled_changed),
                ("widget_registered", self._on_widget_registered),
                ("widget_unregistered", self._on_widget_unregistered),
                ("widget_visibility_changed", self._on_widget_visibility_changed),
                ("widget_display_pushed", self._on_widget_display_pushed), # NEW in V5
            ]:
                try:
                    getattr(wc, sig_name).disconnect(slot)
                except (RuntimeError, TypeError):
                    pass

        # Disconnect Node signals
        if hasattr(node, "state_changed"):
            try:
                node.state_changed.disconnect(self._on_node_state_changed)
            except (RuntimeError, TypeError):
                pass
                
        if hasattr(node, "title_changed"):
            try:
                node.title_changed.disconnect(self._on_node_title_changed)
            except (RuntimeError, TypeError):
                pass

        # Streaming preview pipe
        if hasattr(node, "node_streamed") and hasattr(self, "_on_node_streamed"):
            try:
                node.node_streamed.disconnect(self._on_node_streamed)
            except (RuntimeError, TypeError):
                pass

        self._unwatch_node_lifetime(node)
        
        # Tear down mirrors (Delegated to MirrorManagerMixin)
        if hasattr(self, '_tear_down_mirrors'):
            self._tear_down_mirrors()

        self._node = None
        self._pinned = False
        
        # Reset Header UI
        self._header.set_title("")
        self._header.set_state_text("")
        self._header.set_pin_visible(False)
        self._header.set_pin_checked(False)
        self._header.clear_node_icon()

        # Show placeholder
        if hasattr(self, '_placeholder') and hasattr(self, '_body'):
            self._placeholder.setParent(self._body)
            self._form.addRow(self._placeholder)
            self._placeholder.show()

        self.node_unbound.emit()

    def _watch_node_lifetime(self, node: "Node") -> None:
        """Start watching for node destruction."""
        try:
            node.destroyed.connect(self._on_linked_node_destroyed)
        except (RuntimeError, TypeError):
            pass
            
        scene = None
        try:
            scene = node.scene()
        except RuntimeError:
            pass
            
        if scene is not None and hasattr(scene, "node_removed"):
            try:
                scene.node_removed.connect(self._on_scene_node_removed)
            except (RuntimeError, TypeError):
                pass
                
        self._watching_lifetime = True

    def _unwatch_node_lifetime(self, node: "Node") -> None:
        """Stop watching for node destruction."""
        if not self._watching_lifetime:
            return
            
        self._watching_lifetime = False
        
        if _cpp_is_valid(node):
            try:
                node.destroyed.disconnect(self._on_linked_node_destroyed)
            except (RuntimeError, TypeError):
                pass
                
            scene = None
            try:
                scene = node.scene()
            except RuntimeError:
                pass
                
            if scene is not None and hasattr(scene, "node_removed"):
                try:
                    scene.node_removed.disconnect(self._on_scene_node_removed)
                except (RuntimeError, TypeError):
                    pass

    @Slot(bool)
    def _on_pin_toggled(self, pinned: bool) -> None:
        """Handle pin toggle from header."""
        if self._node is None or self._static:
            return
            
        self._pinned = pinned
        
        if pinned:
            if not self._watching_lifetime:
                self._watch_node_lifetime(self._node)
        else:
            self._unwatch_node_lifetime(self._node)
            
        self.pin_changed.emit(pinned)

    @Slot()
    def _on_linked_node_destroyed(self) -> None:
        """Handle node destruction event."""
        log.debug(
            "Panel: linked node destroyed (static=%s, pinned=%s).",
            self._static, self._pinned,
        )
        
        was_static = self._static
        
        # Cleanup watching
        watching = self._watching_lifetime
        self._watching_lifetime = False
        
        if watching and self._node is not None and _cpp_is_valid(self._node):
            scene = None
            try:
                scene = self._node.scene()
            except RuntimeError:
                pass
                
            if scene is not None and hasattr(scene, "node_removed"):
                try:
                    scene.node_removed.disconnect(self._on_scene_node_removed)
                except (RuntimeError, TypeError):
                    pass

        # Disconnect signals from dying node
        node = self._node
        wc = getattr(node, "_widget_core", None) if node is not None else None
        
        if wc is not None and _cpp_is_valid(node):
            for sig_name, slot in [
                ("value_changed", self._on_node_value_changed),
                ("port_value_written", self._on_node_value_changed),
                ("port_enabled_changed", self._on_port_enabled_changed),
                ("widget_registered", self._on_widget_registered),
                ("widget_unregistered", self._on_widget_unregistered),
                ("widget_visibility_changed", self._on_widget_visibility_changed),
                ("widget_display_pushed", self._on_widget_display_pushed), # NEW in V5
            ]:
                try:
                    getattr(wc, sig_name).disconnect(slot)
                except (RuntimeError, TypeError):
                    pass
                    
        if node is not None and _cpp_is_valid(node):
            if hasattr(node, "state_changed"):
                try:
                    node.state_changed.disconnect(self._on_node_state_changed)
                except (RuntimeError, TypeError):
                    pass
            if hasattr(node, "title_changed"):
                try:
                    node.title_changed.disconnect(self._on_node_title_changed)
                except (RuntimeError, TypeError):
                    pass
            if hasattr(node, "node_streamed") and hasattr(self, "_on_node_streamed"):
                try:
                    node.node_streamed.disconnect(self._on_node_streamed)
                except (RuntimeError, TypeError):
                    pass

        # Tear down UI
        if hasattr(self, '_tear_down_mirrors'):
            self._tear_down_mirrors()
            
        self._node = None
        self._static = False
        self._pinned = False
        
        self._header.set_pin_visible(False)
        self._header.set_pin_checked(False)
        
        if hasattr(self, '_placeholder') and hasattr(self, '_body'):
            self._placeholder.setParent(self._body)
            self._form.addRow(self._placeholder)
            self._placeholder.show()

        if was_static:
            # Mirror panel: dock should close
            self._header.set_title("[deleted]")
            self._header.set_state_text("")
            self.linked_node_lost.emit()
        else:
            # Inspector panel: stay open, resume following selection
            self._header.set_title("")
            self._header.set_state_text("")
            self.node_unbound.emit()

    @Slot(QGraphicsItem)
    def _on_scene_node_removed(self, item: QGraphicsItem) -> None:
        """Handle scene node removal."""
        if item is self._node:
            self._on_linked_node_destroyed()

    @Slot(object, object)
    def _on_node_state_changed(self, _old_state, new_state) -> None:
        """Update header state badge."""
        name = new_state.name if hasattr(new_state, "name") else str(new_state)
        self._header.set_state_text(name)

    @Slot(str)
    def _on_node_title_changed(self, new_title: str) -> None:
        """Handle node title change."""
        if self._static:
            self.dock_title_changed.emit(new_title)
        else:
            self._header.set_title(new_title)

    @staticmethod
    def _node_title(node: "Node") -> str:
        """Best-effort extraction of a readable node title."""
        try:
            tip = node.header._title.toolTip()
            if tip:
                return tip
            return node.header._title.toPlainText()
        except Exception:
            pass
            
        name = getattr(node, "name", None)
        if name:
            return str(name)
            
        return type(node).__name__