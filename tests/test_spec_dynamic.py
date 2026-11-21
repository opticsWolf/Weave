# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Dynamic structure for declarative nodes (``weave.spec.structure``).

Four hand-written dynamic nodes were converted, one per pattern:

=====================  ==========  ===========================================
node                   pattern     shape follows
=====================  ==========  ===========================================
Multi*OutputNode       count       the Count control, or the ``count`` input
AdvancedPathNode       mode        the Operation choice
NumpyArraySlicerNode   data        the shape of the incoming array
TypeAdapterNode        data/type   the type of the incoming value (retype)
=====================  ==========  ===========================================

What is pinned, most important first:

1. ``data/legacy_dynamic_graph.json`` — saved by the *hand-written* nodes,
   with wires on dynamic ports — loads with every port, value and wire,
   and its shape comes from the old save keys.
2. Compute behaviour matches ``data/dynamic_pilot_baseline.json``,
   captured from the hand-written nodes — on the canvas and headless.
3. The slicer's Index/Slice controls work (they never reached compute()).
4. Shape changes keep what survives, park what goes, and bring it back —
   including through the real undo manager.
5. Retyping keeps compatible wires; facts are validated; definitions
   import and reshape without Qt.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import textwrap
from pathlib import Path

import numpy as np
import pytest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)
DATA = os.path.join(ROOT, "tests", "data")

with open(os.path.join(DATA, "dynamic_pilot_baseline.json"), encoding="utf-8") as _fh:
    BASELINE = json.load(_fh)

MODULES = (
    "weave.library.multi_output",
    "weave.library.advanced_paths",
    "weave.library.type_adapter",
    "weave.plugins.numpy.nodes.slicer",
)


# ───────────────────────────── helpers ────────────────────────────────────

def _app():
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


def _pump(ms: int = 80) -> None:
    from PySide6.QtCore import QEventLoop, QTimer
    loop = QEventLoop()
    QTimer.singleShot(ms, loop.quit)
    loop.exec()


def _wait_for(predicate, timeout_ms: int = 5000, step_ms: int = 40) -> bool:
    waited = 0
    while waited < timeout_ms:
        if predicate():
            return True
        _pump(step_ms)
        waited += step_ms
    return predicate()


def _defs():
    import importlib
    found = {}
    for mod in MODULES:
        module = importlib.import_module(mod)
        for name in dir(module):
            obj = getattr(module, name)
            if isinstance(obj, type) and name.endswith("Node") and hasattr(obj, "structure_keys"):
                found[name] = obj
    return found


def _canvas_node(name, canvas=None, pos=(0, 0)):
    from weave.spec.registration import canvas_class
    node = canvas_class(_defs()[name])()
    if canvas is not None:
        canvas.add_node(node, pos)
        _pump(60)
    return node


def _decode(v):
    if isinstance(v, dict) and "ndarray" in v:
        return np.asarray(v["ndarray"], dtype=v["dtype"])
    if isinstance(v, dict) and "path" in v:
        # "resolve": an absolute path as this machine resolves it (on
        # Windows "/b" gains the current drive).
        p = Path(v["path"])
        return p.resolve() if v.get("resolve") else p
    return v


def _same(a, b) -> bool:
    if isinstance(b, np.ndarray):
        a = np.asarray(a)
        return a.dtype == b.dtype and a.shape == b.shape and np.array_equal(a, b)
    return a == b


def _source(value):
    from weave.engine.headless import HeadlessNode
    src = HeadlessNode(outputs=["out"])
    src.set_output("out", value)
    return src


def _names(ports):
    return [p.name for p in ports]


# ═════════════════════ 1. legacy files ════════════════════════════════════

def test_legacy_dynamic_graph_restores_ports_values_wires_and_facts():
    _app()
    from weave.canvas.core import Canvas
    from weave.canvas.serializer import GraphSerializer
    from weave.registry import NODE_REGISTRY
    import weave.library.basic  # noqa: F401  (FloatInputNode in the file)
    import weave.library.python_math  # noqa: F401
    import weave.plugins.numpy.nodes.range  # noqa: F401
    _defs()

    with open(os.path.join(DATA, "legacy_dynamic_graph.json"), encoding="utf-8") as fh:
        saved = json.load(fh)
    canvas = Canvas()
    serializer = GraphSerializer(NODE_REGISTRY)
    serializer.deserialize(json.dumps(saved), canvas)
    _pump(600)

    nodes = {str(i.unique_id): i for i in canvas.items()
             if hasattr(i, "unique_id") and hasattr(i, "_widget_core")}
    expected_facts = {
        "MultiFloatOutputNode": {"count": 4}, "MultiTextOutputNode": {"count": 3},
        "MultiIntOutputNode": {"count": 2}, "MultiBoolOutputNode": {"count": 2},
        "NumpyArraySlicerNode": {"shape": [5, 4]}, "TypeAdapterNode": {"type": "float"},
    }
    for record in saved["nodes"]:
        node = nodes[record["id"]]
        state = record["state"]
        assert _names(node.inputs) == [p["name"] for p in state["inputs"]], record["class"]
        assert _names(node.outputs) == [p["name"] for p in state["outputs"]], record["class"]
        assert node._widget_core.get_state() == state["widget_data"], record["class"]
        if record["class"] in expected_facts:
            assert node.facts == expected_facts[record["class"]], record["class"]
        if record["class"] == "AdvancedPathNode":
            assert node.facts == {"mode": state["mode_meta"]}

    live = sorted((t.source.name, t.target.name)
                  for n in nodes.values() for p in n.outputs for t in p.connected_traces)
    assert live == sorted((c["source_port_name"], c["target_port_name"])
                          for c in saved["connections"])

    # Re-saving writes the generic structure record and the same values.
    resaved = {n["id"]: n for n in json.loads(serializer.serialize(canvas))["nodes"]}
    for record in saved["nodes"]:
        again = resaved[record["id"]]
        assert again["state"]["widget_data"] == record["state"]["widget_data"]
        if record["class"] in expected_facts:
            assert again["state"]["structure"] == {"facts": expected_facts[record["class"]]}


