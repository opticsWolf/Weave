# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Canvas Menu — Submenu Builders Mixin.
=====================================

:class:`SubmenuBuildersMixin` collects every submenu that can be
appended to a parent ``QMenu`` independently of the routing logic that
decides *when* to build it.  Adding a new submenu (e.g. "Snap mode",
"Rendering quality") is a single-method change in one focused file.

Mixed into :class:`ContextMenuProvider` together with
:class:`CanvasCommandsMixin`.

Required host-class surface
---------------------------
The mixin assumes ``self`` provides everything that
``CanvasCommandsMixin`` exposes — specifically:

* ``self._canvas`` (the QGraphicsScene/Canvas instance)
* ``self._undo_manager`` (used by the header-color handler)
* ``self._dynamic_docks`` / ``self._static_docks``
* ``self.cmd_set_grid_type`` / ``self.cmd_set_trace_style``
* ``self.cmd_add_dynamic_panel`` / ``self.cmd_show_all_dynamic_panels`` /
  ``self.cmd_hide_all_dynamic_panels``
* ``self.cmd_show_all_panels`` / ``self.cmd_hide_all_panels`` /
  ``self.cmd_close_all_panels``

If you ever swap CanvasCommandsMixin out, this mixin is what tells you
the contract.
"""

from functools import partial

from PySide6.QtWidgets import QMenu, QFileDialog
from PySide6.QtGui import QAction

from weave.themes.styles import StyleManager, StyleCategory
from weave.canvas.grid import GridType
from weave.canvas.menu_controllers import _icon

from weave.logger import get_logger
log = get_logger("ContextMenu")


class SubmenuBuildersMixin:
    """Mixin contributing every ``_build_*_submenu`` and the supporting
    handlers (theme apply / load, header-color change) to
    :class:`ContextMenuProvider`."""

    # ==========================================================================
    # GRID TYPE SUBMENU
    # ==========================================================================

    # Human-readable labels for every GridType variant.
    _GRID_TYPE_LABELS = {
        GridType.LINES:        "Lines",
        GridType.DOTS:         "Dots",
        GridType.LINES_ACCENT: "Lines (Accented)",
        GridType.DOTS_ACCENT:  "Dots (Accented)",
        GridType.NONE:         "None",
    }

    def _build_grid_type_submenu(self, parent_menu: QMenu) -> None:
        """
        Append a "Grid Style" submenu to *parent_menu*.

        The currently active GridType is shown with a checkmark.
        Selecting an entry delegates to :meth:`cmd_set_grid_type` so the
        change flows through StyleManager and updates the canvas cache.
        """
        # Read the current grid type directly from the cached canvas property
        # so the checkmark is always accurate even after theme switches.
        canvas_styles = StyleManager.instance().get_all(StyleCategory.CANVAS)
        raw = canvas_styles.get('grid_type', GridType.DOTS)
        try:
            current_type = GridType(raw) if isinstance(raw, int) else raw
        except ValueError:
            current_type = GridType.DOTS

        grid_menu = parent_menu.addMenu("Grid Style")
        if ic := _icon("grid"): grid_menu.setIcon(ic)

        for grid_type, label in self._GRID_TYPE_LABELS.items():
            action = QAction(label, grid_menu)
            action.setCheckable(True)
            action.setChecked(grid_type == current_type)
            # Try a grid-type-specific icon (e.g. "grid_dots", "grid_lines"),
            # fall back to the generic "grid" icon.
            #icon_name = f"grid_{label.lower().replace(' ', '_').replace('(', '').replace(')', '')}"
            #if ic := (_icon(icon_name) or _icon("grid")):
            #    action.setIcon(ic)
            action.triggered.connect(partial(self.cmd_set_grid_type, grid_type))
            grid_menu.addAction(action)

    # ==========================================================================
    # THEME SUBMENU
    # ==========================================================================

    def _build_themes_submenu(self, parent_menu: QMenu) -> None:
        """
        Append a "Themes" submenu to *parent_menu*.

        Theme discovery and initial restore are handled by StyleManager at
        first instantiation, so the list is always fully populated here.
        The currently active theme is shown with a checkmark (✓).
        """
        manager = StyleManager.instance()
        current = manager.current_theme
        available = manager.available_themes

        theme_menu = parent_menu.addMenu("Themes")
        if ic := _icon("brush"): theme_menu.setIcon(ic)

        if not available:
            no_themes = QAction("No themes available", theme_menu)
            no_themes.setEnabled(False)
            theme_menu.addAction(no_themes)
            return

        # Sections as in Lace's theme menu ("Basics", "Basics Neo"), dark
        # to light; themes from plugins or files go last, under "Other".
        from lace.dock_custom_theme import THEME_GROUPS
        sections = []
        placed = set()
        for group in ("Basics", "Basics Neo"):
            names = [n for n in THEME_GROUPS.get(group, ()) if n in available]
            sections.append((group, names))
            placed.update(names)
        sections.append(("Other", [n for n in available if n not in placed]))

        for group, names in sections:
            if not names:
                continue
            theme_menu.addSection(group)
            for name in names:
                # Pretty-print: "mocha_neo" → "Mocha Neo"
                label = name.replace("_", " ").title()
                action = QAction(label, theme_menu)
                action.setCheckable(True)
                action.setChecked(name == current)
                action.triggered.connect(partial(self._on_apply_theme, name))
                theme_menu.addAction(action)

        theme_menu.addSeparator()

        load_action = QAction("Load Theme from File…", theme_menu)
        if ic := _icon("open"): load_action.setIcon(ic)
        load_action.triggered.connect(self._on_load_theme_file)
        theme_menu.addAction(load_action)

    def _on_apply_theme(self, theme_name: str) -> None:
        """
        Apply *theme_name* via the StyleManager.

        StyleManager.apply_theme() handles:
          1. Resetting schemas to defaults and applying overrides.
          2. Notifying all registered subscribers (canvas, minimap, etc.).
          3. Emitting theme_changed, which the Canvas uses to force-refresh
             every managed node, port and trace via NodeManager.

        All we need here is a viewport repaint so new visuals are flushed.
        """
        manager = StyleManager.instance()
        if not manager.apply_theme(theme_name, persist_workspace=True):
            log.warning(f"apply_theme('{theme_name}') returned False – theme may be unknown.")
            return

        # Flush the viewport so new colours appear on screen immediately.
        try:
            for view in self._canvas.views():
                view.viewport().update()
        except Exception:
            pass

    def _on_load_theme_file(self) -> None:
        """Open a file dialog to load a JSON theme, register, and apply it."""
        view = self._canvas.views()[0] if self._canvas.views() else None
        filepath, _ = QFileDialog.getOpenFileName(
            view,
            "Load Theme File",
            "",
            "Theme Files (*.json);;All Files (*)",
        )
        if not filepath:
            return
        manager = StyleManager.instance()
        if manager.load_from_file(filepath, apply=True):
            log.debug(f"Theme loaded and applied from '{filepath}'")
        else:
            log.warning(f"Failed to load theme from '{filepath}'")

    # ==========================================================================
    # TRACE STYLE SUBMENU
    # ==========================================================================

    # Human-readable labels for every supported trace connection type.
    _TRACE_STYLE_LABELS = {
        "bezier":   "Bézier",
        "straight": "Straight",
        "angular":  "Angular",
    }

    def _build_trace_style_submenu(self, parent_menu: QMenu) -> None:
        """
        Append a "Trace Style" submenu to *parent_menu*.

        The currently active connection_type is shown with a checkmark.
        Selecting an entry calls :meth:`cmd_set_trace_style` so the change
        propagates through StyleManager and every live NodeTrace / DragTrace
        rebuilds its path automatically.
        """
        trace_styles = StyleManager.instance().get_all(StyleCategory.TRACE)
        current_type = trace_styles.get("connection_type", "bezier")

        trace_menu = parent_menu.addMenu("Trace Style")
        if ic := _icon("trace"): trace_menu.setIcon(ic)

        for key, label in self._TRACE_STYLE_LABELS.items():
            action = QAction(label, trace_menu)
            action.setCheckable(True)
            action.setChecked(key == current_type)
            # Try "trace_bezier", "trace_straight", "trace_angular",
            # fall back to generic "trace".
            #if ic := (_icon(f"trace_{key}") or _icon("trace")):
            #    action.setIcon(ic)
            action.triggered.connect(partial(self.cmd_set_trace_style, key))
            trace_menu.addAction(action)

    # ==========================================================================
    # STYLES SUBMENU (groups Themes, Grid Style, Trace Style)
    # ==========================================================================

    def _build_styles_submenu(self, parent_menu: QMenu) -> None:
        """
        Append a "Styles" submenu to *parent_menu* that contains the
        Themes, Grid Style, and Trace Style submenus.
        """
        styles_menu = parent_menu.addMenu("Styles")
        if ic := _icon("themes"): styles_menu.setIcon(ic)

        self._build_themes_submenu(styles_menu)
        self._build_grid_type_submenu(styles_menu)
        self._build_trace_style_submenu(styles_menu)

    # ==========================================================================
    # LAYOUTS SUBMENU
    # ==========================================================================

    def _build_layouts_submenu(self, parent_menu: QMenu) -> None:
        """
        Append a "Layouts" submenu to *parent_menu*: everything about the
        dock panels and their arrangement (commands/panels.py,
        commands/layouts.py).

        Contains:
        - Dock Panels ▸        one checkable entry per panel (see
                               :meth:`_build_dock_panels_submenu`)
        - separator
        - Add Inspector
        - Show All Inspectors / Hide All Inspectors
        - separator
        - Show All Panels / Hide All Panels / Close All Panels
        - separator
        - Add Layout…          (disabled once the file holds the most)
        - Replace "<active>"   (disabled without an active layout)
        - Manage Layouts…      (disabled without layouts)
        - separator
        - one checkable entry per layout, the active one checked, with
          its Ctrl+1…9 shortcut shown
        """
        from weave.canvas.commands.layouts import MAX_LAYOUTS

        layouts_menu = parent_menu.addMenu("Layouts")
        if ic := _icon("layout"): layouts_menu.setIcon(ic)

        self._build_dock_panels_submenu(layouts_menu)
        layouts_menu.addSeparator()

        # ── Inspectors ───────────────────────────────────────────────
        add_insp = QAction("Add Inspector", layouts_menu)
        add_insp.triggered.connect(self.cmd_add_dynamic_panel)
        if ic := _icon("eye-plus"): add_insp.setIcon(ic)
        layouts_menu.addAction(add_insp)

        has_inspectors = bool(self._dynamic_docks)

        show_insp = QAction("Show All Inspectors", layouts_menu)
        show_insp.setEnabled(has_inspectors)
        show_insp.triggered.connect(self.cmd_show_all_dynamic_panels)
        if ic := _icon("eye-check"): show_insp.setIcon(ic)
        layouts_menu.addAction(show_insp)

        hide_insp = QAction("Hide All Inspectors", layouts_menu)
        hide_insp.setEnabled(has_inspectors)
        hide_insp.triggered.connect(self.cmd_hide_all_dynamic_panels)
        if ic := _icon("eye-off"): hide_insp.setIcon(ic)
        layouts_menu.addAction(hide_insp)

        layouts_menu.addSeparator()

        # ── Bulk show / hide / close ─────────────────────────────────
        has_any = has_inspectors or bool(self._static_docks)

        show_all = QAction("Show All Panels", layouts_menu)
        show_all.setEnabled(has_any)
        show_all.triggered.connect(self.cmd_show_all_panels)
        if ic := _icon("layout"): show_all.setIcon(ic)
        layouts_menu.addAction(show_all)

        hide_all = QAction("Hide All Panels", layouts_menu)
        hide_all.setEnabled(has_any)
        hide_all.triggered.connect(self.cmd_hide_all_panels)
        if ic := _icon("layout-off"): hide_all.setIcon(ic)
        layouts_menu.addAction(hide_all)

        close_all = QAction("Close All Panels", layouts_menu)
        close_all.setEnabled(has_any)
        close_all.triggered.connect(self.cmd_close_all_panels)
        if ic := _icon("square-x"): close_all.setIcon(ic)
        layouts_menu.addAction(close_all)

        layouts_menu.addSeparator()

        # ── Session layouts ──────────────────────────────────────────
        names = self.layout_names
        active = self.active_layout

        add = QAction("Add Layout…", layouts_menu)
        add.setEnabled(self.can_add_layout())
        if not add.isEnabled():
            add.setToolTip(f"A file holds at most {MAX_LAYOUTS} layouts.")
        add.triggered.connect(self.cmd_add_layout)
        if ic := _icon("plus"): add.setIcon(ic)
        layouts_menu.addAction(add)

        replace = QAction("Replace Current", layouts_menu)
        replace.setEnabled(active is not None)
        if active is not None:
            replace.setText(f"Replace “{active}”")
        replace.triggered.connect(self.cmd_replace_current_layout)
        if ic := _icon("replace"): replace.setIcon(ic)
        layouts_menu.addAction(replace)

        manage = QAction("Manage Layouts…", layouts_menu)
        manage.setEnabled(bool(names))
        manage.triggered.connect(self.cmd_manage_layouts)
        if ic := _icon("settings"): manage.setIcon(ic)
        layouts_menu.addAction(manage)

        if not names:
            return
        layouts_menu.addSeparator()
        for index, name in enumerate(names):
            action = QAction(name, layouts_menu)
            action.setCheckable(True)
            action.setChecked(name == active)
            action.setShortcut(f"Ctrl+{index + 1}")
            action.triggered.connect(partial(self.cmd_apply_layout, name))
            layouts_menu.addAction(action)

    def _build_dock_panels_submenu(self, parent_menu: QMenu) -> None:
        """
        Append a "Dock Panels" submenu: one checkable entry per dock
        panel, checked while it shows.  Unchecking hides the panel
        without closing it (a mirror keeps its node); checking shows it
        again.

        Inspectors and node mirrors come first, then -- under their own
        separator -- the host's docks (the log pane, anything an embedder
        adds).  Those are the way back to a host dock that was closed:
        nothing else in the UI re-opens one.  The canvas's own dock is
        never listed (closing it would take this menu with it).
        """
        docks_menu = parent_menu.addMenu("Dock Panels")
        if ic := _icon("layout-2"): docks_menu.setIcon(ic)

        groups = [self.node_dock_panels(), self.host_docks()]
        groups = [group for group in groups if group]
        docks_menu.setEnabled(bool(groups))
        for i, group in enumerate(groups):
            if i:
                docks_menu.addSeparator()
            for dock in group:
                act = QAction(dock.windowTitle(), docks_menu)
                act.setCheckable(True)
                act.setChecked(not dock.is_closed())
                act.toggled.connect(
                    lambda checked, d=dock: self.cmd_set_dock_panel_visible(d, checked)
                )
                # No icon: a checkable QAction renders its check mark in
                # the icon column, and an icon there replaces it.
                docks_menu.addAction(act)

    # ==========================================================================
    # HEADER COLOR HANDLER
    # ==========================================================================

    def _on_change_header_color_by_index(self, targets, palette_index: int) -> None:
        """
        Set the header colour of *targets* via a palette index.

        Using the index-based API (``set_header_color_by_index``) rather than
        an absolute QColor ensures that:
        1. The index is persisted in the node's serialized state, so the
           colour survives save/load correctly.
        2. When the active theme changes, ``_reapply_header_color_from_index``
           maps the index to the equivalent colour in the new palette.
        3. Duplicating a node copies the index, so the clone gets the
           correct palette colour — not the raw QColor from the old theme.
        """
        from weave.canvas.undo_commands import NodePropertyCommand, get_node_uid
        changes = []
        for node in targets:
            uid = get_node_uid(node)
            old_idx = getattr(node, '_header_color_index', None)
            changes.append((uid, old_idx, palette_index))
            if hasattr(node, 'set_header_color_by_index'):
                node.set_header_color_by_index(palette_index)
        if changes:
            self._undo_manager.push(NodePropertyCommand(
                changes, 'set_header_color_by_index', 'Change header color',
            ))
