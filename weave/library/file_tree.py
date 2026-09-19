# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: LGPL-3.0-only

Checkable folder tree with per-path access modes.

Every path carries one of three access modes, cycled by clicking its
tri-state checkbox:

    unchecked          blocked      (invisible to consumers)
    partially checked  read         (read-only access)
    checked            read_write   (full access)

The node emits a ``file_permissions`` structure that keeps the hierarchy
intact: ``{"root": <first_root>, "roots": [...], "entries": [{"path",
"mode"}, ...]}`` with blocked paths simply absent.

Roots come either from the built-in picker (dropdown remembering the
last twelve folders) or from an upstream ``dirpath_list`` (e.g. the
Folder List node / the Silk ToolBox ``root_paths`` output) — in that
case the local picker is disabled. With multiple roots a switcher combo
selects which root the tree currently browses; selections accumulate
across all roots.
"""

from typing import Any, Dict, List, ClassVar, Optional
from pathlib import Path
from PySide6.QtCore import Qt, Signal, QObject, QModelIndex
from PySide6.QtGui import QAction
from PySide6.QtWidgets import (
    QLabel, QMenu, QTreeView, QVBoxLayout, QFileSystemModel,
    QApplication,
)

# Weave Framework Imports
from weave.node.port_registry import coerce_path_list
from weave.node.base import VerticalSizePolicy
from weave.node.threaded import ThreadedNode
from weave.node.port_registry import PortRegistry
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import debounced

# Widgets and Contracts
from weave.widgets.composite_value import CompositeValueWidget
from weave.widgets.path_history_picker import PathHistoryPicker  # noqa: F401 — re-export
from weave.panel.mirror_contracts import MirrorContract

# Menu Registration Imports
from weave.widgetcore import menus as widget_menus


# ==========================================
# 0. Port types
# ==========================================
# Guarded: the silk plugin registers identical types; whichever loads
# first wins and both remain compatible.
if "file_permissions" not in PortRegistry._by_name:
    PortRegistry.register(
        name="file_permissions",
        python_type=dict,
        color_index=214,
        type_id=None,
        default=lambda: None,
        validator=lambda v: v is None or (
            isinstance(v, dict) and "root" in v and "entries" in v
        ),
        formatter=lambda v: (
            f"<Permissions: {len(v.get('entries') or ())} paths>"
            if isinstance(v, dict) else "<no permissions>"
        ),
        casts_to={},
    )

if "dirpath_list" not in PortRegistry._by_name:
    PortRegistry.register(
        name="dirpath_list",
        python_type=list,
        color_index=150,
        type_id=None,
        default=lambda: [],
        validator=lambda v: v is None or (
            isinstance(v, (list, tuple)) and all(isinstance(p, str) for p in v)
        ),
        formatter=lambda v: (
            f"<{len(v)} folder(s)>" if isinstance(v, (list, tuple)) else "<no folders>"
        ),
        casts_to={},
    )

# A single dirpath connects to any dirpath_list input (wrapped in a
# one-element list) — one input port serves both shapes.
_dirpath = PortRegistry._by_name.get("dirpath")
_dirpath_list = PortRegistry._by_name.get("dirpath_list")
if _dirpath is not None and _dirpath_list is not None:
    _cast_key = (_dirpath.type_id, _dirpath_list.type_id)
    if _cast_key not in PortRegistry._cast_registry:
        PortRegistry._cast_registry[_cast_key] = (
            lambda p: [str(p)] if p else []
        )


#: Access modes in ascending order; absent from a mode map = blocked.
MODE_ORDER: List[str] = ["blocked", "read", "read_write"]

_MODE_TO_STATE = {
    "blocked": Qt.CheckState.Unchecked,
    "read": Qt.CheckState.PartiallyChecked,
    "read_write": Qt.CheckState.Checked,
}

MODE_LEGEND = "☐ blocked    ◧ read    ☑ read + write"


def next_mode(mode: str) -> str:
    """Cycle blocked → read → read_write → blocked."""
    try:
        index = MODE_ORDER.index(mode)
    except ValueError:
        index = 0
    return MODE_ORDER[(index + 1) % len(MODE_ORDER)]


def _is_under(path: str, root: str) -> bool:
    try:
        Path(path).resolve().relative_to(Path(root).resolve())
        return True
    except (ValueError, OSError):
        return False


def _common_ancestor(paths: List[str]) -> str:
    """Deepest directory that contains every path in *paths*.

    Returns ``""`` when the paths share no common ancestor (e.g. different
    drives). Used to anchor a multi-root view: the view roots on this folder
    and the sandbox roots show as (near-)top-level parent items under it.
    """
    parts = [Path(p).parts for p in paths if p]
    if not parts:
        return ""
    common: list[str] = []
    # strict=False on purpose: the shortest path is the ceiling on how
    # deep a common ancestor can be, so stopping there is the answer.
    for group in zip(*parts, strict=False):
        if all(x == group[0] for x in group):
            common.append(group[0])
        else:
            break
    return str(Path(*common)) if common else ""


# ── Hierarchical mode resolution (pure; shared by model + tests) ───────────
#
# A directory rule covers its whole subtree; the longest (most-specific)
# matching rule wins, so a per-file override — including an explicit
# "blocked" — beats an ancestor folder rule. Storing folder rules rather than
# enumerating children is what lets files created after selection inherit.

def covers(rule_key: str, path_str: str) -> bool:
    """True if the rule at *rule_key* applies to *path_str* (self or ancestor)."""
    if rule_key == path_str:
        return True
    try:
        Path(path_str).relative_to(Path(rule_key))
        return True
    except ValueError:
        return False


def resolve_mode_or_none(modes: Dict[str, str], path_str: str):
    """Longest-matching rule's mode for *path_str*, or ``None`` if uncovered."""
    best_mode, best_len = None, -1
    for key, mode in modes.items():
        if covers(key, path_str):
            klen = len(Path(key).parts)
            if klen > best_len:
                best_mode, best_len = mode, klen
    return best_mode


