# -*- coding: utf-8 -*-
"""
Chat Display Node

A sink node that continuously appends chat turns to a running log,
rendering the entire thread beautifully as HTML using MarkdownConverter.
Designed to receive `chat_turn` dicts from the Qwen Chat Manual Node.
"""

import time
from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Signal
from PySide6.QtWidgets import QPushButton

# Import the custom widget with graceful fallback
from weave.logger import get_logger
log = get_logger("ChatDisplayNode")
try:
    from weave.custome_widgets.markdown_display_widget import MarkdownDisplayWidget
except ImportError as e:
    log = get_logger("ChatDisplayNode")
    log.warning("MarkdownDisplayWidget not found. Falling back to basic QTextEdit. (Error: %s)", e)
    MarkdownDisplayWidget = None

from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.node import VerticalSizePolicy


@register_node
class ChatDisplayNode(ThreadedNode):

    display_updated = Signal(str)

    node_class: ClassVar[str] = "Display"
    node_subclass: ClassVar[str] = "Chat"
    node_name: ClassVar[Optional[str]] = "Chat Log Display"
    node_description: ClassVar[Optional[str]] = "Accumulates and renders a running markdown chat log."
    node_tags: ClassVar[List[str]] = ["markdown", "chat", "display", "log"]
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    def __init__(self, title: str = "Chat Display", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # Initialize converter for off-thread processing (R9.3 compliance)
        try:
            from weave.custome_nodes.markdown_converter import MarkDownConverter
            self._converter = MarkDownConverter(safe_mode=True, hard_breaks=True)
        except ImportError:
            log.warning("MarkDownConverter not found. Conversion will be skipped.")
            self._converter = None
        
        # Internal state for the continuous log
        self._chat_log_md: str = ""
        self._last_turn_id: Optional[str] = None
        self._pending_html: Optional[str] = None

        # Ports
        self.add_input("chat_turn", datatype="dict")

        # Layout
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # Instantiate the custom display widget (or fallback to basic QTextEdit)
        if MarkdownDisplayWidget is not None:
            self._display_widget = MarkdownDisplayWidget(safe_mode=True, hard_breaks=True)
        else:
            from PySide6.QtWidgets import QTextEdit
            self._display_widget = QTextEdit()
            self._display_widget.setReadOnly(True)

        # Manually place widget in layout (R4.2)
        form.addRow("", self._display_widget)

        # Register with WidgetCore as a DISPLAY role (no graph output port, R6.2)
        self._widget_core.register_widget(
            "display", self._display_widget,
            role=PortRole.DISPLAY, datatype="string", default="",
            getter=lambda: getattr(self._display_widget, 'get_html', lambda: "")(),
            setter=lambda v: getattr(self._display_widget, 'set_markdown', lambda _: None)(str(v)),
            add_to_layout=False,
        )

        # Clear button
        self.btn_clear = QPushButton("Clear Chat Log")
        self.btn_clear.clicked.connect(self._clear_log)
        form.addRow("", self.btn_clear)

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

    def _clear_log(self) -> None:
        """Reset the chat history visually and internally."""
        self._chat_log_md = ""
        self._last_turn_id = None
        # Use widget's method if available, else direct access
        if hasattr(self._display_widget, 'set_markdown'):
            self._display_widget.set_markdown("<i>Chat log cleared.</i>")
        else:
            self._display_widget.setHtml("<i>Chat log cleared.</i>")

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Processes incoming chat turns without blocking the UI."""
        if self.is_compute_cancelled():
            return {}

        turn = inputs.get("chat_turn")
        
        if isinstance(turn, dict):
            t_id = turn.get("turn_id")
            
            # Check if this is a newly generated turn to avoid duplicate 
            # appends on spurious re-evaluations
            if t_id and t_id != self._last_turn_id:
                self._last_turn_id = t_id
                
                user_text = turn.get("user", "")
                ai_text = turn.get("ai", "")
                t_stamp = turn.get("timestamp", time.time())
                
                # Create nice time markers
                time_str = time.strftime("%I:%M %p", time.localtime(t_stamp))
                
                # Format as Markdown
                new_entry = (
                    f"**👤 User** ({time_str}):\n\n{user_text}\n\n"
                    f"**🤖 AI** ({time_str}):\n\n{ai_text}\n\n"
                    f"---\n\n"
                )
                self._chat_log_md += new_entry

        # Convert the accumulated markdown string to HTML off-thread (R9.3)
        html_output = ""
        if self._chat_log_md and self._converter:
            try:
                html_output = self._converter.convert(self._chat_log_md)
            except Exception as e:
                log.error("Markdown conversion failed in worker thread: %s", exc_info=e)
                html_output = "<p style='color:#d32f2f; font-weight:bold;'>Conversion Error</p>"
        elif not self._chat_log_md:
             html_output = "<i>Waiting for chat data...</i>"

        # Store result for main-thread application (R9.5 sink node returns {})
        self._pending_html = html_output
        return {}

    def on_evaluate_finished(self) -> None:
        """Applies the converted HTML to the Qt display on the main thread."""
        if hasattr(self, '_pending_html') and self._pending_html is not None:
            # Directly update the underlying QTextEdit for maximum performance
            if hasattr(self._display_widget, 'text_edit'):
                self._display_widget.text_edit.setHtml(self._pending_html)
            else:
                self._display_widget.setHtml(self._pending_html)
                
            self.display_updated.emit(self._pending_html)
            
            # Auto-scroll to bottom
            if hasattr(self._display_widget, 'text_edit'):
                sb = self._display_widget.text_edit.verticalScrollBar()
                sb.setValue(sb.maximum())
            else:
                sb = self._display_widget.verticalScrollBar()
                sb.setValue(sb.maximum())
                
        super().on_evaluate_finished()

    def cleanup(self) -> None:
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()
