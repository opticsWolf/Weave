# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

tableview.py
------------
Basic spreadsheet-style view node for NumPy arrays.

Declarative node (``docs/DECLARATIVE_NODES.md``): no Qt imports.  The
array itself is the ``Display(format="table")`` value: it is not turned
into rows of text, and a view reads only the cells it draws
(:mod:`weave.widgets.table_source`), so the whole array is shown however
large it is.  The layout is the hand-written table's: a scalar as one
cell, a 1-D array as one column, N-D arrays with their trailing
dimensions flattened into columns.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

import numpy as np

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import ComputeContext, Display, Execution, Input, NodeDef


@register_node
class NumpyTableViewNode(NodeDef):
    """Renders an incoming array as a scrollable 2-D table."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Display"
    node_name:         ClassVar[Optional[str]]       = "Table View"
    node_description:  ClassVar[Optional[str]]       = "Basic spreadsheet-style view of a NumPy array"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "display", "table", "view", "matrix", "spreadsheet"]
    node_icon:         ClassVar[Optional[str]]       = "table"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"),)
    controls = (Display("table_data", format="table", default=()),)

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        A_raw = inputs.get("A")
        if ctx.is_cancelled() or A_raw is None:
            return {}                     # the table keeps what it showed
        ctx.display("table_data", np.asarray(A_raw))   # the data itself, not text
        return {}
