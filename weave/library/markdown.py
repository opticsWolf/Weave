# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

markdown.py
-----------
Three Markdown nodes: a viewer that also outputs the HTML, a source
editor, and an editor whose upstream text overwrites its local text.

Declarative nodes (``docs/DECLARATIVE_NODES.md``): no Qt imports.  The
HTML comes from Weave's own Qt-free ``MarkDownConverter``; the front end
renders the Markdown itself.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

from weave.engine.enums import VerticalSizePolicy
from weave.logger import get_logger
from weave.registry import register_node
from weave.spec import (ComputeContext, Display, Execution, Input, Markdown,
                        NodeDef, NodeUI, Output)
from weave.widgets.markdown_converter import MarkDownConverter

log = get_logger("MarkdownNodes")

_WAITING = "*Waiting for Markdown data...*"


# ══════════════════════════════════════════════════════════════════════
# Node 1: Pure Viewer
# ══════════════════════════════════════════════════════════════════════
@register_node
class MarkdownDisplayNode(NodeDef):
    """Shows Markdown text rendered and outputs it as HTML."""

    node_class:        ClassVar[str]                 = "Markdown"
    node_subclass:     ClassVar[str]                 = "Basic"
    node_name:         ClassVar[Optional[str]]       = "Markdown Display"
    node_description:  ClassVar[Optional[str]]       = "Renders Markdown text as HTML."
    node_tags:         ClassVar[List[str]]           = ["markdown", "html", "display", "threaded"]
    node_icon:         ClassVar[Optional[str]]       = "markdown"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    execution = Execution.THREADED
    inputs = (Input("markdown", "string"),)
    outputs = (Output("html", "string"),)
    controls = (
        Display("rendered_html", None, default=_WAITING, format="markdown"),
    )

    def __init__(self) -> None:
        self._converter = MarkDownConverter(safe_mode=True, hard_breaks=False)

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        md = inputs.get("markdown") or ""
        if not md:
            ctx.display("rendered_html", _WAITING)
            return {"html": "<p style='color:#888;'>Waiting for Markdown data...</p>"}
        ctx.display("rendered_html", str(md))
        try:
            html = self._converter.convert(str(md))
        except Exception as exc:
            log.error("Markdown conversion failed: %s", exc)
            html = "<p style='color:#d32f2f;'>Conversion Error</p>"
        return {"html": html}


# ══════════════════════════════════════════════════════════════════════
# Node 2: Pure Source Editor
# ══════════════════════════════════════════════════════════════════════
@register_node
class MarkdownInputNode(NodeDef):
    """Interactive Markdown editor acting as a graph source."""

    node_class:        ClassVar[str]                 = "Markdown"
    node_subclass:     ClassVar[str]                 = "Basic"
    node_name:         ClassVar[Optional[str]]       = "Markdown Input"
    node_description:  ClassVar[Optional[str]]       = "Editable Markdown source node."
    node_tags:         ClassVar[List[str]]           = ["markdown", "edit", "source", "input"]
    node_icon:         ClassVar[Optional[str]]       = "markdown"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    execution = Execution.THREADED
    outputs = (Output("markdown", "string"),)
    controls = (
        Markdown("internal_markdown", None, debounce_ms=100),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        return {"markdown": str(inputs.get("internal_markdown") or "")}


# ══════════════════════════════════════════════════════════════════════
# Node 3: Bidirectional editor
# ══════════════════════════════════════════════════════════════════════
@register_node
class MarkdownEditInputNode(NodeDef):
    """Editable Markdown that lets upstream overwrite local content.

    A new upstream text replaces the local text and goes out; until the
    upstream text changes again, local edits go out.
    """

    node_class:        ClassVar[str]                 = "Markdown"
    node_subclass:     ClassVar[str]                 = "Basic"
    node_name:         ClassVar[Optional[str]]       = "Markdown Edit"
    node_description:  ClassVar[Optional[str]]       = "Editable Markdown. Upstream input overwrites local content."
    node_tags:         ClassVar[List[str]]           = ["markdown", "edit", "input", "overwrite"]
    node_icon:         ClassVar[Optional[str]]       = "markdown"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY
    node_title:        ClassVar[Optional[str]]       = "Markdown Edit (Input)"

    execution = Execution.THREADED
    inputs = (Input("markdown_in", "string"),)
    outputs = (Output("markdown_out", "string"),)
    controls = (
        # Not named after the input, so it stays local text (INTERNAL)
        # rather than a fallback the upstream value would replace.
        Markdown("internal_markdown", None, debounce_ms=100),
    )

    def __init__(self) -> None:
        # The last upstream text seen, and one waiting to be written into
        # the editor.  Written by compute() (worker), read by on_finished
        # (main thread) after the run.
        self._last_input_val: Optional[str] = None
        self._pending_overwrite: Optional[str] = None

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        incoming = inputs.get("markdown_in")
        if incoming is not None and incoming != self._last_input_val:
            self._last_input_val = incoming
            self._pending_overwrite = incoming
            return {"markdown_out": incoming}
        return {"markdown_out": str(inputs.get("internal_markdown") or "")}

    def on_finished(self, ui: NodeUI) -> None:
        if self._pending_overwrite is not None:
            text, self._pending_overwrite = self._pending_overwrite, None
            ui.set("internal_markdown", text)
