# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

code.py
-------
Four code nodes, mirroring the Markdown ones:

* :class:`CodeDisplayNode`   — read-only syntax-highlighted viewer.
* :class:`CodeInputNode`     — editable code source node.
* :class:`CodeEditInputNode` — bidirectional editor; upstream wins.
* :class:`CodeDiffNode`      — compares two strings and shows the
                               unified diff.

Declarative nodes (``docs/DECLARATIVE_NODES.md``): no Qt imports.  Each
node's ``language`` input (a language name, an alias or a file name)
decides how its editor or listing is highlighted, so the nodes are
dynamic on ``language``: the shape's one fact is the resolved name, and
the editor or listing is declared in that language.  Unconnected, it is
Python.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

from weave.engine.enums import VerticalSizePolicy
from weave.library.code.unified_diff import make_unified_diff
from weave.library.code.widgets.code_syntax.languages import (
    detect_language_from_filename, get_language,
)
from weave.logger import get_logger
from weave.registry import register_node
from weave.spec import (Code, ComputeContext, Display, Execution, Input, NodeDef,
                        NodeUI, Output, Structure)

log = get_logger("CodeNodes")

#: The language of a node whose ``language`` input is unconnected.
DEFAULT_LANGUAGE = "python"


def resolve_language(lang_hint: str, default: str) -> str:
    """Resolve a language name, alias or file name to a canonical name."""
    if not lang_hint:
        return default

    # Attempt filename detection first (e.g. "script.js")
    if "." in lang_hint:
        lang_obj = detect_language_from_filename(lang_hint)
        if lang_obj:
            return lang_obj.name

    # Attempt direct or alias lookup (e.g. "javascript" or "js")
    lang_obj = get_language(lang_hint)
    if lang_obj:
        return lang_obj.name

    return lang_hint


def _language_of(inputs: Dict[str, Any]) -> str:
    return resolve_language(str(inputs.get("language") or ""), DEFAULT_LANGUAGE)


class _FollowsLanguage:
    """The shape of a code node: its one fact is the resolved language."""

    structure_keys = ("language",)

    def facts(self, values: Dict[str, Any]) -> Dict[str, Any]:
        return {"language": _language_of(values)}

    def legacy_facts(self, state: Dict[str, Any]) -> Optional[Dict[str, Any]]:
        # The hand-written editors and the diff saved their language at
        # the top level; the viewer saved none.
        lang = state.get("language")
        if isinstance(lang, str) and lang:
            return {"language": resolve_language(lang, DEFAULT_LANGUAGE)}
        return None


# ══════════════════════════════════════════════════════════════════════
# Node 1: Pure Viewer
# ══════════════════════════════════════════════════════════════════════
@register_node
class CodeDisplayNode(_FollowsLanguage, NodeDef):
    """Renders code with syntax highlighting in a read-only viewer."""

    node_class:        ClassVar[str]                 = "Code"
    node_subclass:     ClassVar[str]                 = "Basic"
    node_name:         ClassVar[Optional[str]]       = "Code Display"
    node_description:  ClassVar[Optional[str]]       = "Renders code with syntax highlighting."
    node_tags:         ClassVar[List[str]]           = ["code", "syntax", "display", "threaded"]
    node_icon:         ClassVar[Optional[str]]       = "code"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    execution = Execution.THREADED
    inputs = (Input("code", "string"), Input("language", "string"))
    # Passthrough outputs, as the Markdown viewer outputs its HTML.
    outputs = (Output("code", "string"), Output("language", "string"))

    def structure(self, facts: Dict[str, Any]) -> Structure:
        return Structure(controls=[
            Display("rendered_code", None, format="code", language=facts["language"]),
        ])

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        code = str(inputs.get("code") or "")
        ctx.display("rendered_code", code)
        return {"code": code, "language": _language_of(inputs)}


# ══════════════════════════════════════════════════════════════════════
# Node 2: Pure Source Editor
# ══════════════════════════════════════════════════════════════════════
@register_node
class CodeInputNode(_FollowsLanguage, NodeDef):
    """Interactive code editor acting as a graph source."""

    node_class:        ClassVar[str]                 = "Code"
    node_subclass:     ClassVar[str]                 = "Basic"
    node_name:         ClassVar[Optional[str]]       = "Code Input"
    node_description:  ClassVar[Optional[str]]       = "Editable code source node with syntax highlighting."
    node_tags:         ClassVar[List[str]]           = ["code", "edit", "source", "input"]
    node_icon:         ClassVar[Optional[str]]       = "code"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    execution = Execution.THREADED
    inputs = (Input("language", "string"),)
    outputs = (Output("code", "string"), Output("language", "string"))

    def structure(self, facts: Dict[str, Any]) -> Structure:
        return Structure(controls=[
            Code("internal_code", None, language=facts["language"], debounce_ms=100),
        ])

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        return {"code": str(inputs.get("internal_code") or ""),
                "language": _language_of(inputs)}


