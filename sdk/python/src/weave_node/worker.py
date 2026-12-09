# -*- coding: utf-8 -*-
"""
Weave: a modular framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

A Python node file served as a child process (manifest P5).

    python -m weave_node.worker NODES.py

speaks ``weave-node 1.2-draft``'s child-process binding (``process.md``) over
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
"""
from __future__ import annotations

import json
import os
import queue
import sys
import threading
import traceback
from typing import Any, BinaryIO, Dict, List, Optional

#: Revision spoken by this worker (backwards-compatible with 1.0–1.2 hosts).
REVISION = "weave-node 1.3"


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


class Worker:
    """The protocol over *inp* and *out* for the definitions *defs*."""

    def __init__(self, defs: List[type], inp: BinaryIO, out: BinaryIO) -> None:
        from weave_node import wire
        self.wire = wire
        # Pre-warm NumPy before starting the stdin reader thread so Windows
        # DLL/CRT initialization never contends with the blocked reader.
        wire._numpy()
        self.defs = {d.__name__: d for d in defs}
        self.inp = getattr(inp, "raw", inp)
        self.out = out
        self.frames: "queue.Queue[Optional[Any]]" = queue.Queue()
        self.cancelled = threading.Event()
        self.lock = threading.Lock()
        self.threads = 1
        #: Resident instances by the host's number: ``[instance, state]``,
        #: the state being the one it last had (restored or reported).
        self.instances: Dict[int, List[Any]] = {}

    def send(self, header: Dict[str, Any], payload: bytes = b"") -> None:
        with self.lock:
            self.wire.write_frame(self.out, header, payload)

    def _read(self) -> None:
        try:
            while True:
                frame = self.wire.read_frame(self.inp)
                if frame is None:
                    break
                if frame[0].get("op") == "cancel":
                    self.cancelled.set()
                    continue
                self.frames.put(frame)
        except Exception as exc:  # noqa: BLE001 - a broken pipe ends the worker
            print(f"weave_node.worker: {exc}", file=sys.stderr)
        self.frames.put(None)

    def declarations(self) -> List[Dict[str, Any]]:
        from weave_node.spec.declaration import declare
        out = []
        for d in self.defs.values():
            decl = declare(d)
            decl["provider"] = "process"
            out.append(decl)
        return out

    def run(self) -> int:
        self.send({"op": "hello", "revision": REVISION, "pid": os.getpid()})
        threading.Thread(target=self._read, name="weave-sdk-reader", daemon=True).start()
        try:
            return self._serve()
        finally:
            for number in list(self.instances):
                self.release(number)

    def _serve(self) -> int:
        while True:
            frame = self.frames.get()
            if frame is None:
                return 0
            header, payload = frame
            op = header.get("op")
            if op == "bye":
                return 0
            if op == "release":
                self.release(header.get("instance"))
            elif op == "describe":
                self.send({"op": "declarations", "declarations": self.declarations()})
            elif op == "threads":
                self.threads = max(1, int(header.get("threads") or 1))
            elif op == "compute":
                self.compute(header, payload)
            elif op == "migrate":
                self.migrate(header)
            elif op == "facts":
                self.facts(header, payload)
            elif op == "structure":
                self.structure(header)
            elif op == "on_action":
                self.on_action(header, payload)
            elif op == "on_finished":
                self.on_finished(header, payload)
            else:
                self.send({"op": "error", "message": f"unknown op {op!r}"})

    def _acquire_instance(
        self,
        defn: type,
        number: Any,
        saved: Optional[str],
    ) -> Any:
        state = json.loads(saved) if saved else None
        kept = self.instances.get(number) if number is not None else None
        if kept is not None and kept[0].__class__ is defn:
            instance, before = kept
            if state is not None and state != before:
                # The host's state is not the instance's (an undo, a
                # file loaded into the node): it wins.
                instance.set_state(state)
                before = kept[1] = state
        else:
            if kept is not None:
                self.release(number)
            instance = defn()
            before = None
            if state:
                instance.set_state(state)
                before = state
            if number is not None:
                kept = self.instances[number] = [instance, before]
        return instance, before, kept

    def compute(self, header: Dict[str, Any], payload: bytes) -> None:
        self.cancelled.clear()
        kind = header.get("kind")
        defn = self.defs.get(kind)
        if defn is None:
            self.send({"op": "error", "message": f"no node {kind!r} here"})
            return
        out = self.wire.Outgoing()
        try:
            values: Dict[str, Any] = dict(header.get("params") or {})
            for name, value in self.wire.read_values(header.get("inputs") or [], payload):
                if value is not None or name not in values:
                    values[name] = value
            instance, before, kept = self._acquire_instance(defn, header.get("instance"), header.get("state"))
            result = instance.compute(values, _Context(self.send, self.cancelled, self.wire)) or {}
            after = instance.get_state()
            if after and after != before:
                self.send({"op": "set_state", "state": json.dumps(after)})
                if kept is not None:
                    kept[1] = after
            static_names = [o.name for o in defn.outputs]
            items = [(name, _wire_compatible(result.get(name))) for name in static_names if name in result]
            if getattr(defn, "is_dynamic", lambda: False)():
                static_set = set(static_names)
                for name, val in result.items():
                    if name not in static_set:
                        items.append((name, _wire_compatible(val)))
            outputs = out.values(items)
        except Exception as exc:  # noqa: BLE001 - a node's failure is the compute's result
            out.discard()
            message = f"{type(exc).__name__}: {exc}"
            print(traceback.format_exc(), file=sys.stderr)
            self.send({"op": "error", "message": message})
            return
        self.send({"op": "result", "outputs": outputs}, bytes(out.payload))

    def facts(self, header: Dict[str, Any], payload: bytes) -> None:
        kind = header.get("kind")
        defn = self.defs.get(kind)
        if defn is None:
            self.send({"op": "error", "message": f"no node {kind!r} here"})
            return
        try:
            from weave_node.spec.structure import normalize_facts
            raw_vals = self.wire.read_values(header.get("values") or [], payload)
            values = {name: value for name, value in raw_vals}
            saved = header.get("state")
            state = json.loads(saved) if saved else None
            instance = defn()
            if state:
                instance.set_state(state)
            facts = normalize_facts(instance.facts(values))
            self.send({"op": "facts_result", "facts": facts})
        except Exception as exc:  # noqa: BLE001
            self.send({"op": "error", "message": f"{type(exc).__name__}: {exc}"})

    def structure(self, header: Dict[str, Any]) -> None:
        kind = header.get("kind")
        defn = self.defs.get(kind)
        if defn is None:
            self.send({"op": "error", "message": f"no node {kind!r} here"})
            return
        try:
            from weave_node.spec.declaration import _port, control_schema
            from weave_node.spec.fields import Control
            from weave_node.spec.structure import Layout, Structure
            saved = header.get("state")
            state = json.loads(saved) if saved else None
            instance = defn()
            if state:
                instance.set_state(state)
            facts = dict(header.get("facts") or {})
            struct = instance.structure(facts) if defn.is_dynamic() else Structure()
            layout = Layout(defn, struct)
            self.send({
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
            self.send({"op": "error", "message": f"{type(exc).__name__}: {exc}"})

    def _dispatch_action(self, defn: type, instance: Any, action: str, params: Dict[str, Any], ui: _WorkerUI) -> None:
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

    def on_action(self, header: Dict[str, Any], payload: bytes) -> None:
        kind = header.get("kind")
        defn = self.defs.get(kind)
        if defn is None:
            self.send({"op": "error", "message": f"no node {kind!r} here"})
            return
        out = self.wire.Outgoing()
        try:
            action = header.get("action")
            if not action:
                raise ValueError("on_action without an action")
            params: Dict[str, Any] = dict(header.get("params") or {})
            cached = dict(self.wire.read_values(header.get("cached") or [], payload))
            instance, before, kept = self._acquire_instance(defn, header.get("instance"), header.get("state"))
            ui = _WorkerUI(params, cached, out)
            self._dispatch_action(defn, instance, action, params, ui)
            after = instance.get_state()
            state_text: Optional[str] = None
            if after and after != before:
                state_text = json.dumps(after)
                if kept is not None:
                    kept[1] = after
            self.send({"op": "hook_result", "effects": ui.effects, "state": state_text}, bytes(out.payload))
        except Exception as exc:  # noqa: BLE001
            out.discard()
            self.send({"op": "error", "message": f"{type(exc).__name__}: {exc}"})

    def on_finished(self, header: Dict[str, Any], payload: bytes) -> None:
        kind = header.get("kind")
        defn = self.defs.get(kind)
        if defn is None:
            self.send({"op": "error", "message": f"no node {kind!r} here"})
            return
        out = self.wire.Outgoing()
        try:
            params: Dict[str, Any] = dict(header.get("params") or {})
            cached = dict(self.wire.read_values(header.get("cached") or [], payload))
            instance, before, kept = self._acquire_instance(defn, header.get("instance"), header.get("state"))
            ui = _WorkerUI(params, cached, out)
            instance.on_finished(ui)
            after = instance.get_state()
            state_text: Optional[str] = None
            if after and after != before:
                state_text = json.dumps(after)
                if kept is not None:
                    kept[1] = after
            self.send({"op": "hook_result", "effects": ui.effects, "state": state_text}, bytes(out.payload))
        except Exception as exc:  # noqa: BLE001
            out.discard()
            self.send({"op": "error", "message": f"{type(exc).__name__}: {exc}"})

    def release(self, number: Any) -> None:
        """Drop resident instance *number*, running its ``cleanup``."""
        kept = self.instances.pop(number, None)
        hook = getattr(kept[0], "cleanup", None) if kept is not None else None
        if callable(hook):
            try:
                hook()
            except Exception:  # noqa: BLE001 - a failed cleanup is logged, not fatal
                print(traceback.format_exc(), file=sys.stderr)

    def migrate(self, header: Dict[str, Any]) -> None:
        defn = self.defs.get(header.get("kind"))
        hook = getattr(defn, "migrate_state", None) if defn is not None else None
        try:
            state = header.get("state") or ""
            if callable(hook):
                migrated = hook(json.loads(state) if state else {}, int(header.get("from") or 0))
                state = json.dumps(migrated)
            self.send({"op": "migrated", "state": state})
        except Exception as exc:  # noqa: BLE001
            self.send({"op": "error", "message": f"{type(exc).__name__}: {exc}"})


def main(argv: Optional[List[str]] = None) -> int:
    argv = sys.argv[1:] if argv is None else argv
    if len(argv) != 1:
        print("usage: python -m weave_node.worker NODES.py", file=sys.stderr)
        return 2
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
        defs = (package_definitions(target.parent) if target.name == "__init__.py"
                else definitions(load(target)))
        if not defs:
            print(f"{target}: defines no NodeDef or @node nodes (Qt node classes need the "
                  "Python host)", file=sys.stderr)
            return 1
    except Exception:  # noqa: BLE001 - the host reads why from stderr
        traceback.print_exc()
        return 1
    return Worker(defs, inp, out).run()


if __name__ == "__main__":
    raise SystemExit(main())
