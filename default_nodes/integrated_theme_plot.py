# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

integrated_theme_plot.py
------------------------
A self-contained implementation of a theme-aware PyQtGraph node.
Combines style registration, widget logic, and threaded node processing.
"""

from __future__ import annotations

import numpy as np
import pyqtgraph as pg
from dataclasses import dataclass
from typing import Any, Dict, List, Optional, ClassVar

from PySide6.QtGui import QColor
from PySide6.QtCore import Property, Signal
from PySide6.QtWidgets import QFormLayout

from weave.stylemanager import StyleManager
from weave.themes.style_registry import register_style_category
from weave.panel import MirrorContract
from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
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
    grid_color:         Optional[List[int]] = None
    primary_line_color: Optional[List[int]] = None

_PLOTSTYLE_DARK_DEFAULTS: Dict[str, Any] = {
    "bg_color":           [22, 25, 30, 255],     
    "fg_color":           [220, 222, 230, 255],  
    "axis_color":         [90, 96, 110, 255],    
    "grid_color":         [40, 44, 52, 255],     
    "primary_line_color": [97, 175, 239, 255],   
}

_PLOTSTYLE_THEME_OVERRIDES: Dict[str, Dict[str, Any]] = {
    "light": {
        "bg_color":           [253, 253, 253, 255],
        "fg_color":           [40, 42, 54, 255],
        "axis_color":         [150, 155, 165, 255],
        "grid_color":         [230, 235, 240, 255],
        "primary_line_color": [40, 80, 180, 255],
    },
    "midnight": {
        "bg_color":           [12, 14, 22, 255],
        "primary_line_color": [110, 190, 255, 255],
    },
}

PLOTSTYLE = register_style_category(
    name="PLOTSTYLE",
    schema_cls=PlotStyleSchema,
    defaults=_PLOTSTYLE_DARK_DEFAULTS,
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

class ThemeAwarePlotWidget(pg.PlotWidget):
    """Theme-aware ``pyqtgraph.PlotWidget`` with Weave contract support."""

    value_changed = Signal(object)

    __mirror__ = MirrorContract(
        clone=lambda src, _b: ThemeAwarePlotWidget(), 
        shared_model=False,
        # Explicit contract for widgetcore_adapter.py (Resolution Step 1)
        value_signal="value_changed",
        read_value=lambda widget: widget.get_value(),
        write_value=lambda widget, val: widget.set_value(val)
    )

    def __init__(self, parent=None, background='default', plotItem=None, **kargs):
        super().__init__(parent=parent, background=background, plotItem=plotItem, **kargs)
        
        self._curves: List[pg.PlotDataItem] = []
        self._current_data: Any = None  
        
        # Default UI tweaks
        self.showGrid(x=True, y=True, alpha=0.3)
        self.getPlotItem().setMenuEnabled(False)
        self.enableAutoRange()
        
        self._apply_theme()
        StyleManager.instance().register(self, PLOTSTYLE)

    def get_value(self) -> Any:
        return self._current_data

    def set_value(self, value: Any) -> None:
        """Update data in-place to preserve view bounds and performance."""
        self._current_data = value
        
        if value is None:
            self.clear_plot()
            self.value_changed.emit(self._current_data)
            return
            
        try:
            if isinstance(value, dict) and 'ys' in value:
                x = value.get("x")
                ys = value.get("ys", [])
                
                # Dynamic curve management safely bypassing wrapper methods
                while len(self._curves) < len(ys):
                    pen = self._get_pen_for_series(len(self._curves))
                    curve = pg.PlotDataItem(pen=pen)
                    self.getPlotItem().addItem(curve)
                    self._curves.append(curve)
                    
                while len(self._curves) > len(ys):
                    curve = self._curves.pop()
                    self.getPlotItem().removeItem(curve)
                    
                # Update existing items in-place (avoids resetting AutoRange viewport)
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
        line_color = _to_qcolor(sm.get(PLOTSTYLE, "primary_line_color"), "blue")
        
        h, s, l, a = line_color.getHslF()
        # Golden ratio shift for distinct series colors
        h = (h + (index * 0.618033988749895)) % 1.0  
        derived_color = QColor.fromHslF(h, s, l, a)
        return pg.mkPen(color=derived_color, width=2)

# --- 3. Node Integration ---

@register_node
class ThemeAwarePlotNode(ThreadedNode):
    """
    Renders incoming arrays into a theme-responsive 2D line plot.
    """
    node_class:           ClassVar[str]                 = "NumPy"
    node_subclass:        ClassVar[str]                 = "Display"
    node_name:            ClassVar[Optional[str]]       = "Theme Plot"
    node_description:     ClassVar[Optional[str]]       = "Multi-series plot using shared themes."
    node_tags:            ClassVar[Optional[List[str]]] = ["plot", "graph", "pyqtgraph", "theme"]
    node_icon:            ClassVar[Optional[str]]       = "chart-line"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.GROW_ONLY

    def __init__(self, title: str = "Line Plot", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("X", datatype="ndarray")
        self.add_input("Y", datatype="ndarray")

        form = QFormLayout()
        form.setContentsMargins(2, 2, 2, 2)
        form.setSpacing(0)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self._plot_widget = ThemeAwarePlotWidget()
        self._plot_widget.setMinimumHeight(240)
        form.addRow(self._plot_widget)

        self._widget_core.register_widget(
            "plot_data", self._plot_widget,
            role=PortRole.INTERNAL, 
            datatype="dict", 
            default={"x": None, "ys": []},
            add_to_layout=False, 
            policy=TRANSIENT
        )

        self.set_content_widget(self._widget_core)
        
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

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
                # Force float array mapping so pyqtgraph does not fail silently on objects
                x_data = np.asanyarray(x_raw, dtype=float).flatten()
            except Exception: 
                pass

        ys_data = []
        try:
            # Enforce native float mapping for stable curve updates
            y_arr = np.asanyarray(y_raw, dtype=float)
            if y_arr.ndim == 0:
                ys_data = [np.array([y_arr.item()], dtype=float)]
            elif y_arr.ndim == 1:
                ys_data = [y_arr]
            elif y_arr.ndim == 2:
                # Plot each row as a separate series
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
            # push_display triggers the generic_set in widgetcore_adapter.py
            self._widget_core.push_display("plot_data", data)

    def cleanup(self) -> None:
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()