# ═════════════════════ 2. behaviour matches the originals ═════════════════

MULTI = [("MultiFloatOutputNode", "float", [2.5, -1.0, 7.0]),
         ("MultiIntOutputNode", "int", [3, 4, 5]),
         ("MultiTextOutputNode", "text", ["a", "b", "c"]),
         ("MultiBoolOutputNode", "bool", [True, False, True])]


@pytest.mark.parametrize("name,stem,values", MULTI, ids=[m[0] for m in MULTI])
def test_multi_output_matches_hand_written(name, stem, values):
    _app()
    expected = {k: _decode(v) for k, v in BASELINE[name].items()}

    node = _canvas_node(name)
    try:
        node._widget_core.apply_port_value("count", 3)
        _pump(40)
        assert _names(node.outputs) == [f"{stem}_{i}" for i in range(3)]
        result = node.compute({"count": 3, **{f"internal_{stem}_{i}": v
                                              for i, v in enumerate(values)}})
        assert result == expected
    finally:
        node.cleanup()

    from weave.spec.headless import instantiate
    h = instantiate(_defs()[name])
    h.set_param("count", 3)
    for i, v in enumerate(values):
        h.set_param(f"internal_{stem}_{i}", v)
    assert {p: h.request_data(p) for p in expected} == expected


@pytest.mark.parametrize("case", BASELINE["AdvancedPathNode"],
                         ids=lambda c: c["mode"])
def test_advanced_paths_match_hand_written(case):
    from weave.spec.headless import instantiate
    node = instantiate(_defs()["AdvancedPathNode"])
    node.set_param("mode", case["mode"])
    for port, value in case["inputs"].items():
        if value is not None:
            from weave.engine.headless import connect
            connect(_source(value).output("out"), node.input(port))
    expected = {k: _decode(v) for k, v in case["result"].items()}
    assert sorted(_names(node.outputs)) == sorted(expected)
    assert {k: node.request_data(k) for k in expected} == expected


@pytest.mark.parametrize("case", BASELINE["TypeAdapterNode"], ids=lambda c: repr(c["in"]))
def test_type_adapter_matches_hand_written(case):
    from weave.engine.headless import connect
    from weave.spec.headless import instantiate
    node = instantiate(_defs()["TypeAdapterNode"])
    if case["in"] is not None:
        connect(_source(case["in"]).output("out"), node.input("data_in"))
    assert node.request_data("data_out") == case["out"]
    assert node.facts == {"type": case["type"]}
    assert node.output("data_out").data_type == case["type"]
    assert node.displays["type"] == case["type"]


def test_slicer_all_mode_matches_hand_written():
    from weave.engine.headless import connect
    from weave.spec.headless import instantiate
    node = instantiate(_defs()["NumpyArraySlicerNode"])
    connect(_source(np.arange(24).reshape(2, 3, 4)).output("out"), node.input("A"))
    expected = _decode(BASELINE["NumpyArraySlicerNode"]["result"])
    assert _same(node.request_data("result"), expected)
    assert node.facts == {"shape": BASELINE["NumpyArraySlicerNode"]["shape"]}


# ═════════════════════ 3. the slicer fix ══════════════════════════════════

def test_slicer_index_and_slice_controls_reach_compute():
    """Broken before conversion: 'Index 1' still returned element 0."""
    from weave.engine.headless import connect
    from weave.spec.headless import instantiate
    a = np.arange(24).reshape(2, 3, 4)
    node = instantiate(_defs()["NumpyArraySlicerNode"])
    connect(_source(a).output("out"), node.input("A"))
    node.evaluate()                                   # first run discovers the shape
    assert sorted(n for n in node.params.bindings() if n.startswith("mode_")) == \
        ["mode_0", "mode_1", "mode_2"]
    assert node.param("stop_2") == 4                  # Stop defaults to the size

    node.set_param("mode_0", "Index")
    node.set_param("idx_0", 1)
    node.set_param("mode_2", "Slice")
    node.set_param("start_2", 1)
    node.set_param("stop_2", 3)
    assert np.array_equal(node.request_data("result"), a[1, :, 1:3])


def _form_shape(form, port_of):
    """Rows as ``caption|port``, ``sep`` or ``label``: comparable between a
    node's form and a panel's (ports looked up through *port_of*)."""
    from PySide6.QtWidgets import QFormLayout, QFrame, QLabel
    out = []
    for row in range(form.rowCount()):
        span = form.itemAt(row, QFormLayout.ItemRole.SpanningRole)
        field = span or form.itemAt(row, QFormLayout.ItemRole.FieldRole)
        w = field.widget()
        label = form.itemAt(row, QFormLayout.ItemRole.LabelRole)
        caption = label.widget().text() if label is not None else ""
        if id(w) in port_of:
            out.append(f"{caption}|{port_of[id(w)]}|{'hidden' if w.isHidden() else ''}")
        elif isinstance(w, QFrame) and not isinstance(w, QLabel):
            out.append("sep")
        else:
            out.append("label")
    return out


def _node_and_panel_shapes(node, panel):
    wc = node._widget_core
    node_ports = {id(b.widget): p for p, b in wc.bindings().items()}
    panel_ports = {id(m): p for p, m in panel._mirrors.items()}
    return (_form_shape(wc.layout(), node_ports),
            _form_shape(panel._body.layout(), panel_ports))


