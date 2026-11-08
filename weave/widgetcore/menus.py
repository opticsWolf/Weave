# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Widget Menus — per-widget-type context menus for embedded node widgets.
=======================================================================

Architecture
------------
A small registry maps widget classes to *builder functions*.  When the
canvas detects a right-click over a registered embedded widget it looks
up the builder for the widget's class (with MRO fallback) and execs the
returned ``QMenu``.

Each builder receives ``(widget, binding, canvas)`` and returns a
``QMenu`` (or ``None`` to skip).  All menus end with a uniform
"Copy value" / "Paste value" pair backed by ``generic_get`` /
``generic_set`` so values round-trip across widget types.

Clipboard format
----------------
- Primitives (int, float, bool, str) → plain string.
- 1-D sequence of primitives          → CSV (one row).
- 2-D sequence of primitives          → CSV (one row per inner list).
- dict / nested / mixed sequence      → JSON (compact).
- None                                 → empty string.

Paste reads back in inverse order: JSON → CSV → plain string.

Locale note: ``_LIST_DIALECT`` controls the delimiter for sequence
encoding.  ``csv.excel`` (default) uses comma — works for English Excel
and any tool that reads RFC 4180.  Switch to ``csv.excel_tab`` for
locale-independent Excel cell-paste (German / French / etc.).

Icon resolution
---------------
Built-in builders attach icons via the module-level :func:`_icon`
helper, which walks two layers:

1. **Explicitly registered directories** (via
   :func:`register_icon_directory`).  Plugin authors call this once at
   app startup to add their own SVG directories.  Walked in
   registration order; first hit wins, so plugins can override default
   icons by registering before the canvas initialises.

2. **The canvas-menu singleton** (``get_menu_icon_provider()``).
   Always tried last as a fallback, so the default Weave icon set is
   available to every builder without any setup — built-in builders
   Just Work the moment the canvas has been configured with its
   menu-icon directory.

Per-call colour override
~~~~~~~~~~~~~~~~~~~~~~~~
Both :func:`_icon` and :func:`_icon_in` accept ``color="#rrggbb"`` to
override the theme-derived tint for one specific menu item.  Useful for
semantic action colours::

    if ic := _icon("trash", color="#e74c3c"):     # destructive — red
        clear_action.setIcon(ic)
    if ic := _icon("check", color="#3498db"):     # affirmative — blue
        confirm_action.setIcon(ic)

The override delegates to ``MenuIconProvider.get_or_none(name,
color=color)``.  Each (name, colour) pair is cached independently
inside the underlying ``SvgIconLoader``, so other callers asking for
the same icon at the default colour get the cached theme-tinted
version — no contention, no flush.

