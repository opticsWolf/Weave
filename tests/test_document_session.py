# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Sessions saved from and restored into the engine document (C1, R8).

On a canvas on the engine (``WEAVE_RUST_CANVAS=1 WEAVE_RUST_UNDO=1``) a
session is the document's file (``weave-document-1``): saving a loaded
session gives the same bytes, a class this session lacks comes back as a
placeholder that writes its entry back unchanged, and a canvas without the
engine opens the file too. Header colours are document ops (R5d-7), and
autosave writes each state of the history once.
"""
from __future__ import annotations

import json
import os
import time

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from weave.canvas import document_session  # noqa: E402


@pytest.fixture(scope="module")
def qapp():
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


def _pump(seconds=0.4):
    from PySide6.QtCore import QCoreApplication
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        QCoreApplication.processEvents()
        time.sleep(0.005)


def _until(cond, timeout=5.0):
    from PySide6.QtCore import QCoreApplication
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        QCoreApplication.processEvents()
        if cond():
            return True
        time.sleep(0.005)
    return cond()


@pytest.fixture
def engine_flags(qapp, monkeypatch):
    monkeypatch.setenv("WEAVE_RUST_UNDO", "1")
    monkeypatch.setenv("WEAVE_RUST_CANVAS", "1")
    from weave.canvas import rust_canvas
    if not rust_canvas.available():
        pytest.skip("weave_rs is not built")
    import weave_rs
    if not hasattr(weave_rs.History, "save_session"):
        pytest.skip("weave_rs without sessions")


_canvases: list = []


@pytest.fixture(autouse=True)
def _clear_canvases():
    yield
    while _canvases:
        canvas = _canvases.pop()
        manager = getattr(canvas, "undo_manager", None)
        if manager is not None:
            manager.clear()


def _canvas():
    from weave.canvas.core import Canvas
    canvas = Canvas()
    _canvases.append(canvas)
    return canvas


def _serializer(canvas):
    from weave.canvas.serializer import GraphSerializer
    return GraphSerializer(canvas.undo_manager._get_registry_map())


def _arith():
    from weave.library.python_math import PythonArithmeticNode
    from weave.spec.registration import canvas_class
    return canvas_class(PythonArithmeticNode)()


def _port(node, name, output):
    return next(p for p in (node.outputs if output else node.inputs) if p.name == name)


def _session(canvas, grouped=False):
    """Three arithmetic nodes in a chain, an edited value, a header colour
    and, with *grouped*, the first two in a group."""
    from weave.node.port_utils import ConnectionFactory
    a, b, c = _arith(), _arith(), _arith()
    for node, pos in ((a, (0, 0)), (b, (300, 40)), (c, (600, 40))):
        canvas.add_node(node, pos)
    assert ConnectionFactory.create(canvas, _port(a, "result", True), _port(b, "A", False))
    assert ConnectionFactory.create(canvas, _port(b, "result", True), _port(c, "A", False))
    a._widget_core.apply_port_value("B", 5.0, user_edit=True)
    b.set_header_color_by_index(2)
    _pump()
    if grouped:
        from weave.group.ops import group_nodes
        group_nodes(canvas, [a, b])
        _pump()
    return a, b, c


def _reload(text):
    canvas = _canvas()
    report = _serializer(canvas).deserialize(text, canvas)
    _pump()
    return canvas, report


# ── the format and byte stability ───────────────────────────────────────

def test_a_session_saves_and_restores_from_the_document_byte_stable(engine_flags):
    canvas = _canvas()
    a, b, c = _session(canvas, grouped=True)
    first = _serializer(canvas).serialize(canvas)
    data = json.loads(first)
    assert data["format"] == document_session.FORMAT
    assert [n["document"]["uid"] for n in data["nodes"]] == [a.unique_id, b.unique_id, c.unique_id], \
        "engine order: the order the nodes were made"
    # The canvas graph layout: every reader of canvas files reads it.
    assert len(data["connections"]) == 2 and len(data["groups"]) == 1
    entry = data["nodes"][1]
    assert entry["class"] == "PythonArithmeticNode" and "widget_data" in entry["state"]
    assert entry["document"]["meta"]["color"] == 2
    assert data["nodes"][0]["document"]["params"]["B"] == 5.0
    assert "exported_at" not in data["meta"], "no timestamp: a resave is the same bytes"

    loaded, report = _reload(first)
    assert report.document is not None and report.document["dropped_wires"] == []
    assert not any(n["placeholder"] for n in report.document["nodes"])
    second = _serializer(loaded).serialize(loaded)
    assert first == second, "save, load, save: the same bytes"


def test_loaded_nodes_bind_to_the_engine_nodes_the_document_made(engine_flags):
    canvas = _canvas()
    _session(canvas)
    text = _serializer(canvas).serialize(canvas)
    loaded, _report = _reload(text)
    engine = loaded.canvas_engine
    assert len(engine.engine.node_ids()) == 3, "no second engine node per canvas node"
    assert engine.linked == 3
    from weave.group.node import is_group_node
    from weave.node.core import Node
    nodes = [i for i in loaded.items() if isinstance(i, Node) and not is_group_node(i)]
    last = next(n for n in nodes if n.pos().x() == 600)
    assert _until(lambda: last.request_data("result") is not None)
    manager = loaded.undo_manager
    assert not manager.can_undo and not manager.is_dirty, "a loaded session starts clean"


def _open_into(canvas, text):
    """File > Open on a canvas that already holds a session, as FileOps
    does it: clear the canvas, then load."""
    canvas._node_manager.clear_all()
    report = _serializer(canvas).deserialize(text, canvas)
    _pump()
    return report


def _uids(text):
    return [n["document"]["uid"] for n in json.loads(text)["nodes"]]


def test_opening_over_a_session_does_not_keep_its_engine_nodes(engine_flags):
    canvas = _canvas()
    _session(canvas)
    text = _serializer(canvas).serialize(canvas)
    for _ in range(2):
        _open_into(canvas, text)
        assert len(canvas.canvas_engine.engine.node_ids()) == 3, \
            "the cleared nodes left the engine too"
        resaved = _serializer(canvas).serialize(canvas)
        assert len(_uids(resaved)) == 3 and len(set(_uids(resaved))) == 3, \
            "a save after the open writes each node once"
        assert resaved == text
        text = resaved


def test_a_resized_node_keeps_its_size_through_save_and_open(engine_flags):
    canvas = _canvas()
    a, b, _c = _session(canvas)
    fit = (b._width, b._total_height)
    a.apply_resize(fit[0] + 150, fit[1] + 120)
    sized = (a._width, a._total_height)
    text = _serializer(canvas).serialize(canvas)
    loaded, _report = _reload(text)
    from weave.group.node import is_group_node
    from weave.node.core import Node
    nodes = {n.unique_id: n for n in loaded.items()
             if isinstance(n, Node) and not is_group_node(n)}
    assert (nodes[a.unique_id]._width, nodes[a.unique_id]._total_height) == sized, \
        "the fits a load sets off keep the size the user gave it"
    assert (nodes[b.unique_id]._width, nodes[b.unique_id]._total_height) == fit
    assert nodes[b.unique_id]._user_height is None, "a fitted node still fits its content"


def test_a_resize_back_to_the_content_fits_again(engine_flags):
    canvas = _canvas()
    a, _b, _c = _session(canvas)
    a.apply_resize(a._width, a._total_height + 100)
    assert a._user_height == a._total_height
    a.apply_resize(a._width, 0)
    assert a._user_height is None, "sized down to the content: it fits again"


def test_a_missing_class_is_a_placeholder_written_back_unchanged(engine_flags):
    canvas = _canvas()
    _session(canvas)
    data = json.loads(_serializer(canvas).serialize(canvas))
    data["nodes"][2]["class"] = data["nodes"][2]["document"]["class"] = "NoSuchPluginNode"
    text = json.dumps(data, indent=2) + "\n"
    loaded, report = _reload(text)
    assert [n["placeholder"] for n in report.document["nodes"]] == [False, False, True]
    assert report.counts.get("missing") == 1, "the canvas shows it as a ghost"
    assert report.document["dropped_wires"] == [], "the saved ports keep its wire"
    assert _serializer(loaded).serialize(loaded) == text, "written back unchanged"


def test_a_native_node_with_no_canvas_class_is_written_back_unchanged(engine_flags):
    """A native kind (``weave.core.constant``) the canvas has no class for:
    the document builds it, the canvas shows it as a ghost, and the ghost
    leaves the node alone -- its value, title, state and ports save back
    as they were loaded, not as the ghost shows them."""
    from weave.engine.rust_document import RustDocument
    from weave.library.python_math import PythonArithmeticNode
    doc = RustDocument()
    const = doc.add("weave.core.constant", pos=(0, 0))
    doc.set_param(const, "value", 2.0)
    arith = doc.add(PythonArithmeticNode, pos=(300, 0))
    doc.connect(const, "out", arith, "A")
    doc.settle()
    text = doc.save()
    canvas, report = _reload(text)
    assert [n["placeholder"] for n in report.document["nodes"]] == [False, False], "the document built it"
    assert report.counts.get("missing") == 1, "the canvas shows it as a ghost"
    saved = json.loads(_serializer(canvas).serialize(canvas))

    def part(data, uid):
        entry = next(n for n in data["nodes"] if n["id"] == uid)["document"]
        return {k: entry[k] for k in ("class", "title", "state", "inputs", "outputs", "params")}
    assert part(saved, const) == part(json.loads(text), const)
    assert saved["connections"] == json.loads(text)["connections"]


def test_a_canvas_without_the_engine_opens_a_document_session(engine_flags, monkeypatch):
    canvas = _canvas()
    _session(canvas, grouped=True)
    text = _serializer(canvas).serialize(canvas)
    monkeypatch.setenv("WEAVE_RUST_CANVAS", "0")
    monkeypatch.setenv("WEAVE_RUST_UNDO", "0")
    plain, report = _reload(text)
    assert getattr(plain, "canvas_engine", None) is None
    assert report.document is None and report.counts == {"exact": 3}
    from weave.group.ops import groups_on
    assert len(list(groups_on(plain))) == 1
    saved = json.loads(_serializer(plain).serialize(plain))
    assert "format" not in saved and len(saved["connections"]) == 2, "saved back as a canvas graph"


def test_a_node_the_engine_does_not_hold_keeps_the_canvas_format(engine_flags):
    canvas = _canvas()
    a, _b, _c = _session(canvas)
    held = a._engine_state
    a._engine_state = None
    try:
        assert not document_session.can_save(canvas)
        assert "format" not in json.loads(_serializer(canvas).serialize(canvas))
    finally:
        a._engine_state = held


def test_a_document_file_without_canvas_records_opens_on_a_canvas(engine_flags):
    """A session another front end wrote (no canvas records): the canvas
    builds its nodes from the document's own fields."""
    from weave.engine.rust_document import RustDocument
    from weave.library.python_math import PythonArithmeticNode
    doc = RustDocument()
    first = doc.add(PythonArithmeticNode, pos=(0, 0))
    second = doc.add(PythonArithmeticNode, pos=(300, 0))
    doc.set_param(first, "B", 4.0)
    doc.connect(first, "result", second, "A")
    doc.settle()
    canvas, report = _reload(doc.save())
    assert report.counts == {"exact": 2} and report.document["dropped_wires"] == []
    from weave.node.core import Node
    nodes = {n.unique_id: n for n in canvas.items() if isinstance(n, Node)}
    assert nodes[first]._widget_core.get_port_value("B") == 4.0
    assert any(t.source.node is nodes[first] for t in _port(nodes[second], "A", False).connected_traces)


