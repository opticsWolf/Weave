# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

text_files.py
-------------
Load text from a file into the graph, and save text to a file on a
button press.

Declarative nodes (``docs/DECLARATIVE_NODES.md``): this module imports
no Qt.  The canvas renders the controls; the same definitions run
headless via ``weave.spec.headless``.
"""
from __future__ import annotations

from pathlib import Path as FsPath
from typing import Any, ClassVar, Dict, List, Optional

from weave.engine.enums import VerticalSizePolicy
from weave.logger import get_logger
from weave.registry import register_node
from weave.spec import (Action, Choice, ComputeContext, Display, Execution,
                        Input, NodeDef, NodeUI, Output, Path, Separator)

log = get_logger("FileLoaderNodes")

_ENCODINGS = ["utf-8", "latin-1", "ascii", "utf-16", "cp1252"]


@register_node
class TextFileLoaderNode(NodeDef):
    """Source node that loads text from a file (TXT, PY, CSV, MD, etc.)."""

    node_class:           ClassVar[str]                 = "IO"
    node_subclass:        ClassVar[str]                 = "File"
    node_name:            ClassVar[Optional[str]]       = "Text File Loader"
    node_description:     ClassVar[Optional[str]]       = "Loads text content from files (txt, csv, py, md)"
    node_tags:            ClassVar[Optional[List[str]]] = ["file", "load", "text", "read", "io", "csv", "md"]
    node_icon:            ClassVar[Optional[str]]       = "file-text"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    outputs = (Output("text", "string"), Output("filepath", "filepath"))
    controls = (
        Path("internal_path", "File", mode="file"),
        Choice("internal_encoding", "Encoding", options=_ENCODINGS),
        Separator(),
        Display("status", "Status", default="Ready"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        if ctx.is_cancelled():
            return {"text": "", "filepath": None}

        path_str = inputs.get("internal_path")
        encoding = inputs.get("internal_encoding") or "utf-8"
        if not path_str or not str(path_str).strip():
            ctx.display("status", "No file selected.")
            return {"text": "", "filepath": None}

        path = FsPath(str(path_str))
        if not path.is_file():
            ctx.display("status", "File not found.")
            return {"text": "", "filepath": path}

        try:
            content = path.read_text(encoding=encoding)
            if ctx.is_cancelled():
                return {"text": "", "filepath": None}
            ctx.display("status", f"Loaded {len(content):,} chars.")
            return {"text": content, "filepath": path}
        except UnicodeDecodeError:
            ctx.display("status", f"Decode Error ({encoding}). Try another.")
            log.error(f"Failed to decode {path.name} using {encoding}")
            return {"text": "", "filepath": path}
        except Exception as exc:
            ctx.display("status", f"Read Error: {str(exc)[:20]}")
            log.error(f"Error reading file {path}: {exc}")
            return {"text": "", "filepath": path}


@register_node
class TextFileSaveNode(NodeDef):
    """Destination node that saves text content only when Save is clicked."""

    node_class:           ClassVar[str]                 = "IO"
    node_subclass:        ClassVar[str]                 = "File"
    node_name:            ClassVar[Optional[str]]       = "Text File Save"
    node_description:     ClassVar[Optional[str]]       = "Saves text content to a destination file on button press"
    node_tags:            ClassVar[Optional[List[str]]] = ["file", "save", "text", "write", "io", "manual", "button"]
    node_icon:            ClassVar[Optional[str]]       = "file-export"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED_MANUAL
    inputs = (Input("text", "string"), Input("filepath", "filepath"))
    outputs = (Output("saved_path", "filepath"),)
    controls = (
        # Backs the filepath input while it is unconnected.
        Path("filepath", "Destination", mode="save_file"),
        Action("btn_save", "Save", on_click="save"),
        Separator(),
        Display("status", "Status", default="Ready"),
    )

    def __init__(self) -> None:
        # Set by the button (main thread), read and cleared by compute()
        # (worker thread): a run started any other way writes nothing.
        self.intent_to_save = False

    def save(self, ui: NodeUI) -> None:
        self.intent_to_save = True
        ui.display("status", "Saving...")
        ui.execute()

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        intent, self.intent_to_save = self.intent_to_save, False
        if ctx.is_cancelled() or not intent:
            return {"saved_path": None}

        text = inputs.get("text", "")
        path_str = inputs.get("filepath")
        if not path_str:
            ctx.display("status", "Awaiting destination path...")
            return {"saved_path": None}

        path = FsPath(str(path_str))
        try:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(str(text), encoding="utf-8")
            if ctx.is_cancelled():
                return {"saved_path": None}
            ctx.display("status", f"Saved {len(str(text)):,} chars.")
            return {"saved_path": path}
        except Exception as exc:
            ctx.display("status", f"Write Error: {str(exc)[:20]}")
            log.error(f"Error saving file {path}: {exc}")
            return {"saved_path": None}
