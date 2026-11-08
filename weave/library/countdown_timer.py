# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: AGPL-3.0-only

countdown_timer.py
------------------
A manual, threaded countdown with Start/Pause/Stop buttons, a live status
line and a progress bar.  Outputs stream while it runs (``remaining``,
``progress`` 0.0–1.0, ``finished``) and settle when it ends.

Declarative node (``docs/DECLARATIVE_NODES.md``): no Qt imports.  The
button handlers drive the UI through ``ui`` (main thread); ``compute``
drives it through ``ctx`` (worker thread).
"""
from __future__ import annotations

import time
from typing import Any, ClassVar, Dict, List, Optional

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (Action, ComputeContext, Display, Execution, Float,
                        Input, NodeDef, NodeUI, Output, Progress, Separator)


@register_node
class CountdownTimerNode(NodeDef):
    """Manual threaded countdown timer with mirrored buttons and streaming progress."""

    node_class:        ClassVar[str]                 = "Demo"
    node_subclass:     ClassVar[str]                 = "Utility"
    node_name:         ClassVar[Optional[str]]       = "Countdown Timer"
    node_description:  ClassVar[Optional[str]]       = "Smooth timer with streaming progress and mirror support."
    node_tags:         ClassVar[Optional[List[str]]] = ["timer", "countdown", "manual", "threaded", "streaming"]
    node_icon:         ClassVar[Optional[str]]       = "stopwatch"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED_MANUAL
    inputs = (Input("duration", "float"),)
    outputs = (
        Output("remaining", "float"),
        Output("progress", "float"),   # 0.0 to 1.0
        Output("finished", "bool"),
    )
    controls = (
        Float("duration", "Duration", default=10.0, minimum=0.1, maximum=3600.0,
              decimals=1, suffix=" s", debounce_ms=300),
        Separator(),
        Display("status_text", "Status", default="Idle", muted=False),
        Progress("progress_bar"),
        Separator(),
        Action("btn_start_pause", "Start", on_click="start_pause"),
        Action("btn_stop", "Stop", on_click="stop", enabled=False),
    )

    #: Seconds between worker ticks.
    TICK = 0.05

    def __init__(self) -> None:
        # Written by the button handlers (main thread), read by compute()
        # (worker thread): a single str assignment is atomic in CPython.
        self.timer_state: str = "IDLE"

    # ── buttons (main thread) ───────────────────────────────────────

    def start_pause(self, ui: NodeUI) -> None:
        if self.timer_state == "IDLE":
            self.timer_state = "RUNNING"
            self._sync(ui)
            ui.execute()
        elif self.timer_state == "RUNNING":
            self.timer_state = "PAUSED"
            self._sync(ui)
            ui.set_busy(False)
        elif self.timer_state == "PAUSED":
            self.timer_state = "RUNNING"
            self._sync(ui)
            ui.set_busy(True)

    def stop(self, ui: NodeUI) -> None:
        if self.timer_state in ("RUNNING", "PAUSED"):
            self.timer_state = "IDLE"
            self._sync(ui)
            ui.set_busy(False)
            # Final broadcast so downstream nodes see the idle state.
            ui.execute()

    def _sync(self, ui: NodeUI) -> None:
        """Make the controls reflect ``timer_state``."""
        running_or_paused = self.timer_state != "IDLE"
        ui.set_enabled("btn_stop", running_or_paused)
        ui.set_enabled("duration", not running_or_paused)
        if self.timer_state == "IDLE":
            ui.set_label("btn_start_pause", "Start")
            ui.display("progress_bar", 0.0)
        elif self.timer_state == "RUNNING":
            ui.set_label("btn_start_pause", "Pause")
        else:
            ui.set_label("btn_start_pause", "Play")
            ui.display("status_text", "Paused")

    @staticmethod
    def _format_time(seconds: float) -> str:
        mins = int(seconds) // 60
        secs = seconds % 60
        return f"{mins:02d}:{secs:05.2f} left"

    # ── run (worker thread) ─────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        duration = float(inputs.get("duration", 10.0))
        elapsed = 0.0
        last_time = time.perf_counter()

        while True:
            if ctx.is_cancelled():
                return {}

            if self.timer_state == "IDLE":
                # Clear side-channels and broadcast the initial state.
                ctx.stream("progress", 0.0, throttle_ms=0)
                ctx.stream("finished", False, throttle_ms=0)
                return {"remaining": duration, "progress": 0.0, "finished": False}

            now = time.perf_counter()
            delta, last_time = now - last_time, now

            if self.timer_state == "RUNNING":
                elapsed += delta
                remaining = max(0.0, duration - elapsed)
                progress = min(1.0, elapsed / duration) if duration > 0 else 1.0

                ctx.stream("remaining", remaining, throttle_ms=0)
                ctx.stream("progress", progress, throttle_ms=0)
                ctx.stream("finished", False, throttle_ms=0)
                ctx.display("status_text", self._format_time(remaining))
                ctx.display("progress_bar", progress)

                if elapsed >= duration:
                    ctx.stream("finished", True, throttle_ms=0)
                    return {"remaining": 0.0, "progress": 1.0, "finished": True}

            time.sleep(self.TICK)

    def on_finished(self, ui: NodeUI) -> None:
        if self.timer_state == "RUNNING" and ui.cached("finished"):
            self.timer_state = "IDLE"
            ui.display("status_text", "Finished ✓")
            ui.display("progress_bar", 1.0)
            self._sync(ui)
