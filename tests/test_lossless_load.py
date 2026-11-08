# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Regression test for the silent-loss bug (HOT_RELOAD_PLAN §1.4).

Before Phase 1, loading a graph that named a class this session does not
have skipped the node *and* every connection touching it, and the next
save wrote that loss to disk permanently.  This test reproduces the
failure first (a file whose class is unknown), then asserts the Phase 1
contract: the node survives as a ghost, its ports and connections
survive with it, and save → load → save is byte-identical in the parts
the session cannot understand.
"""

from __future__ import annotations

import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def _app():
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


#: Real UUIDs — Node.restore_state assigns unique_id first and raises on a
#: malformed one, which would mask what these tests are actually about.
ID_A = "11111111-1111-4111-8111-111111111111"
ID_B = "22222222-2222-4222-8222-222222222222"


def _build_file(unknown_class="VanishedNode", suite="weave.plugins.gone"):
    """A two-node graph: a known node wired to an unknown one."""
    return {
        "meta": {"version": "4.0"},
        "canvas": {},
        "nodes": [
            {
                "id": ID_A,
                "class": "LosslessSource",
                "suite": "tests.test_lossless_load",
                "version": 1,
                "state_api": 1,
                "state": {
                    "id": ID_A,
                    "title": "Source",
                    "pos": (0.0, 0.0),
                    "inputs": [],
                    "outputs": [{"name": "out", "datatype": "any",
                                 "is_output": True, "description": ""}],
                },
            },
            {
                "id": ID_B,
                "class": unknown_class,
                "suite": suite,
                "version": 7,
                "state_api": 3,
                "state": {
                    "id": ID_B,
                    "title": "Vanished",
                    "pos": (300.0, 40.0),
                    "inputs": [{"name": "in", "datatype": "any",
                                "is_output": False, "description": ""}],
                    "outputs": [{"name": "out", "datatype": "any",
                                 "is_output": True, "description": ""}],
                    "widget_data": {"threshold": 0.75, "label": "keep me"},
                    "an_unrecognised_key": [1, 2, 3],
                },
            },
        ],
        "connections": [
            {
                "source_node_id": ID_A,
                "target_node_id": ID_B,
                "source_port_name": "out",
                "target_port_name": "in",
            },
        ],
    }


def test_unknown_class_survives_load_and_resave():
    app = _app()  # noqa: F841

    from weave.canvas.core import Canvas
    from weave.canvas.serializer import GraphSerializer
    from weave.engine.migration import Outcome
    from weave.node.base import BaseControlNode
    from weave.registry import register_node

    @register_node
    class LosslessSource(BaseControlNode):
        node_class = "Test"
        node_subclass = "Lossless"

        def __init__(self, title: str = "Source", **kw):
            super().__init__(title, **kw)
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            return {"out": 1}

    canvas = Canvas()
    serializer = GraphSerializer({"LosslessSource": LosslessSource})

    original = _build_file()
    report = serializer.deserialize(json.dumps(original), canvas)

    # ── the node is not dropped ─────────────────────────────────────
    assert report.counts.get("missing") == 1
    assert report.counts.get("exact") == 1
    ghost = next(r for r in report.needs_attention
                 if r.outcome is Outcome.MISSING)
    assert "weave.plugins.gone" in ghost.note   # names the plugin to install

    from weave.node.core import Node
    nodes = [i for i in canvas.items() if isinstance(i, Node)]
    assert len(nodes) == 2, "the unknown node must survive the load"

    ghost_node = next(n for n in nodes if getattr(n, "is_ghost", False))
    assert ghost_node.ghost_class == "VanishedNode"
    assert [p.name for p in ghost_node.inputs] == ["in"]
    assert [p.name for p in ghost_node.outputs] == ["out"]

    # ── the connection is not dropped ───────────────────────────────
    assert not report.dropped_connections
    assert any(p.connected_traces for p in ghost_node.inputs), \
        "the wire into the unknown node must survive"

    # ── re-save is lossless ─────────────────────────────────────────
    resaved = json.loads(serializer.serialize(canvas))
    by_id = {n["id"]: n for n in resaved["nodes"]}
    assert set(by_id) == {ID_A, ID_B}

    written = by_id[ID_B]
    assert written["class"] == "VanishedNode", \
        "a ghost must never write its own name into the file"
    assert written["suite"] == "weave.plugins.gone"
    assert written["version"] == 7 and written["state_api"] == 3
    assert written["state"]["widget_data"] == {"threshold": 0.75,
                                               "label": "keep me"}
    assert written["state"]["an_unrecognised_key"] == [1, 2, 3]
    assert len(resaved["connections"]) == 1


def test_known_node_records_suite_and_version():
    app = _app()  # noqa: F841

    from weave.canvas.core import Canvas
    from weave.canvas.serializer import GraphSerializer
    from weave.node.base import BaseControlNode
    from weave.registry import register_node

    @register_node
    class VersionedNode(BaseControlNode):
        node_class = "Test"
        node_subclass = "Lossless"
        node_version = 4
        node_state_api = 2

        def __init__(self, title: str = "Versioned", **kw):
            super().__init__(title, **kw)
            self.add_output("out", datatype="any")

    canvas = Canvas()
    node = VersionedNode()
    canvas.add_node(node, (10, 10))

    serializer = GraphSerializer({"VersionedNode": VersionedNode})
    data = json.loads(serializer.serialize(canvas))
    record = data["nodes"][0]

    assert record["class"] == "VersionedNode"
    assert record["version"] == 4
    assert record["state_api"] == 2
    assert record["suite"] == VersionedNode.__module__


def test_unmigratable_state_degrades_without_losing_data():
    app = _app()  # noqa: F841

    from weave.canvas.core import Canvas
    from weave.canvas.serializer import GraphSerializer
    from weave.node.base import BaseControlNode
    from weave.node.enums import NodeState
    from weave.registry import register_node

    @register_node
    class BreakingNode(BaseControlNode):
        node_class = "Test"
        node_subclass = "Lossless"
        node_version = 9
        node_state_api = 4          # file below says 1

        def __init__(self, title: str = "Breaking", **kw):
            super().__init__(title, **kw)
            self.add_input("in", datatype="any")
            self.add_output("out", datatype="any")

        @classmethod
        def migrate_state(cls, state, from_version):
            return None             # honestly cannot

    canvas = Canvas()
    serializer = GraphSerializer({"BreakingNode": BreakingNode})

    data = _build_file(unknown_class="BreakingNode", suite=None)
    data["nodes"][1]["state_api"] = 1
    report = serializer.deserialize(json.dumps(data), canvas)

    assert report.counts.get("degraded") == 1
    from weave.node.core import Node
    nodes = [i for i in canvas.items() if isinstance(i, Node)]
    assert len(nodes) == 2

    degraded = next(n for n in nodes if isinstance(n, BreakingNode))
    assert degraded.state in (NodeState.PASSTHROUGH, NodeState.DISABLED)

    resaved = json.loads(serializer.serialize(canvas))
    written = next(n for n in resaved["nodes"] if n["id"] == ID_B)
    assert written["state"]["widget_data"] == {"threshold": 0.75,
                                               "label": "keep me"}
    assert written["state_api"] == 1, \
        "a degraded node must be written back as it was read, not re-stamped"


if __name__ == "__main__":
    import pytest
    raise SystemExit(pytest.main([__file__, "-v"]))