def test_an_open_panel_follows_a_reshape_in_order():
    """Rows a reshape adds land where the node has them, separators and
    all, and the rows that stay keep their mirrors."""
    _app()
    from weave.canvas.core import Canvas
    from weave.node.port_utils import ConnectionFactory
    from weave.panel.core import NodePanel
    from weave.plugins.numpy.nodes.range import NumpyRange1DNode, NumpyRange2DNode
    from weave.spec.registration import canvas_class

    canvas = Canvas()
    r2 = canvas_class(NumpyRange2DNode)()
    canvas.add_node(r2, (0, 0))
    sl = _canvas_node("NumpyArraySlicerNode", canvas, (300, 0))
    panel = NodePanel()
    panel.bind_node(sl)
    _pump(40)
    assert ConnectionFactory.create(canvas, r2.outputs[0], sl.find_port("A", is_output=False))
    assert _wait_for(lambda: sl.facts == {"shape": [10, 10]})
    _pump(40)
    node_rows, panel_rows = _node_and_panel_shapes(sl, panel)
    assert panel_rows == node_rows
    assert node_rows.count("sep") == 2
    kept = panel._mirrors["mode_0"]

    # Back to 1D: dimension 1 and its separator leave the panel too.
    r1 = canvas_class(NumpyRange1DNode)()
    canvas.add_node(r1, (0, 300))
    for t in list(sl.find_port("A", is_output=False).connected_traces):
        ConnectionFactory.remove(t, trigger_compute=True)
    assert ConnectionFactory.create(canvas, r1.outputs[0], sl.find_port("A", is_output=False))
    assert _wait_for(lambda: sl.facts == {"shape": [10]})
    _pump(40)
    node_rows, panel_rows = _node_and_panel_shapes(sl, panel)
    assert panel_rows == node_rows and node_rows.count("sep") == 1
    assert panel._mirrors["mode_0"] is kept
    assert "mode_1" not in panel._mirrors
    panel.unbind()


# ═════════════════════ 4. reshaping keeps, parks, restores ════════════════

def test_data_driven_reshape_on_canvas_keeps_values_and_follows_ndim():
    _app()
    from weave.canvas.core import Canvas
    from weave.node.port_utils import ConnectionFactory
    from weave.plugins.numpy.nodes.range import NumpyRange1DNode, NumpyRange2DNode
    from weave.spec.registration import canvas_class

    canvas = Canvas()
    r2 = canvas_class(NumpyRange2DNode)()
    canvas.add_node(r2, (0, 0))
    sl = _canvas_node("NumpyArraySlicerNode", canvas, (300, 0))
    assert ConnectionFactory.create(canvas, r2.outputs[0], sl.find_port("A", is_output=False))
    assert _wait_for(lambda: sl.facts == {"shape": [10, 10]})
    wc = sl._widget_core
    assert wc.has_binding("mode_1") and not wc.has_binding("mode_2")
    assert wc.get_widget("idx_0").maximum() == 9          # range sized to the data
    assert wc.get_widget("idx_0").isHidden()              # show_when: mode is All

    wc.apply_port_value("mode_0", "Index")
    wc.apply_port_value("idx_0", 4)
    _pump(60)
    assert not wc.get_widget("idx_0").isHidden()

    # A 1D input drops dimension 1 and keeps dimension 0 with its values.
    r1 = canvas_class(NumpyRange1DNode)()
    canvas.add_node(r1, (0, 300))
    for t in list(sl.find_port("A", is_output=False).connected_traces):
        ConnectionFactory.remove(t, trigger_compute=True)
    assert ConnectionFactory.create(canvas, r1.outputs[0], sl.find_port("A", is_output=False))
    assert _wait_for(lambda: sl.facts == {"shape": [10]})
    assert not wc.has_binding("mode_1")
    assert wc.get_port_value("mode_0") == "Index" and wc.get_port_value("idx_0") == 4
    assert wc.layout().rowCount() == len(sl._rows) == 7  # sep + 5 dim-0 rows + status


def test_mode_switch_parks_wires_and_brings_them_back():
    _app()
    from weave.canvas.core import Canvas
    from weave.node.port_utils import ConnectionFactory

    canvas = Canvas()
    join = _canvas_node("AdvancedPathNode", canvas, (0, 0))
    split = _canvas_node("AdvancedPathNode", canvas, (300, 0))
    split._widget_core.apply_port_value("mode", "Split")
    _pump(60)
    assert _names(split.inputs) == ["path_in"]
    assert ConnectionFactory.create(canvas, join.find_port("path_out", is_output=True),
                                    split.find_port("path_in", is_output=False))

    join._widget_core.apply_port_value("mode", "Split")      # path_out disappears
    _pump(60)
    assert join.find_port("path_out", is_output=True) is None
    assert not split.find_port("path_in", is_output=False).connected_traces

    join._widget_core.apply_port_value("mode", "Join")       # …and comes back, wired
    _pump(60)
    out = join.find_port("path_out", is_output=True)
    assert out is not None and out.connected_traces
    assert out.connected_traces[0].target is split.find_port("path_in", is_output=False)


