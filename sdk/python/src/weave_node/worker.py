# -*- coding: utf-8 -*-
"""
Weave: a modular framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

A Python node file served as a child process (manifest P5).

    python -m weave_node.worker NODES.py

speaks ``weave-node 2.0``'s child-process binding (``process.md``) over
standard input and output for the nodes *NODES.py* defines (with
:func:`weave_node.node` or as ``NodeDef`` subclasses). Weave starts it for
a ``process`` component whose ``path`` is a ``.py`` file; a reload stops
it and starts a new one on the file as it is now, which is how Python
reloads safely. No Qt is imported: the worker sets ``WEAVE_HEADLESS``
and ``WEAVE_SDK_WORKER`` before the file is.

Each compute gets a fresh instance of the node's definition, its saved
state restored first (``set_state``) and sent back when it changed. A
compute that names an ``instance`` (a ``resident`` definition's, 1.2)
runs on the instance kept under that number, built on its first compute;
its state is restored again only when the host sends one it did not
have. ``release`` (or the worker's end) runs the instance's ``cleanup``. A
``cancel`` from the host makes ``ctx.is_cancelled()`` true; ``status``
and ``progress`` reach the host as they happen. Standard output is the
protocol, so anything a node prints goes to standard error.

:class:`Worker` is the loop and nothing else: the frames it reads and
writes are :class:`_Channel`'s, the instances it keeps are
:class:`_Residents`', and each request is served by the module-level
``_serve_*`` handler :data:`_OPS` names for its ``op``.

That split is the module's API: what a host may use is ``python -m
weave_node.worker NODES.py``, :class:`Worker` as ``Worker(defs, inp,
out).run()``, :data:`REVISION` and :data:`HOOKS`, and nothing else. The
``_`` names are private and move with the SDK's internals, so a worker
holds no other state to reach for: there is no ``instances``, ``lock``,
``frames`` or ``compute()`` on it, and a host that needs one is asking
the protocol for something ``process.md`` does not serve.
"""
from __future__ import annotations

import json
import os
import queue
import sys
import threading
import time
import traceback
from typing import Any, BinaryIO, Dict, List, Optional

#: Revision spoken by this worker (backwards-compatible with 1.0–1.2 hosts).
REVISION = "weave-node 2.0"

#: The 1.3 hooks a worker serves, each with whether it names the control
#: that was pressed (``on_action`` does, ``on_finished`` does not).
HOOKS = {"on_action": True, "on_finished": False}


def _wire_compatible(value: Any) -> Any:
    """Normalize objects unsupported by ``wire.Outgoing`` (such as Polars DataFrames)."""
    mod = type(value).__module__
    if mod.startswith("polars"):
        if hasattr(value, "columns") and hasattr(value, "iter_rows"):
            return {
                "columns": list(value.columns),
                "rows": [[_wire_compatible(cell) for cell in row] for row in value.iter_rows()],
            }
        if hasattr(value, "to_list"):
            return [_wire_compatible(item) for item in value.to_list()]
    if isinstance(value, dict):
        return {k: _wire_compatible(v) for k, v in value.items()}
    if isinstance(value, list):
        return [_wire_compatible(v) for v in value]
    if isinstance(value, tuple):
        return [_wire_compatible(v) for v in value]
    return value


def _error_frame(exc: BaseException) -> Dict[str, Any]:
    """The ``error`` frame a failed request answers with."""
    return {"op": "error", "message": f"{type(exc).__name__}: {exc}"}


class _Context:
    """The :class:`weave_node.spec.ComputeContext` of one compute in a worker."""

    def __init__(self, send: Any, cancelled: threading.Event, wire: Any) -> None:
        self._send = send
        self._cancelled = cancelled
        self._wire = wire

    def display(self, name: str, value: Any) -> None:
        out = self._wire.Outgoing()
        try:
            wire_val = out.value(_wire_compatible(value))
            self._send({"op": "display", "name": name, "value": wire_val}, bytes(out.payload))
        except Exception:
            out.discard()
            raise

    def is_cancelled(self) -> bool:
        return self._cancelled.is_set()

    def stream(self, port: str, value: Any, throttle_ms: Optional[int] = None) -> None:
        del throttle_ms
        out = self._wire.Outgoing()
        try:
            wire_val = out.value(_wire_compatible(value))
            self._send({"op": "stream", "port": port, "value": wire_val}, bytes(out.payload))
        except Exception:
            out.discard()
            raise

    def progress(self, percent: int, message: Optional[str] = None) -> None:
        done = max(0.0, min(1.0, float(percent) / 100.0))
        header: Dict[str, Any] = {"op": "progress", "done": done}
        if message is not None:
            header["message"] = str(message)
        self._send(header)

    def progress_labeled(self, done: float, message: Optional[str] = None) -> None:
        clamped = max(0.0, min(1.0, float(done)))
        header: Dict[str, Any] = {"op": "progress", "done": clamped}
        if message is not None:
            header["message"] = str(message)
        self._send(header)

    def pulse(self, port: str) -> None:
        self._send({"op": "pulse", "port": port})


