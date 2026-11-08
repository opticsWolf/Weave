# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Ghost rehydration after a hot load (HOT_RELOAD_PLAN §3.3, Phase 2).

Phase 1 made a missing plugin survivable: the node stays as a ghost and
the file is written back unchanged.  Phase 2 is what makes that pay off
— installing the suite and loading it turns the ghost back into the real
node, in place, with its state and its wires.  Without this, "the data
is preserved" only ever meant "preserved in the file".
"""

from __future__ import annotations

import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

ID_A = "33333333-3333-4333-8333-333333333333"
ID_B = "44444444-4444-4444-8444-444444444444"


def _app():
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


def _graph(cls_name="LateArrival"):
    """A known source wired into a node whose class is not here yet."""
    return {
        "meta": {"version": "4.0"},
        "canvas": {},
        "nodes": [
            {
                "id": ID_A, "class": "RehydrateSource",
                "version": 1, "state_api": 1,
                "state": {
                    "id": ID_A, "title": "Source", "pos": (0.0, 0.0),
                    "inputs": [],
                    "outputs": [{"name": "out", "datatype": "any",
                                 "is_output": True, "description": ""}],
                },
            },
            {
                "id": ID_B, "class": cls_name,
                "suite": "weave_user_plugins.late",
                "version": 1, "state_api": 1,
                "state": {
                    "id": ID_B, "title": "Late", "pos": (250.0, 60.0),
                    "inputs": [{"name": "in", "datatype": "any",
                                "is_output": False, "description": ""}],
                    "outputs": [{"name": "out", "datatype": "any",
                                 "is_output": True, "description": ""}],
                    "widget_data": {"threshold": 0.5},
                },
            },
        ],
        "connections": [{
            "source_node_id": ID_A, "target_node_id": ID_B,
            "source_port_name": "out", "target_port_name": "in",
        }],
    }


def _source_class():
    from weave.node.base import BaseControlNode

    class RehydrateSource(BaseControlNode):
        node_class = "Test"
        node_subclass = "Rehydrate"

        def __init__(self, title: str = "Source", **kw):
            super().__init__(title, **kw)
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            return {"out": 1}

    return RehydrateSource


def _late_class(name="LateArrival"):
    from weave.node.base import BaseControlNode

    def __init__(self, title: str = "Late", **kw):
        BaseControlNode.__init__(self, title, **kw)
        self.add_input("in", datatype="any")
        self.add_output("out", datatype="any")

    return type(name, (BaseControlNode,), {
        "node_class": "Test", "node_subclass": "Rehydrate",
        "__init__": __init__,
    })


def _ghosts(canvas):
    return [i for i in canvas.items() if getattr(i, "is_ghost", False)]


def test_a_ghost_becomes_the_real_node_once_its_suite_arrives():
    app = _app()  # noqa: F841

    from weave.canvas.core import Canvas
    from weave.canvas.rehydrate import rehydrate_placeholders
    from weave.canvas.serializer import GraphSerializer
    from weave.registry.core import NodeRegistry

    registry = NodeRegistry()
    source = registry.register(_source_class())

    canvas = Canvas()
    serializer = GraphSerializer(registry)
    serializer.deserialize(json.dumps(_graph()), canvas)
    assert len(_ghosts(canvas)) == 1, "precondition: the class is missing"

    # The suite arrives.
    late = registry.register(_late_class())

    report = rehydrate_placeholders(canvas, registry, serializer)

    assert report.revived == ["LateArrival"]
    assert not report.failed
    assert _ghosts(canvas) == []

    revived = [i for i in canvas.items() if isinstance(i, late)]
    assert len(revived) == 1
    node = revived[0]

    # Same identity, same place, same wire.
    assert str(node.unique_id) == ID_B
    assert (node.pos().x(), node.pos().y()) == (250.0, 60.0)
    assert node.header._title.toPlainText() == "Late"

    src = [i for i in canvas.items() if isinstance(i, source)][0]
    assert src.outputs[0].connected_traces, "the wire must survive the swap"
    assert node.inputs[0].connected_traces


def test_rehydration_writes_the_real_class_on_the_next_save():
    """The point of the whole exercise: the file stops saying 'missing'."""
    app = _app()  # noqa: F841

    from weave.canvas.core import Canvas
    from weave.canvas.rehydrate import rehydrate_placeholders
    from weave.canvas.serializer import GraphSerializer
    from weave.registry.core import NodeRegistry

    registry = NodeRegistry()
    registry.register(_source_class())
    canvas = Canvas()
    serializer = GraphSerializer(registry)
    serializer.deserialize(json.dumps(_graph()), canvas)

    registry.register(_late_class())
    rehydrate_placeholders(canvas, registry, serializer)

    resaved = json.loads(serializer.serialize(canvas))
    written = next(n for n in resaved["nodes"] if n["id"] == ID_B)
    assert written["class"] == "LateArrival"
    assert written["suite"] != "weave_user_plugins.late", \
        "the record now describes the live class, not the file's history"
    assert len(resaved["connections"]) == 1


def test_a_ghost_whose_class_is_still_missing_is_left_untouched():
    """Its verbatim record is the only copy of that data — a rehydration
    pass that cannot help must not touch it."""
    app = _app()  # noqa: F841

    from weave.canvas.core import Canvas
    from weave.canvas.rehydrate import rehydrate_placeholders
    from weave.canvas.serializer import GraphSerializer
    from weave.registry.core import NodeRegistry

    registry = NodeRegistry()
    registry.register(_source_class())
    canvas = Canvas()
    serializer = GraphSerializer(registry)
    serializer.deserialize(json.dumps(_graph()), canvas)

    registry.register(_late_class("SomethingElse"))   # not the one we need
    report = rehydrate_placeholders(canvas, registry, serializer)

    assert report.revived == []
    assert report.still_missing == ["LateArrival"]
    assert len(_ghosts(canvas)) == 1

    resaved = json.loads(serializer.serialize(canvas))
    written = next(n for n in resaved["nodes"] if n["id"] == ID_B)
    assert written["class"] == "LateArrival"
    assert written["state"]["widget_data"] == {"threshold": 0.5}


def test_a_rename_rehydrates_through_node_supersedes():
    app = _app()  # noqa: F841

    from weave.canvas.core import Canvas
    from weave.canvas.rehydrate import rehydrate_placeholders
    from weave.canvas.serializer import GraphSerializer
    from weave.registry.core import NodeRegistry

    registry = NodeRegistry()
    registry.register(_source_class())
    canvas = Canvas()
    serializer = GraphSerializer(registry)
    serializer.deserialize(json.dumps(_graph()), canvas)

    renamed = _late_class("RenamedArrival")
    renamed.node_supersedes = ("LateArrival",)
    registry.register(renamed)

    report = rehydrate_placeholders(canvas, registry, serializer)

    assert report.revived == ["LateArrival"]
    assert _ghosts(canvas) == []
    assert [i for i in canvas.items() if isinstance(i, renamed)]


def test_rehydrating_an_untouched_canvas_is_a_no_op():
    """The hot loader calls this unconditionally after every load."""
    app = _app()  # noqa: F841

    from weave.canvas.core import Canvas
    from weave.canvas.rehydrate import rehydrate_placeholders
    from weave.registry.core import NodeRegistry

    registry = NodeRegistry()
    canvas = Canvas()
    canvas.add_node(registry.register(_source_class())(), (0, 0))

    report = rehydrate_placeholders(canvas, registry)

    assert report.count == 0
    assert report.summary_lines() == []


if __name__ == "__main__":
    import pytest
    raise SystemExit(pytest.main([__file__, "-v"]))
