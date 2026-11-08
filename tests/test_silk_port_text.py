# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Silk nodes read String ports as text, never by truth-testing them.

A String port also takes pass-through wires (NdArray, DataFrame, List,
Dict, ... -- ``_PASS_THROUGH`` in the port registry). ``value or default``
raised on an array; ``str()`` of a container sent a repr on as a command,
URL or prompt. Every Silk node now reports such a value instead.

The node half runs in a subprocess (real Qt), like the other node tests.
"""
from __future__ import annotations

import os
import subprocess
import sys

import numpy as np
import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.plugins.silk.functions.port_text import text_input  # noqa: E402
from weave.plugins.silk.functions.usage_limits import parse_budget  # noqa: E402

NOT_TEXT = (np.array([]), np.array([1, 2]), ["python"], {"a": 1})


def test_text_input_reads_text_and_defaults():
    assert text_input({}, "x", "d") == "d"
    assert text_input({"x": None}, "x", "d") == "d"
    assert text_input({"x": "  "}, "x", "d") == "d"
    assert text_input({"x": " cmd "}, "x") == "cmd"


@pytest.mark.parametrize("value", NOT_TEXT, ids=repr)
def test_text_input_refuses_non_text_by_name(value):
    with pytest.raises(ValueError, match="'x' needs text, got"):
        text_input({"x": value}, "x")


@pytest.mark.parametrize("value", NOT_TEXT, ids=repr)
def test_budget_refuses_non_text(value):
    # Refused, not read as "no cap": a budget nobody can read (D26).
    with pytest.raises(ValueError, match="a budget is text"):
        parse_budget(value)


def _run_checks() -> None:
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication

    app = QApplication.instance() or QApplication([])  # noqa: F841

    import weave.plugins.silk  # noqa: F401  (registers nodes)
    from weave.registry import NODE_REGISTRY

    def node(class_name):
        made = NODE_REGISTRY.instantiate(class_name)
        assert made is not None, f"{class_name} is not registered"
        return made

    model = {"backend": "test", "model": object()}
    array = np.array([1, 2])

    agent = node("SilkAgentNode")
    for key in ("user_prompt", "system_prompt"):
        out = agent.compute({"model_obj": model, "user_prompt": "hi", key: array})
        assert out["response"].startswith("Error: prompt not readable"), out
    agent.cleanup()
    print("PASS agent refuses a non-text prompt")

    worker = node("SilkWorkerNode")
    for key in ("description", "budget"):
        out = worker.compute({"model_obj": model, "workers_in": [], key: array})
        assert out["workers"] == [], key
        assert "got ndarray" in worker._sync_status, key
    worker.cleanup()
    print("PASS worker is not added on a non-text input")

    endpoint = node("SilkModelEndpointNode")
    out = endpoint.compute({"base_url": array})
    assert out["model_obj"] is None
    assert "'base_url' needs text" in endpoint._sync_status
    endpoint.cleanup()
    print("PASS model endpoint reports a non-text input")

    role_node = node("SilkRoleNode")
    role = role_node.compute({"instructions": array})["role"]
    assert role.instructions == ""
    role_node.cleanup()
    print("PASS role ignores non-text instructions")

    task = node("SilkTaskNode")
    for key in ("root", "plan_choice", "plan_name"):
        out = task.compute({"root": "x", key: array})
        assert out["plan"] is None, key
        assert f"'{key}' needs text" in task._sync_status
    task.cleanup()
    print("PASS task reports a non-text input")

    viewer = node("SilkPlanViewerNode")
    viewer._root = "kept"
    viewer.compute({"root": array})
    assert viewer._root == "kept"
    viewer.cleanup()
    print("PASS plan viewer keeps its root on a non-text input")


def test_silk_nodes_refuse_non_text():
    proc = subprocess.run(
        [sys.executable, os.path.abspath(__file__)],
        capture_output=True, text=True, timeout=180,
    )
    assert proc.returncode == 0, (
        f"Silk port-text check failed (exit {proc.returncode}):\n"
        f"{proc.stdout}\n{proc.stderr}"
    )


if __name__ == "__main__":
    _run_checks()
    print("PASS test_silk_nodes_refuse_non_text")