class _WorkerUI:
    """The :class:`weave_node.spec.NodeUI` collected across an ``on_action`` or ``on_finished`` hook."""

    def __init__(self, params: Dict[str, Any], cached: Dict[str, Any], out: Any) -> None:
        self._params: Dict[str, Any] = dict(params)
        self._cached: Dict[str, Any] = dict(cached)
        self._out = out
        self.effects: List[Dict[str, Any]] = []

    def execute(self) -> None:
        self.effects.append({"kind": "execute"})

    def display(self, name: str, value: Any) -> None:
        val = self._out.value(_wire_compatible(value))
        self.effects.append({"kind": "display", "name": name, "value": val})

    def get(self, name: str) -> Any:
        return self._params.get(name)

    def set(self, name: str, value: Any) -> None:
        self._params[name] = value
        val = self._out.value(_wire_compatible(value))
        self.effects.append({"kind": "set", "name": name, "value": val})

    def set_enabled(self, name: str, enabled: bool) -> None:
        self.effects.append({"kind": "enabled", "name": name, "enabled": bool(enabled)})

    def set_label(self, name: str, text: str) -> None:
        label = str(text)
        self._params[name] = label
        self.effects.append({"kind": "label", "name": name, "text": label})

    def set_busy(self, busy: bool) -> None:
        self.effects.append({"kind": "busy", "busy": bool(busy)})

    def cached(self, port: str) -> Any:
        return self._cached.get(port)

    def pulse(self, port: str, payload: Any = None) -> None:
        val = self._out.value(_wire_compatible(payload))
        self.effects.append({"kind": "pulse", "port": port, "value": val})


