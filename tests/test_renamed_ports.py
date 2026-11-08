# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Renamed and merged ports keep their wires (``node_renamed_ports``).

A node that folds several ports into one used to lose every wire into the
old ones on load: the connection named a port that no longer exists, and
the saved port list put the old port straight back besides.  The class
now says where each old name went, ``migrate_state`` rewrites the port
list with :func:`rename_saved_ports`, and the loader lands each wire on
the successor -- once, however many old wires it collapses.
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


def _port(name, is_output):
    return {"name": name, "datatype": "exec", "is_output": is_output,
            "description": ""}


def _old_file():
    """Saved before the merge: three outputs and two inputs, three wires."""
    return {
        "meta": {"version": "4.0"},
        "canvas": {},
        "nodes": [
            {"id": ID_A, "class": "MergedSource", "version": 1, "state_api": 1,
             "state": {"id": ID_A, "title": "Source", "pos": (0.0, 0.0),
                       "inputs": [],
                       "outputs": [_port("send", True), _port("stop", True),
                                   _port("new_chat", True)]}},
            {"id": ID_B, "class": "MergedTarget", "version": 1, "state_api": 1,
             "state": {"id": ID_B, "title": "Target", "pos": (300.0, 0.0),
                       "inputs": [_port("run", False), _port("stop", False),
                                  _port("clear", False)],
                       "outputs": []}},
        ],
        "connections": [
            {"source_node_id": ID_A, "target_node_id": ID_B,
             "source_port_name": src, "target_port_name": dst}
            for src, dst in (("send", "run"), ("stop", "stop"),
                             ("new_chat", "clear"))
        ],
    }


def test_rename_saved_ports_merges_in_place():
    from weave.engine.migration import rename_saved_ports
    ports = [{"name": "a"}, {"name": "old1"}, {"name": "b"}, {"name": "old2"}]
    assert rename_saved_ports(ports, {"old1": "new", "old2": "new"}) == [
        {"name": "a"}, {"name": "new"}, {"name": "b"}]
    assert rename_saved_ports(None, {"x": "y"}) == []


def test_wires_into_merged_ports_land_on_the_successor_once():
    app = _app()  # noqa: F841

    from weave.canvas.core import Canvas
    from weave.canvas.serializer import GraphSerializer
    from weave.engine.migration import rename_saved_ports
    from weave.node.base import BaseControlNode
    from weave.registry import register_node

    @register_node
    class MergedSource(BaseControlNode):
        node_class = "Test"
        node_subclass = "Renamed"
        node_state_api = 2
        node_renamed_ports = {"send": "chat", "stop": "chat", "new_chat": "chat"}

        def __init__(self, title: str = "Source", **kw):
            super().__init__(title, **kw)
            self.add_output("chat", datatype="exec")

        @classmethod
        def migrate_state(cls, state, from_version):
            state["outputs"] = rename_saved_ports(
                state.get("outputs"), cls.node_renamed_ports)
            return state

        def compute(self, inputs):
            return {}

    @register_node
    class MergedTarget(BaseControlNode):
        node_class = "Test"
        node_subclass = "Renamed"
        node_state_api = 2
        node_renamed_ports = {"stop": "run", "clear": "run"}

        def __init__(self, title: str = "Target", **kw):
            super().__init__(title, **kw)
            self.add_input("run", datatype="exec")

        @classmethod
        def migrate_state(cls, state, from_version):
            state["inputs"] = rename_saved_ports(
                state.get("inputs"), cls.node_renamed_ports)
            return state

        def compute(self, inputs):
            return {}

    canvas = Canvas()
    serializer = GraphSerializer({"MergedSource": MergedSource,
                                  "MergedTarget": MergedTarget})
    report = serializer.deserialize(json.dumps(_old_file()), canvas)

    from weave.node.core import Node
    nodes = [n for n in canvas.items() if isinstance(n, Node)]
    source = next(n for n in nodes if isinstance(n, MergedSource))
    target = next(n for n in nodes if isinstance(n, MergedTarget))

    assert [p.name for p in source.outputs] == ["chat"], \
        "the old outputs must not be rebuilt from the saved list"
    assert [p.name for p in target.inputs] == ["run"]
    assert not report.dropped_connections, report.dropped_connections
    [chat] = source.outputs
    assert len(chat.connected_traces) == 1, \
        "three old wires between the same pair collapse into one"
    assert chat.connected_traces[0].target is target.inputs[0]

    resaved = json.loads(serializer.serialize(canvas))
    assert [(c["source_port_name"], c["target_port_name"])
            for c in resaved["connections"]] == [("chat", "run")]
