# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The control API (``weave-control 1.0``, manifest P3, and the draft
``1.1-draft``), from Python.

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

* :class:`PluginHooks` -- ``weave-control 1.1-draft``'s plugin methods
  (``plugins.list``, ``plugins.load``, ``plugins.reload``) over a
  :class:`weave.plugin.PluginHost`; a host given one also binds its
  ghosts on load (``document.reconcile``).

The draft's methods are served only with drafts on (``serve(...,
drafts=True)`` or ``WEAVE_CONTRACT_DRAFTS=1``). The API never grants a
capability: a set that asks for one the project has not granted loads
only if the plugin host's own *ask* says yes -- the person's answer, or
the ``--grant-new`` they started the server with.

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

__all__ = ["CONTRACT", "REVISION", "DRAFT_REVISION", "ControlError", "DocumentHost", "OwnerThread", "PluginHooks",
           "LocalControl", "ControlClient", "serve", "to_json"]

CONTRACT = "weave-control"
REVISION = "1.0"
DRAFT_REVISION = "1.1-draft"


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


# ── plugin sets through the API (1.1-draft) ──────────────────────────────

class PluginHooks:
    """The hooks ``plugins.list``, ``plugins.load``, ``plugins.reload``,
    ``plugins.unload``, ``plugins.pins``, ``plugins.pin`` and ``plugins.unpin`` call, over :attr:`plugins` (a :class:`weave.plugin.PluginHost`, or
    ``None``: the methods are unsupported). :attr:`plugin_roots` are the
    roots a load without ``roots`` uses (``None``: the plugin host's
    defaults)."""

    plugins: Any = None
    plugin_roots: Optional[List[str]] = None

    def _plugin_host(self) -> Any:
        if self.plugins is None:
            raise ControlError(ControlError.UNSUPPORTED, "this host has no plugin host")
        return self.plugins

    def plugins_list(self) -> Dict[str, Any]:
        host = self._plugin_host()
        state = host.state()
        changed = {tuple(c) for c in host.changed()}
        for s in state.get("sets", []):
            for c in s.get("components", []):
                c["changed"] = (s["id"], c["id"]) in changed
        refused = [dict(line) for line in getattr(self, "_refused", {}).values()]
        return {"sets": state.get("sets", []), "refused": refused, "providers": state.get("providers", []),
                "drafts": state.get("drafts", False)}

    def plugins_load(self, roots: Optional[List[str]]) -> Dict[str, Any]:
        host = self._plugin_host()
        if roots is None:
            roots = self.plugin_roots
        report = host.load(roots)
        refused = getattr(self, "_refused", None)
        if refused is None:
            refused = self._refused = {}
        for line in report.sets:
            if line["outcome"] == "refused":
                refused[line["id"]] = line
            else:
                refused.pop(line["id"], None)
        return report.data

    def plugins_reload(self, set_id: Optional[str], component: Optional[str]) -> Dict[str, Any]:
        host = self._plugin_host()
        if set_id is None:
            return {"reports": host.reload_changed()}
        return {"reports": [host.reload(set_id, component)]}

    def plugins_unload(self, set_id: str) -> Dict[str, Any]:
        host = self._plugin_host()
        try:
            full = host.resolve_set(set_id)
        except ValueError as exc:
            raise ControlError(ControlError.REFUSED, str(exc)) from None
        if full is None:
            raise ControlError(ControlError.REFUSED,
                               f"no loaded plugin set {set_id!r} (loaded: {', '.join(host.loaded) or 'none'})")
        kinds = host.unload(full)
        return {"set": full, "kinds": kinds, "open": host.open_nodes(kinds)}

    def plugins_pins(self, set_id: Optional[str]) -> Dict[str, Any]:
        return {"pins": self._plugin_host().pins(set_id)}

    def plugins_pin(self, set_id: str, component: str, sha256: str) -> Dict[str, Any]:
        try:
            return self._plugin_host().pin(set_id, component, sha256)
        except ValueError as exc:
            raise ControlError(ControlError.REFUSED, str(exc)) from None

    def plugins_unpin(self, set_id: str, component: Optional[str], sha256: Optional[str]) -> Dict[str, Any]:
        return {"set": set_id, "removed": self._plugin_host().unpin(set_id, component, sha256)}