class _Channel:
    """The protocol's pipes: frames out under a lock, frames in off a reader thread."""

    def __init__(self, wire: Any, inp: BinaryIO, out: BinaryIO, exit_on_eof: bool) -> None:
        self.wire = wire
        self.inp = getattr(inp, "raw", inp)
        self.out = out
        self.exit_on_eof = exit_on_eof
        self.frames: "queue.Queue[Optional[Any]]" = queue.Queue()
        self.cancelled = threading.Event()
        self._lock = threading.Lock()
        self._rpc_lock = threading.Lock()
        self._rpc: Dict[int, threading.Event] = {}
        self._rpc_queue: "queue.Queue[Any]" = queue.Queue()
        self._event_queue: "queue.Queue[Any]" = queue.Queue()
        self.rpc_handler = None
        self.event_handler = None
        self._control_next = 0
        self._control: Dict[int, "queue.Queue[Any]"] = {}

    def send(self, header: Dict[str, Any], payload: bytes = b"") -> None:
        with self._lock:
            self.wire.write_frame(self.out, header, payload)

    def start(self, service: bool = False) -> None:
        """Begin reading frames; a ``cancel`` sets :attr:`cancelled` on the way."""
        threading.Thread(target=self._read, name="weave-sdk-reader", daemon=True).start()
        if service:
            for index in range(8):
                threading.Thread(target=self._rpc_loop, name=f"weave-sdk-rpc-{index}",
                                 daemon=True).start()
        if self.event_handler is not None:
            threading.Thread(target=self._event_loop, name="weave-sdk-events", daemon=True).start()

    def _rpc_loop(self) -> None:
        while True:
            job = self._rpc_queue.get()
            if job is None:
                return
            self._serve_rpc(*job)

    def _event_loop(self) -> None:
        while True:
            value = self._event_queue.get()
            if value is None:
                return
            try:
                self.event_handler(value)
            except Exception:  # noqa: BLE001 - one event's failure does not stop delivery
                traceback.print_exc(file=sys.stderr)

    def recv(self) -> Optional[Any]:
        """The next ``(header, payload)`` frame, or ``None`` once input ended."""
        return self.frames.get()

    def _read(self) -> None:
        try:
            while True:
                frame = self.wire.read_frame(self.inp)
                if frame is None:
                    break
                if self._control_frame(frame[0]) or self._rpc_frame(frame[0]):
                    continue
                if frame[0].get("op") == "cancel":
                    self.cancelled.set()
                    continue
                self.frames.put(frame)
                if frame[0].get("op") == "bye":
                    return
        except Exception as exc:  # noqa: BLE001 - a broken pipe ends the worker
            print(f"weave_node.worker: {exc}", file=sys.stderr)
        if self.exit_on_eof:
            os._exit(0)
        self.frames.put(None)

    def _rpc_frame(self, header: Dict[str, Any]) -> bool:
        op = header.get("op")
        if op not in ("rpc", "rpc_cancel"):
            return False
        ident = header.get("id")
        if not isinstance(ident, int):
            return True
        with self._rpc_lock:
            if op == "rpc_cancel":
                flag = self._rpc.get(ident)
                if flag is not None:
                    flag.set()
                return True
            if ident in self._rpc:
                return True
            flag = threading.Event()
            self._rpc[ident] = flag
        self._rpc_queue.put((ident, header, flag))
        return True

    def _serve_rpc(self, ident: int, header: Dict[str, Any], flag: threading.Event) -> None:
        reply = {"op": "rpc_result", "id": ident}
        try:
            if self.rpc_handler is None:
                reply["error"] = {"code": -32601, "message": f"no RPC handler for {header.get('method')!r}"}
            else:
                reply["result"] = self.rpc_handler(
                    header["method"], header.get("params"), flag,
                    lambda method, params: self._call_control(method, params, flag))
        except Exception as exc:  # noqa: BLE001 - report the handler's error to the host
            reply["error"] = {"code": -32603, "message": str(exc)}
        finally:
            with self._rpc_lock:
                self._rpc.pop(ident, None)
        self.send(reply)

    def _control_frame(self, header: Dict[str, Any]) -> bool:
        op = header.get("op")
        if op == "control_result":
            with self._rpc_lock:
                reply = self._control.get(header.get("id"))
                if reply is not None:
                    reply.put_nowait(header["response"])
            return True
        if op == "control_event":
            if self.event_handler is not None:
                self._event_queue.put(header.get("event"))
            return True
        return False

    def _call_control(self, method: str, params: Any, flag: threading.Event) -> Any:
        reply = queue.Queue()
        with self._rpc_lock:
            self._control_next += 1
            ident = self._control_next
            self._control[ident] = reply
        try:
            self.send({"op": "control", "id": ident, "request": {
                "jsonrpc": "2.0", "id": ident, "method": method, "params": params}})
            deadline = time.monotonic() + 30
            while not flag.is_set() and time.monotonic() < deadline:
                try:
                    response = reply.get(timeout=0.02)
                except queue.Empty:
                    continue
                if response.get("error") is not None:
                    raise RuntimeError(response["error"]["message"])
                return response["result"]
            self.send({"op": "control_cancel", "id": ident})
            raise TimeoutError("plugin control call cancelled or timed out")
        finally:
            with self._rpc_lock:
                self._control.pop(ident, None)


class _Resident:
    """One instance a request ran on, with the state the host last had of it."""

    __slots__ = ("instance", "before", "entry")

    def __init__(self, instance: Any, before: Any, entry: Optional[List[Any]]) -> None:
        self.instance = instance
        self.before = before
        #: The resident's ``[instance, state]`` record, or ``None`` when the
        #: host did not name an instance (nothing is kept for it).
        self.entry = entry

    def remember(self, state: Any) -> None:
        """Record *state* as the reader of the resident's state, when it is one."""
        if self.entry is not None:
            self.entry[1] = state


