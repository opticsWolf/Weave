# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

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

import collections
import os
import threading
import weakref
from typing import Any, Dict, List, Optional, Tuple

from weave.engine.engine_link import CanvasKernel, EngineLink, EngineNode, GhostView, PendingKernel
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
    """Whether canvas evaluations run as engine jobs (docs/RUST_APP_PLAN.md M1).

    ``WEAVE_RUST_CANVAS=1`` asks for the engine (a warning and the Python
    path when ``weave_rs`` is not built), ``=0`` keeps the Python path.
    Unset (or ``auto``), the engine is used whenever ``weave_rs`` is built.
    """
    flag = os.environ.get("WEAVE_RUST_CANVAS", "auto").strip().lower()
    if flag in ("", "auto"):
        return available()
    return flag == "1"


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


def foreign_eligible(node: Any) -> bool:
    """Whether the engine can hold *node* for its wires and dirty flag
    alone (R5c-5): a canvas node that is not :func:`eligible` -- a class
    with its own ``evaluate`` or ``request_data``. A canvas node reports
    its connection changes, so its wires stay current."""
    from weave.node.base import BaseControlNode
    return isinstance(node, BaseControlNode)


def _evaluatable(node: Any) -> bool:
    from weave.contracts import EvaluatableNode
    return isinstance(node, EvaluatableNode)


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

    #: The engine events the scene follows (pump).
    SHOWN_EVENTS = ("param", "wire", "title", "state")
    #: What a listener (:meth:`listen`) is told on top of those.
    TOLD_EVENTS = ("node_added", "node_removed", "ports", "evaluated", "failed", "group")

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
        # Engine id -> node: a planned pull and a dirty walk name engine nodes.
        self._by_eid: Dict[int, "weakref.ref[Any]"] = {}
        # Evaluatable nodes the engine cannot represent (R5c-5).
        self._unbacked: "weakref.WeakSet[Any]" = weakref.WeakSet()
        self.walk_enabled = os.environ.get("WEAVE_ENGINE_WALK", "1") != "0"
        # Parameter edits the engine applied (document ops, R5d-2): the
        # widgets follow them in pump(). Dirtying is the canvas's own walk.
        self.engine.record_events(True, list(self.SHOWN_EVENTS))
        # A listener's copy of every event taken (the control API, P3):
        # ``(kind, uid, detail)``, or None when no one listens.
        self._tee: Optional["collections.deque[Tuple[str, Optional[str], Optional[str]]]"] = None
        self._ctx = ensure_eval_context(canvas)
        # Everything that outlives a call holds this object weakly, so the
        # canvas (which owns it) can always be collected.
        self._ctx.attach_engine(self.engine, _weak(self, "node_of"))
        if hasattr(canvas, "node_added"):
            canvas.node_added.connect(_weak(self, "attach"))
        if hasattr(canvas, "node_removed"):
            canvas.node_removed.connect(_weak(self, "detach"))

    # -- types and casts (the port registry, as RustGraph syncs it) ---

    @property
    def fence(self) -> Any:
        """The scene's evaluation context (its fence)."""
        return self._ctx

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

    # -- the engine's events (R5d-2) ---------------------------------------

    def listen(self, limit: int = 10_000) -> "collections.deque":
        """Keep a copy of every event taken from now on, the newest
        *limit*, as ``(kind, uid, detail)``: what a control client is
        told the canvas did. Returns the buffer (the listener drains it)."""
        if self._tee is None:
            self._tee = collections.deque(maxlen=limit)
            self.engine.record_events(True, list(self.SHOWN_EVENTS + self.TOLD_EVENTS))
        return self._tee

    def _take(self) -> List[Tuple[str, int, Optional[str]]]:
        events = self.engine.take_events()
        tee = self._tee
        if tee is not None:
            for kind, eid, name in events:
                if kind == "node_removed":
                    tee.append((kind, name, None))
                    continue
                try:
                    uid: Optional[str] = self.engine.uid(eid)
                except Exception:  # noqa: BLE001 - removed since
                    uid = None
                tee.append((kind, uid, name))
        return [e for e in events if e[0] in self.SHOWN_EVENTS]

    def discard_events(self) -> None:
        """Drop pending events (those of an edit the canvas made itself);
        a listener still sees them."""
        self._take()

    def pump(self) -> List[Tuple[Any, str, Any]]:
        """Show what the engine changed: each parameter an op set goes into
        its widget (``apply_port_value``), which runs the widget's own
        evaluation policy -- what ``WidgetValueCommand.undo`` did.
        Returns ``[(node, name, value)]`` as applied."""
        applied: List[Tuple[Any, str, Any]] = []
        for kind, eid, name in self._take():
            if kind == "wire" and name is not None:
                self._draw_wire(eid, name)
                continue
            if kind == "title":
                self._show_title(eid)
                continue
            if kind == "state" and name is not None:
                self._change_state(eid, name)
                continue
            if kind != "param" or name is None:
                continue
            node = self.node_by_id(eid)
            wc = getattr(node, "_widget_core", None) if node is not None else None
            if wc is None:
                continue
            try:
                value = self.engine.param(eid, name)
            except Exception:  # noqa: BLE001 - the node or parameter has gone
                continue
            if wc.apply_port_value(name, value):
                applied.append((node, name, value))
        return applied

    def _show_title(self, eid: int) -> None:
        """The node's title is the engine's (R5d-4), shown as a rename is."""
        from weave.canvas.undo_commands import NodeTitleCommand
        node, canvas = self.node_by_id(eid), self.canvas
        if node is None or canvas is None:
            return
        title = self.engine.title(eid)
        if not title or title == node._get_title_text():
            return                       # nothing to show (a node op with no title)
        uid = node.get_uuid_string()
        NodeTitleCommand(uid, title, title)._apply_title(canvas, title)

    def _change_state(self, eid: int, state_name: str) -> None:
        """The state an op asked for, through the node's own state change
        (R5d-4): its snapshot, dirtying and repaint, which also write the
        state into the engine."""
        from weave.engine.enums import NodeState
        node = self.node_by_id(eid)
        if node is not None and state_name in NodeState.__members__:
            node.set_state(NodeState[state_name])

    def show_layout(self, uid: str, meta: Tuple[Any, Any, bool]) -> None:
        """Put a node where a layout op says (R5d-4): the position, the size
        when the op has one, and minimized or not."""
        from PySide6.QtCore import QPointF
        from weave.canvas.undo_commands import MoveNodesCommand
        node = self.node_of(uid)
        if node is None:
            return
        (x, y), size, minimized = meta
        if node.pos() != QPointF(x, y):
            node.setPos(QPointF(x, y))
            MoveNodesCommand._update_traces(node)
        if size is not None and hasattr(node, "apply_resize"):
            w, h = size
            if abs(node._width - w) > 0.1 or abs(node._total_height - h) > 0.1:
                node.apply_resize(w, h)
        if hasattr(node, "toggle_minimize") and bool(getattr(node, "is_minimized", False)) != minimized:
            node.toggle_minimize()

    def show_color(self, uid: str, color: Optional[int]) -> None:
        """Give a node the header colour a ``SetColor`` op set (R5d-7)."""
        node = self.node_of(uid)
        if node is None or not hasattr(node, "set_header_color_by_index"):
            return
        if getattr(node, "_header_color_index", None) != color:
            node.set_header_color_by_index(color)
            node.update()

    def _draw_wire(self, dst_eid: int, input_name: str) -> None:
        """The trace into ``dst.input`` made to be the engine's wire (R5d-3):
        removed, replaced or created through ``ConnectionFactory``, which
        evaluates as a connection edit always has."""
        from weave.node.port_utils import ConnectionFactory
        canvas = self.canvas
        dst = self.node_by_id(dst_eid)
        if canvas is None or dst is None:
            return
        port = next((p for p in getattr(dst, "inputs", ()) if p.name == input_name), None)
        if port is None:
            return
        want = self.engine.source_of(dst_eid, input_name)
        traces = list(port.connected_traces)
        if want is not None and len(traces) == 1:
            src_port = traces[0].source
            src_state = getattr(getattr(src_port, "node", None), "_engine_state", None)
            if src_state is not None and (src_state.id, src_port.name) == tuple(want):
                return                   # the scene already shows it
        for trace in traces:
            ConnectionFactory.remove(trace, trigger_compute=True)
        if want is None:
            return
        src = self.node_by_id(want[0])
        src_port = next((p for p in getattr(src, "outputs", ()) if p.name == want[1]), None)
        if src_port is not None:
            ConnectionFactory.create(canvas, src_port, port, validate=False, trigger_compute=True)

    @property
    def canvas(self) -> Optional[Any]:
        return self._canvas()

    def node_of(self, uid: str) -> Optional[Any]:
        ref = self._nodes.get(uid)
        return ref() if ref is not None else None

    def nodes(self) -> List[Any]:
        """The canvas nodes linked to the engine, still alive."""
        return [n for n in (ref() for ref in list(self._nodes.values())) if n is not None]

    def node_by_id(self, eid: int) -> Optional[Any]:
        """The node linked as engine node *eid*."""
        ref = self._by_eid.get(eid)
        return ref() if ref is not None else None

    @property
    def linked(self) -> int:
        """Nodes that evaluate through the engine."""
        return sum(1 for ref in self._nodes.values()
                   if getattr(ref(), "_engine_link", None) is not None)

    @property
    def held(self) -> int:
        """Every node the engine holds: linked and foreign (R5c-5)."""
        return sum(1 for ref in self._nodes.values() if ref() is not None)

    def attach(self, node: Any) -> bool:
        """Hold *node* in the engine: *linked* when it evaluates through it,
        *foreign* (wires and dirty flag only, R5c-5) when it is a canvas
        node with its own ``evaluate``. A node the engine cannot represent
        makes this canvas keep the Python dirty walk (:attr:`walks`)."""
        if getattr(node, "_engine_state", None) is not None:
            return False
        built = self._built_for_ghost(node)
        if built is not None:
            state = GhostView(self.engine, built, node.get_uuid_string(), host=self)
        elif eligible(node):
            state = self._link(node)
        elif foreign_eligible(node):
            state = self._foreign(node)
        else:
            if _evaluatable(node):
                self._unbacked.add(node)
            return False
        state.adopt_state(node)
        node._engine_state = state
        if not state.foreign:
            node._engine_link = state
        ref = weakref.ref(node)
        self._nodes[state.uid] = ref
        self._by_eid[state.id] = ref
        self._wire_around(node)
        return True

    def _built_for_ghost(self, node: Any) -> Optional[int]:
        """The engine node the document built itself for the ghost *node*
        (a native kind or a plugin component's, which the canvas has no
        class for), made opaque; ``None`` when *node* is no ghost, or its
        node is a placeholder (opaque already: it saves its loaded entry)
        or none is waiting."""
        if not getattr(node, "is_ghost", False):
            return None
        uid = node.get_uuid_string()
        waiting = self.engine.find_uid(uid) if uid else None
        if waiting is None or waiting in self._by_eid or self.engine.is_opaque(waiting):
            return None
        self.engine.set_opaque(waiting, True)
        return waiting

    def _add_engine_node(self, node: Any, kernel: CanvasKernel) -> Tuple[int, str]:
        """The node's place in the engine: the one the document made for its
        uid, if there is one waiting (R5d-6), else a new one."""
        try:
            title = node._get_title_text()
        except Exception:  # noqa: BLE001 - a title is cosmetic
            title = type(node).__name__
        uid = node.get_uuid_string()
        waiting = self.engine.find_uid(uid) if uid else None
        if waiting is not None and waiting not in self._by_eid:
            # Bind: the view takes over the node the document made. Its
            # params and wires stay; its kernel becomes the view's.
            self.engine.set_python_kernel(waiting, kernel)
            self.engine.set_opaque(waiting, False)
            return waiting, uid
        node_id = self.engine.add_python_node(kernel, type(node).__name__, [], [], [], title=title)
        uid = uid or self.engine.uid(node_id)
        self.engine.set_uid(node_id, uid)
        return node_id, uid

    def factory(self, class_name: str) -> Optional[Tuple[Any, list, list, list, bool]]:
        """The document's factory (R5d-6): a node it makes waits, opaque, with
        a :class:`PendingKernel` holding the state a canvas node restores
        and then binds to it (:meth:`_add_engine_node`)."""
        if class_name not in self._registry_map():
            return None
        return PendingKernel(), [], [], [], False

    def _registry_map(self) -> Dict[str, Any]:
        """The classes the canvas can build: its undo manager's map."""
        manager = getattr(self.canvas, "undo_manager", None)
        get = getattr(manager, "_get_registry_map", None)
        if callable(get):
            return get()
        from weave.canvas.undo_manager import default_registry_map
        return default_registry_map()

    def _link(self, node: Any) -> EngineLink:
        kernel = CanvasKernel(node)
        node_id, uid = self._add_engine_node(node, kernel)
        link = EngineLink(self.engine, node_id, uid, kernel, on_release=self._ctx.engine_released,
                          gathers=gathers(node), host=self)
        link.store_cache(node.__dict__.get("_df_cache") or {})
        return link

    def _foreign(self, node: Any) -> EngineNode:
        # The kernel is never run: an opaque node is neither planned nor
        # gathered, and its evaluations stay on the Python path.
        kernel = CanvasKernel(node)
        node_id, uid = self._add_engine_node(node, kernel)
        self.engine.set_opaque(node_id, True)
        return EngineNode(self.engine, node_id, uid, host=self, kernel=kernel)

    @property
    def walks(self) -> bool:
        """Whether the engine makes this canvas's dirty walks (R5c-5): it
        holds every evaluatable node, so its wires are the whole graph.
        ``WEAVE_ENGINE_WALK=0`` keeps the Python walk."""
        return self.walk_enabled and not self._unbacked

    def _wire_around(self, node: Any) -> None:
        """Wires into *node* and out of it to nodes the engine holds (a node
        that joins with its connections, as an undone delete does)."""
        state = node._engine_state
        try:
            state.wires_changed(node)
            for port in node.outputs:
                for trace in list(getattr(port, "connected_traces", ()) or ()):
                    target = getattr(getattr(trace, "target", None), "node", None)
                    target_state = getattr(target, "_engine_state", None)
                    if target_state is not None and target_state.engine is self.engine:
                        target_state.wires_changed(target)
        except Exception as exc:  # noqa: BLE001 - a gather wires again
            log.warning("engine: wiring %s failed: %s", state.uid, exc)

    def release_if_gone(self, node: Any) -> bool:
        """Drop *node*'s link if the document removed its engine node
        already (R5d-6): the view is all that is left to drop. The scene
        calls this before it tears the node down, so the teardown (ports,
        cleanup) reads the node's own flags, not an engine id that is gone.
        """
        state = getattr(node, "_engine_state", None)
        if state is None or state.engine is not self.engine:
            return False
        if self.engine.find_uid(state.uid) == state.id:
            return False
        node._engine_state = None
        node._engine_link = None
        self._nodes.pop(state.uid, None)
        self._by_eid.pop(state.id, None)
        return True

    def detach(self, node: Any) -> bool:
        """Release *node*: its cache and flags come back into Python with it."""
        self._unbacked.discard(node)
        state = getattr(node, "_engine_state", None)
        if state is None or state.engine is not self.engine:
            return False
        if self.release_if_gone(node):
            return True
        if not state.foreign:
            node._df_cache = state.snapshot()
        state.release_state(node)
        node._engine_state = None
        node._engine_link = None
        self._nodes.pop(state.uid, None)
        self._by_eid.pop(state.id, None)
        try:
            self.engine.remove_node(state.id)
        except Exception as exc:  # noqa: BLE001
            log.warning("engine: removing %s failed: %s", state.uid, exc)
        return True
