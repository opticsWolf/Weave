# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0
"""
import time
from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import QFormLayout, QSpinBox

# Adjust to match your Weave project structure
from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole

# Import the custom widget we just built
from weave.default_widgets.weave_progress_bar import WeaveProgressBar


@register_node
class DemoProgressbarNode(ThreadedNode):
    """
    A demonstration node that runs a background loop and updates
    a custom WeaveProgressBar on the main UI thread.
    """

    # Custom signal to safely cross the thread boundary to update local UI
    local_progress_updated = Signal(float)

    # Required Node ClassVars
    node_class:        ClassVar[str]                 = "Demo"
    node_subclass:     ClassVar[str]                 = "Processing"
    node_name:         ClassVar[Optional[str]]       = "Progress Bar"
    node_description:  ClassVar[Optional[str]]       = "Demonstrates WeaveProgressBar integration."
    node_tags:         ClassVar[Optional[List[str]]] = ["demo", "progress", "threaded"]
    node_icon:         ClassVar[Optional[str]]       = "cog"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Batch Processor", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Add Graph Ports
        self.add_input("items", datatype="int")
        self.add_output("progress", datatype="float")
        self.add_output("result", datatype="string")

        # 2. Build layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Create and Register Widgets

        # Input: Number of items to process
        self._spin_items = QSpinBox()
        self._spin_items.setRange(1, 1000)
        self._spin_items.setValue(50)
        form.addRow("Item Count:", self._spin_items)

        self._widget_core.register_widget(
            "items", self._spin_items,
            role=PortRole.BIDIRECTIONAL,
            datatype="int",
            default=50,
            add_to_layout=False
        )

        # Output: Our Custom Progress Bar
        self._progress_widget = WeaveProgressBar(
            initial_value=0,
            prefix="Done: ",
            suffix=" %",
            bar_height=10,
            high_frequency=True
        )
        form.addRow("Status:", self._progress_widget)

        self._widget_core.register_widget(
            "progress", self._progress_widget,
            role=PortRole.OUTPUT, # Read-only for the user, pushed from compute()
            datatype="float",
            default=0.0,
            add_to_layout=False
        )

        # 4. Mount the UI
        self.set_content_widget(self._widget_core)

        # Wire up the cross-thread signal to our main-thread slot
        self.local_progress_updated.connect(self._on_local_progress)

        # 5. Patch render proxy & styles
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

    @Slot(float)
    def _on_local_progress(self, current_progress: float) -> None:
        """
        Runs on the main thread. 
        Safely pushes the value into the custom widget via WidgetCore.
        """
        # We MUST use apply_port_value. Never self._progress_widget.set_value() directly.
        self._widget_core.apply_port_value("progress", current_progress)

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """
        Runs in a background worker thread. 
        MUST NOT touch Qt UI objects directly.
        """
        total_items = int(inputs.get("items", 50))
        
        for i in range(total_items):
            # 1. Check for cancellation (e.g., node was deleted)
            if self.is_compute_cancelled():
                return {"progress": 0.0, "result": "Cancelled"}

            # Simulate work
            time.sleep(0.05) 

            # Calculate current progress percentage
            current_pct = ((i + 1) / total_items) * 100.0

            # 2. Emit stream for downstream nodes (previews)
            self.emit_stream("progress", current_pct, throttle_ms=50)
            
            # 3. Emit custom signal to update our local UI widget
            self.local_progress_updated.emit(current_pct)

        # The final return values are sent down the graph as truth
        return {
            "progress": 100.0, 
            "result": f"Processed {total_items} items."
        }

    def cleanup(self) -> None:
        """Proper teardown protocol."""
        self.cancel_compute()
        try:
            self.local_progress_updated.disconnect(self._on_local_progress)
        except RuntimeError:
            pass
        # super().cleanup() MUST be the very last call[cite: 3]
        super().cleanup()