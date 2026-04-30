# -*- coding: utf-8 -*-
"""
Markdown Nodes for Weave.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import QFormLayout

from weave.logger import get_logger
log = get_logger("MarkdownNodes")

try:
    from weave.custome_widgets.markdown_widget import MarkdownWidget
except ImportError as e:
    log.warning("MarkdownWidget not found. Falling back to basic QTextEdit. (Error: %s)", e)
    MarkdownWidget = None

# Added robust global fallback to ensure threaded compute never defaults to None
try:
    from weave.custome_widgets.markdown_converter import MarkDownConverter
except ImportError:
    class MarkDownConverter:
        def __init__(self, **kwargs): pass
        @staticmethod
        def convert(text: str) -> str:
            safe = text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
            return f"<pre style='font-family:sans-serif; white-space:pre-wrap;'>{safe}</pre>"

from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.node import VerticalSizePolicy


# ========================================================================
# Node 1: Display Mode (Read-Only HTML)
# ========================================================================

@register_node
class MarkdownDisplayNode(ThreadedNode):
    """Renders Markdown text as HTML using a read-only viewer."""

    display_updated = Signal(str)

    node_class:        ClassVar[str]                 = "Display"
    node_subclass:     ClassVar[str]                 = "Markdown"
    node_name:         ClassVar[Optional[str]]       = "Markdown Display"
    node_description:  ClassVar[Optional[str]]       = "Renders Markdown text as HTML using a read-only viewer."
    node_tags:         ClassVar[List[str]]           = ["markdown", "html", "display", "threaded"]
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Markdown Display", 
                 safe_mode: bool = True, 
                 hard_breaks: bool = False,
                 **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self._converter = MarkDownConverter(safe_mode=safe_mode, hard_breaks=hard_breaks)

        self.add_input("markdown", datatype="string")
        self.add_output("html", datatype="string")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        if MarkdownWidget is not None:
            self._display_widget = MarkdownWidget(mode='display', safe_mode=safe_mode, hard_breaks=hard_breaks)
        else:
            from PySide6.QtWidgets import QTextEdit
            self._display_widget = QTextEdit()
            self._display_widget.setReadOnly(True)

        form.addRow("", self._display_widget)

        # Mapped to "markdown" port properly instead of "display"
        # FIX: Updated getter to fallback to the node's cached input value. 
        # Since display mode lacks an internal editor field, querying get_markdown() directly returns empty.
        self._widget_core.register_widget(
            "markdown", self._display_widget,
            role=PortRole.DISPLAY, datatype="string", default="",
            getter=lambda: self._get_cached_value("markdown") or getattr(self._display_widget, 'get_markdown', lambda: "")(),
            setter=lambda v: getattr(self._display_widget, 'set_markdown', lambda _: None)(str(v)),
            add_to_layout=False,
        )

        self._widget_core.value_changed.connect(self._on_value_changed)
        self._widget_core.port_value_written.connect(self._on_port_value_written)

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

    @Slot(str)
    def _on_value_changed(self, _port: str) -> None:
        if hasattr(self, 'is_evaluating') and self.is_evaluating():
            return
        self.on_ui_change()

    @Slot(str, object)
    def _on_port_value_written(self, _port: str, _value: Any) -> None:
        pass

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Converts incoming markdown to HTML."""
        try:
            if self.is_compute_cancelled():
                return {"html": ""}

            md_text = inputs.get("markdown", "")
            
            html_output = ""
            if md_text and self._converter:
                try:
                    html_output = self._converter.convert(md_text)
                except Exception as e:
                    html_output = "<p style='color:#d32f2f;'>Conversion Error</p>"
            elif not md_text:
                html_output = "<p style='color:#888;'>Waiting for Markdown data...</p>"

        except Exception as exc:
            html_output = f"<b>Error:</b> <pre>{exc}</pre>"
        
        return {"html": html_output}

    def on_evaluate_finished(self) -> None:
        """Updates the display widget with computed HTML."""
        try:
            html = self._get_cached_value("html") or ""
            
            if hasattr(self._display_widget, 'get_html'):
                if self._display_widget.get_html() == html:
                    return

            with self._widget_core.suppress_signals():
                if hasattr(self._display_widget, 'set_html'):
                    self._display_widget.set_html(html)
                elif hasattr(self._display_widget, 'text_edit'):
                    self._display_widget.text_edit.blockSignals(True)
                    self._display_widget.text_edit.setHtml(html)
                    self._display_widget.text_edit.blockSignals(False)
                    
                self.display_updated.emit(html)
        except RuntimeError:
            pass 
        finally:
            super().on_evaluate_finished()

    def cleanup(self) -> None:
        """Cleans up resources."""
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()


# ========================================================================
# Node 2: Edit Mode (Editable Markdown Input)
# ========================================================================