def test_a_dynamic_node_saves_its_facts_and_opens_headless_in_its_shape(engine_flags):
    """A canvas on the engine tells the document a dynamic node's facts
    (R6): a headless document rebuilds the node's shape from them before
    its values, so the values and wires land; and a headless session's
    dynamic node opens on a canvas in its shape."""
    from weave.engine.rust_document import RustDocument
    from weave.library.multi_output import MultiIntOutputNode
    from weave.library.python_math import PythonArithmeticNode
    from weave.node.port_utils import ConnectionFactory
    from weave.spec.registration import canvas_class
    canvas = _canvas()
    multi, arith = canvas_class(MultiIntOutputNode)(), _arith()
    canvas.add_node(multi, (0, 0))
    canvas.add_node(arith, (300, 0))
    multi._widget_core.apply_port_value("count", 4, user_edit=True)
    _pump()
    multi._widget_core.apply_port_value("internal_int_3", 9, user_edit=True)
    assert ConnectionFactory.create(canvas, _port(multi, "int_3", True), _port(arith, "A", False))
    _pump()
    text = _serializer(canvas).serialize(canvas)
    entry = json.loads(text)["nodes"][0]
    assert entry["document"]["facts"] == {"count": 4}

    doc = RustDocument()
    doc.register(MultiIntOutputNode)
    doc.register(PythonArithmeticNode)
    loaded = doc.load(text)
    assert loaded["dropped_wires"] == []
    assert doc.outputs(multi.unique_id) == ["int_0", "int_1", "int_2", "int_3"]
    assert doc.param(multi.unique_id, "internal_int_3") == 9
    assert doc.request(arith.unique_id, "result") is not None

    doc.set_param(multi.unique_id, "count", 5)
    doc.settle()
    back, report = _reload(doc.save())
    assert report.document["dropped_wires"] == []
    from weave.node.core import Node
    nodes = {n.unique_id: n for n in back.items() if isinstance(n, Node)}
    again = nodes[multi.unique_id]
    assert again.facts == {"count": 5} and len(again.outputs) == 5
    assert again._widget_core.get_port_value("internal_int_3") == 9


