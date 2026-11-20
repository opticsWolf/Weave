# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Headless nodes: run weave dataflow graphs with no Qt at all.

:class:`HeadlessNode` puts plain-Python ports and traces under the
same :class:`~weave.engine.dataflow.DataFlowCore` that powers canvas
nodes, so ``compute()`` semantics (lazy pull, dirty propagation,
DISABLED/PASSTHROUGH, error recording) are identical in both worlds.

Example::

    class Double(HeadlessNode):
        def compute(self, inputs):
            return {"out": (inputs.get("in") or 0) * 2}

    src = HeadlessNode(outputs=["out"])
    src.set_output("out", 21)
    dbl = Double(inputs=["in"], outputs=["out"])
    connect(src.output("out"), dbl.input("in"))

    assert dbl.request_data("out") == 42

Use :func:`run_graph` to force-evaluate a whole graph in dependency
order (e.g. for batch pipelines with terminal side-effect nodes).
"""

from __future__ import annotations

import uuid
from typing import Any, Dict, Iterable, List, Optional, Set

from weave.engine.cancellation import CancellationToken
from weave.engine.dataflow import DataFlowCore
from weave.engine.graph import dirty_closure, topological_order

__all__ = ["HeadlessPort", "HeadlessTrace", "HeadlessNode", "connect", "disconnect", "run_graph"]


class HeadlessPort:
    """Plain-Python port satisfying :class:`weave.contracts.PortLike`."""

    def __init__(self, name: str, node: "HeadlessNode",
                 data_type: str = "any", is_output: bool = False) -> None:
        self.name = name
        self.node = node
        self.data_type = data_type
        self.is_output = is_output
        self.connected_traces: List["HeadlessTrace"] = []

    def __repr__(self) -> str:
        kind = "out" if self.is_output else "in"
        return f"<HeadlessPort {self.node!r}.{self.name} ({kind})>"


class HeadlessTrace:
    """Plain-Python connection satisfying :class:`weave.contracts.TraceLike`."""

    def __init__(self, source: HeadlessPort, target: HeadlessPort) -> None:
        self.source = source
        self.target = target


def connect(source: HeadlessPort, target: HeadlessPort) -> HeadlessTrace:
    """Connect an output port to an input port.

    Enforces the engine's single-source assumption: an input port holds
    at most one incoming trace (a second connect replaces the first).
    Marks the downstream node dirty, mirroring canvas behavior.
    """
    if not source.is_output or target.is_output:
        raise ValueError(
            f"connect() needs (output, input); got {source!r} -> {target!r}")

    for old in list(target.connected_traces):
        disconnect(old)

    trace = HeadlessTrace(source, target)
    source.connected_traces.append(trace)
    target.connected_traces.append(trace)
    target.node.set_dirty("connected")
    # set_dirty stops if already dirty — new wiring must still reach
    # everything downstream of the target.
    target.node._mark_downstream_dirty("connected")
    return trace


def disconnect(trace: HeadlessTrace) -> None:
    """Remove a connection and mark the downstream node dirty."""
    if trace.source is not None and trace in trace.source.connected_traces:
        trace.source.connected_traces.remove(trace)
    if trace.target is not None:
        if trace in trace.target.connected_traces:
            trace.target.connected_traces.remove(trace)
        trace.target.node.set_dirty("disconnected")


class HeadlessNode(DataFlowCore):
    """A dataflow node with no visual representation.

    Declare ports either via the constructor (``inputs=/outputs=``
    lists of names, or ``{name: data_type}`` mappings) or with
    :meth:`add_input` / :meth:`add_output` — the same method names the
    canvas ``Node`` uses, so ``compute()`` implementations can be moved
    between worlds unchanged.
    """

    def __init__(
        self,
        title: str = "",
        inputs: Optional[Iterable] = None,
        outputs: Optional[Iterable] = None,
    ) -> None:
        super().__init__()
        self.uid: str = uuid.uuid4().hex
        self.title = title or type(self).__name__
        self.inputs: List[HeadlessPort] = []
        self.outputs: List[HeadlessPort] = []
        self._cancel_token = CancellationToken()
        for spec in self._port_specs(inputs):
            self.add_input(*spec)
        for spec in self._port_specs(outputs):
            self.add_output(*spec)

    @staticmethod
    def _port_specs(spec: Optional[Iterable]):
        if spec is None:
            return []
        if isinstance(spec, dict):
            return list(spec.items())
        return [(name, "any") for name in spec]

    def __repr__(self) -> str:
        return f"<{type(self).__name__} {self.title!r}>"

    # ── Port management (canvas-compatible surface) ─────────────────

    def add_input(self, name: str, datatype: str = "any", desc: str = "") -> HeadlessPort:
        port = HeadlessPort(name, self, data_type=datatype, is_output=False)
        self.inputs.append(port)
        return port

    def add_output(self, name: str, datatype: str = "any", desc: str = "") -> HeadlessPort:
        port = HeadlessPort(name, self, data_type=datatype, is_output=True)
        self.outputs.append(port)
        return port

    def input(self, name: str) -> HeadlessPort:
        for port in self.inputs:
            if port.name == name:
                return port
        raise KeyError(f"{self!r} has no input port {name!r}")

    def output(self, name: str) -> HeadlessPort:
        for port in self.outputs:
            if port.name == name:
                return port
        raise KeyError(f"{self!r} has no output port {name!r}")

    # ── Pulses (exec wires) ──────────────────────────────────────────

    def pulse(self, port_name: str, payload: Any = None) -> None:
        """Fire output *port_name*'s pulse at each node wired to it, as
        ``BaseControlNode.pulse`` does (synchronously: there is no event
        loop).  A port the node does not have pulses nothing."""
        port = next((p for p in self.outputs if p.name == port_name), None)
        if port is None:
            return
        for trace in list(port.connected_traces):
            target = trace.target
            if target is not None and target.node is not None:
                target.node.on_pulse(target.name, self, payload)

    def on_pulse(self, port_name: str, sender: Any, payload: Any = None) -> None:
        """An upstream pulse reached input *port_name*.  The canvas
        defaults: a manual node runs, any other node is marked dirty."""
        if self._manual_mode:
            self.trigger()
        else:
            self.set_dirty(f"pulse:{port_name}")

    # ── Source-node convenience ──────────────────────────────────────

    def set_output(self, name: str, value: Any) -> None:
        """Make this node emit a constant on *name* (source-node shortcut).

        Installs a port default and a passthrough compute for nodes
        that don't override :meth:`compute`.
        """
        self._source_values = getattr(self, "_source_values", {})
        self._source_values[name] = value
        self.set_dirty("source_value")

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Default compute: emit values installed via :meth:`set_output`."""
        return dict(getattr(self, "_source_values", {}))

    # ── Cooperative cancellation (same contract as ThreadedNode) ────

    def is_compute_cancelled(self) -> bool:
        """Poll inside long-running ``compute()`` loops; ``True`` means
        another thread requested cancellation via :meth:`cancel_compute`."""
        return self._cancel_token.is_cancelled()

    def cancel_compute(self) -> None:
        """Request cancellation of the in-flight ``compute()`` (thread-safe)."""
        self._cancel_token.cancel()

    def evaluate(self, visited: Optional[Set[int]] = None) -> None:
        # Fresh cancellation window per evaluation, mirroring
        # ThreadedNode's fresh token per worker run.
        self._cancel_token.reset()
        super().evaluate(visited)

    # ── Persistence (see weave.engine.serializer) ────────────────────

    def get_state(self) -> Dict[str, Any]:
        """Serializable node state.  Subclasses extend via super()."""
        state: Dict[str, Any] = {}
        source_values = getattr(self, "_source_values", None)
        if source_values:
            state["source_values"] = dict(source_values)
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        """Restore state produced by :meth:`get_state`."""
        for name, value in state.get("source_values", {}).items():
            self.set_output(name, value)


def run_graph(nodes: Iterable[HeadlessNode]) -> None:
    """Force-evaluate every dirty node reachable from *nodes*, upstream first.

    Lazy ``request_data`` pulls already evaluate on demand; this runner
    exists for batch pipelines whose terminal nodes act via side
    effects (writers, exporters) and are never pulled from.
    """
    closure = dirty_closure(list(nodes), _successors)
    for node in topological_order(closure, _successors):
        if node._is_dirty and not node._manual_mode:
            node.evaluate()


def _successors(node: HeadlessNode) -> List[HeadlessNode]:
    result: List[HeadlessNode] = []
    for port in node.outputs:
        for trace in port.connected_traces:
            if trace.target is not None and trace.target.node is not None:
                result.append(trace.target.node)
    return result
