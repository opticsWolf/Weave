# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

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

A definition's main-thread hooks run on the engine too (C2): pressing an
``Action`` (:meth:`RustNode.click`) runs its ``on_click`` handler, and
``on_finished`` runs after each successful evaluation, both with a
``NodeUI`` whose calls the engine applies (displays, ``set``, enabled
flags, labels, the activity indicator, ``execute``).

A definition declared ``Execution.PROCESS`` / ``PROCESS_MANUAL`` computes
in a worker process (``weave.engine.process_pool``), without Qt.

A dynamic definition (``structure_keys``, R6 / manifest P1) changes shape
on the engine as it does on the canvas: on an edit of a structure key,
after a run (from the gathered upstream values) and when a key input is
unplugged. The engine applies the shape the definition's ``structure()``
returns, keeping what survives by name and parking what goes, so a shape
that comes back gets its wires and values back (:attr:`RustNode.facts`,
:attr:`RustNode.parked_wires`).

The module imports without the extension; :func:`available` says whether
it is installed.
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

__all__ = ["available", "RustGraph", "RustNode", "FORMAT", "add_definition_node",
           "definition_recipe"]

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
    """A definition's Python ``compute`` as an engine kernel, and its
    main-thread hooks: ``on_click`` handlers and ``on_finished`` (C2),
    and a dynamic definition's ``facts`` and shape (R6).

    The engine calls the hooks with a ``weave_rs.NodeUI`` and applies
    what they ask once they return. They run while a job holds the
    kernel too, so a button works while the node computes (as on the
    canvas, the definition's ``self`` is shared with ``compute``).

    A dynamic definition's shape is worked out here by the same
    :class:`~weave.spec.structure.StructureTracker` both Python hosts use
    (facts normalised to JSON, every shape validated); *when* to reshape,
    and making the node match, are the engine's.
    """

    __slots__ = ("logic", "tracker", "layout", "wants_finished")

    def __init__(self, logic: Any) -> None:
        from weave.spec.definition import NodeDef
        from weave.spec.structure import StructureTracker
        self.logic = logic
        defn = type(logic)
        #: The shape the node was last given (its buttons are looked up here).
        self.layout = defn.static_layout()
        self.tracker = StructureTracker(defn, logic) if defn.is_dynamic() else None
        if self.tracker is not None:
            # A fresh node's shape, as both Python hosts make it.
            self.layout = self.tracker.propose(self.tracker.initial_values(),
                                               force=True) or self.tracker.layout
        #: Only a definition with its own ``on_finished`` pays for a hook
        #: after every evaluation.
        self.wants_finished = defn.on_finished is not NodeDef.on_finished

    @property
    def initial_facts(self) -> Any:
        """The facts of a fresh node (``None`` for a static definition)."""
        return None if self.tracker is None else dict(self.tracker.facts)

    def compute(self, inputs: Dict[str, Any], ctx: Any) -> Any:
        return self.logic.compute(inputs, ctx)

    def on_action(self, name: str, ui: Any) -> None:
        from weave.spec.fields import Action
        control = self.layout.control(name)
        if not isinstance(control, Action):
            raise KeyError(f"no action named {name!r}")
        getattr(self.logic, control.on_click)(ui)

    # -- dynamic shape (R6): called by the engine ------------------------

    def facts(self, values: Dict[str, Any]) -> Any:
        return self.tracker.facts_for(dict(values))

    def shape(self, facts: Dict[str, Any]) -> Tuple[list, list, list]:
        """The whole shape for *facts*; raises ``SpecError`` for a
        contradictory one (the engine then keeps the node as it is)."""
        layout = self.tracker.build(dict(facts))
        self.layout = layout
        return _layout_spec(layout)

    def on_finished(self, ui: Any) -> None:
        self.logic.on_finished(ui)

    def get_state(self) -> Any:
        return self.logic.get_state() or None

    def set_state(self, state: Any) -> None:
        if state:
            self.logic.set_state(state)