Per-builder providers
~~~~~~~~~~~~~~~~~~~~~
A custom widget plugin that wants its menu icons sourced from its
*own* directory (rather than the global registry) can construct one
or more ``MenuIconProvider`` instances at module import and resolve
via :func:`_icon_in`.  See its docstring for the pattern.
"""

from __future__ import annotations

import csv
import io
import json
from pathlib import Path
from typing import Any, Callable, List, Optional, Tuple, Type, Union, TYPE_CHECKING

from PySide6.QtGui import QAction, QGuiApplication, QIcon
from PySide6.QtWidgets import (
    QMenu, QWidget,
    QLineEdit, QTextEdit, QPlainTextEdit,
    QAbstractSpinBox, QAbstractSlider,
    QComboBox, QCheckBox, QLabel, QProgressBar,
)

from weave.logger import get_logger
from weave.themes.menu_icons import (
    MenuIconProvider,
    get_menu_icon_provider,
)
from weave.widgetcore.adapter import generic_get, generic_set
from weave.widgetcore.port_models import WidgetBinding

if TYPE_CHECKING:
    from weave.canvas.core import Canvas

log = get_logger("WidgetMenus")

# ── Optional pyqtgraph integration — registered conditionally below ──
try:
    from pyqtgraph import GraphicsView as _PgGraphicsView
    _PYQTGRAPH_AVAILABLE = True
except ImportError:
    _PgGraphicsView = None  # type: ignore[assignment]
    _PYQTGRAPH_AVAILABLE = False


# ============================================================================
# Configuration
# ============================================================================

#: CSV dialect used for sequence encoding.  Use ``csv.excel`` for comma
#: (RFC 4180), ``csv.excel_tab`` for tab — the latter is recommended for
#: direct cell-paste into Excel in locales where the list separator is
#: not a comma (German, French, Russian, …).
_LIST_DIALECT = csv.excel


# ============================================================================
# Icon resolution — registered directories + canvas-menu fallback
# ============================================================================

#: Explicitly-registered MenuIconProvider instances, walked in
#: registration order.  Plugin authors append to this via
#: :func:`register_icon_directory`.
_icon_providers: List[MenuIconProvider] = []

#: The shared widget icon set (weave/resources/widget_icons — the full
#: Tabler pack SyncButton et al. draw from) doubles as a menu-icon
#: source, registered lazily below so builders can reference any of its
#: stems ("eye", "settings", "trash", …) without per-plugin setup.
_WIDGET_ICON_DIR = Path(__file__).parent.parent / "resources" / "widget_icons"


def register_icon_directory(directory: Union[str, Path]) -> bool:
    """Add an SVG icon directory to the widget-menu icon search path.

    Each call creates (or reuses) a :class:`MenuIconProvider` pointing
    at *directory*.  The underlying ``SvgIconLoader`` registry de-
    duplicates by resolved path, so registering the same directory
    twice is cheap and harmless — both providers share one source
    cache.

    Built-in builders look up icons by stem (e.g. ``"cut"``, ``"copy"``,
    ``"chevron-up"``).  Drop SVGs with those names in any registered
    directory and they appear automatically; missing icons degrade
    silently to no icon.

    Resolution order in :func:`_icon`:

    1. Explicitly registered directories (this list, in registration
       order — plugins win over defaults).
    2. The canvas-menu singleton (always tried last as fallback so the
       default Weave icon set is available without any setup).

    Returns
    -------
    bool
        ``True`` on success, ``False`` if the directory does not exist
        (a warning is logged).
    """
    try:
        provider = MenuIconProvider(directory=directory)
    except FileNotFoundError as exc:
        log.warning(f"register_icon_directory: {exc}")
        return False
    _icon_providers.append(provider)
    log.debug(f"Widget-menu icon directory registered: '{directory}'")
    return True


def _default_provider() -> Optional[MenuIconProvider]:
    """Return the process-wide canvas-menu icon provider, if available.

    This is the same singleton the canvas context-menu system uses, so
    widget menus and canvas menus share one icon set + one tinted-icon
    cache.  Returns ``None`` if the canvas hasn't initialised the
    provider yet.
    """
    return get_menu_icon_provider()  # no args → returns existing singleton


def _icon(name: str, color: Optional[str] = None) -> Optional[QIcon]:
    """Resolve an icon by stem across registered directories + canvas default.

    Walks ``_icon_providers`` first (plugin-registered, in order), then
    falls back to the canvas-menu singleton.  Returns ``None`` if no
    provider has *name* — callers handle this gracefully via the walrus
    pattern::

        if ic := _icon("cut"):
            action.setIcon(ic)

    Per-call colour override
    ------------------------
    Pass ``color`` as a hex string (``"#e74c3c"``, ``"#3498db"``, …) to
    tint *this one icon* differently from the rest of the menu.  Useful
    for semantic action colours like destructive (red) or affirmative
    (blue).  Cache keys include the colour, so other callers asking for
    the same icon at the default theme colour are unaffected.
    """
    # 1. Plugin-registered providers
    for provider in _icon_providers:
        if not provider.has(name):
            continue
        try:
            ic = provider.get_or_none(name, color=color)
            if ic is not None:
                return ic
        except Exception as exc:
            log.debug(f"icon provider failed for '{name}': {exc}")

    # 2. Canvas-menu singleton (default fallback)
    default = _default_provider()
    if default is not None and default.has(name):
        try:
            return default.get_or_none(name, color=color)
        except Exception as exc:
            log.debug(f"default icon provider failed for '{name}': {exc}")

    # 3. Shared widget icon set — true last resort, so the curated
    #    menu_icons and any plugin directories always win for shared stems.
    fallback = _widget_icon_fallback()
    if fallback is not None and fallback.has(name):
        try:
            return fallback.get_or_none(name, color=color)
        except Exception as exc:
            log.debug(f"widget icon provider failed for '{name}': {exc}")

    return None


_widget_icon_provider: Optional[MenuIconProvider] = None


def _widget_icon_fallback() -> Optional[MenuIconProvider]:
    """Lazily create the widget-icon fallback provider (or None)."""
    global _widget_icon_provider
    if _widget_icon_provider is None and _WIDGET_ICON_DIR.is_dir():
        try:
            _widget_icon_provider = MenuIconProvider(directory=_WIDGET_ICON_DIR)
        except FileNotFoundError as exc:
            log.debug(f"widget icon fallback unavailable: {exc}")
    return _widget_icon_provider


def _icon_in(
    providers: List[MenuIconProvider],
    name: str,
    color: Optional[str] = None,
) -> Optional[QIcon]:
    """Resolve an icon against an explicit list of providers.

    Use this from a custom builder that holds its own dedicated
    :class:`MenuIconProvider` instances — typically created at plugin
    import time and closed over by the builder::

        from weave.themes.menu_icons import MenuIconProvider
        from weave.widgetcore.menus import register, _icon_in

        _MY_PRIMARY  = MenuIconProvider("/plugin/icons/primary")
        _MY_FALLBACK = MenuIconProvider("/plugin/icons/fallback")

        def _build_my_widget_menu(widget, binding, canvas):
            menu = QMenu()
            providers = [_MY_PRIMARY, _MY_FALLBACK]
            zap = QAction("Zap", menu)
            if ic := _icon_in(providers, "zap", color="#e74c3c"):
                zap.setIcon(ic)
            menu.addAction(zap)
            ...
            return menu

        register(MyCustomWidget, _build_my_widget_menu)

    Like :func:`_icon`, walks the list in order, first hit wins.  Does
    **not** fall back to the canvas-menu singleton — the call is
    explicit and bounded to *providers*.  If you also want the default
    fallback, append ``_default_provider()`` to your list.

    Parameters
    ----------
    providers
        Explicit, ordered list of providers to search.
    name
        Icon stem (case-insensitive, no extension).
    color
        Optional per-call hex colour override.
    """
    for provider in providers:
        if not provider.has(name):
            continue
        try:
            ic = provider.get_or_none(name, color=color)
            if ic is not None:
                return ic
        except Exception as exc:
            log.debug(f"icon provider failed for '{name}': {exc}")
    return None


# ============================================================================
# Clipboard format helpers
# ============================================================================

_PRIMITIVE_TYPES = (int, float, bool, str)


def _is_1d_primitive_seq(value: Any) -> bool:
    if not isinstance(value, (list, tuple)):
        return False
    return all(
        isinstance(item, _PRIMITIVE_TYPES) or item is None
        for item in value
    )


def _is_2d_primitive_seq(value: Any) -> bool:
    if not isinstance(value, (list, tuple)) or not value:
        return False
    return all(_is_1d_primitive_seq(row) for row in value)


def _maybe_numpy_to_list(value: Any) -> Any:
    """Convert numpy ndarrays to nested lists; pass everything else through."""
    if (
        hasattr(value, "tolist")
        and callable(value.tolist)
        and value.__class__.__module__.startswith("numpy")
    ):
        try:
            return value.tolist()
        except Exception:
            return value
    return value


def encode_for_clipboard(value: Any) -> str:
    """Serialise *value* into Excel-friendly clipboard text."""
    if value is None:
        return ""

    value = _maybe_numpy_to_list(value)

    # bool MUST precede int — bool is a subclass of int.
    if isinstance(value, bool):
        return "True" if value else "False"
    if isinstance(value, _PRIMITIVE_TYPES):
        return str(value)

    if _is_2d_primitive_seq(value):
        buf = io.StringIO()
        writer = csv.writer(buf, dialect=_LIST_DIALECT, lineterminator="\n")
        for row in value:
            writer.writerow(["" if x is None else x for x in row])
        return buf.getvalue().rstrip("\n")

    if _is_1d_primitive_seq(value):
        buf = io.StringIO()
        csv.writer(buf, dialect=_LIST_DIALECT, lineterminator="\n").writerow(
            ["" if x is None else x for x in value]
        )
        return buf.getvalue().rstrip("\n")

    # Fallback: JSON
    try:
        return json.dumps(value, ensure_ascii=False, separators=(",", ":"))
    except (TypeError, ValueError):
        return str(value)


def decode_from_clipboard(text: str) -> Any:
    """Parse clipboard text back into a Python value.

    Resolution order: JSON → CSV → coerced scalar.
    """
    if text == "":
        return None

    # 1. JSON — covers dicts, structured lists, primitives.
    try:
        return json.loads(text)
    except (ValueError, TypeError):
        pass

    # 2. CSV — single line → 1D list, multi-line → 2D list.
    delim = _LIST_DIALECT.delimiter
    if delim in text or "\n" in text:
        try:
            reader = csv.reader(io.StringIO(text), dialect=_LIST_DIALECT)
            rows = [[_coerce_scalar(cell) for cell in row] for row in reader]
            if not rows:
                return text
            if len(rows) == 1:
                return rows[0]
            return rows
        except csv.Error:
            pass

    # 3. Plain scalar with light coercion.
    return _coerce_scalar(text)


def _coerce_scalar(text: str) -> Any:
    """Best-effort scalar coercion: int → float → bool → str."""
    if text == "":
        return ""
    try:
        return int(text)
    except ValueError:
        pass
    try:
        return float(text)
    except ValueError:
        pass
    lower = text.strip().lower()
    if lower in ("true", "false"):
        return lower == "true"
    return text


# ============================================================================
# Common menu actions — Copy / Paste value
# ============================================================================

def _add_copy_paste(
    menu: QMenu,
    widget: QWidget,
    binding: WidgetBinding,
    *,
    paste_enabled: bool = True,
) -> None:
    """Append separator + Copy / Paste value to *menu*.

    Icon stems used: ``clipboard-copy``, ``clipboard-paste``.
    """
    if menu.actions():
        menu.addSeparator()

    copy_action = QAction("Copy value", menu)
    if ic := _icon("copy-plus"):
        copy_action.setIcon(ic)
    copy_action.triggered.connect(lambda: _do_copy(widget))
    menu.addAction(copy_action)

    paste_action = QAction("Paste value", menu)
    if ic := _icon("clipboard-data"):
        paste_action.setIcon(ic)
    paste_action.setEnabled(paste_enabled)
    paste_action.triggered.connect(lambda: _do_paste(widget))
    menu.addAction(paste_action)


def _do_copy(widget: QWidget) -> None:
    try:
        value = generic_get(widget, default=None)
    except Exception as exc:
        log.warning(f"Copy failed for {type(widget).__name__}: {exc}")
        return
    QGuiApplication.clipboard().setText(encode_for_clipboard(value))


def _do_paste(widget: QWidget) -> None:
    text = QGuiApplication.clipboard().text()
    value = decode_from_clipboard(text)
    try:
        generic_set(widget, value, block_signals=False)
    except Exception as exc:
        log.warning(f"Paste failed for {type(widget).__name__}: {exc}")


# ============================================================================
# Per-widget-type builders
# ============================================================================
#
# Standard icon stems used by built-in builders:
#
#   Text editing:   cut, copy, clipboard, square-mouse-pointer
#   Numeric step:   chevron-up, chevron-down
#   Slider extents: chevrons-left, chevrons-right
#   Restore:        rotate-ccw
#   Choices:        list
#   Toggle:         check-square
#   Plot controls:  maximize, refresh-cw, move-horizontal,
#                   move-vertical, download
#   Value clip:     clipboard-copy, clipboard-paste
#
# Drop SVGs with these names into any registered directory (or the
# canvas-menu directory) and the icons appear.  Missing icons degrade
# silently — no icon, just the action label.

def _build_lineedit_menu(widget: QLineEdit, binding, canvas) -> QMenu:
    menu = QMenu()
    has_sel = widget.hasSelectedText()
    cb_text = QGuiApplication.clipboard().text()
    read_only = widget.isReadOnly()

    cut = QAction("Cut", menu)
    cut.setShortcut("Ctrl+X")
    cut.setEnabled(has_sel and not read_only)
    cut.triggered.connect(widget.cut)
    if ic := _icon("cut"):
        cut.setIcon(ic)
    menu.addAction(cut)

    copy = QAction("Copy", menu)
    copy.setShortcut("Ctrl+C")
    copy.setEnabled(has_sel)
    copy.triggered.connect(widget.copy)
    if ic := _icon("copy"):
        copy.setIcon(ic)
    menu.addAction(copy)

    paste = QAction("Paste", menu)
    paste.setShortcut("Ctrl+V")
    paste.setEnabled(bool(cb_text) and not read_only)
    paste.triggered.connect(widget.paste)
    if ic := _icon("clipboard"):
        paste.setIcon(ic)
    menu.addAction(paste)

    menu.addSeparator()
    select_all = QAction("Select All", menu)
    select_all.setShortcut("Ctrl+A")
    select_all.setEnabled(bool(widget.text()))
    select_all.triggered.connect(widget.selectAll)
    if ic := _icon("scan-position"):
        select_all.setIcon(ic)
    menu.addAction(select_all)

    _add_copy_paste(menu, widget, binding, paste_enabled=not read_only)
    return menu


def _build_textedit_menu(widget, binding, canvas) -> QMenu:
    """Shared builder for QTextEdit and QPlainTextEdit."""
    menu = QMenu()
    has_sel = widget.textCursor().hasSelection()
    cb_text = QGuiApplication.clipboard().text()
    read_only = widget.isReadOnly()

    cut = QAction("Cut", menu)
    cut.setShortcut("Ctrl+X")
    cut.setEnabled(has_sel and not read_only)
    cut.triggered.connect(widget.cut)
    if ic := _icon("cut"):
        cut.setIcon(ic)
    menu.addAction(cut)

    copy = QAction("Copy", menu)
    copy.setShortcut("Ctrl+C")
    copy.setEnabled(has_sel)
    copy.triggered.connect(widget.copy)
    if ic := _icon("copy"):
        copy.setIcon(ic)
    menu.addAction(copy)

    paste = QAction("Paste", menu)
    paste.setShortcut("Ctrl+V")
    paste.setEnabled(bool(cb_text) and not read_only)
    paste.triggered.connect(widget.paste)
    if ic := _icon("clipboard"):
        paste.setIcon(ic)
    menu.addAction(paste)

    menu.addSeparator()
    select_all = QAction("Select All", menu)
    select_all.setShortcut("Ctrl+A")
    select_all.triggered.connect(widget.selectAll)
    if ic := _icon("scan-position"):
        select_all.setIcon(ic)
    menu.addAction(select_all)

    _add_copy_paste(menu, widget, binding, paste_enabled=not read_only)
    return menu


def _build_spinbox_menu(widget: QAbstractSpinBox, binding, canvas) -> QMenu:
    menu = QMenu()
    read_only = widget.isReadOnly()

    step_up = QAction("Step Up", menu)
    step_up.setEnabled(not read_only)
    step_up.triggered.connect(widget.stepUp)
    if ic := _icon("chevron-up"):
        step_up.setIcon(ic)
    menu.addAction(step_up)

    step_down = QAction("Step Down", menu)
    step_down.setEnabled(not read_only)
    step_down.triggered.connect(widget.stepDown)
    if ic := _icon("chevron-down"):
        step_down.setIcon(ic)
    menu.addAction(step_down)

    if binding.default is not None:
        menu.addSeparator()
        reset = QAction(f"Reset to default ({binding.default})", menu)
        reset.setEnabled(not read_only)
        reset.triggered.connect(lambda: generic_set(widget, binding.default))
        if ic := _icon("restore"):
            reset.setIcon(ic)
        menu.addAction(reset)

    _add_copy_paste(menu, widget, binding, paste_enabled=not read_only)
    return menu


def _build_slider_menu(widget: QAbstractSlider, binding, canvas) -> QMenu:
    menu = QMenu()

    minimum = QAction(f"Minimum  ({widget.minimum()})", menu)
    minimum.triggered.connect(lambda: widget.setValue(widget.minimum()))
    if ic := _icon("chevrons-left"):
        minimum.setIcon(ic)
    menu.addAction(minimum)

    maximum = QAction(f"Maximum  ({widget.maximum()})", menu)
    maximum.triggered.connect(lambda: widget.setValue(widget.maximum()))
    if ic := _icon("chevrons-right"):
        maximum.setIcon(ic)
    menu.addAction(maximum)

    if binding.default is not None:
        menu.addSeparator()
        reset = QAction(f"Reset to default ({binding.default})", menu)
        reset.triggered.connect(lambda: generic_set(widget, binding.default))
        if ic := _icon("restore"):
            reset.setIcon(ic)
        menu.addAction(reset)

    _add_copy_paste(menu, widget, binding)
    return menu


def _build_combobox_menu(widget: QComboBox, binding, canvas) -> QMenu:
    menu = QMenu()
    current_idx = widget.currentIndex()
    count = widget.count()

    if count > 0:
        choose = menu.addMenu("Choose…")
        if ic := _icon("list"):
            choose.setIcon(ic)
        for i in range(count):
            label = widget.itemText(i)
            action = QAction(label, choose)
            action.setCheckable(True)
            action.setChecked(i == current_idx)
            action.triggered.connect(
                lambda _checked=False, idx=i: widget.setCurrentIndex(idx)
            )
            choose.addAction(action)

    if binding.default is not None:
        menu.addSeparator()
        reset = QAction(f"Reset to default ({binding.default})", menu)
        reset.triggered.connect(lambda: generic_set(widget, binding.default))
        if ic := _icon("restore"):
            reset.setIcon(ic)
        menu.addAction(reset)

    _add_copy_paste(menu, widget, binding)
    return menu


def _build_checkbox_menu(widget: QCheckBox, binding, canvas) -> QMenu:
    menu = QMenu()

    toggle = QAction("Toggle", menu)
    toggle.triggered.connect(widget.toggle)
    if ic := _icon("square-check"):
        toggle.setIcon(ic)
    menu.addAction(toggle)

    if binding.default is not None:
        menu.addSeparator()
        default_label = "On" if binding.default else "Off"
        reset = QAction(f"Reset to default ({default_label})", menu)
        reset.triggered.connect(lambda: generic_set(widget, binding.default))
        if ic := _icon("restore"):
            reset.setIcon(ic)
        menu.addAction(reset)

    _add_copy_paste(menu, widget, binding)
    return menu


def _build_label_menu(widget: QLabel, binding, canvas) -> QMenu:
    """Read-only display widget — Copy only."""
    menu = QMenu()
    _add_copy_paste(menu, widget, binding, paste_enabled=False)
    return menu


def _build_progressbar_menu(widget: QProgressBar, binding, canvas) -> QMenu:
    """Read-only display widget — Copy only."""
    menu = QMenu()
    _add_copy_paste(menu, widget, binding, paste_enabled=False)
    return menu


def _build_pyqtgraph_menu(widget, binding, canvas) -> QMenu:
    """Replaces pyqtgraph's native plot context menu entirely.

    Targets ``pyqtgraph.GraphicsView`` and its subclasses (PlotWidget,
    GraphicsLayoutWidget).  Drives the underlying ViewBox through its
    public API rather than poking pyqtgraph's lazy menu.
    """
    menu = QMenu()
    view_box = _resolve_pyqtgraph_view_box(widget)

    if view_box is not None:
        auto = QAction("Auto Range", menu)
        auto.triggered.connect(lambda: view_box.enableAutoRange())
        if ic := _icon("scan-eye"):
            auto.setIcon(ic)
        menu.addAction(auto)

        reset = QAction("Reset View", menu)
        reset.triggered.connect(lambda: view_box.autoRange())
        if ic := _icon("restore"):
            reset.setIcon(ic)
        menu.addAction(reset)

        menu.addSeparator()

        x_auto = QAction("Auto X", menu)
        x_auto.triggered.connect(lambda: view_box.enableAutoRange(axis="x"))
        if ic := _icon("arrow-autofit-width"):
            x_auto.setIcon(ic)
        menu.addAction(x_auto)

        y_auto = QAction("Auto Y", menu)
        y_auto.triggered.connect(lambda: view_box.enableAutoRange(axis="y"))
        if ic := _icon("arrow-autofit-height"):
            y_auto.setIcon(ic)
        menu.addAction(y_auto)

    if menu.actions():
        menu.addSeparator()
    export = QAction("Export…", menu)
    export.triggered.connect(lambda: _pyqtgraph_export(widget))
    if ic := _icon("file-export"):
        export.setIcon(ic)
    menu.addAction(export)

    # Plot widgets are read-only from the value-port perspective.
    _add_copy_paste(menu, widget, binding, paste_enabled=False)
    return menu


def _resolve_pyqtgraph_view_box(widget):
    """Best-effort discovery of the primary ViewBox in a pyqtgraph view."""
    try:
        # PlotWidget exposes getPlotItem().
        if hasattr(widget, "getPlotItem"):
            pi = widget.getPlotItem()
            if pi is not None and hasattr(pi, "getViewBox"):
                return pi.getViewBox()
        # GraphicsLayoutWidget exposes .ci (the central GraphicsLayout).
        ci = getattr(widget, "ci", None)
        if ci is not None and hasattr(ci, "items"):
            for item in ci.items:
                if hasattr(item, "getViewBox"):
                    return item.getViewBox()
    except Exception as exc:
        log.debug(f"ViewBox resolution failed: {exc}")
    return None


def _pyqtgraph_export(widget) -> None:
    """Open pyqtgraph's standard exporter dialog."""
    try:
        scene = widget.scene() if hasattr(widget, "scene") else None
        if scene is not None and hasattr(scene, "showExportDialog"):
            scene.showExportDialog()
            return
        # Fallback: image exporter
        from pyqtgraph.exporters import ImageExporter
        ImageExporter(widget).export()
    except Exception as exc:
        log.warning(f"pyqtgraph export failed: {exc}")


