# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

NodeDockAdapter — Mirror node widgets into Lace dock panels
============================================================

Provides a bridge between the node-graph world (where widgets live inside
``WidgetCore`` → ``QGraphicsProxyWidget``) and the `lace-dock` docking
system (``lace.DockManager`` / ``lace.DockWidget``).

The adapter **does not reparent** the original widgets.  Instead it creates
lightweight *mirror* widgets that are bidirectionally synchronised with the
node's ``WidgetCore`` via its public ``get_port_value`` / ``set_port_value``
API and the ``value_changed`` signal.

Architecture
------------
::

    ┌─────────────────────────────────────┐
    │        NodeDockAdapter              │
    │  (lace.DockWidget, inside a         │
    │   lace.DockManager area)            │
    │  ┌───────────────────────────────┐  │
    │  │         NodePanel              │  │
    │  │  ┌─────────────────────────┐  │  │
    │  │  │  _header  (title+state) │  │  │
    │  │  ├─────────────────────────┤  │  │
    │  │  │  mirror "value"  ↔ node │  │  │
    │  │  │  mirror "mode"   ↔ node │  │  │
    │  │  │  mirror "step"   ↔ node │  │  │
    │  │  └─────────────────────────┘  │  │
    │  └───────────────────────────────┘  │
    └─────────────────────────────────────┘

Dock modes
----------
DYNAMIC
    Follows canvas selection.  When the user clicks a node, the panel
    rebuilds its mirrors for that node.  Clicking empty space clears
    the panel.  ``hide_dock()`` / ``show_dock()`` hide and re-show it,
    following selection again.  Closing it (its close button) removes
    it: the panel commands take it out of Lace and delete it.

    The area title bar shows a generic label (e.g. "Inspector").
    The *panel header* shows the node name.

STATIC
    Permanently bound to one specific node.  If the linked node is
    deleted (removed from the scene or garbage-collected), the dock
    automatically closes and cleans up.  Closing the dock manually
    also unlinks from the node, and the dock is removed.  Hiding it
    (``hide_dock()``) keeps it linked.

    The dock title shows the **node name** (updated if renamed).
    The panel header's title row is hidden to avoid redundancy.

    If the node class defines a ``dock_properties`` attribute
    (``DockProperties``), those hints are applied to the dock widget
    (feature flags, size constraints; see the mapping notes in
    ``_apply_dock_properties``).

Placement
---------
Unlike the Qt ``QDockWidget`` adapter this class replaces, placement is
owned by a ``lace.DockManager`` hosted on the main window::

    manager = DockManager(win)
    win.setCentralWidget(manager._root)
    win.dock_manager = manager          # host attribute read by PanelCommands

    manager.add_dock_widget(DockWidgetArea.right, dock)
    # split beside an existing dock's area:
    manager.add_dock_widget(DockWidgetArea.left, dock,
                            target_area=other.dock_area_widget())

Usage
-----
::

    # Dynamic: inspector that follows selection
    inspector = NodeDockAdapter.create_dynamic("Inspector", scene, parent=win)
    win.dock_manager.add_dock_widget(DockWidgetArea.right, inspector)

    # Static: pinned to a specific node
    pinned = NodeDockAdapter.create_static("Float Controls", my_node, parent=win)
    win.dock_manager.add_dock_widget(DockWidgetArea.left, pinned)

    # Embed a panel anywhere (no dock)
    panel = NodePanel()
    panel.bind_node(my_node, static=True)
    some_layout.addWidget(panel)

Custom mirror factories
-----------------------
For complex custom widgets the default cloner cannot handle, register a
factory **before** binding the node::

    def my_factory(original: QWidget, binding: WidgetBinding) -> QWidget:
        mirror = MyFancyWidget()
        mirror.import_config(original.export_config())
        return mirror

    panel.register_mirror_contract(MyFancyWidget, my_factory)
    panel.bind_node(node_with_fancy_widgets)

Or register globally so *all* panels can handle the type::

    from weave.panel.mirror_contracts import register_mirror_contract
    register_mirror_contract(MyFancyWidget, my_factory, signal_name="valueChanged")

