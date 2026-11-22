# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

A Python node file served as a child process (manifest P5).

    python -m weave.sdk.worker NODES.py

speaks ``weave-node 1.2-draft``'s child-process binding (``process.md``) over
standard input and output for the nodes *NODES.py* defines (with
:func:`weave.sdk.node` or as ``NodeDef`` subclasses). Weave starts it for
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

#: 1.2 is a draft: 1.1 plus resident instances. A host bound to 1.1 takes
#: it (a minor revision only adds) and never names an instance.
REVISION = "weave-node 1.2"


class _Context:
    """The :class:`weave.spec.ComputeContext` of one compute in a worker."""

    def __init__(self, send: Any, cancelled: threading.Event) -> None:
        self._send = send
        self._cancelled = cancelled

    def display(self, name: str, value: Any) -> None:
        self._send({"op": "status", "text": f"{name}: {value}"})

    def is_cancelled(self) -> bool:
        return self._cancelled.is_set()

    def stream(self, port: str, value: Any, throttle_ms: Optional[int] = None) -> None:
        """Previews do not cross the process boundary."""

    def progress(self, percent: int) -> None:
        self._send({"op": "progress", "done": max(0.0, min(1.0, float(percent) / 100.0))})


class Worker:
    """The protocol over *inp* and *out* for the definitions *defs*."""

    def __init__(self, defs: List[type], inp: BinaryIO, out: BinaryIO) -> None:
        from weave.sdk import wire
        self.wire = wire
        self.defs = {d.__name__: d for d in defs}
        self.inp, self.out = inp, out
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
            print(f"weave.sdk.worker: {exc}", file=sys.stderr)
        self.frames.put(None)

    def declarations(self) -> List[Dict[str, Any]]:
        from weave.spec.declaration import declare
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
            else:
                self.send({"op": "error", "message": f"unknown op {op!r}"})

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
            saved = header.get("state")
            state = json.loads(saved) if saved else None
            number = header.get("instance")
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
            result = instance.compute(values, _Context(self.send, self.cancelled))
            after = instance.get_state()
            if after and after != before:
                self.send({"op": "set_state", "state": json.dumps(after)})
                if kept is not None:
                    kept[1] = after
            items = [(name, result.get(name)) for name in (o.name for o in defn.outputs) if name in result]
            outputs = out.values(items)
        except Exception as exc:  # noqa: BLE001 - a node's failure is the compute's result
            out.discard()
            message = f"{type(exc).__name__}: {exc}"
            print(traceback.format_exc(), file=sys.stderr)
            self.send({"op": "error", "message": message})
            return
        self.send({"op": "result", "outputs": outputs}, bytes(out.payload))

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
        print("usage: python -m weave.sdk.worker NODES.py", file=sys.stderr)
        return 2
    os.environ["WEAVE_HEADLESS"] = "1"
    os.environ["WEAVE_SDK_WORKER"] = "1"
    out = sys.stdout.buffer
    # The protocol owns standard output: a node's prints go to stderr.
    sys.stdout = sys.stderr
    inp = sys.stdin.buffer
    try:
        from pathlib import Path
        from weave.sdk import definitions, load, package_definitions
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
