# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

A node whose evaluations run as ``weave_core`` jobs (R5c, Qt-free).

``DataFlowCore`` keeps a node's results in ``_cached_values`` and runs
``compute()`` itself. For a node with an :class:`EngineLink`:

* **results live in the engine** -- ``_cached_values`` is a view on the
  engine node's cache (:class:`EngineCache`), so a second front end, a
  file writer or the undo history reads the same values the canvas shows;
* **each compute is an engine job** -- ``prepare`` takes the node's kernel
  and an evaluation-fence token (attributed to the node, released when the
  job is finished or abandoned, so it cannot leak), ``Job.run`` calls the
  node's own ``compute`` on whatever thread runs the job, and the job is
  handed back.

* **the gather is the engine's** (R5c-2, when :attr:`EngineLink.gathers`)
  -- :meth:`EngineLink.begin_gathered` mirrors the node's ports, its wires
  to other linked nodes and its widget values (as parameters) into the
  engine, and the engine gathers by the rules of
  ``DataFlowCore._gather_inputs``: wires with the registry's casts,
  parameters backing unconnected (or ``None``) inputs, ``INTERNAL``
  parameters added under their names. A source the engine does not hold
  (an unlinked node) is pulled by the host and handed in as an override.

* **the dataflow state is the engine's** (R5c-3) -- the flags that decide
  whether a pull evaluates a node (dirty, computing, manual, state,
  disabled behaviour) are written through on every change
  (:meth:`EngineLink.mirror`); the values a disabled node serves (last
  valid, port defaults) live in the engine (:class:`EngineValues`); and
  wires between linked nodes are mirrored the moment they change
  (:meth:`EngineLink.wires_changed`). A disabled linked source is read by
  the engine like any other.