def test_undo_of_a_count_change_restores_ports_wires_and_values(qapp=None):
    _app()
    from PySide6.QtCore import QDeadlineTimer, QEventLoop
    from PySide6.QtWidgets import QApplication
    from weave.canvas.core import Canvas
    from weave.node.port_utils import ConnectionFactory

    def settle(ms=60):
        app = QApplication.instance()
        deadline = QDeadlineTimer(ms)
        while not deadline.hasExpired():
            app.processEvents(QEventLoop.ProcessEventsFlag.AllEvents, 10)

    canvas = Canvas()
    multi = _canvas_node("MultiIntOutputNode", canvas, (0, 0))
    sink = _canvas_node("MultiFloatOutputNode", canvas, (300, 0))
    manager = canvas.undo_manager
    wc = multi._widget_core
    wc.apply_port_value("count", 4)
    settle()
    wc.apply_port_value("internal_int_3", 3)
    settle()
    assert ConnectionFactory.create(canvas, multi.find_port("int_3", is_output=True),
                                    sink.find_port("count", is_output=False))
    assert _wait_for(lambda: sink.facts == {"count": 3})
    settle(200)
    manager.clear()
    manager._wire_node(multi)
    settle()

    wc.get_widget("count").setValue(2)            # a user edit
    settle()
    manager._force_close_macro()
    manager._close_merge_window()
    assert _names(multi.outputs) == ["int_0", "int_1"]
    assert not sink.find_port("count", is_output=False).connected_traces
    assert _wait_for(lambda: sink.facts == {"count": 2}), "sink falls back to its control"

    manager.undo()
    deadline = QDeadlineTimer(3000)
    while (manager._restoring or manager._quiescence_pending) and not deadline.hasExpired():
        settle(20)
    settle(200)
    assert wc.get_port_value("count") == 4
    assert _names(multi.outputs) == ["int_0", "int_1", "int_2", "int_3"]
    assert wc.get_port_value("internal_int_3") == 3, "parked value restored"
    assert sink.find_port("count", is_output=False).connected_traces, "parked wire restored"
    assert _wait_for(lambda: sink.facts == {"count": 3})


def test_upstream_count_drives_shape_and_unplugging_returns_to_the_control():
    from weave.engine.headless import connect, disconnect
    from weave.spec.headless import instantiate
    node = instantiate(_defs()["MultiFloatOutputNode"])
    src = _source(5)
    trace = connect(src.output("out"), node.input("count"))
    node.evaluate()
    assert _names(node.outputs) == [f"float_{i}" for i in range(5)]
    assert node.param("count") == 2, "upstream drives the shape, not the control"
    disconnect(trace)                             # marks the node dirty…
    node.evaluate()                               # …and the next run re-derives the shape
    assert node.facts == {"count": 2}
    assert _names(node.outputs) == ["float_0", "float_1"]


def test_headless_shape_change_records_dropped_wires_and_round_trips():
    from weave.engine import serializer
    from weave.engine.headless import HeadlessNode, connect
    from weave.spec.headless import build_registry, instantiate
    defn = _defs()["MultiIntOutputNode"]
    node = instantiate(defn)
    node.set_param("count", 4)
    node.set_param("internal_int_3", 9)
    sink = HeadlessNode(inputs=["x"])
    connect(node.output("int_3"), sink.input("x"))
    assert sink.request_data  # wired
    node.set_param("count", 3)
    assert node.dropped_connections and node.dropped_connections[-1][0][1] == "int_3"

    node.set_param("count", 4)
    data = serializer.save_graph([node])
    assert data["nodes"][0]["state"]["structure"] == {"facts": {"count": 4}}
    (again,) = serializer.load_graph(data, build_registry(defn))
    assert _names(again.outputs) == ["int_0", "int_1", "int_2", "int_3"]
    assert again.param("count") == 4


# ═════════════════════ 5. retyping, validation, no Qt ═════════════════════

def test_retype_keeps_a_compatible_wire_and_parks_an_incompatible_one():
    _app()
    from weave.canvas.core import Canvas
    from weave.library.python_math import PythonArithmeticNode
    from weave.node.port_utils import ConnectionFactory
    from weave.spec.registration import canvas_class

    canvas = Canvas()
    adapter = _canvas_node("TypeAdapterNode", canvas, (0, 0))
    target = canvas_class(PythonArithmeticNode)()
    canvas.add_node(target, (300, 0))
    feed = _canvas_node("MultiFloatOutputNode", canvas, (-300, 0))
    assert ConnectionFactory.create(canvas, feed.find_port("float_0", is_output=True),
                                    adapter.find_port("data_in", is_output=False))
    assert _wait_for(lambda: adapter.facts == {"type": "float"})
    out = adapter.find_port("data_out", is_output=True)
    assert out.datatype == "float"
    assert ConnectionFactory.create(canvas, out, target.find_port("A", is_output=False))

    # int -> "float" again: same type, the wire is untouched.
    port_before = adapter.find_port("data_out", is_output=True)
    feed._widget_core.apply_port_value("internal_float_0", 4.0)
    assert _wait_for(lambda: target._get_cached_value("result") == 5.0)
    assert adapter.find_port("data_out", is_output=True) is port_before, "retyped in place"
    assert port_before.connected_traces

    # A string arrives: data_out becomes "string", which cannot feed a
    # float input — that wire is parked, the port object stays.
    text = _canvas_node("MultiTextOutputNode", canvas, (-300, 300))
    text._widget_core.apply_port_value("internal_text_0", "hi")
    data_in = adapter.find_port("data_in", is_output=False)
    for t in list(data_in.connected_traces):
        ConnectionFactory.remove(t, trigger_compute=True)
    assert ConnectionFactory.create(canvas, text.find_port("text_0", is_output=True), data_in)
    assert _wait_for(lambda: adapter.facts == {"type": "string"})
    assert adapter.find_port("data_out", is_output=True) is port_before
    assert port_before.datatype == "string"
    assert not port_before.connected_traces
    assert not target.find_port("A", is_output=False).connected_traces

    # Back to a float: the parked wire returns.
    for t in list(data_in.connected_traces):
        ConnectionFactory.remove(t, trigger_compute=True)
    assert ConnectionFactory.create(canvas, feed.find_port("float_0", is_output=True), data_in)
    assert _wait_for(lambda: adapter.facts == {"type": "float"})
    assert _wait_for(lambda: bool(port_before.connected_traces))
    assert port_before.connected_traces[0].target is target.find_port("A", is_output=False)


