# -*- coding: utf-8 -*-
import time
from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Signal
from PySide6.QtWidgets import QFormLayout, QTextEdit, QDoubleSpinBox

from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode, ThreadedManualNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import STREAM_ONLY

# ══════════════════════════════════════════════════════════════════════════════
# 0. THE TRIGGER (Sends the 'exec' pulse)
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class ThresholdTriggerNode(ThreadedNode):
    """Monitors a value and sends an 'exec' pulse when it crosses a threshold."""
    
    node_class = "Flow Control"
    node_name = "Threshold Trigger"
    vertical_size_policy = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Threshold Trigger", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)
        
        # Takes standard data in...
        self.add_input("value", "float")
        # ... and outputs an execution pulse!
        self.add_output("on_exceed", "exec")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        
        self._spin_thresh = QDoubleSpinBox()
        self._spin_thresh.setRange(0.0, 100.0)
        form.addRow("Threshold:", self._spin_thresh)
        self._widget_core.register_widget(
            "threshold", self._spin_thresh, role=PortRole.BIDIRECTIONAL,
            datatype="float", default=0.5, add_to_layout=False
        )

        self.set_content_widget(self._widget_core)

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Evaluates the condition. If met, sending True on an 'exec' port pulses downstream."""
        val = float(inputs.get("value", 0.0))
        thresh = float(inputs.get("threshold", 0.5))
        
        if val > thresh:
            # Emitting True on an 'exec' wire tells the framework to call execute() 
            # on the connected ManualNode!
            return {"on_exceed": True}
            
        return {"on_exceed": False}


# ══════════════════════════════════════════════════════════════════════════════
# 1. THE GENERATOR (Mock LLM - Now a ThreadedManualNode!)
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class MockLLMNode(ThreadedManualNode):
    """Simulates a heavy LLM that ONLY runs when triggered by an 'exec' pulse."""
    
    node_class = "AI"
    node_name = "Mock LLM"
    vertical_size_policy = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Mock LLM", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)
        
        # The magical flow-control port!
        self.add_input("start", "exec")
        self.add_output("text_out", "string")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        self.set_content_widget(self._widget_core)

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """
        Runs in a background thread, but ONLY when self.execute() is called.
        (Which the framework does automatically when the 'start' wire pulses!)
        """
        chunks = ["**Hello**", " *world*,", " I", " was", " triggered", " **programmatically!**"]
        accumulated_text = ""
        
        for chunk in chunks:
            if self.is_compute_cancelled():
                break
                
            accumulated_text += chunk
            self.emit_stream("text_out", accumulated_text, throttle_ms=50)
            time.sleep(0.4)
            
        return {"text_out": accumulated_text}


# ══════════════════════════════════════════════════════════════════════════════
# 2. THE PROCESSOR (Markdown Converter)
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class StreamProcessorNode(ThreadedNode):
    """Intercepts an upstream text stream, processes it, and streams it forward."""
    
    node_class = "Formatting"
    node_name = "Markdown Processor"
    vertical_size_policy = VerticalSizePolicy.FIT

    def __init__(self, title: str = "MD Processor", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)
        
        self.add_input("text_in", "string")
        self.add_output("html_out", "string")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        self.set_content_widget(self._widget_core)

    def on_upstream_stream(self, port_name: str, value: Any) -> None:
        """Runs on the MAIN thread. Catches streams before they hit compute()."""
        if port_name == "text_in":
            html_preview = str(value).replace("**", "<b>").replace("*", "<i>")
            html_preview += "</b></i>"
            self.emit_stream("html_out", html_preview, throttle_ms=50)
        else:
            super().on_upstream_stream(port_name, value)

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        if self.is_compute_cancelled():
            return {"html_out": ""}
            
        final_text = inputs.get("text_in", "")
        final_html = str(final_text).replace("**", "<b>").replace("*", "<i>")
        return {"html_out": final_html}


# ══════════════════════════════════════════════════════════════════════════════
# 3. THE RECEIVER (Display Node)
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class StreamDisplayNode(ThreadedNode):
    """Simply catches the stream and displays it."""
    
    node_class = "Display"
    node_name = "HTML Viewer"
    vertical_size_policy = VerticalSizePolicy.FIT

    def __init__(self, title: str = "HTML Viewer", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self._text_edit = QTextEdit()
        self._text_edit.setReadOnly(True)
        form.addRow(self._text_edit)

        self._widget_core.register_widget(
            "html_in", self._text_edit,
            role=PortRole.INPUT, datatype="string",
            add_to_layout=False,
        )
        self.add_input("html_in", "string")

        self.set_content_widget(self._widget_core)

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        return {}