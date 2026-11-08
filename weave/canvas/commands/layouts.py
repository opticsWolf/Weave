# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

LayoutCommandsMixin
-------------------
Session layouts (``docs/NODE_GROUPS_PLAN.md`` §9): up to nine named panel
layouts kept in the graph file.

A layout is a snapshot of :meth:`PanelCommandsMixin.get_panel_state`: the
open mirrors and inspectors (pinned, hidden, group pane sizes) and the
Lace dock layout, which arranges the host's docks too.  The panel set is
stored with the dock layout because Lace re-attaches docks by objectName
and closes the ones its layout does not mention.

* Applying a layout closes every panel and reopens the layout's.  It is
  chrome, like the viewport: not undoable, and it does not dirty the
  document.  The applied layout is the *active* one; the next save
  records it, and a load applies it in place of the save-time panels.
* Adding, replacing, renaming, duplicating, reordering and removing
  layouts change the file's content: each is one undoable step.

File format: the ``"panels"`` section gains ``"layouts"`` (a list of
``{"name": ..., "panels": <panel state>}``) and ``"active_layout"``.
"""

from __future__ import annotations

import copy
from typing import Any, Dict, List, Optional, Tuple

from weave.canvas.commands.base import CommandsBase, log
from weave.canvas.undo_commands import UndoCommand, build_node_index

#: The most layouts a file holds; one per Ctrl+1…9.
MAX_LAYOUTS = 9

#: ``[{"name": str, "panels": <panel state>}]``
LayoutList = List[Dict[str, Any]]


class LayoutListCommand(UndoCommand):
    """The file's layout list changed (added, replaced, renamed, …)."""

    affects_dataflow = False

    def __init__(self, before: Tuple[LayoutList, Optional[str]],
                 after: Tuple[LayoutList, Optional[str]], description: str) -> None:
        super().__init__()
        self._before = copy.deepcopy(before)
        self._after = copy.deepcopy(after)
        self._description = description

    @property
    def description(self) -> str:
        return self._description

    def undo(self, canvas) -> None:
        self._set(canvas, self._before)

    def redo(self, canvas) -> None:
        self._set(canvas, self._after)

    @staticmethod
    def _set(canvas, state: Tuple[LayoutList, Optional[str]]) -> None:
        provider = getattr(canvas, "_context_menu_provider", None)
        if provider is not None:
            layouts, active = copy.deepcopy(state)
            provider._set_layout_list(layouts, active)


