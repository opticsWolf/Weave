# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

countdown_timer_node2.py
------------------------
ThreadedManualNode countdown timer with Start/Pause/Resume controls.
Uses :class:`SyncButton` so that label, icon, tooltip, and enabled
state are mirrored to the dock panel automatically via the button's
:class:`MirrorContract`.

Notes for node authors
~~~~~~~~~~~~~~~~~~~~~~
* Buttons are registered with no explicit ``policy=`` — WidgetCore
  detects the contract's ``action_signal`` and applies the
  :data:`ACTION` preset, so label changes never trigger
  ``on_ui_change`` (which on a ``ThreadedManualNode`` would cancel
  the in-flight worker).
* Direct ``widget.setEnabled(...)`` calls reach the mirror panel —
  WidgetCore listens for ``EnabledChange`` events.
* Status label updates use ``push_display`` so the cosmetic write
  doesn't interact with the dataflow / fence machinery.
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

from weave.threadednodes import ThreadedManualNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.basenode import VerticalSizePolicy
from weave.widgetcore.binding_policy import debounced

from weave.default_widgets.sync_button import SyncButton

from weave.logger import get_logger
log = get_logger("CountdownTimer")


@register_node
class CountdownTimerNode2(ThreadedManualNode):
    """Manual threaded countdown timer with mirrored buttons.

    Combines ``emit_stream`` previews to downstream nodes with a
    dedicated cross-thread signal for high-fidelity local UI updates.
    """

    # Custom signal for live local UI updates (bypasses WidgetCore
    # generic updates so we can format the status label however we
    # like and stay off the eval pipeline).
    progress_updated = Signal(float, float)

    node_class:        ClassVar[str]                 = "Demo"
    node_subclass:     ClassVar[str]                 = "Utility"
    node_name:         ClassVar[Optional[str]]       = "Countdown Timer 2"
    node_description:  ClassVar[Optional[str]]       = "Smooth timer with pause/resume and downstream streaming."
    node_tags:         ClassVar[Optional[List[str]]] = ["timer", "countdown", "manual", "threaded", "utility"]
    node_icon:         ClassVar[Optional[str]]       = "timer"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Countdown Timer", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # State tracking: "IDLE", "RUNNING", "PAUSED"
        self._timer_state: str = "IDLE"

        # 1. Graph ports
        self.add_input("duration", datatype="float")
        self.add_output("remaining", datatype="float")
        self.add_output("progress", datatype="float")
        self.add_output("finished", datatype="bool")

        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Duration input (DEFAULT policy: persistent + eval-triggering)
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

        # 4. Status label — registered so the mirror panel clones it.
        #    No special policy needed: a QLabel resolves to DISPLAY
        #    role by default, which gets the TRANSIENT policy.
        self._label_status = QLabel("Idle")
        self._label_status.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self._label_status.setMinimumWidth(140)
        form.addRow("Status:", self._label_status)
        self._widget_core.register_widget(
            "status_text", self._label_status,
            role=PortRole.DISPLAY, datatype="str",
            add_to_layout=False,
        )

        # 5. Progress bar — same story.
        self._progress_bar = QProgressBar()
        self._progress_bar.setRange(0, 1000)  # High res: 0.1% increments
        self._progress_bar.setValue(0)
        self._progress_bar.setTextVisible(False)
        self._progress_bar.setFixedHeight(8)
        form.addRow(self._progress_bar)
        # NOTE: QProgressBar has no built-in MirrorContract; if you
        # want it to appear in the mirror panel, declare one on the
        # class or via register_mirror_contract.  Skipped here to
        # keep this example focused on the button-mirroring fix.

        form.addRow(QFrame(frameShape=QFrame.Shape.HLine, frameShadow=QFrame.Shadow.Sunken))

        # 6. Buttons — SyncButton declares an action_signal in its
        #    MirrorContract, so WidgetCore auto-selects the ACTION
        #    binding policy (no eval triggering).  We can use the
        #    button's own setEnabled / set_label methods directly;
        #    the mirror panel picks up both via the contract's
        #    display_properties / value_signal channels.
        self._btn_start_pause = SyncButton(initial_text="Start")
        self._btn_start_pause.setMinimumWidth(90)
        self._btn_start_pause.clicked.connect(self._on_start_pause)
        form.addRow(self._btn_start_pause)
        self._widget_core.register_widget(
            "btn_start_pause", self._btn_start_pause,
            role=PortRole.INTERNAL,  # ACTION policy auto-selected
            add_to_layout=False,
        )

        self._btn_stop = SyncButton(initial_text="Stop")
        self._btn_stop.setMinimumWidth(90)
        self._btn_stop.setEnabled(False)
        self._btn_stop.clicked.connect(self._on_stop)
        form.addRow(self._btn_stop)
        self._widget_core.register_widget(
            "btn_stop", self._btn_stop,
            role=PortRole.INTERNAL,  # ACTION policy auto-selected
            add_to_layout=False,
        )

        # Mount and wire signals.
        self.set_content_widget(self._widget_core)
        self.progress_updated.connect(self._on_live_update)

        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        self.on_ui_change()

    # ─── Visual Pulse Control ────────────────────────────────────────

    def _set_pulse_active(self, active: bool) -> None:
        """Manually toggle the UI pulse without dropping the worker."""
        try:
            if active and hasattr(self, '_start_computing_pulse'):
                self._start_computing_pulse()
            elif not active and hasattr(self, '_stop_computing_pulse'):
                self._stop_computing_pulse()
        except Exception as exc:
            log.debug(f"Failed to toggle computing pulse: {exc}")

    # ─── UI Sync & Button Logic ──────────────────────────────────────

    def on_ui_change(self) -> None:
        """Keep the status label matched to 'Duration' when IDLE."""
        if self._timer_state == "IDLE":
            val = self._widget_core.get_port_value("duration")
            if val is not None:
                self._set_status_text(self._format_time(float(val)))
        super().on_ui_change()

    def _on_start_pause(self) -> None:
        if self._timer_state == "IDLE":
            self._timer_state = "RUNNING"
            self._update_ui()
            self.execute()  # Spins up the worker thread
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
            # We don't hard-cancel: the thread exits gracefully via
            # the IDLE check in compute() so it pushes 0.0 resets to
            # downstream nodes.

    def _update_ui(self) -> None:
        """Reflect ``self._timer_state`` in the local widgets.

        Direct ``set_label`` / ``setEnabled`` calls are fine — the
        ACTION policy keeps them off the eval pipeline, and the
        mirror panel sees them via the SyncButton contract.
        """
        if self._timer_state == "IDLE":
            self._btn_start_pause.set_label("Start")
            self._btn_stop.setEnabled(False)
            self._spin_duration.setEnabled(True)
            self._progress_bar.setValue(0)
            # Re-show the configured duration in the status label.
            self.on_ui_change()

        elif self._timer_state == "RUNNING":
            self._btn_start_pause.set_label("Pause")
            self._btn_stop.setEnabled(True)
            self._spin_duration.setEnabled(False)

        elif self._timer_state == "PAUSED":
            # "Play" hits the SyncButton SEMANTIC_MAP and gets the
            # play icon automatically.
            self._btn_start_pause.set_label("Play")
            self._btn_stop.setEnabled(True)
            self._spin_duration.setEnabled(False)
            self._set_status_text("Paused")

    # ─── Status helpers ──────────────────────────────────────────────

    @staticmethod
    def _format_time(seconds: float) -> str:
        mins = int(seconds) // 60
        secs = seconds % 60
        return f"{mins:02d}:{secs:05.2f} left"

    def _set_status_text(self, text: str) -> None:
        """Update the status label without touching the eval pipeline."""
        # push_display: bypasses cache + fence + on_ui_change but
        # still lets the QLabel's own paint signal reach any mirror.
        self._widget_core.push_display("status_text", text)

    # ─── Main Thread Live Update Slot ────────────────────────────────

    @Slot(float, float)
    def _on_live_update(self, remaining: float, progress: float) -> None:
        """Update local widgets butter-smoothly on the main thread."""
        if self._timer_state == "RUNNING":
            self._set_status_text(self._format_time(remaining))
            self._progress_bar.setValue(int(progress * 1000))
            # Force Qt repaint if needed.
            if hasattr(self._progress_bar, 'viewport'):
                self._progress_bar.viewport().update()
            else:
                self._progress_bar.update()

    # ─── Computation (Background Thread) ─────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        duration = float(inputs.get("duration", 10.0))
        elapsed = 0.0
        last_time = time.perf_counter()

        while True:
            # 1. Hard cancellation from the Graph (e.g. node deleted).
            if self.is_compute_cancelled():
                return {}

            # 2. Soft cancellation (User clicked Stop).
            if self._timer_state == "IDLE":
                self.progress_updated.emit(duration, 0.0)  # Reset local UI
                return {"remaining": duration, "progress": 0.0, "finished": False}

            # 3. Track time safely regardless of state.
            current_time = time.perf_counter()
            delta = current_time - last_time
            last_time = current_time

            # 4. Running state logic.
            if self._timer_state == "RUNNING":
                elapsed += delta
                remaining = max(0.0, duration - elapsed)
                progress = min(1.0, elapsed / duration) if duration > 0 else 1.0

                # Send previews to downstream nodes.
                self.emit_stream("remaining", remaining, throttle_ms=0)
                self.emit_stream("progress", progress, throttle_ms=0)

                # Send data to local UI widgets.
                self.progress_updated.emit(remaining, progress)

                if elapsed >= duration:
                    return {"remaining": 0.0, "progress": 1.0, "finished": True}

            # 5. Pace the loop (~20 Hz).
            time.sleep(0.05)

    # ─── Lifecycle Hooks ─────────────────────────────────────────────

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        # Catch natural completion.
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
        super().cleanup()