class _Residents:
    """The instances kept under the host's numbers, and their ``cleanup``."""

    def __init__(self) -> None:
        #: By the host's number: ``[instance, state]``, the state being the
        #: one it last had (restored or reported).
        self.items: Dict[Any, List[Any]] = {}

    def acquire(self, defn: type, number: Any, saved: Optional[str]) -> _Resident:
        """The instance for *defn* under *number*, with any saved state restored."""
        state = json.loads(saved) if saved else None
        entry = self.items.get(number) if number is not None else None
        if entry is not None and entry[0].__class__ is defn:
            instance, before = entry
            if state is not None and state != before:
                # The host's state is not the instance's (an undo, a
                # file loaded into the node): it wins.
                instance.set_state(state)
                before = entry[1] = state
        else:
            if entry is not None:
                self.release(number)
            instance = defn()
            before = None
            if state:
                instance.set_state(state)
                before = state
            entry = None
            if number is not None:
                entry = self.items[number] = [instance, before]
        return _Resident(instance, before, entry)

    def release(self, number: Any) -> None:
        """Drop resident instance *number*, running its ``cleanup``."""
        entry = self.items.pop(number, None)
        hook = getattr(entry[0], "cleanup", None) if entry is not None else None
        if callable(hook):
            try:
                hook()
            except Exception:  # noqa: BLE001 - a failed cleanup is logged, not fatal
                print(traceback.format_exc(), file=sys.stderr)

    def release_all(self) -> None:
        for number in list(self.items):
            self.release(number)


def _definition(worker: "Worker", header: Dict[str, Any]) -> Optional[type]:
    """The definition *header* names, or ``None`` after answering the error frame."""
    kind = header.get("kind")
    defn = worker.defs.get(kind)
    if defn is None:
        worker.send({"op": "error", "message": f"no node {kind!r} here"})
    return defn


def _fresh_instance(defn: type, header: Dict[str, Any]) -> Any:
    """A one-request instance of *defn*, with the host's state restored on it."""
    saved = header.get("state")
    state = json.loads(saved) if saved else None
    instance = defn()
    if state:
        instance.set_state(state)
    return instance


def _result_items(defn: type, result: Dict[str, Any]) -> List[Any]:
    """The ``(name, value)`` outputs of *result*: the static ports, then a
    dynamic definition's own."""
    static_names = [o.name for o in defn.outputs]
    items = [(name, _wire_compatible(result.get(name))) for name in static_names if name in result]
    if getattr(defn, "is_dynamic", lambda: False)():
        static_set = set(static_names)
        for name, val in result.items():
            if name not in static_set:
                items.append((name, _wire_compatible(val)))
    return items


def _dispatch_action(defn: type, instance: Any, action: str, params: Dict[str, Any], ui: _WorkerUI) -> None:
    from weave_node.spec.fields import Action
    from weave_node.spec.structure import Layout, normalize_facts
    control = next((c for c in defn.controls if isinstance(c, Action) and c.name == action), None)
    if control is None and getattr(defn, "is_dynamic", lambda: False)():
        facts = normalize_facts(instance.facts(params))
        dyn_ctrl = Layout(defn, instance.structure(facts)).control(action)
        if isinstance(dyn_ctrl, Action):
            control = dyn_ctrl
    if isinstance(control, Action) and control.on_click:
        getattr(instance, control.on_click)(ui)
        return
    direct = getattr(instance, action, None)
    if callable(direct):
        direct(ui)
        return
    raise KeyError(f"no action named {action!r}")


def _serve_describe(worker: "Worker", header: Dict[str, Any], payload: bytes) -> None:
    del header, payload
    worker.send({"op": "declarations", "declarations": worker.declarations()})


def _serve_threads(worker: "Worker", header: Dict[str, Any], payload: bytes) -> None:
    del payload
    worker.threads = max(1, int(header.get("threads") or 1))


def _serve_release(worker: "Worker", header: Dict[str, Any], payload: bytes) -> None:
    del payload
    worker.residents.release(header.get("instance"))


def _serve_compute(worker: "Worker", header: Dict[str, Any], payload: bytes) -> None:
    worker.channel.cancelled.clear()
    defn = _definition(worker, header)
    if defn is None:
        return
    out = worker.wire.Outgoing()
    try:
        values: Dict[str, Any] = dict(header.get("params") or {})
        for name, value in worker.wire.read_values(header.get("inputs") or [], payload):
            if value is not None or name not in values:
                values[name] = value
        resident = worker.residents.acquire(defn, header.get("instance"), header.get("state"))
        ctx = _Context(worker.send, worker.channel.cancelled, worker.wire)
        result = resident.instance.compute(values, ctx) or {}
        after = resident.instance.get_state()
        if after and after != resident.before:
            worker.send({"op": "set_state", "state": json.dumps(after)})
            resident.remember(after)
        outputs = out.values(_result_items(defn, result))
    except Exception as exc:  # noqa: BLE001 - a node's failure is the compute's result
        out.discard()
        print(traceback.format_exc(), file=sys.stderr)
        worker.send(_error_frame(exc))
        return
    worker.send({"op": "result", "outputs": outputs}, bytes(out.payload))


