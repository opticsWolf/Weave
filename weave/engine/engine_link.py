# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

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
  (an unlinked node, a disabled one) is pulled by the host and handed in
  as an override.

What stays in Python for now: *pulling* (the canvas still asks each
upstream for its value first, which evaluates it if needed), dirty
marking and scheduling. ``docs/RUST_UNTANGLE_PLAN.md`` (R5c) lists what
moves next.
"""
from __future__ import annotations

import traceback
import weakref
from collections.abc import MutableMapping
from typing import Any, Callable, Dict, Iterator, Optional, Tuple

from weave.engine.dataflow import CacheEntry

__all__ = ["CanvasKernel", "EngineCache", "EngineLink", "JobHold"]


class CanvasKernel:
    """The engine kernel of a canvas node: its own ``compute``.

    The host puts the inputs it gathered in :attr:`pending` before the job
    runs (they never cross into Rust, so every value reaches ``compute``
    as the very object the host gathered). The outcome is kept here, not
    handed to the engine: the host applies it through its own path.
    """

    __slots__ = ("_node", "pending", "result", "error")

    def __init__(self, node: Any) -> None:
        self._node = weakref.ref(node)
        self.pending: Optional[Dict[str, Any]] = None
        self.result: Any = None
        self.error: Optional[Tuple[BaseException, str]] = None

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
        return None

    def set_state(self, state: Any) -> None:
        pass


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


def _datatype(port: Any) -> str:
    port_type = getattr(port, "port_type", None)
    name = getattr(port_type, "name", None)
    return name if isinstance(name, str) else str(getattr(port, "datatype", "any") or "any")


def _unpack(entry: Any) -> Tuple[Any, bool, Tuple[float, Any]]:
    if isinstance(entry, CacheEntry):
        return entry.value, bool(entry.is_valid), (entry.timestamp, entry.source_state)
    return entry, True, (0.0, None)


class EngineLink:
    """A canvas node's place in an engine: its id, kernel and cache view."""

    __slots__ = ("engine", "id", "uid", "kernel", "meta", "cache", "gathers", "host",
                 "_on_release", "_ports", "__weakref__")

    def __init__(self, engine: Any, node_id: int, uid: str, kernel: CanvasKernel,
                 on_release: Optional[Callable[[], None]] = None,
                 gathers: bool = False, host: Any = None) -> None:
        self.engine = engine
        self.id = node_id
        self.uid = uid
        self.kernel = kernel
        self.meta: Dict[str, Tuple[float, Any]] = {}
        self.cache = EngineCache(self)
        #: The engine gathers this node's inputs (R5c-2).
        self.gathers = gathers
        #: The owner of the engine (types, casts, cast errors): a CanvasEngine.
        self.host = host
        self._on_release = on_release
        self._ports: Any = None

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

        Each connected input's source is pulled first (``request_data``, as
        ``_gather_inputs`` does -- it evaluates a dirty source). A source
        the engine holds -- linked here and not disabled -- is then read by
        the engine across its wire, with the registry's casts; any other
        source's value is handed in as an override, converted here.
        Widget values become the engine's parameters. A gather the engine
        cannot complete raises what the Python gather would have raised.
        """
        from weave.contracts import EvaluatableNode
        from weave.engine.dataflow import DisabledMarker
        from weave.engine.enums import NodeState
        from weave.node.port_registry import convert_for_port

        context = getattr(node, "_compute_context", "main")
        overrides: Dict[str, Any] = {}
        wires: Dict[str, Tuple["EngineLink", Any, str]] = {}
        for port in node.inputs:
            traces = port.connected_traces
            if not traces:
                continue
            src_port = traces[0].source
            if src_port is None or not isinstance(src_port.node, EvaluatableNode):
                continue
            src = src_port.node
            value = src.request_data(src_port.name, visited)
            src_link = getattr(src, "_engine_link", None)
            if (src_link is not None and src_link.engine is self.engine
                    and getattr(src, "_state", None) != NodeState.DISABLED):
                wires[port.name] = (src_link, src, src_port.name)
                continue
            if isinstance(value, DisabledMarker):
                value = None
            else:
                value = convert_for_port(value, getattr(src_port, "port_type", None),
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

    def sync(self, node: Any, wires: Dict[str, Tuple["EngineLink", Any, str]]) -> None:
        """Ports, widget values and wires of *node* into the engine."""
        self.sync_ports(node)
        self._sync_params(node)
        engine = self.engine
        for port in node.inputs:
            want = wires.get(port.name)
            have = engine.source_of(self.id, port.name)
            if want is None:
                if have is not None:
                    engine.disconnect(self.id, port.name)
                continue
            src_link, src, out = want
            src_link.sync_ports(src)
            if have != (src_link.id, out):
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

    def _sync_params(self, node: Any) -> None:
        """The widget values the gather may read, as engine parameters."""
        wc = getattr(node, "_widget_core", None)
        if wc is None:
            self.engine.set_params(self.id, [])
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
        self.engine.set_params(self.id, params)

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
