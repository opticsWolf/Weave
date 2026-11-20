# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Advanced Text File Loader for Weave V6.
Supports manual path picking, upstream path injection, manual UI reloading,
and upstream execution triggers.

Declarative nodes (``docs/DECLARATIVE_NODES.md``): this module imports
no Qt.  The canvas renders the controls; the same definitions run
headless via ``weave.spec.headless``.
"""

from __future__ import annotations

import time
from pathlib import Path as FsPath
from typing import Any, ClassVar, Dict, List, Optional

from weave.engine.enums import VerticalSizePolicy
from weave.logger import get_logger
from weave.registry import register_node
from weave.spec import (Action, Bool, Choice, ComputeContext, Display, Execution,
                        Float, Input, NodeDef, NodeUI, Output, Path)

log = get_logger("AdvancedTextLoader")

_ENCODINGS = ["utf-8", "latin-1", "ascii", "utf-16", "cp1252"]


@register_node
class AdvancedTextLoaderNode(NodeDef):
    """
    Advanced source node that loads text from a file.
    Can be driven manually, by an upstream filepath, or re-triggered dynamically.
    """

    node_class:           ClassVar[str]                 = "IO"
    node_subclass:        ClassVar[str]                 = "File"
    node_name:            ClassVar[Optional[str]]       = "Advanced Text Loader"
    node_description:     ClassVar[Optional[str]]       = "Loads text with dynamic filepath input, trigger, and manual reload capabilities."
    node_tags:            ClassVar[Optional[List[str]]] = ["file", "load", "text", "read", "io", "advanced", "trigger"]
    node_icon:            ClassVar[Optional[str]]       = "file-text"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    # A pulse on "reload" marks the node dirty, so it reads the file again.
    inputs = (Input("filepath", "filepath"), Input("reload", "exec"))
    outputs = (Output("text", "string"), Output("filepath_out", "filepath"))
    controls = (
        # Backs the filepath input while it is unconnected.
        Path("filepath", "File", mode="file"),
        Action("btn_reload", "Reload", on_click="reload"),
        Choice("internal_encoding", "Encoding", options=_ENCODINGS),
        Display("status", "Status", default="Ready"),
    )

    def reload(self, ui: NodeUI) -> None:
        ui.execute()

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        if ctx.is_cancelled():
            return {"text": "", "filepath_out": None}

        path_str = inputs.get("filepath")
        encoding = inputs.get("internal_encoding") or "utf-8"
        if not path_str or not str(path_str).strip():
            ctx.display("status", "No file selected.")
            return {"text": "", "filepath_out": None}

        path = FsPath(str(path_str))
        if not path.is_file():
            ctx.display("status", "File not found.")
            return {"text": "", "filepath_out": path}

        try:
            content = path.read_text(encoding=encoding)
            if ctx.is_cancelled():
                return {"text": "", "filepath_out": None}
            ctx.display("status", f"Loaded {len(content):,} chars.")
            return {"text": content, "filepath_out": path}
        except UnicodeDecodeError:
            ctx.display("status", f"Decode Error ({encoding}). Try another.")
            log.error(f"Failed to decode {path.name} using {encoding}")
            return {"text": "", "filepath_out": path}
        except Exception as exc:
            ctx.display("status", f"Read Error: {str(exc)[:20]}")
            log.error(f"Error reading file {path}: {exc}")
            return {"text": "", "filepath_out": path}


@register_node
class AdvancedTextSaverNode(NodeDef):
    """
    Advanced destination node that saves text content, on Save Now or,
    with auto-save on, a delay after the last change.

    The delay is a cancellable wait inside ``compute()``: a change while
    it waits cancels this run and starts a new one, which waits again.
    """

    node_class:           ClassVar[str]                 = "IO"
    node_subclass:        ClassVar[str]                 = "File"
    node_name:            ClassVar[Optional[str]]       = "Advanced Text Saver"
    node_description:     ClassVar[Optional[str]]       = "Saves text to a file manually or automatically with a debounce timer."
    node_tags:            ClassVar[Optional[List[str]]] = ["file", "save", "text", "write", "io", "auto-save", "timer"]
    node_icon:            ClassVar[Optional[str]]       = "file-export"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("text", "string"), Input("filepath", "filepath"))
    # "on_saved" pulses after each write, so a downstream loader reloads.
    outputs = (Output("saved_path", "filepath"), Output("on_saved", "exec"))
    controls = (
        # Backs the filepath input while it is unconnected.
        Path("filepath", "Destination", mode="save_file"),
        Bool("auto_save", "", default=True, text="Enable Auto-Save"),
        Float("delay_sec", "Delay", default=2.0, minimum=0.5, maximum=10000.0,
              decimals=2, step=0.5, suffix=" sec", show_when=("auto_save", True)),
        Action("btn_save", "Save Now", on_click="save", show_when=("auto_save", False)),
        Display("status", "Status", default="Ready"),
    )

    def __init__(self) -> None:
        # Set by Save Now (main thread), consumed by compute() (worker).
        self.intent_to_save = False
        # What the last write put where: an unchanged save skips the disk.
        self.last_saved_text = ""
        self.last_saved_path = ""
        # Set by a run that wrote; on_finished pulses on_saved for it.
        self.just_saved = False

    def save(self, ui: NodeUI) -> None:
        self.intent_to_save = True
        ui.display("status", "Evaluating...")
        ui.execute()

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        intent, self.intent_to_save = self.intent_to_save, False
        self.just_saved = False
        prev = self.last_saved_path
        unchanged = {"saved_path": FsPath(prev) if prev else None}
        if ctx.is_cancelled():
            return unchanged

        text = str(inputs.get("text", "") or "")
        path_str = str(inputs.get("filepath", "") or "")
        auto_save = bool(inputs.get("auto_save", True))

        if not path_str:
            if intent:
                ctx.display("status", "Awaiting destination path...")
            return unchanged

        if not intent:
            if not auto_save:
                ctx.display("status", "Pending manual save...")
                return unchanged
            delay = float(inputs.get("delay_sec") or 2.0)
            ctx.display("status", f"Saving in {delay:.1f}s...")
            deadline = time.monotonic() + delay
            while time.monotonic() < deadline:
                if ctx.is_cancelled():
                    return unchanged
                time.sleep(0.05)

        if text == self.last_saved_text and path_str == self.last_saved_path:
            ctx.display("status", "Up to date.")
            return {"saved_path": FsPath(path_str)}

        path = FsPath(path_str)
        try:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
        except Exception as exc:
            ctx.display("status", f"Write Error: {str(exc)[:40]}")
            log.error(f"Error saving file {path}: {exc}")
            return unchanged

        self.last_saved_text, self.last_saved_path = text, path_str
        self.just_saved = True
        ctx.display("status", f"Saved {len(text):,} chars.")
        return {"saved_path": path}

    def on_finished(self, ui: NodeUI) -> None:
        if self.just_saved:
            self.just_saved = False
            ui.pulse("on_saved", True)
