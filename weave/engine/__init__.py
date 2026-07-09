# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

Headless dataflow engine.

``weave.engine.graph`` is pure Python (no Qt): graph model, dirty
closure, and deterministic topological ordering.  The Qt-side
``weave.engine.scene_scheduler`` bridges it to the live canvas.
"""

from weave.engine.graph import GraphModel, dirty_closure, topological_order

__all__ = ["GraphModel", "dirty_closure", "topological_order"]