def resolve_mode(modes: Dict[str, str], path_str: str) -> str:
    """Effective mode for *path_str* via the longest matching rule."""
    m = resolve_mode_or_none(modes, path_str)
    return m if m is not None else "blocked"


def inherited_mode(modes: Dict[str, str], path_str: str) -> str:
    """Mode *path_str* inherits from ancestors alone (ignoring an exact rule)."""
    return resolve_mode(
        {k: m for k, m in modes.items() if k != path_str}, path_str
    )


def min_mode(a: str, b: str) -> str:
    """The lower of two access modes (blocked < read < read_write)."""
    ia = MODE_ORDER.index(a) if a in MODE_ORDER else 0
    ib = MODE_ORDER.index(b) if b in MODE_ORDER else 0
    return MODE_ORDER[min(ia, ib)]


# ==========================================
# 1. Custom File System Model
# ==========================================
class PermissionFileSystemModel(QFileSystemModel):
    """
    QFileSystemModel with a tri-state access checkbox per path.
    Maintains a ``path → mode`` map independent of the UI state
    (paths absent from the map are blocked).
    """
    #: The widget's *value* (the decision map) changed — drives eval/undo.
    modes_changed = Signal()
    #: Only the display changed (e.g. the ceiling was re-applied by the node
    #: on every evaluation). Repaint, but must NOT propagate as a value edit —
    #: otherwise the node re-dirties itself in an endless eval loop.
    display_changed = Signal()

    def __init__(self, parent=None):
        super().__init__(parent)
        self._modes: Dict[str, str] = {}
        # Optional per-path ceiling (downselect use): the max grantable mode.
        # None = no ceiling (Select Files: default blocked, grant up to
        # read+write). When set, a path defaults to its ceiling (keep the
        # upstream grant) and can only be downgraded, never upgraded past it.
        self._ceiling: Optional[Dict[str, str]] = None

    def flags(self, index):
        default_flags = super().flags(index)
        if index.isValid() and index.column() == 0:
            return default_flags | Qt.ItemFlag.ItemIsUserCheckable
        return default_flags

    def data(self, index, role=Qt.ItemDataRole.DisplayRole):
        if role == Qt.ItemDataRole.CheckStateRole and index.column() == 0:
            path = Path(self.filePath(index)).as_posix()
            return _MODE_TO_STATE[self._resolve(path)]
        if role == Qt.ItemDataRole.ToolTipRole and index.column() == 0:
            path = Path(self.filePath(index)).as_posix()
            mode = self._resolve(path)
            inherited = path not in self._modes and mode != "blocked"
            suffix = " (inherited from a parent folder)" if inherited else ""
            tip = f"{path}\nAccess: {mode.replace('_', ' + ')}{suffix}"
            if self._ceiling is not None:
                tip += f"\nMax (upstream grant): {self._ceiling_for(path).replace('_', ' + ')}"
            return tip
        return super().data(index, role)

    def setData(self, index, value, role=Qt.ItemDataRole.EditRole):
        if role == Qt.ItemDataRole.CheckStateRole and index.column() == 0:
            # Qt reports a plain toggle; we cycle through the modes ourselves
            # from the path's *effective* mode (which may be inherited from a
            # parent folder), capped at the ceiling, ignoring the incoming value.
            path_str = Path(self.filePath(index)).as_posix()
            self._apply_mode(path_str, self._cycle(path_str))
            self.dataChanged.emit(index, index, [role])
            self.modes_changed.emit()
            return True
        return super().setData(index, value, role)

    # -- hierarchical resolution (ceiling-aware) --------------------------

    def _ceiling_for(self, path_str: str) -> str:
        """Max grantable mode for *path_str* (``read_write`` if no ceiling)."""
        if self._ceiling is None:
            return "read_write"
        return resolve_mode(self._ceiling, path_str)

    def _resolve(self, path_str: str) -> str:
        """Effective (displayed) mode. Without a ceiling: the rule map, default
        blocked. With a ceiling: the user's decision, defaulting to the ceiling
        (keep the grant) and never exceeding it."""
        if self._ceiling is None:
            return resolve_mode(self._modes, path_str)
        ceil = self._ceiling_for(path_str)
        decided = resolve_mode_or_none(self._modes, path_str)
        return ceil if decided is None else min_mode(decided, ceil)

    def _resolve_without_self(self, path_str: str) -> str:
        """:meth:`_resolve` ignoring an exact rule on *path_str* (for cleanup)."""
        others = {k: m for k, m in self._modes.items() if k != path_str}
        if self._ceiling is None:
            return resolve_mode(others, path_str)
        ceil = self._ceiling_for(path_str)
        decided = resolve_mode_or_none(others, path_str)
        return ceil if decided is None else min_mode(decided, ceil)

    def _cycle(self, path_str: str) -> str:
        """Next mode when clicked: blocked → … → ceiling → blocked."""
        limit = MODE_ORDER.index(self._ceiling_for(path_str))
        if limit == 0:
            return "blocked"          # ceiling blocked → pinned
        cur = MODE_ORDER.index(self._resolve(path_str))
        return MODE_ORDER[(cur + 1) % (limit + 1)]

    def _apply_mode(self, path_str: str, mode: str) -> None:
        """Set an explicit rule for *path_str* (clamped to the ceiling), or drop
        it when it merely repeats what the path already resolves to — keeping
        the rule set to folder grants plus genuine per-path overrides."""
        mode = min_mode(mode, self._ceiling_for(path_str))
        if mode == self._resolve_without_self(path_str):
            self._modes.pop(path_str, None)
        else:
            self._modes[path_str] = mode

    def set_ceiling(self, ceiling: Optional[Dict[str, str]]) -> None:
        new = (
            {Path(p).as_posix(): m for p, m in ceiling.items()}
            if ceiling is not None else None
        )
        if new == self._ceiling:
            return
        self._ceiling = new
        # Display-only: the ceiling is config the node re-applies each eval,
        # not a user edit. Emitting modes_changed here would notify a value
        # change and re-dirty the node → endless refresh loop.
        self.display_changed.emit()

    def get_modes(self) -> Dict[str, str]:
        return dict(self._modes)

    def set_modes(self, modes: Dict[str, str]):
        self._modes = {
            Path(p).as_posix(): m
            for p, m in (modes or {}).items()
            if m in ("read", "read_write", "blocked")
        }
        self.modes_changed.emit()


