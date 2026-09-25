# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: LGPL-3.0-only
countdown_timer_node.py
------------------------
Updated CountdownTimerNode utilizing STREAM_ONLY policy for the QProgressBar.
Progress bar spans 0-1000 steps, while the graph output strictly emits 0.0 to 1.0.
"""
from __future__ import annotations
import time
from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Qt, Signal, Slot
from PySide6.QtWidgets import (
    QDoubleSpinBox,
    QFormLayout,
    QFrame,
    QProgressBar,
    QLabel,
)

from weave.node.threaded import ThreadedManualNode
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.node.base import VerticalSizePolicy
from weave.widgetcore.binding_policy import debounced, STREAM_ONLY
from weave.widgets.sync_button import SyncButton
from weave.logger import get_logger

log = get_logger("CountdownTimer")


@register_node
class CountdownTimerNode(ThreadedManualNode):
    """Manual threaded countdown timer with mirrored buttons and streaming progress."""

    node_class:        ClassVar[str]                 = "Demo"
    node_subclass:     ClassVar[str]                 = "Utility"
    node_name:         ClassVar[Optional[str]]       = "Countdown Timer"
    node_description:  ClassVar[Optional[str]]       = "Smooth timer with streaming progress and mirror support."
    node_tags:         ClassVar[Optional[List[str]]] = ["timer", "countdown", "manual", "threaded", "streaming"]
    node_icon:         ClassVar[Optional[str]]       = "stopwatch"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    # Cross-thread signal for high-fidelity UI updates
    progress_updated = Signal(float, float)

    def __init__(self, title: str = "Countdown Timer", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)
        self._timer_state: str = "IDLE"

        # 1. Graph ports
        self.add_input("duration", datatype="float")
        self.add_output("remaining", datatype="float")
        self.add_output("progress", datatype="float")  # Emits 0.0 to 1.0
        self.add_output("finished", datatype="bool")

        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # Connect node-level streaming to WidgetCore's stream applier
        if hasattr(self, "node_streamed"):
            self.node_streamed.connect(self._widget_core.apply_stream)

        # 3. Duration input
        self._spin_duration = QDoubleSpinBox()
        self._spin_duration.setRange(0.1, 3600.0)
        self._spin_duration.setValue(10.0)
        self._spin_duration.setDecimals(1)
        self._spin_duration.setSuffix(" s")
        form.addRow("Duration:", self._spin_duration)
        self._widget_core.register_widget(
            "duration", self._spin_duration,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=10.0,
            add_to_layout=False, policy=debounced(300),
        )

        form.addRow(QFrame(frameShape=QFrame.Shape.HLine, frameShadow=QFrame.Shadow.Sunken))

        # 4. Status label (DISPLAY role -> TRANSIENT policy)
        self._label_status = QLabel("Idle")
        self._label_status.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self._label_status.setMinimumWidth(140)
        form.addRow("Status:", self._label_status)
        self._widget_core.register_widget(
            "status_text", self._label_status,
            role=PortRole.DISPLAY, datatype="str", add_to_layout=False,
        )

        # 5. Progress bar (1000 steps, UI-only scaling)
        self._progress_bar = QProgressBar()
        self._progress_bar.setRange(0, 1000)
        self._progress_bar.setValue(0)
        self._progress_bar.setTextVisible(False)
        self._progress_bar.setFixedHeight(8)
        form.addRow(self._progress_bar)

        self._widget_core.register_widget(
            "progress", self._progress_bar,
            role=PortRole.DISPLAY, datatype="float",
            add_to_layout=False, policy=STREAM_ONLY,  # Bypasses eval, updates UI directly
        )

        form.addRow(QFrame(frameShape=QFrame.Shape.HLine, frameShadow=QFrame.Shadow.Sunken))

        # 6. Action Buttons
        self._btn_start_pause = SyncButton(initial_text="Start")
        self._btn_start_pause.setMinimumWidth(90)
        self._btn_start_pause.clicked.connect(self._on_start_pause)
        form.addRow(self._btn_start_pause)
        # No role/policy: SyncButton's contract supplies INTERNAL + ACTION,
        # so set_label("Pause") cannot be misread as a graph edit.
        self._widget_core.register_widget(
            "btn_start_pause", self._btn_start_pause,
            add_to_layout=False,
        )

        self._btn_stop = SyncButton(initial_text="Stop")
        self._btn_stop.setMinimumWidth(90)
        self._btn_stop.setEnabled(False)
        self._btn_stop.clicked.connect(self._on_stop)
        form.addRow(self._btn_stop)
        self._widget_core.register_widget(
            "btn_stop", self._btn_stop,
            add_to_layout=False,
        )

        # 7. Mount & Patch
        self.set_content_widget(self._widget_core)
        self.progress_updated.connect(self._on_live_update)

        # Initial structural sync
        self.on_ui_change()

    def on_ui_change(self) -> None:
        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)
        super().on_ui_change()

    def _on_start_pause(self) -> None:
        if self._timer_state == "IDLE":
            self._timer_state = "RUNNING"
            self._update_ui()
            self.execute()
        elif self._timer_state == "RUNNING":
            self._timer_state = "PAUSED"
            self._update_ui()
            self._set_pulse_active(False)
        elif self._timer_state == "PAUSED":
            self._timer_state = "RUNNING"
            self._update_ui()
            self._set_pulse_active(True)

    def _on_stop(self) -> None:
        if self._timer_state in ("RUNNING", "PAUSED"):
            self._timer_state = "IDLE"
            self._update_ui()
            self._set_pulse_active(False)
            # Force final broadcast so downstream nodes see idle state
            self.execute()

    def _update_ui(self) -> None:
        if self._timer_state == "IDLE":
            self._btn_start_pause.set_label("Start")
            self._btn_stop.setEnabled(False)
            self._spin_duration.setEnabled(True)
            self._progress_bar.setValue(0)
        elif self._timer_state == "RUNNING":
            self._btn_start_pause.set_label("Pause")
            self._btn_stop.setEnabled(True)
            self._spin_duration.setEnabled(False)
        elif self._timer_state == "PAUSED":
            self._btn_start_pause.set_label("Play")
            self._btn_stop.setEnabled(True)
            self._spin_duration.setEnabled(False)
            self._set_status_text("Paused")

    def _set_status_text(self, text: str) -> None:
        self._widget_core.push_display("status_text", text)

    def _set_pulse_active(self, active: bool) -> None:
        try:
            if active and hasattr(self, '_start_computing_pulse'):
                self._start_computing_pulse()
            elif not active and hasattr(self, '_stop_computing_pulse'):
                self._stop_computing_pulse()
        except Exception:
            pass

    @staticmethod
    def _format_time(seconds: float) -> str:
        mins = int(seconds) // 60
        secs = seconds % 60
        return f"{mins:02d}:{secs:05.2f} left"

    @Slot(float, float)
    def _on_live_update(self, remaining: float, progress: float) -> None:
        """Main-thread slot for high-fidelity UI updates."""
        if self._timer_state == "RUNNING":
            self._set_status_text(self._format_time(remaining))
            # Scale 0.0-1.0 to 0-1000 for the progress bar
            self._progress_bar.setValue(int(progress * 1000))

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        duration = float(inputs.get("duration", 10.0))
        elapsed = 0.0
        last_time = time.perf_counter()

        while True:
            if self.is_compute_cancelled():
                return {}

            if self._timer_state == "IDLE":
                # Clear side-channels & broadcast initial state
                self.emit_stream("progress", 0.0, throttle_ms=0)
                self.emit_stream("finished", False, throttle_ms=0)
                return {"remaining": duration, "progress": 0.0, "finished": False}

            current_time = time.perf_counter()
            delta = current_time - last_time
            last_time = current_time

            if self._timer_state == "RUNNING":
                elapsed += delta
                remaining = max(0.0, duration - elapsed)
                progress = min(1.0, elapsed / duration) if duration > 0 else 1.0

                # Graph outputs emit strictly 0.0 to 1.0
                self.emit_stream("remaining", remaining, throttle_ms=0)
                self.emit_stream("progress", progress, throttle_ms=0)
                self.emit_stream("finished", False, throttle_ms=0)

                # Fire cross-thread UI signal
                self.progress_updated.emit(remaining, progress)

                if elapsed >= duration:
                    self.emit_stream("finished", True, throttle_ms=0)
                    return {"remaining": 0.0, "progress": 1.0, "finished": True}

            time.sleep(0.05)

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        if self._timer_state == "RUNNING" and self._get_cached_value("finished"):
            self._timer_state = "IDLE"
            self._set_status_text("Finished ✓")
            self._progress_bar.setValue(1000)
            self._update_ui()

    def cleanup(self) -> None:
        self.cancel_compute()
        try:
            self.progress_updated.disconnect(self._on_live_update)
        except RuntimeError:
            pass
        if hasattr(self, "node_streamed"):
            try:
                self.node_streamed.disconnect(self._widget_core.apply_stream)
            except (RuntimeError, TypeError):
                pass
        self._btn_start_pause.cleanup()
        self._btn_stop.cleanup()
        super().cleanup()  # MUST be last
