# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Typed structural contracts for the dataflow layer.

These :class:`typing.Protocol` definitions name the implicit interfaces
the engine previously probed with ``hasattr``/``getattr`` chains.  Use
``isinstance(obj, Protocol)`` for optional capabilities and plain typed
access for mandatory ones — a typo in a method name should be a loud
failure, not a silent no-op.

This module is deliberately Qt-free so contracts can be imported from
any layer without pulling in PySide6.
"""

from __future__ import annotations

from typing import Any, Dict, List, Optional, Protocol, Set, runtime_checkable

__all__ = [
    "PortLike",
    "TraceLike",
    "EvaluatableNode",
    "StateAwareNode",
    "StreamReceiver",
    "PulseReceiver",
    "WidgetCoreLike",
    "EvalFenceHost",
]


@runtime_checkable
class TraceLike(Protocol):
    """A connection between two ports."""

    source: Optional["PortLike"]
    target: Optional["PortLike"]


@runtime_checkable
class PortLike(Protocol):
    """A node port carrying a name, owning node, and its connections."""

    name: str
    node: Any
    connected_traces: List[TraceLike]


@runtime_checkable
class EvaluatableNode(Protocol):
    """A node that participates in dirty-propagation and lazy evaluation."""

    def set_dirty(self, reason: str = ...) -> None: ...

    def request_data(self, port_name: str, visited: Optional[Set[int]] = ...) -> Any: ...

    def evaluate(self, visited: Optional[Set[int]] = ...) -> None: ...


@runtime_checkable
class StateAwareNode(Protocol):
    """A node that reacts to upstream state transitions."""

    def on_upstream_state_change(self, upstream_node: Any, new_state: Any) -> None: ...


@runtime_checkable
class StreamReceiver(Protocol):
    """A node that accepts streaming preview values on an input port."""

    def on_upstream_stream(self, port_name: str, value: Any) -> None: ...


@runtime_checkable
class PulseReceiver(Protocol):
    """A node that accepts edge-trigger pulse events on an input port."""

    def on_pulse(self, port_name: str, sender: Any, payload: Any = ...) -> None: ...


@runtime_checkable
class EvalFenceHost(Protocol):
    """A node that can hold the scene's evaluation fence around a widget write.

    ``BaseControlNode`` satisfies this.  The widget layer holds the fence
    while a programmatic value settles so undo waits for the resulting
    evaluation.  It delegates to these node methods (rather than acquiring
    the ``EvaluationContext`` directly) on purpose: the increment/decrement
    keep the token counted on the node's ``_fence_token``, which the undo
    manager's fence-leak audit walks to detect and force-reset a stranded
    fence.  Formalizing that optional capability here lets the widget use a
    single ``isinstance`` check instead of probing the private methods with
    ``hasattr``.
    """

    def _increment_eval_fence(self) -> None: ...

    def _decrement_eval_fence(self) -> None: ...


@runtime_checkable
class WidgetCoreLike(Protocol):
    """The WidgetCore surface the dataflow engine relies on.

    ``weave.widgetcore.WidgetCore`` satisfies this; the engine types
    against the protocol so ``basenode`` never has to import the
    widget layer.
    """

    def get_binding(self, port_name: str) -> Any: ...

    def get_port_value(self, port_name: str) -> Any: ...

    def bindings(self) -> Dict[str, Any]: ...

    def set_port_enabled(self, port_name: str, enabled: bool) -> None: ...

    def apply_stream(self, port_name: str, value: Any) -> None: ...

    def apply_node_palette(self, header_color: Any, body_color: Any) -> None: ...

    def cleanup(self) -> None: ...

    def get_state(self) -> Dict[str, Any]: ...

    def set_state(self, state: Dict[str, Any]) -> None: ...
