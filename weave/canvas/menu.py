# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Canvas Menu — public surface (routing only).
============================================

This module is the public entry point for the canvas context-menu
system.  External code imports ``ContextMenuProvider`` from here, the
same as before the refactor.

The class is composed of three parts:

* This file       — routing logic: ``create_menu``,
                    ``show_compatible_node_menu``, ``_build_node_actions``,
                    ``_build_registry_actions``, and the ``Browse Nodes``
                    tree population.
* :mod:`canvas_menu_submenus` — :class:`SubmenuBuildersMixin` providing
                    every ``_build_*_submenu`` method.
* :mod:`canvas_menu_controllers` — icon helpers, search controllers,
                    port-signature cache, compatible-node finder.

Dependency arrow is one-way:
    canvas_menu  →  canvas_menu_submenus  →  canvas_menu_controllers
"""

from functools import partial
from typing import Optional, TYPE_CHECKING

from PySide6.QtWidgets import QMenu, QGraphicsItem
from PySide6.QtCore import QPointF
from PySide6.QtGui import QAction, QPixmap, QIcon

from weave.themes.styles import StyleManager, StyleCategory
from weave.canvas.commands import CanvasCommandsMixin, HAS_NODE_COMPONENTS, HAS_SERIALIZER
from weave.node.trace import NodeTrace, DragTrace

from weave.canvas.menu_controllers import (
    _icon,
    _get_node_icon_provider,
    SearchMenuController,
    CompatibleNodeMenuController,
    _port_sig_cache,
    _find_compatible_classes,
    HAS_REGISTRY,
    NODE_REGISTRY,
)
from weave.canvas.menu_submenus import SubmenuBuildersMixin

if TYPE_CHECKING:
    from weave.canvas.core import Canvas
from weave.canvas.states.utils import ItemResolver
from weave.widgetcore.menus import build_for as build_widget_menu

from weave.logger import get_logger
log = get_logger("ContextMenu")


#: Entries plugins add to a node's right-click menu, by key. Each builder is
#: called as ``builder(menu, nodes, canvas)`` with the node(s) the menu acts
#: on, and adds what it likes. Keyed so a plugin that is reloaded replaces
#: its entry instead of adding a second one.
_NODE_MENU_EXTENSIONS: dict = {}


def register_node_menu_extension(key: str, builder) -> None:
    """Add (or replace) a plugin's entry in the node right-click menu."""
    _NODE_MENU_EXTENSIONS[str(key)] = builder


def unregister_node_menu_extension(key: str) -> None:
    _NODE_MENU_EXTENSIONS.pop(str(key), None)


