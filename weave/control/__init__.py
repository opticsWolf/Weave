# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

The control API (``weave-control 1.0``, manifest P3), from Python.

The API itself -- the JSON-RPC dispatcher, the op schema, the transports,
the MCP adapter -- is Rust (``rust/crates/weave-control``). This package
only lends it a Weave to serve and gives Python callers a client:

* :class:`DocumentHost` -- the hooks a headless :class:`RustDocument` needs
  (its node kinds as declarations, Python values as JSON, group layout);
* :func:`serve` -- a ``weave_rs.ControlServer`` over a document;
  :class:`LocalControl` -- calls in this process;
* :class:`ControlClient` -- a client over a stream: a headless Weave run
  as a child process (:meth:`ControlClient.spawn`) or a TCP server
  (:meth:`ControlClient.connect`). It imports neither Qt nor ``weave_rs``.

A canvas serves the same API through ``weave.canvas.rust_control``.
``python -m weave.control`` runs a headless Weave serving stdio or TCP,
as JSON-RPC or MCP.
"""
from __future__ import annotations

import base64
import json
import os
import socket
import subprocess
import sys
import threading
from pathlib import PurePath
from typing import Any, Dict, Iterable, List, Optional, Sequence

__all__ = ["CONTRACT", "REVISION", "ControlError", "DocumentHost", "LocalControl", "ControlClient",
           "serve", "to_json"]

CONTRACT = "weave-control"
REVISION = "1.0"


class ControlError(RuntimeError):
    """A call the server refused: ``code`` (see ``weave_control::RpcError``),
    ``message`` and, where there is some, ``data``."""

    #: The codes, by name.
    PARSE, INVALID_REQUEST, METHOD_NOT_FOUND, INVALID_PARAMS, INTERNAL = -32700, -32600, -32601, -32602, -32603
    DOCUMENT, REFUSED, NODE, REVISION, UNSUPPORTED = -32000, -32001, -32002, -32003, -32004

    def __init__(self, code: int, message: str, data: Any = None) -> None:
        super().__init__(f"{message} ({code})")
        self.code, self.message, self.data = code, message, data


# ── values as JSON ───────────────────────────────────────────────────────

#: Arrays up to this many elements travel whole; larger ones as a summary.
MAX_ARRAY_ELEMENTS = 10_000


def to_json(value: Any) -> Any:
    """A Python value as JSON data. JSON values pass as they are; others
    become ``{"$type": ..., ...}`` with what a client can use: an array's
    dtype, shape and (when small) data, a path's text, bytes as base64,
    anything else its ``repr``."""
    if value is None or isinstance(value, (bool, str)):
        return value
    if isinstance(value, (int, float)):
        return value
    if isinstance(value, (list, tuple)):
        return [to_json(v) for v in value]
    if isinstance(value, (set, frozenset)):
        return sorted((to_json(v) for v in value), key=repr)
    if isinstance(value, dict):
        return {str(k): to_json(v) for k, v in value.items()}
    if isinstance(value, PurePath):
        return {"$type": "path", "path": str(value)}
    if isinstance(value, (bytes, bytearray)):
        return {"$type": "bytes", "base64": base64.b64encode(bytes(value)).decode("ascii")}
    module = type(value).__module__ or ""
    if module.startswith("numpy"):
        import numpy as np
        if isinstance(value, np.generic):
            return value.item()
        if isinstance(value, np.ndarray):
            out = {"$type": "ndarray", "dtype": str(value.dtype), "shape": list(value.shape)}
            if value.size <= MAX_ARRAY_ELEMENTS and value.dtype.kind in "biufc":
                data = value.tolist()
                if value.dtype.kind == "c":
                    data = json.loads(json.dumps(np.stack([value.real, value.imag], -1).tolist()))
                    out["complex"] = True
                out["data"] = data
            else:
                out["$repr"] = repr(value)[:2000]
            return out
    return {"$type": f"{module}.{type(value).__qualname__}".strip("."), "$repr": repr(value)[:2000]}


# ── serving a headless document ──────────────────────────────────────────

class DocumentHost:
    """The hooks a headless :class:`~weave.engine.rust_document.RustDocument`
    lends the control API: its clock, the kinds it can build (each
    registered definition's declaration, and the native kernels'), Python
    values as JSON, and a group's pane layout as the canvas makes it."""

    def __init__(self, document: Any) -> None:
        self.document = document
        document.engine.record_events(True)

    def now(self) -> int:
        return self.document.now()

    def kinds(self) -> List[Dict[str, Any]]:
        import weave_rs
        from weave.spec.declaration import declare
        decls = [declare(defn) for _name, defn in sorted(self.document._definitions.items())]
        native = json.loads(weave_rs.native_declarations())
        have = {d["kind"] for d in decls}
        return decls + [d for d in native if d["kind"] not in have]

    def value_json(self, value: Any) -> Any:
        return to_json(value)

    def group_spec(self, uid: str, members: List[str], title: Optional[str]) -> Dict[str, Any]:
        return self.document.layout_group(members, title, uid=uid)


def serve(document: Any, host: Any = None) -> Any:
    """A ``weave_rs.ControlServer`` over *document* (a ``RustDocument``)."""
    import weave_rs
    return weave_rs.ControlServer(document._doc, host if host is not None else DocumentHost(document))


