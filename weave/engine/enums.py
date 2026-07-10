# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

Structural enums for the dataflow engine.

Pure stdlib — importable from any layer, including headless code with
no Qt installed.  ``weave.node.node_enums`` re-exports these for the
Qt layer, so existing imports keep working.
"""

from enum import Enum, IntEnum, auto

__all__ = ["NodeState", "VerticalSizePolicy", "DisabledBehavior"]


class NodeState(Enum):
    """Logical execution state of a node in the workflow.

    NORMAL / PASSTHROUGH / DISABLED are user-selectable; COMPUTING and
    ERROR are transient, derived states (never persisted): COMPUTING
    while a worker runs, ERROR after a failed ``compute()`` until the
    next successful evaluation or a user state change.
    """
    NORMAL      = 0
    PASSTHROUGH = 1
    DISABLED    = 2
    COMPUTING   = 3
    ERROR       = 4


class VerticalSizePolicy(IntEnum):
    """Controls how a node's height responds to content changes.

    GROW_ONLY:  Height only increases; user-set height preserved.
    FIT:        Height always matches minimum required content.
    """
    GROW_ONLY = 0
    FIT       = 1


class DisabledBehavior(Enum):
    """Defines what downstream nodes receive when this node is disabled."""
    USE_LAST_VALID      = auto()
    USE_NONE            = auto()
    USE_DEFAULT         = auto()
    PROPAGATE_DISABLED  = auto()
