# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Groups hosted by the document (C2, plan R9).

* **Headless.**  ``RustDocument.group`` lays a group out as the canvas
  would (``weave.group.model.build_spec``); grouping and ungrouping are
  undoable document ops; removing a member dissolves its group in the same
  step; groups save and load with the session, byte-stable.
* **Canvas on the engine** (``WEAVE_RUST_CANVAS=1 WEAVE_RUST_UNDO=1``).
  Grouping, ungrouping and deleting a group are ``AddGroup`` /
  ``RemoveGroup`` ops: undo and redo go through the document, and the
  canvas builds or dissolves the group node; the stack still shows the
  commands they replaced. A saved session's groups are the document's,
  as they look when saved.
"""
from __future__ import annotations

import json
import os
import time

import pytest

weave_rs = pytest.importorskip("weave_rs")

from weave.engine.rust_document import RustDocument  # noqa: E402
from weave.group.model import GroupSpec  # noqa: E402
from weave.library.python_math import PythonArithmeticNode  # noqa: E402


def _chain(doc: RustDocument):
    a = doc.add(PythonArithmeticNode, pos=(0, 0))
    b = doc.add(PythonArithmeticNode, pos=(250, 0))
    c = doc.add(PythonArithmeticNode, pos=(500, 0))
    doc.connect(a, "result", b, "A")
    doc.connect(b, "result", c, "A")
    doc.settle()
    return a, b, c


# ── headless ───────────────────────────────────────────────────────────

def test_a_headless_group_is_laid_out_as_the_canvas_would_and_undoes():
    doc = RustDocument()
    a, b, _c = _chain(doc)
    gid = doc.group([a, b])
    doc.settle()
    spec = GroupSpec.from_dict(doc.groups[0])          # a valid canvas spec
    assert spec.uuid == gid and spec.members == [a, b]
    assert spec.layout.orientation == "h", "side by side, as they sit"
    exposed = {(p.member, p.port, p.is_output) for p in spec.ports}
    assert (a, "result", True) not in exposed, "wired to a member: internal"
    assert (b, "result", True) in exposed, "wired out of the group"
    assert doc.group_of(b) == gid
    assert doc.next_undo_label == "Group 2 nodes"
    doc.undo()
    doc.settle()
    assert doc.groups == [] and doc.group_of(a) is None
    doc.redo()
    doc.settle()
    assert doc.groups[0] == spec.to_dict()
    doc.ungroup(gid)
    doc.settle()
    assert doc.groups == []
    with pytest.raises(KeyError):
        doc.ungroup(gid)


def test_a_node_is_in_one_group_and_removing_it_dissolves_the_group():
    doc = RustDocument()
    a, b, c = _chain(doc)
    gid = doc.group([a, b])
    doc.settle()
    with pytest.raises(ValueError, match="is in group"):
        doc.group([b, c])
    doc.remove(b)
    doc.settle()
    assert doc.groups == [] and doc.node_count() == 2
    doc.undo()                                       # one step: node and group
    doc.settle()
    assert doc.node_count() == 3 and doc.group_of(b) == gid


def test_groups_save_and_load_with_the_session():
    doc = RustDocument()
    a, b, _c = _chain(doc)
    doc.group([a, b], title="Pair")
    text = doc.save({"view": {"zoom": 1.0}})
    data = json.loads(text)
    assert data["groups"][0]["title"] == "Pair", "the canvas file's groups key"
    other = RustDocument()
    other.register(PythonArithmeticNode)
    loaded = other.load(text)
    assert loaded["groups"] == [data["groups"][0]["uuid"]] and not loaded["dropped_groups"]
    assert loaded["sections"] == {"view": {"zoom": 1.0}}
    assert other.group_of(a) == data["groups"][0]["uuid"]
    assert other.save(loaded["sections"]) == text


# ── the canvas on the engine ──────────────────────────────────────────

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")


@pytest.fixture(scope="module")
def qapp():
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


def _pump(seconds=0.3):
    from PySide6.QtCore import QCoreApplication
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        QCoreApplication.processEvents()
        time.sleep(0.005)


@pytest.fixture
def canvas(qapp, monkeypatch):
    monkeypatch.setenv("WEAVE_RUST_UNDO", "1")
    monkeypatch.setenv("WEAVE_RUST_CANVAS", "1")
    from weave.canvas import rust_canvas
    if not rust_canvas.available():
        pytest.skip("weave_rs is not built")
    from weave.canvas.core import Canvas
    from weave.node.port_utils import ConnectionFactory
    from weave.spec.registration import canvas_class
    canvas = Canvas()
    nodes = [canvas_class(PythonArithmeticNode)() for _ in range(3)]
    for node, pos in zip(nodes, ((0, 0), (300, 0), (600, 0)), strict=True):
        canvas.add_node(node, pos)

    def port(node, name, output):
        return next(p for p in (node.outputs if output else node.inputs) if p.name == name)

    assert ConnectionFactory.create(canvas, port(nodes[0], "result", True), port(nodes[1], "A", False))
    assert ConnectionFactory.create(canvas, port(nodes[1], "result", True), port(nodes[2], "A", False))
    _pump()
    canvas.undo_manager.clear()
    yield canvas, nodes
    canvas.undo_manager.clear()


def _quiet(canvas, timeout=5.0):
    manager = canvas.undo_manager
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        _pump(0.05)
        if not manager._h.in_macro and not manager._h.restoring:
            return
    raise AssertionError("the history did not settle")


def _doc_groups(canvas):
    return canvas.undo_manager._h.groups()


def test_grouping_on_the_canvas_is_a_document_op(canvas):
    from weave.group.commands import GroupNodesCommand
    from weave.group.ops import groups_on
    canvas, (a, b, _c) = canvas
    commands = canvas._context_menu_provider
    a.setSelected(True)
    b.setSelected(True)
    group = commands.cmd_group_selected()
    _quiet(canvas)
    [spec] = _doc_groups(canvas)
    assert spec["uuid"] == group.unique_id and spec["members"] == [a.unique_id, b.unique_id]
    top = canvas.undo_manager._undo_stack[-1]
    views = getattr(top, "_children", [top])
    assert any(isinstance(v, GroupNodesCommand) and v._native for v in views), \
        "the stack shows the command the op replaced"

    assert canvas.undo_manager.undo()
    _quiet(canvas)
    assert groups_on(canvas) == [] and _doc_groups(canvas) == []
    assert canvas.undo_manager.redo()
    _quiet(canvas)
    [rebuilt] = groups_on(canvas)
    assert rebuilt.unique_id == group.unique_id and len(_doc_groups(canvas)) == 1

    commands.cmd_ungroup(rebuilt)
    _quiet(canvas)
    assert groups_on(canvas) == [] and _doc_groups(canvas) == []
    assert canvas.undo_manager.undo()
    _quiet(canvas)
    assert len(groups_on(canvas)) == 1 and len(_doc_groups(canvas)) == 1


def test_deleting_a_group_comes_back_on_undo(canvas):
    from weave.group.ops import group_nodes, groups_on
    from weave.group.commands import GroupNodesCommand
    canvas, (a, b, _c) = canvas
    group = group_nodes(canvas, [a, b])
    canvas.undo_manager.push(GroupNodesCommand(group.current_spec()))
    _quiet(canvas)
    canvas._context_menu_provider._remove_nodes([group])
    _quiet(canvas)
    assert groups_on(canvas) == [] and _doc_groups(canvas) == []
    assert canvas.canvas_engine.node_of(a.unique_id) is None
    assert canvas.undo_manager.undo()
    _quiet(canvas)
    [back] = groups_on(canvas)
    assert set(back.members) == {a.unique_id, b.unique_id}
    assert len(_doc_groups(canvas)) == 1


def test_a_saved_session_has_the_groups_as_they_look(canvas):
    from PySide6.QtCore import QPointF
    from weave.canvas.serializer import GraphSerializer
    from weave.group.ops import group_nodes
    canvas, (a, b, _c) = canvas
    group = group_nodes(canvas, [a, b])                 # not recorded: as a load does
    group.setPos(QPointF(40.0, 70.0))                   # moved since
    _pump()
    text = GraphSerializer(canvas.undo_manager._get_registry_map()).serialize(canvas)
    data = json.loads(text)
    assert data["format"] == "weave-document-1"
    [saved] = data["groups"]
    assert saved["uuid"] == group.unique_id and saved["pos"] == [40.0, 70.0]
    assert _doc_groups(canvas) == [saved]