# ==========================================
# 2. Weave Composite Value Widget
# ==========================================
class PermissionFileTreeWidget(CompositeValueWidget):
    """
    The Weave integration layer. Translates the TreeView/Model logic
    into a list of ``{"path", "mode"}`` entries (blocked paths absent).
    Supports multiple roots via a switcher combo; the mode map is shared
    across roots, so selections accumulate.
    """

    #: Display-state notify for panel mirroring (browsable roots).
    roots_changed = Signal()

    def __init__(self, parent=None, root_path: str = ""):
        super().__init__(parent)
        self._roots = []            # type: List[str]

        self.setLayout(QVBoxLayout())
        self.layout().setContentsMargins(0, 0, 0, 0)
        self.layout().setSpacing(2)

        self._tree = QTreeView()
        self._model = PermissionFileSystemModel()
        self._tree.setModel(self._model)
        self._tree.setColumnWidth(0, 250)
        self._tree.setMinimumHeight(200)
        # The view is anchored on the roots' common parent so each sandbox root
        # itself is a checkable top-level row; everything not on a root's path
        # is hidden. QFileSystemModel loads directories asynchronously, so the
        # hiding is (re)applied whenever a directory loads.
        self._anchor: str = ""
        self._model.directoryLoaded.connect(self._on_directory_loaded)

        # Local context menu for when used as a standalone widget
        self._tree.setContextMenuPolicy(Qt.ContextMenuPolicy.CustomContextMenu)
        self._tree.customContextMenuRequested.connect(self._show_context_menu)

        self.layout().addWidget(self._tree)

        legend = QLabel(MODE_LEGEND)
        legend.setStyleSheet("color: #888; font-size: 10px;")
        self.layout().addWidget(legend)

        # Repaint + value propagation as separate slots: the mode map is
        # the widget's logical value, so its change signal feeds the
        # CompositeValueWidget notify path directly.
        self._model.modes_changed.connect(self._refresh_visible_rows)
        self._model.modes_changed.connect(self._notify_value_changed)
        # Ceiling re-applied by the node each eval: repaint only, never notify.
        self._model.display_changed.connect(self._refresh_visible_rows)

        if root_path:
            self.set_roots([root_path])

    # Widget — walk the loaded tree and update every visible row
    def _refresh_visible_rows(self):
        def refresh_subtree(parent_idx):
            rows = self._model.rowCount(parent_idx)
            for row in range(rows):
                idx = self._model.index(row, 0, parent_idx)
                self._tree.update(idx)             # schedule repaint of this row
                if self._tree.isExpanded(idx):
                    refresh_subtree(idx)
        refresh_subtree(self._tree.rootIndex())
        self._tree.viewport().update()             # belt-and-suspenders

    def _show_context_menu(self, _position):
        """Internal menu handler for local right-clicks.

        Opens at the physical cursor position: inside a
        QGraphicsProxyWidget, ``mapToGlobal`` does not traverse the
        view transform, so a mapped position drifts with canvas zoom.
        ``QCursor.pos()`` is transform-immune.
        """
        from PySide6.QtGui import QCursor
        menu = self._create_base_menu()
        menu.exec(QCursor.pos())

    def _create_base_menu(self) -> QMenu:
        """Helper to construct the shared menu logic.

        Parentless on purpose: a QMenu parented to a proxy-embedded
        widget is repositioned by the proxy through the scene transform
        (zoom-proportional drift). A top-level popup obeys the screen
        coordinates given to exec() — same pattern as the stock canvas
        widget-menu builders.
        """
        menu = QMenu()

        all_read = QAction("Set All to Read", menu)
        if ic := widget_menus._icon("eye"):
            all_read.setIcon(ic)
        all_read.triggered.connect(lambda: self.set_all_mode("read"))
        menu.addAction(all_read)

        all_rw = QAction("Set All to Read + Write", menu)
        if ic := widget_menus._icon("square-check"):
            all_rw.setIcon(ic)
        all_rw.triggered.connect(lambda: self.set_all_mode("read_write"))
        menu.addAction(all_rw)

        clear_action = QAction("Block All", menu)
        if ic := widget_menus._icon("square"):
            clear_action.setIcon(ic)
        clear_action.triggered.connect(lambda: self.set_all_mode("blocked"))
        menu.addAction(clear_action)

        # Add "Copy Filepath" for the selected item at the end
        indexes = self._tree.selectedIndexes()
        if indexes:
            menu.addSeparator()
            path = self._model.filePath(indexes[0])
            copy_action = QAction("Copy Selected Filepath", menu)
            if ic := widget_menus._icon("copy"):
                copy_action.setIcon(ic)
            copy_action.triggered.connect(lambda _, p=path: QApplication.clipboard().setText(p))
            menu.addAction(copy_action)

        return menu

    def set_all_mode(self, mode: str, checked=False):
        """Apply *mode* to every root as a single folder rule.

        No filesystem walk: one rule per root governs its subtree (and any
        files added to it later), clearing existing per-path overrides so the
        choice is uniform.
        """
        if not self._roots:
            self._model.set_modes({})
            return
        # Drop every rule under any root, then set one rule per root.
        kept = {
            p: m for p, m in self._model.get_modes().items()
            if not any(_is_under(p, r) for r in self._roots)
        }
        if mode != "blocked":
            for r in self._roots:
                kept[Path(r).as_posix()] = mode
        self._model.set_modes(kept)

    # -- roots -----------------------------------------------------------

    def set_roots(self, paths: List[str]) -> None:
        """Set the browsable roots; selections outside all roots are pruned.

        Each root shows as a top-level parent item (no switcher combo).
        """
        roots = [str(p).strip() for p in (paths or []) if str(p).strip()]
        if roots == self._roots:
            return
        self._roots = roots

        # Prune modes that no longer fall under any root (stale paths).
        modes = self._model.get_modes()
        kept = {
            p: m for p, m in modes.items()
            if any(_is_under(p, r) for r in roots)
        }

        self._show_roots()
        self.roots_changed.emit()

        if kept != modes:
            self._model.set_modes(kept)  # emits modes_changed → notify

    # -- display-state accessors (panel mirroring) -----------------------

    def rootPaths(self) -> List[str]:  # noqa: N802
        return list(self._roots)

    def setRootPaths(self, paths: List[str]) -> None:  # noqa: N802
        self.set_roots(paths)

    def set_root_path(self, path: Any) -> None:
        """Single-root convenience (back-compat with the dirpath input)."""
        path_str = str(path).strip() if path else ""
        self.set_roots([path_str] if path_str else [])

    # -- ceiling (downselect mode) ---------------------------------------

    def set_ceiling(self, ceiling: Optional[Dict[str, str]]) -> None:
        """Cap grantable modes per path (downselect); None removes the cap."""
        self._model.set_ceiling(ceiling)

    def set_available(self, roots: Any, entries: List[dict]) -> None:
        """Downselect setup: browse *roots*, capped by the upstream *entries*
        as the per-path ceiling. A path defaults to its granted mode (keep) and
        can only be downgraded. Mirrors the old downselect widget's API so the
        Permission node can drive this shared tree."""
        if isinstance(roots, str):
            roots = [roots] if roots else []
        ceiling = {
            e["path"]: e.get("mode", "read")
            for e in (entries or [])
            if isinstance(e, dict) and e.get("path")
        }
        self._model.set_ceiling(ceiling)
        self.set_roots([str(r) for r in (roots or []) if str(r)])

    def _show_roots(self) -> None:
        """Anchor the view so every root shows as a top-level parent item."""
        if not self._roots:
            self._anchor = ""
            self._model.setRootPath("")
            self._tree.setRootIndex(QModelIndex())
            return

        # Anchor on the roots' common ancestor. If that ancestor *is* one of
        # the roots (single root, or one root nested in another), step up one
        # level so the root itself is a visible row rather than the container.
        common = _common_ancestor(self._roots)
        roots_posix = {Path(r).as_posix() for r in self._roots}
        if not common:
            self._anchor = ""          # cross-drive: anchor at the filesystem
        elif Path(common).as_posix() in roots_posix:
            self._anchor = str(Path(common).parent)
        else:
            self._anchor = common

        self._model.setRootPath(self._anchor or "")
        self._tree.setRootIndex(
            self._model.index(self._anchor) if self._anchor else QModelIndex()
        )
        # Proactively load each root's own children so it is immediately
        # expandable (setRootPath only eagerly loads the anchor level).
        for r in self._roots:
            r_idx = self._model.index(r)
            if self._model.canFetchMore(r_idx):
                self._model.fetchMore(r_idx)
        self._apply_hiding()
        self._tree.expandToDepth(0)

    def _keep(self, path_posix: str) -> bool:
        """Whether *path_posix* is on a root's path (root, under it, or an
        ancestor of it) — i.e. should stay visible. Everything else is hidden
        so only the sandbox roots and their contents show."""
        for r in self._roots:
            rp = Path(r).as_posix()
            if (path_posix == rp
                    or path_posix.startswith(rp + "/")
                    or rp.startswith(path_posix + "/")):
                return True
        return False

    def _on_directory_loaded(self, path: str) -> None:
        """Hide non-root rows as each directory populates (async load)."""
        self._hide_children(self._model.index(path))

    def _apply_hiding(self) -> None:
        if self._anchor:
            self._hide_children(self._model.index(self._anchor))

    def _hide_children(self, parent_idx) -> None:
        """Hide every child of *parent_idx* that is not on a root's path."""
        for row in range(self._model.rowCount(parent_idx)):
            child = self._model.index(row, 0, parent_idx)
            keep = self._keep(Path(self._model.filePath(child)).as_posix())
            self._tree.setRowHidden(row, parent_idx, not keep)

    # -- CompositeValueWidget contract -----------------------------------

    def _read(self) -> List[dict]:
        return [
            {"path": path, "mode": mode}
            for path, mode in sorted(self._model.get_modes().items())
        ]

    def _write(self, value: Any) -> None:
        if not isinstance(value, (list, tuple)):
            value = []
        self._model.set_modes({
            item["path"]: item.get("mode", "read")
            for item in value
            if isinstance(item, dict) and item.get("path")
        })

    def _internal_signal_sources(self) -> List[QObject]:
        return [self._model]

    __mirror__ = MirrorContract(
        clone=lambda src, _b: PermissionFileTreeWidget(),
        # The browsable roots are display state outside the value (the
        # filesystem model populates itself once a root is set).
        display_properties=(("rootPaths", "roots_changed"),),
    )


