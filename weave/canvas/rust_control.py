# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

A canvas serving the control API (``weave-control 1.0``, manifest P3).

The API is Rust (``weave_rs.ControlServer``); it reads and edits the
canvas's document and engine -- the history the canvas's undo manager
holds (``WEAVE_RUST_UNDO=1``, a canvas engine). What the canvas must do
itself the :class:`CanvasHost` hooks do, on the Qt thread:

* ``begin`` -- before each request, the widgets' values, the ports and the
  layout go into the engine and the document, so a client reads what
  the scene shows;
* ``edit`` -- a client's ops go through the undo manager
  (:meth:`RustUndoManager.apply_ops`): the scene follows each one and the
  edit is one undo step, undone by Ctrl+Z like the user's own;
* ``undo`` / ``redo`` -- the undo manager's;
* ``evaluate`` / ``request`` -- the canvas nodes' own evaluation, as a
  click or a downstream pull runs it;
* ``kinds`` -- every registered node class's declaration;
* ``save`` / ``load`` -- the canvas's session text (document sessions),
  a load through the file commands when the canvas has them;
* ``take_events`` -- what the canvas engine reported (its listener).

:func:`serve_canvas` makes the server and polls it from a ``QTimer``:
requests arrive on transport threads and run on the GUI thread between
events. A GPUI front end serves the same API without any of this -- the
canvas host is the Qt shell's alone.
"""
from __future__ import annotations

import json
import os
import tempfile
from typing import Any, Dict, Iterable, List, Optional

from weave.control import ControlError, OwnerThread, PluginHooks, to_json
from weave.logger import get_logger

log = get_logger("RustControl")

__all__ = ["CanvasControl", "CanvasHost", "serve_canvas", "serve_with_plugins", "served_control",
           "ask_in_dialog", "available"]


def available(canvas: Any) -> bool:
    """Whether *canvas* can serve the control API: a canvas engine and a
    document history (``WEAVE_RUST_CANVAS=1``, ``WEAVE_RUST_UNDO=1``)."""
    manager = getattr(canvas, "undo_manager", None)
    history = getattr(manager, "_h", None)
    return (getattr(canvas, "canvas_engine", None) is not None and history is not None
            and getattr(history, "on_document", False) and hasattr(manager, "apply_ops"))


class CanvasHost(PluginHooks):
    """The hooks a canvas lends ``weave_rs.ControlServer``. With *plugins*
    (a :class:`weave.plugin.PluginHost`) it serves ``weave-control
    1.1-draft``'s ``plugins.*`` methods, and the sets it loads bind the
    canvas's ghosts."""

    def __init__(self, canvas: Any, *, file_ops: Any = None, view: Any = None,
                 event_limit: int = 10_000, plugins: Any = None,
                 plugin_roots: Optional[Iterable[str]] = None) -> None:
        if not available(canvas):
            raise ControlError(ControlError.UNSUPPORTED,
                               "the canvas has no document history (WEAVE_RUST_CANVAS=1 WEAVE_RUST_UNDO=1)")
        self.canvas = canvas
        self.manager = canvas.undo_manager
        self.history = self.manager._h
        self.canvas_engine = canvas.canvas_engine
        self.file_ops = file_ops
        self.view = view
        self._events = self.canvas_engine.listen(event_limit)
        self._seen_revision: Optional[int] = None
        self.plugins = plugins
        self.plugin_roots = [str(r) for r in plugin_roots] if plugin_roots is not None else None
        if plugins is not None:
            plugins.attach(canvas)

    # -- the server's target ---------------------------------------------

    @property
    def target(self) -> Any:
        """What the server reads and edits: the document history."""
        return self.history

    # -- hooks -------------------------------------------------------------

    def now(self) -> int:
        return self.manager._now()

    def begin(self) -> None:
        """The scene into the engine and the document, quietly."""
        self.manager._drain()
        self.manager.sync_engine()
        for node in self.canvas_engine.nodes():
            state = getattr(node, "_engine_state", None)
            if state is None:
                continue
            pos = node.pos()
            size = tuple(float(v) for v in node.saved_size()) if hasattr(node, "saved_size") else None
            try:
                self.history.set_meta_quiet(state.uid, (pos.x(), pos.y()), size,
                                            bool(getattr(node, "is_minimized", False)))
            except Exception as exc:  # noqa: BLE001 - layout is cosmetic
                log.debug(f"control: layout of {state.uid[:8]} not synced ({exc})")

    def edit(self, label: str, ops: List[Any], kind: Iterable[Any]) -> None:
        try:
            self.manager.apply_ops(label, list(ops), tuple(kind))
        except LookupError as exc:
            raise ControlError(ControlError.REFUSED, str(exc)) from None

    def undo(self) -> bool:
        return bool(self.manager.undo())

    def redo(self) -> bool:
        return bool(self.manager.redo())

    def _node(self, uid: str) -> Any:
        node = self.canvas_engine.node_of(uid)
        if node is None:
            raise ControlError(ControlError.NODE, f"no canvas node {uid}")
        return node

    def evaluate(self, roots: Optional[List[str]], parallel: bool) -> None:
        """Evaluate *roots* (or every dirty node) as the canvas does: a
        node pulls its upstream first."""
        if roots is None:
            nodes = [n for n in self.canvas_engine.nodes() if getattr(n, "_is_dirty", False)]
        else:
            nodes = [self._node(uid) for uid in roots]
        for node in nodes:
            if hasattr(node, "evaluate"):
                node.evaluate()
        self.settle()

    def request(self, uid: str, port: str, evaluate: bool) -> Any:
        node = self._node(uid)
        if not any(p.name == port for p in getattr(node, "outputs", ())):
            raise ControlError(ControlError.NODE, f"{uid} has no output {port!r}")
        value = node.request_data(port) if evaluate else node._get_cached_value(port)
        self.settle()
        return value

    def kinds(self) -> List[Dict[str, Any]]:
        from weave.spec.declaration import registered_declarations
        return registered_declarations(self.manager._get_registry_map())

    def controls(self, kind: str, facts: Dict[str, Any]) -> Optional[List[Dict[str, Any]]]:
        """A dynamic node's control rows for *facts* (``node.describe``)."""
        from weave.spec.declaration import current_controls
        cls = self.manager._get_registry_map().get(kind)
        return current_controls(cls, facts) if cls is not None else None

    def value_json(self, value: Any) -> Any:
        return to_json(value)

    def group_spec(self, uid: str, members: List[str], title: Optional[str]) -> Dict[str, Any]:
        from weave.group.ops import _spec_for
        spec = _spec_for([self._node(m) for m in members])
        spec.uuid = uid
        if title:
            spec.title = title
        return spec.to_dict()

    def settle(self) -> None:
        self.manager._drain()
        self.canvas_engine.pump()

    def reconcile(self) -> Dict[str, Any]:
        """Bind the canvas's ghosts whose classes are registered now, as a
        plugin load does (``weave.canvas.rehydrate``). ``bound`` and
        ``missing`` name the ghosts' classes."""
        from weave.canvas.rehydrate import rehydrate_placeholders
        from weave.registry import NODE_REGISTRY
        report = rehydrate_placeholders(self.canvas, NODE_REGISTRY)
        self.settle()
        return {"bound": list(report.revived), "missing": list(report.still_missing),
                "failed": [f"{k}: {v}" for k, v in sorted(report.failed.items())]}

    def take_events(self) -> List[Dict[str, Any]]:
        self.canvas_engine.pump()
        out = [{"kind": kind, "uid": uid, "detail": detail} for kind, uid, detail in self._events]
        self._events.clear()
        h = self.history
        if h.revision != self._seen_revision:
            self._seen_revision = h.revision
            out.append({"kind": "history", "revision": h.revision, "dirty": bool(h.is_dirty)})
        return out

    def _serializer(self) -> Any:
        from weave.canvas.serializer import GraphSerializer
        return GraphSerializer(self.manager._get_registry_map())

    def save(self, sections: Any) -> str:
        from weave.canvas import document_session
        if not document_session.can_save(self.canvas):
            raise ControlError(ControlError.UNSUPPORTED,
                               "the engine does not hold every node this canvas saves")
        text = document_session.save(self._serializer(), self.canvas, self.view)
        if sections:
            # A client's own sections ride along (top-level keys, as a
            # headless save keeps them); the canvas's own come first.
            parsed = json.loads(text)
            for key, value in dict(sections).items():
                parsed.setdefault(key, value)
            text = json.dumps(parsed, indent=2)
        return text

    def load(self, text: str) -> Dict[str, Any]:
        """Replace the canvas's graph with the session *text*, as File →
        Open does (through the file commands, which clear the canvas)."""
        if self.file_ops is None:
            raise ControlError(ControlError.UNSUPPORTED, "this canvas loads through its file commands")
        fd, path = tempfile.mkstemp(suffix=".json", prefix="weave-control-")
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as fh:
                fh.write(text)
            self.file_ops.load_file(path, quiet=True)
        finally:
            try:
                os.unlink(path)
            except OSError:
                pass
        self.file_ops.current_filepath = None
        report = getattr(self.file_ops, "_load_report", None)
        loaded = getattr(report, "document", None) or {}
        nodes = [{"uid": n.get("uid"), "kind": n.get("class"), "placeholder": n.get("placeholder", False)}
                 for n in loaded.get("nodes", ())]
        return {"nodes": nodes, "dropped_wires": list(loaded.get("dropped_wires", ())),
                "groups": list(loaded.get("groups", ()))}


