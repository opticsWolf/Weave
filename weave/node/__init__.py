# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

Visual node layer: the QGraphics ``Node`` item, its ports, traces,
and the structural enums shared across the framework.
"""

from weave.node.node_enums import (
    NodeState,
    VerticalSizePolicy,
    DisabledBehavior,
)
from weave.node.node_core import Node
from weave.node.node_port import NodePort
from weave.node.node_trace import NodeTrace, DragTrace

__all__ = [
    "Node",
    "NodePort",
    "NodeTrace",
    "DragTrace",
    "NodeState",
    "VerticalSizePolicy",
    "DisabledBehavior",
]
