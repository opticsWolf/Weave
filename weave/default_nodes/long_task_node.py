# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: Apache-2.0

long_task_node.py
-----------------
LongRunningTaskNode — a diagnostic node for exercising the framework's
long-compute behavior: eval fences, undo interaction during computes,
cooperative cancellation (and what happens when a compute ignores it),
progress streaming, and compute-error surfacing.

Knobs
-----
Duration        How long compute() runs.
Respect cancel  ON  = polls ``is_compute_cancelled()`` every tick
                      (well-behaved node; cancellation latency ≈ tick).
                OFF = never polls — simulates a rude compute that holds
                      its fence token for the full duration no matter
                      what (reproduces undo/fence starvation scenarios).
Fail at end     Raises RuntimeError at the end of the run to exercise
                the node_error signal / last_error path.

The node auto-evaluates: connecting an upstream or changing a widget
re-triggers the run (cancelling any in-flight one), which is exactly
the undo/redo interaction pattern that exposed the fence stall.
"""
from __future__ import annotations

import time
from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Qt
from PySide6.QtWidgets import (
    QCheckBox,
    QDoubleSpinBox,
    QFormLayout,
    QFrame,
    QLabel,
    QProgressBar,
)

from weave.node.basenode import VerticalSizePolicy
from weave.logger import get_logger
from weave.noderegistry import register_node
from weave.node.threadednodes import ThreadedNode
from weave.widgetcore import PortRole, WidgetCore
from weave.widgetcore.binding_policy import STREAM_ONLY, debounced

log = get_logger("LongTaskNode")

_TICK_S = 0.05  # worker loop tick


@register_node
class LongRunningTaskNode(ThreadedNode):
    """Configurable long-running compute for behavior testing."""

    node_class:        ClassVar[str]                 = "Demo"
    node_subclass:     ClassVar[str]                 = "Utility"
    node_name:         ClassVar[Optional[str]]       = "Long Running Task"
    node_description:  ClassVar[Optional[str]]       = (
        "Diagnostic node: configurable-duration compute with progress "
        "streaming, optional cancel-ignoring, and optional failure — "
        "for testing fences, undo, and cancellation behavior.")
    node_tags:         ClassVar[Optional[List[str]]] = [
        "test", "diagnostic", "long", "fence", "cancel", "threaded"]
    node_icon:         ClassVar[Optional[str]]       = "stopwatch"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Long Running Task", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Graph ports — payload passthrough so the node slots into
        # any chain and delays/propagates whatever flows through it.
        self.add_input("in", datatype="any")
        self.add_output("out", datatype="any")
        self.add_output("elapsed", datatype="float")

        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        self.node_streamed.connect(self._widget_core.apply_stream)

        # 3. Duration
        self._spin_duration = QDoubleSpinBox()
        self._spin_duration.setRange(0.1, 3600.0)
        self._spin_duration.setValue(5.0)
        self._spin_duration.setDecimals(1)
        self._spin_duration.setSuffix(" s")
        form.addRow("Duration:", self._spin_duration)
        self._widget_core.register_widget(
            "duration_s", self._spin_duration,
            role=PortRole.INTERNAL, datatype="float", default=5.0,
            add_to_layout=False, policy=debounced(300),
        )

        # 4. Behavior toggles
        self._chk_respect_cancel = QCheckBox("Respect cancel requests")
        self._chk_respect_cancel.setChecked(True)
        self._chk_respect_cancel.setToolTip(
            "OFF simulates a rude compute that never polls "
            "is_compute_cancelled() and holds its fence token for the "
            "full duration.")
        form.addRow(self._chk_respect_cancel)
        self._widget_core.register_widget(
            "respect_cancel", self._chk_respect_cancel,
            role=PortRole.INTERNAL, datatype="bool", default=True,
            add_to_layout=False,
        )

        self._chk_fail = QCheckBox("Fail at end")
        self._chk_fail.setToolTip(
            "Raise RuntimeError when the run completes, to exercise "
            "node_error / last_error handling.")
        form.addRow(self._chk_fail)
        self._widget_core.register_widget(
            "fail_at_end", self._chk_fail,
            role=PortRole.INTERNAL, datatype="bool", default=False,
            add_to_layout=False,
        )

        form.addRow(QFrame(frameShape=QFrame.Shape.HLine,
                           frameShadow=QFrame.Shadow.Sunken))

        # 5. Status + progress (stream-only: UI updates bypass eval)
        self._label_status = QLabel("Idle")
        self._label_status.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self._label_status.setMinimumWidth(140)
        form.addRow("Status:", self._label_status)
        self._widget_core.register_widget(
            "status_text", self._label_status,
            role=PortRole.DISPLAY, datatype="str", add_to_layout=False,
        )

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

        # 6. Mount
        self.set_content_widget(self._widget_core)
        self.compute_progress.connect(self._on_progress_percent)
        self.compute_started.connect(lambda: self._set_status("Running…"))
        self.compute_cancelled.connect(lambda: self._set_status("Cancelled ✕"))
        self.compute_error.connect(lambda _msg: self._set_status("Failed ⚠"))

        self.on_ui_change()

    # ── UI helpers (main thread) ─────────────────────────────────────

    def _set_status(self, text: str) -> None:
        try:
            self._widget_core.push_display("status_text", text)
        except RuntimeError:
            pass

    def _on_progress_percent(self, percent: int) -> None:
        self._progress_bar.setValue(percent * 10)

    # ── Worker ───────────────────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        duration = max(0.1, float(inputs.get("duration_s") or 5.0))
        respect_cancel = bool(inputs.get("respect_cancel", True))
        fail_at_end = bool(inputs.get("fail_at_end", False))
        payload = inputs.get("in")

        start = time.perf_counter()
        elapsed = 0.0
        while elapsed < duration:
            if respect_cancel and self.is_compute_cancelled():
                # Cooperative exit — ThreadedNode routes this to the
                # cancelled path because the token is set.
                return {}

            time.sleep(_TICK_S)
            elapsed = time.perf_counter() - start

            fraction = min(1.0, elapsed / duration)
            self.report_progress(int(fraction * 100))
            self.emit_stream("progress", fraction)

        self.report_progress(100)
        self.emit_stream("progress", 1.0, throttle_ms=0)

        if fail_at_end:
            raise RuntimeError(
                f"LongRunningTaskNode: intentional failure after {duration:.1f}s")

        return {"out": payload, "elapsed": round(elapsed, 3)}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        self._set_status("Done ✓")

    # ── Teardown ─────────────────────────────────────────────────────

    def cleanup(self) -> None:
        self.cancel_compute()
        try:
            self.node_streamed.disconnect(self._widget_core.apply_stream)
        except (RuntimeError, TypeError):
            pass
        super().cleanup()  # MUST be last
