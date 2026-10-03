# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

integrated_theme_plot.py
------------------------
A self-contained implementation of a theme-aware PyQtGraph node.
Combines style registration, widget logic, and threaded node processing.
"""

from __future__ import annotations

import numpy as np
import pyqtgraph as pg
from dataclasses import dataclass
from typing import Any, Dict, List, Optional, ClassVar, Sequence

from PySide6.QtGui import QColor, QCursor
from PySide6.QtCore import Property, Signal, Qt, QTimer
from PySide6.QtWidgets import QVBoxLayout, QSizePolicy


from weave.themes.styles import StyleManager, StyleCategory
from weave.themes.style_registry import register_style_category
from lace.color_science import contrast_ratio

from weave.themes.basic_themes import (
    Palette, geometry_tone, hue_palette, mix_rgb, palette_of, per_basic_theme,
)
from weave.panel import MirrorContract
from weave.node.base import VerticalSizePolicy
from weave.node.threaded import ThreadedNode
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import TRANSIENT
from weave.logger import get_logger

log = get_logger("ThemeAwarePlot")

# --- 1. Style Definition ---

@dataclass
class PlotStyleSchema:
    bg_color:           Optional[List[int]] = None
    fg_color:           Optional[List[int]] = None
    axis_color:         Optional[List[int]] = None
    primary_line_color: Optional[List[int]] = None
    #: One colour per series, cycled; the first is the primary line.
    series_colors:      Optional[List[List[int]]] = None
    line_width:         float = 2.0


#: Series hues, as many as a plot usually carries.  Walked with a
#: stride of 3 (coprime to 8), so neighbouring series sit 135° apart.
SERIES_COUNT = 8
_SERIES_STRIDE = 3
#: Every line against the plot's ground, as for traces on the canvas.
SERIES_CONTRAST = 3.0


def _stand_off(c: List[int], bg: Sequence[int], light_ground: bool) -> List[int]:
    """*c* darkened (light ground) or lightened (dark ground) in HSV value
    and saturation until it reaches ``SERIES_CONTRAST`` against *bg*."""
    out = list(c)
    target = [0, 0, 0, 255] if light_ground else [255, 255, 255, 255]
    t = 0.0
    while contrast_ratio(out[:3], bg[:3]) < SERIES_CONTRAST and t < 1.0:
        t += 0.05
        out = mix_rgb(c, target, t)
    return out


def _plot_colours(name: str, p: Palette, neo: bool) -> Dict[str, Any]:
    """Plot colours from a Lace basic palette: the ground is the canvas
    base (the page surface on light themes); the series start at the
    accent and spread round the hue circle, toned like the theme's
    headers and traces (a notch more vivid on Neo), each standing off
    the ground."""
    bg = p.surface if p.is_light else p.base
    hues = geometry_tone(hue_palette(p.accent, SERIES_COUNT), neo)
    order = [(i * _SERIES_STRIDE) % SERIES_COUNT for i in range(SERIES_COUNT)]
    series = [_stand_off(hues[i], bg, p.is_light) for i in order]
    return {
        "bg_color":           list(bg),
        "fg_color":           list(p.text),
        "axis_color":         mix_rgb(p.text, bg, 0.55),
        "primary_line_color": series[0],
        "series_colors":      series,
        "line_width":         2.5 if neo else 2.0,
    }


_PLOTSTYLE_THEME_OVERRIDES: Dict[str, Dict[str, Any]] = per_basic_theme(_plot_colours)

PLOTSTYLE = register_style_category(
    name="PLOTSTYLE",
    schema_cls=PlotStyleSchema,
    # Outside the built-in themes (a plugin's own): the basic dark look.
    defaults=_plot_colours("dark", palette_of("dark"), False),
    theme_overrides=_PLOTSTYLE_THEME_OVERRIDES,
)

def _to_qcolor(val: Any, default: str) -> QColor:
    """Safe conversion utility for Weave style properties."""
    if isinstance(val, QColor):
        return val
    if isinstance(val, (list, tuple)) and len(val) >= 3:
        r, g, b = val[:3]
        a = val[3] if len(val) == 4 else 255
        return QColor(r, g, b, a)
    return QColor(default)

# --- 2. Custom Widget Logic ---

class ZoomBoxViewBox(pg.ViewBox):
    """ViewBox that adds a **Ctrl+LeftButton** rubber-band zoom rectangle.

    Coexists with the normal gestures instead of replacing them: a plain
    left-drag still pans, a right-drag still scales/zooms, the wheel still
    zooms.  Holding Ctrl while left-dragging temporarily switches the box to
    pyqtgraph's ``RectMode`` for that one drag, so releasing zooms the view to
    the drawn rectangle.  The persistent ``mouseMode`` is left untouched.

    The rubber-band rectangle is themed rather than pyqtgraph's default yellow:
    set :attr:`box_color_provider` to a callable returning a ``QColor`` (the
    node points it at its header colour) and the box is restyled to that colour
    at the start of each box-zoom drag — read live, so it always tracks the
    current theme / per-node colour with no change bookkeeping.
    """

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.box_color_provider = None

    def _style_scale_box(self) -> None:
        provider = self.box_color_provider
        if provider is None:
            return
        try:
            color = provider()
        except Exception:
            return
        if color is None:
            return
        box = self.rbScaleBox  # lazily created + added to the pg scene
        pen_color = QColor(color)
        pen_color.setAlpha(255)
        fill = QColor(color)
        fill.setAlpha(60)
        box.setPen(pg.mkPen(pen_color, width=1))
        box.setBrush(pg.mkBrush(fill))

    def mouseDragEvent(self, ev, axis=None):
        if ev.button() == Qt.MouseButton.LeftButton:
            if ev.isStart():
                self._ctrl_box_zoom = bool(
                    ev.modifiers() & Qt.KeyboardModifier.ControlModifier)
                if self._ctrl_box_zoom:
                    self._style_scale_box()
            if getattr(self, "_ctrl_box_zoom", False):
                saved = self.state["mouseMode"]
                self.state["mouseMode"] = pg.ViewBox.RectMode
                try:
                    super().mouseDragEvent(ev, axis)
                finally:
                    self.state["mouseMode"] = saved
                return
        super().mouseDragEvent(ev, axis)


class ThemeAwarePlotWidget(pg.PlotWidget):
    """Theme-aware ``pyqtgraph.PlotWidget`` with Weave contract support."""

    value_changed = Signal(object)
    #: Emitted (with a global ``QPoint``) on a right-button *click* — not a
    #: right-button drag (which zooms). The node connects this to raise the
    #: weave widget context menu.
    context_menu_requested = Signal(object)

    #: Tells weave's scene-level contextMenuEvent to skip this widget: the plot
    #: raises its own menu from sigMouseClicked so RMB-drag zooming never fires
    #: a menu (see PlotWidgetContract and node guidelines §12.3).
    handles_own_context_menu = True

    __mirror__ = MirrorContract(
        clone=lambda src, _b: ThemeAwarePlotWidget(),
        shared_model=False,
        # Explicit contract for widgetcore_adapter.py (Resolution Step 1)
        value_signal="value_changed",
        read_value=lambda widget: widget.get_value(),
        write_value=lambda widget, val: widget.set_value(val)
    )

    def __init__(self, parent=None, background='default', plotItem=None, **kargs):
        # Use the Ctrl+drag zoom-box ViewBox unless the caller supplied one.
        if plotItem is None and 'viewBox' not in kargs:
            kargs['viewBox'] = ZoomBoxViewBox()
        super().__init__(parent=parent, background=background, plotItem=plotItem, **kargs)

        # FIX 1: Removed FullViewportUpdate to prevent repaint storms.
        # Qt defaults to LogicalBoundingRect/Minimal, which is safe for proxy embedding.

        # FIX 2: Explicit size policy to prevent layout thrashing in QGraphicsProxyWidget
        policy = QSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Expanding)
        policy.setHeightForWidth(False)
        self.setSizePolicy(policy)
        self.setMinimumSize(200, 150)

        self._curves: List[pg.PlotDataItem] = []
        self._current_data: Any = None

        # Default UI tweaks
        self.showGrid(x=True, y=True, alpha=0.3)
        # Disable pyqtgraph's own right-click menu; weave raises the widget
        # menu instead, from an RMB *click* only (see _on_scene_clicked).
        self.getPlotItem().setMenuEnabled(False)
        self.enableAutoRange()

        # pyqtgraph distinguishes an RMB click from an RMB drag (zoom) itself
        # and emits sigMouseClicked only for the click. Route that to the
        # weave context menu so a drag zooms with no menu, a click shows it.
        scene = self.scene()
        if scene is not None:
            scene.sigMouseClicked.connect(self._on_scene_clicked)

        self._apply_theme()
        StyleManager.instance().register(self, PLOTSTYLE)

    def _on_scene_clicked(self, ev) -> None:
        """Raise the weave widget menu on a right-button click.

        pyqtgraph only emits ``sigMouseClicked`` for a genuine click, never for
        a dragged button — so an RMB drag (which scales/zooms the view) never
        reaches here.  The menu request is deferred to the next event-loop turn
        so it opens after pyqtgraph finishes processing the release rather than
        re-entering from inside the event.

        The position comes from ``QCursor``, not from the event.  The plot is a
        ``QGraphicsView`` inside a ``QGraphicsProxyWidget``, so the ``screenPos``
        of its *inner* scene's event is computed by mapping through the embedded
        widget — a mapping that does not traverse the outer canvas transform.
        At 100% zoom the transform is the identity and the two agree, which is
        why this only ever looked right there; at any other zoom the menu opened
        offset from the cursor by the zoom error.  ``QCursor.pos()`` is the
        physical cursor and is immune to the transform — the same fix the
        widget-level menus already use (see ``folder_list``, ``file_tree``).
        """
        try:
            if ev.button() != Qt.MouseButton.RightButton:
                return
            global_pos = QCursor.pos()
        except Exception:
            return
        QTimer.singleShot(0, lambda: self.context_menu_requested.emit(global_pos))

    def get_value(self) -> Any:
        return self._current_data

    def set_value(self, value: Any) -> None:
        # FIX 5: Identity check to prevent redundant signal emissions and update cycles
        if value is self._current_data:
            return

        self._current_data = value

        if value is None:
            self.clear_plot()
            self.value_changed.emit(self._current_data)
            return

        try:
            if isinstance(value, dict) and 'ys' in value:
                x = value.get("x")
                ys = value.get("ys", [])

                while len(self._curves) < len(ys):
                    pen = self._get_pen_for_series(len(self._curves))
                    curve = pg.PlotDataItem(pen=pen)
                    self.getPlotItem().addItem(curve)
                    self._curves.append(curve)

                while len(self._curves) > len(ys):
                    curve = self._curves.pop()
                    self.getPlotItem().removeItem(curve)

                for i, y in enumerate(ys):
                    if y is None or len(y) == 0:
                        self._curves[i].setData(x=[], y=[])
                        continue

                    if x is not None and len(x) == len(y):
                        self._curves[i].setData(x=x, y=y)
                    else:
                        self._curves[i].setData(y=y)
            else:
                self.clear_plot()
                self.plot(value)
        except Exception as e:
            log.error(f"Failed to plot value: {e}")

        self.update()
        self.value_changed.emit(self._current_data)

    # Exposed as USER property as fallback (Resolution Step 3)
    value = Property(object, fget=get_value, fset=set_value, notify=value_changed, user=True)

    def plot(self, *args, **kargs) -> pg.PlotDataItem:
        if 'pen' not in kargs:
            kargs['pen'] = self._get_pen_for_series(len(self._curves))
        curve = pg.PlotDataItem(*args, **kargs)
        self.getPlotItem().addItem(curve)
        self._curves.append(curve)
        return curve

    def clear(self):
        self.clear_plot()

    def clear_plot(self):
        """Safely clear lines without calling super().clear() which may fail on GraphicsView."""
        self.getPlotItem().clear()
        self._curves.clear()

    def on_style_changed(self, category, changes: Dict[str, Any]) -> None:
        if category == PLOTSTYLE:
            self._apply_theme()

    def _apply_theme(self) -> None:
        sm = StyleManager.instance()
        bg = _to_qcolor(sm.get(PLOTSTYLE, "bg_color"), "black")
        self.setBackground(bg)

        fg = _to_qcolor(sm.get(PLOTSTYLE, "fg_color"), "white")
        ax = _to_qcolor(sm.get(PLOTSTYLE, "axis_color"), "gray")

        text_pen = pg.mkPen(fg)
        axis_pen = pg.mkPen(ax)

        plot_item = self.getPlotItem()
        for axis_name in ['left', 'bottom', 'top', 'right']:
            axis = plot_item.getAxis(axis_name)
            if axis:
                axis.setPen(axis_pen)
                axis.setTextPen(text_pen)

        for i, curve in enumerate(self._curves):
            curve.setPen(self._get_pen_for_series(i))

    def _get_pen_for_series(self, index: int) -> Any:
        sm = StyleManager.instance()
        width = float(sm.get(PLOTSTYLE, "line_width") or 2.0)
        series = sm.get(PLOTSTYLE, "series_colors") or []
        if series:
            color = _to_qcolor(series[index % len(series)], "blue")
        else:
            # A style without a series list: turn the primary round the
            # hue circle by the golden angle.
            color = _to_qcolor(sm.get(PLOTSTYLE, "primary_line_color"), "blue")
            h, s, l, a = color.getHslF()
            color = QColor.fromHslF((h + index * 0.618033988749895) % 1.0, s, l, a)
        return pg.mkPen(color=color, width=width)

# --- 3. Node Integration ---

@register_node
class PyQtPlotNode(ThreadedNode):
    """
    Renders incoming arrays into a theme-responsive 2D line plot.
    """
    node_class:           ClassVar[str]                 = "NumPy"
    node_subclass:        ClassVar[str]                 = "Display"
    node_name:            ClassVar[Optional[str]]       = "PyQt Graph"
    node_description:     ClassVar[Optional[str]]       = "Multi-series plot using shared themes."
    node_tags:            ClassVar[Optional[List[str]]] = ["plot", "graph", "pyqtgraph", "theme"]
    node_icon:            ClassVar[Optional[str]]       = "chart-line"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.GROW_ONLY

    def __init__(self, title: str = "PyQt Graph", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("X", datatype="ndarray")
        self.add_input("Y", datatype="ndarray")

        # FIX 4: Replaced QFormLayout with QVBoxLayout for single-widget simplicity & lower overhead
        layout = QVBoxLayout()
        layout.setContentsMargins(2, 2, 2, 2)
        layout.setSpacing(0)

        self._widget_core = WidgetCore(layout=layout)
        self._widget_core.set_node(self)

        self._plot_widget = ThemeAwarePlotWidget()
        # FIX 2: Set explicit minimum size to prevent 0x0 collapse in proxy
        self._plot_widget.setMinimumSize(280, 240)
        self._plot_widget.context_menu_requested.connect(self._show_widget_context_menu)
        # Theme the Ctrl+LMB zoom box to this node's header colour (read live at
        # drag time, so theme switches / colour overrides are reflected).
        vb = self._plot_widget.getPlotItem().getViewBox()
        if hasattr(vb, "box_color_provider"):
            vb.box_color_provider = self._zoom_box_color
        layout.addWidget(self._plot_widget)

        self._widget_core.register_widget(
            "plot_data", self._plot_widget,
            role=PortRole.INTERNAL,
            datatype="dict",
            default={"x": None, "ys": []},
            add_to_layout=False,
            policy=TRANSIENT
        )

        self.set_content_widget(self._widget_core)

        # FIX 3: Removed manual patch_proxy() call.
        # Proxy configuration must be handled by WidgetCore during creation/set_content_widget.
        # Manual patching after scene insertion causes state desync and lifecycle leaks.

        # Initial structural sync
        self.on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Convert inputs into a structure for the ThemeAwarePlotWidget."""
        if self.is_compute_cancelled():
            return {"plot_data": None}

        x_raw = inputs.get("X")
        y_raw = inputs.get("Y")

        if y_raw is None:
            return {"plot_data": {"x": None, "ys": []}}

        x_data = None
        if x_raw is not None:
            try:
                x_data = np.asanyarray(x_raw, dtype=float).flatten()
            except Exception:
                pass

        ys_data = []
        try:
            y_arr = np.asanyarray(y_raw, dtype=float)
            if y_arr.ndim == 0:
                ys_data = [np.array([y_arr.item()], dtype=float)]
            elif y_arr.ndim == 1:
                ys_data = [y_arr]
            elif y_arr.ndim == 2:
                for i in range(y_arr.shape[0]):
                    ys_data.append(y_arr[i, :])
            else:
                ys_data = [y_arr.flatten()]
        except Exception as e:
            log.warning(f"ThemePlot Compute exception: {e}")

        return {"plot_data": {"x": x_data, "ys": ys_data}}

    def on_evaluate_finished(self) -> None:
        """Sync back to UI and push to Mirror system."""
        super().on_evaluate_finished()
        data = self._get_cached_value("plot_data")
        if data is not None:
            self._widget_core.push_display("plot_data", data)

    def _zoom_box_color(self) -> QColor:
        """Colour for the Ctrl+LMB zoom box — this node's header colour,
        resolved through the theming engine.

        Uses the public :meth:`Node.get_header_color_index` and resolves that
        index against the **current** theme's ``header_color_palette``; a
        ``None`` index means the node uses the theme's default ``header_bg``.
        Nothing is cached and no node-chrome internals are touched —
        ``ZoomBoxViewBox`` calls this at the start of each box drag, so the box
        always reflects the live theme and any per-node colour override.
        """
        sm = StyleManager.instance()
        index = self.get_header_color_index()
        if index is not None:
            palette = sm.get(StyleCategory.NODE, "header_color_palette") or []
            if 0 <= index < len(palette):
                return QColor(_to_qcolor(palette[index], "gray"))
        return QColor(_to_qcolor(sm.get(StyleCategory.NODE, "header_bg"), "gray"))

    def _show_widget_context_menu(self, global_pos) -> None:
        """Raise the same weave widget menu the scene path would build.

        Driven by the plot widget's right-*click* signal (RMB drag zooms and
        never gets here).  Reuses ``build_for`` so any custom menu the user
        registered for the plot widget type — or the default copy/paste-value
        menu — appears, identical to a normal weave widget menu.
        """
        canvas = self.scene()
        if canvas is None:
            return
        try:
            from weave.widgetcore.menus import build_for
            binding = self._widget_core.get_binding("plot_data")
            menu = build_for(self._plot_widget, binding, canvas)
        except Exception as e:
            log.warning(f"Failed to build plot context menu: {e}")
            return
        if menu is not None:
            menu.exec(global_pos)

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup()