@pytest.mark.parametrize("body,needle", [
    ("controls = (Int('n'),)\n    structure_keys = ('m',)",
     "structure key 'm' is not a declared input or control"),
    ("controls = (Int('n'),)\n    structure_keys = ('n',)",
     "structure() is not implemented"),
    ("controls = (Dynamic(),)", "Dynamic() marker on a node with no structure_keys"),
    ("controls = (Int('n'), Dynamic(), Dynamic())\n    structure_keys = ('n',)\n"
     "    def structure(self, facts):\n        return Structure()",
     "more than one Dynamic()"),
])
def test_contradictory_dynamic_definitions_fail_at_import(body, needle):
    from weave import spec
    with pytest.raises(spec.SpecError, match=needle.replace("(", r"\(").replace(")", r"\)")):
        exec(f"class Bad(NodeDef):\n    {body}\n", dict(vars(spec)))


def _bad_structure_def():
    from weave.spec import Int, NodeDef, Output, Structure

    class _Clash(NodeDef):
        outputs = (Output("out_0"),)
        controls = (Int("n", default=1),)
        structure_keys = ("n",)

        def structure(self, facts):
            return Structure(outputs=[Output(f"out_{i}") for i in range(facts["n"])])

        def compute(self, inputs, ctx):
            return {}
    return _Clash


def test_a_contradictory_shape_is_refused_and_the_old_one_kept():
    from weave.spec import SpecError
    from weave.spec.headless import instantiate
    with pytest.raises(SpecError, match="duplicate output name 'out_0'"):
        instantiate(_bad_structure_def())        # the initial shape clashes

    from weave.spec import Int, NodeDef, Output, Structure

    class _Later(NodeDef):
        controls = (Int("n", default=1),)
        structure_keys = ("n",)

        def structure(self, facts):
            if facts["n"] > 2:
                return Structure(outputs=[Output("x"), Output("x")])
            return Structure(outputs=[Output(f"o{i}") for i in range(facts["n"])])

        def compute(self, inputs, ctx):
            return {}

    node = instantiate(_Later)
    node.set_param("n", 2)
    with pytest.raises(SpecError):
        node.set_param("n", 3)
    assert node.facts == {"n": 2} and _names(node.outputs) == ["o0", "o1"]


def test_facts_must_be_json():
    from weave.spec import Int, NodeDef, Structure
    from weave.spec.headless import instantiate
    from weave.spec.structure import FactsError

    class _Numpy(NodeDef):
        controls = (Int("n", default=1),)
        structure_keys = ("n",)

        def facts(self, values):
            return {"n": np.int64(values["n"])}

        def structure(self, facts):
            return Structure()

        def compute(self, inputs, ctx):
            return {}

    with pytest.raises(FactsError, match="JSON"):
        instantiate(_Numpy)


def test_bool_and_int_combo_values_round_trip():
    """generic_set sent True to index 1 ("False") — bools are ints."""
    _app()
    from PySide6.QtWidgets import QComboBox
    from weave.widgetcore.adapter import generic_get, generic_set
    flags = QComboBox()
    flags.addItem("True", True)
    flags.addItem("False", False)
    for value in (True, False, True):
        generic_set(flags, value)
        assert generic_get(flags, None) is value
    numbered = QComboBox()
    for text, data in (("one", 1), ("two", 2), ("five", 5)):
        numbered.addItem(text, data)
    generic_set(numbered, 5)
    assert generic_get(numbered, None) == 5
    plain = QComboBox()
    plain.addItems(["a", "b", "c"])
    generic_set(plain, 2)                     # legacy: an int indexes a text combo
    assert generic_get(plain, None) == "c"


_NO_QT = textwrap.dedent("""
    import sys, warnings
    warnings.simplefilter("ignore")

    class _NoQt:
        def find_spec(self, name, path=None, target=None):
            if name.split(".")[0] == "PySide6":
                raise ImportError(name, name=name)
            return None

    sys.meta_path.insert(0, _NoQt())
    sys.path.insert(0, ROOT)
    import importlib
    import numpy as np
    from weave.engine.headless import HeadlessNode, connect
    from weave.spec.headless import instantiate
    for m in MODULES:
        importlib.import_module(m)
    from weave.library.multi_output import MultiFloatOutputNode
    from weave.plugins.numpy.nodes.slicer import NumpyArraySlicerNode

    m = instantiate(MultiFloatOutputNode)
    m.set_param("count", 5)
    assert [p.name for p in m.outputs] == [f"float_{i}" for i in range(5)]

    s = instantiate(NumpyArraySlicerNode)
    src = HeadlessNode(outputs=["o"]); src.set_output("o", np.zeros((2, 3)))
    connect(src.output("o"), s.input("A"))
    s.evaluate()
    assert s.facts == {"shape": [2, 3]}, s.facts
    assert not any(k.split(".")[0] == "PySide6" for k in sys.modules)
    print("OK")
""")


def test_dynamic_definitions_reshape_without_qt():
    script = f"ROOT = {ROOT!r}\nMODULES = {list(MODULES)!r}\n" + _NO_QT
    proc = subprocess.run([sys.executable, "-c", script], cwd=ROOT,
                          capture_output=True, text=True, timeout=180)
    assert proc.returncode == 0 and "OK" in proc.stdout, proc.stderr[-3000:]


# ═════════════════════ linter view ════════════════════════════════════════