Serialisation
-------------
``get_dock_state()`` / ``restore_dock_state()`` capture and restore a
dock's own state (visibility, floating, features, sizes, bound node).
Whole-layout persistence is owned by the dock manager:
``NodeDockAdapter.save_layout(manager)`` returns Lace's layout JSON and
``NodeDockAdapter.restore_layout(manager, json)`` replays it.
"""

from __future__ import annotations

from enum import Enum, auto
from pathlib import Path
from typing import Any, Dict, Optional, TYPE_CHECKING

from PySide6.QtCore import Qt, Signal, Slot, QTimer
from PySide6.QtGui import QColor, QIcon
from PySide6.QtWidgets import (
    QWidget, QGraphicsScene,
)

from lace import (
    DockStyleCategory, DockWidget, DockWidgetArea, DockWidgetFeature, get_dock_style_manager,
)
from shiboken6 import isValid as _cpp_is_valid

if TYPE_CHECKING:
    from weave.node.core import Node

from weave.logger import get_logger
from weave.node.icons import get_node_icon_provider, header_icon_stroke, icon_class_of
from weave.panel.dock_properties import DockProperties
from weave.panel.mirror_contracts import MirrorContract
from weave.panel.core import NodePanel
from weave.themes.styles import StyleCategory, StyleManager
from weave.themes.themed_icons import FALLBACK_ICON_COLOR, resolve_theme_text_color

log = get_logger("NodeDockAdapter")

#: An inspector's tab icon.
INSPECTOR_ICON = str(Path(__file__).parent / "resources" / "widget_icons" / "eye.svg")


def tab_icon_color() -> str:
    """The colour Lace gives an active tab's text, and its own icons.

    One colour for every tab: a ``QIcon`` handed to a tab cannot follow
    its active and dimmed states the way Lace's own named icons do.
    """
    styles = get_dock_style_manager().get_all(DockStyleCategory.TAB)
    for key in ("text_active", "text_normal"):
        color = styles.get(key)
        if isinstance(color, QColor) and color.isValid():
            return color.name()
    return resolve_theme_text_color(FALLBACK_ICON_COLOR)


def tab_icon_size() -> int:
    """The side Lace draws a tab's icon at (``tab_icon_size``)."""
    size = get_dock_style_manager().get_all(DockStyleCategory.TAB).get("tab_icon_size")
    return int(size) if isinstance(size, (int, float)) and size > 0 else 16


# ══════════════════════════════════════════════════════════════════════════════
# Enums
# ══════════════════════════════════════════════════════════════════════════════

class DockMode(Enum):
    """Operating mode of a ``NodeDockAdapter``."""
    DYNAMIC = auto()   # Follows canvas selection
    STATIC  = auto()   # Pinned to a specific node


# ══════════════════════════════════════════════════════════════════════════════
# NodeDockAdapter — lace.DockWidget convenience wrapper
# ══════════════════════════════════════════════════════════════════════════════

