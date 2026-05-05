# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.

Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

weave_progress_bar.py

example usage:
self._status = WeaveProgressBar(
    initial_value=0, 
    prefix="Processing: ", 
    suffix=" / 1000",
    minimum=0,
    maximum=1000,
    bar_height=8,          # Slim profile like CountdownTimerNode
    high_frequency=True    # Forces repaints for butter-smooth UI updates
)

self._status = WeaveProgressBar(
    initial_value="00:10.00", 
    suffix=" left", 
    min_width=140
)
self._status.set_value("00:08.50") # Displays: "00:08.50 left"

"""
from typing import Any, List, Optional
from PySide6.QtCore import QObject, Qt
from PySide6.QtWidgets import QLabel, QVBoxLayout, QWidget, QProgressBar

from weave.widgetcore.composite_value_widget import CompositeValueWidget
from weave.panel.mirror_contracts import MirrorContract


class WeaveProgressBar(CompositeValueWidget):
    """
    A display-only status widget for Weave nodes.
    V4 Compliant: Follows §6.5.2 contract, §6.5.3 mirror rules, and §8.4 DISPLAY semantics.
    """
    def __init__(
        self, 
        parent: Optional[QWidget] = None, 
        initial_value: Any = "Idle",
        prefix: str = "",
        suffix: str = "",
        alignment: Qt.AlignmentFlag = Qt.AlignmentFlag.AlignCenter,
        min_width: int = 140,
        show_label: bool = True,
        bar_height: int = 8,
        minimum: int = 0,
        maximum: int = 100,
        high_frequency: bool = False
    ) -> None:
        super().__init__(parent)
        
        # 1. Store constructor state for mirror cloning (§6.5.3)
        self._prefix = prefix
        self._suffix = suffix
        self._alignment = alignment
        self._min_width = min_width
        self._show_label = show_label
        self._bar_height = bar_height
        self._high_frequency = high_frequency
        self._current_value = initial_value
        
        # 2. Setup the inner label (Formatting layer)
        self._label = QLabel()
        self._label.setAlignment(self._alignment)
        self._label.setMinimumWidth(self._min_width)
        self._label.setVisible(self._show_label)
        
        # 3. Setup the progress bar (Data layer)
        self._progress_bar = QProgressBar()
        self._progress_bar.setRange(minimum, maximum)
        self._progress_bar.setTextVisible(False)
        self._progress_bar.setFixedHeight(self._bar_height)
        
        # 4. Mount the widgets in a zero-margin layout
        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.addWidget(self._label)
        layout.addWidget(self._progress_bar)
        
        self._refresh_display()
        self._update_progress_bar(self._current_value)

    def _refresh_display(self) -> None:
        """Updates the inner label with the decorated string."""
        self._label.setText(f"{self._prefix}{self._current_value}{self._suffix}")

    def _update_progress_bar(self, value: Any) -> None:
        """Attempts to parse the value to update the QProgressBar natively."""
        try:
            numeric_val = float(value)
            self._progress_bar.setValue(int(numeric_val))
            
            # High-frequency repaint optimization (§10.2 / R10.2)
            if self._high_frequency:
                if hasattr(self._progress_bar, 'viewport'):
                    self._progress_bar.viewport().update()
                else:
                    self._progress_bar.update()
        except (ValueError, TypeError):
            # Non-numeric values (e.g., timecodes) bypass the bar but 
            # the label still updates via _refresh_display() in _write()
            pass

    # ── CompositeValueWidget Contract (§6.5.2) ──────────────────────────
    def _read(self) -> Any:
        """Return the widget's current *raw* logical value."""
        return self._current_value

    def _write(self, value: Any) -> None:
        """
        Triggered by WidgetCore or direct calls when upstream data changes.
        Updates formatted label and bar without bypassing base-class dedup/signal blocking.
        """
        self._current_value = "" if value is None else value
        self._refresh_display()
        self._update_progress_bar(value)

    def _internal_signal_sources(self) -> List[QObject]:
        """
        Returns [] because this is a DISPLAY-only widget. 
        User interaction with inner widgets is intentionally ignored to prevent 
        drift between graph state and UI preview.
        """
        return []

    # ── Mirror Contract (§6.5.3) ────────────────────────────────────────
    # Constructor-state cloning ONLY. Value sync is automatic via inherited USER property.
    __mirror__ = MirrorContract(
        clone=lambda src, _b: WeaveProgressBar(
            initial_value=src._current_value,
            prefix=src._prefix,
            suffix=src._suffix,
            alignment=src._alignment,
            min_width=src._min_width,
            show_label=src._show_label,
            bar_height=src._bar_height,
            minimum=src._progress_bar.minimum(),
            maximum=src._progress_bar.maximum(),
            high_frequency=src._high_frequency
        ),
    )