# ── header colours as document ops (R5d-7) ─────────────────────────────

def test_a_header_colour_is_a_set_color_change(engine_flags):
    from weave.canvas.undo_commands import NodePropertyCommand
    canvas = _canvas()
    a, _b, _c = _session(canvas)
    manager = canvas.undo_manager
    _until(lambda: not manager.in_macro)
    old = a.get_header_color_index()
    a.set_header_color_by_index(4)
    manager.push(NodePropertyCommand([(a.unique_id, old, 4)], "set_header_color_by_index",
                                     "Change header color"))
    assert _until(lambda: not manager.in_macro)
    _label, pairs = manager._h.entries()[-1]
    assert [op.kind for op in pairs[0][1]] == ["set_color"], "recorded as an op"
    top = manager._undo_stack[-1]
    assert type(top).__name__ == "NodePropertyCommand" and top._native
    assert manager.undo()
    assert a.get_header_color_index() == old, "undo set the colour back on the node"
    assert manager.redo()
    assert a.get_header_color_index() == 4
    saved = json.loads(_serializer(canvas).serialize(canvas))
    assert saved["nodes"][0]["document"]["meta"]["color"] == 4


# ── the dirty flag and autosave on the history ─────────────────────────

def _undo_past_the_save_then_edit(manager, a, c):
    """Edit, save (mark clean), undo, then a different edit: back at the
    saved depth, in a different state. Each edit outlasts the merge window."""
    _pump(0.8)
    start = manager.revision
    a._widget_core.apply_port_value("B", 6.0, user_edit=True)
    assert _until(lambda: not manager.in_macro and manager.revision == start + 1)
    _pump(0.8)
    manager.mark_clean()
    saved = (manager.revision, manager.generation)
    assert manager.undo()
    assert _until(lambda: not manager.in_macro and not manager._restoring
                  and manager.revision == saved[0] - 1)
    _pump(0.2)                      # an edit while an undo settles is not recorded
    c._widget_core.apply_port_value("B", 7.0, user_edit=True)
    assert _until(lambda: not manager.in_macro and manager.revision == saved[0])
    return saved