_LINT_SRC = '''\
from typing import ClassVar, List, Optional
from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import NodeDef, Execution, Input, Output, Int, Dynamic, Structure


class _Base(NodeDef):
    execution = Execution.ACTIVE
    inputs = (Input("count", "int"),)
    controls = (Int("count", "Count", default=2), Dynamic())
    structure_keys = ("count",)

    def structure(self, facts):
        return Structure(outputs=[Output(f"o{i}") for i in range(facts["count"])])

    def compute(self, inputs, ctx):
        return {}


@register_node
class Leaf(_Base):
    node_class:       ClassVar[str] = "Test"
    node_subclass:    ClassVar[str] = "Test"
    node_name:        ClassVar[Optional[str]] = "Leaf"
    node_description: ClassVar[Optional[str]] = "x"
    node_tags:        ClassVar[Optional[List[str]]] = ["x"]
    node_icon:        ClassVar[str] = "node"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT
'''


def _lint_models(source):
    import tempfile
    from weave_lint.common import MODE_BY_NAME
    from weave_lint.engine import run_linter
    from weave_lint.node import DOMAIN
    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, "dyn_lint.py")
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(source)
        return run_linter(DOMAIN, [path], MODE_BY_NAME["strict"], None, set())


def test_linter_resolves_inherited_declarative_nodes():
    from weave_lint.node.rules import SPEC_EXEMPT
    from weave_lint.node.state_signature import signature_parts
    diags, _, models = _lint_models(_LINT_SRC)
    leaf = next(c for fm in models for c in fm.classes if c.name == "Leaf")
    assert leaf.is_spec and not leaf.is_threaded
    assert [p.name for p in leaf.inputs] == ["count"]
    assert [(r.name, r.role) for r in leaf.registered] == [("count", "BIDIRECTIONAL")]
    codes = {d.code for d in diags}
    assert not codes & SPEC_EXEMPT, sorted(codes)
    assert "WV303" not in codes, "an ACTIVE declarative node cannot be cancelled"
    dynamic = [p for p in signature_parts(leaf) if p[0] == "dynamic"]
    assert len(dynamic) == 1 and dynamic[0][1], "structure() is part of the state shape"


def test_editing_structure_code_changes_the_signature():
    from weave_lint.node.state_signature import state_signature
    _, _, before = _lint_models(_LINT_SRC)
    _, _, after = _lint_models(_LINT_SRC.replace('f"o{i}"', 'f"out{i}"'))
    sig = lambda models: state_signature(  # noqa: E731
        next(c for fm in models for c in fm.classes if c.name == "Leaf"))
    assert sig(before) != sig(after)


# ═════════════════════ DYNAMIC_PORTS_CHECK.md cases ═══════════════════════

def test_an_out_of_range_upstream_count_is_clamped_alike_for_ports_and_output():
    from weave.engine.headless import connect
    from weave.spec.headless import instantiate
    defn = _defs()["MultiIntOutputNode"]
    for upstream, expected in ((99, defn.MAX_OUTPUTS), (0, 1), (-5, 1)):
        node = instantiate(defn)
        connect(_source(upstream).output("out"), node.input("count"))
        node.evaluate()
        assert node.facts == {"count": expected}
        assert len(node.outputs) == expected
        assert sorted(node._cached_values) == sorted(p.name for p in node.outputs)


def test_port_signals_fire_once_per_port():
    _app()
    from weave.canvas.core import Canvas
    canvas = Canvas()
    node = _canvas_node("MultiFloatOutputNode", canvas)
    added, removed = [], []
    node.port_added.connect(lambda p: added.append(p.name))
    node.port_removed.connect(lambda p: removed.append(p.name))
    wc = node._widget_core
    wc.apply_port_value("count", 1)
    _pump(40)
    wc.apply_port_value("count", 3)
    _pump(40)
    wc.apply_port_value("count", 2)
    _pump(40)
    assert removed == ["float_1", "float_2"]
    assert added == ["float_1", "float_2"]
    assert _names(node.outputs) == ["float_0", "float_1"]


# ═════════════════════ 6. on the engine (R6, manifest P1) ═════════════════
#
# The headless cases above, on ``RustGraph`` / ``RustDocument``: the Rust
# engine decides when a dynamic node changes shape and makes it match,
# with the canvas host's rules (keep by name, park what goes, bring it
# back). Casts are off, as on the Python headless host.

def _rs():
    pytest.importorskip("weave_rs")
    from weave.engine.rust_backend import RustGraph
    return RustGraph(casts=False)


def _rs_source(g, value):
    return g.add_source(["out"], {"out": value})


@pytest.mark.parametrize("name,stem,values", MULTI, ids=[m[0] for m in MULTI])
def test_engine_multi_output_matches_hand_written(name, stem, values):
    expected = {k: _decode(v) for k, v in BASELINE[name].items()}
    g = _rs()
    node = g.add(_defs()[name])
    node.set_param("count", 3)
    assert node.outputs == [f"{stem}_{i}" for i in range(3)]
    for i, v in enumerate(values):
        node.set_param(f"internal_{stem}_{i}", v)
    assert {p: node.request(p) for p in expected} == expected


@pytest.mark.parametrize("case", BASELINE["AdvancedPathNode"], ids=lambda c: c["mode"])
def test_engine_advanced_paths_match_hand_written(case):
    g = _rs()
    node = g.add(_defs()["AdvancedPathNode"])
    node.set_param("mode", case["mode"])
    for port, value in case["inputs"].items():
        if value is not None:
            g.connect(_rs_source(g, value), "out", node, port)
    expected = {k: _decode(v) for k, v in case["result"].items()}
    assert sorted(node.outputs) == sorted(expected)
    assert {k: node.request(k) for k in expected} == expected