* **the engine plans the pulls** (R5c-3) -- before a gather, the engine
  says which upstream nodes must evaluate first and in which order
  (``Engine.plan_pull``: the depth-first order Python's recursion takes),
  and the canvas runs that list through each node's own ``evaluate``. A
  long chain of linked nodes is a loop, not a recursion.

What stays in Python for now: dirty propagation, the scheduler and the
per-node hooks. ``docs/RUST_UNTANGLE_PLAN.md`` (R5c) lists what moves
next.
"""
from __future__ import annotations

import traceback
import weakref
from collections.abc import MutableMapping
from typing import Any, Callable, Dict, Iterator, Optional, Tuple

from weave.contracts import EvaluatableNode
from weave.engine.dataflow import CacheEntry, DisabledMarker
from weave.engine.enums import DisabledBehavior, NodeState

#: ``weave.node.port_registry.convert_for_port``, imported on first use:
#: the registry is heavier than this module. A function-level import on
#: every gather goes through PySide's import hook each time.
_convert_for_port: Optional[Callable[..., Any]] = None


def _converter() -> Callable[..., Any]:
    global _convert_for_port
    if _convert_for_port is None:
        from weave.node.port_registry import convert_for_port
        _convert_for_port = convert_for_port
    return _convert_for_port

__all__ = ["CanvasKernel", "EngineCache", "EngineLink", "EngineNode", "EngineValues", "JobHold",
           "PendingKernel"]

#: The DataFlowCore flags a linked node keeps in the engine, by field name
#: (R5c-6a). ``dirty`` has its own property: the engine owns it for foreign
#: nodes too (R5c-5).
MIRRORED_FIELDS = ("computing", "manual", "state", "disabled_behavior")

#: Engine names back to the Python enums.
_STATES = {member.name: member for member in NodeState}
_BEHAVIORS = {member.name: member for member in DisabledBehavior}


class CanvasKernel:
    """The engine kernel of a canvas node: its own ``compute``.

    The host puts the inputs it gathered in :attr:`pending` before the job
    runs (they never cross into Rust, so every value reaches ``compute``
    as the very object the host gathered). The outcome is kept here, not
    handed to the engine: the host applies it through its own path.
    """

    __slots__ = ("_node", "pending", "result", "error", "cached_state")

    def __init__(self, node: Any) -> None:
        self._node = weakref.ref(node)
        self.pending: Optional[Dict[str, Any]] = None
        self.result: Any = None
        self.error: Optional[Tuple[BaseException, str]] = None
        #: The node's own state (``get_state()``), put here by the host just
        #: before the document snapshots the node (R5d-6). The snapshot is
        #: taken under the engine lock, where calling into the node --
        #: which reads its flags from the engine -- would deadlock.
        self.cached_state: Any = None

    def compute(self, inputs: Any, ctx: Any) -> None:
        node = self._node()
        args, self.pending = self.pending, None
        self.result, self.error = None, None
        if node is None:
            self.error = (RuntimeError("the node is gone"), "")
            return None
        try:
            self.result = node.compute(args if args is not None else dict(inputs))
        except Exception as exc:  # noqa: BLE001 - handed back to the host
            self.error = (exc, traceback.format_exc())
        return None

    def get_state(self) -> Any:
        return self.cached_state

    def set_state(self, state: Any) -> None:
        self.cached_state = state


class PendingKernel:
    """The kernel of a node the document has made and no view has bound
    yet (R5d-6): it holds the state the view will restore, and computes
    nothing. The node is opaque until a canvas node binds to it."""

    __slots__ = ("state",)

    def __init__(self) -> None:
        self.state: Any = None

    def compute(self, inputs: Any, ctx: Any) -> None:
        raise RuntimeError("no view has bound this node yet")

    def get_state(self) -> Any:
        return self.state

    def set_state(self, state: Any) -> None:
        self.state = state


class JobHold:
    """One evaluation of a linked node: an engine job and its fence token.

    :meth:`run` computes (any thread); :meth:`release` gives the job back
    (the node stops computing, the token is released). Releasing is
    idempotent and safe after the node left the engine.
    """

    __slots__ = ("_link", "_job", "__weakref__")

    def __init__(self, link: "EngineLink", job: Any) -> None:
        self._link = link
        self._job = job

    @property
    def held(self) -> bool:
        return self._job is not None

    def inputs(self) -> Dict[str, Any]:
        """What the job will compute on (the engine's gather, or the host's)."""
        job = self._job
        if job is None:
            raise RuntimeError("the job was released")
        pending = self._link.kernel.pending
        return dict(pending) if pending is not None else job.inputs()

    def run(self, _inputs: Any = None) -> Any:
        """Run ``compute`` and return its result, or raise its exception."""
        job = self._job
        if job is None:
            raise RuntimeError("the job was released before it ran")
        job.run()
        kernel = self._link.kernel
        error, kernel.error = kernel.error, None
        result, kernel.result = kernel.result, None
        if error is not None:
            raise error[0]
        return result

    def release(self) -> bool:
        job, self._job = self._job, None
        if job is None:
            return False
        link = self._link
        try:
            link.engine.abandon(job)
        finally:
            link.on_release()
        return True

    def __enter__(self) -> "JobHold":
        return self

    def __exit__(self, *exc: Any) -> None:
        self.release()

    def __del__(self) -> None:
        # Safety net: a hold dropped without release (a worker whose
        # callbacks never ran) still gives the job back, so the node is not
        # left "computing" in the engine. The fence token itself is
        # released by Rust in any case when the job object goes. No signal
        # here: this may run on any thread, during collection.
        job, self._job = self._job, None
        if job is not None:
            try:
                self._link.engine.abandon(job)
            except Exception:  # noqa: BLE001 - never raise from __del__
                pass


class EngineCache(MutableMapping):
    """A linked node's ``_cached_values``: ``{port: CacheEntry}`` on the
    engine node's cache. Timestamps and source states are kept beside it."""

    __slots__ = ("_link",)

    def __init__(self, link: "EngineLink") -> None:
        self._link = link

    def _entries(self):
        link = self._link
        return link.engine.cache_entries(link.id)

    def _entry(self, port: str, value: Any, valid: bool) -> CacheEntry:
        timestamp, source = self._link.meta.get(port, (0.0, None))
        return CacheEntry(value=value, is_valid=valid, timestamp=timestamp, source_state=source)

    def __getitem__(self, port: str) -> CacheEntry:
        for name, value, valid in self._entries():
            if name == port:
                return self._entry(name, value, valid)
        raise KeyError(port)

    def get(self, port: str, default: Any = None) -> Any:
        try:
            return self[port]
        except KeyError:
            return default

    def __contains__(self, port: object) -> bool:
        return any(name == port for name, _v, _ok in self._entries())

    def __iter__(self) -> Iterator[str]:
        return iter([name for name, _v, _ok in self._entries()])

    def __len__(self) -> int:
        return len(self._entries())

    def items(self):
        return [(n, self._entry(n, v, ok)) for n, v, ok in self._entries()]

    def values(self):
        return [self._entry(n, v, ok) for n, v, ok in self._entries()]

    def __setitem__(self, port: str, entry: Any) -> None:
        link = self._link
        value, valid, meta = _unpack(entry)
        link.engine.set_cache_entry(link.id, port, value, valid)
        link.meta[port] = meta

    def __delitem__(self, port: str) -> None:
        link = self._link
        if not link.engine.remove_cache_entry(link.id, port):
            raise KeyError(port)
        link.meta.pop(port, None)

    def clear(self) -> None:
        link = self._link
        link.engine.replace_cache(link.id, [])
        link.meta.clear()

    def invalidate(self) -> None:
        """Every entry invalid, values kept (a failed compute)."""
        link = self._link
        for name, _value, _valid in self._entries():
            link.engine.set_cache_valid(link.id, name, False)

    def __repr__(self) -> str:
        return f"EngineCache({dict(self.items())!r})"


class EngineValues(MutableMapping):
    """A linked node's ``_last_valid_values`` or ``_port_defaults``:
    ``{port: value}`` on the engine node, which serves them while the node
    is disabled (``USE_LAST_VALID`` / ``USE_DEFAULT``)."""

    __slots__ = ("_link", "_which")

    def __init__(self, link: "EngineLink", which: str) -> None:
        self._link = link
        self._which = which

    def _items(self):
        link = self._link
        return link.engine.values(link.id, self._which)

    def __getitem__(self, port: str) -> Any:
        for name, value in self._items():
            if name == port:
                return value
        raise KeyError(port)

    def __contains__(self, port: object) -> bool:
        return any(name == port for name, _v in self._items())

    def __iter__(self) -> Iterator[str]:
        return iter([name for name, _v in self._items()])

    def __len__(self) -> int:
        return len(self._items())

    def items(self):
        return list(self._items())

    def values(self):
        return [v for _n, v in self._items()]

    def __setitem__(self, port: str, value: Any) -> None:
        link = self._link
        link.engine.set_value(link.id, self._which, port, value)

    def __delitem__(self, port: str) -> None:
        link = self._link
        if not link.engine.remove_value(link.id, self._which, port):
            raise KeyError(port)

    def clear(self) -> None:
        link = self._link
        link.engine.clear_values(link.id, self._which)

    def replace(self, values: Any) -> None:
        """All of them at once (``node._port_defaults = {...}``)."""
        self.clear()
        for port, value in dict(values or {}).items():
            self[port] = value

    def copy(self) -> Dict[str, Any]:
        return dict(self._items())

    def __eq__(self, other: object) -> bool:
        if isinstance(other, (dict, EngineValues)):
            return dict(self._items()) == dict(other.items())
        return NotImplemented

    def __repr__(self) -> str:
        return f"EngineValues({self._which}, {dict(self._items())!r})"


def _enum_name(value: Any) -> str:
    name = getattr(value, "name", None)
    return name if isinstance(name, str) else str(value)


def _datatype(port: Any) -> str:
    port_type = getattr(port, "port_type", None)
    name = getattr(port_type, "name", None)
    return name if isinstance(name, str) else str(getattr(port, "datatype", "any") or "any")


def _source_of(port: Any) -> Optional[Tuple[Any, Any]]:
    """``(source node, source port)`` feeding *port* (its first trace),
    when the source is an evaluatable node."""
    traces = port.connected_traces
    if not traces:
        return None
    src_port = traces[0].source
    if src_port is None or not isinstance(src_port.node, EvaluatableNode):
        return None
    return src_port.node, src_port


def _unpack(entry: Any) -> Tuple[Any, bool, Tuple[float, Any]]:
    if isinstance(entry, CacheEntry):
        return entry.value, bool(entry.is_valid), (entry.timestamp, entry.source_state)
    return entry, True, (0.0, None)


class EngineNode:
    """A canvas node's place in an engine, for its wires and dirty flag.

    On its own this is a *foreign* node (R5c-5): one the engine does not
    evaluate -- a class with its own ``evaluate`` -- but whose wires and
    dirty flag it holds, so a dirty walk passes through it. The engine
    never plans, gathers or computes it (it is *opaque*); the canvas pulls
    and evaluates it as before. :class:`EngineLink` adds the rest.
    """

    __slots__ = ("engine", "id", "uid", "host", "kernel", "_ports", "__weakref__")

    #: Topology and the dirty flag only (an :class:`EngineLink` is not).
    foreign = True

    def __init__(self, engine: Any, node_id: int, uid: str, host: Any = None,
                 kernel: Optional["CanvasKernel"] = None) -> None:
        self.engine = engine
        self.id = node_id
        self.uid = uid
        #: The owner of the engine (types, casts, cast errors): a CanvasEngine.
        self.host = host
        #: The node's engine kernel (it holds the state a snapshot reads).
        self.kernel = kernel
        self._ports: Any = None

    def engine_sources(self, node: Any) -> Dict[str, Tuple["EngineNode", Any, str]]:
        """``{input: (source's engine node, source node, output)}`` for the
        inputs fed by a node this engine holds (linked or foreign)."""
        wires: Dict[str, Tuple["EngineNode", Any, str]] = {}
        for port in node.inputs:
            source = _source_of(port)
            if source is None:
                continue
            src, src_port = source
            src_state = getattr(src, "_engine_state", None)
            if src_state is not None and src_state.engine is self.engine:
                wires[port.name] = (src_state, src, src_port.name)
        return wires

    linked_sources = engine_sources

    def wires_changed(self, node: Any) -> None:
        """An input of *node* was connected or disconnected: the engine's
        wires follow at once, so its plans see the graph as it is."""
        if self.host is not None:
            self.host.before_gather()
        self.sync_ports(node)
        self.sync_wires(node, self.engine_sources(node))
        if self.host is not None:
            # The engine heard about it from the scene: nothing to draw.
            self.host.discard_events()

    # -- the dirty flag, owned by the engine (R5c-5) ---------------------

    def mirror(self, field: str, value: Any) -> None:
        """A foreign node keeps its other flags in Python."""

    def adopt_state(self, node: Any) -> None:
        """The dirty flag the node held in Python, into the engine."""
        self.engine.set_dirty_flag(self.id, bool(node.__dict__.get("_df_dirty", True)))

    def release_state(self, node: Any) -> None:
        """The dirty flag back into Python (the node leaves the engine)."""
        node._df_dirty = self.engine.is_dirty(self.id)

    def sync_wires(self, node: Any, wires: Dict[str, Tuple["EngineNode", Any, str]]) -> None:
        """The engine's wires into *node* made to be *wires*."""
        engine = self.engine
        for port in node.inputs:
            want = wires.get(port.name)
            have = engine.source_of(self.id, port.name)
            if want is None:
                if have is not None:
                    engine.disconnect(self.id, port.name)
                continue
            src_link, src, out = want
            if have != (src_link.id, out):
                # The source's output must exist (with its type) to wire it.
                src_link.sync_ports(src)
                engine.connect(src_link.id, out, self.id, port.name, False)

    def forget_ports(self) -> None:
        """Set the ports again on the next gather (new port types)."""
        self._ports = None

    def sync_ports(self, node: Any) -> None:
        ports = (tuple((p.name, _datatype(p)) for p in node.inputs),
                 tuple((p.name, _datatype(p)) for p in node.outputs))
        if ports != self._ports:
            self.engine.set_ports(self.id, list(ports[0]), list(ports[1]))
            self._ports = ports



class GhostView(EngineNode):
    """A ghost's place in the engine when the document built its node
    itself (a native kind, or a plugin component's): the ghost only shows
    it. The engine node keeps its kernel, ports, parameters, title and
    state, so the session saves it back as it was loaded; the ghost's own
    shape (its marked title, its DISABLED state, its port types) stays in
    the view. Opaque, as a ghost computes nothing."""

    __slots__ = ()

    def adopt_state(self, node: Any) -> None:
        """The engine node's flags are its own."""

    def sync_ports(self, node: Any) -> None:
        """The engine node has its own ports (the wires use their names)."""


class EngineLink(EngineNode):
    """A canvas node's place in an engine: its id, kernel and cache view."""

    __slots__ = ("meta", "cache", "last_valid", "port_defaults", "gathers",
                 "_on_release", "_params_empty")

    foreign = False

    def __init__(self, engine: Any, node_id: int, uid: str, kernel: CanvasKernel,
                 on_release: Optional[Callable[[], None]] = None,
                 gathers: bool = False, host: Any = None) -> None:
        super().__init__(engine, node_id, uid, host, kernel)
        self.meta: Dict[str, Tuple[float, Any]] = {}
        self.cache = EngineCache(self)
        self.last_valid = EngineValues(self, "last_valid")
        self.port_defaults = EngineValues(self, "port_defaults")
        #: The engine gathers this node's inputs (R5c-2).
        self.gathers = gathers
        self._on_release = on_release
        #: The engine holds no parameters for this node (set_params([])).
        self._params_empty = False

    def on_release(self) -> None:
        if self._on_release is not None:
            self._on_release()

    # ── evaluation ──────────────────────────────────────────────────

    def begin(self, inputs: Dict[str, Any], label: str = "evaluate") -> JobHold:
        """Take the node's kernel and a fence token for one compute on
        *inputs* (gathered by the host)."""
        kernel = self.kernel
        kernel.pending = dict(inputs)
        kernel.result, kernel.error = None, None
        job = self.engine.prepare_with(self.id, {}, label)
        if job is None:
            kernel.pending = None
            raise RuntimeError("engine: the node is already computing")
        return JobHold(self, job)

    def run(self, inputs: Dict[str, Any], label: str = "evaluate") -> Any:
        """One compute as an engine job, start to finish, on this thread."""
        hold = self.begin(inputs, label)
        try:
            return hold.run()
        finally:
            hold.release()

    # -- the engine's gather (R5c-2) -------------------------------------

    def begin_gathered(self, node: Any, visited: Optional[set], label: str) -> JobHold:
        """A job whose inputs the engine gathers.

        Each connected input's source is brought up to date first, in port
        order, as ``_gather_inputs`` does. A source the engine holds (linked
        here, in any state) is pulled by the engine's plan
        (:meth:`pull_source`) and then read by the engine across its wire,
        with the registry's casts -- a disabled one serves what its
        behaviour says. Any other source is pulled with ``request_data``
        and its value handed in as an override, converted here. Widget
        values become the engine's parameters. A gather the engine cannot
        complete raises what the Python gather would have raised.
        """
        context = getattr(node, "_compute_context", "main")
        overrides: Dict[str, Any] = {}
        wires: Dict[str, Tuple["EngineLink", Any, str]] = {}
        engine = self.engine
        for port in node.inputs:
            traces = port.connected_traces
            if not traces:
                continue
            src_port = traces[0].source
            if src_port is None:
                continue
            src = src_port.node
            out = src_port.name
            src_state = getattr(src, "_engine_state", None)
            held = src_state is not None and src_state.engine is engine
            src_link = src_state if held and not src_state.foreign else None
            linked = src_link is not None
            if not linked and not isinstance(src, EvaluatableNode):
                continue
            if held:
                # Every wire the engine holds stays in place (a dirty walk
                # follows it); a value handed in below overrides it.
                wires[port.name] = (src_state, src, out)
            # request_data(port, None) pulls each source on a visited set
            # of its own; so does this.
            seen = visited if visited is not None else set()
            if linked:
                if id(src) in seen and src._state == NodeState.DISABLED:
                    # request_data serves a visited node's cache even when
                    # it is disabled (the cycle check comes first).
                    value = src._get_cached_value(out)
                else:
                    if self.host is not None:
                        self.pull_source(src_link, seen)
                    else:
                        src.request_data(out, seen)
                    continue
            else:
                value = src.request_data(out, seen)
            if isinstance(value, DisabledMarker):
                value = None
            else:
                value = _converter()(value, getattr(src_port, "port_type", None),
                                     getattr(port, "port_type", None), context=context)
            overrides[port.name] = value
        if self.host is not None:
            # Types first: ports resolve their datatype when they are set.
            self.host.before_gather()
        self.sync(node, wires)
        kernel = self.kernel
        kernel.pending, kernel.result, kernel.error = None, None, None
        job = self.engine.prepare_host(self.id, overrides, context, label)
        if job is None:
            raise RuntimeError("engine: the node is already computing")
        hold = JobHold(self, job)
        failure = job.error()
        if failure is not None:
            hold.release()
            raise self._gather_error(failure)
        node._after_gather(hold.inputs())
        return hold

    def _gather_error(self, failure: Tuple[str, Optional[str], Any]) -> BaseException:
        """What the Python gather would have raised for *failure*."""
        exc = self.host.take_cast_error() if self.host is not None else None
        if exc is not None:
            return exc
        payload = failure[2]
        if isinstance(payload, BaseException):
            return payload
        from weave.node.port_registry import PortCastError
        return PortCastError(failure[0])

    # -- pulls the engine plans (R5c-3) -----------------------------------

    def pull_source(self, src_link: "EngineLink", visited: set) -> int:
        """Bring the linked source *src_link* up to date: evaluate, in the
        engine's order, every node a ``request_data`` on it would evaluate
        (its dirty linked upstream, then itself), each through its own
        ``evaluate``. Returns how many were evaluated.

        The engine plans from its mirror of the flags and wires; the
        conditions are checked again just before each step, against the
        flags as they are then (an earlier step can change them), exactly
        where the recursion would check them.
        """
        host = self.host
        engine = self.engine
        plan = engine.plan_pull(src_link.id)
        if not plan:
            return 0                     # the source is up to date
        # Only visited nodes the plan would reach can change it: plan once
        # without them (usually all that is needed), then again with those.
        seen = [eid for eid in plan if id(host.node_by_id(eid)) in visited]
        if seen:
            plan = engine.plan_pull(src_link.id, seen)
        ran = 0
        # One job after another on this thread: the fence's waiters hear
        # about the releases once, when the plan is done.
        fence = host.fence
        fence.begin_release_batch()
        try:
            for eid in plan:
                target = host.node_by_id(eid)
                if target is None or id(target) in visited or not engine.is_pullable(eid):
                    continue
                visited.add(id(target))
                target.evaluate(visited)
                ran += 1
        finally:
            fence.end_release_batch()
        return ran

    # -- state written through (R5c-3) ------------------------------------

    def read(self, field: str) -> Any:
        """One DataFlowCore flag, from the engine (R5c-6a)."""
        engine, node_id = self.engine, self.id
        if field == "computing":
            return engine.is_busy(node_id)
        if field == "manual":
            return engine.is_manual(node_id)
        if field == "state":
            return _STATES[engine.state(node_id)]
        if field == "disabled_behavior":
            return _BEHAVIORS[engine.disabled_behavior(node_id)]
        raise KeyError(field)

    def mirror(self, field: str, value: Any) -> None:
        """One DataFlowCore flag, as it was just set on the node."""
        engine, node_id = self.engine, self.id
        if field == "dirty":
            engine.set_dirty_flag(node_id, bool(value))
        elif field == "computing":
            engine.set_busy(node_id, bool(value))
        elif field == "manual":
            engine.set_manual(node_id, bool(value))
        elif field == "state":
            engine.set_state_quiet(node_id, _enum_name(value))
        elif field == "disabled_behavior":
            engine.set_disabled_behavior(node_id, _enum_name(value))
        else:
            raise KeyError(field)

    def adopt_state(self, node: Any) -> None:
        """Everything the node kept in Python, into the engine (on attach)."""
        super().adopt_state(node)
        state = node.__dict__
        for field in MIRRORED_FIELDS:
            if "_df_" + field in state:
                self.mirror(field, state["_df_" + field])
        self.last_valid.replace(state.get("_df_last_valid"))
        self.port_defaults.replace(state.get("_df_port_defaults"))

    def release_state(self, node: Any) -> None:
        """The values the engine kept, back into Python (on detach)."""
        super().release_state(node)
        for field in MIRRORED_FIELDS:
            node.__dict__["_df_" + field] = self.read(field)
        node._df_last_valid = self.last_valid.copy()
        node._df_port_defaults = self.port_defaults.copy()

    def sync(self, node: Any, wires: Dict[str, Tuple["EngineLink", Any, str]]) -> None:
        """Ports, widget values and wires of *node* into the engine."""
        self.sync_ports(node)
        self._sync_params(node)
        self.sync_wires(node, wires)

    def _sync_params(self, node: Any) -> None:
        """The widget values the gather may read, as engine parameters."""
        wc = getattr(node, "_widget_core", None)
        if wc is None:
            if not self._params_empty:
                self.engine.set_params(self.id, [])
                self._params_empty = True
            return
        try:
            bindings = wc.bindings()
        except Exception:  # noqa: BLE001
            bindings = {}
        params = []
        for name, binding in bindings.items():
            role = getattr(getattr(binding, "role", None), "name", "")
            if role in ("INPUT", "BIDIRECTIONAL"):
                try:
                    value = wc.get_port_value(name)
                except Exception:  # noqa: BLE001 - as _gather_inputs: no value
                    value = None
            elif role == "INTERNAL":
                try:
                    value = wc.get_port_value(name)
                except Exception:  # noqa: BLE001
                    value = getattr(binding, "default", None)
            else:
                continue
            params.append((name, role, value))
        if params or not self._params_empty:
            self.engine.set_params(self.id, params)
        self._params_empty = not params

    # ── cache ───────────────────────────────────────────────────────

    def store_cache(self, values: Any) -> None:
        """Replace the cache (``node._cached_values = new_cache``)."""
        entries = []
        self.meta.clear()
        for port, entry in dict(values or {}).items():
            value, valid, meta = _unpack(entry)
            entries.append((port, value, valid))
            self.meta[port] = meta
        self.engine.replace_cache(self.id, entries)

    def snapshot(self) -> Dict[str, CacheEntry]:
        """The cache as a plain dict (the node leaves the engine)."""
        return dict(self.cache.items())