# ============================================================================
# Registry
# ============================================================================

WidgetMenuBuilder = Callable[[QWidget, WidgetBinding, "Canvas"], Optional[QMenu]]

_REGISTRY: List[Tuple[Type[QWidget], WidgetMenuBuilder]] = []


def register(widget_cls: Type[QWidget], builder: WidgetMenuBuilder) -> None:
    """Register *builder* as the menu factory for *widget_cls*.

    Order matters: most specific class first.  ``build_for`` walks the
    registry in registration order, isinstance-matching, and the first
    hit wins.
    """
    _REGISTRY.append((widget_cls, builder))


def build_for(
    widget: QWidget,
    binding: WidgetBinding,
    canvas,
) -> Optional[QMenu]:
    """Look up the menu builder for *widget* (with isinstance/MRO fallback)."""
    for cls, builder in _REGISTRY:
        if isinstance(widget, cls):
            try:
                return builder(widget, binding, canvas)
            except Exception as exc:
                log.warning(
                    f"Widget menu builder for {cls.__name__} failed: {exc}"
                )
                return None
    return None


# ============================================================================
# Default registrations — most specific first
# ============================================================================

# pyqtgraph types take priority over QGraphicsView (they're subclasses).
if _PYQTGRAPH_AVAILABLE and _PgGraphicsView is not None:
    register(_PgGraphicsView, _build_pyqtgraph_menu)

# Stock Qt widgets — concrete types first, abstract bases as fallbacks.
register(QLineEdit, _build_lineedit_menu)
register(QPlainTextEdit, _build_textedit_menu)
register(QTextEdit, _build_textedit_menu)
register(QAbstractSpinBox, _build_spinbox_menu)   # QSpinBox, QDoubleSpinBox
register(QAbstractSlider, _build_slider_menu)     # QSlider, QScrollBar, QDial
register(QComboBox, _build_combobox_menu)
register(QCheckBox, _build_checkbox_menu)
register(QProgressBar, _build_progressbar_menu)
register(QLabel, _build_label_menu)