class NodeDockAdapter(DockWidget):
    """
    ``lace.DockWidget`` that wraps a ``NodePanel``.

    Supports two operating modes, exposed through the convenience
    constructors ``create_dynamic()`` and ``create_static()``.

    Parameters
    ----------
    title : str
        Dock widget title shown in the dock area tab and View menu.
    parent : QWidget | None
        Parent widget (typically the ``QMainWindow``).
    """

    # Re-exported from the inner panel for convenience.
    node_bound   = Signal(object)
    node_unbound = Signal()

    # Emitted when the dock is actually closing (tab/area close button on
    # static, or programmatic close).  Listeners should clean up references.
    dock_closed  = Signal()

    def __init__(
        self,
        title: str = "Node Properties",
        parent: Optional[QWidget] = None,
    ) -> None:
        super().__init__(title, parent)

        self._panel = NodePanel(self)
        self.set_widget(self._panel)

        self._mode: DockMode = DockMode.DYNAMIC
        self._selection_scene: Optional[QGraphicsScene] = None
        # True while hide_dock() closes the dock through Lace.
        self._hiding = False

        # Forward panel signals
        self._panel.node_bound.connect(self.node_bound)
        self._panel.node_unbound.connect(self.node_unbound)
        self._panel.node_unbound.connect(self._on_node_unbound)

        # When the static node is lost, close this dock
        self._panel.linked_node_lost.connect(self._on_linked_node_lost)

        # When the user unpins, re-sync to the current canvas selection
        self._panel.pin_changed.connect(self._on_pin_changed)

        # When the node is renamed in static mode, update the dock title.
        self._panel.dock_title_changed.connect(self._on_dock_title_changed)

        # A mirror's tab shows its node's icon: on every bind (an edited
        # group comes back as a new node) and in the new theme's tint.
        self._panel.node_bound.connect(self._refresh_icon)
        StyleManager.instance().theme_changed.connect(self._on_theme_changed)
        get_dock_style_manager().style_changed.connect(self._on_dock_style_changed)

        # Lace closes through ``toggle_view`` → ``closed``; hook the same
        # cleanup the QDockWidget adapter used to do in ``closeEvent``.
        self.closed.connect(self._on_closed)

    # ──────────────────────────────────────────────────────────────────────
    # Factory constructors
    # ──────────────────────────────────────────────────────────────────────

    @classmethod
    def create_dynamic(
        cls,
        title: str,
        scene: QGraphicsScene,
        *,
        parent: Optional[QWidget] = None,
    ) -> "NodeDockAdapter":
        """
        Create a **dynamic** dock that follows canvas selection.

        Selecting a single node on the canvas populates the panel
        with that node's mirrors.  Clearing the selection empties
        the panel.  Closing the dock hides it; reopening it via the
        View menu or ``dock.show()`` resumes selection tracking.

        Parameters
        ----------
        title : str
            Dock title.
        scene : QGraphicsScene
            The ``Canvas`` whose selection to follow.
        parent : QWidget, optional
            Parent widget (usually the QMainWindow).
        """
        dock = cls(title, parent)
        dock._mode = DockMode.DYNAMIC
        # Stable identity for layout persistence: Lace keys saved layouts
        # by objectName, which defaults to the constructor title — a
        # problem for docks whose title drifts (numbered inspectors).
        # Pin a deterministic name so save/restore round-trips hold.
        dock.setObjectName(f"weave:inspector:{title}")
        dock._bind_to_selection(scene)
        dock._refresh_icon()
        return dock

    @classmethod
    def create_static(
        cls,
        title: str,
        node: "Node",
        *,
        parent: Optional[QWidget] = None,
    ) -> "NodeDockAdapter":
        """
        Create a **static** dock pinned to *node*.

        The dock shows this node's mirrors for its entire lifetime.
        If the node is deleted, the dock closes automatically.
        If the user closes the dock manually, the node is unlinked.

        The dock's title is set to the *node name* (and kept in
        sync if the user renames it).  The *title* parameter is used
        only as a fallback if the node has no readable name.

        If the node class defines ``dock_properties``
        (``DockProperties``), those hints (feature flags, size
        constraints) are applied to the dock widget.

        Parameters
        ----------
        title : str
            Fallback dock title (used when node name is unavailable).
        node : Node
            The node to pin.
        parent : QWidget, optional
            Parent widget (usually the QMainWindow).
        """
        dock = cls(title, parent)
        dock._mode = DockMode.STATIC
        # Stable identity (see create_dynamic): a node mirror is keyed by
        # the node's UUID, which survives save/load; the title only as a
        # fallback when the node carries no readable UUID.
        node_id = None
        if hasattr(node, "get_uuid_string"):
            node_id = node.get_uuid_string()
        elif hasattr(node, "_node_uuid"):
            node_id = str(node._node_uuid)
        from weave.group.node import is_group_node
        if is_group_node(node):
            # A group keeps its UUID when an edit rebuilds its node.
            dock.setObjectName(f"weave:group_panel:{node.unique_id}")
        else:
            dock.setObjectName(f"weave:node_panel:{node_id if node_id else title}")

        # Apply node-level dock hints *before* binding so size
        # constraints are in effect when the panel is first laid out.
        dock_props = getattr(node, "dock_properties", None)
        if isinstance(dock_props, DockProperties):
            dock._apply_dock_properties(dock_props)

        dock._panel.bind_node(node, static=True)
        dock._refresh_icon()
        return dock

    # ──────────────────────────────────────────────────────────────────────
    # Forwarded API
    # ──────────────────────────────────────────────────────────────────────

    @property
    def panel(self) -> NodePanel:
        """The embedded ``NodePanel`` instance."""
        return self._panel

    @property
    def node(self) -> Optional["Node"]:
        return self._panel.node

    @property
    def mode(self) -> DockMode:
        return self._mode

    def bind_node(self, node: "Node", *, static: bool = False) -> None:
        """Bind the dock to *node*."""
        self._panel.bind_node(node, static=static)
        if static:
            self._mode = DockMode.STATIC
            dock_props = getattr(node, "dock_properties", None)
            if isinstance(dock_props, DockProperties):
                self._apply_dock_properties(dock_props)
            self._refresh_icon()

    def unbind(self) -> None:
        """Unbind from the current node."""
        self._panel.unbind()

    def register_mirror_contract(
        self, widget_type: type, factory: MirrorContract
    ) -> None:
        """Forward to the inner ``NodePanel``."""
        self._panel.register_mirror_contract(widget_type, factory)

    # ──────────────────────────────────────────────────────────────────────
    # DockProperties application
    # ──────────────────────────────────────────────────────────────────────

    def _apply_dock_properties(self, props: DockProperties) -> None:
        """Apply *props* hints to this Lace dock widget.

        Mapping notes — Lace models these differently from QDockWidget:

        * Feature flags (closable / movable / floatable) map directly to
          ``DockWidgetFeature``.
        * Size constraints go on the inner panel, preferred size on the
          dock frame.
        * ``allowed_areas`` — Lace has no mask of permitted regions; the
          nearest equivalent is ``locked_to_area``.  Only a *single*
          allowed area can be honoured, and it is expressed in Lace's
          lowercase area names.
        * ``title_bar_visible`` — the title bar belongs to the dock
          *area* in Lace, not to the widget; the hint is ignored.
        * ``tabbed_dock`` / ``nested_dock`` — Qt ``QMainWindow`` options
          without a Lace equivalent; Lace layouts are always nested
          splitters and tabbed areas.  Ignored.
        """
        features = self.features()
        if props.closable is not None:
            if props.closable:
                features |= DockWidgetFeature.closable
            else:
                features &= ~DockWidgetFeature.closable
        if props.movable is not None:
            if props.movable:
                features |= DockWidgetFeature.movable
            else:
                features &= ~DockWidgetFeature.movable
        if props.floatable is not None:
            if props.floatable:
                features |= DockWidgetFeature.floatable
            else:
                features &= ~DockWidgetFeature.floatable
        self.set_features(features)

        # Size constraints on the inner panel widget
        panel = self._panel
        if props.min_width is not None:
            panel.setMinimumWidth(props.min_width)
        if props.max_width is not None:
            panel.setMaximumWidth(props.max_width)
        if props.min_height is not None:
            panel.setMinimumHeight(props.min_height)
        if props.max_height is not None:
            panel.setMaximumHeight(props.max_height)

        # Preferred initial size
        w = props.preferred_width or 0
        h = props.preferred_height or 0
        if w or h:
            self.resize(max(w, self.width()), max(h, self.height()))

        # Allowed areas → Lace's single-area lock (best effort).
        allowed = props.allowed_areas
        if allowed is not None and not (
            allowed == Qt.DockWidgetArea.AllDockWidgetAreas
            or int(allowed) == int(Qt.DockWidgetArea.AllDockWidgetAreas)
        ):
            area_name = _single_dock_area_name(allowed)
            if area_name is not None:
                self.locked_to_area = area_name

    # ──────────────────────────────────────────────────────────────────────
    # Exposed dock properties
    # ──────────────────────────────────────────────────────────────────────

    def set_allowed_areas(self, areas: Qt.DockWidgetAreas) -> None:
        """Best-effort equivalent of ``QDockWidget.setAllowedAreas``.

        Only a single allowed area maps to Lace's ``locked_to_area``;
        anything wider than one area is ignored (Lace permits docking
        everywhere by default).
        """
        area_name = _single_dock_area_name(areas)
        if area_name is not None:
            self.locked_to_area = area_name

    def set_features(
        self,
        *,
        closable: Optional[bool] = None,
        movable: Optional[bool] = None,
        floatable: Optional[bool] = None,
    ) -> None:
        """Convenience method to toggle individual dock features.

        Pass only the features you want to change; others stay as-is.
        """
        features = self.features()
        if closable is not None:
            if closable:
                features |= DockWidgetFeature.closable
            else:
                features &= ~DockWidgetFeature.closable
        if movable is not None:
            if movable:
                features |= DockWidgetFeature.movable
            else:
                features &= ~DockWidgetFeature.movable
        if floatable is not None:
            if floatable:
                features |= DockWidgetFeature.floatable
            else:
                features &= ~DockWidgetFeature.floatable
        super().set_features(features)

    def set_minimum_size(self, width: int, height: int) -> None:
        """Set the minimum size of the dock panel."""
        self._panel.setMinimumSize(width, height)

    def set_maximum_size(self, width: int, height: int) -> None:
        """Set the maximum size of the dock panel."""
        self._panel.setMaximumSize(width, height)

    # ──────────────────────────────────────────────────────────────────────
    # Visibility — Lace routes dock visibility through ``toggle_view``
    # ──────────────────────────────────────────────────────────────────────
    # ``show()``/``hide()`` keep plain QWidget semantics on purpose: Lace's
    # own internals call ``.show()`` on dock widgets (dock-area current-page
    # activation), so an override that redirects to ``toggle_view`` would
    # recurse (toggle_view → set_current_dock_widget → show → …).  The
    # panel commands use ``show_dock()``/``hide_dock()`` for dock-level
    # operations.

    def show_dock(self) -> None:
        """Open the dock's area and tab and show it (dock-level show).

        Lace 0.7 does not auto-show a widget when it is added to the
        manager, so this is the explicit dock-level show: it re-opens a
        closed area, makes the dock the current tab of its area, and
        shows the frame.  A dock hidden by :meth:`hide_dock` is re-opened
        through Lace.  A dock pinned to a sidebar slides out of it (it has
        no area by design).  A dock that has never been placed in a
        manager is shown directly.
        """
        if self._in_sidebar():
            if self.is_closed():
                self.toggle_view(True)
            else:
                self.dock_manager().sidebar_manager.show_widget(self)
            return
        area = self.dock_area_widget()
        if area is None:
            super().show()
            return
        if self.is_closed():
            self.toggle_view(True)
            return
        if not area.isVisible():
            area.toggle_view(True)
        area.set_current_dock_widget(self)

    def hide_dock(self) -> None:
        """Hide the dock without unlinking it (non-destructive).

        Hidden through Lace, like its close button, so the tab goes and
        an area left with no open dock hides; hiding only the frame left
        the area showing an empty, stale tab.  Unlike a close, the panel
        keeps its node and the dock stays registered: :meth:`show_dock`
        brings it back as it was.  A pinned dock is hidden the same way:
        Lace hides its sidebar tab.
        """
        if self.dock_area_widget() is None and not self._in_sidebar():
            super().hide()
            return
        if self.is_closed():
            return
        self._hiding = True
        try:
            self.toggle_view(False)
        finally:
            self._hiding = False

    def _in_sidebar(self) -> bool:
        """Whether this dock is pinned to a sidebar of its manager."""
        manager = self.dock_manager()
        return manager is not None and bool(manager.is_dock_widget_pinned(self))

    def close_dock(self) -> None:
        """Close the dock through Lace (tab hidden, ``closed`` emitted)."""
        if not self.is_closed():
            self.toggle_view(False)

    def close(self) -> None:  # noqa: A003 — QWidget's name on purpose
        """Close the dock through Lace (see :meth:`close_dock`).

        Plain ``QWidget.close()`` on a docked (non-top-level) frame would
        only hide it without emitting Lace's ``closed`` signal, so the Qt
        close path is re-routed through ``toggle_view`` — the same
        channel the user's close button uses.
        """
        self.close_dock()

    def _on_closed(self) -> None:
        """Lace ``closed`` — the dock's tab is now closed.

        Mirrors the QDockWidget adapter's ``closeEvent`` minus the
        destruction: Lace keeps closed docks in the layout (re-openable
        from the View menu), so deleting here would fight the manager.
        The static lock is released and ``dock_closed`` lets external
        managers drop their references; the dock itself is removed and
        destroyed by whoever owns the registry (PanelCommands).

        A :meth:`hide_dock` closes through Lace too, but is no close:
        the panel keeps its node and nobody is told.
        """
        if self._hiding:
            return
        if self._mode == DockMode.STATIC:
            self._panel.unbind()
        else:
            self._panel._unbind_internal()

        self._unbind_from_selection()
        self.dock_closed.emit()

    # ──────────────────────────────────────────────────────────────────────
    # Serialisation
    # ──────────────────────────────────────────────────────────────────────

    def get_dock_state(self) -> Dict[str, Any]:
        """Capture this dock's own state for serialisation (JSON-safe).

        Contains everything needed to recreate the dock after it has
        been re-created and re-registered with a ``DockManager``.
        Whole-layout persistence (areas, splits, tabification) is a
        dock-manager concern — see :meth:`save_layout`.
        """
        node = self._panel.node
        return {
            "mode": self._mode.name,
            "title": self.windowTitle(),
            "visible": not self.is_closed(),
            "floating": self.is_in_floating_container(),
            "features": int(self.features()),
            "locked_to_area": self.locked_to_area,
            "geometry": {
                "width": self.width(),
                "height": self.height(),
            },
            "min_size": {
                "width": self._panel.minimumWidth(),
                "height": self._panel.minimumHeight(),
            },
            "max_size": {
                "width": self._panel.maximumWidth(),
                "height": self._panel.maximumHeight(),
            },
            "node_uuid": (
                node.get_uuid_string()
                if node is not None and hasattr(node, "get_uuid_string")
                else None
            ),
            "pinned": self._panel.is_pinned,
        }

    def restore_dock_state(self, state: Dict[str, Any]) -> None:
        """Restore this dock's own state from a ``get_dock_state()`` dict.

        Call after the dock has been registered with the dock manager,
        so the visibility toggle has an area to act on.
        """
        features_int = state.get("features")
        if features_int is not None:
            self.set_features(DockWidgetFeature(features_int))

        locked = state.get("locked_to_area")
        if locked:
            self.locked_to_area = locked

        min_s = state.get("min_size", {})
        if min_s.get("width") or min_s.get("height"):
            self._panel.setMinimumSize(
                min_s.get("width", 0), min_s.get("height", 0)
            )
        max_s = state.get("max_size", {})
        if max_s.get("width") or max_s.get("height"):
            self._panel.setMaximumSize(
                max_s.get("width", 0), max_s.get("height", 0)
            )

        title = state.get("title")
        if title:
            self.setWindowTitle(title)

        geo = state.get("geometry", {})
        if geo.get("width") or geo.get("height"):
            self.resize(geo.get("width", self.width()),
                        geo.get("height", self.height()))

        if state.get("visible", True):
            self.show_dock()
        else:
            self.hide_dock()

    @staticmethod
    def save_layout(dock_manager: Any) -> str:
        """Serialise the *whole* dock layout via Lace (JSON string).

        Captures all dock widgets' areas, positions, splits,
        tabification and floating windows in one blob; restore with
        :meth:`restore_layout`.
        """
        return dock_manager.save_state()

    @staticmethod
    def restore_layout(dock_manager: Any, state_json: str) -> bool:
        """Restore a layout previously saved with :meth:`save_layout`."""
        return dock_manager.restore_state(state_json)

    # ──────────────────────────────────────────────────────────────────────
    # Re-sync on re-show for dynamic mode
    # ──────────────────────────────────────────────────────────────────────

    def showEvent(self, event) -> None:
        """When a hidden dynamic dock is shown again, sync to selection."""
        super().showEvent(event)
        if self._mode == DockMode.DYNAMIC and self._selection_scene is not None:
            self._sync_to_current_selection()

    # ──────────────────────────────────────────────────────────────────────
    # Selection following (dynamic mode)
    # ──────────────────────────────────────────────────────────────────────

    def _bind_to_selection(self, scene: QGraphicsScene) -> None:
        """Start following *scene* selection changes."""
        if self._selection_scene is not None:
            self._unbind_from_selection()

        self._selection_scene = scene
        scene.selectionChanged.connect(self._on_selection_changed)

    def _unbind_from_selection(self) -> None:
        """Stop following canvas selection."""
        if self._selection_scene is not None:
            try:
                self._selection_scene.selectionChanged.disconnect(
                    self._on_selection_changed
                )
            except (RuntimeError, TypeError):
                pass
            self._selection_scene = None

    @Slot()
    def _on_selection_changed(self) -> None:
        """Handle canvas ``selectionChanged`` signal.

        The sync is deferred to the next event-loop tick via
        ``QTimer.singleShot(0, ...)``.  ``selectionChanged`` fires
        inside ``QGraphicsScene.mousePressEvent``; if ``bind_node``
        runs synchronously it can call ``QWidget.setVisible`` which
        forces Qt to process pending events — delivering a queued
        ``mouseMoveEvent`` while the press handler is still on the
        stack.  Because the drag offset is not yet finalized at that
        point, the node jumps to an incorrect position.

        Deferring the sync breaks the re-entrant chain without
        affecting user-perceived responsiveness (the panel update
        appears on the very next tick).
        """
        if self._mode != DockMode.DYNAMIC:
            return
        if self.is_closed() or not self.isVisible():
            return
        QTimer.singleShot(0, self._sync_to_current_selection)

    def _sync_to_current_selection(self) -> None:
        """Read the current selection and bind/unbind accordingly.

        Skipped entirely when the panel is *pinned* — the user has
        explicitly locked it to a specific node via the pin toggle.
        """
        if self._selection_scene is None:
            return
        if not _cpp_is_valid(self._selection_scene):
            # The canvas went first (a host tearing down); a deferred
            # sync or a late show must not call into it.
            self._selection_scene = None
            return

        # A pinned panel ignores selection until the user unpins.
        if self._panel.is_pinned:
            return

        selected = self._selection_scene.selectedItems()

        from weave.node.core import Node
        nodes = [item for item in selected if isinstance(item, Node)]

        if len(nodes) == 1:
            self._panel.bind_node(nodes[0], static=False)
        else:
            # Only unbind if not static (dynamic panels follow selection)
            if not self._panel.is_static:
                self._panel._unbind_internal()

    # ──────────────────────────────────────────────────────────────────────
    # Pin toggle — re-sync on unpin
    # ──────────────────────────────────────────────────────────────────────

    @Slot(bool)
    def _on_pin_changed(self, pinned: bool) -> None:
        """Handle the panel's pin toggle.

        When the user *unpins*, immediately re-sync to whatever node is
        currently selected on the canvas.  This covers the common case
        where the user pinned Node A, selected Node B, then unpinned —
        the panel should switch to Node B without requiring a fresh
        click.  ``_sync_to_current_selection`` is safe to call here
        because ``is_pinned`` has already been cleared by the panel
        before the signal was emitted.
        """
        if not pinned and self._mode == DockMode.DYNAMIC:
            self._sync_to_current_selection()

    # ──────────────────────────────────────────────────────────────────────
    # Dynamic-mode: node unbound (e.g. pinned node deleted)
    # ──────────────────────────────────────────────────────────────────────

    @Slot()
    def _on_node_unbound(self) -> None:
        """The panel's node was unbound.

        For dynamic docks this can happen when a pinned node is deleted.
        The panel has already cleared itself and reset ``is_pinned`` to
        False, so we re-sync to whatever is currently selected on the
        canvas — the dock stays open and resumes following selection.

        Static docks never reach this path because node deletion
        triggers ``linked_node_lost`` → ``_on_linked_node_lost`` instead.
        """
        if self._mode == DockMode.DYNAMIC and self._selection_scene is not None:
            # Defer — just like _on_selection_changed does — so that this
            # slot cannot re-enter bind_node while a bind is already in
            # progress (e.g. the outer bind_node calls _unbind_internal
            # which emits node_unbound, which would otherwise trigger a
            # synchronous _sync_to_current_selection in the middle of the
            # outer bind, causing _build_mirrors to run twice).
            QTimer.singleShot(0, self._sync_to_current_selection)

    # ──────────────────────────────────────────────────────────────────────
    # Title sync — static dock title follows node name
    # ──────────────────────────────────────────────────────────────────────

    @Slot(str)
    def _on_dock_title_changed(self, new_title: str) -> None:
        """The node was renamed — update the dock's title."""
        self.setWindowTitle(new_title)

    # ──────────────────────────────────────────────────────────────────────
    # Tab icon — a mirror shows its node's icon, an inspector the eye
    # ──────────────────────────────────────────────────────────────────────

    @Slot()
    def _refresh_icon(self, *_args: object) -> None:
        """A mirror's tab shows its node's icon, an inspector's the eye;
        both drawn as a node header draws its icon (its stroke), in the
        tab's text colour."""
        if not _cpp_is_valid(self):
            return
        node = self._panel.node
        config = (node._config if node is not None
                  else StyleManager.instance().get_all(StyleCategory.NODE))
        stroke = header_icon_stroke(config)
        color = tab_icon_color()
        sizes = (tab_icon_size(),)
        provider = get_node_icon_provider()
        icon = None
        if self._mode == DockMode.STATIC:
            if node is not None:
                icon = provider.for_tab(icon_class_of(node), color, stroke, sizes)
        else:
            icon = provider.for_tab_file(INSPECTOR_ICON, color, stroke, sizes)
        self.set_icon(icon if icon is not None else QIcon())

    @Slot(str)
    def _on_theme_changed(self, _theme_name: str) -> None:
        # After the provider has dropped its icons in the old tint.
        QTimer.singleShot(0, self._refresh_icon)

    def _on_dock_style_changed(self, category: object, _changes: object) -> None:
        if category == DockStyleCategory.TAB and _cpp_is_valid(self):
            QTimer.singleShot(0, self._refresh_icon)

    # ──────────────────────────────────────────────────────────────────────
    # Static-mode: linked node lost
    # ──────────────────────────────────────────────────────────────────────

    @Slot()
    def _on_linked_node_lost(self) -> None:
        """The statically bound (mirror) node has been deleted — close the dock.

        This only fires for **static** docks.  Dynamic (inspector) docks
        whose pinned node is deleted receive ``node_unbound`` instead
        and stay open — see ``_on_node_unbound``.
        """
        log.debug("Static dock: linked node deleted — closing dock.")
        self._unbind_from_selection()
        self.close()


# ══════════════════════════════════════════════════════════════════════════════
# Helpers
# ══════════════════════════════════════════════════════════════════════════════

def _single_dock_area_name(areas: Qt.DockWidgetAreas) -> Optional[str]:
    """Map a single Qt ``DockWidgetArea`` flag to Lace's area name.

    Returns ``None`` for empty, multi-area, or unrecognised masks.
    """
    _map: Dict[int, str] = {
        int(Qt.DockWidgetArea.LeftDockWidgetArea): DockWidgetArea.left.name,
        int(Qt.DockWidgetArea.RightDockWidgetArea): DockWidgetArea.right.name,
        int(Qt.DockWidgetArea.TopDockWidgetArea): DockWidgetArea.top.name,
        int(Qt.DockWidgetArea.BottomDockWidgetArea): DockWidgetArea.bottom.name,
    }
    key = int(areas)
    return _map.get(key)
