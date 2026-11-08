# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

node_binding_mixin.py
Mixin for managing node binding and lifecycle.
"""

from __future__ import annotations
import logging
from typing import TYPE_CHECKING

from PySide6.QtCore import Slot
from PySide6.QtWidgets import QGraphicsItem

from weave.node.icons import icon_class_of
#from PySide6.QtGui import QGraphicsItem

if TYPE_CHECKING:
    from weave.node.core import Node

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

        group = self._is_group(node)
        wc = self._mirrored_core(node)
        if wc is None and not group:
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
            self._header.update_node_icon(icon_class_of(node))
            self._header.set_pin_visible(True)
            self._header.set_pin_checked(False)
        else:
            self._header.set_static_mode(True)
            self._header.set_title("")
            self._header.clear_node_icon()
            self._header.set_pin_visible(False)
            self.dock_title_changed.emit(title)

        # Build Mirrors (Delegated to MirrorManagerMixin); a group shows
        # its members' panels instead (GroupViewMixin).
        if group:
            self._build_group_view(node)
        elif hasattr(self, '_build_mirrors'):
            self._build_mirrors()

        # Show state badge
        state = getattr(node, "_state", None)
        if state is not None:
            name = state.name if hasattr(state, "name") else str(state)
            self._header.set_state_text(name)

        self._pinned = False

        # Connect WidgetCore signals -- unless the mirrors render a bindings
        # surface (R5e), which feeds them the node's changes itself.
        self._wc_wired = wc is not None and getattr(self, "_surface", None) is None
        if self._wc_wired:
            wc.value_changed.connect(self._on_node_value_changed)
            wc.port_value_written.connect(self._on_node_value_changed)
            wc.port_enabled_changed.connect(self._on_port_enabled_changed)
            wc.widget_registered.connect(self._on_widget_registered)
            wc.widget_unregistered.connect(self._on_widget_unregistered)
            wc.widget_visibility_changed.connect(self._on_widget_visibility_changed)
            # NEW in V5: Cosmetic push_display updates bypassing the eval fence
            wc.widget_display_pushed.connect(self._on_widget_display_pushed)
            # A reshape that moves, adds or drops rows (captions, headings,
            # separators included) without (un)registering anything.
            if hasattr(wc, "structure_changed"):
                wc.structure_changed.connect(self._on_structure_changed)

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
        # truth), so the panel must subscribe directly on the node
        # (a bindings surface carries them as stream events instead).
        if (self._wc_wired and hasattr(node, "node_streamed")
                and hasattr(self, "_on_node_streamed")):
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
        wc = self._mirrored_core(node)

        # Disconnect WidgetCore signals (only if they were connected)
        wired, self._wc_wired = getattr(self, "_wc_wired", wc is not None), False
        if wc is not None and wired:
            for sig_name, slot in [
                ("value_changed", self._on_node_value_changed),
                ("port_value_written", self._on_node_value_changed),
                ("port_enabled_changed", self._on_port_enabled_changed),
                ("widget_registered", self._on_widget_registered),
                ("widget_unregistered", self._on_widget_unregistered),
                ("widget_visibility_changed", self._on_widget_visibility_changed),
                ("widget_display_pushed", self._on_widget_display_pushed), # NEW in V5
                ("structure_changed", self._on_structure_changed),
            ]:
                try:
                    getattr(wc, sig_name).disconnect(slot)
                except (RuntimeError, TypeError, AttributeError):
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
        if wired and hasattr(node, "node_streamed") and hasattr(self, "_on_node_streamed"):
            try:
                node.node_streamed.disconnect(self._on_node_streamed)
            except (RuntimeError, TypeError):
                pass

        self._unwatch_node_lifetime(node)

        # Tear down mirrors (Delegated to MirrorManagerMixin)
        self._drop_group_view()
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
                self._lifetime_scene = scene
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
        self._release_lifetime_scene()

    def _release_lifetime_scene(self) -> None:
        """Stop listening to the watched scene's ``node_removed`` -- the
        scene recorded when watching began, since the node may have left
        it by now."""
        scene, self._lifetime_scene = self._lifetime_scene, None
        if scene is not None and _cpp_is_valid(scene):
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
        self._watching_lifetime = False
        self._release_lifetime_scene()

        # Disconnect signals from dying node
        node = self._node
        wc = self._mirrored_core(node)
        wired, self._wc_wired = getattr(self, "_wc_wired", wc is not None), False

        if wc is not None and wired and _cpp_is_valid(node):
            for sig_name, slot in [
                ("value_changed", self._on_node_value_changed),
                ("port_value_written", self._on_node_value_changed),
                ("port_enabled_changed", self._on_port_enabled_changed),
                ("widget_registered", self._on_widget_registered),
                ("widget_unregistered", self._on_widget_unregistered),
                ("widget_visibility_changed", self._on_widget_visibility_changed),
                ("widget_display_pushed", self._on_widget_display_pushed), # NEW in V5
                ("structure_changed", self._on_structure_changed),
            ]:
                try:
                    getattr(wc, sig_name).disconnect(slot)
                except (RuntimeError, TypeError, AttributeError):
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
            if wired and hasattr(node, "node_streamed") and hasattr(self, "_on_node_streamed"):
                try:
                    node.node_streamed.disconnect(self._on_node_streamed)
                except (RuntimeError, TypeError):
                    pass

        # Tear down UI
        self._drop_group_view()
        if hasattr(self, '_tear_down_mirrors'):
            self._tear_down_mirrors()

        self._node = None
        self._static = False
        self._pinned = False

        self._header.set_pin_visible(False)
        self._header.set_pin_checked(False)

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
        """Handle scene node removal.  A group may come back (see
        ``GroupViewMixin._on_group_left_scene``)."""
        if item is self._node:
            if self._is_group(item):
                self._on_group_left_scene(item)
            else:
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
    def _is_group(node) -> bool:
        if node is None:
            return False
        from weave.group.node import is_group_node
        return is_group_node(node)

    @classmethod
    def _mirrored_core(cls, node):
        """The ``WidgetCore`` the panel mirrors: the node's own.  A group
        has none of its own -- its members' panels mirror theirs."""
        if node is None or cls._is_group(node):
            return None
        return getattr(node, "_widget_core", None)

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