def _serve_facts(worker: "Worker", header: Dict[str, Any], payload: bytes) -> None:
    defn = _definition(worker, header)
    if defn is None:
        return
    try:
        from weave_node.spec.structure import normalize_facts
        raw_vals = worker.wire.read_values(header.get("values") or [], payload)
        values = {name: value for name, value in raw_vals}
        instance = _fresh_instance(defn, header)
        facts = normalize_facts(instance.facts(values))
        worker.send({"op": "facts_result", "facts": facts})
    except Exception as exc:  # noqa: BLE001
        worker.send(_error_frame(exc))


def _serve_structure(worker: "Worker", header: Dict[str, Any], payload: bytes) -> None:
    del payload
    defn = _definition(worker, header)
    if defn is None:
        return
    try:
        from weave_node.spec.declaration import _port, control_schema
        from weave_node.spec.fields import Control
        from weave_node.spec.structure import Layout, Structure
        instance = _fresh_instance(defn, header)
        facts = dict(header.get("facts") or {})
        struct = instance.structure(facts) if defn.is_dynamic() else Structure()
        layout = Layout(defn, struct)
        worker.send({
            "op": "structure_result",
            "structure": {
                "inputs": [_port(p) for p in struct.inputs],
                "outputs": [_port(p) for p in struct.outputs],
                "controls": [
                    control_schema(item, layout.role_of(item) if isinstance(item, Control) else None)
                    for item in struct.controls
                ],
            },
        })
    except Exception as exc:  # noqa: BLE001
        worker.send(_error_frame(exc))


def _serve_hook(worker: "Worker", hook: str, header: Dict[str, Any], payload: bytes) -> None:
    """Serve one ``on_action`` or ``on_finished`` frame.

    Both hooks carry the same parameters, cached values and saved state,
    and answer with the same ``hook_result`` frame; only ``on_action``
    names the control that was pressed.
    """
    defn = _definition(worker, header)
    if defn is None:
        return
    out = worker.wire.Outgoing()
    try:
        is_action = HOOKS[hook]
        action = header.get("action") if is_action else None
        if is_action and not action:
            raise ValueError("on_action without an action")
        params: Dict[str, Any] = dict(header.get("params") or {})
        cached = dict(worker.wire.read_values(header.get("cached") or [], payload))
        resident = worker.residents.acquire(defn, header.get("instance"), header.get("state"))
        ui = _WorkerUI(params, cached, out)
        if is_action:
            _dispatch_action(defn, resident.instance, action, params, ui)
        else:
            resident.instance.on_finished(ui)
        after = resident.instance.get_state()
        state_text: Optional[str] = None
        if after and after != resident.before:
            state_text = json.dumps(after)
            resident.remember(after)
        worker.send({"op": "hook_result", "effects": ui.effects, "state": state_text}, bytes(out.payload))
    except Exception as exc:  # noqa: BLE001
        out.discard()
        worker.send(_error_frame(exc))


def _serve_migrate(worker: "Worker", header: Dict[str, Any], payload: bytes) -> None:
    del payload
    defn = worker.defs.get(header.get("kind"))
    hook = getattr(defn, "migrate_state", None) if defn is not None else None
    try:
        state = header.get("state") or ""
        if callable(hook):
            migrated = hook(json.loads(state) if state else {}, int(header.get("from") or 0))
            state = json.dumps(migrated)
        worker.send({"op": "migrated", "state": state})
    except Exception as exc:  # noqa: BLE001
        worker.send(_error_frame(exc))


#: The request handlers, by the ``op`` that names them.
_OPS = {
    "describe": _serve_describe,
    "threads": _serve_threads,
    "release": _serve_release,
    "compute": _serve_compute,
    "migrate": _serve_migrate,
    "facts": _serve_facts,
    "structure": _serve_structure,
}


def _dispatch(worker: "Worker", op: Any, header: Dict[str, Any], payload: bytes) -> None:
    """Serve the frame *header* names by *op*."""
    if op in HOOKS:
        _serve_hook(worker, op, header, payload)
        return
    handler = _OPS.get(op)
    if handler is None:
        worker.send({"op": "error", "message": f"unknown op {op!r}"})
        return
    handler(worker, header, payload)