# ── serving a headless document ──────────────────────────────────────────

class DocumentHost(PluginHooks):
    """The hooks a headless :class:`~weave.engine.rust_document.RustDocument`
    lends the control API: its clock, the kinds it can build (each
    registered definition's declaration, and the native kernels'), Python
    values as JSON, and a group's pane layout as the canvas makes it."""

    def __init__(self, document: Any, plugins: Any = None, plugin_roots: Optional[Sequence[str]] = None) -> None:
        self.document = document
        document.engine.record_events(True)
        self.plugins = plugins
        self.plugin_roots = [str(r) for r in plugin_roots] if plugin_roots is not None else None
        if plugins is not None:
            plugins.attach(document)

    def now(self) -> int:
        return self.document.now()

    def kinds(self) -> List[Dict[str, Any]]:
        import weave_rs
        from weave.spec.declaration import declare
        decls = [declare(defn) for _name, defn in sorted(self.document._definitions.items())]
        native = json.loads(weave_rs.native_declarations())
        have = {d["kind"] for d in decls}
        out = decls + [d for d in native if d["kind"] not in have]
        # Kinds plugin components serve (WASM, library, process).
        if hasattr(weave_rs, "plugin_kinds"):
            have = {d["kind"] for d in out}
            for kind, text in weave_rs.plugin_kinds():
                if kind not in have:
                    out.append(json.loads(text))
        return out

    def controls(self, kind: str, facts: Dict[str, Any]) -> Optional[List[Dict[str, Any]]]:
        """A dynamic node's control rows for *facts* (``node.describe``)."""
        from weave.spec.declaration import current_controls
        defn = self.document._definitions.get(kind)
        return current_controls(defn, facts) if defn is not None else None

    def value_json(self, value: Any) -> Any:
        return to_json(value)

    def group_spec(self, uid: str, members: List[str], title: Optional[str]) -> Dict[str, Any]:
        return self.document.layout_group(members, title, uid=uid)


def serve(document: Any, host: Any = None, *, plugins: Any = None, plugin_roots: Optional[Sequence[str]] = None,
          drafts: Optional[bool] = None) -> Any:
    """A ``weave_rs.ControlServer`` over *document* (a ``RustDocument``).
    *plugins* (a :class:`weave.plugin.PluginHost`) serves the draft's
    plugin methods; *drafts* serves the draft (``None``:
    ``WEAVE_CONTRACT_DRAFTS``)."""
    import weave_rs
    if host is None:
        host = DocumentHost(document, plugins, plugin_roots)
    try:
        return weave_rs.ControlServer(document._doc, host, drafts)
    except TypeError:  # a weave_rs before 1.1-draft
        return weave_rs.ControlServer(document._doc, host)


def _raise(exc: Exception) -> None:
    args = getattr(exc, "args", ())
    if len(args) == 2 and isinstance(args[0], int):
        raise ControlError(args[0], str(args[1]), getattr(exc, "data", None)) from None
    raise exc


