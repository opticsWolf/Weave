# -*- coding: utf-8 -*-
"""__KIND__: a node kind to start from.

Scaffolded by ``weave-dev scaffold python``. Weave serves this file in a
worker process (``python -m weave_node.worker nodes.py``), so it imports no
Qt. Change ``compute``, then ``weave-dev check .`` and
``weave-dev conform .``.
"""
from __future__ import annotations

from typing import Any, Dict

from weave_node import Float, Input, NodeDef, Output


class __KIND__(NodeDef):
    """Multiplies its input by a gain."""

    node_class = "Custom"
    node_name = "__KIND__"
    node_description = "Multiplies its input by a gain."

    inputs = (Input("x", "float", "The value to scale"),)
    outputs = (Output("y", "float", "x times the gain"),)
    controls = (Float("k", "Gain", default=2.0, minimum=-100.0, maximum=100.0, step=0.5),)
    node_examples = ({"inputs": {"x": 3.0}, "params": {"k": 2.0}, "outputs": {"y": 6.0}},)

    def compute(self, inputs: Dict[str, Any], ctx: Any) -> Dict[str, Any]:
        x = float(inputs.get("x") or 0.0)
        k = float(inputs.get("k") if inputs.get("k") is not None else 2.0)
        return {"y": x * k}