@pytest.mark.parametrize("case", BASELINE["TypeAdapterNode"], ids=lambda c: repr(c["in"]))
def test_engine_type_adapter_matches_hand_written(case):
    g = _rs()
    node = g.add(_defs()["TypeAdapterNode"])
    if case["in"] is not None:
        g.connect(_rs_source(g, case["in"]), "out", node, "data_in")
    assert node.request("data_out") == case["out"]
    assert node.facts == {"type": case["type"]}
    assert g.engine.outputs(node.id) == [("data_out", case["type"])]
    assert node.displays["type"] == case["type"]


def test_engine_slicer_matches_hand_written_and_its_controls_reach_compute():
    g = _rs()
    node = g.add(_defs()["NumpyArraySlicerNode"])
    a = np.arange(24).reshape(2, 3, 4)
    g.connect(_rs_source(g, a), "out", node, "A")
    expected = _decode(BASELINE["NumpyArraySlicerNode"]["result"])
    assert _same(node.request("result"), expected)
    assert node.facts == {"shape": BASELINE["NumpyArraySlicerNode"]["shape"]}
    assert sorted(n for n in node.params if n.startswith("mode_")) == ["mode_0", "mode_1", "mode_2"]
    assert node.param("stop_2") == 4, "a new control starts at its declared default"
    node.set_param("mode_0", "Index")
    node.set_param("idx_0", 1)
    node.set_param("mode_2", "Slice")
    node.set_param("start_2", 1)
    node.set_param("stop_2", 3)
    assert np.array_equal(node.request("result"), a[1, :, 1:3])
    # The node's shape is the layout its kernel built: the rows a form shows.
    assert [k for k, _ in node.layout.rows()].count(("control", "mode_1")) == 1


def test_engine_upstream_count_drives_shape_and_unplugging_returns_to_the_control():
    g = _rs()
    node = g.add(_defs()["MultiFloatOutputNode"])
    g.connect(_rs_source(g, 5), "out", node, "count")
    g.run()
    assert node.outputs == [f"float_{i}" for i in range(5)]
    assert node.param("count") == 2, "upstream drives the shape, not the control"
    g.disconnect(node, "count")
    assert node.facts == {"count": 2}, "unplugging hands the shape back at once"
    assert node.outputs == ["float_0", "float_1"]


def _sink_def():
    from weave.spec import Input, NodeDef, Output

    class EngineSink(NodeDef):
        inputs = (Input("x", "any"),)
        outputs = (Output("y", "any"),)

        def compute(self, inputs, ctx):
            return {"y": inputs["x"]}
    return EngineSink


def test_engine_shape_change_parks_wires_and_values_and_round_trips():
    """As the canvas does (and the Python headless host does not): what a
    shape takes away comes back with it."""
    defn, sink_def = _defs()["MultiIntOutputNode"], _sink_def()
    g = _rs()
    node = g.add(defn)
    node.set_param("count", 4)
    node.set_param("internal_int_3", 9)
    sink = g.add(sink_def)
    g.connect(node, "int_3", sink, "x")
    node.set_param("count", 3)
    [(output, port, peer, peer_port)] = node.parked_wires
    assert (output, port, peer, peer_port) == (True, "int_3", sink, "x")
    assert g.engine.source_of(sink.id, "x") is None
    node.set_param("count", 4)
    assert g.engine.source_of(sink.id, "x") == (node.id, "int_3"), "the wire is back"
    assert node.param("internal_int_3") == 9, "and the value"

    data = g.save()
    assert data["nodes"][0]["state"]["structure"] == {"facts": {"count": 4}}
    from weave.engine.rust_backend import RustGraph
    again = RustGraph.load(data, [defn, sink_def], casts=False)
    assert again.nodes[0].outputs == ["int_0", "int_1", "int_2", "int_3"]
    assert again.nodes[0].param("internal_int_3") == 9
    # The Python headless host reads the same file, and the engine reads its.
    from weave.engine import serializer
    from weave.spec.headless import build_registry
    (py_node, py_sink) = serializer.load_graph(data, build_registry(defn, sink_def))
    assert _names(py_node.outputs) == again.nodes[0].outputs and py_node.param("internal_int_3") == 9
    assert py_sink.input("x").connected_traces, "the wire, in both hosts' files"
    back = RustGraph.load(serializer.save_graph([py_node, py_sink]), [defn, sink_def], casts=False)
    assert back.nodes[0].facts == {"count": 4} and back.nodes[0].param("internal_int_3") == 9


def test_engine_a_contradictory_shape_is_refused_and_the_old_one_kept():
    from weave.spec import Int, NodeDef, Output, SpecError, Structure

    with pytest.raises(SpecError, match="duplicate output name 'out_0'"):
        _rs().add(_bad_structure_def())

    class _Later(NodeDef):
        controls = (Int("n", default=1),)
        structure_keys = ("n",)

        def structure(self, facts):
            if facts["n"] > 2:
                return Structure(outputs=[Output("x"), Output("x")])
            return Structure(outputs=[Output(f"o{i}") for i in range(facts["n"])])

        def compute(self, inputs, ctx):
            return {}

    node = _rs().add(_Later)
    node.set_param("n", 2)
    with pytest.raises(SpecError):
        node.set_param("n", 3)
    assert node.facts == {"n": 2} and node.outputs == ["o0", "o1"]
    assert node.param("n") == 2, "the engine undoes the edit too (Python keeps it)"


def test_engine_facts_must_be_json():
    from weave.spec import Int, NodeDef, Structure
    from weave.spec.structure import FactsError

    class _Numpy(NodeDef):
        controls = (Int("n", default=1),)
        structure_keys = ("n",)

        def facts(self, values):
            return {"n": np.int64(values["n"])}

        def structure(self, facts):
            return Structure()

        def compute(self, inputs, ctx):
            return {}

    with pytest.raises(FactsError, match="JSON"):
        _rs().add(_Numpy)


