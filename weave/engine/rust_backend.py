# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Run declarative nodes on the Rust engine core (``weave_rs``).

A first draft of the hand-over described in ``docs/RUST_CORE_DRAFT.md``:
the *engine* -- wiring, dirty propagation, lazy pull, states, caches,
scheduling -- is Rust; each node's ``compute`` is either a native kernel
or the definition's own Python ``compute``.  Declarations stay Python
(``weave.spec.NodeDef``), so the canvas and this backend read the same
definitions.

Example::

    from weave.engine.rust_backend import RustGraph
    from weave.library.python_math import PythonArithmeticNode

    g = RustGraph()
    src = g.add_constant(21.0)
    mul = g.add(PythonArithmeticNode)        # native kernel if available
    mul.set_param("op", "Multiply (A * B)")
    mul.set_param("B", 2.0)
    g.connect(src, "out", mul, "A")
    assert mul.request("result") == 42.0

A definition runs on its native kernel when it names one
(``rust_kernel = "weave.math.arithmetic"``), the extension provides it,
and the kernel's ports and controls match the declaration; otherwise its
Python ``compute`` runs, under the same engine.  Graph files are the
``weave-headless-1.0`` format of :mod:`weave.engine.serializer`, so a
graph moves between this engine and the Python one.

Not yet (draft): dynamic definitions (``structure_keys``), ``Action``
controls, ``on_finished`` hooks, groups, the canvas.  The module imports
without the extension; :func:`available` says whether it is installed.
"""
from __future__ import annotations

import json
from typing import (TYPE_CHECKING, Any, Dict, Iterable, List, Optional, Sequence, Tuple,
                    Type, Union)

from weave.logger import get_logger

if TYPE_CHECKING:
    from weave.spec.definition import NodeDef

try:  # optional: the compiled extension (rust/crates/weave-py)
    import weave_rs
except ImportError:  # pragma: no cover - exercised when not built
    weave_rs = None

log = get_logger("RustBackend")

__all__ = ["available", "RustGraph", "RustNode", "FORMAT"]

FORMAT = "weave-headless-1.0"

#: Casts the core performs natively (registry pairs with a converter
#: that has an exact native equivalent): not handed to the hook.
_NATIVE_CASTS = {(12, 11), (20, 11), (20, 12), (20, 30)}


def available() -> bool:
    """Whether the ``weave_rs`` extension is installed."""
    return weave_rs is not None


def _require() -> Any:
    if weave_rs is None:
        raise ImportError(
            "weave_rs is not installed: build it with "
            "`maturin build --release` in rust/crates/weave-py and pip install the wheel")
    return weave_rs


# ── kernels ────────────────────────────────────────────────────────────

class _DefinitionKernel:
    """A definition's Python ``compute`` as an engine kernel."""

    __slots__ = ("logic",)

    def __init__(self, logic: Any) -> None:
        self.logic = logic

    def compute(self, inputs: Dict[str, Any], ctx: Any) -> Any:
        return self.logic.compute(inputs, ctx)

    def get_state(self) -> Any:
        return self.logic.get_state() or None

    def set_state(self, state: Any) -> None:
        if state:
            self.logic.set_state(state)


class _SourceKernel:
    """A plain ``HeadlessNode`` (``set_output`` values): Python graph files
    use it for sources."""

    def __init__(self, values: Optional[Dict[str, Any]] = None) -> None:
        self.values: Dict[str, Any] = dict(values or {})

    def compute(self, inputs: Dict[str, Any], ctx: Any) -> Dict[str, Any]:
        return dict(self.values)

    def get_state(self) -> Any:
        return dict(self.values) or None

    def set_state(self, state: Any) -> None:
        self.values = dict(state or {})


def _cast_hook(value: Any, source: str, target: str, site: str) -> Any:
    """Python converters for the core (``convert_for_port``)."""
    from weave.node.port_registry import PortRegistry, convert_for_port
    return convert_for_port(value, PortRegistry.get(source), PortRegistry.get(target),
                            context=site)


def _spec_of(defn: Type[Any]) -> Tuple[list, list, list]:
    """``(inputs, outputs, params)`` of a static definition, as the engine
    takes them (see ``weave.spec.headless.ParamStore`` for the rules)."""
    from weave.spec.fields import Action, ValueControl
    layout = defn.static_layout()
    inputs = [(p.name, p.datatype) for p in layout.inputs]
    outputs = [(p.name, p.datatype) for p in layout.outputs]
    params = []
    for control in layout.controls.values():
        if isinstance(control, Action):
            continue
        if isinstance(control, ValueControl):
            params.append((control.name, layout.role_of(control), control.initial(), True))
        else:
            params.append((control.name, "DISPLAY", getattr(control, "default", None), False))
    return inputs, outputs, params


