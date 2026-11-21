# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Headless host: run a :class:`~weave.spec.NodeDef` with no Qt at all.

The canvas host gives a definition Qt widgets; this host gives it a
:class:`ParamStore` — plain values behind the same ``WidgetCoreLike``
surface the engine reads.  Input gathering therefore goes through the
*one* ``DataFlowCore._gather_inputs`` both worlds share: an unconnected
input falls back to its control, node-local controls are added, upstream
data wins.  Same rules, same code path, by construction.

Example::

    from weave.engine.headless import connect, run_graph
    from weave.spec.headless import instantiate
    from weave.library.python_math import PythonArithmeticNode

    node = instantiate(PythonArithmeticNode)
    node.set_param("op", "Multiply (A * B)")
    connect(source.output("out"), node.input("A"))
    node.request_data("result")
    node.displays["status"]          # what the canvas label would show

Threaded definitions run synchronously in the caller's thread; manual
definitions run on :meth:`SpecHeadlessNode.execute`.
"""
from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional, Set, Type

from weave.engine.headless import HeadlessNode, HeadlessPort, disconnect
from weave.logger import get_logger
from weave.spec.definition import NodeDef
from weave.spec.fields import (
    Action, Control, ValueControl, histories_from_state, history_keeps, remember_path,
)
from weave.spec.structure import Layout, StructureTracker

log = get_logger("SpecHeadless")

__all__ = ["ParamStore", "SpecHeadlessNode", "headless_class", "instantiate",
           "build_registry"]


class _RoleName:
    """Quacks like a ``PortRole`` member: the engine reads ``role.name``."""
    __slots__ = ("name",)

    def __init__(self, name: str) -> None:
        self.name = name


class _Binding:
    """Quacks like ``WidgetBinding`` for the fields the engine reads."""
    __slots__ = ("port_name", "role", "default", "datatype", "control")

    def __init__(self, control: Control, role: str) -> None:
        self.port_name = control.name
        self.role = _RoleName(role)
        self.default = control.initial() if isinstance(control, ValueControl) \
            else getattr(control, "default", None)
        self.datatype = control.datatype
        self.control = control


class ParamStore:
    """Control values held as plain data — the headless ``WidgetCoreLike``."""

    def __init__(self, layout: Layout) -> None:
        self._bindings: Dict[str, _Binding] = {}
        self._values: Dict[str, Any] = {}
        self.enabled: Dict[str, bool] = {}
        self.labels: Dict[str, str] = {}
        for c in layout.controls.values():
            self.add(c, layout.role_of(c))

    # ── structure (dynamic nodes) ───────────────────────────────────

    def add(self, control: Control, role: str, value: Any = None,
            has_value: bool = False) -> None:
        binding = _Binding(control, role)
        self._bindings[control.name] = binding
        self._values[control.name] = value if has_value else binding.default
        self.enabled[control.name] = getattr(control, "enabled", True)
        if isinstance(control, Action):
            self.labels[control.name] = control.label or control.name

    def remove(self, name: str) -> Any:
        """Drop control *name*; returns its last value."""
        self._bindings.pop(name, None)
        self.enabled.pop(name, None)
        self.labels.pop(name, None)
        return self._values.pop(name, None)

    def rebind(self, control: Control, role: str) -> None:
        """Keep the value, take the new declaration and role."""
        self._bindings[control.name] = _Binding(control, role)

    # ── WidgetCoreLike ──────────────────────────────────────────────

    def get_binding(self, port_name: str) -> Optional[_Binding]:
        return self._bindings.get(port_name)

    def get_port_value(self, port_name: str) -> Any:
        return self._values.get(port_name)

    def bindings(self) -> Dict[str, _Binding]:
        return dict(self._bindings)

    def set_port_enabled(self, port_name: str, enabled: bool) -> None:
        if port_name in self._bindings:
            self.enabled[port_name] = enabled

    def apply_stream(self, port_name: str, value: Any) -> None:
        """Streams preview a value; the headless store has nothing to preview on."""

    def apply_node_palette(self, header_color: Any, body_color: Any) -> None:
        """No presentation to colour."""

    def cleanup(self) -> None:
        self._bindings.clear()
        self._values.clear()

    def get_state(self) -> Dict[str, Any]:
        """Persisted values — value controls only, as the canvas does."""
        return {name: self._values[name] for name, b in self._bindings.items()
                if isinstance(b.control, ValueControl)}

    def set_state(self, state: Dict[str, Any]) -> None:
        for name, value in state.items():
            b = self._bindings.get(name)
            if b is not None and isinstance(b.control, ValueControl):
                self._values[name] = value

    # ── direct access ───────────────────────────────────────────────

    def set_value(self, name: str, value: Any) -> None:
        if name not in self._bindings:
            raise KeyError(f"no control named {name!r}")
        self._values[name] = value


class _HeadlessContext:
    """:class:`~weave.spec.ComputeContext` over a :class:`SpecHeadlessNode`."""

    def __init__(self, node: "SpecHeadlessNode") -> None:
        self._node = node

    def display(self, name: str, value: Any) -> None:
        self._node.displays[name] = value

    def is_cancelled(self) -> bool:
        return self._node.is_compute_cancelled()

    def stream(self, port: str, value: Any, throttle_ms: Optional[int] = None) -> None:
        self._node.streamed.setdefault(port, []).append(value)

    def progress(self, percent: int) -> None:
        self._node.progress_percent = int(percent)


class _HeadlessUI:
    """:class:`~weave.spec.NodeUI` over a :class:`SpecHeadlessNode`."""

    def __init__(self, node: "SpecHeadlessNode") -> None:
        self._node = node

    def execute(self) -> None:
        self._node.execute()

    def display(self, name: str, value: Any) -> None:
        self._node.displays[name] = value

    def get(self, name: str) -> Any:
        return self._node.param(name)

    def set(self, name: str, value: Any) -> None:
        self._node.set_param(name, value)

    def set_enabled(self, name: str, enabled: bool) -> None:
        self._node.params.set_port_enabled(name, enabled)

    def set_label(self, name: str, text: str) -> None:
        self._node.params.labels[name] = str(text)

    def set_busy(self, busy: bool) -> None:
        self._node.busy = bool(busy)

    def cached(self, port: str) -> Any:
        return self._node._get_cached_value(port)

    def pulse(self, port: str, payload: Any = None) -> None:
        self._node.pulse(port, payload)


class SpecHeadlessNode(HeadlessNode):
    """A :class:`HeadlessNode` whose ports, controls and logic come from a definition.

    Not used directly — :func:`headless_class` derives one subclass per
    definition, named after it, so the headless serializer records the
    same class name the canvas does.

    Dynamic definitions change shape exactly when the canvas would: on a
    :meth:`set_param` of a structure key, after each run (from the
    gathered upstream values), and on :meth:`restore_state`.  A port that
    disappears is disconnected and its wires recorded in
    :attr:`dropped_connections`.
    """

    node_definition: ClassVar[Type[NodeDef]]

    def __init__(self, title: str = "") -> None:
        defn = type(self).node_definition
        super().__init__(title=title or defn.default_title())

        self.logic: NodeDef = defn()
        self._structure = StructureTracker(defn, self.logic)
        layout = self._structure.layout
        if self._structure.dynamic:
            layout = self._structure.propose(self._structure.initial_values(),
                                             force=True) or layout

        for inp in layout.inputs:
            self.add_input(inp.name, datatype=inp.datatype)
        for out in layout.outputs:
            self.add_output(out.name, datatype=out.datatype)

        self.params = ParamStore(layout)
        # The engine reads node-local values through ``_widget_core``.
        self._widget_core = self.params
        self._manual_mode = defn.execution.is_manual

        self.displays: Dict[str, Any] = {
            c.name: getattr(c, "default", None) for c in layout.controls.values()
            if not isinstance(c, (ValueControl, Action))}
        self.streamed: Dict[str, List[Any]] = {}
        self.progress_percent: int = 0
        self.busy: bool = False
        #: ``(output port, input port)`` names of wires a shape change cut.
        self.dropped_connections: List[Any] = []
        #: Recent paths per Path control with a history (newest first).
        self.path_history: Dict[str, List[str]] = {}
        self._ctx = _HeadlessContext(self)
        self.ui = _HeadlessUI(self)

    @property
    def layout(self) -> Layout:
        """The node's current shape."""
        return self._structure.layout

    @property
    def facts(self) -> Dict[str, Any]:
        return dict(self._structure.facts)

    # ── controls ────────────────────────────────────────────────────

    def param(self, name: str) -> Any:
        return self.params.get_port_value(name)

    def set_param(self, name: str, value: Any, remember: bool = False) -> None:
        """Set a control, as a user edit: the node and its downstream go dirty.

        *remember*: a finished pick of a Path with a history (the dialog,
        the dropdown, or typing done) -- the path joins :attr:`path_history`.
        """
        self.params.set_value(name, value)
        if remember:
            self.remember_path(name, value)
        if name in self._structure.keys:
            self._reshape()
        self.set_dirty("param_change")

    def remember_path(self, name: str, path: Any) -> None:
        """Put *path* first in the history of the Path control *name* (a
        control without a history keeps nothing)."""
        keep = history_keeps(self.layout.controls).get(name, 0)
        if keep:
            recent = remember_path(self.path_history.get(name, ()), path, keep)
            if recent:
                self.path_history[name] = recent

    def click(self, name: str) -> None:
        """Press the :class:`~weave.spec.fields.Action` *name*."""
        control = self.layout.control(name)
        if not isinstance(control, Action):
            raise KeyError(f"no action named {name!r}")
        getattr(self.logic, control.on_click)(self.ui)

    def execute(self) -> None:
        """Run now, whatever the execution mode (manual nodes' trigger)."""
        self._is_dirty = True
        self.evaluate()

    # ── dynamic structure ───────────────────────────────────────────

    def _is_connected(self, name: str) -> bool:
        return any(p.name == name and p.connected_traces for p in self.inputs)

    def _reshape(self) -> None:
        """Re-derive facts from the current values; apply a changed shape."""
        values = self._structure.effective_values(self.params.get_port_value,
                                                  self._is_connected)
        layout = self._structure.propose(values)
        if layout is not None:
            self._apply_layout(layout)

    def _apply_layout(self, layout: Layout) -> None:
        """Make ports and controls match *layout*, keeping what survives by name."""
        for is_output, desired_specs in ((False, layout.inputs), (True, layout.outputs)):
            ports: List[HeadlessPort] = self.outputs if is_output else self.inputs
            desired = {p.name: p for p in desired_specs}
            for port in [p for p in ports if p.name not in desired]:
                for trace in list(port.connected_traces):
                    src, dst = trace.source, trace.target
                    self.dropped_connections.append(
                        ((src.node.title, src.name), (dst.node.title, dst.name)))
                    disconnect(trace)
                ports.remove(port)
                self._cached_values.pop(port.name, None)
            by_name = {p.name: p for p in ports}
            ordered: List[HeadlessPort] = []
            for spec in desired_specs:
                found: Optional[HeadlessPort] = by_name.get(spec.name)
                if found is None:
                    port = HeadlessPort(spec.name, self, data_type=spec.datatype,
                                        is_output=is_output)
                else:
                    port = found
                    port.data_type = spec.datatype
                ordered.append(port)
            ports[:] = ordered

        current = set(self.params.bindings())
        for name in current - set(layout.controls):
            self.params.remove(name)
            self.displays.pop(name, None)
        for name, control in layout.controls.items():
            role = layout.role_of(control)
            if name in current:
                self.params.rebind(control, role)
            else:
                self.params.add(control, role)
                if not isinstance(control, (ValueControl, Action)):
                    self.displays[name] = getattr(control, "default", None)

    # ── engine hooks ────────────────────────────────────────────────

    def _gather_inputs(self, visited: Optional[Set[int]] = None) -> Dict[str, Any]:
        gathered = super()._gather_inputs(visited)
        self._structure.record_gather(gathered)
        return gathered

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        return self.logic.compute(inputs, self._ctx)

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        if self._structure.dynamic:
            self._reshape()
        self.logic.on_finished(self.ui)

    def on_upstream_stream(self, port_name: str, value: Any) -> None:
        """A streamed preview for input *port_name*: the definition's
        ``on_stream``.  (The headless engine delivers no streams itself.)"""
        self.logic.on_stream(port_name, value, self.ui)

    # ── persistence (weave.engine.serializer) ───────────────────────

    def get_state(self) -> Dict[str, Any]:
        state = super().get_state()
        state["widget_data"] = self.params.get_state()
        if self._structure.dynamic:
            state["structure"] = {"facts": dict(self._structure.facts)}
        extra = self.logic.get_state()
        if extra:
            state["logic_state"] = extra
        keeps = history_keeps(self.layout.controls)
        histories = {n: list(p) for n, p in self.path_history.items() if n in keeps and p}
        if histories:
            state["path_history"] = histories
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        super().restore_state(state)
        if self._structure.dynamic:
            # Shape first, so every saved control has a binding to land in.
            self._apply_layout(self._structure.restore(self._structure.saved_facts(state)))
        self.params.set_state(state.get("widget_data", {}))
        if "logic_state" in state:
            self.logic.set_state(state["logic_state"])
        self.path_history = histories_from_state(state, history_keeps(self.layout.controls))
        self.set_dirty("restored")


_CLASS_CACHE: Dict[type, Type[SpecHeadlessNode]] = {}


def headless_class(defn: Type[NodeDef]) -> Type[SpecHeadlessNode]:
    """The headless node class for *defn* (created once, then cached).

    Named, and moduled, after the definition so saved graphs refer to it
    by the same name the canvas uses.
    """
    cls = _CLASS_CACHE.get(defn)
    if cls is None:
        cls = type(defn.__name__, (SpecHeadlessNode,), {
            "node_definition": defn,
            "__module__": defn.__module__,
            "__qualname__": defn.__qualname__,
            "__doc__": defn.__doc__,
        })
        _CLASS_CACHE[defn] = cls
    return cls


def instantiate(defn: Type[NodeDef], title: str = "") -> SpecHeadlessNode:
    """A fresh headless node running *defn*."""
    return headless_class(defn)(title)


def build_registry(*defns: Type[NodeDef]) -> Dict[str, Type[SpecHeadlessNode]]:
    """Class-name → headless class map for ``weave.engine.serializer.load_graph``."""
    return {d.__name__: headless_class(d) for d in defns}
