# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

A document whose plugin is missing reopens with ghosts, saves back
unchanged, and gets its nodes back when the plugin loads (manifest P2,
gate part two; load step 6, reconcile).

* A headless document (``RustDocument``, the Rust ``Document``): a session
  made where the set was installed opens here, where it is not, with the
  set's node as a placeholder; it saves back byte for byte; loading the
  set through ``PluginHost`` (the document attached) binds the placeholder
  in place, by uid, and the session then saves as it was made.
* A canvas: ghosts (``GhostNode``) of a set's classes, wired together,
  become the real nodes when ``PluginHost`` loads the set, through the
  canvas's rehydration pass.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import textwrap

import pytest

weave_rs = pytest.importorskip("weave_rs")
if not hasattr(weave_rs, "PluginHost"):
    pytest.skip("weave_rs without the plugin host (P2)", allow_module_level=True)

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

SCALE = '''
from typing import Any, Dict
from weave.registry import register_node
from weave.spec import Float, Input, NodeDef, Output


@register_node
class P2dScaleNode(NodeDef):
    """Scales its input."""
    node_class = "Test"
    node_description = "Scales x by k."
    inputs = (Input("x", "float"),)
    outputs = (Output("y", "float"),)
    controls = (Float("k", "Factor", default=2.0),)

    def compute(self, inputs: Dict[str, Any], ctx) -> Dict[str, Any]:
        return {"y": float(inputs.get("x") or 0.0) * float(inputs.get("k", 1.0))}
'''

LATE = '''
from weave.node.base import BaseControlNode
from weave.registry import register_node


@register_node
class P2dLateSource(BaseControlNode):
    """A source from a set that arrives late."""
    node_class = "Test"
    node_description = "Emits one."

    def __init__(self, title: str = "Late source", **kw):
        super().__init__(title, **kw)
        self.add_output("out", datatype="any")

    def compute(self, inputs):
        return {"out": 1}


@register_node
class P2dLateSink(BaseControlNode):
    """A sink from a set that arrives late."""
    node_class = "Test"
    node_description = "Takes one."

    def __init__(self, title: str = "Late sink", **kw):
        super().__init__(title, **kw)
        self.add_input("in", datatype="any")

    def compute(self, inputs):
        return {}
'''


def _write_set(base, name, source):
    d = base / name
    (d / "nodes").mkdir(parents=True)
    (d / "__init__.py").write_text("")
    (d / "nodes" / "__init__.py").write_text("")
    (d / "nodes" / "main.py").write_text(textwrap.dedent(source))
    (d / "weave-plugin.toml").write_text(textwrap.dedent(f'''\
        [plugin]
        id = "{name}"
        version = "1.0.0"
        weave = ">=0.1, <0.2"

        [[component]]
        id = "{name}.nodes"
        provider = "python"
        module = "{name}"
        contract = "weave-node 1.0"
        '''))


@pytest.fixture
def clean():
    from weave.registry import NODE_REGISTRY
    import weave.plugins
    before = ({c.__name__ for c in NODE_REGISTRY.get_all_nodes()}, set(sys.modules),
              list(weave.plugins.__path__))
    yield
    for cls in list(NODE_REGISTRY.get_all_nodes()):
        if cls.__name__ not in before[0]:
            NODE_REGISTRY.unregister(cls)
    for name in set(sys.modules) - before[1]:
        if name.startswith("weave.plugins."):
            sys.modules.pop(name, None)
    weave.plugins.__path__[:] = before[2]


MAKE_SESSION = '''
import sys
from weave.plugin import PluginHost, grant_all
from weave.engine.rust_document import RustDocument
from weave.registry import NODE_REGISTRY
report = PluginHost(ask=grant_all).load([sys.argv[1]])
assert report.loaded == ["local/p2d_optics"], report.summary_lines()
cls = NODE_REGISTRY.get_node_class("P2dScaleNode")
doc = RustDocument()
doc.register(getattr(cls, "node_definition", None) or cls)
src = doc.add("weave.core.constant", (0.0, 0.0))
doc.set_param(src, "value", 7.0)
scale = doc.add(getattr(cls, "node_definition", None) or cls, (240.0, 30.0), title="Scale")
doc.set_param(scale, "k", 3.0)
doc.connect(src, "out", scale, "x")
sys.stdout.write(doc.save({"view": {"zoom": 1.25}}))
'''