# ══════════════════════════════════════════════════════════════════════
# Node 3: Bidirectional editor
# ══════════════════════════════════════════════════════════════════════
@register_node
class CodeEditInputNode(_FollowsLanguage, NodeDef):
    """Editable code that lets upstream overwrite local content.

    A new upstream text replaces the local text and goes out; until the
    upstream text changes again, local edits go out.
    """

    node_class:        ClassVar[str]                 = "Code"
    node_subclass:     ClassVar[str]                 = "Basic"
    node_name:         ClassVar[Optional[str]]       = "Code Edit"
    node_description:  ClassVar[Optional[str]]       = "Editable code. Upstream input overwrites local content."
    node_tags:         ClassVar[List[str]]           = ["code", "edit", "input", "overwrite"]
    node_icon:         ClassVar[Optional[str]]       = "code"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY
    node_title:        ClassVar[Optional[str]]       = "Code Edit (Input)"

    execution = Execution.THREADED
    inputs = (Input("code_in", "string"), Input("language", "string"))
    outputs = (Output("code_out", "string"), Output("language", "string"))

    def structure(self, facts: Dict[str, Any]) -> Structure:
        # Not named after the input, so it stays local text (INTERNAL)
        # rather than a fallback the upstream value would replace.
        return Structure(controls=[
            Code("internal_code", None, language=facts["language"], debounce_ms=100),
        ])

    def __init__(self) -> None:
        # The last upstream text seen, and one waiting to be written into
        # the editor.  Written by compute() (worker), read by on_finished
        # (main thread) after the run.
        self._last_input_val: Optional[str] = None
        self._pending_overwrite: Optional[str] = None

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        language = _language_of(inputs)
        incoming = inputs.get("code_in")
        if incoming is not None and incoming != self._last_input_val:
            self._last_input_val = incoming
            self._pending_overwrite = incoming
            return {"code_out": incoming, "language": language}
        return {"code_out": str(inputs.get("internal_code") or ""), "language": language}

    def on_finished(self, ui: NodeUI) -> None:
        if self._pending_overwrite is not None:
            text, self._pending_overwrite = self._pending_overwrite, None
            ui.set("internal_code", text)


# ══════════════════════════════════════════════════════════════════════
# Node 4: Diff viewer (compute unified diff between two strings)
# ══════════════════════════════════════════════════════════════════════
@register_node
class CodeDiffNode(_FollowsLanguage, NodeDef):
    """Compute and display a unified diff between two strings.

    Inputs ``old`` and ``new`` are diffed by :func:`make_unified_diff`;
    the diff is shown with added and removed lines marked (line bodies
    highlighted in the node's language) and goes out on ``diff``.
    """

    node_class:        ClassVar[str]                 = "Code"
    node_subclass:     ClassVar[str]                 = "Basic"
    node_name:         ClassVar[Optional[str]]       = "Code Diff"
    node_description:  ClassVar[Optional[str]]       = "Compute and display a unified diff of two strings."
    node_tags:         ClassVar[List[str]]           = ["code", "diff", "compare", "display", "threaded"]
    node_icon:         ClassVar[Optional[str]]       = "code"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    #: Labels in the diff header, and the lines of context around each
    #: change (``n=`` in difflib).
    fromfile: ClassVar[str] = "before"
    tofile: ClassVar[str] = "after"
    context_lines: ClassVar[int] = 3

    execution = Execution.THREADED
    inputs = (Input("old", "string"), Input("new", "string"), Input("language", "string"))
    outputs = (Output("diff", "string"), Output("language", "string"))

    def structure(self, facts: Dict[str, Any]) -> Structure:
        return Structure(controls=[
            Display("rendered_diff", None, format="diff", language=facts["language"]),
        ])

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        old = str(inputs.get("old") or "")
        new = str(inputs.get("new") or "")
        try:
            diff = make_unified_diff(old, new, fromfile=self.fromfile, tofile=self.tofile,
                                     n=self.context_lines)
        except Exception as exc:
            log.error("Diff computation failed: %s", exc)
            diff = f"# Diff error: {exc}"
        ctx.display("rendered_diff", diff)
        return {"diff": diff, "language": _language_of(inputs)}
