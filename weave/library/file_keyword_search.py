# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

file_keyword_search.py
----------------------
A node that searches a list of files for a keyword and outputs, per
file, the passages around each hit.

Declarative node (``docs/DECLARATIVE_NODES.md``): no Qt imports.  The
search runs on a worker when the Search button is pressed; its status
line and progress bar are written from ``compute()``.
"""

from __future__ import annotations

import re
import time
from pathlib import Path
from typing import Any, ClassVar, Dict, List, Optional, Union

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (Action, ComputeContext, Display, Execution, Input, Int,
                        NodeDef, NodeUI, Output, Progress, Separator, Text)

#: At most this many status / progress updates a second.
_UPDATE_INTERVAL_S = 0.05


def is_text_file(file_path: Union[str, Path], chunk_size: int = 1024) -> bool:
    """True if the file is likely text, False if binary.

    Combines null-byte detection with trial decoding (UTF-8, then Latin-1).
    """
    try:
        with open(file_path, 'rb') as f:
            chunk = f.read(chunk_size)
        if not chunk:
            return True
        if b'\x00' in chunk:
            return False
        try:
            chunk.decode('utf-8')
            return True
        except UnicodeDecodeError:
            pass
        chunk.decode('latin-1')
        return True
    except Exception:
        return False


def truncate_to_words(text: str, limit: int) -> str:
    """Cut *text* to at most *limit* characters without breaking a word."""
    if len(text) <= limit:
        return text
    truncated = text[:limit]
    last_space = truncated.rfind(' ')
    if last_space > 0:
        truncated = truncated[:last_space]
    return truncated + " [...]"


def extract_context(text: str, keyword: str, limit: int) -> List[str]:
    """The passages around each hit of *keyword*, each once.

    Code (short lines) is cut into lines, two either side of the hit;
    prose into sentences, two either side.
    """
    blocks = []
    lines = text.splitlines()
    needle = keyword.lower()

    if (len(text) / max(1, len(lines))) < 120:
        units, joiner = lines, "\n"
    else:
        units, joiner = re.split(r'(?<=[.!?])\s+', text), " "
    for i, unit in enumerate(units):
        if needle in unit.lower():
            chunk = joiner.join(units[max(0, i - 2):min(len(units), i + 3)])
            blocks.append(truncate_to_words(chunk, limit))
    return list(dict.fromkeys(blocks))


@register_node
class FileKeywordSearchNode(NodeDef):
    """Searches a list of files for a keyword, on a worker, on demand.

    The output maps each file with a hit to the passages around its hits.
    Progress counts bytes, so a few large files do not stall the bar.
    """

    node_class:           ClassVar[str]                 = "File I/O"
    node_subclass:        ClassVar[str]                 = "Search"
    node_name:            ClassVar[Optional[str]]       = "Contextual Keyword Search"
    node_title:           ClassVar[Optional[str]]       = "Keyword Search"
    node_description:     ClassVar[Optional[str]]       = "Searches files for a keyword with streaming progress."
    node_icon:            ClassVar[str]                 = "search"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED_MANUAL
    inputs = (
        Input("files", "list"),
        Input("keyword", "string"),
        Input("char_limit", "int"),
    )
    outputs = (Output("results", "dict"),)
    controls = (
        # Each backs the input of its name while that is unconnected.
        Text("keyword", "Keyword", placeholder="Enter keyword..."),
        Int("char_limit", "Max Length", default=2000, minimum=100, maximum=10000,
            suffix=" chars"),
        Progress("progress"),
        Action("search_btn", "Search Files", on_click="search"),
        Separator(),
        Display("status", None, default="Ready"),
    )

    def search(self, ui: NodeUI) -> None:
        ui.execute()

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        def report(msg: str, fraction: float) -> None:
            ctx.display("status", msg)
            ctx.display("progress", min(max(fraction, 0.0), 1.0))

        files: List[Union[str, Path]] = inputs.get("files") or []
        keyword = str(inputs.get("keyword") or "").strip()
        char_limit = int(inputs.get("char_limit") or 2000)

        if not files or not keyword:
            report("No files or keyword provided.", 0.0)
            return {"results": {}}

        report("Calculating workload...", 0.0)
        # Pre-pass: the total bytes to search (fast).
        total_bytes = 0
        valid_paths = []
        for filepath in files:
            path_obj = Path(filepath)
            if path_obj.is_file():
                try:
                    total_bytes += path_obj.stat().st_size
                    valid_paths.append(path_obj)
                except OSError:
                    pass

        if not valid_paths or total_bytes == 0:
            report("No valid files to search.", 1.0)
            return {"results": {}}

        results: Dict[str, List[str]] = {}
        total_files = len(valid_paths)
        processed_bytes = 0
        last_emit = time.monotonic()
        report("Starting search...", 0.0)

        for i, path_obj in enumerate(valid_paths):
            if ctx.is_cancelled():
                report("Search cancelled.", 0.0)
                return {"results": results}
            try:
                file_size = path_obj.stat().st_size
            except OSError:
                continue

            # A binary file is skipped, but its bytes count as done.
            if is_text_file(path_obj):
                try:
                    try:
                        text = path_obj.read_text(encoding="utf-8", errors="strict")
                    except UnicodeDecodeError:
                        text = path_obj.read_text(encoding="latin-1", errors="ignore")
                    if keyword.lower() in text.lower():
                        contexts = extract_context(text, keyword, char_limit)
                        if contexts:
                            results[str(path_obj)] = contexts
                except Exception:
                    pass        # a locked file or an unreadable encoding
            processed_bytes += file_size

            # Throttled, so thousands of small files do not flood the UI.
            now = time.monotonic()
            if now - last_emit >= _UPDATE_INTERVAL_S or i == total_files - 1:
                report(f"Searching file {i + 1}/{total_files}...", processed_bytes / total_bytes)
                last_emit = now

        report("Search complete.", 1.0)
        return {"results": results}