class LayoutCommandsMixin(CommandsBase):
    """Session layouts: save, apply and manage named panel layouts."""

    def _init_layout_commands(self) -> None:
        """Initialise the layout list.  Called by ``_init_commands``."""
        self._layouts: LayoutList = []
        self._active_layout: Optional[str] = None

    # ── Reading ──────────────────────────────────────────────────────────

    @property
    def layout_names(self) -> List[str]:
        """The saved layouts' names, in order (Ctrl+1 is the first)."""
        return [entry["name"] for entry in self._layouts]

    @property
    def active_layout(self) -> Optional[str]:
        """The layout last applied, added or replaced, or ``None``."""
        return self._active_layout

    def can_add_layout(self) -> bool:
        return len(self._layouts) < MAX_LAYOUTS

    def layout_name_problem(self, name: str, *, ignore: Optional[str] = None) -> Optional[str]:
        """Why *name* can't name a new layout, or ``None``."""
        name = name.strip()
        if not name:
            return "A layout needs a name."
        if name != ignore and name in self.layout_names:
            return f"There is already a layout named “{name}”."
        return None

    def _find_layout(self, name: str) -> Optional[Dict[str, Any]]:
        return next((e for e in self._layouts if e["name"] == name), None)

    # ── Menu verbs ───────────────────────────────────────────────────────

    def cmd_add_layout(self) -> None:
        """Ask for a name and save the current panels as a new layout."""
        if not self.can_add_layout():
            return
        from lace import dialogs
        parent = self._get_main_window()
        name = self._unused_layout_name("Layout")
        while True:
            name, ok = dialogs.get_text(parent, "Add Layout", "Layout name:", text=name)
            if not ok:
                return
            problem = self.layout_name_problem(name)
            if problem is None:
                break
            dialogs.warning(parent, "Add Layout", problem)
        self.add_layout(name)

    def cmd_replace_current_layout(self) -> None:
        """Save the current panels over the active layout."""
        if self._active_layout is not None:
            self.replace_layout(self._active_layout)

    def cmd_manage_layouts(self) -> None:
        """Rename, duplicate, reorder or remove layouts in a dialog."""
        from weave.canvas.layouts_dialog import ManageLayoutsDialog
        dialog = ManageLayoutsDialog(self.layout_names, self._active_layout,
                                     MAX_LAYOUTS, self._get_main_window())
        if dialog.exec():
            self.edit_layouts(dialog.result_entries())

    def cmd_apply_layout(self, name: str) -> None:
        self.apply_layout(name)

    def cmd_apply_layout_by_index(self, index: int) -> None:
        """Apply the layout at *index* (Ctrl+1 is 0); none there, nothing."""
        if 0 <= index < len(self._layouts):
            self.apply_layout(self._layouts[index]["name"])

    # ── The model ────────────────────────────────────────────────────────

    def add_layout(self, name: str) -> bool:
        """Save the current panels as layout *name*; it becomes active."""
        name = name.strip()
        if not self.can_add_layout() or self.layout_name_problem(name):
            return False
        layouts = copy.deepcopy(self._layouts)
        layouts.append({"name": name, "panels": self.get_panel_state(with_layout=True)})
        self._commit_layouts(layouts, name, f"Add layout “{name}”")
        return True

    def replace_layout(self, name: str) -> bool:
        """Save the current panels over layout *name*; it becomes active."""
        if self._find_layout(name) is None:
            return False
        layouts = copy.deepcopy(self._layouts)
        for entry in layouts:
            if entry["name"] == name:
                entry["panels"] = self.get_panel_state(with_layout=True)
        self._commit_layouts(layouts, name, f"Replace layout “{name}”")
        return True

    def apply_layout(self, name: str) -> bool:
        """Close every panel and open layout *name*'s, where they were.

        Panels whose node or group is gone are skipped.  Not undoable,
        and the document stays clean: a layout is chrome.
        """
        entry = self._find_layout(name)
        if entry is None:
            return False
        self.cmd_close_all_panels()
        self.restore_panel_state(copy.deepcopy(entry["panels"]),
                                 build_node_index(self._canvas), place_always=True)
        self._active_layout = name
        log.info(f"Applied layout “{name}”.")
        return True

    def edit_layouts(self, entries: List[Tuple[str, int, bool]]) -> None:
        """Apply the manage dialog's result as one undoable step.

        *entries* is the new list, in order: ``(name, source, is_copy)``
        where *source* is the index of the layout whose panels it keeps
        (a duplicate copies its original's).  The active layout follows
        its original entry, renamed or moved; removed, there is none.
        """
        old = self._layouts
        layouts: LayoutList = []
        active: Optional[str] = None
        active_index = next((i for i, e in enumerate(old)
                             if e["name"] == self._active_layout), None)
        seen = set()
        for name, source, is_copy in entries[:MAX_LAYOUTS]:
            name = name.strip()
            if not 0 <= source < len(old) or not name or name in seen:
                continue
            seen.add(name)
            layouts.append({"name": name, "panels": copy.deepcopy(old[source]["panels"])})
            if source == active_index and not is_copy:
                active = name
        self._commit_layouts(layouts, active, "Edit layouts")

    def _commit_layouts(self, layouts: LayoutList, active: Optional[str],
                        description: str) -> None:
        before = (copy.deepcopy(self._layouts), self._active_layout)
        if (layouts, active) == before:
            return
        self._set_layout_list(layouts, active)
        self._undo_manager.push(LayoutListCommand(before, (layouts, active), description))

    def _set_layout_list(self, layouts: LayoutList, active: Optional[str]) -> None:
        self._layouts = layouts
        self._active_layout = active if self._find_layout(active or "") else None

    def _unused_layout_name(self, stem: str) -> str:
        names = set(self.layout_names)
        n = len(self._layouts) + 1
        while f"{stem} {n}" in names:
            n += 1
        return f"{stem} {n}"

    # ── The file ─────────────────────────────────────────────────────────

    def get_layout_state(self) -> Dict[str, Any]:
        """The ``"panels"`` section's layout keys; empty without layouts."""
        if not self._layouts:
            return {}
        return {"layouts": copy.deepcopy(self._layouts),
                "active_layout": self._active_layout}

    def restore_document_panels(self, panels: Optional[Dict[str, Any]],
                                uuid_map: Dict[str, Any]) -> None:
        """Take a loaded file's layouts and open its panels.

        With an active layout, that layout's panels are opened; otherwise
        the panels as they were at save time.  A file without layouts
        clears the previous document's.
        """
        panels = panels if isinstance(panels, dict) else {}
        layouts = _read_layouts(panels.get("layouts"))
        active = panels.get("active_layout")
        self._set_layout_list(layouts, active if isinstance(active, str) else None)
        entry = self._find_layout(self._active_layout or "")
        if entry is not None:
            self.restore_panel_state(copy.deepcopy(entry["panels"]), uuid_map,
                                     place_always=True)
        elif panels:
            self.restore_panel_state(panels, uuid_map)

    def _clear_layouts(self) -> None:
        """A new or cleared document has no layouts."""
        self._set_layout_list([], None)


def _read_layouts(raw: Any) -> LayoutList:
    """A file's layout list, keeping the well-formed entries: unique,
    non-empty names, at most :data:`MAX_LAYOUTS`."""
    layouts: LayoutList = []
    if not isinstance(raw, list):
        return layouts
    seen = set()
    for entry in raw:
        if not isinstance(entry, dict):
            continue
        name, state = entry.get("name"), entry.get("panels")
        if not isinstance(name, str) or not name.strip() or name in seen:
            log.warning(f"Skipping a saved layout with a bad or repeated name: {name!r}")
            continue
        if not isinstance(state, dict):
            log.warning(f"Skipping saved layout {name!r}: no panel state")
            continue
        seen.add(name)
        layouts.append({"name": name, "panels": state})
        if len(layouts) == MAX_LAYOUTS:
            break
    return layouts