def _native_matches(defn: Type[Any], kind: str) -> Optional[str]:
    """Why the native kernel *kind* cannot stand in for *defn* (``None`` = it can)."""
    spec = weave_rs.kernels().get(kind)
    if spec is None:
        return f"no native kernel {kind!r} in this build"
    inputs, outputs, params = _spec_of(defn)
    if [tuple(p) for p in spec["inputs"]] != [tuple(p) for p in inputs]:
        return "inputs differ"
    if [tuple(p) for p in spec["outputs"]] != [tuple(p) for p in outputs]:
        return "outputs differ"
    want = {(n, r, json.dumps(d)) for n, r, d, _ in params}
    have = {(n, r, json.dumps(d)) for n, r, d in spec["params"]}
    if want != have:
        return f"controls differ: {sorted(want ^ have)}"
    return None


# ── graph ──────────────────────────────────────────────────────────────

class RustNode:
    """A handle on one node of a :class:`RustGraph`."""

    __slots__ = ("graph", "id", "definition", "native")

    def __init__(self, graph: "RustGraph", node_id: int,
                 definition: Optional[Type["NodeDef"]] = None, native: bool = False) -> None:
        self.graph = graph
        self.id = node_id
        self.definition = definition
        #: Whether a native kernel computes it.
        self.native = native

    def __repr__(self) -> str:
        kind = "native" if self.native else "python"
        return f"<RustNode {self.title!r} ({self.class_name}, {kind})>"

    @property
    def engine(self) -> Any:
        return self.graph.engine

    @property
    def title(self) -> str:
        return self.engine.title(self.id)

    @property
    def class_name(self) -> str:
        return self.engine.class_name(self.id)

    @property
    def uid(self) -> str:
        return self.engine.uid(self.id)

    def param(self, name: str) -> Any:
        return self.engine.param(self.id, name)

    def set_param(self, name: str, value: Any) -> None:
        self.engine.set_param(self.id, name, value)

    def request(self, port: str) -> Any:
        return self.engine.request(self.id, port)

    def cached(self, port: str) -> Any:
        return self.engine.cached(self.id, port)

    @property
    def displays(self) -> Dict[str, Any]:
        return self.engine.displays(self.id)

    @property
    def last_error(self) -> Optional[Tuple[str, Optional[str], Any]]:
        return self.engine.last_error(self.id)

    @property
    def state(self) -> str:
        return self.engine.state(self.id)

    @property
    def is_dirty(self) -> bool:
        return self.engine.is_dirty(self.id)

    def execute(self) -> None:
        """Run now (a manual node's trigger)."""
        self.engine.trigger(self.id)