@pytest.mark.parametrize("on_engine", [True, False])
def test_a_different_edit_after_undoing_past_the_save_is_dirty(qapp, monkeypatch, on_engine):
    monkeypatch.setenv("WEAVE_RUST_UNDO", "1" if on_engine else "0")
    monkeypatch.setenv("WEAVE_RUST_CANVAS", "1" if on_engine else "0")
    canvas = _canvas()
    a, _b, c = _session(canvas)
    manager = canvas.undo_manager
    saved = _undo_past_the_save_then_edit(manager, a, c)
    assert manager.is_dirty, "the saved state was in the redo branch the edit discarded"
    assert manager.generation != saved[1], "the generation names the new state"


def test_autosave_writes_each_state_once(engine_flags, tmp_path, monkeypatch):
    from weave.canvas import session as session_mod
    canvas = _canvas()
    a, _b, _c = _session(canvas)
    autosave = session_mod.SessionAutosave(canvas, commands=None, directory=tmp_path,
                                           idle_ms=10, ceiling_ms=1000)
    writes = []
    monkeypatch.setattr(autosave, "write_now", lambda reason="autosave": writes.append(reason) or tmp_path)
    try:
        a._widget_core.apply_port_value("B", 8.0, user_edit=True)
        assert _until(lambda: len(writes) == 1)
        autosave._write_due()                    # a timer firing again, nothing changed
        assert len(writes) == 1, "this state is already on disk"
        a._widget_core.apply_port_value("B", 9.0, user_edit=True)
        assert _until(lambda: len(writes) == 2)
    finally:
        autosave.stop()