class CanvasControl(OwnerThread):
    """A canvas's control server, polled from a ``QTimer`` on the GUI
    thread. :meth:`call` works from any thread: a call from another (an
    agent's tool on a worker) runs on the GUI thread at the next tick.

    While it serves, the canvas names it as ``control_server``, so a node
    on the canvas finds the API its own Weave serves (:func:`served_control`)."""

    def __init__(self, canvas: Any, *, interval_ms: int = 15, drafts: Optional[bool] = None,
                 **host_options: Any) -> None:
        import weave_rs
        from PySide6.QtCore import QTimer
        self.host = CanvasHost(canvas, **host_options)
        self.server = weave_rs.ControlServer(self.host.target, self.host, drafts)
        self._init_owner()
        self.pumping = True  # the timer pumps
        self._timer = QTimer()
        self._timer.setInterval(interval_ms)
        self._timer.timeout.connect(self._tick)
        self._timer.start()
        canvas.control_server = self

    def _tick(self) -> None:
        try:
            self.server.poll()
        except Exception as exc:  # noqa: BLE001 - a bad request must not stop serving
            log.error(f"control: poll failed ({exc})")
        self.pump()

    def listen_tcp(self, addr: str = "127.0.0.1:0", mcp: bool = False) -> tuple:
        """Serve on TCP; returns the ``(host, port)`` bound."""
        return tuple(self.server.listen_tcp(addr, mcp))

    def close(self) -> None:
        self._timer.stop()
        if getattr(self.host.canvas, "control_server", None) is self:
            self.host.canvas.control_server = None


