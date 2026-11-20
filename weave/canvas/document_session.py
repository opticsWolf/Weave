# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Sessions saved from and restored into the engine document (C1, R8).

On a canvas on the engine (``WEAVE_RUST_CANVAS=1 WEAVE_RUST_UNDO=1``) a
session is the document's own file, ``weave-document-1``
(``weave_core::document::persist``), written in the layout of the canvas
graph file -- so every reader of those files, older Weave builds included,
reads it -- with what the document holds beside it:

* each node entry is the canvas record ``GraphSerializer`` writes (class,
  version, ``get_state()``), plus a ``"document"`` part: uid, class, title,
  state, layout and header colour, ports and parameters;
* the wires are the canvas ``connections``, sorted;
* ``groups`` are the document's (C2): every group the canvas shows, as its
  ``GroupSpec``, under the key the canvas has always used;
* ``meta``, ``canvas``, ``panels`` and ``view`` are the canvas's sections,
  at the top level as before; there is no timestamp.

* **Saving.** Each node's record, layout, colour and title are put where
  the document reads them (the node's kernel, the document's layout), and
  the document writes the file. Saving a session just loaded gives the
  same bytes.
* **Loading.** The document builds the engine nodes first, as undo of a
  delete does (R5d-6); a class this session cannot build becomes a
  placeholder that keeps its entry. Then the canvas loader builds the Qt
  nodes from the records -- migrations, ghosts and the load report as
  ever -- and each binds to its engine node by uid.
* **Any flags.** :func:`to_graph` gives the canvas graph of a document
  file (a node with no canvas record -- a file another front end wrote --
  gets one from its document part), so a canvas without the engine opens
  it too.
"""
from __future__ import annotations

import json
from typing import Any, Dict, List, Optional

from weave.logger import get_logger

log = get_logger("DocumentSession")

__all__ = ["FORMAT", "is_document", "to_graph", "document_history", "can_save", "save", "load"]

#: The document's session format (``weave_core::document::persist::FORMAT``).
FORMAT = "weave-document-1"


def is_document(parsed: Any) -> bool:
    return isinstance(parsed, dict) and parsed.get("format") == FORMAT


def _record_of(entry: Dict[str, Any]) -> Dict[str, Any]:
    """The canvas record of a document node: the one the canvas saved, or
    one built from the document part (a session another front end wrote,
    with no canvas record)."""
    doc = entry.get("document") or {}
    if doc.get("recorded", True) and "state" in entry:
        return entry
    meta = doc.get("meta") or {}
    state: Dict[str, Any] = {
        "title": doc.get("title", ""),
        "pos": list(meta.get("pos") or (0.0, 0.0)),
        "widget_data": dict(doc.get("params") or {}),
        "inputs": [{"name": n, "datatype": t} for n, t in doc.get("inputs") or ()],
        "outputs": [{"name": n, "datatype": t} for n, t in doc.get("outputs") or ()],
    }
    if doc.get("state") and doc.get("state") != "NORMAL":
        state["state"] = doc["state"]
    return {"id": doc.get("uid") or entry.get("id"), "class": doc.get("class") or entry.get("class"),
            "state": state}


def to_graph(parsed: Dict[str, Any]) -> Dict[str, Any]:
    """A document session as the canvas graph (``GraphSerializer``): the
    file already is one, but for nodes with no canvas record."""
    graph = dict(parsed)
    graph["nodes"] = [_record_of(n) for n in parsed.get("nodes") or []]
    graph.setdefault("connections", [])
    graph.setdefault("groups", [])
    return graph


def document_history(canvas: Any) -> Optional[Any]:
    """The canvas's undo history when it is the engine document's."""
    if canvas is None or getattr(canvas, "canvas_engine", None) is None:
        return None
    history = getattr(getattr(canvas, "undo_manager", None), "_h", None)
    try:
        if history is not None and history.on_document and hasattr(history, "save_session"):
            return history
    except Exception:  # noqa: BLE001 - a plain history has no document
        pass
    return None


def _saved_nodes(canvas: Any) -> List[Any]:
    from weave.group.node import is_group_node
    from weave.node.core import Node
    return [item for item in canvas.items()
            if isinstance(item, Node) and hasattr(item, "get_state") and not is_group_node(item)]


def can_save(canvas: Any) -> bool:
    """Whether the document can save this canvas: its history is the
    document's and the engine holds every node the canvas saves."""
    if document_history(canvas) is None:
        return False
    engine = canvas.canvas_engine.engine
    for node in _saved_nodes(canvas):
        state = getattr(node, "_engine_state", None)
        if state is None or state.engine is not engine:
            return False
    return True


