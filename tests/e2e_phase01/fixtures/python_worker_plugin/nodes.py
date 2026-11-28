# -*- coding: utf-8 -*-
"""Standalone Python NodeDef plugin fixture exercising weave.sdk.worker 1.3."""
from __future__ import annotations

import time
from typing import Any, Dict

from weave.spec import (
    Action,
    Choice,
    Code,
    Display,
    Dynamic,
    Float,
    Heading,
    Input,
    Int,
    Markdown,
    NodeDef,
    Output,
    Path,
    PermissionTree,
    Progress,
    Separator,
    Structure,
    Table,
    TextList,
    Tree,
)


class WorkerPhase1Node(NodeDef):
    """Node exercising weave-node 1.3 displays, stream, pulse, and DynamicNode hooks."""

    node_class = "E2E"
    node_name = "WorkerPhase1"
    node_description = "Phase 1 worker parity test node."
    resident = True
    structure_keys = ("mode",)

    inputs = (Input("x", "float", "Input value"),)
    outputs = (
        Output("y", "float", "Computed output"),
        Output("on_saved", "exec", "Pulse after save action"),
    )
    controls = (
        Heading("Configuration"),
        Float("x", "X", default=2.0, minimum=0.0, maximum=100.0),
        Choice("mode", "Mode", options=("scale", "offset"), default="scale"),
        Path("data_file", "Data File", mode="file", default=""),
        Code("snippet", "Code", language="python", default="x * 2"),
        Markdown("notes", "Notes", default="# Worker"),
        Tree("items", "Items", options=("alpha", "beta"), checkable=True, default=[]),
        Table("pairs", "Pairs", columns=("k", "v"), editable=True, default=[]),
        TextList("dirs", "Dirs", mode="folder", editable=True, default=[]),
        PermissionTree(
            "perms",
            "Permissions",
            default=[{"path": "/project", "mode": "read"}],
        ),
        Separator(),
        Dynamic(),
        Display("table_out", "Table", format="table", columns=("k", "v")),
        Display("plot_out", "Plot", format="plot"),
        Display("md_out", "Markdown", format="markdown"),
        Display("code_out", "Code", format="code", language="json"),
        Display("diff_out", "Diff", format="diff"),
        Progress("pct", "Progress"),
        Action("save_btn", "Save", on_click="on_save"),
    )

    def facts(self, values: Dict[str, Any]) -> Dict[str, Any]:
        return {"mode": str(values.get("mode") or "scale")}

    def structure(self, facts: Dict[str, Any]) -> Structure:
        if facts.get("mode") == "scale":
            return Structure(outputs=(Output("scaled_copy", "float"),))
        return Structure()

    def on_save(self, ui: Any) -> None:
        ui.display("md_out", "**Saved from action**")
        ui.pulse("on_saved", {"saved": True})

    def on_finished(self, ui: Any) -> None:
        ui.display("diff_out", "--- a\n+++ b\n+finished\n")

    def compute(self, inputs: Dict[str, Any], ctx: Any) -> Dict[str, Any]:
        x = float(inputs.get("x") or 0.0)
        mode = str(inputs.get("mode") or "scale")
        ctx.progress(25)
        ctx.display("table_out", {"columns": ["k", "v"], "rows": [["x", x]]})
        ctx.display("plot_out", {"x": [0, 1], "ys": [[0.0, x]]})
        ctx.display("md_out", f"**mode={mode}**")
        ctx.display("code_out", f'{{"x": {x}, "mode": "{mode}"}}')
        ctx.stream("y", x)
        ctx.progress(100)
        y = x * 2.0 if mode == "scale" else x + 1.0
        out: Dict[str, Any] = {"y": y}
        if mode == "scale":
            out["scaled_copy"] = y
        return out


class WorkerStreamingNode(NodeDef):
    """Streaming worker node emitting progress & chunks mid-compute."""

    node_class = "E2E"
    node_name = "WorkerStreaming"
    node_description = "Emits mid-compute progress and stream frames."

    inputs = (Input("steps", "int", "Number of steps"),)
    outputs = (Output("total", "int", "Completed steps"),)
    controls = (
        Int("steps", "Steps", default=5, minimum=1, maximum=1000),
        Float("delay_s", "Step Delay (s)", default=0.02, minimum=0.0, maximum=1.0),
        Progress("pct", "Progress"),
        Display("live", "Live"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: Any) -> Dict[str, Any]:
        steps = int(inputs.get("steps") or 5)
        delay_s = float(inputs.get("delay_s") or 0.02)
        done = 0
        for i in range(steps):
            if ctx.is_cancelled():
                raise RuntimeError("cancelled")
            time.sleep(delay_s)
            done = i + 1
            pct = int(round(100.0 * done / max(1, steps)))
            ctx.progress(pct)
            ctx.display("live", f"step {done}/{steps}")
            ctx.stream("total", done)
        return {"total": done}