def serve_canvas(canvas: Any, **options: Any) -> CanvasControl:
    """Serve the control API from *canvas* (see :class:`CanvasControl`)."""
    return CanvasControl(canvas, **options)


def served_control(item: Any) -> Optional[CanvasControl]:
    """The control server of the canvas *item* is on (or *item* itself is),
    or ``None`` when that canvas serves none."""
    try:
        canvas = item.scene() if hasattr(item, "scene") else item
    except RuntimeError:      # the item's C++ side is gone
        return None
    return getattr(canvas, "control_server", None)


def ask_in_dialog(window: Any = None) -> Any:
    """A plugin-host asker that puts what a set asks for to the person, in
    a dialog over *window*."""
    def ask(_set: Dict[str, Any], lines: List[str]) -> bool:
        from PySide6.QtWidgets import QMessageBox
        answer = QMessageBox.question(
            window, "Plugin capabilities",
            "Grant this plugin set what it asks for?\n\n" + "\n".join(lines))
        return answer == QMessageBox.StandardButton.Yes
    return ask


def serve_with_plugins(canvas: Any, *, project: Any, view: Any = None, window: Any = None,
                       **options: Any) -> tuple:
    """Serve *canvas*'s control API, ``plugins.*`` included, over a new
    :class:`weave.plugin.PluginHost` whose grants *project* keeps and
    whose new capabilities are asked in a dialog; the host's changed
    builds reload while the canvas is open. A Silk agent on the canvas
    loads into it (:func:`served_control`). Returns ``(control, watcher)``,
    both to be kept alive."""
    from pathlib import Path
    from weave.canvas.plugin_watch import watch_plugins
    from weave.plugin import PluginHost
    project = Path(project)
    project.mkdir(parents=True, exist_ok=True)
    plugins = PluginHost(project=project, ask=ask_in_dialog(window))
    control = serve_canvas(canvas, view=view, drafts=True, plugins=plugins, **options)
    return control, watch_plugins(canvas, plugins)