def _live_color(node: Any) -> Optional[int]:
    index = getattr(node, "_header_color_index", None)
    return index if isinstance(index, int) else None


def save(serializer: Any, canvas: Any, view: Any = None) -> str:
    """The canvas as the document's session text (:func:`can_save` first)."""
    history = document_history(canvas)
    engine = canvas.canvas_engine.engine
    for node in _saved_nodes(canvas):
        state = node._engine_state
        link = getattr(node, "_engine_link", None)
        if link is not None:
            try:
                link._sync_params(node)     # widget values written since the last gather
            except Exception as exc:  # noqa: BLE001 - the record carries them anyway
                log.debug("save: syncing parameters of %s failed (%s)", state.uid, exc)
        kernel = getattr(state, "kernel", None)
        if kernel is not None:
            kernel.cached_state = serializer._serialize_node(node)
        structure = getattr(node, "_structure", None)
        if structure is not None and structure.dynamic:
            # A dynamic node's facts (R6): a headless host rebuilds its shape
            # from them; the canvas reshapes its own widgets.
            engine.set_facts_quiet(state.id, dict(structure.facts))
        pos = node.pos()
        size = None
        if hasattr(node, "saved_size"):
            size = tuple(float(v) for v in node.saved_size())
        history.set_meta_quiet(state.uid, (pos.x(), pos.y()), size,
                               bool(getattr(node, "is_minimized", False)))
        history.set_color_quiet(state.uid, _live_color(node))
        if getattr(node, "is_ghost", False):
            continue    # a ghost's title is marked; the engine keeps the saved one
        try:
            engine.set_title(state.id, node._get_title_text())
        except Exception:  # noqa: BLE001 - a title is cosmetic
            pass
    from weave.group.ops import groups_on
    # The groups are the document's (C2): told what each looks like now
    # (moved, resized, relabelled), and every group the canvas shows,
    # recorded or not (one an older file brought in).
    history.set_groups_quiet([g.current_spec().to_dict() for g in groups_on(canvas)])
    # The canvas file's own sections; no timestamp, so a session saved
    # again is the same bytes.
    sections: Dict[str, Any] = {"meta": {"version": serializer.FORMAT_VERSION},
                                "canvas": serializer._serialize_canvas(canvas)}
    if view is not None:
        sections["view"] = serializer._serialize_view(view)
    panels = serializer._serialize_panels(canvas)
    if panels is not None:
        sections["panels"] = panels
    return history.save_session(json.dumps(sections))


def load(serializer: Any, text: str, parsed: Dict[str, Any], canvas: Any, view: Any,
         report: Any) -> Any:
    """Restore a document session into *canvas*; returns the load report."""
    history = document_history(canvas)
    loaded = None
    if history is not None:
        try:
            loaded = history.load_session(text)
        except Exception as exc:  # noqa: BLE001 - the canvas loader can still open it
            log.warning(f"The document could not load the session ({exc}); "
                        "opening it through the canvas loader alone")
        else:
            canvas.canvas_engine.discard_events()
    serializer._deserialize_parsed(to_graph(parsed), canvas, view, report)
    if loaded is not None:
        _drop_unbound(canvas, loaded)
        for line in loaded["dropped_wires"]:
            log.warning(f"Session wire not restored in the engine: {line}")
        for line in loaded.get("dropped_groups", ()):
            log.warning(f"Session group not restored in the document: {line}")
        report.document = loaded
    return report


def _drop_unbound(canvas: Any, loaded: Dict[str, Any]) -> None:
    """Engine nodes the document made that no canvas node bound to (a
    record the canvas could not build at all): removed, so the engine
    holds exactly what the canvas shows."""
    canvas_engine = canvas.canvas_engine
    engine = canvas_engine.engine
    for node in loaded["nodes"]:
        uid = node["uid"]
        if canvas_engine.node_of(uid) is not None:
            continue
        eid = engine.find_uid(uid)
        if eid is not None:
            log.warning(f"Session node {uid[:8]} ({node['class']}) has no canvas node; "
                        "left out of the session")
            try:
                engine.remove_node(eid)
            except Exception as exc:  # noqa: BLE001
                log.warning(f"Removing engine node {uid[:8]} failed: {exc}")
