# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only
"""
import re
import time
from pathlib import Path
from typing import Any, ClassVar, Dict, List, Optional, Union

from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import (
    QFormLayout, QLineEdit, QSpinBox, QLabel, QProgressBar
)

from weave.node.base import VerticalSizePolicy
from weave.node.threaded import ThreadedManualNode
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import STREAM_ONLY
from weave.widgets.sync_button import SyncButton
from weave.widgets.separator_line import SeparatorLine


@register_node
class FileKeywordSearchNode(ThreadedManualNode):
    """
    A ThreadedManualNode that searches a list of files for a specific keyword.

    This node offloads heavy file I/O and text processing to a background
    worker thread, ensuring the main Qt UI remains responsive. It features
    a smart extraction heuristic that formats context blocks differently
    for code (lines) versus prose (sentences).
    """

    # Cross-thread signal: emits status message (str) and progress fraction (float: 0.0 to 1.0)
    search_progress = Signal(str, float)

    node_class:           ClassVar[str] = "File I/O"
    node_subclass:        ClassVar[str] = "Search"
    node_name:            ClassVar[Optional[str]] = "Contextual Keyword Search"
    node_description:     ClassVar[Optional[str]] = "Searches files for a keyword with streaming progress."
    node_icon:            ClassVar[str]                 = "search"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Keyword Search", **kwargs: Any) -> None:
        """
        Initializes the node, defines graph ports, and builds the declarative UI.

        Args:
            title (str): The display title of the node on the graph.
            **kwargs: Additional framework-level keyword arguments.
        """
        super().__init__(title=title, **kwargs)

        # 1. Add graph ports
        self.add_input("files", datatype="list")
        self.add_input("keyword", datatype="string")
        self.add_input("char_limit", datatype="int")
        self.add_output("results", datatype="dict")

        # 2. Build layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Create widgets, add to layout, register
        self._keyword_edit = QLineEdit()
        self._keyword_edit.setPlaceholderText("Enter keyword...")
        form.addRow("Keyword:", self._keyword_edit)
        self._widget_core.register_widget(
            "keyword", self._keyword_edit,
            role=PortRole.BIDIRECTIONAL,
            datatype="string",
            default="",
            add_to_layout=False
        )

        self._limit_spin = QSpinBox()
        self._limit_spin.setRange(100, 10000)
        self._limit_spin.setValue(2000)
        self._limit_spin.setSuffix(" chars")
        form.addRow("Max Length:", self._limit_spin)
        self._widget_core.register_widget(
            "char_limit", self._limit_spin,
            role=PortRole.BIDIRECTIONAL,
            datatype="int",
            default=2000,
            add_to_layout=False
        )

        # Progress Bar (1000 steps for UI-only scaling)
        self._progress_bar = QProgressBar()
        self._progress_bar.setRange(0, 1000)
        self._progress_bar.setValue(0)
        self._progress_bar.setTextVisible(False)
        self._progress_bar.setFixedHeight(8)
        form.addRow(self._progress_bar)
        self._widget_core.register_widget(
            "progress", self._progress_bar,
            role=PortRole.DISPLAY, datatype="float",
            add_to_layout=False, policy=STREAM_ONLY,
        )

        # Action Button
        self._search_btn = SyncButton(initial_text="Search Files",
                                      initial_icon="search")
        self._search_btn.clicked.connect(self.execute)
        form.addRow(self._search_btn)
        # No role/policy: the QPushButton contract supplies INTERNAL + ACTION.
        self._widget_core.register_widget(
            "search_btn", self._search_btn,
            add_to_layout=False
        )

        form.addRow(SeparatorLine())

        # Status Label
        self._status_label = QLabel("Ready")
        self._status_label.setStyleSheet("color: gray; font-style: italic;")
        self._status_label.setWordWrap(True)
        form.addRow(self._status_label)
        self._widget_core.register_widget(
            "status", self._status_label,
            role=PortRole.DISPLAY,
            datatype="string",
            add_to_layout=False
        )

        # Connect background worker signal to main thread slot
        self.search_progress.connect(self._on_progress_update)

        # 4 & 5. Mount WidgetCore and patch proxy
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        self.on_ui_change()

    @Slot(str, float)
    def _on_progress_update(self, msg: str, progress_val: float) -> None:
        """
        Thread-safe slot to handle UI updates from the background worker.

        Args:
            msg (str): The cosmetic status message to display.
            progress_val (float): A normalized value (0.0 to 1.0) indicating progress.
        """
        self._widget_core.push_display("status", msg)

        # Clamp between 0.0 and 1.0, then scale to 1000 for the QProgressBar
        clamped_val = min(max(progress_val, 0.0), 1.0)
        scaled_int_val = int(clamped_val * 1000)

        # Update via WidgetCore or bypass directly to widget if bypass preferred
        self._progress_bar.setValue(scaled_int_val)

    @staticmethod
    def is_text_file(file_path: Union[str, Path], chunk_size: int = 1024) -> bool:
        """
        Returns True if the file is likely text, False if binary.
        Combines null-byte detection with trial decoding (UTF-8 then Latin-1).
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

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """
        Background worker execution block for the node.
        """
        files: List[Union[str, Path]] = inputs.get("files", [])
        keyword: str = inputs.get("keyword", "").strip()
        char_limit: int = inputs.get("char_limit", 2000)

        if not files or not keyword:
            self.search_progress.emit("No files or keyword provided.", 0.0)
            return {"results": {}}

        results_dict: Dict[str, List[str]] = {}

        self.search_progress.emit("Calculating workload...", 0.0)

        # 1. PRE-PASS: Calculate Total Bytes (Fast Operation)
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
            self.search_progress.emit("No valid files to search.", 1.0)
            return {"results": {}}

        # 2. SETUP FOR THREAD SAFE PROGRESS AND THROTTLING
        total_files = len(valid_paths)
        processed_bytes = 0

        # Throttling config (0.05 seconds = 20 UI updates per second max)
        last_emit_time = time.monotonic()
        update_interval = 0.05

        self.search_progress.emit("Starting search...", 0.0)

        for i, path_obj in enumerate(valid_paths):
            # Cooperative Cancellation Check
            if self.is_compute_cancelled():
                self.search_progress.emit("Search cancelled.", 0.0)
                return {"results": results_dict}

            # Safely grab current file size
            try:
                file_size = path_obj.stat().st_size
            except OSError:
                continue

            # If it's a binary file, skip searching but ADD its size to progress
            if not self.is_text_file(path_obj):
                processed_bytes += file_size
                continue

            try:
                try:
                    text = path_obj.read_text(encoding="utf-8", errors="strict")
                except UnicodeDecodeError:
                    text = path_obj.read_text(encoding="latin-1", errors="ignore")

                if keyword.lower() in text.lower():
                    contexts = self._extract_context(text, keyword, char_limit)
                    if contexts:
                        results_dict[str(path_obj)] = contexts
            except Exception:
                # Gracefully skip locked files or unreadable encodings
                pass

            # Mark file bytes as completely processed
            processed_bytes += file_size

            # 3. THROTTLED EMISSION (Prevents UI lockups for thousands of small files)
            current_time = time.monotonic()
            if current_time - last_emit_time >= update_interval or i == total_files - 1:
                # Compute size-based progress
                progress = processed_bytes / total_bytes

                self.search_progress.emit(f"Searching file {i+1}/{total_files}...", progress)
                last_emit_time = current_time

        self.search_progress.emit("Search complete.", 1.0)
        return {"results": results_dict}

    def _extract_context(self, text: str, keyword: str, limit: int) -> List[str]:
        """Analyzes the text format (code vs. prose) and extracts contextual chunks."""
        blocks = []
        lines = text.splitlines()

        is_code = (len(text) / max(1, len(lines))) < 120

        if is_code:
            for i, line in enumerate(lines):
                if keyword.lower() in line.lower():
                    start_idx = max(0, i - 2)
                    end_idx = min(len(lines), i + 3)
                    context_chunk = "\n".join(lines[start_idx:end_idx])
                    blocks.append(self._truncate_to_words(context_chunk, limit))
        else:
            sentences = re.split(r'(?<=[.!?])\s+', text)
            for i, sentence in enumerate(sentences):
                if keyword.lower() in sentence.lower():
                    start_idx = max(0, i - 2)
                    end_idx = min(len(sentences), i + 3)
                    context_chunk = " ".join(sentences[start_idx:end_idx])
                    blocks.append(self._truncate_to_words(context_chunk, limit))

        return list(dict.fromkeys(blocks))

    def _truncate_to_words(self, text: str, limit: int) -> str:
        """Truncates text up to the specified limit without breaking words."""
        if len(text) <= limit:
            return text

        truncated = text[:limit]
        last_space = truncated.rfind(' ')
        if last_space > 0:
            truncated = truncated[:last_space]

        return truncated + " [...]"

    def on_evaluate_finished(self) -> None:
        """Called on the main thread after the background worker completes."""
        super().on_evaluate_finished()
        self._progress_bar.setValue(1000)
        self._widget_core.push_display("status", "Search complete.")

    def cleanup(self) -> None:
        """Safely destroys the node, cancels background workers, and disconnects signals."""
        self.cancel_compute()
        try:
            self.search_progress.disconnect(self._on_progress_update)
        except RuntimeError:
            pass
        self._search_btn.cleanup()
        super().cleanup()
