# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

node_binding_mixin.py
Mixin for managing node binding and lifecycle.
"""

from __future__ import annotations
import inspect
import logging
from typing import TYPE_CHECKING

from PySide6.QtCore import Slot
from PySide6.QtWidgets import QGraphicsItem
#from PySide6.QtGui import QGraphicsItem

if TYPE_CHECKING:
    from weave.node.core import Node

# Graceful degradation for shiboken6
try:
    from shiboken6 import isValid as _cpp_is_valid
except ImportError:
    def _cpp_is_valid(obj) -> bool:
        return True

from weave.panel.mirror_contracts import disconnect_pairs

log = logging.getLogger("NodePanel")

# WidgetCore signal -> panel slot name, connected for every bound node.
_WC_LINKS = (
    ("value_changed", "_on_node_value_changed"),
    ("port_value_written", "_on_node_value_changed"),
    ("port_enabled_changed", "_on_port_enabled_changed"),
    ("widget_registered", "_on_widget_registered"),
    ("widget_unregistered", "_on_widget_unregistered"),
    ("widget_visibility_changed", "_on_widget_visibility_changed"),
    # Cosmetic push_display updates bypassing the eval fence
    ("widget_display_pushed", "_on_widget_display_pushed"),
)

# Node signal -> panel slot name, connected when both sides exist.
# node_streamed carries previews that bypass the WidgetCore eval
# signals (they're previews, not truth), so the panel subscribes on
# the node itself.
_NODE_LINKS = (
    ("state_changed", "_on_node_state_changed"),
    ("title_changed", "_on_node_title_changed"),
    ("node_streamed", "_on_node_streamed"),
)


def _relay(slot):
    """A plain function calling bound method *slot* while its owner lives.

    Trims the signal's arguments to what *slot* takes, as Qt does for a
    directly connected slot (``port_value_written(str, object)`` feeds a
    one-argument slot).
    """
    owner = slot.__self__
    params = inspect.signature(slot).parameters.values()
    if any(p.kind is p.VAR_POSITIONAL for p in params):
        arity = None
    else:
        arity = sum(p.kind in (p.POSITIONAL_ONLY, p.POSITIONAL_OR_KEYWORD)
                    for p in params)

    def relay(*args):
        if _cpp_is_valid(owner):
            slot(*(args if arity is None else args[:arity]))

    return relay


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

    # ── Connection bookkeeping ──────────────────────────────────────
    #
    # Every connection the panel makes to a node, its WidgetCore or its
    # scene is recorded as a (signal, relay) pair.  Bound methods of
    # these mixins are not cut by Qt when the panel dies -- so a dock
    # destroyed before its node was left in the node's signal lists, and
    # the node's death then ran ``_on_linked_node_destroyed`` on a
    # deleted panel.  Nor can they be cut by hand afterwards: PySide
    # fails to disconnect a bound method of a dead QObject.  So each
    # slot is connected through a relay that checks the panel is alive,
    # and the recorded pairs let unbind, node death and panel death all
    # cut the same set.

    def _panel_links(self, name: str) -> list:
        """The recorded pairs under *name*, dropped when the panel dies."""
        links = self.__dict__.get(name)
        if links is None:
            links = self.__dict__[name] = []
            # Closes over the list only: the panel is dead when it runs.
            self.destroyed.connect(lambda *_a: disconnect_pairs(links))
        return links

    @staticmethod
    def _link(links: list, signal, slot) -> None:
        """Connect *signal* to bound method *slot* and record the pair."""
        if signal is None or slot is None:
            return
        relay = _relay(slot)
        try:
            signal.connect(relay)
        except (RuntimeError, TypeError):
            return
        links.append((signal, relay))

    @staticmethod
    def _unlink(links: list) -> None:
        """Disconnect and forget every pair in *links*."""
        disconnect_pairs(links)
        links.clear()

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

        # Connect WidgetCore and Node signals
        links = self._panel_links("_node_links")
        for owner, table in ((wc, _WC_LINKS), (node, _NODE_LINKS)):
            if owner is None:
                continue
            for sig_name, slot_name in table:
                self._link(links, getattr(owner, sig_name, None),
                           getattr(self, slot_name, None))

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
        self._unlink(self._panel_links("_node_links"))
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

        self.node_unbound.emit()

    def _watch_node_lifetime(self, node: "Node") -> None:
        """Start watching for node destruction."""
        links = self._panel_links("_lifetime_links")
        self._link(links, node.destroyed, self._on_linked_node_destroyed)

        scene = None
        try:
            scene = node.scene()
        except RuntimeError:
            pass

        if scene is not None and hasattr(scene, "node_removed"):
            self._link(links, scene.node_removed, self._on_scene_node_removed)

        self._watching_lifetime = True

    def _unwatch_node_lifetime(self, node: "Node") -> None:
        """Stop watching for node destruction."""
        if not self._watching_lifetime:
            return

        self._watching_lifetime = False
        self._unlink(self._panel_links("_lifetime_links"))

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

        # Disconnect everything tied to the dying node
        self._watching_lifetime = False
        self._unlink(self._panel_links("_lifetime_links"))
        self._unlink(self._panel_links("_node_links"))

        # Tear down UI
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