class _ProcessKernel(_DefinitionKernel):
    """``Execution.PROCESS*``: ``compute`` runs in a worker process
    (``weave.engine.process_pool``), on a fresh instance of the definition;
    the hooks run here, on this instance. The engine sees an ordinary
    kernel: the job's thread waits (without the GIL) while the worker
    computes, relaying its displays, progress and streamed previews to the
    job's context; an engine cancel reaches the worker."""

    __slots__ = ()

    def compute(self, inputs: Dict[str, Any], ctx: Any) -> Any:
        from functools import partial
        from weave.engine.process_pool import apply_frame, definition_compute, run_in_process
        return run_in_process(partial(definition_compute, type(self.logic)), dict(inputs),
                              cancelled=ctx.is_cancelled,
                              on_frame=lambda frame: apply_frame(frame, ctx))


def _kernel_for(defn: Type[Any]) -> _DefinitionKernel:
    """The engine kernel of a definition: in this process, or in a worker."""
    cls = _ProcessKernel if defn.execution.is_process else _DefinitionKernel
    return cls(defn())


def definition_recipe(defn: Type[Any], kernel: _DefinitionKernel) -> tuple:
    """What the engine builds a definition's node from: ``(kernel, inputs,
    outputs, params, manual)``, plus ``(structure_keys, facts)`` for a
    dynamic one -- the shape a fresh node has."""
    inputs, outputs, params = _layout_spec(kernel.layout)
    recipe = (kernel, inputs, outputs, params, bool(defn.execution.is_manual))
    if kernel.tracker is not None:
        recipe += (list(defn.structure_keys), kernel.initial_facts)
    return recipe


def add_definition_node(engine: Any, defn: Type[Any], kernel: _DefinitionKernel,
                        title: str) -> int:
    """Add a node running *defn* on *kernel* to *engine*; returns its id."""
    kernel_, inputs, outputs, params, manual, *dynamic = definition_recipe(defn, kernel)
    keys, facts = dynamic if dynamic else (None, None)
    return engine.add_python_node(kernel_, defn.__name__, inputs, outputs, params,
                                  manual=manual, title=title, structure_keys=keys, facts=facts)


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
    """``(inputs, outputs, params)`` of a definition's static layout."""
    return _layout_spec(defn.static_layout())


def _layout_spec(layout: Any) -> Tuple[list, list, list]:
    """``(inputs, outputs, params)`` of one shape (a ``Layout``), as the
    engine takes them (see ``weave.spec.headless.ParamStore`` for the
    rules). Each parameter is ``(name, role, default, persist, enabled)``,
    plus how many recent paths it keeps for a ``Path`` with a history;
    an ``Action`` is an ``ACTION`` parameter whose value is its label."""
    from weave.spec.fields import Action, Path, ValueControl
    inputs = [(p.name, p.datatype) for p in layout.inputs]
    outputs = [(p.name, p.datatype) for p in layout.outputs]
    params = []
    for control in layout.controls.values():
        enabled = bool(getattr(control, "enabled", True))
        if isinstance(control, Action):
            params.append((control.name, "ACTION", control.label or control.name, False, enabled))
        elif isinstance(control, Path) and control.history:
            params.append((control.name, layout.role_of(control), control.initial(), True, enabled,
                           control.history))
        elif isinstance(control, ValueControl):
            params.append((control.name, layout.role_of(control), control.initial(), True, enabled))
        else:
            params.append((control.name, "DISPLAY", getattr(control, "default", None), False,
                           enabled))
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
    want = {(n, r, json.dumps(d)) for n, r, d, *_ in params}
    have = {(n, r, json.dumps(d)) for n, r, d in spec["params"]}
    if want != have:
        return f"controls differ: {sorted(want ^ have)}"
    return None


# ── graph ──────────────────────────────────────────────────────────────