class Worker:
    """The protocol over *inp* and *out* for the definitions *defs*.

    The documented use is one call::

        Worker(defs, inp, out).run()

    which speaks :data:`REVISION` and :data:`HOOKS` from *inp* to *out* and
    returns the process's exit status (``python -m weave_node.worker
    NODES.py`` is this, with *defs* the ones *NODES.py* defines). The rest
    of a worker -- the frames, the resident instances, the handlers -- is
    private and belongs to :class:`_Channel`, :class:`_Residents` and the
    ``_serve_*`` functions, so no host may call ``compute()`` here or read
    ``instances``, ``lock`` or ``frames``: a worker keeps nothing else.
    """

    def __init__(self, defs: List[type], inp: BinaryIO, out: BinaryIO, *, exit_on_eof: bool = False,
                 service: bool = False, rpc_handler: Any = None, contracts: Optional[Dict[str, str]] = None,
                 event_handler: Any = None) -> None:
        from weave_node import wire
        self.wire = wire
        # Pre-warm NumPy before starting the stdin reader thread so Windows
        # DLL/CRT initialization never contends with the blocked reader.
        wire._numpy()
        self.defs = {d.__name__: d for d in defs}
        self.channel = _Channel(wire, inp, out, exit_on_eof)
        self.channel.rpc_handler = rpc_handler
        self.channel.event_handler = event_handler
        self.service = service
        self.contracts = contracts
        self.threads = 1
        self.residents = _Residents()

    def send(self, header: Dict[str, Any], payload: bytes = b"") -> None:
        self.channel.send(header, payload)

    def declarations(self) -> List[Dict[str, Any]]:
        from weave_node.spec.declaration import declare
        out = []
        for d in self.defs.values():
            decl = declare(d)
            decl["provider"] = "process"
            out.append(decl)
        return out

    def run(self) -> int:
        hello = {"op": "hello", "revision": REVISION, "pid": os.getpid()}
        if self.service and self.contracts is not None:
            hello["contracts"] = self.contracts
        self.send(hello)
        self.channel.start(service=self.service)
        try:
            return self._serve()
        finally:
            self.residents.release_all()

    def _serve(self) -> int:
        while True:
            frame = self.channel.recv()
            if frame is None:
                return 0
            header, payload = frame
            op = header.get("op")
            if op == "bye":
                return 0
            _dispatch(self, op, header, payload)


def main(argv: Optional[List[str]] = None) -> int:
    argv = sys.argv[1:] if argv is None else argv
    if not argv:
        print("usage: python -m weave_node.worker NODES.py [args ...]", file=sys.stderr)
        return 2
    sys.argv = argv
    os.environ["WEAVE_HEADLESS"] = "1"
    os.environ["WEAVE_SDK_WORKER"] = "1"
    out = sys.stdout.buffer
    # The protocol owns standard output: a node's prints go to stderr.
    sys.stdout = sys.stderr
    inp = sys.stdin.buffer
    try:
        from pathlib import Path
        from weave_node import definitions, load, package_definitions
        target = Path(argv[0])
        # A package's __init__.py: a set's ``python`` component (its
        # ``module``) served in a worker, every module of it.
        service = os.environ.get("WEAVE_NODE_SERVICE") == "1"
        if target.name == "__init__.py":
            # Import the package once under its real dotted name so relative
            # imports work, then recover the package module for service hooks.
            defs = package_definitions(target.parent)
            pkg = target.parent.resolve()
            parts = [pkg.name]
            while (pkg.parent / "__init__.py").is_file():
                pkg = pkg.parent
                parts.append(pkg.name)
            parts.reverse()
            module = sys.modules.get(".".join(parts))
        else:
            module = load(target)
            defs = definitions(module)
        if not defs and not (service and callable(getattr(module, "weave_rpc", None))):
            print(f"{target}: defines no NodeDef or @node nodes (Qt node classes need the "
                  "Python host)", file=sys.stderr)
            return 1
    except Exception:  # noqa: BLE001 - the host reads why from stderr
        traceback.print_exc()
        return 1
    return Worker(defs, inp, out, exit_on_eof=True, service=service,
                  rpc_handler=getattr(module, "weave_rpc", None),
                  contracts=getattr(module, "WEAVE_CONTRACTS", None),
                  event_handler=getattr(module, "weave_event", None)).run()


if __name__ == "__main__":
    raise SystemExit(main())
