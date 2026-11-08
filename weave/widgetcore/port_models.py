# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

widgetcore_port_models — Port + binding data classes.
=====================================================

Three small types:

* :class:`PortRole` — input / output / bidirectional / display / internal.
* :class:`PortDefinition` — what ``WidgetCore`` reports back to the
  node so it can stamp graph ports.
* :class:`WidgetBinding` — one row in the WidgetCore registry.

The legacy ``getter`` / ``setter`` / ``change_signal_name`` overloads
have been removed.  Widget I/O semantics live on the widget class via
:class:`MirrorContract`; node-side integration concerns live on the
binding via :class:`BindingPolicy`.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from enum import Enum, auto
from typing import Any, Callable, Optional, Union

from PySide6.QtCore import QTimer
from PySide6.QtWidgets import QWidget

from weave.widgetcore.binding_policy import BindingPolicy, DEFAULT

__all__ = ["PortRole", "PortDefinition", "WidgetBinding"]


class PortRole(Enum):
    """Semantic role of a registered widget within the node graph."""

    INPUT = auto()          # Widget provides a fallback for an input port.
    OUTPUT = auto()         # Widget drives an output port value.
    BIDIRECTIONAL = auto()  # Both: shows incoming data, provides default.
    DISPLAY = auto()        # Computed/read-only; not persisted or exposed as a graph port.
    INTERNAL = auto()       # Node-local state; persisted but not a graph port.


@dataclass(frozen=True)
class PortDefinition:
    """Immutable descriptor for a graph port derived from a widget binding.

    Attributes:
        name: Unique identifier for the port within its node context.
        datatype: String representation of the expected data type (e.g., "float", "str").
        role: Semantic directionality and persistence behavior.
        default: Fallback value if no upstream connection provides data.
        description: Human-readable documentation string for UI tooltips or graph inspectors.
    """

    name: str
    datatype: str
    role: PortRole
    default: Any = None
    description: str = ""


@dataclass
class WidgetBinding:
    """A single registered widget within a :class:`WidgetCore`.

    Identity is ``port_name`` (unique per WidgetCore).  Widget I/O is
    delegated to the widget class via its :class:`MirrorContract`;
    node-side integration is governed by :attr:`policy`.

    Attributes:
        port_name: Unique identifier for this binding within the core.
        widget: The Qt widget instance being registered.
        role: Semantic directionality of the associated port.
        datatype: Expected data type string for serialization/validation.
        default: Fallback value when no upstream signal is connected.
        description: Optional documentation string for UI/graph inspectors.
        policy: Integration rules governing how values are pushed/pulled across the graph boundary.
        coalesce_undo: Consecutive changes collapse into one undo entry,
            however far apart in time -- for selections, where each click
            is a step of browsing rather than an edit worth undoing alone.
            A callable ``(before, after) -> bool`` decides per change
            whether it continues the run; ``False`` gives the change its
            own entry, which starts the next run.
        _connected_signal: Internal cache of the resolved Qt signal name. Managed by adapter.
        _slot_ref: Internal reference to the bound slot/callback. Managed by adapter.
        _debounce_timer: Optional timer for throttling rapid user edits. Managed by adapter.
    """

    port_name: str
    widget: QWidget
    role: PortRole
    datatype: str = "any"
    default: Any = None
    description: str = ""
    policy: BindingPolicy = field(default_factory=lambda: DEFAULT)
    coalesce_undo: Union[bool, Callable[[Any, Any], bool]] = False

    # ── Adapter / dispatch internals ────────────────────────────────
    _connected_signal: Optional[str] = field(default=None, repr=False)
    _slot_ref: Optional[Any] = field(default=None, repr=False)
    _debounce_timer: Optional[QTimer] = field(default=None, repr=False)