@register_node
class MarkdownEditNode(ThreadedNode):
    """Interactive Markdown editor. Edits propagate to the output port."""

    edit_changed = Signal(str)

    node_class:        ClassVar[str]                 = "Edit"
    node_subclass:     ClassVar[str]                 = "Markdown"
    node_name:         ClassVar[Optional[str]]       = "Markdown Edit"
    node_description:  ClassVar[Optional[str]]       = "Interactive Markdown editor. Edits propagate to the output port."
    node_tags:         ClassVar[List[str]]           = ["markdown", "edit", "input"]
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Markdown Edit", 
                 safe_mode: bool = True, 
                 hard_breaks: bool = False,
                 **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("markdown", datatype="string")
        self.add_output("markdown_out", datatype="string")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        if MarkdownWidget is not None:
            self._editor_widget = MarkdownWidget(mode='edit', safe_mode=safe_mode, hard_breaks=hard_breaks)
        else:
            from PySide6.QtWidgets import QTextEdit
            self._editor_widget = QTextEdit()

        form.addRow("", self._editor_widget)

        self._widget_core.register_widget(
            "markdown", self._editor_widget,
            role=PortRole.BIDIRECTIONAL, datatype="string", default="",
            getter=lambda: getattr(self._editor_widget, 'get_markdown', lambda: "")(),
            setter=lambda v: getattr(self._editor_widget, 'set_markdown', lambda _: None)(str(v)),
            add_to_layout=False,
        )

        self._widget_core.value_changed.connect(self._on_value_changed)
        
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

    @Slot(str)
    def _on_value_changed(self, _port: str) -> None:
        if hasattr(self, 'is_evaluating') and self.is_evaluating():
            return
        self.on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Passes through markdown input to output."""
        try:
            if self.is_compute_cancelled():
                return {"markdown_out": ""}
            result_md = inputs.get("markdown", "")
        except Exception as exc:
            log.error(f"Markdown Edit Node error: {exc}")
            result_md = ""
        
        return {"markdown_out": result_md}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()

    def cleanup(self) -> None:
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()


# ========================================================================
# Node 3: Split Mode (Editor + Preview)
# ========================================================================

@register_node
class MarkdownSplitNode(ThreadedNode):
    """Side-by-side Markdown editor and HTML preview."""

    display_updated = Signal(str)

    node_class:        ClassVar[str]                 = "Display"
    node_subclass:     ClassVar[str]                 = "Markdown"
    node_name:         ClassVar[Optional[str]]       = "Markdown Split View"
    node_description:  ClassVar[Optional[str]]       = "Side-by-side Markdown editor and HTML preview."
    node_tags:         ClassVar[List[str]]           = ["markdown", "html", "split", "preview"]
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Markdown Split View", 
                 safe_mode: bool = True, 
                 hard_breaks: bool = False,
                 **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self._converter = MarkDownConverter(safe_mode=safe_mode, hard_breaks=hard_breaks)

        self.add_input("markdown", datatype="string")
        self.add_output("html", datatype="string")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        if MarkdownWidget is not None:
            self._editor_widget = MarkdownWidget(mode='split', safe_mode=safe_mode, hard_breaks=hard_breaks)
        else:
            from PySide6.QtWidgets import QTextEdit
            self._editor_widget = QTextEdit()

        form.addRow("", self._editor_widget)

        self._widget_core.register_widget(
            "markdown", self._editor_widget,
            role=PortRole.BIDIRECTIONAL, datatype="string", default="",
            getter=lambda: getattr(self._editor_widget, 'get_markdown', lambda: "")(),
            setter=lambda v: getattr(self._editor_widget, 'set_markdown', lambda _: None)(str(v)),
            add_to_layout=False,
        )

        self._widget_core.value_changed.connect(self._on_value_changed)

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

    @Slot(str)
    def _on_value_changed(self, _port: str) -> None:
        if hasattr(self, 'is_evaluating') and self.is_evaluating():
            return
        self.on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Converts incoming markdown to HTML."""
        try:
            if self.is_compute_cancelled():
                return {"html": ""}

            md_text = inputs.get("markdown", "")
            
            html_output = ""
            if md_text and self._converter:
                try:
                    html_output = self._converter.convert(md_text)
                except Exception as e:
                    html_output = "<p style='color:#d32f2f;'>Conversion Error</p>"
            elif not md_text:
                html_output = "<p style='color:#888;'>Waiting for Markdown data...</p>"

        except Exception as exc:
            html_output = f"<b>Error:</b> <pre>{exc}</pre>"
        
        return {"html": html_output}

    def on_evaluate_finished(self) -> None:
        """Updates the split view preview with computed HTML."""
        try:
            html = self._get_cached_value("html") or ""
            
            if hasattr(self._editor_widget, 'get_html'):
                if self._editor_widget.get_html() == html:
                    return
                    
            with self._widget_core.suppress_signals():
                if hasattr(self._editor_widget, 'set_html'):
                    self._editor_widget.set_html(html)
                elif hasattr(self._editor_widget, 'html_view'):
                    self._editor_widget.html_view.blockSignals(True)
                    self._editor_widget.html_view.setHtml(html)
                    self._editor_widget.html_view.blockSignals(False)
                    
                self.display_updated.emit(html)
        except RuntimeError:
            pass 
        finally:
            super().on_evaluate_finished()

    def cleanup(self) -> None:
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()
