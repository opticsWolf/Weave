# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

The canvas on the Rust engine (R5c, ``WEAVE_RUST_CANVAS=1``).

Each canvas gets a ``weave_rs.Engine``. Every eligible node added to the
canvas gets an engine node and an :class:`~weave.engine.engine_link.
EngineLink`:

* its results live in the engine (``_cached_values`` is a view on the
  engine cache);
* each compute -- synchronous or on a ``ThreadedNode`` worker -- is an
  engine job, whose evaluation-fence token is part of the canvas fence
  (``EvaluationContext.attach_engine``): attributed to the node, scoped by
  the undo history like any other hold, and impossible to leak.

The engine also gathers a linked node's inputs (R5c-2): wires between
linked nodes with the registry's casts, widget values as parameters,
``INTERNAL`` controls; the canvas pulls each upstream first and hands in
the values of sources the engine does not hold. Dirty marking and
scheduling stay in Python.

Multiprocess nodes are linked too (R5c-4): the engine gathers their
inputs and their job's token is the fence hold while the subprocess
computes. Not linked (they keep the Python path; mixed graphs work, since
every read goes through ``request_data``): any class that overrides
``evaluate`` or ``request_data`` itself.
"""
from __future__ import annotations

import os
import threading
import weakref
from typing import Any, Dict, Optional

from weave.engine.engine_link import CanvasKernel, EngineLink
from weave.logger import get_logger

try:  # the compiled extension (rust/crates/weave-py)
    import weave_rs
except ImportError:  # pragma: no cover - exercised when not built
    weave_rs = None

log = get_logger("RustCanvas")

__all__ = ["CanvasEngine", "available", "rust_canvas_requested"]


def available() -> bool:
    return weave_rs is not None and hasattr(weave_rs.Engine, "prepare_with")


def rust_canvas_requested() -> bool:
    """``WEAVE_RUST_CANVAS=1``: canvas evaluations run as engine jobs."""
    return os.environ.get("WEAVE_RUST_CANVAS", "0") == "1"


def gathers(node: Any) -> bool:
    """Whether the engine can gather *node*'s inputs: a class with its own
    ``_gather_inputs`` keeps the Python gather (its job runs on what that
    gathered)."""
    from weave.engine.dataflow import DataFlowCore
    return type(node)._gather_inputs is DataFlowCore._gather_inputs


def eligible(node: Any) -> bool:
    """Whether *node* evaluates through the engine."""
    from weave.engine.dataflow import DataFlowCore
    from weave.node.base import BaseControlNode
    from weave.node.threaded import ThreadedNode
    if not isinstance(node, BaseControlNode):
        return False
    cls = type(node)
    if cls.evaluate not in (DataFlowCore.evaluate, ThreadedNode.evaluate):
        return False
    if cls.request_data is not DataFlowCore.request_data:
        return False
    return True


def _weak(owner: Any, name: str):
    """``owner.name`` as a callable that does not keep *owner* alive."""
    ref = weakref.ref(owner)

    def call(*args: Any) -> Any:
        target = ref()
        return getattr(target, name)(*args) if target is not None else None
    call.__name__ = name
    return call


class _CastHook:
    """The engine's cast hook, holding its canvas engine weakly.

    The engine keeps its hook, and Python's collector cannot see inside
    the engine: a hook that is a bound method of the CanvasEngine would
    make CanvasEngine -> Engine -> hook -> CanvasEngine a cycle nothing
    ever collects, and with it the canvas, its nodes and their errors.
    """

    __slots__ = ("_owner",)

    def __init__(self, owner: "CanvasEngine") -> None:
        self._owner = weakref.ref(owner)

    def __call__(self, value: Any, source: str, target: str, site: str) -> Any:
        owner = self._owner()
        if owner is None:
            from weave.node.port_registry import PortRegistry, convert_for_port
            return convert_for_port(value, PortRegistry.get(source), PortRegistry.get(target),
                                    context=site)
        return owner._cast(value, source, target, site)


class CanvasEngine:
    """A canvas's engine: links nodes as they join and unlinks them as
    they leave (an undoable delete keeps the node, and its cache, alive)."""

    def __init__(self, canvas: Any) -> None:
        if not available():
            raise ImportError("weave_rs with Engine.prepare_with is not built")
        from weave.evalcontext import ensure_eval_context
        # Weakly: the canvas owns this object (canvas.canvas_engine).
        self._canvas = weakref.ref(canvas)
        self.engine = weave_rs.Engine()
        # The canvas decides what evaluates: a pull serves caches.
        self.engine.set_host_driven(True)
        self.engine.set_cast_hook(_CastHook(self))
        self._types_seen = (-1, -1)
        self._registry: Any = None
        self._casts_on = None
        self._cast_errors = threading.local()
        self._nodes: Dict[str, "weakref.ref[Any]"] = {}
        # Engine id -> node: a planned pull names engine nodes.
        self._by_eid: Dict[int, "weakref.ref[Any]"] = {}
        self._ctx = ensure_eval_context(canvas)
        # Everything that outlives a call holds this object weakly, so the
        # canvas (which owns it) can always be collected.
        self._ctx.attach_engine(self.engine, _weak(self, "node_of"))
        if hasattr(canvas, "node_added"):
            canvas.node_added.connect(_weak(self, "attach"))
        if hasattr(canvas, "node_removed"):
            canvas.node_removed.connect(_weak(self, "detach"))

    # -- types and casts (the port registry, as RustGraph syncs it) ---

    def before_gather(self) -> None:
        """Registry types and casts added since the last gather, and the
        casts switch (``WEAVE_PORT_CASTS`` / ``set_port_casts_enabled``)."""
        registry = self._registry
        if registry is None:
            # Once: a function-level import on every gather goes through
            # PySide's import hook each time.
            from weave.node import port_registry as registry
            self._registry = registry
        on = registry.port_casts_enabled()
        if on != self._casts_on:
            self.engine.set_casts_enabled(on)
            self._casts_on = on
        PortRegistry = registry.PortRegistry
        seen = (len(PortRegistry._by_id), len(PortRegistry._cast_registry))
        if seen == self._types_seen:
            return
        from weave.engine.rust_backend import _NATIVE_CASTS
        for port_type in PortRegistry._by_id.values():
            self.engine.register_type(port_type.name, port_type.type_id, port_type.base_type_id)
        for (src, dst), converter in PortRegistry._cast_registry.items():
            if (src, dst) not in _NATIVE_CASTS:
                self.engine.set_cast(src, dst, "pass" if converter is None else "host")
        self._types_seen = seen
        # Ports resolved their types when they were set: set them again.
        for ref in self._nodes.values():
            node = ref()
            link = getattr(node, "_engine_link", None) if node is not None else None
            if link is not None:
                link.forget_ports()

    def _cast(self, value: Any, source: str, target: str, site: str) -> Any:
        """A registry converter the engine asks for (``convert_for_port``).
        Its exception is kept, so a failed gather raises exactly it."""
        from weave.node.port_registry import PortRegistry, convert_for_port
        try:
            return convert_for_port(value, PortRegistry.get(source), PortRegistry.get(target),
                                    context=site)
        except Exception as exc:
            self._cast_errors.last = exc
            raise

    def take_cast_error(self) -> Optional[BaseException]:
        exc = getattr(self._cast_errors, "last", None)
        self._cast_errors.last = None
        return exc

    @property
    def canvas(self) -> Optional[Any]:
        return self._canvas()

    def node_of(self, uid: str) -> Optional[Any]:
        ref = self._nodes.get(uid)
        return ref() if ref is not None else None

    def node_by_id(self, eid: int) -> Optional[Any]:
        """The node linked as engine node *eid*."""
        ref = self._by_eid.get(eid)
        return ref() if ref is not None else None

    @property
    def linked(self) -> int:
        return sum(1 for ref in self._nodes.values() if ref() is not None)

    def attach(self, node: Any) -> bool:
        """Link *node* (if eligible and not linked yet)."""
        if getattr(node, "_engine_link", None) is not None or not eligible(node):
            return False
        try:
            title = node._get_title_text()
        except Exception:  # noqa: BLE001 - a title is cosmetic
            title = type(node).__name__
        kernel = CanvasKernel(node)
        node_id = self.engine.add_python_node(kernel, type(node).__name__, [], [], [], title=title)
        uid = node.get_uuid_string() or self.engine.uid(node_id)
        self.engine.set_uid(node_id, uid)
        link = EngineLink(self.engine, node_id, uid, kernel, on_release=self._ctx.engine_released,
                          gathers=gathers(node), host=self)
        cache = node.__dict__.get("_df_cache") or {}
        link.store_cache(cache)
        link.adopt_state(node)
        node._engine_link = link
        ref = weakref.ref(node)
        self._nodes[uid] = ref
        self._by_eid[node_id] = ref
        self._wire_around(node)
        return True

    def _wire_around(self, node: Any) -> None:
        """Wires into *node* and out of it to linked nodes (a node that
        joins with its connections, as an undone delete does)."""
        try:
            node._engine_link.wires_changed(node)
            for port in node.outputs:
                for trace in list(getattr(port, "connected_traces", ()) or ()):
                    target = getattr(getattr(trace, "target", None), "node", None)
                    link = getattr(target, "_engine_link", None)
                    if link is not None and link.engine is self.engine:
                        link.wires_changed(target)
        except Exception as exc:  # noqa: BLE001 - a gather wires again
            log.warning("engine: wiring %s failed: %s", node._engine_link.uid, exc)

    def detach(self, node: Any) -> bool:
        """Unlink *node*: its cache comes back into Python with it."""
        link = getattr(node, "_engine_link", None)
        if link is None or link.engine is not self.engine:
            return False
        node._df_cache = link.snapshot()
        link.release_state(node)
        node._engine_link = None
        self._nodes.pop(link.uid, None)
        self._by_eid.pop(link.id, None)
        try:
            self.engine.remove_node(link.id)
        except Exception as exc:  # noqa: BLE001
            log.warning("engine: removing %s failed: %s", link.uid, exc)
        return True
