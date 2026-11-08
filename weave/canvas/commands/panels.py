# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

PanelCommandsMixin
------------------
Dock-panel management: dynamic (selection-following) inspectors,
static per-node mirrors, bulk show/hide/close, and panel-state
save/restore for the serializer.
"""

import re
from typing import Optional, List, Dict, Any, cast

from PySide6.QtWidgets import QGraphicsItem, QMainWindow

from weave.canvas.commands.base import CommandsBase, log
from weave.canvas.undo_commands import get_node_uid

try:
    from shiboken6 import isValid as _cpp_is_valid
except ImportError:
    def _cpp_is_valid(obj) -> bool:
        return True


def _is_group(node: Any) -> bool:
    from weave.group.node import is_group_node
    return is_group_node(node)


class PanelCommandsMixin(CommandsBase):
    """Dock-panel commands (dynamic inspectors + static mirrors)."""

    def _init_panel_commands(self) -> None:
        """Initialise panel registries. Called by ``_init_commands``."""
        # Dynamic docks (inspectors that follow selection).  Multiple allowed.
        self._dynamic_docks: List[Any] = []
        # Static docks keyed by node UUID string — one per node.
        self._static_docks: Dict[str, Any] = {}
        # A node that joins a group loses its panels (see
        # _release_member_panels); plain scenes have no node_added.
        node_added = getattr(self._canvas, "node_added", None)
        if node_added is not None:
            node_added.connect(self._on_node_added_for_panels)

    # ── Grouped nodes ────────────────────────────────────────────────────
    #
    # A node that joins a group stays in the scene, hidden, so no
    # node_removed reaches its panels: they are let go here, as for a
    # deleted node.  A mirror closes; an inspector unpins and follows the
    # selection (the group).  Ungrouping does not bring them back.

    def _on_node_added_for_panels(self, item: Any) -> None:
        if not _is_group(item):
            return
        # group_nodes adds the group before it takes its members: look
        # one event-loop turn later.  Bound to the canvas, so dropped if
        # the canvas goes first.
        from PySide6.QtCore import QTimer
        QTimer.singleShot(0, self._canvas, lambda: self._release_member_panels(item))

    def _release_member_panels(self, group: Any) -> None:
        """Let go of every dock panel bound to a member of *group*."""
        if not _cpp_is_valid(group):
            return
        members = {id(m) for m in getattr(group, "members", {}).values()}
        if not members:
            return
        docks = list(self._static_docks.values()) + list(self._dynamic_docks)
        for dock in docks:
            panel = getattr(dock, "panel", None) if _cpp_is_valid(dock) else None
            if panel is not None and _cpp_is_valid(panel) and id(panel.node) in members:
                panel._on_linked_node_destroyed()

    @staticmethod
    def _is_member(node: Any) -> bool:
        """Whether *node* is a member of a group (hidden in its body)."""
        return getattr(node, "_group", None) is not None

    def _get_main_window(self) -> Optional[QMainWindow]:
        """Return the QMainWindow that owns the first view, or None.

        A canvas dock that is not its area's current tab is parked by
        Lace with no parent, so the view's window is then the dock
        itself; the window is found through the dock's manager instead.
        """
        view = self._get_view()
        if view is None:
            return None
        widget = view.window()
        if isinstance(widget, QMainWindow):
            return widget
        dock = self._get_canvas_dock()
        manager = dock.dock_manager() if dock is not None else None
        owner = manager.parent() if manager is not None else None
        return owner if isinstance(owner, QMainWindow) else None

    def _get_dock_adapter_class(self):
        """Deferred import to avoid circular dependencies."""
        from weave.dockadapter import NodeDockAdapter
        return NodeDockAdapter

    def _get_dock_manager(self):
        """Return the Lace ``DockManager`` hosted on the main window.

        The host application installs it as ``win.dock_manager`` (with
        ``win.setCentralWidget(manager._root)``); see
        ``weave_gui_example_app.py``.  Returns None when no Lace manager
        is available — panel placement then degrades gracefully.
        """
        main_win = self._get_main_window()
        if main_win is None:
            return None
        manager = getattr(main_win, "dock_manager", None)
        if manager is None:
            log.warning(
                "No lace DockManager on the main window — dock placement "
                "unavailable. Host the manager as 'win.dock_manager'."
            )
        elif not getattr(manager, "_weave_sidebar_pinning", False):
            self.enable_sidebar_pinning(manager)
        return manager

    # ── Dynamic (Inspector) panels ───────────────────────────────────────

    def cmd_add_dynamic_panel(self) -> None:
        """Create and show a new dynamic inspector panel.

        Each call creates a fresh inspector.  The title is numbered
        automatically ("Inspector", "Inspector (2)", …) using the
        lowest available number.
        """
        self._add_dynamic_panel()

    def _add_dynamic_panel(self, title: Optional[str] = None,
                           object_name: Optional[str] = None) -> Optional[Any]:
        """:meth:`cmd_add_dynamic_panel`, returning the dock.  Restoring a
        saved panel passes its *title* and *object_name* (its identity in
        a saved dock layout)."""
        DockAdapter = self._get_dock_adapter_class()
        main_win = self._get_main_window()
        if main_win is None:
            log.warning("Cannot add dynamic panel: no QMainWindow found.")
            return None
        manager = self._get_dock_manager()
        if manager is None:
            log.warning("Cannot add dynamic panel: no lace DockManager.")
            return None

        taken = object_name or (f"weave:inspector:{title}" if title else None)
        if taken and manager.find_dock_widget(taken) is not None:
            # A saved inspector whose name is in use (a load beside open
            # panels): numbered like a new one rather than a clash in Lace.
            title = object_name = None
        title = title or self._next_dock_title("Inspector")
        dock = DockAdapter.create_dynamic(
            title, self._canvas, parent=main_win,
        )
        if object_name:
            dock.setObjectName(object_name)

        from lace import DockWidgetArea
        # Split beside the most recently added open dynamic dock's area
        # (Lace derives the split orientation from the area); the first
        # one, or one with only hidden docks before it, goes left.
        manager.add_dock_widget(
            DockWidgetArea.left, dock,
            target_area=self._open_area_of(self._dynamic_docks),
        )
        dock.show_dock()  # Lace 0.7 does not auto-show on add

        # Closed (tab/area close button): out of the list, out of Lace.
        dock.dock_closed.connect(lambda: self._on_dynamic_dock_closed(dock))
        dock.destroyed.connect(lambda: self._dynamic_docks_discard(dock))
        self._dynamic_docks.append(dock)
        return dock

    # Keep the old name as an alias so existing menu wiring works.
    cmd_show_dynamic_panel = cmd_add_dynamic_panel

    def cmd_hide_all_dynamic_panels(self) -> None:
        """Hide all dynamic inspector panels (does not destroy them)."""
        for dock in self._dynamic_docks:
            dock.hide_dock()

    def cmd_show_all_dynamic_panels(self) -> None:
        """Show all existing dynamic inspector panels."""
        for dock in self._dynamic_docks:
            dock.show_dock()
            dock.raise_()

    def cmd_remove_all_dynamic_panels(self) -> None:
        """Destroy all dynamic inspector panels."""
        for dock in list(self._dynamic_docks):
            self._close_and_discard(dock)
        self._dynamic_docks.clear()

    def _on_dynamic_dock_closed(self, dock) -> None:
        """An inspector's close button: drop it, and take it out of Lace
        once Lace has finished closing it."""
        self._dynamic_docks_discard(dock)
        self._discard_dock_later(dock)

    # ── Dock disposal ────────────────────────────────────────────────────
    #
    # A closed dock is taken out of Lace and deleted.  Lace keeps a closed
    # dock in its area for re-opening, but Weave has already let go of it
    # (unbound, out of the registry): left there it was an orphan in the
    # layout, and mirroring the node again added a second dock under the
    # same objectName beside it.  Hiding (hide_dock) is not closing.

    def _discard_dock(self, dock) -> None:
        """Take *dock* out of Lace and delete it; once per dock."""
        if not _cpp_is_valid(dock) or getattr(dock, "_weave_discarded", False):
            return
        dock._weave_discarded = True
        manager = self._get_dock_manager()
        try:
            if manager is not None and manager.find_dock_widget(dock.objectName()) is dock:
                manager.remove_dock_widget(dock)
            dock.deleteLater()
        except RuntimeError:
            pass

    def _discard_dock_later(self, dock) -> None:
        """:meth:`_discard_dock` one event-loop turn later: from inside a
        Lace close, which is still using the dock.  Bound to the canvas:
        dropped if the canvas goes first (a host tearing down)."""
        from PySide6.QtCore import QTimer
        if _cpp_is_valid(self._canvas):
            QTimer.singleShot(0, self._canvas, lambda: self._discard_dock(dock))

    def _close_and_discard(self, dock) -> None:
        """Close *dock* (its panel lets go), then discard it."""
        if not _cpp_is_valid(dock):
            return
        try:
            dock.close_dock()
        except RuntimeError:
            pass
        self._discard_dock(dock)

    @staticmethod
    def _open_area_of(docks: List[Any]) -> Optional[Any]:
        """The area of the last of *docks* that is open, or None."""
        for dock in reversed(docks):
            if _cpp_is_valid(dock) and not dock.is_closed():
                area = dock.dock_area_widget()
                if area is not None:
                    return area
        return None

    # Backward-compatible alias used by cmd_close_all_panels.
    cmd_remove_dynamic_panel = cmd_remove_all_dynamic_panels

    def _dynamic_docks_discard(self, dock) -> None:
        """Remove *dock* from the list if present (no-op otherwise)."""
        try:
            self._dynamic_docks.remove(dock)
        except ValueError:
            pass

    @property
    def dynamic_docks(self) -> List[Any]:
        """All live dynamic inspector docks."""
        return list(self._dynamic_docks)

    # ── Static (mirrored) panels ─────────────────────────────────────────

    def cmd_mirror_node(self, node: QGraphicsItem) -> None:
        """Create a static panel for *node*.

        One static panel per node — if a healthy panel already exists for
        this node it is shown and raised instead of creating a duplicate.
        A stale one (see :meth:`_static_dock_problem`) is replaced, with
        a warning naming the node.
        The dock title is numbered if another dock with the same base
        title already exists (e.g. "Float", "Float (2)").
        """
        if self._is_member(node):
            log.debug("Not mirroring a group member: mirror its group.")
            return
        DockAdapter = self._get_dock_adapter_class()
        main_win = self._get_main_window()
        if main_win is None:
            log.warning("Cannot mirror node: no QMainWindow found.")
            return

        # Resolve node UUID
        node_id = self._node_uuid_str(node)
        if node_id is None:
            log.warning("Cannot mirror node: node has no UUID.")
            return

        # Already mirrored? — show it, unless it went stale.
        existing = self._static_docks.get(node_id)
        if existing is not None:
            problem = self._static_dock_problem(existing, node)
            if problem is None:
                existing.show_dock()
                existing.raise_()
                return
            log.warning(
                "Static panel for '%s' %s; rebuilding it.",
                self._node_display_title(node), problem,
            )
            self._unregister_static_dock(
                node_id, destroy=_cpp_is_valid(existing))

        manager = self._get_dock_manager()
        if manager is None:
            log.warning("Cannot mirror node: no lace DockManager.")
            return

        # Determine a numbered title
        base_title = self._node_display_title(node)
        title = self._next_dock_title(base_title)

        from lace import DockWidgetArea

        dock = DockAdapter.create_static(title, node, parent=main_win)
        # Split relative to the last open static dock (Lace derives the
        # orientation from the area); the first one goes left.
        manager.add_dock_widget(
            DockWidgetArea.left, dock,
            target_area=self._open_area_of(list(self._static_docks.values())),
        )
        dock.show_dock()  # Lace 0.7 does not auto-show on add

        # Clean up when the node is deleted.
        dock.panel.linked_node_lost.connect(
            lambda _id=node_id: self._unregister_static_dock(_id)
        )
        # Clean up when the user clicks the dock's close (X) button: out
        # of the registry, and out of Lace once its close is done.
        dock.dock_closed.connect(
            lambda _id=node_id, _d=dock: self._on_static_dock_closed(_id, _d)
        )
        # ...and when the dock dies some other way (a parent teardown, a
        # host deleting it): forget it, so it is never re-shown dead.
        dock.destroyed.connect(
            lambda *_a, _id=node_id, _d=dock: self._forget_static_dock(_id, _d)
        )
        self._static_docks[node_id] = dock

    def _on_static_dock_closed(self, node_id: str, dock) -> None:
        self._forget_static_dock(node_id, dock)
        self._discard_dock_later(dock)

    def _forget_static_dock(self, node_id: str, dock) -> None:
        """Drop *dock* from the registry if it is still the one there."""
        if self._static_docks.get(node_id) is dock:
            del self._static_docks[node_id]

    @staticmethod
    def _static_dock_problem(dock, node) -> Optional[str]:
        """Why *dock* cannot be re-shown for *node*, or None if it can.

        A static dock stays registered while it is hidden (``hide_dock``),
        so it can go bad in between: deleted underneath, unbound from its
        node, or built while the node had bindings the panel failed to
        mirror.  Re-showing such a dock used to leave an empty, silent
        panel.  (Its close button discards it.)
        """
        if not _cpp_is_valid(dock):
            return "was deleted"
        panel = getattr(dock, "panel", None)
        if panel is None or not _cpp_is_valid(panel):
            return "lost its panel"
        if getattr(panel, "_node", None) is not node:
            return "is no longer bound to the node"
        wc = getattr(node, "_widget_core", None)
        bindings = wc.bindings() if wc is not None else {}
        if bindings and not getattr(panel, "_mirrors", None):
            return f"mirrors none of the node's {len(bindings)} bindings"
        return None

    def cmd_remove_static_panel(self, node: QGraphicsItem) -> None:
        """Remove the static panel for *node*, if any."""
        node_id = self._node_uuid_str(node)
        if node_id is None:
            return
        self._unregister_static_dock(node_id, destroy=True)

    def _unregister_static_dock(
        self, node_id: str, *, destroy: bool = True
    ) -> None:
        """Remove a static dock from the registry.

        Args:
            node_id:  The node UUID string key.
            destroy:  If True, close the dock, take it out of Lace and
                      delete it.  False only forgets it.
        """
        dock = self._static_docks.pop(node_id, None)
        if dock is not None and destroy:
            self._close_and_discard(dock)

    def has_static_panel(self, node: QGraphicsItem) -> bool:
        """Return True if a static panel already exists for *node*."""
        node_id = self._node_uuid_str(node)
        return node_id is not None and node_id in self._static_docks

    # ── Host docks (Log, and whatever else the host installed) ─────

    # Optional attribute a host may set on its dock to say where the dock
    # belongs when it is re-opened from nowhere (see cmd_toggle_host_panel).
    HOME_AREA_ATTR = "weave_home_area"

    # ── Sidebar pinning ──────────────────────────────────────────────

    #: The sides a dock panel can be pinned to (Lace sidebars).
    SIDEBAR_SIDES = ("left", "right")

    def enable_sidebar_pinning(self, manager: Any = None) -> bool:
        """Let every dock panel pin to a left or right sidebar.

        Turns the sidebars on in Lace (which shows each dock area's pin
        button) and makes the host's docks pinnable, the canvas dock
        included; Weave's own inspectors and mirrors are pinnable
        already.  A host dock added later is pinnable only if the host
        says so.

        Done once per manager, before any layout is restored (a restore
        moves a pin on a side that is not allowed to the closest one
        that is): :func:`weave.bootstrap.wire_session` calls it before
        the app-start restore, and :meth:`_get_dock_manager` for hosts
        that don't use it.  False without a manager, or with a Lace too
        old to limit the sides.
        """
        manager = manager if manager is not None else self._get_dock_manager()
        if manager is None or not hasattr(manager, "set_sidebar_areas"):
            return False
        manager._weave_sidebar_pinning = True
        from lace import DockWidget, DockWidgetArea, DockWidgetFeature
        manager.set_sidebar_areas([DockWidgetArea[side] for side in self.SIDEBAR_SIDES])
        DockAdapter = self._get_dock_adapter_class()
        for dock in manager.dock_widgets_map().values():
            if isinstance(dock, DockAdapter):
                continue
            DockWidget.set_features(dock, dock.features() | DockWidgetFeature.pinnable)
        return True

    @staticmethod
    def _is_pinned(dock: Any) -> bool:
        """Whether *dock* sits in a Lace sidebar."""
        try:
            return bool(dock.is_in_sidebar())
        except (AttributeError, RuntimeError):
            return False

    def _get_canvas_dock(self) -> Optional[Any]:
        """The dock that holds the canvas view, if the view lives in one.

        Walked up from the view rather than matched by title: the host
        chooses the title, and this has to be exact -- the canvas dock is
        the one dock that must never be offered as a toggle, because the
        menu offering it is the canvas's own context menu.  Close it and
        there is nothing left to right-click.
        """
        from lace import DockWidget
        widget = self._get_view()
        while widget is not None:
            if isinstance(widget, DockWidget):
                return widget
            widget = widget.parentWidget()
        return None

    def host_docks(self) -> List[Any]:
        """Docks the *host* installed, in the manager's own order.

        Excludes the two kinds Weave manages itself -- inspectors and
        static node mirrors, both ``NodeDockAdapter`` -- and the canvas
        dock.  What is left is the host's own furniture: the log pane in
        ``weave_gui_example_app.py``, anything an embedder adds beside it.
        """
        manager = self._get_dock_manager()
        if manager is None:
            return []
        DockAdapter = self._get_dock_adapter_class()
        canvas_dock = self._get_canvas_dock()
        return [
            dock for dock in manager.dock_widgets_map().values()
            if not isinstance(dock, DockAdapter) and dock is not canvas_dock
        ]

    def node_dock_panels(self) -> List[Any]:
        """Weave's own dock panels: the inspectors, then the node mirrors,
        each in the order they were opened."""
        docks = list(self._dynamic_docks) + list(self._static_docks.values())
        return [dock for dock in docks if _cpp_is_valid(dock)]

    def cmd_set_dock_panel_visible(self, dock: Any, visible: bool) -> None:
        """Show or hide one dock panel (Layouts → Dock Panels).

        Hiding is not closing: an inspector or mirror keeps its node and
        stays registered (:meth:`NodeDockAdapter.hide_dock`), so showing
        it again brings it back as it was.  A host dock goes through
        :meth:`cmd_toggle_host_panel`, which knows the way back for one
        a saved layout left closed.
        """
        if not _cpp_is_valid(dock):
            return
        if isinstance(dock, self._get_dock_adapter_class()):
            if visible:
                dock.show_dock()
            else:
                dock.hide_dock()
            return
        self.cmd_toggle_host_panel(dock, visible)

    def cmd_toggle_host_panel(self, dock: Any, visible: bool) -> None:
        """Show or hide a host dock.

        Re-opening needs the extra step: a dock that was closed when the
        layout was saved is restored *unassigned* -- Lace parks it with no
        dock area -- and ``toggle_view(True)`` on an unassigned dock puts
        it in a floating window.  That is a surprising place for a panel
        the user only asked to see again, so it is first re-attached: to
        its ``weave_home_area`` when the host declared one, otherwise to
        the bottom.  A dock that still has its area is left where it is,
        and so is a pinned one: it has no area by design, and showing it
        slides it out of its sidebar.
        """
        if not visible:
            dock.toggle_view(False)
            return
        if dock.dock_area_widget() is None and not self._is_pinned(dock):
            manager = self._get_dock_manager()
            if manager is not None:
                from lace import DockWidgetArea
                home = getattr(
                    dock, self.HOME_AREA_ATTR, DockWidgetArea.bottom
                )
                manager.add_dock_widget(home, dock)
        dock.toggle_view(True)

    # ── Bulk show / hide / close ─────────────────────────────────────────

    def cmd_show_all_panels(self) -> None:
        """Show all panels (dynamic + static)."""
        for dock in self._dynamic_docks:
            dock.show_dock()
        for dock in self._static_docks.values():
            dock.show_dock()

    def cmd_hide_all_panels(self) -> None:
        """Hide all panels (dynamic + static)."""
        for dock in self._dynamic_docks:
            dock.hide_dock()
        for dock in self._static_docks.values():
            dock.hide_dock()

    def cmd_close_all_panels(self) -> None:
        """Close and destroy all panels (dynamic + static)."""
        self.cmd_remove_all_dynamic_panels()
        # Iterate over a snapshot — closing modifies _static_docks.
        for node_id in list(self._static_docks):
            self._unregister_static_dock(node_id, destroy=True)

    # ── Panel state serialization ────────────────────────────────────────

    def get_panel_state(self, *, with_layout: bool = False) -> Dict[str, Any]:
        """Capture the current dock panel configuration.

        Returns a JSON-safe dict describing every live dynamic and
        static panel so that :meth:`restore_panel_state` can recreate
        them after a file load.

        Node references use the serializer's ``unique_id`` attribute
        (not the internal ``_node_uuid``) so they align with the
        ``uuid_map`` that the serializer builds during deserialization.
        A group is no node record: its panels are saved with
        ``"kind": "group"`` and the group's UUID, and restored from the
        groups on the canvas.  A panel showing a group also saves its own
        pane layout (``group_layout``), which is the dock's, not the
        group's.

        Every entry records whether its dock is ``hidden``.  With any
        panel open, or *with_layout*, ``layout`` holds the Lace dock
        layout, so the panels come back where they were
        (:meth:`restore_panel_state`).
        """
        dynamic: List[Dict[str, Any]] = []
        for dock in self._dynamic_docks:
            if not _cpp_is_valid(dock):
                continue
            panel = dock.panel
            entry: Dict[str, Any] = {
                "title": dock.windowTitle(),
                "name": dock.objectName(),
                "hidden": dock.is_closed(),
                "pinned": panel.is_pinned,
            }
            # If pinned to a node, record the serializer-assigned ID.
            if panel.is_pinned and panel.node is not None:
                if _is_group(panel.node):
                    entry["pinned_group_uuid"] = panel.node.unique_id
                    self._save_group_layout(entry, panel)
                else:
                    ser_id = get_node_uid(panel.node)
                    if ser_id:
                        entry["pinned_node_uuid"] = ser_id
            dynamic.append(entry)

        static: List[Dict[str, Any]] = []
        for _internal_id, dock in self._static_docks.items():
            node = dock.node if _cpp_is_valid(dock) else None
            if node is None:
                continue
            if _is_group(node):
                entry = {
                    "kind": "group",
                    "group_uuid": node.unique_id,
                    "title": dock.windowTitle(),
                    "hidden": dock.is_closed(),
                }
                self._save_group_layout(entry, dock.panel)
                static.append(entry)
                continue
            ser_id = get_node_uid(node)
            if not ser_id:
                continue
            static.append({
                "node_uuid": ser_id,
                "title": dock.windowTitle(),
                "hidden": dock.is_closed(),
            })

        state: Dict[str, Any] = {
            "dynamic": dynamic,
            "static": static,
        }
        # A session layout keeps the dock layout even with no panel open:
        # it arranges the host's docks too (commands/layouts.py).
        layout = self._save_dock_layout() if (dynamic or static or with_layout) else None
        if layout is not None:
            state["layout"] = layout
        return state

    @staticmethod
    def _save_group_layout(entry: Dict[str, Any], panel: Any) -> None:
        tree = panel.group_layout()
        if tree is not None:
            entry["group_layout"] = tree.to_dict()

    def _save_dock_layout(self) -> Optional[Dict[str, Any]]:
        """The Lace dock layout as a dict, or None without a manager."""
        manager = self._get_dock_manager()
        if manager is None:
            return None
        import json
        try:
            return json.loads(self._get_dock_adapter_class().save_layout(manager))
        except Exception as e:  # noqa: BLE001 — Lace raises LayoutError subclasses
            log.warning(f"Could not save the dock layout with the panels: {e}")
            return None

    def restore_panel_state(
        self, data: Dict[str, Any], uuid_map: Dict[str, Any], *,
        place_always: bool = False,
    ) -> None:
        """Recreate dock panels from a previously saved state.

        Args:
            data:     The dict produced by :meth:`get_panel_state`.
            uuid_map: Mapping of serialized node-UUID strings to live
                      node instances (provided by the serializer after
                      all nodes have been restored).
            place_always: Apply the saved ``layout`` even when no panel
                      came back (a session layout arranges the host's
                      docks too).

        Group panels are found by group UUID on the canvas, so this runs
        after the groups are restored (the serializer restores them last).

        Placement: with a saved ``layout``, the Lace layout is re-applied
        once the panels exist, so each comes back where it was (and
        hidden ones stay hidden).  Lace matches docks by objectName, which
        is stable for every panel.  The layout covers the host's docks
        too, as they were when the file was saved; a host dock the layout
        does not know is re-opened at its home area rather than closed.
        Without a layout, panels go to their default places and the
        ``hidden`` flags are applied.
        """
        restored: List[tuple] = []

        # ── Dynamic inspectors ───────────────────────────────────────
        for entry in data.get("dynamic", []):
            dock = self._add_dynamic_panel(entry.get("title"), entry.get("name"))
            if dock is None:
                continue
            restored.append((dock, entry))

            # Re-pin if the saved panel was pinned to a specific node.
            if entry.get("pinned"):
                node = self._saved_panel_node(
                    entry.get("pinned_group_uuid"), entry.get("pinned_node_uuid"),
                    uuid_map)
                if node is not None:
                    # Bind to the node, then toggle the pin on.
                    dock.panel.bind_node(node, static=False)
                    dock.panel._header.set_pin_checked(True)
                    dock.panel._on_pin_toggled(True)
                    self._restore_group_layout(dock.panel, entry)

        # ── Static panels ────────────────────────────────────────────
        for entry in data.get("static", []):
            group_id = entry.get("group_uuid") if entry.get("kind") == "group" else None
            ser_node_id = group_id or entry.get("node_uuid")
            if ser_node_id is None:
                continue
            node = self._saved_panel_node(group_id, entry.get("node_uuid"), uuid_map)
            if node is None:
                log.debug(
                    f"restore_panel_state: node {ser_node_id[:12]}… not found "
                    f"— skipping static panel '{entry.get('title')}'."
                )
                continue
            self.cmd_mirror_node(node)
            # cmd_mirror_node keys by _node_uuid_str (internal UUID),
            # not the serializer's unique_id — look up with the right key.
            internal_id = self._node_uuid_str(node)
            dock = self._static_docks.get(internal_id) if internal_id else None
            if dock is not None:
                restored.append((dock, entry))
                saved_title = entry.get("title")
                if saved_title:
                    dock.setWindowTitle(saved_title)
                self._restore_group_layout(dock.panel, entry)

        if not restored and not place_always:
            return
        layout = data.get("layout")
        if not (isinstance(layout, dict) and self._restore_dock_layout(layout)):
            for dock, entry in restored:
                if entry.get("hidden"):
                    dock.hide_dock()

    @staticmethod
    def _restore_group_layout(panel: Any, entry: Dict[str, Any]) -> None:
        saved = entry.get("group_layout")
        if not isinstance(saved, dict) or panel.group_view is None:
            return
        from weave.group.model import SplitNode
        try:
            tree = SplitNode.from_dict(saved)
        except (TypeError, ValueError, AttributeError) as e:
            log.warning(f"Ignoring an unreadable group panel layout: {e}")
            return
        panel.set_group_layout(tree)

    def _restore_dock_layout(self, layout: Dict[str, Any]) -> bool:
        """Re-apply a saved Lace layout; True when Lace took it.

        Lace closes every dock its layout does not mention.  An open host
        dock the file never knew (the host gained it since) is put back
        at its home area instead (:meth:`cmd_toggle_host_panel`).
        """
        manager = self._get_dock_manager()
        if manager is None:
            return False
        import json
        known = set(layout.get("widget_states", {}) or {})
        unknown = [d for name, d in manager.dock_widgets_map().items()
                   if name not in known and not d.is_closed()]
        # A panel the layout has hidden is hidden, not closed: with the
        # guard hide_dock uses, so it keeps its node and stays registered.
        DockAdapter = self._get_dock_adapter_class()
        ours = [d for d in manager.dock_widgets_map().values()
                if isinstance(d, DockAdapter)]
        for dock in ours:
            dock._hiding = True
        try:
            ok = bool(DockAdapter.restore_layout(manager, json.dumps(layout)))
        except Exception as e:  # noqa: BLE001 — Lace raises LayoutError subclasses
            log.warning(f"Could not restore the saved dock layout: {e}")
            ok = False
        finally:
            for dock in ours:
                if _cpp_is_valid(dock):
                    dock._hiding = False
        for dock in unknown:
            if _cpp_is_valid(dock) and dock.is_closed():
                self.cmd_toggle_host_panel(dock, True)
        return ok

    # ── Private helpers ──────────────────────────────────────────────────

    def _saved_panel_node(self, group_uuid: Optional[str], node_uuid: Optional[str],
                          uuid_map: Dict[str, Any]) -> Optional[Any]:
        """The node a saved panel showed: a group by its UUID on the
        canvas, any other node through *uuid_map*.  A group member has no
        panel of its own (None)."""
        if group_uuid:
            from weave.group.ops import find_group
            return find_group(self._canvas, group_uuid)
        node = uuid_map.get(node_uuid) if node_uuid else None
        return None if node is None or self._is_member(node) else node

    @staticmethod
    def _node_uuid_str(node: QGraphicsItem) -> Optional[str]:
        """Extract a string UUID from a node, or None.

        A group is keyed by its spec's UUID: editing it rebuilds the
        group node under the same UUID, and its mirror follows.
        """
        if _is_group(node):
            return f"group:{cast(Any, node).unique_id}"
        if hasattr(node, 'get_uuid_string'):
            return node.get_uuid_string()
        if hasattr(node, '_node_uuid'):
            return str(node._node_uuid)
        return None

    @staticmethod
    def _node_display_title(node: QGraphicsItem) -> str:
        """Best-effort readable title for a node."""
        try:
            tip = node.header._title.toolTip()
            if tip:
                return tip
            return node.header._title.toPlainText()
        except Exception:
            pass
        name = getattr(node, 'name', None)
        if name:
            return str(name) if not callable(name) else name()
        return type(node).__name__

    def _next_dock_title(self, base_title: str) -> str:
        """Return a unique dock title based on *base_title*.

        Collects the titles of all existing static docks and the
        dynamic dock.  If *base_title* is not in use, returns it
        unchanged.  Otherwise appends the lowest available number
        in parentheses, e.g. ``"Float (2)"``.
        """
        existing_titles: set[str] = set()
        for dock in self._dynamic_docks:
            existing_titles.add(dock.windowTitle())
        for dock in self._static_docks.values():
            existing_titles.add(dock.windowTitle())

        if base_title not in existing_titles:
            return base_title

        # Collect numbers already in use for this base title.
        # Matches  "Base Title (N)".
        used_numbers: set[int] = {1}  # The bare title counts as 1.
        pattern = re.compile(
            rf"^{re.escape(base_title)}\s*\((\d+)\)$"
        )
        for title in existing_titles:
            m = pattern.match(title)
            if m:
                used_numbers.add(int(m.group(1)))

        # Find the lowest unused number ≥ 2.
        n = 2
        while n in used_numbers:
            n += 1

        return f"{base_title} ({n})"