def test_engine_out_of_range_upstream_count_is_clamped_alike_for_ports_and_output():
    defn = _defs()["MultiIntOutputNode"]
    for upstream, expected in ((99, defn.MAX_OUTPUTS), (0, 1), (-5, 1)):
        g = _rs()
        node = g.add(defn)
        g.connect(_rs_source(g, upstream), "out", node, "count")
        g.run()
        assert node.facts == {"count": expected}
        assert len(node.outputs) == expected
        cached = [name for name, _v, _ok in g.engine.cache_entries(node.id)]
        assert sorted(cached) == sorted(node.outputs)


def test_engine_and_python_headless_take_the_same_shapes():
    """One script of edits and wiring on both hosts: same facts, ports,
    controls and values at every step."""
    from weave.engine.headless import connect, disconnect
    from weave.spec.headless import instantiate
    defn = _defs()["MultiTextOutputNode"]
    py, g = instantiate(defn), _rs()
    rs = g.add(defn)
    py_src, rs_src = _source(4), _rs_source(g, 4)

    def same():
        assert rs.facts == py.facts
        assert rs.outputs == _names(py.outputs)
        assert list(rs.params) == list(py.params.bindings())
        assert {p: rs.request(p) for p in rs.outputs} == {p: py.request_data(p) for p in rs.outputs}

    same()
    for value in (3, 1, 5):
        py.set_param("count", value)
        rs.set_param("count", value)
        same()
    py.set_param("internal_text_0", "a")
    rs.set_param("internal_text_0", "a")
    trace = connect(py_src.output("out"), py.input("count"))
    g.connect(rs_src, "out", rs, "count")
    py.evaluate()
    rs.execute()
    same()
    disconnect(trace)
    py.evaluate()
    g.disconnect(rs, "count")
    same()


def test_engine_document_undo_of_a_count_change_restores_ports_wires_and_values():
    """The canvas undo test on the document: the count edit is one
    ``SetParam`` step, and undoing it brings back the ports, the parked
    wire and the parked value."""
    pytest.importorskip("weave_rs")
    from weave.engine.rust_document import RustBindings, RustDocument
    doc = RustDocument()
    multi = doc.add(_defs()["MultiIntOutputNode"])
    sink = doc.add(_defs()["MultiFloatOutputNode"], pos=(300, 0))
    doc.settle()
    doc.set_param(multi, "count", 4)
    doc.settle()
    doc.set_param(multi, "internal_int_3", 3)
    doc.settle()
    doc.connect(multi, "int_3", sink, "count")
    doc.settle()
    doc.engine.run(None)
    assert doc.facts(sink) == {"count": 3}
    bindings = RustBindings(doc)
    surface = bindings.open(multi)

    doc.set_param(multi, "count", 2)
    doc.settle()
    bindings.refresh()
    assert doc.outputs(multi) == ["int_0", "int_1"]
    assert sorted(surface.params) == ["count", "internal_int_0", "internal_int_1"], "rebuilt"
    assert doc.facts(sink) == {"count": 2}, "the sink falls back to its control"

    assert doc.undo()
    doc.settle()
    bindings.refresh()
    assert doc.outputs(multi) == ["int_0", "int_1", "int_2", "int_3"]
    assert doc.param(multi, "internal_int_3") == 3, "parked value restored"
    assert doc.engine.source_of(doc.node_id(sink), "count") == (doc.node_id(multi), "int_3")
    assert "internal_int_3" in surface.params
    doc.engine.run(None)
    assert doc.facts(sink) == {"count": 3}

    # A delete and its undo bring the node back in its shape; a session
    # saves and loads byte-stable.
    doc.remove(multi)
    doc.settle()
    doc.undo()
    doc.settle()
    assert doc.outputs(multi) == ["int_0", "int_1", "int_2", "int_3"]
    assert doc.param(multi, "internal_int_3") == 3
    text = doc.save()
    other = RustDocument()
    other.register(_defs()["MultiIntOutputNode"])
    other.register(_defs()["MultiFloatOutputNode"])
    loaded = other.load(text)
    assert not loaded["dropped_wires"]
    assert other.outputs(multi) == ["int_0", "int_1", "int_2", "int_3"]
    assert other.save(loaded["sections"]) == text


_NO_QT_ENGINE = textwrap.dedent("""
    import sys, warnings
    warnings.simplefilter("ignore")

    class _NoQt:
        def find_spec(self, name, path=None, target=None):
            if name.split(".")[0] == "PySide6":
                raise ImportError(name, name=name)
            return None

    sys.meta_path.insert(0, _NoQt())
    sys.path.insert(0, ROOT)
    import numpy as np
    from weave.engine.rust_backend import RustGraph
    from weave.library.multi_output import MultiFloatOutputNode
    from weave.plugins.numpy.nodes.slicer import NumpyArraySlicerNode
    g = RustGraph()
    m = g.add(MultiFloatOutputNode)
    m.set_param("count", 5)
    assert m.outputs == [f"float_{i}" for i in range(5)]
    s = g.add(NumpyArraySlicerNode)
    g.connect(g.add_source(["o"], {"o": np.zeros((2, 3))}), "o", s, "A")
    g.run()
    assert s.facts == {"shape": [2, 3]}, s.facts
    assert not any(k.split(".")[0] == "PySide6" for k in sys.modules)
    print("OK")
""")


def test_engine_dynamic_definitions_reshape_without_qt():
    pytest.importorskip("weave_rs")
    script = f"ROOT = {ROOT!r}\n" + _NO_QT_ENGINE
    proc = subprocess.run([sys.executable, "-c", script], cwd=ROOT,
                          capture_output=True, text=True, timeout=180)
    assert proc.returncode == 0 and "OK" in proc.stdout, proc.stderr[-3000:]