# ── Canvas Context Menu Registration ──

def _build_file_tree_menu(widget: PermissionFileTreeWidget, binding, canvas) -> QMenu:
    """Builder function for the Weave canvas context menu system."""
    menu = widget._create_base_menu()
    # Intentionally omitted `widget_menus._add_copy_paste`
    # to completely remove the default "Copy Value" and "Paste Value".
    return menu

# Register the widget type with the menu system
widget_menus.register(PermissionFileTreeWidget, _build_file_tree_menu)


# ==========================================
# 3. Node Implementation
# ==========================================
@register_node
class FileSelectorNode(ThreadedNode):
    node_class:           ClassVar[str] = "IO"
    node_subclass:        ClassVar[str] = "Files"
    node_name:            ClassVar[Optional[str]] = "Checkable Folder Tree"
    node_description:     ClassVar[Optional[str]] = (
        "Selects paths under one or more roots with per-path access modes "
        "(blocked / read / read + write); root dropdown remembers "
        "recent folders."
    )
    node_tags:            ClassVar[Optional[List[str]]] = [
        "files", "folder", "permissions", "sandbox", "select",
    ]
    node_icon:            ClassVar[Optional[str]] = "folder-open"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY
    node_state_api = 1   # owns a hand-written state dict

    def __init__(self, title: str = "Select Files", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # Single input for both shapes: a plain dirpath casts into the
        # list (wrapped) via the registered dirpath→dirpath_list cast.
        self.add_input("root_paths", datatype="dirpath_list")
        self.add_output("permissions", datatype="file_permissions")
        self.add_output("selected_files", datatype="list")

        layout = QVBoxLayout()
        layout.setContentsMargins(6, 6, 6, 6)
        self._widget_core = WidgetCore(layout=layout)
        self._widget_core.set_node(self)

        self._root_input = PathHistoryPicker(mode="folder")
        layout.addWidget(self._root_input)

        self._tree_widget = PermissionFileTreeWidget(root_path="")
        layout.addWidget(self._tree_widget)

        self._widget_core.register_widget(
            "root_path",
            self._root_input,
            role=PortRole.INTERNAL,
            datatype="dirpath",
            policy=debounced(300),
            add_to_layout=False
        )

        self._widget_core.register_widget(
            "path_modes",
            self._tree_widget,
            role=PortRole.INTERNAL,
            datatype="list",
            default=[],
            add_to_layout=False
        )

        self._root_input.value_changed.connect(self._tree_widget.set_root_path)
        self.set_content_widget(self._widget_core)

        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()
        self.on_ui_change()

    # -- state: keep the root-path history across saves -------------------

    def get_state(self) -> Dict[str, Any]:
        state = super().get_state()
        state["path_history"] = self._root_input.history()
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        super().restore_state(state)
        self._root_input.set_history(state.get("path_history", []))

    # -- evaluation --------------------------------------------------------

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        if self.is_compute_cancelled():
            return {"permissions": None, "selected_files": []}

        # Upstream dirpath_list wins over the local picker; the picker is
        # disabled in on_evaluate_finished while the list is connected.
        # coerce_path_list because a plain Folder node is allowed here by
        # the dirpath -> dirpath_list cast, but the cast is checked on
        # the wire and never applied to the value: what arrives is a bare
        # Path, which iterating would tear apart or refuse.
        upstream = coerce_path_list(inputs.get("root_paths"))
        if upstream:
            roots = upstream
        else:
            single = str(inputs.get("root_path") or "").strip()
            roots = [single] if single else []

        self._sync_roots = roots
        self._sync_upstream = bool(upstream)

        entries = [
            e for e in (inputs.get("path_modes") or [])
            if isinstance(e, dict) and e.get("path")
        ]

        permissions = (
            {"root": roots[0], "roots": roots, "entries": entries}
            if roots else None
        )
        return {
            "permissions": permissions,
            # Explicit "blocked" overrides ride along in `permissions` (the
            # sandbox needs them) but are not "selected" files.
            "selected_files": [
                e["path"] for e in entries if e.get("mode") != "blocked"
            ],
        }

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        if hasattr(self, "_sync_roots"):
            self._tree_widget.set_roots(self._sync_roots)
            self._root_input.setEnabled(not self._sync_upstream)

    def cleanup(self) -> None:
        self.cancel_compute()
        try:
            self._root_input.value_changed.disconnect(self._tree_widget.set_root_path)
        except (RuntimeError, TypeError):
            pass
        super().cleanup()
