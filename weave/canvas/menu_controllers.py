# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Canvas Menu — Controllers and shared helpers.
=============================================

This module is the bottom of the canvas-menu dependency graph.  It
contains every piece of code that the routing layer
(:class:`ContextMenuProvider`) and the submenu builders
(:class:`SubmenuBuildersMixin`) both need:

* Icon helpers (``_icon`` / ``_node_icon`` / ``_get_node_icon_provider``).
* Node-display-name resolution.
* The :class:`_PortSignatureCache` and ``_find_compatible_classes`` used
  by ``show_compatible_node_menu`` and :class:`CompatibleNodeMenuController`.
* :class:`SearchMenuController` — the search-and-spawn UI injected into
  the background-click menu.
* :class:`CompatibleNodeMenuController` — the filtered node menu shown
  when a connection drag is released on empty canvas.

Nothing here imports from ``menu`` or ``menu_submenus`` —
the dependency arrow is one-way.
"""

import os
from functools import partial
from typing import Optional, List, Dict, Tuple, TYPE_CHECKING

from PySide6.QtWidgets import (
    QMenu, QWidgetAction, QLineEdit,
    QWidget, QVBoxLayout, QHBoxLayout, QLabel, QSizePolicy,
)
from PySide6.QtCore import QPointF, Qt, QTimer, QEvent
from PySide6.QtGui import QAction, QIcon

from pathlib import Path

from weave.themes.menu_icons import MenuIconProvider, get_menu_icon_provider
from weave.node.port_registry import PortRegistry

if TYPE_CHECKING:
    from weave.canvas.core import Canvas

from weave.logger import get_logger
log = get_logger("ContextMenu")


# ============================================================================
# ICON PROVIDER — initialised lazily on first use via _icon()
# ============================================================================

def _icons():
    """Return the process-wide MenuIconProvider, or None if not configured."""
    default_path = Path(__file__).parent.parent / "resources" / "menu_icons"
    icon_dir = os.environ.get("WEAVE_ICON_DIR", default_path)
    icon_path = Path(icon_dir).resolve()
    return get_menu_icon_provider(directory=icon_path, size=16)


#: The shared widget icon set, used here exactly as
#: :mod:`weave.widgetcore.menus` uses it — a last-resort source for
#: stems the curated menu set does not carry.
_WIDGET_ICON_DIR: Path = Path(__file__).parent.parent / "resources" / "widget_icons"

_widget_icon_provider: Optional[MenuIconProvider] = None


def _widget_icon_fallback() -> Optional[MenuIconProvider]:
    """Lazily create the widget-icon fallback provider (or None).

    Built on first miss rather than at import, so a canvas that only
    ever asks for curated stems never pays for the second directory.
    """
    global _widget_icon_provider
    if _widget_icon_provider is None and _WIDGET_ICON_DIR.is_dir():
        try:
            _widget_icon_provider = MenuIconProvider(directory=_WIDGET_ICON_DIR)
        except FileNotFoundError as exc:
            log.debug(f"widget icon fallback unavailable: {exc}")
    return _widget_icon_provider


def _icon(name: str) -> Optional[QIcon]:
    """
    Fetch a theme-tinted menu icon by name.

    Resolution order
    ----------------
    1. ``menu_icons`` (or ``WEAVE_ICON_DIR``) — the curated set, which
       always wins, so a stem present in both keeps the menu-specific
       drawing.
    2. ``widget_icons`` — the shared pool the buttons draw from.

    The second step is what :func:`weave.widgetcore.menus._icon` has
    always done, and canvas menus not doing it was the difference that
    made an icon usable in a widget menu but not in this one — the
    fix for which was copying files between two directories in the
    same repository.

    Returns None — rather than raising — when neither has *name*, so
    every call-site can treat icons as optional:

        if ic := _icon("file-save"): action.setIcon(ic)
    """
    provider = _icons()
    if provider is not None:
        icon = provider.get_or_none(name)
        if icon is not None:
            return icon

    fallback = _widget_icon_fallback()
    if fallback is not None:
        return fallback.get_or_none(name)
    return None


# ============================================================================
# NODE ICON PROVIDER — theme-aware icons for node registry entries
# ============================================================================

def _get_node_icon_provider():
    """
    Return the process-wide ``NodeIconProvider`` singleton, or ``None``.

    The provider is created on first use with default parameters.
    Returns ``None`` — rather than raising — if the import fails so
    every call-site can treat node icons as optional.
    """
    #try:
    from weave.node.icons import get_node_icon_provider
    return get_node_icon_provider()
    #except Exception:
    #    return None


def _node_icon(node_cls) -> Optional[QIcon]:
    """
    Return a theme-tinted menu ``QIcon`` for *node_cls* via
    ``NodeIconProvider.for_menu()``, or ``None`` if unavailable.
    """
    provider = _get_node_icon_provider()
    if provider is None:
        return None
    return provider.for_menu(node_cls)


# ============================================================================
# NODE REGISTRY DISCOVERY
# ============================================================================

# Node registry import — re-exported for the menu module so the routing
# layer doesn't need a duplicate try/except.
try:
    from weave.registry import NODE_REGISTRY, SearchResult
    HAS_REGISTRY = True
except ImportError:
    NODE_REGISTRY = None
    SearchResult = None
    HAS_REGISTRY = False
    log.warning("Node registry not found. Registry menu will be disabled.")


# ============================================================================
# SEARCH MENU CONTROLLER  — background-click search-and-spawn UI
# ============================================================================

class SearchMenuController:
    """
    Controls search functionality by injecting a search QLineEdit into a QMenu
    via QWidgetAction, then dynamically adding/removing plain QActions as
    search results directly into the menu. No QListWidget is used.
    """

    # Sentinel used as the data payload for the search separator and status actions
    _SEARCH_SENTINEL = "__search_result__"

    def __init__(
        self,
        canvas: 'Canvas',
        scene_pos: QPointF,
        menu: QMenu,
        insert_before: Optional[QAction] = None,
        ):

        self._canvas = canvas
        self._scene_pos = scene_pos
        self._menu = menu
        self._insert_before = insert_before  # Actions are inserted before this action

        # Keep track of dynamically added result actions so we can remove them
        self._result_actions: List[QAction] = []
        self._status_action: Optional[QAction] = None
        self._separator_action: Optional[QAction] = None
        self._current_index: int = -1  # Track keyboard-navigable highlight

        self._search_timer: Optional[QTimer] = None

        self._setup(insert_before)

    # ------------------------------------------------------------------
    # Setup
    # ------------------------------------------------------------------

    def _setup(self, insert_before: Optional[QAction]) -> None:
        """Create the search input widget-action and wire signals."""

        # --- search input wrapped in a small widget for padding ---
        container = QWidget()
        outer = QVBoxLayout(container)
        outer.setContentsMargins(8, 8, 8, 8)
        outer.setSpacing(0)

        # Inner row: icon (optional) + line edit side by side
        row = QHBoxLayout()
        row.setContentsMargins(0, 0, 0, 0)
        row.setSpacing(6)

        # Search icon — uses the same provider as the rest of the menu
        _ic = _icon("input-search")
        if _ic is not None:
            icon_label = QLabel()
            icon_label.setPixmap(_ic.pixmap(_ic.availableSizes()[0] if _ic.availableSizes() else 16))
            icon_label.setFixedSize(16, 16)
            icon_label.setScaledContents(True)
            row.addWidget(icon_label)

        self._search_input = QLineEdit()
        self._search_input.setPlaceholderText("Search nodes...")
        self._search_input.setMinimumWidth(250)
        self._search_input.setClearButtonEnabled(True)
        row.addWidget(self._search_input)

        outer.addLayout(row)

        container.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)

        widget_action = QWidgetAction(self._menu)
        widget_action.setDefaultWidget(container)

        if insert_before:
            self._menu.insertAction(insert_before, widget_action)
        else:
            self._menu.addAction(widget_action)

        # Store so we know where to insert result actions (right after the search bar)
        self._search_action = widget_action

        # --- debounce timer ---
        self._search_timer = QTimer()
        self._search_timer.setSingleShot(True)
        self._search_timer.timeout.connect(self._perform_search)

        # --- signals ---
        self._search_input.textChanged.connect(self._on_text_changed)
        self._search_input.returnPressed.connect(self._on_return_pressed)
        self._search_input.installEventFilter(_SearchEventFilter(self, self._search_input))

        # Give focus after the menu is shown
        QTimer.singleShot(0, self._search_input.setFocus)

    # ------------------------------------------------------------------
    # Internal: dynamic action management
    # ------------------------------------------------------------------

    def _clear_results(self) -> None:
        """Remove all previously injected search-result actions."""
        for action in self._result_actions:
            self._menu.removeAction(action)
        self._result_actions.clear()

        if self._status_action:
            self._menu.removeAction(self._status_action)
            self._status_action = None

        if self._separator_action:
            self._menu.removeAction(self._separator_action)
            self._separator_action = None

        self._current_index = -1

    def _insertion_point(self) -> Optional[QAction]:
        """Return the QAction before which new results should be inserted."""
        # We insert results right after the search widget action.
        actions = self._menu.actions()
        try:
            idx = actions.index(self._search_action)
            if idx + 1 < len(actions):
                return actions[idx + 1]
        except ValueError:
            pass
        return None  # append at end

    def _insert_action(self, action: QAction) -> None:
        """Insert an action right after the last result (or after the search bar)."""
        # We always append result actions at the "insertion point" which is the
        # first action that existed *after* the search bar before we started adding.
        # Since we keep _insert_before from __init__, we can use that.
        if self._insert_before:
            self._menu.insertAction(self._insert_before, action)
        else:
            self._menu.addAction(action)

    # ------------------------------------------------------------------
    # Search logic
    # ------------------------------------------------------------------

    def _on_text_changed(self, text: str) -> None:
        if self._search_timer:
            self._search_timer.stop()
        query = text.strip()
        if not query:
            self._clear_results()
            return
        self._search_timer.start(150)

    def _perform_search(self) -> None:
        query = self._search_input.text().strip()
        self._clear_results()

        if not query:
            return

        if not HAS_REGISTRY or NODE_REGISTRY is None:
            self._add_status("Registry unavailable")
            return

        # Primary search
        results: List = NODE_REGISTRY.search(query, limit=50)
        fuzzy = False

        if not results:
            results = NODE_REGISTRY.fuzzy_search(query, threshold=0.5, limit=20)
            fuzzy = True

        if not results:
            self._add_status("No results found")
            return

        label = f"{len(results)} results" + (" (fuzzy)" if fuzzy else "")
        self._add_status(label)

        # Add a separator between status and result items
        sep = QAction(self._menu)
        sep.setSeparator(True)
        self._insert_action(sep)
        self._separator_action = sep

        # Populate result actions
        for result in results:
            display_name = self._get_node_display_name(result.node_cls)
            category_path = result.category
            if result.subcategory:
                category_path += f" > {result.subcategory}"

            action = QAction(display_name, self._menu)

            # Set node icon via NodeIconProvider (theme-aware, tinted)
            if ic := _node_icon(result.node_cls):
                action.setIcon(ic)

            action.setToolTip(
                f"Category: {category_path}\n"
                f"Score: {result.score:.1f}\n"
                f"Matched: {', '.join(result.matched_fields)}"
            )
            # Store node class on the action
            action.setData(result.node_cls)
            action.triggered.connect(partial(self._spawn_node, result.node_cls))
            self._insert_action(action)
            self._result_actions.append(action)

        # Highlight the first result
        if self._result_actions:
            self._current_index = 0
            self._highlight_current()

    def _add_status(self, text: str) -> None:
        """Add a disabled status action (e.g. '5 results')."""
        action = QAction(text, self._menu)
        action.setEnabled(False)
        self._insert_action(action)
        self._status_action = action

    # ------------------------------------------------------------------
    # Navigation helpers
    # ------------------------------------------------------------------

    def _highlight_current(self) -> None:
        """Visually highlight the current result action in the menu."""
        if not self._result_actions:
            return
        # QMenu.setActiveAction sets the hover/highlight
        if 0 <= self._current_index < len(self._result_actions):
            self._menu.setActiveAction(self._result_actions[self._current_index])

    def navigate_down(self) -> None:
        if not self._result_actions:
            return
        self._current_index = (self._current_index + 1) % len(self._result_actions)
        self._highlight_current()

    def navigate_up(self) -> None:
        if not self._result_actions:
            return
        self._current_index = (self._current_index - 1) % len(self._result_actions)
        self._highlight_current()

    # ------------------------------------------------------------------
    # Spawning
    # ------------------------------------------------------------------

    def _on_return_pressed(self) -> None:
        """Spawn the currently highlighted node on Enter."""
        if self._result_actions and 0 <= self._current_index < len(self._result_actions):
            node_cls = self._result_actions[self._current_index].data()
            if node_cls:
                self._spawn_node(node_cls)

    def _spawn_node(self, node_cls) -> None:
        if node_cls and self._canvas:
            self._canvas.spawn_node(node_cls, self._scene_pos)
            self._menu.close()

    # ------------------------------------------------------------------
    # Utility
    # ------------------------------------------------------------------

    @staticmethod
    def _get_node_display_name(node_cls) -> str:
        if HAS_REGISTRY and NODE_REGISTRY is not None:
            return NODE_REGISTRY.get_node_display_name(node_cls)
        return getattr(node_cls, 'node_name', None) or getattr(node_cls, '__name__', 'Unknown Node')


class _SearchEventFilter(QWidget):
    """
    Tiny event filter installed on the QLineEdit to intercept
    arrow keys (for navigating results) and Escape (to close menu).
    """

    def __init__(self, controller: SearchMenuController, parent: QWidget):
        super().__init__(parent)
        self._ctrl = controller

    def eventFilter(self, obj, event) -> bool:
        if event.type() == QEvent.Type.KeyPress:
            key = event.key()
            if key == Qt.Key.Key_Down:
                self._ctrl.navigate_down()
                return True
            if key == Qt.Key.Key_Up:
                self._ctrl.navigate_up()
                return True
            if key == Qt.Key.Key_Escape:
                self._ctrl._menu.close()
                return True
        return super().eventFilter(obj, event)


# ============================================================================
# PORT SIGNATURE CACHE
# ============================================================================

def _node_display_name(node_cls) -> str:
    """Module-level helper for resolving node display names."""
    if HAS_REGISTRY and NODE_REGISTRY is not None:
        return NODE_REGISTRY.get_node_display_name(node_cls)
    return getattr(node_cls, 'node_name', None) or getattr(node_cls, '__name__', 'Unknown')


class _PortSignatureCache:
    """Lazy cache mapping each registered node class to its port signatures.

    Uses the "Template Node" pattern: instead of rapidly creating
    and destroying dummy nodes (which corrupts PySide6's C++ style cache),
    it keeps one template instance of each node alive in a hidden background scene.
    """

    def __init__(self):
        self._signatures: Dict[type, List[Tuple[str, str, bool]]] = {}
        # The registry's mutation counter, not its size: a reloaded suite
        # replaces classes without changing the count, and that is exactly
        # when a stale port signature is most misleading.
        self._registry_generation: int = -1

        # Hidden scene to keep dummy nodes alive and safe from C++ deletion
        self._dummy_scene = None
        self._template_nodes: Dict[type, object] = {}

    def get_all(self) -> Dict[type, List[Tuple[str, str, bool]]]:
        """Return cached signatures, rebuilding if the registry changed."""
        if not HAS_REGISTRY or NODE_REGISTRY is None:
            return {}
        if NODE_REGISTRY.generation != self._registry_generation:
            self._rebuild()
        return self._signatures

    def _rebuild(self):
        """Instantiate each newly registered class once and keep it alive.

        Incremental by design: a hot-loaded or reloaded suite changes the
        registry's generation, and re-instantiating all ~100 classes into
        the hidden scene each time would grow it without bound.  Classes
        that went away lose their template; only new ones are built.
        """
        if not HAS_REGISTRY or NODE_REGISTRY is None:
            self._signatures.clear()
            return

        # Initialize the hidden scene once
        if self._dummy_scene is None:
            from PySide6.QtWidgets import QGraphicsScene
            self._dummy_scene = QGraphicsScene()

        all_classes = NODE_REGISTRY.get_all_nodes()
        self._registry_generation = NODE_REGISTRY.generation

        current = set(all_classes)
        for stale in [c for c in self._signatures if c not in current]:
            del self._signatures[stale]
            node = self._template_nodes.pop(stale, None)
            if node is not None:
                try:
                    self._dummy_scene.removeItem(node)
                except Exception:  # noqa: BLE001 — the C++ side may be gone
                    pass

        for node_cls in all_classes:
            if node_cls in self._signatures:
                continue
            try:
                # 1. Instantiate the node and anchor it to the hidden scene
                node = node_cls()
                self._dummy_scene.addItem(node)

                # Prevent Python garbage collection from killing it
                self._template_nodes[node_cls] = node

                # 2. Extract signatures
                ports: List[Tuple[str, str, bool]] = []
                for p in getattr(node, 'inputs', []):
                    ports.append((
                        getattr(p, 'name', ''),
                        getattr(p, 'datatype', 'generic'),
                        False,
                    ))
                for p in getattr(node, 'outputs', []):
                    ports.append((
                        getattr(p, 'name', ''),
                        getattr(p, 'datatype', 'generic'),
                        True,
                    ))
                self._signatures[node_cls] = ports

                # NOTE: We intentionally DO NOT teardown or destroy the node here.
                # It lives peacefully in the background scene forever.

            except Exception as e:
                log.debug(f"Port signature cache: skip {node_cls.__name__}: {e}")

_port_sig_cache = _PortSignatureCache()


# ============================================================================
# COMPATIBLE NODE FILTER
# ============================================================================

def _find_compatible_classes(
    source_port,
    signatures: Dict[type, List[Tuple[str, str, bool]]],
) -> List[Tuple[type, str]]:
    """Return node classes that have at least one port compatible with
    *source_port*, together with the best matching port name.

    Returns:
        List of ``(node_class, best_port_name)`` sorted by match
        quality (exact type first, then cast-compatible, then wildcard)
        and then alphabetically by display name.
    """
    source_is_output = getattr(source_port, 'is_output', True)
    source_datatype = getattr(source_port, 'datatype', 'generic')
    source_ptype = PortRegistry.get(source_datatype)

    WILDCARD = frozenset({'generic', 'any', 'object'})
    source_is_wild = (
        source_ptype.name.lower() in WILDCARD if source_ptype else False
    )

    results: List[Tuple[type, str, int]] = []

    for node_cls, ports in signatures.items():
        if getattr(node_cls, "node_deprecated", False):
            continue   # kept for saved scenes: not offered for new wires
        best_port: Optional[str] = None
        best_score = 0  # 0=none  1=wildcard  2=cast  3=exact

        for port_name, port_datatype, port_is_output in ports:
            # Must be opposite direction
            if port_is_output == source_is_output:
                continue
            # Skip dummy / summary ports
            if port_datatype == 'dummy':
                continue

            port_ptype = PortRegistry.get(port_datatype)
            port_is_wild = (
                port_ptype.name.lower() in WILDCARD if port_ptype else False
            )

            if source_datatype == port_datatype:
                score = 3
            elif source_is_wild or port_is_wild:
                score = 1
            else:
                # Direction-aware converter check
                if source_is_output:
                    is_valid, _ = PortRegistry.get_converter(
                        source_ptype, port_ptype,
                    )
                else:
                    is_valid, _ = PortRegistry.get_converter(
                        port_ptype, source_ptype,
                    )
                score = 2 if is_valid else 0

            if score > best_score:
                best_score = score
                best_port = port_name

        if best_port is not None:
            results.append((node_cls, best_port, best_score))

    results.sort(key=lambda r: (
        -r[2], _node_display_name(r[0]).lower()
    ))
    return [(cls, pn) for cls, pn, _ in results]


# ============================================================================
# COMPATIBLE NODE MENU CONTROLLER
# ============================================================================

class CompatibleNodeMenuController:
    """Menu controller showing only nodes whose ports are compatible
    with the drag source.  Includes a search bar that filters within
    the pre-computed compatible subset.

    Spawning an entry auto-connects the best matching port so the
    user gets a connected node in one gesture.
    """

    def __init__(
        self,
        canvas,
        source_port,
        scene_pos: QPointF,
        menu: QMenu,
        compatible: List[Tuple[type, str]],
    ):
        self._canvas = canvas
        self._source_port = source_port
        self._source_is_output = getattr(source_port, 'is_output', True)
        self._scene_pos = scene_pos
        self._menu = menu
        self._all_compatible = compatible

        self._result_actions: List[QAction] = []
        self._current_index: int = -1
        self._search_timer: Optional[QTimer] = None
        self._status_action: Optional[QAction] = None

        self._setup()

    # ------------------------------------------------------------------
    # Setup
    # ------------------------------------------------------------------

    def _setup(self):
        # ── Search input ──────────────────────────────────────────────
        container = QWidget()
        outer = QVBoxLayout(container)
        outer.setContentsMargins(8, 8, 8, 8)
        outer.setSpacing(0)

        row = QHBoxLayout()
        row.setContentsMargins(0, 0, 0, 0)
        row.setSpacing(6)

        _ic = _icon("input-search")
        if _ic is not None:
            icon_label = QLabel()
            icon_label.setPixmap(
                _ic.pixmap(
                    _ic.availableSizes()[0]
                    if _ic.availableSizes() else 16
                )
            )
            icon_label.setFixedSize(16, 16)
            icon_label.setScaledContents(True)
            row.addWidget(icon_label)

        self._search_input = QLineEdit()
        dtype = getattr(self._source_port, 'datatype', '?')
        direction = "input" if self._source_is_output else "output"
        self._search_input.setPlaceholderText(
            f"Search compatible nodes ({dtype} → {direction})…"
        )
        self._search_input.setMinimumWidth(280)
        self._search_input.setClearButtonEnabled(True)
        row.addWidget(self._search_input)

        outer.addLayout(row)
        container.setSizePolicy(
            QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed,
        )

        widget_action = QWidgetAction(self._menu)
        widget_action.setDefaultWidget(container)
        self._menu.addAction(widget_action)
        self._search_action = widget_action

        # ── Status line ───────────────────────────────────────────────
        self._status_action = QAction("", self._menu)
        self._status_action.setEnabled(False)
        self._menu.addAction(self._status_action)
        self._update_status(len(self._all_compatible))

        self._menu.addSeparator()

        # ── Debounce timer ────────────────────────────────────────────
        self._search_timer = QTimer()
        self._search_timer.setSingleShot(True)
        self._search_timer.timeout.connect(self._apply_filter)

        # ── Signals ───────────────────────────────────────────────────
        self._search_input.textChanged.connect(self._on_text_changed)
        self._search_input.returnPressed.connect(self._on_return_pressed)
        self._search_input.installEventFilter(
            _SearchEventFilter(self, self._search_input)
        )

        # ── Initial population ────────────────────────────────────────
        self._populate(self._all_compatible)
        QTimer.singleShot(0, self._search_input.setFocus)

    # ------------------------------------------------------------------
    # Populate / clear
    # ------------------------------------------------------------------

    def _populate(self, items: List[Tuple[type, str]]):
        self._clear_results()
        for node_cls, port_name in items:
            display = _node_display_name(node_cls)
            action = QAction(display, self._menu)

            cat = getattr(node_cls, 'node_class', '')
            sub = getattr(node_cls, 'node_subclass', '')
            path = f"{cat} > {sub}" if sub else cat
            action.setToolTip(f"{path}\nConnects to: {port_name}")
            action.setData((node_cls, port_name))

            if ic := _node_icon(node_cls):
                action.setIcon(ic)

            action.triggered.connect(
                partial(self._spawn_and_connect, node_cls, port_name)
            )
            self._menu.addAction(action)
            self._result_actions.append(action)

        if self._result_actions:
            self._current_index = 0
            self._highlight_current()

    def _clear_results(self):
        for action in self._result_actions:
            self._menu.removeAction(action)
        self._result_actions.clear()
        self._current_index = -1

    def _update_status(self, count: int):
        if self._status_action:
            self._status_action.setText(
                f"{count} compatible node{'s' if count != 1 else ''}"
            )

    # ------------------------------------------------------------------
    # Search filtering
    # ------------------------------------------------------------------

    def _on_text_changed(self, text: str):
        if self._search_timer:
            self._search_timer.stop()
        if not text.strip():
            self._populate(self._all_compatible)
            self._update_status(len(self._all_compatible))
            return
        self._search_timer.start(100)

    def _apply_filter(self):
        query = self._search_input.text().strip().lower()
        if not query:
            filtered = self._all_compatible
        else:
            terms = query.split()
            filtered = []
            for node_cls, port_name in self._all_compatible:
                name = _node_display_name(node_cls).lower()
                tags = ' '.join(
                    getattr(node_cls, 'node_tags', None) or []
                ).lower()
                cat = getattr(node_cls, 'node_class', '').lower()
                searchable = f"{name} {tags} {cat}"
                if all(t in searchable for t in terms):
                    filtered.append((node_cls, port_name))
        self._populate(filtered)
        self._update_status(len(filtered))

    # ------------------------------------------------------------------
    # Keyboard navigation  (interface expected by _SearchEventFilter)
    # ------------------------------------------------------------------

    def navigate_down(self):
        if not self._result_actions:
            return
        self._current_index = (
            (self._current_index + 1) % len(self._result_actions)
        )
        self._highlight_current()

    def navigate_up(self):
        if not self._result_actions:
            return
        self._current_index = (
            (self._current_index - 1) % len(self._result_actions)
        )
        self._highlight_current()

    def _highlight_current(self):
        if (self._result_actions
                and 0 <= self._current_index < len(self._result_actions)):
            self._menu.setActiveAction(
                self._result_actions[self._current_index]
            )

    def _on_return_pressed(self):
        if (self._result_actions
                and 0 <= self._current_index < len(self._result_actions)):
            data = self._result_actions[self._current_index].data()
            if data:
                node_cls, port_name = data
                self._spawn_and_connect(node_cls, port_name)

    # ------------------------------------------------------------------
    # Spawn + auto-connect
    # ------------------------------------------------------------------

    def _spawn_and_connect(self, node_cls, target_port_name: str):
        """Spawn a node at the drop position and auto-connect.

        The ``AddNodeCommand`` and ``AddConnectionCommand`` are bundled
        inside a single undo macro so Ctrl+Z reverts both atomically.
        """
        if not node_cls or not self._canvas:
            return

        mgr = getattr(self._canvas, 'undo_manager', None)

        if mgr:
            mgr.begin_macro("Spawn and Connect Node")

        try:
            # 1. Spawn the node
            node = node_cls()
            self._canvas.add_node(
                node, (self._scene_pos.x(), self._scene_pos.y()),
            )

            # 2. Push AddNodeCommand
            if mgr:
                from weave.canvas.undo_commands import (
                    AddNodeCommand, capture_node_snapshot,
                )
                from weave.canvas.undo_manager import default_registry_map
                uid, cls_name, state, npos = capture_node_snapshot(node)
                mgr.push(AddNodeCommand(
                    cls_name, state, uid, npos,
                    default_registry_map(),
                ))

            # 3. Find the matching port on the new node and connect
            search_list = (
                getattr(node, 'inputs', [])
                if self._source_is_output
                else getattr(node, 'outputs', [])
            )
            target_port = next(
                (p for p in search_list if p.name == target_port_name),
                None,
            )
            if target_port and self._source_port:
                self._canvas._create_connection(
                    self._source_port, target_port,
                )
        except Exception as e:
            log.error(f"Spawn-and-connect failed: {e}")
        finally:
            if mgr:
                mgr.end_macro()

        self._menu.close()