def test_a_headless_document_reopens_with_ghosts_and_binds_them_when_the_set_loads(tmp_path, clean):
    from weave.engine.rust_document import RustDocument
    from weave.plugin import PluginHost, grant_all

    sets = tmp_path / "sets"
    _write_set(sets, "p2d_optics", SCALE)
    # Made where the set is installed (another process).
    made = subprocess.run([sys.executable, "-c", MAKE_SESSION, str(sets)], cwd=ROOT, capture_output=True,
                          text=True, timeout=300, env={**os.environ, "QT_QPA_PLATFORM": "offscreen"})
    assert made.returncode == 0, made.stderr[-3000:]
    session = made.stdout
    saved = json.loads(session)
    scale_uid = next(n["id"] for n in saved["nodes"] if n["class"] == "P2dScaleNode")

    # Opened here, where it is not.
    doc = RustDocument()
    loaded = doc.load(session)
    assert [n["placeholder"] for n in loaded["nodes"]] == [False, True]
    assert loaded["dropped_wires"] == [], "the saved ports keep the wire"
    assert doc.placeholders() == [scale_uid]
    assert doc.save(loaded["sections"]) == session, "a ghost saves back unchanged"

    # The set loads; the document is attached, so step 6 binds the ghost.
    host = PluginHost(ask=grant_all)
    host.attach(doc)
    report = host.load([sets])
    line = report.get("p2d_optics")
    assert line["outcome"] == "loaded" and line["reconciled"] == 1, report.summary_lines()
    assert doc.placeholders() == []
    assert doc.request(scale_uid, "y") == 21.0, "7 x the saved k, computed by the set's node"
    assert doc.save(loaded["sections"]) == session, "and it saves as it was made"
    assert not doc.can_undo, "binding is not an undo step"


def _ghosts(canvas):
    return [i for i in canvas.items() if getattr(i, "is_ghost", False)]


def test_ghosts_on_a_canvas_become_the_real_nodes_when_the_set_loads(tmp_path, clean):
    pytest.importorskip("PySide6.QtWidgets", reason="Qt required")
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication
    app = QApplication.instance() or QApplication([])  # noqa: F841
    from weave.canvas.core import Canvas
    from weave.canvas.serializer import GraphSerializer
    from weave.plugin import PluginHost, grant_all
    from weave.registry import NODE_REGISTRY

    a, b = "55555555-5555-4555-8555-555555555555", "66666666-6666-4666-8666-666666666666"
    graph = {
        "meta": {"version": "4.0"}, "canvas": {},
        "nodes": [
            {"id": a, "class": "P2dLateSource", "version": 1, "state_api": 1,
             "state": {"id": a, "title": "Source", "pos": (0.0, 0.0), "inputs": [],
                       "outputs": [{"name": "out", "datatype": "any", "is_output": True, "description": ""}]}},
            {"id": b, "class": "P2dLateSink", "version": 1, "state_api": 1,
             "state": {"id": b, "title": "Sink", "pos": (260.0, 40.0),
                       "inputs": [{"name": "in", "datatype": "any", "is_output": False, "description": ""}],
                       "outputs": []}},
        ],
        "connections": [{"source_node_id": a, "target_node_id": b,
                         "source_port_name": "out", "target_port_name": "in"}],
    }
    canvas = Canvas()
    GraphSerializer(NODE_REGISTRY).deserialize(json.dumps(graph), canvas)
    assert len(_ghosts(canvas)) == 2, "precondition: the set is missing"

    sets = tmp_path / "sets"
    _write_set(sets, "p2d_late", LATE)
    host = PluginHost(ask=grant_all)
    host.attach(canvas)
    report = host.load([sets])
    line = report.get("p2d_late")
    assert line["outcome"] == "loaded" and line["reconciled"] == 2, report.summary_lines()
    assert _ghosts(canvas) == []
    names = sorted(type(i).__name__ for i in canvas.items() if type(i).__name__.startswith("P2dLate"))
    assert names == ["P2dLateSink", "P2dLateSource"]
    resaved = json.loads(GraphSerializer(NODE_REGISTRY).serialize(canvas))
    assert {n["class"] for n in resaved["nodes"]} == {"P2dLateSource", "P2dLateSink"}
    assert len(resaved["connections"]) == 1, "the wire between them is kept"
    canvas.deleteLater()
