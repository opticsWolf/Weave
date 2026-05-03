# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0
"""

from __future__ import annotations

import logging
from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Signal, QObject, Slot, QTimer, QEvent
from PySide6.QtWidgets import QFormLayout, QTextEdit

from weave.logger import get_logger
log = get_logger("MarkdownNodes")

try:
    from weave.default_widgets.markdown_widget import MarkdownWidget
except ImportError as e:
    log.warning("MarkdownWidget not found. Falling back to QTextEdit. (Error: %s)", e)
    MarkdownWidget = None

from weave.default_widgets.markdown_converter import MarkDownConverter


from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import debounced
from weave.basenode import VerticalSizePolicy


# ══════════════════════════════════════════════════════════════════════
# Node 1: Pure Viewer (Fixed: Removed duplicate _render key, added Step 5)
# ══════════════════════════════════════════════════════════════════════
@register_node
class MarkdownDisplayNode(ThreadedNode):
    """Renders Markdown text as HTML in a read-only display widget."""

    display_updated = Signal(str)

    node_class:        ClassVar[str]                 = "Markdown"
    node_subclass:     ClassVar[str]                 = "Basic"
    node_name:         ClassVar[Optional[str]]       = "Markdown Display"
    node_description:  ClassVar[Optional[str]]       = "Renders Markdown text as HTML."
    node_tags:         ClassVar[List[str]]           = ["markdown", "html", "display", "threaded"]
    node_icon:         ClassVar[Optional[str]]       = "markdown"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(
        self,
        title: str = "Markdown Display",
        safe_mode: bool = True,
        hard_breaks: bool = False,
        **kwargs: Any,
    ) -> None:
        """Initialize the Markdown display node."""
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
            self._display_widget = MarkdownWidget(
                mode='display', safe_mode=safe_mode, hard_breaks=hard_breaks,
            )
        else:
            self._display_widget = QTextEdit()
            self._display_widget.setReadOnly(True)

        form.addRow(self._display_widget)

        # Register as DISPLAY so we can update it from the main thread safely.
        self._widget_core.register_widget(
            "rendered_html",
            self._display_widget,
            role=PortRole.DISPLAY,
            default="",
            add_to_layout=False,
        )

        self.set_content_widget(self._widget_core)
        
        # R4.1 Step 5: Patch render proxy & styles (REQUIRED)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Convert incoming Markdown to HTML in a thread-safe manner."""
        try:
            if self.is_compute_cancelled():
                return {"html": ""}

            md = inputs.get("markdown", "")
            html = ""
            if md and self._converter:
                try:
                    html = self._converter.convert(md)
                except Exception as e:
                    log.error("Markdown conversion failed: %s", e)
                    html = "<p style='color:#d32f2f;'>Conversion Error</p>"
            elif not md:
                html = "<p style='color:#888;'>Waiting for Markdown data...</p>"

        except Exception as exc:
            log.error("Compute error in MarkdownDisplayNode: %s", exc)
            html = f"<b>Error:</b> <pre>{exc}</pre>"

        # R9.5: Return single canonical key; framework caches automatically.
        return {"html": html}

    def on_evaluate_finished(self) -> None:
        """Update the display widget with computed HTML on the main thread."""
        super().on_evaluate_finished()
        try:
            # R9.5: Retrieve from framework cache instead of manual dict key.
            html = self._get_cached_value("html") or ""
            self._widget_core.apply_port_value("rendered_html", html)
            self.display_updated.emit(html)
        except RuntimeError:
            pass

    def cleanup(self) -> None:
        """Release resources and cancel pending computations."""
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════
# Node 2: Pure Source Editor (Fixed: Added Step 5)
# ══════════════════════════════════════════════════════════════════════
@register_node
class MarkdownInputNode(ThreadedNode):
    """Interactive Markdown editor acting as a graph source.

    Debouncing is declared on the binding (``debounced(300)``) — the
    framework handles typing-storm coalescing.  No local QTimer.
    """

    edit_changed = Signal(str)

    node_class:        ClassVar[str]                 = "Markdown"
    node_subclass:     ClassVar[str]                 = "Basic"
    node_name:         ClassVar[Optional[str]]       = "Markdown Input"
    node_description:  ClassVar[Optional[str]]       = "Editable Markdown source node."
    node_tags:         ClassVar[List[str]]           = ["markdown", "edit", "source", "input"]
    node_icon:         ClassVar[Optional[str]]       = "markdown"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(
        self,
        title: str = "Markdown Input",
        safe_mode: bool = True,
        hard_breaks: bool = False,
        **kwargs: Any,
    ) -> None:
        super().__init__(title=title, **kwargs)

        self.add_output("markdown", datatype="string")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        if MarkdownWidget is not None:
            self._editor_widget = MarkdownWidget(
                mode='editor', safe_mode=safe_mode, hard_breaks=hard_breaks,
            )
            self._editor_widget.installEventFilter(self)
            for child in self._editor_widget.findChildren(QObject):
                child.installEventFilter(self)
        else:
            self._editor_widget = QTextEdit()

        form.addRow(self._editor_widget)

        self._widget_core.register_widget(
            "markdown",
            self._editor_widget,
            role=PortRole.OUTPUT,
            default="",
            policy=debounced(100),
            add_to_layout=False,
        )

        self.set_content_widget(self._widget_core)
        
        # R4.1 Step 5: Patch render proxy & styles (REQUIRED)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

    def eventFilter(self, obj: QObject, event: QEvent) -> bool:
        """Force immediate proxy repaints on focus transitions."""
        is_editor = hasattr(self, '_editor_widget') and (
            obj is self._editor_widget
            or (isinstance(obj, QObject) and obj.parent() is self._editor_widget)
        )
        if is_editor and event.type() in (
            QEvent.Type.FocusIn, QEvent.Type.FocusOut,
            QEvent.Type.WindowActivate, QEvent.Type.WindowDeactivate,
        ):
            QTimer.singleShot(0, self._force_visual_update)

        if hasattr(super(), 'eventFilter'):
            return super().eventFilter(obj, event)
        return False

    @Slot()
    def _force_visual_update(self) -> None:
        if hasattr(self, 'update'):
            self.update()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        try:
            if self.is_compute_cancelled():
                return {"markdown": ""}
            result_md = ""
            if hasattr(self._editor_widget, 'get_markdown'):
                result_md = self._editor_widget.get_markdown()
        except Exception as exc:
            log.error("MarkdownInputNode compute error: %s", exc)
            result_md = ""
        return {"markdown": result_md}

    def cleanup(self) -> None:
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════
# Node 3: Bidirectional editor (Fixed: Restored explicit upstream sync)
# ══════════════════════════════════════════════════════════════════════
@register_node
class MarkdownEditInputNode(ThreadedNode):
    """Editable Markdown that lets upstream overwrite local content.

    Uses an ``OUTPUT``-bound widget for user edits, while explicitly 
    handling ``markdown_in`` overwrites in ``compute()`` and applying 
    them safely on the main thread via ``on_evaluate_finished()`` (R9.6).
    """

    edit_changed = Signal(str)

    node_class:        ClassVar[str]                 = "Markdown"
    node_subclass:     ClassVar[str]                 = "Basic"
    node_name:         ClassVar[Optional[str]]       = "Markdown Edit"
    node_description:  ClassVar[Optional[str]]       = "Editable Markdown. Upstream input overwrites local content."
    node_tags:         ClassVar[List[str]]           = ["markdown", "edit", "input", "overwrite"]
    node_icon:         ClassVar[Optional[str]]       = "markdown"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(
        self,
        title: str = "Markdown Edit (Input)",
        safe_mode: bool = True,
        hard_breaks: bool = False,
        **kwargs: Any,
    ) -> None:
        """Initialize the Markdown edit node with explicit upstream sync."""
        super().__init__(title=title, **kwargs)

        self.add_input("markdown_in", datatype="string")
        self.add_output("markdown_out", datatype="string")

        # 2. Build layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Create widgets & register with WidgetCore
        if MarkdownWidget is not None:
            self._editor_widget = MarkdownWidget(
                mode='editor', safe_mode=safe_mode, hard_breaks=hard_breaks,
            )
            self._editor_widget.installEventFilter(self)
            for child in self._editor_widget.findChildren(QObject):
                child.installEventFilter(self)
        else:
            self._editor_widget = QTextEdit()

        form.addRow(self._editor_widget)

        # Register as OUTPUT so local edits flow to markdown_out.
        # Upstream sync is handled manually to guarantee strict overwrite behavior.
        self._widget_core.register_widget(
            "markdown_out",
            self._editor_widget,
            role=PortRole.OUTPUT,
            default="",
            policy=debounced(100),
            add_to_layout=False,
        )

        # 4. Mount
        self.set_content_widget(self._widget_core)

        # 5. Patch render proxy & styles (R4.1 Step 5 - REQUIRED)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        # State tracking for upstream overwrite logic
        self._last_input_val: Optional[str] = None
        self._pending_overwrite: Optional[str] = None

    def eventFilter(self, obj: QObject, event: QEvent) -> bool:
        """Force immediate proxy repaints on focus transitions."""
        is_editor = hasattr(self, '_editor_widget') and (
            obj is self._editor_widget
            or (isinstance(obj, QObject) and obj.parent() is self._editor_widget)
        )
        if is_editor and event.type() in (
            QEvent.Type.FocusIn, QEvent.Type.FocusOut,
            QEvent.Type.WindowActivate, QEvent.Type.WindowDeactivate,
        ):
            QTimer.singleShot(0, self._force_visual_update)

        if hasattr(super(), 'eventFilter'):
            return super().eventFilter(obj, event)
        return False

    @Slot()
    def _force_visual_update(self) -> None:
        """Yield to event loop and force a repaint."""
        if hasattr(self, 'update'):
            self.update()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Handle upstream overwrites or local widget edits in the thread pool."""
        try:
            if self.is_compute_cancelled():
                return {"markdown_out": ""}

            incoming = inputs.get("markdown_in")

            # Upstream change wins — schedule overwrite for main-thread application.
            if incoming is not None and incoming != self._last_input_val:
                self._last_input_val = incoming
                self._pending_overwrite = incoming
                return {"markdown_out": incoming}

            # Otherwise reflect local edits from the widget.
            result_md = ""
            if hasattr(self._editor_widget, 'get_markdown'):
                result_md = self._editor_widget.get_markdown()
            return {"markdown_out": result_md}

        except Exception as exc:
            log.error("MarkdownEditInputNode error: %s", exc)
            return {"markdown_out": ""}

    def on_evaluate_finished(self) -> None:
        """Apply pending upstream overwrites on the main UI thread (R9.6)."""
        super().on_evaluate_finished()  # MUST be first per R9.6
        
        try:
            if self._pending_overwrite is not None:
                new_text = self._pending_overwrite
                self._pending_overwrite = None
                # R8.1/R8.3: apply_port_value handles signal blocking & eval fencing.
                self._widget_core.apply_port_value("markdown_out", new_text)
        except Exception as e:
            log.error("Sync error in MarkdownEditInputNode: %s", e)

    def cleanup(self) -> None:
        """Release resources and cancel pending computations (R15.1)."""
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()