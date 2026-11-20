# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: AGPL-3.0-only

long_task.py
------------
LongRunningTaskNode — a diagnostic node for exercising the framework's
long-compute behavior: eval fences, undo interaction during computes,
cooperative cancellation (and what happens when a compute ignores it),
progress streaming, and compute-error surfacing.

Knobs
-----
Duration        How long compute() runs.
Respect cancel  ON  = polls ``ctx.is_cancelled()`` every tick
                      (well-behaved node; cancellation latency ≈ tick).
                OFF = never polls — simulates a rude compute that holds
                      its fence token for the full duration no matter
                      what (reproduces undo/fence starvation scenarios).
Fail at end     Raises RuntimeError at the end of the run to exercise
                the node_error signal / last_error path.

The node auto-evaluates: connecting an upstream or changing a control
re-triggers the run (cancelling any in-flight one), which is exactly
the undo/redo interaction pattern that exposed the fence stall.

Declarative node (``docs/DECLARATIVE_NODES.md``): no Qt imports.
"""
from __future__ import annotations

import time
from typing import Any, ClassVar, Dict, List, Optional

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (Bool, ComputeContext, Display, Execution, Float,
                        Input, NodeDef, Output, Progress, Separator)

_TICK_S = 0.05  # worker loop tick


@register_node
class LongRunningTaskNode(NodeDef):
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

    execution = Execution.THREADED
    # Payload passthrough, so the node slots into any chain and delays
    # whatever flows through it.
    inputs = (Input("in", "any"),)
    outputs = (
        Output("out", "any"),
        Output("elapsed", "float"),
    )
    controls = (
        Float("duration_s", "Duration", default=5.0, minimum=0.1,
              maximum=3600.0, decimals=1, suffix=" s", debounce_ms=300),
        Bool("respect_cancel", "", default=True,
             text="Respect cancel requests",
             description="OFF simulates a rude compute that never polls "
                         "is_cancelled() and holds its fence token for "
                         "the full duration."),
        Bool("fail_at_end", "", default=False, text="Fail at end",
             description="Raise RuntimeError when the run completes, to "
                         "exercise node_error / last_error handling."),
        Separator(),
        Display("status_text", "Status", default="Idle", muted=False),
        Progress("progress"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        duration = max(0.1, float(inputs.get("duration_s") or 5.0))
        respect_cancel = bool(inputs.get("respect_cancel", True))
        fail_at_end = bool(inputs.get("fail_at_end", False))
        payload = inputs.get("in")

        ctx.display("status_text", "Running…")
        start = time.perf_counter()
        elapsed = 0.0
        while elapsed < duration:
            if respect_cancel and ctx.is_cancelled():
                ctx.display("status_text", "Cancelled ✕")
                return {}

            time.sleep(_TICK_S)
            elapsed = time.perf_counter() - start

            fraction = min(1.0, elapsed / duration)
            ctx.progress(int(fraction * 100))
            ctx.display("progress", fraction)

        ctx.progress(100)
        ctx.display("progress", 1.0)

        if fail_at_end:
            ctx.display("status_text", "Failed ⚠")
            raise RuntimeError(
                f"LongRunningTaskNode: intentional failure after {duration:.1f}s")

        ctx.display("status_text", "Done ✓")
        return {"out": payload, "elapsed": round(elapsed, 3)}