class OwnerThread:
    """Calls from any thread, run on the thread that owns the server.

    A plugin host is bound to the thread that made it (``weave_rs.PluginHost``
    is unsendable), and a canvas to the GUI thread. :meth:`call` on the
    owner thread runs at once. Once the owner pumps -- a canvas does on its
    timer from the start, a headless owner by calling :meth:`pump` in its
    loop -- a call on another thread is queued and waits for the next pump.
    Until then it runs directly on the calling thread, as before (fine for
    a document without a plugin host). A queued call nobody pumps within
    *timeout* seconds fails (``ControlError.UNSUPPORTED``) rather than hang."""

    #: How long a call from another thread waits for the owner (seconds).
    timeout: float = 300.0

    def _init_owner(self) -> None:
        import queue
        self._owner = threading.get_ident()
        self._inbox: "queue.SimpleQueue" = queue.SimpleQueue()
        #: Whether the owner pumps: calls from other threads queue only then.
        self.pumping = False

    def _direct(self, method: str, params: Dict[str, Any]) -> Any:
        import weave_rs
        try:
            return self.server.call(method, params)
        except weave_rs.ControlError as exc:
            _raise(exc)

    def call(self, method: str, **params: Any) -> Any:
        if threading.get_ident() == self._owner or not self.pumping:
            return self._direct(method, params)
        from concurrent.futures import Future, TimeoutError as Timeout
        done: Future = Future()
        self._inbox.put((method, params, done))
        try:
            return done.result(self.timeout)
        except Timeout:
            if done.cancel():
                raise ControlError(ControlError.UNSUPPORTED,
                                   f"{method}: called from another thread, and the thread that owns this Weave "
                                   f"did not pump() within {self.timeout:g} s") from None
            return done.result()  # started at the last moment: let it finish

    def pump(self, wait: Optional[float] = None) -> int:
        """Run the calls other threads queued (on the owner thread). With
        *wait*, wait up to that long for the first. Returns how many ran."""
        import queue
        if threading.get_ident() != self._owner:
            raise ControlError(ControlError.UNSUPPORTED, "pump() runs on the thread that owns this Weave")
        self.pumping = True
        n = 0
        while True:
            try:
                method, params, done = self._inbox.get(timeout=wait) if (wait and n == 0) else \
                    self._inbox.get_nowait()
            except queue.Empty:
                return n
            if not done.set_running_or_notify_cancel():
                continue
            try:
                done.set_result(self._direct(method, params))
            except BaseException as exc:  # noqa: BLE001 -- the caller's to see
                done.set_exception(exc)
            n += 1


class LocalControl(OwnerThread):
    """The control API in this process: ``call(method, **params)``, from
    the thread that made it or, while that thread pumps, from any other
    (:class:`OwnerThread`)."""

    def __init__(self, document: Any, host: Any = None, **options: Any) -> None:
        self.document = document
        self.server = serve(document, host, **options)
        self._init_owner()


# ── a client over a stream ───────────────────────────────────────────────

class ControlClient:
    """A JSON-RPC client of ``weave-control`` over a line stream.

    ``call(method, **params)`` sends one request and waits for its reply;
    ``weave.events`` notifications that arrive meanwhile are kept in
    :attr:`events`. The client checks the server's contract and revision
    when it opens.
    """

    def __init__(self, reader: Any, writer: Any, process: Optional[subprocess.Popen] = None,
                 handshake: bool = True, revision: str = REVISION) -> None:
        self._reader, self._writer, self.process = reader, writer, process
        self._next = 0
        self._lock = threading.Lock()
        self.events: List[Dict[str, Any]] = []
        self.server_info: Dict[str, Any] = {}
        if handshake:
            self.server_info = self.call("weave.handshake", client="weave.control", revision=revision)

    @classmethod
    def spawn(cls, modules: Iterable[str] = (), *, bundled: bool = False, session: Optional[str] = None,
              python: str = sys.executable, env: Optional[Dict[str, str]] = None,
              cwd: Optional[str] = None, plugins: Optional[Iterable[str]] = None, project: Optional[str] = None,
              grant_new: bool = False, drafts: bool = False) -> "ControlClient":
        """Run a headless Weave as a child process and talk to it over its
        standard input and output. *modules* are imported there and their
        definitions registered; *bundled* loads Weave's own suites.
        *plugins* are plugin roots it serves through the draft's
        ``plugins.*`` methods (with *drafts*, which names ``1.1-draft`` in
        the handshake); *grant_new* says yes to capabilities the *project*
        has not granted."""
        cmd = [python, "-m", "weave.control", "serve"]
        for module in modules:
            cmd += ["--load", module]
        if bundled:
            cmd.append("--bundled")
        if session:
            cmd += ["--session", session]
        for root in plugins or ():
            cmd += ["--plugins", str(root)]
        if project:
            cmd += ["--project", str(project)]
        if grant_new:
            cmd.append("--grant-new")
        if drafts:
            cmd.append("--drafts")
        child_env = dict(os.environ if env is None else env)
        child_env.setdefault("QT_QPA_PLATFORM", "offscreen")
        process = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
                                   bufsize=1, env=child_env, cwd=cwd)
        return cls(process.stdout, process.stdin, process, revision=DRAFT_REVISION if drafts else REVISION)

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
