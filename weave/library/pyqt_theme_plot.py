# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

pyqt_theme_plot.py
------------------
A line plot of incoming arrays: one series per row of ``Y``, against
``X`` when it is as long.

Declarative node (``docs/DECLARATIVE_NODES.md``): no Qt imports.  The
plot is a ``Display(format="plot")``; Qt draws it with the theme-aware
pyqtgraph widget in ``weave.widgets.theme_plot``, GPUI with its own plot.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

import numpy as np

from weave.engine.enums import VerticalSizePolicy
from weave.logger import get_logger
from weave.registry import register_node
from weave.spec import ComputeContext, Display, Execution, Input, NodeDef

log = get_logger("ThemeAwarePlot")

_EMPTY: Dict[str, Any] = {"x": None, "ys": []}


def plot_value(x_raw: Any, y_raw: Any) -> Dict[str, Any]:
    """The plot display's value for inputs *x_raw* / *y_raw*:
    ``{"x": [...] or None, "ys": [[...], ...]}``, as plain lists.

    A scalar ``Y`` is one point, a 1-D ``Y`` one series, a 2-D ``Y`` one
    series per row, anything deeper flattened to one series.  ``X`` is
    flattened; one that cannot be read as numbers is dropped.
    """
    if y_raw is None:
        return dict(_EMPTY)
    x = None
    if x_raw is not None:
        try:
            x = np.asanyarray(x_raw, dtype=float).flatten().tolist()
        except Exception:
            pass
    ys: List[List[float]] = []
    try:
        y = np.asanyarray(y_raw, dtype=float)
        if y.ndim == 0:
            ys = [[float(y.item())]]
        elif y.ndim == 1:
            ys = [y.tolist()]
        elif y.ndim == 2:
            ys = [row.tolist() for row in y]
        else:
            ys = [y.flatten().tolist()]
    except Exception as exc:
        log.warning(f"ThemePlot compute exception: {exc}")
    return {"x": x, "ys": ys}


@register_node
class PyQtPlotNode(NodeDef):
    """Renders incoming arrays into a theme-responsive 2D line plot."""

    node_class:           ClassVar[str]                 = "NumPy"
    node_subclass:        ClassVar[str]                 = "Display"
    node_name:            ClassVar[Optional[str]]       = "PyQt Graph"
    node_description:     ClassVar[Optional[str]]       = "Multi-series plot using shared themes."
    node_tags:            ClassVar[List[str]]           = ["plot", "graph", "pyqtgraph", "theme"]
    node_icon:            ClassVar[Optional[str]]       = "chart-line"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.GROW_ONLY

    execution = Execution.THREADED
    inputs = (Input("X", "ndarray"), Input("Y", "ndarray"))
    controls = (Display("plot_data", None, default=_EMPTY, format="plot"),)

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        if ctx.is_cancelled():
            return {}
        ctx.display("plot_data", plot_value(inputs.get("X"), inputs.get("Y")))
        return {}