class RustNode:
    """A handle on one node of a :class:`RustGraph`."""

    __slots__ = ("graph", "id", "definition", "native", "kernel")

    def __init__(self, graph: "RustGraph", node_id: int,
                 definition: Optional[Type["NodeDef"]] = None, native: bool = False,
                 kernel: Optional[_DefinitionKernel] = None) -> None:
        self.graph = graph
        self.id = node_id
        self.definition = definition
        #: Whether a native kernel computes it.
        self.native = native
        #: The definition's kernel (``None``: native, or a plain source).
        self.kernel = kernel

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

    # ── buttons and the NodeUI's state (C2) ─────────────────────────

    def click(self, name: str) -> None:
        """Press the ``Action`` *name*: its ``on_click`` handler runs and
        what it asks is applied. Raises for a disabled button, and
        re-raises what the handler raised."""
        self.engine.press(self.id, name)

    @property
    def actions(self) -> List[str]:
        return self.engine.actions(self.id)

    @property
    def labels(self) -> Dict[str, str]:
        """Each button's text (``ui.set_label``)."""
        return {name: self.engine.param(self.id, name) for name in self.actions}

    def is_enabled(self, name: str) -> bool:
        return self.engine.is_enabled(self.id, name)

    @property
    def busy(self) -> bool:
        """The activity indicator (``ui.set_busy``)."""
        return self.engine.activity(self.id)

    # ── shape (R6) ──────────────────────────────────────────────────

    @property
    def inputs(self) -> List[str]:
        return [name for name, _t in self.engine.inputs(self.id)]

    @property
    def outputs(self) -> List[str]:
        return [name for name, _t in self.engine.outputs(self.id)]

    @property
    def params(self) -> Dict[str, Any]:
        """Every control's value, in the node's current order."""
        return self.engine.params(self.id)

    @property
    def layout(self) -> Any:
        """The node's current shape (a ``weave.spec.structure.Layout``)."""
        if self.kernel is not None:
            return self.kernel.layout
        return None if self.definition is None else self.definition.static_layout()

    @property
    def facts(self) -> Dict[str, Any]:
        """What a dynamic node's shape was built for (``{}`` if static)."""
        return dict(self.engine.facts(self.id) or {})

    @property
    def parked_wires(self) -> List[Tuple[bool, str, "RustNode", str]]:
        """Wires a shape change took away, as ``(output, port, peer,
        peer_port)``: they come back with their port."""
        by_id = {n.id: n for n in self.graph.nodes}
        return [(out, port, by_id.get(peer), peer_port)
                for out, port, peer, peer_port in self.engine.parked_wires(self.id)]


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
        title = title or defn.default_title()
        kind = getattr(defn, "rust_kernel", None)
        if kind and self.prefer_native and not defn.is_dynamic():
            why = _native_matches(defn, kind)
            if why is None:
                node_id = self.engine.add_node(kind, title)
                node = RustNode(self, node_id, defn, native=True)
                self.nodes.append(node)
                return node
            log.warning("%s: native kernel %r not used (%s); running Python compute",
                        defn.__name__, kind, why)
        kernel = _kernel_for(defn)
        node_id = add_definition_node(self.engine, defn, kernel, title)
        node = RustNode(self, node_id, defn, kernel=kernel)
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
            persisted = {name for name, _r, _d, keep, *_ in _layout_spec(node.layout)[2] if keep}
        params = eng.params(node.id)
        state["widget_data"] = {k: v for k, v in params.items()
                                if persisted is None or k in persisted}
        if node.definition is not None and node.definition.is_dynamic():
            state["structure"] = {"facts": node.facts}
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
                if node.kernel is not None and node.kernel.tracker is not None:
                    # The saved shape first, so every saved value has its
                    # control (saved facts, a hand-written class's, or
                    # ones derived from the saved values).
                    graph.engine.restore_shape(node.id, node.kernel.tracker.saved_facts(state))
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
