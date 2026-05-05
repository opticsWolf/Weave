# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_tableview_node.py
-----------------------
Basic spreadsheet-style view node for NumPy arrays.
Adheres to Weave Framework Custom Node V2 Rules and V6 Contracts.
"""

from typing import Any, ClassVar, Dict, List, Optional
import numpy as np

from PySide6.QtWidgets import QFormLayout

from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import TRANSIENT

# Import the separated custom widget
from weave.default_widgets.numpy_table_widget import NumpyTableWidget


@register_node
class NumpyTableViewNode(ThreadedNode):
    """
    Renders incoming arrays into a scrollable 2D spreadsheet.
    Evaluates completely off the UI thread per V2 strict UI isolation guidelines.
    """

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Display"
    node_name:         ClassVar[Optional[str]]       = "Table View"
    node_description:  ClassVar[Optional[str]]       = "Basic spreadsheet-style view of a NumPy array"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "display", "table", "view", "matrix", "spreadsheet"]
    node_icon:         ClassVar[Optional[str]]       = "table"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    def __init__(self, title: str = "Table View", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Ports
        self.add_input("A", datatype="ndarray")

        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Create Custom Widget & Mount it in the Form
        self._table_widget = NumpyTableWidget()
        form.addRow(self._table_widget)

        # Register the widget strictly as a DISPLAY mechanism
        self._widget_core.register_widget(
            "table_data", self._table_widget,
            role=PortRole.DISPLAY, 
            datatype="ndarray", 
            default=None,
            add_to_layout=False, 
            policy=TRANSIENT
        )

        # 4. Mount Node Logic
        self.set_content_widget(self._widget_core)

        # 5. Patch render proxy
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """
        Background threaded pass-through (R9.3 applies: DO NOT touch QTableView here).
        """
        if self.is_compute_cancelled():
            return {"table_data": None}

        A_raw = inputs.get("A")
        if A_raw is None:
            return {"table_data": None}
        
        A = np.asarray(A_raw)
        
        return {"table_data": A}

    def on_evaluate_finished(self) -> None:
        """
        Main thread sync (R9.6 applies). 
        Data processed by the background thread is safely pumped to the widget here.
        """
        super().on_evaluate_finished() 
        
        # Read the evaluated data from the node cache
        data = self._get_cached_value("table_data")
        
        # Safely push the array to the Table Model entirely on the main UI thread
        # V6 Fix: Use push_display for DISPLAY roles to bypass the evaluation fence
        if data is not None:
            self._widget_core.push_display("table_data", data)

    def cleanup(self) -> None:
        """Teardown hooks per V2 §15."""
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()