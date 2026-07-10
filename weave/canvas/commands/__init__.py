# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

Canvas command mixins, one per concern:

* :mod:`base`       — shared state contract and helpers
* :mod:`file_ops`   — new / save / open, recent-file history, serializer
* :mod:`editing`    — select / duplicate / delete / disconnect, undo/redo
* :mod:`panels`     — dynamic inspectors and static per-node docks
* :mod:`view_prefs` — grid type, trace style, snapping

:class:`~weave.canvas.commands_mixin.CanvasCommandsMixin` aggregates them.
"""

from weave.canvas.commands.base import (
    CommandsBase, HAS_NODE_COMPONENTS, HAS_SERIALIZER,
)
from weave.canvas.commands.file_ops import FileCommandsMixin
from weave.canvas.commands.editing import EditCommandsMixin
from weave.canvas.commands.panels import PanelCommandsMixin
from weave.canvas.commands.view_prefs import ViewCommandsMixin

__all__ = [
    "CommandsBase",
    "FileCommandsMixin",
    "EditCommandsMixin",
    "PanelCommandsMixin",
    "ViewCommandsMixin",
    "HAS_NODE_COMPONENTS",
    "HAS_SERIALIZER",
]