def _raise(exc: Exception) -> None:
    args = getattr(exc, "args", ())
    if len(args) == 2 and isinstance(args[0], int):
        raise ControlError(args[0], str(args[1]), getattr(exc, "data", None)) from None
    raise exc


class LocalControl:
    """The control API in this process: ``call(method, **params)``."""

    def __init__(self, document: Any, host: Any = None) -> None:
        self.document = document
        self.server = serve(document, host)

    def call(self, method: str, **params: Any) -> Any:
        import weave_rs
        try:
            return self.server.call(method, params)
        except weave_rs.ControlError as exc:
            _raise(exc)


# ── a client over a stream ───────────────────────────────────────────────

class ControlClient:
    """A JSON-RPC client of ``weave-control`` over a line stream.

    ``call(method, **params)`` sends one request and waits for its reply;
    ``weave.events`` notifications that arrive meanwhile are kept in
    :attr:`events`. The client checks the server's contract and revision
    when it opens.
    """

    def __init__(self, reader: Any, writer: Any, process: Optional[subprocess.Popen] = None,
                 handshake: bool = True) -> None:
        self._reader, self._writer, self.process = reader, writer, process
        self._next = 0
        self._lock = threading.Lock()
        self.events: List[Dict[str, Any]] = []
        self.server_info: Dict[str, Any] = {}
        if handshake:
            self.server_info = self.call("weave.handshake", client="weave.control", revision=REVISION)

    @classmethod
    def spawn(cls, modules: Iterable[str] = (), *, bundled: bool = False, session: Optional[str] = None,
              python: str = sys.executable, env: Optional[Dict[str, str]] = None,
              cwd: Optional[str] = None) -> "ControlClient":
        """Run a headless Weave as a child process and talk to it over its
        standard input and output. *modules* are imported there and their
        definitions registered; *bundled* loads Weave's own suites."""
        cmd = [python, "-m", "weave.control", "serve"]
        for module in modules:
            cmd += ["--load", module]
        if bundled:
            cmd.append("--bundled")
        if session:
            cmd += ["--session", session]
        child_env = dict(os.environ if env is None else env)
        child_env.setdefault("QT_QPA_PLATFORM", "offscreen")
        process = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
                                   bufsize=1, env=child_env, cwd=cwd)
        return cls(process.stdout, process.stdin, process)

    @classmethod
    def connect(cls, host: str, port: int, timeout: float = 10.0) -> "ControlClient":
        """Talk to a server listening on TCP."""
        sock = socket.create_connection((host, port), timeout=timeout)
        sock.settimeout(None)
        stream = sock.makefile("rw", encoding="utf-8", newline="\n")
        client = cls.__new__(cls)
        client._socket = sock
        cls.__init__(client, stream, stream)
        return client

    def call(self, method: str, **params: Any) -> Any:
        with self._lock:
            self._next += 1
            request_id = self._next
            message = {"jsonrpc": "2.0", "id": request_id, "method": method, "params": params}
            self._writer.write(json.dumps(message) + "\n")
            self._writer.flush()
            while True:
                line = self._reader.readline()
                if not line:
                    raise ControlError(ControlError.INTERNAL, "the server closed the connection")
                reply = json.loads(line)
                if reply.get("method") == "weave.events":
                    self.events.extend(reply.get("params", {}).get("events", []))
                    continue
                if reply.get("id") != request_id:
                    continue
                if "error" in reply:
                    err = reply["error"]
                    raise ControlError(err.get("code", ControlError.INTERNAL), err.get("message", ""),
                                       err.get("data"))
                return reply.get("result")

    def subscribe(self, since: int = 0) -> None:
        """Have the server push ``weave.events`` after each request."""
        self.call("events.subscribe", since=since)

    def close(self, timeout: float = 10.0) -> None:
        for stream in (self._writer, self._reader):
            try:
                stream.close()
            except (OSError, ValueError):
                pass
        sock = getattr(self, "_socket", None)
        if sock is not None:
            sock.close()
        if self.process is not None:
            try:
                self.process.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                self.process.kill()

    def __enter__(self) -> "ControlClient":
        return self

    def __exit__(self, *exc: Any) -> None:
        self.close()


def headless_document(modules: Sequence[str] = (), bundled: bool = False) -> Any:
    """A :class:`RustDocument` that can build every definition *modules*
    (and, with *bundled*, Weave's own suites) register."""
    import importlib
    from weave.engine.rust_document import RustDocument
    from weave.spec.declaration import load_bundled, registered_classes
    if bundled:
        load_bundled()
    for module in modules:
        importlib.import_module(module)
    doc = RustDocument()
    from weave.spec.definition import NodeDef
    for cls in registered_classes().values():
        defn = getattr(cls, "node_definition", None)
        if defn is None and isinstance(cls, type) and issubclass(cls, NodeDef):
            defn = cls               # registered as itself (no Qt, WEAVE_HEADLESS)
        if defn is not None:
            doc.register(defn)

    def walk(klass: type) -> Iterable[type]:
        for sub in klass.__subclasses__():
            yield sub
            yield from walk(sub)
    for defn in walk(NodeDef):
        if any(defn.__module__ == m or defn.__module__.startswith(m + ".") for m in modules):
            doc.register(defn)
    return doc