class RustGraph:
    """A graph on the Rust engine, built from declarative definitions.

    Args:
        prefer_native: run a definition's native kernel when it has one.
        casts: convert values across wires per the port registry (the
            canvas behaviour).  The Python *headless* engine does not
            cast -- its ports carry no ``port_type`` -- so pass ``False``
            to compare with it.
    """

    def __init__(self, prefer_native: bool = True, casts: bool = True) -> None:
        rs = _require()
        self.engine = rs.Engine()
        self.prefer_native = prefer_native
        self.nodes: List[RustNode] = []
        self.engine.set_casts_enabled(casts)
        if casts:
            self._sync_types()
            self.engine.set_cast_hook(_cast_hook)

    def _sync_types(self) -> None:
        """Custom port types and Python-defined casts into the core."""
        from weave.node.port_registry import PortRegistry
        for port_type in PortRegistry._by_id.values():
            self.engine.register_type(port_type.name, port_type.type_id, port_type.base_type_id)
        for (src, dst), converter in PortRegistry._cast_registry.items():
            if (src, dst) not in _NATIVE_CASTS:
                self.engine.set_cast(src, dst, "pass" if converter is None else "host")

    # ── building ────────────────────────────────────────────────────

    def add(self, definition: Union[Type["NodeDef"], str], title: str = "") -> RustNode:
        """A node from a ``NodeDef`` subclass, or a native kind."""
        if isinstance(definition, str):
            node = RustNode(self, self.engine.add_node(definition, title or None), native=True)
            self.nodes.append(node)
            return node
        defn = definition
        if defn.is_dynamic():
            raise NotImplementedError(
                f"{defn.__name__}: dynamic definitions are not hosted by the Rust "
                "engine yet (docs/RUST_CORE_DRAFT.md)")
        title = title or defn.default_title()
        kind = getattr(defn, "rust_kernel", None)
        if kind and self.prefer_native:
            why = _native_matches(defn, kind)
            if why is None:
                node_id = self.engine.add_node(kind, title)
                node = RustNode(self, node_id, defn, native=True)
                self.nodes.append(node)
                return node
            log.warning("%s: native kernel %r not used (%s); running Python compute",
                        defn.__name__, kind, why)
        inputs, outputs, params = _spec_of(defn)
        node_id = self.engine.add_python_node(
            _DefinitionKernel(defn()), defn.__name__, inputs, outputs, params,
            manual=defn.execution.is_manual, title=title)
        node = RustNode(self, node_id, defn)
        self.nodes.append(node)
        return node

    def add_constant(self, value: Any, title: str = "Constant") -> RustNode:
        node = self.add("weave.core.constant", title)
        node.set_param("value", value)
        return node

    def add_source(self, outputs: Iterable[Union[str, Tuple[str, str]]],
                   values: Optional[Dict[str, Any]] = None, title: str = "") -> RustNode:
        """A plain source node (``HeadlessNode`` + ``set_output``)."""
        ports = [(o, "any") if isinstance(o, str) else tuple(o) for o in outputs]
        node_id = self.engine.add_python_node(
            _SourceKernel(values), "HeadlessNode", [], ports, [], title=title or "HeadlessNode")
        node = RustNode(self, node_id)
        self.nodes.append(node)
        return node

    def connect(self, src: RustNode, output: str, dst: RustNode, input: str,
                check_types: bool = False) -> None:
        self.engine.connect(src.id, output, dst.id, input, check_types)

    def disconnect(self, dst: RustNode, input: str) -> None:
        self.engine.disconnect(dst.id, input)

    def remove(self, node: RustNode) -> None:
        self.engine.remove_node(node.id)
        self.nodes.remove(node)

    # ── running ─────────────────────────────────────────────────────

    def run(self, roots: Optional[Sequence[RustNode]] = None, parallel: bool = False,
            threads: Optional[int] = None) -> None:
        """Evaluate every dirty node (reachable from *roots*), upstream first."""
        ids = None if roots is None else [n.id for n in roots]
        if parallel:
            self.engine.run_parallel(ids, threads)
        else:
            self.engine.run(ids)

    # ── files ───────────────────────────────────────────────────────

    def _state_of(self, node: RustNode) -> Dict[str, Any]:
        eng = self.engine
        state: Dict[str, Any] = {}
        if node.class_name == "HeadlessNode":
            values = eng.kernel_state(node.id)
            if values:
                state["source_values"] = dict(values)
            return state
        persisted = None
        if node.definition is not None:
            persisted = {name for name, _r, _d, keep in _spec_of(node.definition)[2] if keep}
        params = eng.params(node.id)
        state["widget_data"] = {k: v for k, v in params.items()
                                if persisted is None or k in persisted}
        if not node.native:
            extra = eng.kernel_state(node.id)
            if extra:
                state["logic_state"] = extra
        return state

    def save(self) -> Dict[str, Any]:
        """The graph in :mod:`weave.engine.serializer`'s format."""
        eng = self.engine
        entries = [{
            "id": n.uid,
            "class": n.class_name,
            "title": n.title,
            "inputs": [list(p) for p in eng.inputs(n.id)],
            "outputs": [list(p) for p in eng.outputs(n.id)],
            "state": self._state_of(n),
        } for n in self.nodes]
        uid = {n.id: n.uid for n in self.nodes}
        connections = [{"source": [uid[s], o], "target": [uid[d], i]}
                       for s, o, d, i in eng.connections() if s in uid and d in uid]
        return {"format": FORMAT, "nodes": entries, "connections": connections}

    @classmethod
    def load(cls, data: Dict[str, Any], definitions: Iterable[Type["NodeDef"]] = (),
             **kwargs: Any) -> "RustGraph":
        """Rebuild a graph saved by :meth:`save` or by Python's ``save_graph``.

        *definitions*: the ``NodeDef`` classes the file may use (looked up
        by class name); native kinds are found by their saved class name.
        Unknown classes become plain source nodes with the saved ports, as
        in Python, with a warning.
        """
        if data.get("format") != FORMAT:
            raise ValueError(f"Unsupported graph format: {data.get('format')!r}")
        graph = cls(**kwargs)
        by_name = {d.__name__: d for d in definitions}
        native_by_class = {spec["class"]: kind for kind, spec in weave_rs.kernels().items()}
        by_uid: Dict[str, RustNode] = {}
        for entry in data.get("nodes", []):
            name = entry.get("class", "HeadlessNode")
            state = entry.get("state", {})
            if name in by_name:
                node = graph.add(by_name[name], entry.get("title", ""))
            elif name in native_by_class:
                node = graph.add(native_by_class[name], entry.get("title", ""))
            else:
                if name != "HeadlessNode":
                    log.warning("load: class %r unknown -- rebuilt as a plain node", name)
                node = graph.add_source(entry.get("outputs", []), state.get("source_values"),
                                        entry.get("title", ""))
            for key, value in state.get("widget_data", {}).items():
                try:
                    graph.engine.set_param_quiet(node.id, key, value)
                except KeyError:
                    log.warning("load: %s has no control %r", name, key)
            if "logic_state" in state and not node.native:
                graph.engine.set_kernel_state(node.id, state["logic_state"])
            if entry.get("id"):
                graph.engine.set_uid(node.id, entry["id"])
            by_uid[node.uid] = node
        for conn in data.get("connections", []):
            (su, sp), (du, dp) = conn["source"], conn["target"]
            if su in by_uid and du in by_uid:
                graph.connect(by_uid[su], sp, by_uid[du], dp)
            else:
                log.warning("load: dropping connection %s -> %s", su, du)
        return graph
