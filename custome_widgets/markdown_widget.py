# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: Apache-2.0
markdown_widget.py
--------------------------
Advanced composite widget supporting Markdown editing, HTML display, 
or a synchronized split-view mode.
"""

from __future__ import annotations
from typing import Optional, Literal

from PySide6.QtCore import Signal, Property, Qt
from PySide6.QtWidgets import (
    QWidget, QVBoxLayout, QTextEdit, 
    QTextBrowser, QSplitter
)

from weave.logger import get_logger
log = get_logger("MarkdownWidget")

try:
    from weave.custome_widgets.markdown_converter import MarkDownConverter
except ImportError as e:
    log.warning(
        "MarkDownConverter not found. Markdown rendering will fall back to a safe plain-text renderer. "
        "Ensure 'weave/custome_nodes/markdown_converter.py' is in your PYTHONPATH. (Error: %s)", e
    )

    class _FallbackMarkdownConverter:
        def __init__(self, **kwargs) -> None:
            pass

        @staticmethod
        def convert(text: str) -> str:
            safe = text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
            return f"<pre style='font-family:sans-serif; white-space:pre-wrap;'>{safe}</pre>"

    MarkDownConverter = _FallbackMarkdownConverter


class MarkdownWidget(QWidget):
    """A versatile widget for editing Markdown and displaying rendered HTML."""

    html_changed = Signal(str)
    markdown_changed = Signal(str)

    def __init__(
        self, 
        parent: Optional[QWidget] = None, 
        mode: Literal['display', 'edit', 'split'] = 'display',
        safe_mode: bool = True, 
        hard_breaks: bool = False
    ) -> None:
        super().__init__(parent)
        
        self._mode = mode
        self._safe_mode = safe_mode
        self._hard_breaks = hard_breaks
        self._converter = MarkDownConverter(safe_mode=safe_mode, hard_breaks=hard_breaks)

        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(0)

        if mode == 'display':
            self._setup_display_mode(layout)
        elif mode == 'edit':
            self._setup_edit_mode(layout)
        elif mode == 'split':
            self._setup_split_mode(layout)
        else:
            raise ValueError(f"Invalid mode '{mode}'. Must be 'display', 'edit', or 'split'.")

    def _setup_display_mode(self, layout: QVBoxLayout) -> None:
        self.text_edit = QTextBrowser()
        self.text_edit.setReadOnly(True)
        self.text_edit.setMinimumHeight(150)
        layout.addWidget(self.text_edit)

    def _setup_edit_mode(self, layout: QVBoxLayout) -> None:
        self.md_input = QTextEdit()
        self.md_input.setPlaceholderText("Enter Markdown here...")
        self.md_input.setMinimumHeight(150)
        self.md_input.textChanged.connect(self._on_markdown_changed)
        layout.addWidget(self.md_input)

    def _setup_split_mode(self, layout: QVBoxLayout) -> None:
        splitter = QSplitter(Qt.Horizontal)
        splitter.setStretchFactor(0, 1)
        
        self.md_input = QTextEdit()
        self.md_input.setPlaceholderText("Markdown Input")
        self.md_input.setMinimumWidth(200)
        self.md_input.textChanged.connect(self._on_markdown_changed)
        
        self.html_view = QTextBrowser()
        self.html_view.setReadOnly(True)
        self.html_view.setPlaceholderText("Preview")
        self.html_view.setMinimumWidth(200)

        splitter.addWidget(self.md_input)
        splitter.addWidget(self.html_view)
        
        self.text_edit = self.html_view 
        layout.addWidget(splitter)

    def _on_markdown_changed(self) -> None:
        md_text = self.md_input.toPlainText()
        self.markdown_changed.emit(md_text)
        
        try:
            html_output = self._converter.convert(md_text)
        except Exception as e:
            html_output = f"<p style='color:#d32f2f;'>Conversion Error: {e}</p>"

        self.blockSignals(True)
        if hasattr(self, 'html_view'):
            self.html_view.setHtml(html_output)
        elif hasattr(self, 'text_edit') and self._mode == 'display':
            self.text_edit.setHtml(html_output)
        self.blockSignals(False)
        
        self.html_changed.emit(html_output)

    def set_markdown(self, md_text: str) -> None:
        if not isinstance(md_text, str):
            raise TypeError("Markdown text must be a string.")
            
        if hasattr(self, 'md_input'):
            # Guard strictly prevents cursor resetting when driven by upstream
            if self.md_input.toPlainText() != md_text:
                self.md_input.blockSignals(True)
                self.md_input.setPlainText(md_text)
                self.md_input.blockSignals(False)
            
        try:
            html_output = self._converter.convert(md_text)
        except Exception as e:
            html_output = f"<p style='color:#d32f2f;'>Conversion Error: {e}</p>"
            
        self.set_html(html_output)
        self.markdown_changed.emit(md_text)

    def set_html(self, html_text: str) -> None:
        if not isinstance(html_text, str):
            try:
                html_text = str(html_text)
            except Exception as e:
                raise TypeError("Expected string-like object for HTML content.") from e
                
        if hasattr(self, 'text_edit'):
            if self.text_edit.toHtml() == html_text:
                return
                
            self.blockSignals(True)
            self.text_edit.setHtml(html_text)
            self.blockSignals(False)
            
        self.html_changed.emit(html_text)

    def get_html(self) -> str:
        if hasattr(self, 'text_edit'):
            return self.text_edit.toHtml()
        return ""

    def get_markdown(self) -> str:
        if hasattr(self, 'md_input'):
            return self.md_input.toPlainText()
        return ""

    # raw_markdown is now the designated user=True property for node graph sync
    raw_markdown = Property(str, fget=get_markdown, fset=set_markdown, notify=markdown_changed, user=True)
    rendered_html = Property(str, fget=get_html, fset=set_html, notify=html_changed)


# ========================================================================
# Auto-Registration with Weave's Mirror Factory
# ========================================================================
from weave.panel.mirror_factories import register_mirror_factory

def _clone_markdown_widget(src: MarkdownWidget, binding) -> MarkdownWidget:
    mode = getattr(src, '_mode', 'split') 
    
    w = MarkdownWidget(
        safe_mode=src._safe_mode, 
        hard_breaks=src._hard_breaks,
        mode=mode
    )
    
    current_md = src.get_markdown()
    if current_md and hasattr(w, 'md_input'):
        w.set_markdown(current_md)
        
    current_html = src.get_html()
    if current_html:
        w.set_html(current_html)
        
    return w

register_mirror_factory(
    widget_type=MarkdownWidget,
    factory=_clone_markdown_widget,
    signal_name="markdown_changed"  # Changed from html_changed to sync markdown input
)