class ContextMenuProvider(SubmenuBuildersMixin, CanvasCommandsMixin):
    """
    Provides context menu functionality for the canvas.

    Two modes:
    1. Node Actions: When clicking on a node (duplicate, delete, etc.)
    2. Node Registry: When clicking on background (spawn new nodes)

    All canvas commands are provided by :class:`CanvasCommandsMixin`.
    File operations (Save, Save As, Load) are backed by
    :class:`GraphSerializer` via the mixin.

    Submenu construction (Themes, Grid, Trace, Styles, Panels, header
    colour) is provided by :class:`SubmenuBuildersMixin`.  See its
    docstring for the host-class contract.
    """

    def __init__(self, canvas: 'Canvas'):
        """
        Initialize the context menu provider.

        Args:
            canvas: The Canvas instance this provider serves.
        """
        self._init_commands(canvas)

    # ==========================================================================
    # ROUTING
    # ==========================================================================

    def create_menu(self, scene_pos: QPointF, target_item: Optional[QGraphicsItem] = None) -> Optional[QMenu]:
        """
        Creates and returns the appropriate context menu.

        Args:
            scene_pos: The position in scene coordinates where the menu was requested.
            target_item: The item that was clicked, or None if background was clicked.

        Returns:
            QMenu instance ready to be shown, or None if no menu should be shown.
        """
        # 1. Intercept for interactive widget menus first
        node = ItemResolver.resolve_node_at(self._canvas, scene_pos)
        if node is not None:
            core = getattr(node, "_widget_core", None)
            if core is not None and hasattr(core, "get_binding_at"):
                binding = core.get_binding_at(scene_pos)
                if binding is not None:
                    # Some view-like widgets raise their own context menu from
                    # a native gesture signal (e.g. a pyqtgraph plot shows the
                    # widget menu from scene().sigMouseClicked so RMB-drag
                    # zooming doesn't fire a menu). They opt out of the
                    # scene-level path so the OS context-menu event doesn't
                    # produce a second menu.
                    if getattr(binding.widget, "handles_own_context_menu", False):
                        return None
                    return build_widget_menu(binding.widget, binding, self._canvas)

        # 2. Get the view for proper menu parenting
        view = self._canvas.views()[0] if self._canvas.views() else None

        # 3. Create standard menu with proper parent
        menu = QMenu(parent=view)

        # Determine what kind of menu to build
        if target_item:
            self._build_node_actions(menu, target_item)
        else:
            self._build_registry_actions(menu, scene_pos)

        return menu if menu.actions() else None

    def show_compatible_node_menu(
        self, source_port, scene_pos: QPointF, screen_pos,
    ) -> None:
        """Show a menu of node types compatible with *source_port*.

        Called when a connection drag is released on empty canvas.
        The menu is pre-filtered to nodes whose ports are type-compatible
        with the drag source, and includes a search bar for narrowing.
        Selecting an entry spawns the node and auto-connects.

        Args:
            source_port: The port the drag originated from.
            scene_pos:   Drop position in scene coordinates (spawn target).
            screen_pos:  Drop position in screen coordinates (menu anchor).
        """
        # 1. Build / refresh the port signature cache
        signatures = _port_sig_cache.get_all()
        if not signatures:
            return

        # 2. Filter to compatible classes
        compatible = _find_compatible_classes(source_port, signatures)
        if not compatible:
            return

        # 3. Build menu
        view = self._canvas.views()[0] if self._canvas.views() else None
        menu = QMenu(parent=view)

        self._compat_controller = CompatibleNodeMenuController(
            canvas=self._canvas,
            source_port=source_port,
            scene_pos=scene_pos,
            menu=menu,
            compatible=compatible,
        )

        # 4. Show (blocks until dismissed)
        menu.exec(screen_pos)

    # ==========================================================================
    # NODE ACTIONS  (right-click on a node)
    # ==========================================================================

    def _build_node_actions(self, menu: QMenu, target_item: QGraphicsItem) -> None:
        """
        Builds node-specific action menu with multi-selection awareness.

        Args:
            menu: The QMenu to populate.
            target_item: The node/item that was clicked.
        """
        # Find root node for target
        root_node = target_item
        while root_node and root_node.parentItem():
            root_node = root_node.parentItem()

        # Check if this is part of a multi-selection
        selected_items = self._canvas.selectedItems()
        selected_nodes = [
            item for item in selected_items
            if (item.flags() & QGraphicsItem.GraphicsItemFlag.ItemIsMovable)
            and not (HAS_NODE_COMPONENTS and isinstance(item, (NodeTrace, DragTrace)))
        ]

        is_multi_selection = root_node in selected_nodes and len(selected_nodes) > 1
        node_count = len(selected_nodes) if is_multi_selection else 1

        # Action: Duplicate Node(s)
        dup_text = f"Duplicate {node_count} Nodes" if is_multi_selection else "Duplicate Node"
        duplicate_action = QAction(dup_text, menu)
        duplicate_action.setShortcut("Ctrl+D")
        duplicate_action.triggered.connect(lambda: self.cmd_duplicate(target_item))
        if ic := _icon("duplicate"): duplicate_action.setIcon(ic)
        menu.addAction(duplicate_action)

        # Action: Delete Node(s)
        del_text = f"Delete {node_count} Nodes" if is_multi_selection else "Delete Node"
        delete_action = QAction(del_text, menu)
        delete_action.setShortcut("Delete")
        delete_action.triggered.connect(lambda: self.cmd_delete(target_item))
        if ic := _icon("square-minus"): delete_action.setIcon(ic)
        menu.addAction(delete_action)

        # Action: Group / Ungroup (docs/NODE_GROUPS_PLAN.md §2.1, §2.5)
        from weave.group.node import is_group_node
        root_is_group = is_group_node(root_node)
        if root_is_group:
            configure_action = QAction("Configure Group…", menu)
            configure_action.triggered.connect(lambda: self.cmd_configure_group(root_node))
            if ic := _icon("adjustments"): configure_action.setIcon(ic)
            menu.addAction(configure_action)
            ungroup_action = QAction("Ungroup", menu)
            ungroup_action.setShortcut("Ctrl+Shift+G")
            ungroup_action.triggered.connect(lambda: self.cmd_ungroup(root_node))
            if ic := _icon("stack-pop"): ungroup_action.setIcon(ic)
            menu.addAction(ungroup_action)
        elif is_multi_selection and self.can_group_selected():
            group_action = QAction(f"Group {node_count} Nodes", menu)
            group_action.setShortcut("Ctrl+G")
            group_action.triggered.connect(self.cmd_group_selected)
            if ic := _icon("stack-2"): group_action.setIcon(ic)
            menu.addAction(group_action)

        menu.addSeparator()

        # Action: Undo
        undo_action = QAction("Undo", menu)
        undo_action.setShortcut("Ctrl+Z")
        undo_action.setEnabled(self.can_undo)
        undo_action.triggered.connect(self.cmd_undo)
        if ic := _icon("undo"): undo_action.setIcon(ic)
        menu.addAction(undo_action)

        # Action: Redo
        redo_action = QAction("Redo", menu)
        redo_action.setShortcut("Ctrl+Shift+Z")
        redo_action.setEnabled(self.can_redo)
        redo_action.triggered.connect(self.cmd_redo)
        if ic := _icon("redo"): redo_action.setIcon(ic)
        menu.addAction(redo_action)

        menu.addSeparator()

        # Action: Add Inspector (creates a new dynamic dock)
        # A group shows as a group panel (NodePanel's group view).
        if not is_multi_selection:
            add_insp = QAction("Add Inspector", menu)
            add_insp.triggered.connect(self.cmd_add_dynamic_panel)
            if ic := _icon("eye-plus"): add_insp.setIcon(ic)
            menu.addAction(add_insp)

        # Action: Mirror to Panel (static dock)
        if not is_multi_selection:
            if self.has_static_panel(root_node):
                remove_panel = QAction("Remove Panel", menu)
                remove_panel.triggered.connect(
                    lambda: self.cmd_remove_static_panel(root_node)
                )
                if ic := _icon("remove-mirror"): remove_panel.setIcon(ic)
                menu.addAction(remove_panel)
            else:
                mirror_action = QAction("Mirror to Panel", menu)
                mirror_action.triggered.connect(
                    lambda: self.cmd_mirror_node(root_node)
                )
                if ic := _icon("add-mirror"): mirror_action.setIcon(ic)
                menu.addAction(mirror_action)

        menu.addSeparator()

        # Action: Clear Canvas (only for single node selection or no selection)
        clear_canvas_action = QAction("Clear Canvas", menu)
        clear_canvas_action.setShortcut("Ctrl+Shift+C")  # Using Ctrl+Shift+C to avoid conflicts
        clear_canvas_action.triggered.connect(self.cmd_clear_canvas)
        if ic := _icon("eraser"): clear_canvas_action.setIcon(ic)
        menu.addAction(clear_canvas_action)

        menu.addSeparator()

        # --- New Section: Header Color Sub-menu ---
        # Retrieve the palette list from StyleManager
        node_styles = StyleManager.instance().get_all(StyleCategory.NODE)
        palette = node_styles.get('header_color_palette', [])

        if palette:
            # Determine which nodes are targets for color change
            targets = selected_nodes if is_multi_selection else [root_node]

            color_menu = menu.addMenu("Set Header Color")
            if ic := _icon("palette"): color_menu.setIcon(ic)
            for i, color in enumerate(palette):
                # Generate action with a color swatch icon
                action = QAction(f"Color {i + 1}", color_menu)

                pix = QPixmap(16, 16)
                pix.fill(color)
                action.setIcon(QIcon(pix))

                # Use partial to pass the target nodes and palette INDEX.
                # This ensures _header_color_index is stored on each node,
                # which enables correct theme switching (colors map to the
                # equivalent palette slot in the new theme) and correct
                # serialization (the index is saved/restored, not a raw colour).
                action.triggered.connect(
                    partial(self._on_change_header_color_by_index, targets, i)
                )
                color_menu.addAction(action)

            menu.addSeparator()

        # --- Plugin entries (register_node_menu_extension) ---
        if _NODE_MENU_EXTENSIONS:
            targets = selected_nodes if is_multi_selection else [root_node]
            for key, builder in list(_NODE_MENU_EXTENSIONS.items()):
                try:
                    builder(menu, targets, self._canvas)
                except Exception as exc:  # noqa: BLE001 - a plugin's bug is not the menu's
                    log.warning(f"Node menu entry '{key}' failed: {exc}")
            menu.addSeparator()

        # Action: Select All
        select_all_action = QAction("Select All", menu)
        select_all_action.setShortcut("Ctrl+A")
        select_all_action.triggered.connect(self.cmd_select_all)
        if ic := _icon("click"): select_all_action.setIcon(ic)
        menu.addAction(select_all_action)

        # Action: Bring to Front
        front_action = QAction("Bring to Front", menu)
        front_action.triggered.connect(lambda: self.cmd_bring_to_front(target_item))
        if ic := _icon("arrow-move-up"): front_action.setIcon(ic)
        menu.addAction(front_action)

        menu.addSeparator()

        # --- Styles submenu (Themes, Grid Style, Trace Style) ---
        self._build_styles_submenu(menu)

    # ==========================================================================
    # REGISTRY ACTIONS  (right-click on background)
    # ==========================================================================

    def _build_registry_actions(self, menu: QMenu, scene_pos: QPointF) -> None:
        """
        Builds the node creation menu from the registry.

        Args:
            menu: The QMenu to populate.
            scene_pos: Where the new node should be spawned.
        """
        # --- File Operations ---
        if HAS_SERIALIZER:
            file_menu = menu.addMenu("File")
            if ic := _icon("file"): file_menu.setIcon(ic)

            # New command
            new_action = QAction("New", file_menu)
            new_action.setShortcut("Ctrl+N")
            new_action.triggered.connect(self._on_new)
            if ic := _icon("file-new"): new_action.setIcon(ic)
            file_menu.addAction(new_action)

            save_action = QAction("Save", file_menu)
            save_action.setShortcut("Ctrl+S")
            save_action.triggered.connect(self._on_save)
            if ic := _icon("file-save"): save_action.setIcon(ic)
            file_menu.addAction(save_action)

            save_as_action = QAction("Save As...", file_menu)
            save_as_action.setShortcut("Ctrl+Shift+S")
            save_as_action.triggered.connect(self._on_save_as)
            if ic := _icon("file-save_as"): save_as_action.setIcon(ic)
            file_menu.addAction(save_as_action)

            # Add recent files submenu
            if self._file_history:
                recent_files_menu = file_menu.addMenu("Recent Files")
                if ic := _icon("history"): recent_files_menu.setIcon(ic)
                for i, filepath in enumerate(self._file_history):
                    action = QAction(filepath, recent_files_menu)
                    action.triggered.connect(partial(self._on_load_recent_file, filepath))
                    # Add keyboard shortcut (Alt+1 through Alt+0)
                    if i < 9:
                        action.setShortcut(f"Alt+{i + 1}")
                    recent_files_menu.addAction(action)
                file_menu.addSeparator()

            load_action = QAction("Open...", file_menu)
            load_action.setShortcut("Ctrl+O")
            load_action.triggered.connect(self._on_load)
            if ic := _icon("open"): load_action.setIcon(ic)
            file_menu.addAction(load_action)

            menu.addSeparator()

        # Action: Select All (available even when clicking background)
        select_all_action = QAction("Select All", menu)
        select_all_action.setShortcut("Ctrl+A")
        select_all_action.triggered.connect(self._on_select_all)
        if ic := _icon("click"): select_all_action.setIcon(ic)
        menu.addAction(select_all_action)

        # Action: Clear Canvas
        clear_canvas_action = QAction("Clear Canvas", menu)
        clear_canvas_action.setShortcut("Ctrl+Shift+C")
        clear_canvas_action.triggered.connect(self._on_clear_canvas_triggered)
        if ic := _icon("eraser"): clear_canvas_action.setIcon(ic)
        menu.addAction(clear_canvas_action)

        menu.addSeparator()

        # Action: Undo
        undo_action = QAction("Undo", menu)
        undo_action.setShortcut("Ctrl+Z")
        undo_action.setEnabled(self.can_undo)
        undo_action.triggered.connect(self.cmd_undo)
        if ic := _icon("undo"): undo_action.setIcon(ic)
        menu.addAction(undo_action)

        # Action: Redo
        redo_action = QAction("Redo", menu)
        redo_action.setShortcut("Ctrl+Shift+Z")
        redo_action.setEnabled(self.can_redo)
        redo_action.triggered.connect(self.cmd_redo)
        if ic := _icon("redo"): redo_action.setIcon(ic)
        menu.addAction(redo_action)

        menu.addSeparator()

        # --- Layouts submenu: dock panels and their arrangement ---
        self._build_layouts_submenu(menu)

        menu.addSeparator()

        if not HAS_REGISTRY or NODE_REGISTRY is None:
            no_reg = QAction("Node Registry Unavailable", menu)
            no_reg.setEnabled(False)
            menu.addAction(no_reg)
            return

        # --- Styles submenu (Themes, Grid Style, Trace Style) ---
        self._build_styles_submenu(menu)

        menu.addSeparator()

        # --- Plugins: the way in to hot load (HOT_RELOAD_PLAN §3.6) ---
        plugins_action = QAction("Plugins...", menu)
        plugins_action.triggered.connect(self.cmd_manage_plugins)
        if ic := _icon("matrix"): plugins_action.setIcon(ic)
        menu.addAction(plugins_action)

        # --- Browse Nodes submenu (always present) ---
        tree = NODE_REGISTRY.get_tree()
        if tree and isinstance(tree, dict):
            browse_menu = menu.addMenu("Browse Nodes")
            if ic := _icon("list-tree"): browse_menu.setIcon(ic)
            self._populate_browse_menu(browse_menu, tree, scene_pos)

        menu.addSeparator()

        # --- Search: injected as plain actions into the menu ---
        # The SearchMenuController adds a QWidgetAction (the search bar) and
        # will dynamically insert/remove regular QActions for results below it.
        # We pass insert_before=None so results appear at the bottom of the menu.
        self._search_controller = SearchMenuController(
            canvas=self._canvas,
            scene_pos=scene_pos,
            menu=menu,
            insert_before=None,
        )

    # ==========================================================================
    # BROWSE-NODES TREE POPULATION
    # ==========================================================================

    def _populate_browse_menu(self, browse_menu: QMenu, tree: dict, scene_pos: QPointF) -> None:
        """Build the hierarchical Browse Nodes submenu."""
        node_icons = _get_node_icon_provider()

        for category, sub_dict in sorted(tree.items()):
            if not isinstance(sub_dict, dict) or not sub_dict:
                continue

            valid_sub_cats = {}
            for sub_cat, node_classes in sub_dict.items():
                if not node_classes:
                    continue
                valid_nodes = [c for c in node_classes if c is not None]
                if valid_nodes:
                    valid_sub_cats[sub_cat] = valid_nodes

            if not valid_sub_cats:
                continue

            cat_menu = browse_menu.addMenu(str(category))

            # Category icon — scan every node in the category looking for one
            # that provides a node_class_icon.  Only fall back to a plain
            # node_icon when *no* node in the entire category defines one,
            # so a single node returning None never silently hides a proper
            # class icon set on another node in the same group.
            if node_icons:
                all_cat_nodes = [n for nodes in valid_sub_cats.values() for n in nodes]
                cat_ic = next(
                    (ic for n in all_cat_nodes if (ic := node_icons.for_menu_class(n))),
                    None,
                ) or next(
                    (ic for n in all_cat_nodes if (ic := node_icons.for_menu(n))),
                    None,
                )
                if cat_ic:
                    cat_menu.setIcon(cat_ic)

            # Nodes with None subcategory go directly in the category menu
            direct_nodes = valid_sub_cats.get(None, [])
            if direct_nodes:
                for node_cls in sorted(direct_nodes, key=lambda c: self._get_node_display_name(c)):
                    action_name = self._get_node_display_name(node_cls)
                    action = cat_menu.addAction(action_name)
                    if node_icons:
                        if ic := node_icons.for_menu(node_cls):
                            action.setIcon(ic)
                    action.triggered.connect(
                        partial(self._canvas.spawn_node, node_cls, scene_pos)
                    )
                if any(k is not None for k in valid_sub_cats.keys()):
                    cat_menu.addSeparator()

            for sub_cat, valid_nodes in sorted(
                ((k, v) for k, v in valid_sub_cats.items() if k is not None),
                key=lambda x: str(x[0])
            ):
                sub_menu = cat_menu.addMenu(str(sub_cat))

                # Subcategory icon — scan every node in the subcategory for a
                # node_subclass_icon first, then node_class_icon, and only fall
                # back to a plain node_icon when none of the nodes in the group
                # define a dedicated class or subclass icon.
                if node_icons and valid_nodes:
                    sub_ic = (
                        next(
                            (ic for n in valid_nodes if (ic := node_icons.for_menu_subclass(n))),
                            None,
                        )
                        or next(
                            (ic for n in valid_nodes if (ic := node_icons.for_menu_class(n))),
                            None,
                        )
                        or next(
                            (ic for n in valid_nodes if (ic := node_icons.for_menu(n))),
                            None,
                        )
                    )
                    if sub_ic:
                        sub_menu.setIcon(sub_ic)

                for node_cls in sorted(valid_nodes, key=lambda c: self._get_node_display_name(c)):
                    action_name = self._get_node_display_name(node_cls)
                    action = sub_menu.addAction(action_name)
                    if node_icons:
                        if ic := node_icons.for_menu(node_cls):
                            action.setIcon(ic)
                    action.triggered.connect(
                        partial(self._canvas.spawn_node, node_cls, scene_pos)
                    )

    def _get_node_display_name(self, node_cls) -> str:
        """
        Extracts a display name for a node class.
        Delegates to the registry for centralized resolution.
        """
        if HAS_REGISTRY and NODE_REGISTRY is not None:
            return NODE_REGISTRY.get_node_display_name(node_cls)
        return getattr(node_cls, 'node_name', None) or getattr(node_cls, '__name__', 'Unknown Node')

    # ==========================================================================
    # ACTION HANDLERS
    # All command logic lives in CanvasCommandsMixin.  The _on_* aliases
    # defined there delegate to cmd_* so existing signal connections continue
    # to work without modification.
    # ==========================================================================
