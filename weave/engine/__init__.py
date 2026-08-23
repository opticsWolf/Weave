# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Headless dataflow engine.

Pure-Python (no Qt): ``graph`` (topology + ordering), ``enums``
(structural node enums), ``dataflow`` (DataFlowCore semantics), and
``headless`` (run graphs without a QApplication).  The only Qt-side
module is ``scene_scheduler``, which bridges the engine to the live
canvas — it is deliberately not imported here so ``import
weave.engine`` stays Qt-free.
"""

from weave.engine.cancellation import CancellationToken
from weave.engine.dataflow import CacheEntry, DataFlowCore, DisabledMarker
from weave.engine.enums import DisabledBehavior, NodeState, VerticalSizePolicy
from weave.engine.graph import GraphModel, dirty_closure, topological_order
from weave.engine.headless import (
    HeadlessNode, HeadlessPort, HeadlessTrace, connect, disconnect, run_graph,
)
from weave.engine import serializer

__all__ = [
    "CancellationToken",
    "CacheEntry", "DataFlowCore", "DisabledMarker",
    "DisabledBehavior", "NodeState", "VerticalSizePolicy",
    "GraphModel", "dirty_closure", "topological_order",
    "HeadlessNode", "HeadlessPort", "HeadlessTrace",
    "connect", "disconnect", "run_graph",
    "serializer",
]
