# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Declarative nodes (``weave.spec``): logic without Qt, rendered by a host.

What this file pins down, in order of how much it would hurt to lose:

1. **Saved graphs keep loading.**  ``data/legacy_pilot_graph.json`` was
   written by the *hand-written* implementations of the six pilot nodes
   before they were converted.  It must load into the declarative ones
   with every value, wire and identity intact, and re-save identically.
2. **Behaviour is unchanged.**  ``data/spec_pilot_baseline.json`` holds
   ports, saved defaults and ``compute()`` results (outputs *and* the
   status text) captured from the hand-written nodes.  The canvas host
   and the headless host must both reproduce them.
3. **Definitions are Qt-free.**  The pilot modules import and run with
   PySide6 made unimportable.
4. The host machinery itself: generated-class identity, roles, policies,
   ``show_when``, actions, threaded display, logic state, validation, and
   the linter's view of declarative classes.
"""
from __future__ import annotations

import json
import math
import os
import subprocess
import sys
import tempfile
import textwrap
import time

import numpy as np
import pytest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)
DATA = os.path.join(ROOT, "tests", "data")

PILOT_MODULES = (
    "weave.library.python_math",
    "weave.library.countdown_timer",
    "weave.plugins.numpy.nodes.arithmetic",
    "weave.plugins.numpy.nodes.range",
    # Converted in M4 (no baseline entries: imported for the Qt-free check).
    "weave.library.basic",
    "weave.library.basic_converter",
    "weave.library.list_generators",
    "weave.library.paths",
    "weave.library.text_files", "weave.library.advanced_text_files", "weave.library.folder_list",
    "weave.library.long_task", "weave.library.markdown", "weave.library.generic_display",
    "weave.library.pyqt_theme_plot", "weave.library.code.nodes.code",
    "weave.library.file_keyword_search",
    "weave.plugins.numpy.nodes.unary_math", "weave.plugins.numpy.nodes.reduction",
    "weave.plugins.numpy.nodes.logic", "weave.plugins.numpy.nodes.array_ops",
    "weave.plugins.numpy.nodes.linalg", "weave.plugins.numpy.nodes.list_to_array",
    "weave.plugins.numpy.nodes.complex_combiner", "weave.plugins.numpy.nodes.constant",
    "weave.plugins.numpy.nodes.array", "weave.plugins.numpy.nodes.statistics",
    "weave.plugins.numpy.nodes.histogram", "weave.plugins.numpy.nodes.correlation",
    "weave.plugins.numpy.nodes.rolling", "weave.plugins.numpy.axis_facts",
    "weave.plugins.numpy.nodes.outlier", "weave.plugins.numpy.nodes.hypothesis",
    "weave.plugins.numpy.nodes.signal_generator", "weave.plugins.numpy.nodes.range_nd",
    "weave.plugins.numpy.nodes.tableview",
)

with open(os.path.join(DATA, "spec_pilot_baseline.json"), encoding="utf-8") as _fh:
    BASELINE = json.load(_fh)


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


def _full_title(node) -> str:
    """The unelided title (on-screen text is elided to fit, font-dependent)."""
    title = node.header._title
    return title.toolTip() or title.toPlainText()


def _definitions():
    import importlib
    defs = {}
    for mod in PILOT_MODULES:
        module = importlib.import_module(mod)
        for name in BASELINE:
            if hasattr(module, name):
                defs[name] = getattr(module, name)
    return defs


def _decode(value):
    """Undo capture's JSON encoding of arrays and non-finite floats."""
    if isinstance(value, dict) and "ndarray" in value:
        return np.asarray(value["ndarray"], dtype=value["dtype"])
    if isinstance(value, dict) and "float" in value:
        return float(value["float"])
    return value


def _same(actual, expected) -> bool:
    if isinstance(expected, np.ndarray):
        actual = np.asarray(actual)
        return (actual.dtype == expected.dtype and actual.shape == expected.shape
                and np.allclose(actual, expected, equal_nan=True))
    if isinstance(expected, float) and isinstance(actual, float):
        return (math.isnan(expected) and math.isnan(actual)) or actual == expected
    return actual == expected


def _baseline_cases():
    for name, rec in BASELINE.items():
        for i, case in enumerate(rec["cases"]):
            yield pytest.param(name, case, id=f"{name}-{i}")


def _case_inputs(case):
    inputs = dict(case["inputs"])
    if isinstance(inputs.get("A"), list):
        inputs["A"] = np.array(inputs["A"])
    return inputs


# ═════════════════════ 1. saved graphs keep loading ═══════════════════════

def test_legacy_graph_loads_into_declarative_nodes():
    """A file saved by the hand-written classes restores exactly."""
    _app()
    from weave.canvas.core import Canvas
    from weave.canvas.serializer import GraphSerializer
    from weave.registry import NODE_REGISTRY
    _definitions()  # registers the pilots

    with open(os.path.join(DATA, "legacy_pilot_graph.json"), encoding="utf-8") as fh:
        saved = json.load(fh)

    canvas = Canvas()
    serializer = GraphSerializer(NODE_REGISTRY)
    serializer.deserialize(json.dumps(saved), canvas)
    _pump(200)

    by_id = {str(item.unique_id): item for item in canvas.items()
             if hasattr(item, "node_definition")}
    assert len(by_id) == len(saved["nodes"]), "every pilot node must come back as itself"

    for record in saved["nodes"]:
        node = by_id[record["id"]]
        assert type(node).__name__ == record["class"]
        assert type(node).__module__ == record["suite"]
        assert node._widget_core.get_state() == record["state"]["widget_data"], record["class"]
        assert _full_title(node) == record["state"]["title"]

    # The wire survives: Range1D.array -> NumpyArithmetic.A
    conn = saved["connections"][0]
    target = by_id[conn["target_node_id"]]
    port = next(p for p in target.inputs if p.name == conn["target_port_name"])
    assert port.connected_traces

    # …and re-saving writes the same identity and the same values.
    resaved = {n["id"]: n for n in json.loads(serializer.serialize(canvas))["nodes"]}
    for record in saved["nodes"]:
        again = resaved[record["id"]]
        for key in ("class", "suite", "version", "state_api"):
            assert again[key] == record[key], (record["class"], key)
        assert again["state"]["widget_data"] == record["state"]["widget_data"]


# ═════════════════════ 2. behaviour is unchanged ══════════════════════════

def test_canvas_ports_and_defaults_match_hand_written():
    _app()
    from weave.spec.registration import canvas_class
    for name, defn in _definitions().items():
        rec = BASELINE[name]
        node = canvas_class(defn)()
        try:
            assert [[p.name, p.datatype] for p in node.inputs] == rec["inputs"], name
            assert [[p.name, p.datatype] for p in node.outputs] == rec["outputs"], name
            assert node._widget_core.get_state() == rec["widget_data_default"], name
            assert _full_title(node) == rec["title"], name
            # Persisted bindings: same names, roles, policies, widget classes.
            old = {k: v for k, v in rec["bindings"].items() if v[3]}
            new = {k: [b.role.name, b.policy.persist, b.policy.triggers_eval,
                       b.policy.debounce_ms, type(b.widget).__name__]
                   for k, b in node._widget_core.bindings().items() if b.policy.persist}
            assert set(new) == set(old), name
            for k, v in old.items():
                assert new[k] == [v[0], v[3], v[4], v[5], v[6]], (name, k)
        finally:
            node.cleanup()


@pytest.mark.parametrize("name,case", list(_baseline_cases()))
def test_canvas_compute_matches_hand_written(name, case):
    _app()
    from weave.spec.registration import canvas_class
    node = canvas_class(_definitions()[name])()
    try:
        wc = node._widget_core
        for key, value in case["params"].items():
            wc.apply_port_value(key, value)
        _pump(30)
        assert wc.get_state() == case["widget_data"]
        inputs = _case_inputs(case)
        for key, binding in wc.bindings().items():
            if binding.role.name == "INTERNAL" and binding.policy.persist:
                inputs.setdefault(key, wc.get_port_value(key))
        result = node.compute(inputs)
        _pump(30)
        for port, expected in case["result"].items():
            assert _same(result[port], _decode(expected)), (name, port, result[port])
        if case["status"]:
            assert wc.get_widget("status").text() == case["status"][0]
    finally:
        node.cleanup()


@pytest.mark.parametrize("name,case", list(_baseline_cases()))
def test_headless_compute_matches_hand_written(name, case):
    from weave.engine.headless import HeadlessNode, connect
    from weave.spec.headless import instantiate
    node = instantiate(_definitions()[name])
    for key, value in case["params"].items():
        node.set_param(key, value)
    for key, value in _case_inputs(case).items():
        if value is None:
            continue
        src = HeadlessNode(outputs=["out"])
        src.set_output("out", value)
        connect(src.output("out"), node.input(key))
    node.evaluate()
    assert node.last_error is None, node.last_error
    for port, expected in case["result"].items():
        actual = node.request_data(port)
        assert _same(actual, _decode(expected)), (name, port, actual)
    if case["status"]:
        assert node.displays["status"] == case["status"][0]


# ═════════════════════ 3. definitions are Qt-free ═════════════════════════

_NO_QT = textwrap.dedent("""
    import sys, warnings
    warnings.simplefilter("ignore")

    class _NoQt:
        def find_spec(self, name, path=None, target=None):
            if name.split(".")[0] == "PySide6":
                raise ImportError(f"PySide6 blocked for this test: {name}", name=name)
            return None

    sys.meta_path.insert(0, _NoQt())
    sys.path.insert(0, ROOT)

    import importlib
    from weave.engine.headless import HeadlessNode, connect
    from weave.engine import serializer
    from weave.registry import NODE_REGISTRY
    from weave.spec import NodeDef
    from weave.spec.headless import instantiate, build_registry

    mods = [importlib.import_module(m) for m in MODULES]
    from weave.library.python_math import PythonArithmeticNode
    from weave.plugins.numpy.nodes.range import NumpyRange1DNode
    from weave.plugins.numpy.nodes.arithmetic import NumpyArithmeticNode

    # Without Qt the registry holds the definitions themselves.
    assert NODE_REGISTRY.get_node_class("PythonArithmeticNode") is PythonArithmeticNode

    src = HeadlessNode(outputs=["out"]); src.set_output("out", 2.0)
    pa = instantiate(PythonArithmeticNode)
    pa.set_param("op", "Power (A ** B)"); pa.set_param("B", 10.0)
    connect(src.output("out"), pa.input("A"))
    assert pa.request_data("result") == 1024.0, pa.last_error

    rng = instantiate(NumpyRange1DNode)
    rng.set_param("mode", "linspace"); rng.set_param("num", 5)
    rng.set_param("stop", 1.0)
    ar = instantiate(NumpyArithmeticNode)
    ar.set_param("op", "Multiply (A * B)"); ar.set_param("B", 2.0)
    connect(rng.output("array"), ar.input("A"))
    out = ar.request_data("result")
    assert list(out) == [0.0, 0.5, 1.0, 1.5, 2.0], (out, ar.last_error)

    # Headless save/load round trip of definition nodes.
    data = serializer.save_graph([rng, ar])
    again = serializer.load_graph(data, build_registry(NumpyRange1DNode, NumpyArithmeticNode))
    assert list(again[1].request_data("result")) == [0.0, 0.5, 1.0, 1.5, 2.0]

    assert not any(m.split(".")[0] == "PySide6" for m in sys.modules), \\
        sorted(m for m in sys.modules if m.startswith("PySide6"))
    print("OK")
""")


def test_pilot_definitions_import_and_run_without_qt():
    script = f"ROOT = {ROOT!r}\nMODULES = {list(PILOT_MODULES)!r}\n" + _NO_QT
    proc = subprocess.run([sys.executable, "-c", script], cwd=ROOT,
                          capture_output=True, text=True, timeout=180)
    assert proc.returncode == 0 and "OK" in proc.stdout, proc.stderr[-3000:]


# ═════════════════════ 4. host machinery ══════════════════════════════════

def test_generated_class_identity():
    _app()
    from weave.node.base import ActiveNode, ManualNode
    from weave.node.threaded import ThreadedManualNode, ThreadedNode
    from weave.registry import NODE_REGISTRY
    from weave.spec import Execution
    expected_base = {
        Execution.ACTIVE: ActiveNode, Execution.MANUAL: ManualNode,
        Execution.THREADED: ThreadedNode, Execution.THREADED_MANUAL: ThreadedManualNode,
    }
    for name, defn in _definitions().items():
        cls = NODE_REGISTRY.get_node_class(name)
        assert cls is not defn, "the module name stays bound to the definition"
        assert cls.node_definition is defn
        assert (cls.__name__, cls.__module__) == (defn.__name__, defn.__module__)
        assert issubclass(cls, expected_base[defn.execution])
        for attr in ("node_class", "node_subclass", "node_name", "node_description",
                     "node_tags", "node_icon", "vertical_size_policy"):
            assert getattr(cls, attr) == getattr(defn, attr), (name, attr)


def test_roles_and_policies_follow_declarations():
    _app()
    from weave.library.countdown_timer import CountdownTimerNode
    from weave.spec.registration import canvas_class
    node = canvas_class(CountdownTimerNode)()
    try:
        b = node._widget_core.bindings()
        assert b["duration"].role.name == "BIDIRECTIONAL"   # named after an input
        assert b["duration"].policy.debounce_ms == 300
        assert b["status_text"].role.name == "DISPLAY"
        assert not b["status_text"].policy.persist
        assert not b["btn_start_pause"].policy.triggers_eval   # ACTION via contract
        assert not b["btn_stop"].widget.isEnabled()            # Action(enabled=False)
    finally:
        node.cleanup()


def test_show_when_drives_visibility():
    _app()
    from weave.plugins.numpy.nodes.range import NumpyRange2DNode
    from weave.spec.registration import canvas_class
    node = canvas_class(NumpyRange2DNode)()
    try:
        wc = node._widget_core
        hidden = lambda name: wc.get_widget(name).isHidden()  # noqa: E731
        assert not hidden("step_0") and hidden("num_0") and hidden("num_1")
        wc.apply_port_value("mode", "linspace")
        _pump(40)
        assert hidden("step_0") and hidden("step_1") and not hidden("num_1")
    finally:
        node.cleanup()


def test_threaded_run_on_canvas_reaches_outputs_and_display():
    """Real engine, real worker thread: Range1D -> NumpyArithmetic."""
    _app()
    from weave.canvas.core import Canvas
    from weave.node.port_utils import ConnectionFactory
    from weave.plugins.numpy.nodes.arithmetic import NumpyArithmeticNode
    from weave.plugins.numpy.nodes.range import NumpyRange1DNode
    from weave.spec.registration import canvas_class

    canvas = Canvas()
    rng = canvas_class(NumpyRange1DNode)()
    ar = canvas_class(NumpyArithmeticNode)()
    canvas.add_node(rng, (0, 0))
    canvas.add_node(ar, (300, 0))
    rng._widget_core.apply_port_value("mode", "linspace")
    rng._widget_core.apply_port_value("num", 4)
    rng._widget_core.apply_port_value("stop", 3.0)
    ar._widget_core.apply_port_value("op", "Multiply (A * B)")
    ar._widget_core.apply_port_value("B", 10.0)
    assert ConnectionFactory.create(canvas, rng.outputs[0], ar.inputs[0])

    def settled():
        value = ar._get_cached_value("result")
        return value is not None and np.asarray(value).shape == (4,) \
            and not ar._is_computing
    assert _wait_for(settled), ar._get_cached_value("result")
    assert list(ar._get_cached_value("result")) == [0.0, 10.0, 20.0, 30.0]
    # ctx.display() from the worker thread landed on the GUI label.
    assert _wait_for(lambda: ar._widget_core.get_widget("status").text().startswith("shape: (4)"))


def test_countdown_actions_on_canvas():
    _app()
    from weave.canvas.core import Canvas
    from weave.library.countdown_timer import CountdownTimerNode
    from weave.spec.registration import canvas_class

    canvas = Canvas()
    node = canvas_class(CountdownTimerNode)()
    canvas.add_node(node, (0, 0))
    _pump(60)
    wc = node._widget_core
    start, stop = wc.get_widget("btn_start_pause"), wc.get_widget("btn_stop")

    start.click()
    assert node.logic.timer_state == "RUNNING"
    assert start.label() == "Pause" and stop.isEnabled()
    assert not wc.get_widget("duration").isEnabled()

    start.click()
    assert node.logic.timer_state == "PAUSED" and start.label() == "Play"

    stop.click()
    assert node.logic.timer_state == "IDLE"
    assert start.label() == "Start" and not stop.isEnabled()
    assert wc.get_widget("duration").isEnabled()
    assert _wait_for(lambda: not node._is_computing)


def test_countdown_headless_runs_to_completion():
    from weave.library.countdown_timer import CountdownTimerNode
    from weave.spec.headless import instantiate
    node = instantiate(CountdownTimerNode)
    node.set_param("duration", 0.15)
    node.click("btn_start_pause")          # runs synchronously headless
    assert node.last_error is None, node.last_error
    assert node.request_data("finished") is True
    assert node.logic.timer_state == "IDLE"
    assert node.displays["status_text"] == "Finished ✓"
    assert node.params.labels["btn_start_pause"] == "Start"
    assert node.params.enabled["duration"] and not node.params.enabled["btn_stop"]
    assert node.streamed["finished"][-1] is True
    assert 0.0 < max(node.streamed["progress"]) <= 1.0


def _stateful_def():
    from weave.spec import Execution, Int, NodeDef, Output

    class _Counter(NodeDef):
        node_name = "Counter"
        node_state_api = 1
        execution = Execution.ACTIVE
        outputs = (Output("n", "int"),)
        controls = (Int("step", "Step", default=1),)

        def __init__(self):
            self.total = 0

        def compute(self, inputs, ctx):
            self.total += inputs["step"]
            return {"n": self.total}

        def get_state(self):
            return {"total": self.total}

        def set_state(self, state):
            self.total = state.get("total", 0)

    return _Counter


def test_logic_state_round_trips_on_canvas_and_headless():
    _app()
    from weave.node.spec_host import canvas_class
    from weave.spec.headless import instantiate
    defn = _stateful_def()

    node = canvas_class(defn)()
    node.logic.total = 41
    state = node.get_state()
    assert state["logic_state"] == {"total": 41}
    fresh = canvas_class(defn)()
    fresh.restore_state(state)
    assert fresh.logic.total == 41
    node.cleanup()
    fresh.cleanup()

    h = instantiate(defn)
    h.logic.total = 7
    again = instantiate(defn)
    again.restore_state(h.get_state())
    assert again.request_data("n") == 8


@pytest.mark.parametrize("body,needle", [
    ("controls = (Float('a'), Float('a'))", "duplicate control"),
    ("outputs = (Output('x'),)\n    controls = (Float('x'),)", "shares its name with an output"),
    ("inputs = (Input('x'),)\n    controls = (Display('x'),)", "only value controls"),
    ("controls = (Choice('m', options=['a']), Float('v', show_when=('m', 'b')))",
     "not options of"),
    ("controls = (Float('v', show_when=('nope', 1)),)", "not a value control"),
    ("controls = (Action('go', 'Go', on_click='missing'),)", "is not defined"),
    ("controls = (Choice('m', options=['a'], default='z'),)", "is not an option"),
    ("execution = 'threaded'", "Execution member"),
])
def test_contradictory_definitions_fail_at_import(body, needle):
    from weave import spec
    source = f"class Bad(NodeDef):\n    {body}\n"
    with pytest.raises(spec.SpecError, match=needle):
        exec(source, dict(vars(spec)))


# ═════════════════════ linter view of declarative nodes ═══════════════════

def test_lint_control_table_matches_renderer():
    _app()
    from weave.spec import fields
    from weave.widgetcore.spec_render import WIDGET_FOR_KIND
    from weave_lint.node.model import SPEC_CONTROLS
    for name, (datatype, ctor) in SPEC_CONTROLS.items():
        cls = getattr(fields, name)
        assert WIDGET_FOR_KIND[cls.kind].__name__ == ctor, name
        if datatype is not None:
            assert cls.datatype == datatype, name
    renderable = {c.kind for c in vars(fields).values()
                  if isinstance(c, type) and issubclass(c, fields.Control)
                  and c not in (fields.Control, fields.ValueControl)}
    assert renderable == set(WIDGET_FOR_KIND)


SPEC_SOURCE = '''\
from typing import ClassVar, List, Optional
from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import NodeDef, Execution, Input, Output, Float, Text, Display


@register_node
class LintedSpecNode(NodeDef):
    node_class:       ClassVar[str] = "Test"
    node_subclass:    ClassVar[str] = "Test"
    node_name:        ClassVar[Optional[str]] = "Linted"
    node_description: ClassVar[Optional[str]] = "x"
    node_tags:        ClassVar[Optional[List[str]]] = ["x"]
    node_icon:        ClassVar[str] = "node"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("x", "float"),)
    outputs = (Output("y", "float"),)
    controls = (Float("x", "X"), Text("label", "Label"), Display("status"))

    def compute(self, inputs, ctx):
        return {"y": inputs["x"], "z": 1}
'''


def test_linter_reads_declarations_and_skips_host_boilerplate():
    from weave_lint.common import MODE_BY_NAME
    from weave_lint.engine import run_linter
    from weave_lint.node import DOMAIN
    from weave_lint.node.model import build_file_model, enrich_file
    from weave_lint.node.rules import SPEC_EXEMPT

    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, "linted_spec.py")
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(SPEC_SOURCE)
        diags, n, _ = run_linter(DOMAIN, [path], MODE_BY_NAME["strict"], None, set())
        fm, _ = build_file_model(path)
        enrich_file(fm, None)

    assert n == 1
    codes = {d.code for d in diags}
    assert not codes & SPEC_EXEMPT, sorted(codes & SPEC_EXEMPT)
    assert "WV303" in codes, "compute() never polls ctx.is_cancelled()"
    assert "WV304" in codes, "'z' is not a declared output"

    (ci,) = [c for c in fm.classes if c.kind == "node"]
    assert ci.is_spec and ci.is_threaded
    assert [(p.name, p.datatype) for p in ci.inputs] == [("x", "float")]
    regs = {r.name: (r.role, r.policy, r.ctor) for r in ci.registered}
    assert regs == {
        "x": ("BIDIRECTIONAL", None, "QDoubleSpinBox"),
        "label": ("INTERNAL", "debounced", "QLineEdit"),
        "status": ("DISPLAY", None, "QLabel"),
    }


def test_text_files_load_and_save_only_on_the_button(tmp_path):
    """The text file nodes headless: a load reports what it read, and a
    save writes nothing until Save is pressed, then the incoming text."""
    from weave.engine.headless import HeadlessNode, connect
    from weave.library.text_files import TextFileLoaderNode, TextFileSaveNode
    from weave.spec.headless import instantiate

    source = tmp_path / "in.txt"
    source.write_text("héllo", encoding="utf-8")
    load = instantiate(TextFileLoaderNode)
    load.set_param("internal_path", str(source))
    assert load.request_data("text") == "héllo"
    assert load.displays["status"] == "Loaded 5 chars."
    load.set_param("internal_path", str(tmp_path / "missing.txt"))
    assert load.request_data("text") == ""
    assert load.displays["status"] == "File not found."

    target = tmp_path / "sub" / "out.txt"
    text = HeadlessNode(outputs=["out"])
    text.set_output("out", "saved text")
    save = instantiate(TextFileSaveNode)
    connect(text.output("out"), save.input("text"))
    save.set_param("filepath", str(target))
    save.execute()                      # a run not started by the button
    assert not target.exists() and save.request_data("saved_path") is None
    save.click("btn_save")
    assert target.read_text(encoding="utf-8") == "saved text"
    assert save.displays["status"] == "Saved 10 chars."


def test_advanced_text_loader_reads_an_upstream_path_and_reloads(tmp_path):
    from weave.engine.headless import HeadlessNode, connect
    from weave.library.advanced_text_files import AdvancedTextLoaderNode
    from weave.spec.headless import instantiate

    source = tmp_path / "in.txt"
    source.write_text("one", encoding="utf-8")
    upstream = HeadlessNode(outputs=["path"])
    upstream.set_output("path", str(source))
    load = instantiate(AdvancedTextLoaderNode)
    connect(upstream.output("path"), load.input("filepath"))
    assert load.request_data("text") == "one"
    assert load.request_data("filepath_out") == source
    source.write_text("two!", encoding="utf-8")   # no edge says so...
    load.click("btn_reload")                      # ...so Reload reads it again
    assert load.request_data("text") == "two!"
    assert load.displays["status"] == "Loaded 4 chars."


def test_advanced_text_saver_saves_on_the_button_and_its_pulse_reloads_a_loader(tmp_path):
    from weave.engine.headless import HeadlessNode, connect
    from weave.library.advanced_text_files import (AdvancedTextLoaderNode,
                                                   AdvancedTextSaverNode)
    from weave.spec.headless import instantiate

    target = tmp_path / "out.txt"
    target.write_text("old", encoding="utf-8")
    text = HeadlessNode(outputs=["out"])
    text.set_output("out", "new text")
    save = instantiate(AdvancedTextSaverNode)
    connect(text.output("out"), save.input("text"))
    save.set_param("filepath", str(target))
    save.set_param("auto_save", False)
    load = instantiate(AdvancedTextLoaderNode)
    load.set_param("filepath", str(target))
    connect(save.output("on_saved"), load.input("reload"))
    assert load.request_data("text") == "old"

    # Auto-save off: a run writes nothing and pulses nothing.
    assert save.request_data("saved_path") is None
    assert save.displays["status"] == "Pending manual save..."
    assert target.read_text(encoding="utf-8") == "old"
    assert not load._is_dirty

    save.click("btn_save")
    assert target.read_text(encoding="utf-8") == "new text"
    assert save.displays["status"] == "Saved 8 chars."
    assert load._is_dirty, "on_saved pulsed the loader"
    assert load.request_data("text") == "new text"

    save.click("btn_save")                       # nothing changed: no write, no pulse
    assert save.displays["status"] == "Up to date."
    load.request_data("text")
    assert not load._is_dirty


def test_advanced_text_saver_auto_saves_after_its_delay(tmp_path):
    from weave.engine.headless import HeadlessNode, connect
    from weave.library.advanced_text_files import AdvancedTextSaverNode
    from weave.spec.headless import instantiate

    target = tmp_path / "auto.txt"
    text = HeadlessNode(outputs=["out"])
    text.set_output("out", "typed")
    save = instantiate(AdvancedTextSaverNode)
    connect(text.output("out"), save.input("text"))
    save.set_param("filepath", str(target))
    save.set_param("delay_sec", 0.5)
    started = time.monotonic()
    assert save.request_data("saved_path") == target
    assert time.monotonic() - started >= 0.45, "waited out the delay"
    assert target.read_text(encoding="utf-8") == "typed"


@pytest.mark.parametrize("kind,inputs,outputs", [
    ("AdvancedTextLoaderNode", [("filepath", "filepath"), ("reload", "exec")],
     [("text", "string"), ("filepath_out", "filepath")]),
    ("AdvancedTextSaverNode", [("text", "string"), ("filepath", "filepath")],
     [("saved_path", "filepath"), ("on_saved", "exec")]),
])
def test_advanced_text_files_restore_a_graph_saved_by_the_hand_written_nodes(kind, inputs, outputs):
    _app()
    from weave.library import advanced_text_files
    from weave.spec.registration import canvas_class
    cls = canvas_class(getattr(advanced_text_files, kind))
    node, again = cls(), cls()
    try:
        assert [(p.name, p.datatype) for p in node.inputs] == inputs
        assert [(p.name, p.datatype) for p in node.outputs] == outputs
        state = node.get_state()
        # The hand-written node also wrote the path under its own key.
        state["widget_data"]["filepath"] = "C:/data/notes.txt"
        state["path_content"] = "C:/data/notes.txt"
        again.restore_state(state)
        assert again._widget_core.get_port_value("filepath") == "C:/data/notes.txt"
        assert again._widget_core.bindings()["filepath"].role.name == "BIDIRECTIONAL"
    finally:
        node.cleanup()
        again.cleanup()


def test_folder_list_outputs_its_folders_as_a_dirpath_list():
    from weave.library.folder_list import FolderListNode
    from weave.spec.headless import instantiate
    node = instantiate(FolderListNode)
    assert node.request_data("folders") == []
    node.set_param("folder_paths", ["D:/a", "  ", " D:/b "])
    assert node.request_data("folders") == ["D:/a", "D:/b"], "blank entries dropped, trimmed"


def test_folder_list_restores_a_graph_saved_by_the_hand_written_node():
    _app()
    from weave.library.folder_list import FolderListNode
    from weave.spec.registration import canvas_class
    cls = canvas_class(FolderListNode)
    node, again = cls(), cls()
    try:
        assert [(p.name, p.datatype) for p in node.outputs] == [("folders", "dirpath_list")]
        b = node._widget_core.bindings()["folder_paths"]
        assert (b.role.name, type(b.widget).__name__, b.widget.mode()) == ("INTERNAL", "TextListWidget", "folder")
        state = node.get_state()
        assert state["widget_data"]["folder_paths"] == []
        state["widget_data"]["folder_paths"] = ["D:/data/a", "D:/data/b"]   # the old node's shape
        again.restore_state(state)
        assert again._widget_core.get_port_value("folder_paths") == ["D:/data/a", "D:/data/b"]
    finally:
        node.cleanup()
        again.cleanup()


def test_long_task_passes_its_input_through_and_can_fail_at_the_end():
    from weave.engine.headless import HeadlessNode, connect
    from weave.library.long_task import LongRunningTaskNode
    from weave.spec.headless import instantiate

    upstream = HeadlessNode(outputs=["out"])
    upstream.set_output("out", {"payload": 7})
    task = instantiate(LongRunningTaskNode)
    connect(upstream.output("out"), task.input("in"))
    task.set_param("duration_s", 0.1)
    assert task.request_data("out") == {"payload": 7}
    assert task.request_data("elapsed") >= 0.1
    assert task.displays["status_text"] == "Done ✓"
    assert task.displays["progress"] == 1.0

    task.set_param("fail_at_end", True)
    task.request_data("out")
    error, _tb = task.last_error
    assert isinstance(error, RuntimeError) and "intentional failure" in str(error)
    assert task.displays["status_text"] == "Failed ⚠"


def test_long_task_restores_a_graph_saved_by_the_hand_written_node():
    _app()
    from weave.library.long_task import LongRunningTaskNode
    from weave.spec.registration import canvas_class
    cls = canvas_class(LongRunningTaskNode)
    node, again = cls(), cls()
    try:
        roles = {name: (b.role.name, type(b.widget).__name__)
                 for name, b in node._widget_core.bindings().items()}
        assert roles == {
            "duration_s": ("INTERNAL", "QDoubleSpinBox"),
            "respect_cancel": ("INTERNAL", "QCheckBox"),
            "fail_at_end": ("INTERNAL", "QCheckBox"),
            "status_text": ("DISPLAY", "QLabel"),
            "progress": ("DISPLAY", "QProgressBar"),
        }
        state = node.get_state()
        # The old node's shape: the same three persisted keys.
        state["widget_data"].update(duration_s=12.5, respect_cancel=False, fail_at_end=True)
        again.restore_state(state)
        core = again._widget_core
        assert (core.get_port_value("duration_s"), core.get_port_value("respect_cancel"),
                core.get_port_value("fail_at_end")) == (12.5, False, True)
    finally:
        node.cleanup()
        again.cleanup()


def test_markdown_display_and_input_render_and_pass_text_on():
    from weave.engine.headless import connect
    from weave.library.markdown import MarkdownDisplayNode, MarkdownInputNode
    from weave.spec.headless import instantiate

    source = instantiate(MarkdownInputNode)
    show = instantiate(MarkdownDisplayNode)
    connect(source.output("markdown"), show.input("markdown"))
    assert "Waiting for Markdown data" in show.request_data("html")
    source.set_param("internal_markdown", "# Title\n\nSome **bold** text.")
    assert source.request_data("markdown") == "# Title\n\nSome **bold** text."
    html = show.request_data("html")
    assert "<h1" in html and "<strong>bold</strong>" in html
    assert show.displays["rendered_html"] == "# Title\n\nSome **bold** text."


def test_markdown_edit_takes_a_new_upstream_text_then_local_edits():
    from weave.engine.headless import HeadlessNode, connect
    from weave.library.markdown import MarkdownEditInputNode
    from weave.spec.headless import instantiate

    upstream = HeadlessNode(outputs=["out"])
    upstream.set_output("out", "from upstream")
    edit = instantiate(MarkdownEditInputNode)
    connect(upstream.output("out"), edit.input("markdown_in"))
    assert edit.request_data("markdown_out") == "from upstream"
    assert edit.param("internal_markdown") == "from upstream", "written into the editor"
    edit.set_param("internal_markdown", "edited locally")
    assert edit.request_data("markdown_out") == "edited locally", "same upstream: the edit wins"
    upstream.set_output("out", "newer upstream")
    edit.set_dirty("upstream")
    assert edit.request_data("markdown_out") == "newer upstream"
    assert edit.param("internal_markdown") == "newer upstream"


def test_generic_display_shows_a_value_and_a_streamed_preview():
    from weave.engine.headless import HeadlessNode, connect
    from weave.library.generic_display import GenericDisplayNode
    from weave.spec.headless import instantiate

    upstream = HeadlessNode(outputs=["out"])
    upstream.set_output("out", {"a": 1, "b": 2.5})
    show = instantiate(GenericDisplayNode)
    connect(upstream.output("out"), show.input("data"))
    show.evaluate()
    assert show.displays["display"].startswith("dict  {2 keys}")
    assert "'b'  →  2.50000" in show.displays["display"]
    # A preview from upstream shows at once, without a run.
    show.on_upstream_stream("data", [1, 2, 3])
    assert show.displays["display"].startswith("list  [3 items, int]")


def test_generic_display_streams_into_a_read_only_listing_on_the_canvas():
    _app()
    from weave.library.generic_display import GenericDisplayNode
    from weave.spec.registration import canvas_class
    node = canvas_class(GenericDisplayNode)()
    try:
        b = node._widget_core.bindings()["display"]
        assert (b.role.name, type(b.widget).__name__) == ("DISPLAY", "CodeWidget")
        node.on_upstream_stream("data", 42)
        _pump()
        assert node._widget_core.get_port_value("display") == "42"
        assert "display" not in node.get_state()["widget_data"], "a readout is never saved"
    finally:
        node.cleanup()


def test_the_plot_node_turns_arrays_into_series():
    from weave.engine.headless import HeadlessNode, connect
    from weave.library.pyqt_theme_plot import PyQtPlotNode, plot_value
    from weave.spec.headless import instantiate

    assert plot_value(None, None) == {"x": None, "ys": []}
    assert plot_value(None, 3) == {"x": None, "ys": [[3.0]]}
    assert plot_value([[0, 1], [2, 3]], [1, 2]) == {"x": [0.0, 1.0, 2.0, 3.0], "ys": [[1.0, 2.0]]}
    assert plot_value("abc", np.ones((2, 2))) == {"x": None, "ys": [[1.0, 1.0], [1.0, 1.0]]}
    assert plot_value(None, np.zeros((2, 1, 2)))["ys"] == [[0.0] * 4]

    xs, ys = HeadlessNode(outputs=["out"]), HeadlessNode(outputs=["out"])
    xs.set_output("out", np.arange(3.0))
    ys.set_output("out", np.arange(6.0).reshape(2, 3))
    plot = instantiate(PyQtPlotNode)
    connect(xs.output("out"), plot.input("X"))
    connect(ys.output("out"), plot.input("Y"))
    plot.evaluate()
    shown = plot.displays["plot_data"]
    assert shown == {"x": [0.0, 1.0, 2.0], "ys": [[0.0, 1.0, 2.0], [3.0, 4.0, 5.0]]}
    assert json.loads(json.dumps(shown)) == shown, "plain JSON, for the Rust engine and GPUI"


def test_the_plot_display_raises_the_widget_menu_and_tints_its_zoom_box():
    pytest.importorskip("pyqtgraph")
    _app()
    from weave.library.pyqt_theme_plot import PyQtPlotNode
    from weave.spec.registration import canvas_class
    from weave.widgets.theme_plot import node_header_colour
    node = canvas_class(PyQtPlotNode)()
    try:
        b = node._widget_core.bindings()["plot_data"]
        assert (b.role.name, type(b.widget).__name__) == ("DISPLAY", "ThemeAwarePlotWidget")
        assert b.widget.receivers("2context_menu_requested(PyObject)") == 1, \
            "the renderer connects the plot's own menu request"
        provider = b.widget.getPlotItem().getViewBox().box_color_provider
        assert provider is not None and provider().name() == node_header_colour(node).name()
        node._apply_display("plot_data", {"x": None, "ys": [[1.0, 2.0]]})
        assert len(b.widget._curves) == 1
        assert "plot_data" not in node.get_state()["widget_data"]
    finally:
        node.cleanup()


@pytest.mark.parametrize("kind", ["MarkdownInputNode", "MarkdownEditInputNode"])
def test_markdown_editors_restore_a_graph_saved_by_the_hand_written_nodes(kind):
    _app()
    from weave.library import markdown
    from weave.spec.registration import canvas_class
    cls = canvas_class(getattr(markdown, kind))
    node, again = cls(), cls()
    try:
        b = node._widget_core.bindings()["internal_markdown"]
        assert (b.role.name, type(b.widget).__name__) == ("INTERNAL", "MarkdownWidget")
        state = node.get_state()
        # The old nodes' shape: the text in widget_data, plus a copy (and,
        # for the edit node, the last upstream text) the new nodes ignore.
        state["widget_data"]["internal_markdown"] = "# Saved\n\ntext"
        state["markdown_content"] = "# Saved\n\ntext"
        state["last_input_val"] = None
        again.restore_state(state)
        assert again._widget_core.get_port_value("internal_markdown") == "# Saved\n\ntext"
    finally:
        node.cleanup()
        again.cleanup()


def test_code_nodes_follow_their_language_input():
    from weave.engine.headless import HeadlessNode, connect
    from weave.library.code.nodes.code import CodeDisplayNode, CodeInputNode
    from weave.spec.headless import instantiate

    source = instantiate(CodeInputNode)
    assert source.facts == {"language": "python"}, "unconnected: Python"
    source.set_param("internal_code", "fn main() {}")
    assert source.request_data("code") == "fn main() {}"
    assert source.request_data("language") == "python"

    lang = HeadlessNode(outputs=["out"])
    lang.set_output("out", "main.rs")              # a file name names its language
    connect(lang.output("out"), source.input("language"))
    assert source.request_data("language") == "rust"
    assert source.facts == {"language": "rust"}
    assert source.layout.control("internal_code").language == "rust"
    assert source.param("internal_code") == "fn main() {}", "a new language keeps the text"

    show = instantiate(CodeDisplayNode)
    connect(source.output("code"), show.input("code"))
    connect(source.output("language"), show.input("language"))
    assert show.request_data("code") == "fn main() {}"
    assert show.displays["rendered_code"] == "fn main() {}"
    assert show.facts == {"language": "rust"}
    assert show.layout.control("rendered_code").language == "rust"


def test_code_edit_takes_a_new_upstream_text_then_local_edits():
    from weave.engine.headless import HeadlessNode, connect
    from weave.library.code.nodes.code import CodeEditInputNode
    from weave.spec.headless import instantiate

    upstream = HeadlessNode(outputs=["out"])
    upstream.set_output("out", "x = 1")
    assert CodeEditInputNode.default_title() == "Code Edit (Input)"
    edit = instantiate(CodeEditInputNode)
    connect(upstream.output("out"), edit.input("code_in"))
    assert edit.request_data("code_out") == "x = 1"
    assert edit.param("internal_code") == "x = 1", "written into the editor"
    edit.set_param("internal_code", "x = 2")
    assert edit.request_data("code_out") == "x = 2", "same upstream: the edit wins"
    upstream.set_output("out", "x = 3")
    edit.set_dirty("upstream")
    assert edit.request_data("code_out") == "x = 3"
    assert edit.param("internal_code") == "x = 3"


def test_code_diff_shows_and_outputs_a_unified_diff():
    from weave.engine.headless import HeadlessNode, connect
    from weave.library.code.nodes.code import CodeDiffNode
    from weave.spec.headless import instantiate

    old, new = HeadlessNode(outputs=["out"]), HeadlessNode(outputs=["out"])
    old.set_output("out", "a\nb\n")
    new.set_output("out", "a\nc\n")
    diff = instantiate(CodeDiffNode)
    connect(old.output("out"), diff.input("old"))
    connect(new.output("out"), diff.input("new"))
    text = diff.request_data("diff")
    assert text.splitlines() == ["--- before", "+++ after", "@@ -1,2 +1,2 @@", " a", "-b", "+c"]
    assert diff.displays["rendered_diff"] == text
    control = diff.layout.control("rendered_diff")
    assert (control.format, control.language) == ("diff", "python")


def test_code_editor_changes_language_in_place_on_the_canvas():
    _app()
    from weave.library.code.nodes.code import CodeInputNode
    from weave.spec.registration import canvas_class
    node = canvas_class(CodeInputNode)()
    try:
        b = node._widget_core.bindings()["internal_code"]
        assert (b.role.name, type(b.widget).__name__) == ("INTERNAL", "CodeWidget")
        assert b.widget.language() == "python"
        node._widget_core.apply_port_value("internal_code", "let x = 1;")
        node._structure.record_gather({"language": "rs"})
        node._reshape()
        after = node._widget_core.bindings()["internal_code"]
        assert after.widget is b.widget and after.widget.language() == "rust"
        assert node._widget_core.get_port_value("internal_code") == "let x = 1;"
        assert node.get_state()["structure"] == {"facts": {"language": "rust"}}
    finally:
        node.cleanup()


@pytest.mark.parametrize("kind, saved", [
    ("CodeInputNode", {"code_content": "let x = 1;"}),
    ("CodeEditInputNode", {"code_content": "let x = 1;", "last_input_val": "y"}),
    ("CodeDiffNode", {"fromfile": "before", "tofile": "after", "context_lines": 3}),
])
def test_code_nodes_restore_a_graph_saved_by_the_hand_written_nodes(kind, saved):
    _app()
    from weave.library.code.nodes import code
    from weave.spec.registration import canvas_class
    cls = canvas_class(getattr(code, kind))
    node, again = cls(), cls()
    try:
        state = node.get_state()
        # The old nodes' shape: no saved structure, the language at the top
        # level, plus keys the new nodes ignore.
        state.pop("structure", None)
        state.update(saved, language="rust")
        if kind != "CodeDiffNode":
            state["widget_data"]["internal_code"] = "let x = 1;"
        again.restore_state(state)
        assert again.facts == {"language": "rust"}
        name = "rendered_diff" if kind == "CodeDiffNode" else "internal_code"
        assert again._widget_core.bindings()[name].widget.language() == "rust"
        if kind != "CodeDiffNode":
            assert again._widget_core.get_port_value("internal_code") == "let x = 1;"
    finally:
        node.cleanup()
        again.cleanup()


def test_keyword_search_finds_passages_on_the_button(tmp_path):
    from weave.engine.headless import HeadlessNode, connect
    from weave.library.file_keyword_search import FileKeywordSearchNode, extract_context
    from weave.spec.headless import instantiate

    code = tmp_path / "a.py"
    code.write_text("one\ntwo\nthree = Needle\nfour\nfive\nsix\n", encoding="utf-8")
    prose = tmp_path / "b.txt"
    prose.write_text("A. B. " + "Long sentence here. " * 10 + "The needle hides. C.", encoding="utf-8")
    (tmp_path / "c.bin").write_bytes(b"needle\x00\x01")
    (tmp_path / "d.txt").write_text("nothing to see", encoding="utf-8")

    files = HeadlessNode(outputs=["out"])
    files.set_output("out", [str(p) for p in sorted(tmp_path.iterdir())] + [str(tmp_path / "gone")])
    search = instantiate(FileKeywordSearchNode)
    assert FileKeywordSearchNode.default_title() == "Keyword Search"
    connect(files.output("out"), search.input("files"))
    assert search.displays.get("status", "Ready") == "Ready"
    search.set_param("keyword", "NEEDLE")
    search.click("search_btn")
    found = search.request_data("results")
    assert sorted(found) == [str(code), str(prose)], "binary and missing files are skipped"
    assert found[str(code)] == ["one\ntwo\nthree = Needle\nfour\nfive"]
    assert found[str(prose)][0].endswith("The needle hides. C.")
    assert (search.displays["status"], search.displays["progress"]) == ("Search complete.", 1.0)

    search.set_param("keyword", "  ")
    search.click("search_btn")
    assert search.request_data("results") == {}
    assert search.displays["status"] == "No files or keyword provided."
    # A passage longer than the limit is cut at a word.
    assert extract_context("x " * 50 + "needle", "needle", 20) == ["x x x x x x x x x x [...]"]


@pytest.mark.parametrize("module, cls, params, a, b, expected", [
    ("unary_math", "NumpyUnaryMathNode", {"op": "Square"}, [1.0, -2.0], None, [1.0, 4.0]),
    ("unary_math", "NumpyUnaryMathNode", {"op": "Sqrt", "dtype": "int64"}, [4.0, 9.0], None, [2, 3]),
    ("reduction", "NumpyReductionNode", {"op": "Max"}, [[1, 5], [3, 2]], None, [[5]]),
    ("array_ops", "NumpyArrayOpsNode", {"op": "Cumsum"}, [1, 2, 3], None, [1, 3, 6]),
    ("logic", "NumpyLogicNode", {"op": "Greater (A > B)"}, [0.5, 1.5], None, [False, True]),
    ("logic", "NumpyLogicNode", {"op": "Less (A < B)"}, [1, 3], [2, 2], [True, False]),
    ("linalg", "NumpyLinalgNode", {"op": "Dot Product"}, [1, 2], [3, 4], 11),
])
def test_numpy_math_nodes_compute_and_report_the_shape(module, cls, params, a, b, expected):
    import importlib
    from weave.engine.headless import HeadlessNode, connect
    from weave.spec.headless import instantiate

    defn = getattr(importlib.import_module(f"weave.plugins.numpy.nodes.{module}"), cls)
    node = instantiate(defn)
    assert node.request_data("result").size == 0
    assert node.displays["status"].startswith("Waiting for")
    for port, value in (("A", a), ("B", b)):
        if value is not None:
            src = HeadlessNode(outputs=["out"])
            src.set_output("out", np.asarray(value))
            connect(src.output("out"), node.input(port))
    for name, value in params.items():
        node.set_param(name, value)
    result = node.request_data("result")
    np.testing.assert_array_equal(result, np.asarray(expected))
    if "dtype" in params:
        assert result.dtype == np.dtype(params["dtype"])
    assert node.displays["status"].startswith("Shape: (")


def test_numpy_math_nodes_report_an_error_and_output_nothing():
    from weave.engine.headless import HeadlessNode, connect
    from weave.plugins.numpy.nodes.linalg import NumpyLinalgNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyLinalgNode)
    for port, value in (("A", [1, 2, 3]), ("B", [1, 2])):
        src = HeadlessNode(outputs=["out"])
        src.set_output("out", np.asarray(value))
        connect(src.output("out"), node.input(port))
    assert node.request_data("result").size == 0
    assert node.displays["status"].startswith("Error: ")


def _feed(node, port, value):
    from weave.engine.headless import HeadlessNode, connect

    src = HeadlessNode(outputs=["out"])
    src.set_output("out", value)
    connect(src.output("out"), node.input(port))


def test_list_to_array_trims_a_ragged_nested_list():
    from weave.plugins.numpy.nodes.list_to_array import ListToArrayNode
    from weave.spec.headless import instantiate

    node = instantiate(ListToArrayNode)
    assert node.request_data("array").size == 0
    assert node.displays["status"] == "Waiting for input"
    # The hand-written node raised on any nested list; the shortest row wins.
    _feed(node, "list", [[1, 2, 3], [4, 5]])
    np.testing.assert_array_equal(node.request_data("array"), [[1, 2], [4, 5]])
    assert node.displays["status"] == "Shape: (2, 2)\nDtype: int64"
    node.set_param("dtype", "float32")
    assert node.request_data("array").dtype == np.float32


@pytest.mark.parametrize("mode, expected", [
    ("truncate", [1 + 5j, 2 + 6j]),
    ("continue", [1 + 5j, 2 + 6j, 3 + 6j]),
    ("fill", [1 + 5j, 2 + 6j, 3 + 0j]),
])
def test_complex_combiner_aligns_lengths_by_its_mismatch_mode(mode, expected):
    from weave.plugins.numpy.nodes.complex_combiner import NumpyComplexCombinerNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyComplexCombinerNode)
    _feed(node, "real", np.array([1.0, 2.0, 3.0]))
    _feed(node, "imag", np.array([5.0, 6.0]))
    node.set_param("mismatch_mode", mode)
    result = node.request_data("array")
    np.testing.assert_array_equal(result, expected)
    assert result.dtype == np.complex128
    assert node.displays["status"] == f"Shape: ({len(expected)})\nDtype: complex128"


def test_complex_combiner_uses_its_fallback_for_an_unconnected_part():
    from weave.plugins.numpy.nodes.complex_combiner import NumpyComplexCombinerNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyComplexCombinerNode)
    node.set_param("imag", 2.5)
    _feed(node, "real", np.array([1.0]))
    np.testing.assert_array_equal(node.request_data("array"), [1 + 2.5j])


@pytest.mark.parametrize("cls, key, value", [
    ("MathConstantNode", "tau", 2 * np.pi),
    ("ScientificConstantNode", "c", 2.99792458e8),
])
def test_constant_nodes_emit_the_chosen_constant(cls, key, value):
    from weave.plugins.numpy.nodes import constant
    from weave.spec.headless import instantiate

    defn = getattr(constant, cls)
    labels = [label for label, _ in defn.controls[0].pairs()]
    assert not any(label.startswith("──") for label in labels)  # no headers
    node = instantiate(defn)
    first = defn.controls[0].pairs()[0][1]
    assert node.request_data("value") == constant._MATH_VALUES.get(first, constant._SCI_VALUES.get(first))
    node.set_param("constant", key)
    assert node.request_data("value") == value
    assert node.displays["status"].startswith(f"{value:.15g}\n")


def test_numpy_array_grows_a_size_per_dimension_and_fills_it():
    from weave.plugins.numpy.nodes.array import NumpyArrayNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyArrayNode)
    assert node.facts == {"dims": 1}
    assert node.request_data("array").shape == (3,)
    node.set_param("dims", 3)
    assert node.facts == {"dims": 3}
    assert node.layout.control("dim_2") is not None
    node.set_param("dim_0", 2)
    node.set_param("fill_type", "eye")
    arr = node.request_data("array")
    assert arr.shape == (2, 3, 3)
    np.testing.assert_array_equal(arr[:, :, 0], np.eye(2, 3))
    assert node.displays["status"] == "Shape: (2×3×3)\nDtype: float64"
    # A connected dims input drives the shape, and a size input its dimension.
    _feed(node, "dims", 2)
    _feed(node, "dim_1", 4)
    assert node.request_data("array").shape == (2, 4)
    assert node.facts == {"dims": 2}


def test_numpy_array_fill_value_shows_only_for_full():
    from weave.plugins.numpy.nodes.array import NumpyArrayNode

    fill = next(c for c in NumpyArrayNode.controls if getattr(c, "name", None) == "fill_value")
    assert fill.show_values() == ("full",)


def test_numpy_array_restores_a_graph_saved_by_the_hand_written_node():
    _app()
    from weave.plugins.numpy.nodes.array import NumpyArrayNode
    from weave.spec.registration import canvas_class
    cls = canvas_class(NumpyArrayNode)
    node, again = cls(), cls()
    try:
        state = node.get_state()
        state.pop("structure", None)
        state["numpy_array_node"] = {"num_dims": 2, "dim_sizes": {"0": 4, "1": 5}}
        state["widget_data"].update(dims=2, dim_0=4, dim_1=5)
        again.restore_state(state)
        assert again.facts == {"dims": 2}
        assert [p.name for p in again.inputs] == ["dims", "dim_0", "dim_1"]
        assert again._widget_core.get_port_value("dim_1") == 5
    finally:
        node.cleanup()
        again.cleanup()


@pytest.mark.parametrize("params, a, expected", [
    ({"op": "Mean"}, [1.0, np.nan, 3.0], 2.0),
    ({"op": "Mean", "ignore_nan": False}, [1.0, 2.0, 3.0], 2.0),
    ({"op": "Standard Deviation", "ignore_nan": False}, [1.0, 3.0], 1.0),
    ({"op": "Percentile", "percentile": 25.0}, [0.0, 4.0], 1.0),
])
def test_basic_statistics_computes_over_the_flat_array(params, a, expected):
    from weave.plugins.numpy.nodes.statistics import NumpyBasicStatisticsNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyBasicStatisticsNode)
    assert node.request_data("result").size == 0
    assert node.displays["status"] == "Waiting for input A"
    _feed(node, "A", np.asarray(a))
    for name, value in params.items():
        node.set_param(name, value)
    assert node.request_data("result") == pytest.approx(expected)
    assert node.displays["status"].endswith(f"value: {expected}")


def test_advanced_statistics_ranges_its_axis_to_the_input():
    from weave.plugins.numpy.nodes.statistics import NumpyAdvancedStatisticsNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyAdvancedStatisticsNode)
    assert node.facts == {"ndim": 1}
    assert node.layout.control("axis").maximum == 0
    _feed(node, "A", np.arange(24.0).reshape(2, 3, 4))
    node.request_data("result")
    assert node.facts == {"ndim": 3}
    assert node.layout.control("axis").maximum == 2
    assert node.request_data("result") == pytest.approx(11.5)  # axis -1: flat
    node.set_param("axis", 2)
    node.set_param("op", "Sum")
    node.set_param("keepdims", "True")
    result = node.request_data("result")
    assert result.shape == (2, 3, 1)
    assert node.displays["status"].startswith("shape: (2×3×1)")


def test_advanced_statistics_keeps_a_saved_axis_from_the_hand_written_node():
    from weave.plugins.numpy.nodes.statistics import NumpyAdvancedStatisticsNode

    logic = NumpyAdvancedStatisticsNode()
    assert logic.legacy_facts({"widget_data": {"axis": 2}}) == {"ndim": 3}
    assert logic.legacy_facts({"widget_data": {"axis": -1}}) == {"ndim": 1}
    assert logic.legacy_facts({}) is None


def test_histogram_bins_by_rule_count_and_range():
    from weave.plugins.numpy.nodes.histogram import NumpyHistogramNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyHistogramNode)
    assert node.request_data("counts").size == 0
    assert node.displays["status"] == "Waiting for A"
    data = np.array([0.0, 1.0, 1.0, 2.0, np.nan, 3.0])
    _feed(node, "A", data)
    counts, edges = np.histogram(data[~np.isnan(data)], bins="auto")
    np.testing.assert_array_equal(node.request_data("counts"), counts)
    node.set_param("bin_rule", "fd (Freedman-Diaconis)")  # only the rule's first word
    assert node.request_data("counts").sum() == 5
    node.set_param("bin_mode", "Fixed Count")
    node.set_param("bin_count", 2)
    np.testing.assert_array_equal(node.request_data("counts"), [3, 2])
    node.set_param("use_range", "Custom Range")
    node.set_param("range_min", 1.0)
    node.set_param("range_max", 2.0)
    np.testing.assert_array_equal(node.request_data("counts"), [2, 1])
    np.testing.assert_array_equal(node.request_data("bin_edges"), [1.0, 1.5, 2.0])
    assert node.displays["status"] == "Bins: 2"


def test_histogram_shows_its_settings_per_mode():
    from weave.plugins.numpy.nodes.histogram import NumpyHistogramNode

    by_name = {c.name: c for c in NumpyHistogramNode.controls if getattr(c, "name", None)}
    assert by_name["bin_rule"].show_values() == ("Auto Rule",)
    assert by_name["bin_count"].show_values() == ("Fixed Count",)
    assert by_name["range_min"].show_values() == ("Custom Range",)


def test_unique_counts_flat_or_along_its_axis():
    from weave.plugins.numpy.nodes.histogram import NumpyUniqueNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyUniqueNode)
    axis = node.layout.control("axis")
    assert (axis.minimum, axis.maximum) == (0, 0)
    assert axis.show_values() == ("Specific Axis",)
    rows = np.array([[1, 2], [1, 2], [3, 4]])
    _feed(node, "A", rows)
    np.testing.assert_array_equal(node.request_data("values"), [1, 2, 3, 4])
    np.testing.assert_array_equal(node.request_data("counts"), [2, 2, 1, 1])
    assert node.facts == {"ndim": 2}
    assert node.layout.control("axis").maximum == 1
    node.set_param("axis_mode", "Specific Axis")
    np.testing.assert_array_equal(node.request_data("values"), [[1, 2], [3, 4]])
    np.testing.assert_array_equal(node.request_data("counts"), [2, 1])
    np.testing.assert_array_equal(node.request_data("inverse_indices").ravel(), [0, 0, 1])
    assert node.displays["status"] == "Unique entries: 2"


def test_correlation_pairs_flat_inputs_and_needs_b():
    pytest.importorskip("scipy")
    from weave.plugins.numpy.nodes.correlation import NumpyCorrelationNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyCorrelationNode)
    _feed(node, "A", np.array([1.0, 2.0, 3.0, 4.0]))
    assert node.request_data("statistic").size == 0
    assert node.displays["status"] == "Pairwise requires A & B"
    _feed(node, "B", np.array([2.0, 4.0, 6.0, 8.0]))
    assert node.request_data("statistic") == pytest.approx(1.0)
    assert node.displays["status"] == "Shape: (scalar)\nTest Complete"
    node.set_param("op", "Pearson Matrix (2D)")
    np.testing.assert_allclose(node.request_data("statistic"), np.ones((2, 2)))
    assert np.isnan(node.request_data("p_value")).all()


def test_covariance_follows_rowvar_and_normalization():
    from weave.plugins.numpy.nodes.correlation import NumpyCovarianceNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyCovarianceNode)
    data = np.array([[0.0, 2.0], [1.0, 1.0], [2.0, 0.0]])
    _feed(node, "A", data)
    np.testing.assert_allclose(node.request_data("covariance"), np.cov(data))
    node.set_param("rowvar", "False (Columns are variables)")
    node.set_param("bias", "Population (N)")
    np.testing.assert_allclose(node.request_data("covariance"),
                               np.cov(data, rowvar=False, bias=True))
    assert node.displays["status"] == "Shape: (2×2)"


def test_cross_correlation_reports_its_lags():
    pytest.importorskip("scipy")
    from weave.plugins.numpy.nodes.correlation import NumpyCrossCorrelationNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyCrossCorrelationNode)
    assert node.request_data("correlation").size == 0
    assert node.displays["status"] == "Waiting for A and B"
    _feed(node, "A", np.array([0.0, 1.0, 0.0]))
    _feed(node, "B", np.array([1.0, 0.0]))
    np.testing.assert_allclose(node.request_data("correlation"), [0.0, 0.0, 1.0, 0.0])
    np.testing.assert_array_equal(node.request_data("lags"), [-1, 0, 1, 2])
    node.set_param("mode", "valid")
    np.testing.assert_array_equal(node.request_data("lags"), [0, 1])


@pytest.mark.parametrize("padding, expected", [
    ("Valid (Shrinks Array)", [1.5, 2.5, 3.5]),
    ("Same (Pads with NaNs)", [np.nan, 1.5, 2.5, 3.5]),
])
def test_moving_average_pads_by_its_mode(padding, expected):
    from weave.plugins.numpy.nodes.rolling import NumpyMovingAverageNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyMovingAverageNode)
    assert node.request_data("result").size == 0
    assert node.displays["status"] == "Waiting for input A"
    _feed(node, "A", np.array([1.0, 2.0, 3.0, 4.0]))
    node.set_param("window", 2)
    node.set_param("padding", padding)
    np.testing.assert_allclose(node.request_data("result"), expected)


def test_moving_average_clamps_its_window_to_the_axis():
    from weave.plugins.numpy.nodes.rolling import NumpyMovingAverageNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyMovingAverageNode)
    _feed(node, "A", np.array([1.0, 2.0, 3.0]))
    node.set_param("window", 50)
    np.testing.assert_allclose(node.request_data("result"), [2.0])


def test_rolling_aggregation_rolls_along_its_axis():
    from weave.plugins.numpy.nodes.rolling import NumpyRollingAggregationNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyRollingAggregationNode)
    data = np.arange(6.0).reshape(2, 3)
    _feed(node, "A", data)
    node.set_param("window", 2)
    np.testing.assert_allclose(node.request_data("result"), [1, 3, 5, 7, 9])  # flat
    assert node.facts == {"ndim": 2}
    node.set_param("axis", 1)
    node.set_param("op", "Max")
    np.testing.assert_allclose(node.request_data("result"), [[1, 2], [4, 5]])
    assert node.displays["status"] == "Output: (2×2)\nMetric: Max"


def test_zscore_filter_masks_clips_or_removes_outliers():
    from weave.plugins.numpy.nodes.outlier import NumpyZScoreFilterNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyZScoreFilterNode)
    assert node.request_data("filtered").size == 0
    assert node.displays["status"] == "Waiting for A"
    data = np.array([1.0] * 9 + [10.0])
    _feed(node, "A", data)
    node.set_param("threshold", 2.0)
    filtered = node.request_data("filtered")
    assert np.isnan(filtered[-1]) and not np.isnan(filtered[:-1]).any()
    np.testing.assert_array_equal(node.request_data("outlier_mask"), data > 5)
    assert node.displays["status"] == "Shape: (10)\nOutliers: 1"
    node.set_param("action", "Remove (Flattens Array)")
    assert node.request_data("filtered").shape == (9,)
    node.set_param("action", "Clip (Limit to Bounds)")
    bound = data.mean() + 2.0 * data.std()
    assert node.request_data("filtered")[-1] == pytest.approx(bound)


def test_iqr_filter_clips_to_the_fences_along_its_axis():
    from weave.plugins.numpy.nodes.outlier import NumpyIQRFilterNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyIQRFilterNode)
    _feed(node, "A", np.array([[1.0, 2.0, 3.0, 4.0, 100.0], [10.0, 20.0, 30.0, 40.0, 50.0]]))
    node.set_param("action", "Clip (Limit to Bounds)")
    # Flat: q25 = 3.25, q75 = 37.5, so the upper fence is 37.5 + 1.5 * 34.25.
    assert node.request_data("filtered")[0, -1] == pytest.approx(88.875)
    node.set_param("axis", 1)  # per row: the first row's fence is 4 + 1.5 * 2
    np.testing.assert_allclose(node.request_data("filtered"),
                               [[1, 2, 3, 4, 7], [10, 20, 30, 40, 50]])
    assert node.displays["status"] == "Shape: (2×5)\nOutliers: 1"


def test_nan_handler_imputes_by_its_strategy():
    from weave.plugins.numpy.nodes.outlier import NumpyNaNHandlerNode
    from weave.spec.headless import instantiate

    fill = next(c for c in NumpyNaNHandlerNode.controls if getattr(c, "name", None) == "fill_value")
    assert fill.show_values() == ("Fixed Scalar",)
    node = instantiate(NumpyNaNHandlerNode)
    assert node.layout.control("axis").label == "Compute Axis (-1 = flat)"
    _feed(node, "A", np.array([[1.0, np.nan], [3.0, 5.0]]))
    np.testing.assert_allclose(node.request_data("cleaned"), [[1, 3], [3, 5]])  # flat mean
    node.set_param("axis", 0)
    np.testing.assert_allclose(node.request_data("cleaned"), [[1, 5], [3, 5]])
    assert node.displays["status"] == "Shape: (2×2)\nHandled: 1"
    node.set_param("strategy", "Fixed Scalar")
    node.set_param("fill_value", -1.0)
    np.testing.assert_allclose(node.request_data("cleaned"), [[1, -1], [3, 5]])
    node.set_param("strategy", "Drop (Flattens Array)")
    np.testing.assert_allclose(node.request_data("cleaned"), [1, 3, 5])


def test_ttest_runs_one_and_two_sample_tests():
    pytest.importorskip("scipy")
    from weave.plugins.numpy.nodes.hypothesis import NumpyTTestNode
    from weave.spec.headless import instantiate

    by_name = {c.name: c for c in NumpyTTestNode.controls if getattr(c, "name", None)}
    assert by_name["popmean"].show_values() == ("1-Sample T-Test",)
    assert by_name["equal_var"].show_values() == ("Independent 2-Sample T-Test",)
    node = instantiate(NumpyTTestNode)
    _feed(node, "A", np.array([1.0, 2.0, 3.0]))
    assert node.request_data("statistic").size == 0
    assert node.displays["status"] == "Waiting for B"
    _feed(node, "B", np.array([1.0, 2.0, 3.0]))
    assert node.request_data("statistic") == pytest.approx(0.0)
    assert node.request_data("p_value") == pytest.approx(1.0)
    assert node.displays["status"] == "Shape: (scalar)\nTest Complete"
    node.set_param("op", "1-Sample T-Test")
    node.set_param("popmean", 2.0)
    assert node.request_data("statistic") == pytest.approx(0.0)


def test_normality_test_shows_its_axis_only_for_dagostino():
    pytest.importorskip("scipy")
    from weave.plugins.numpy.nodes.hypothesis import NumpyNormalityTestNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyNormalityTestNode)
    assert node.layout.control("axis").show_values() == ("D'Agostino's K-squared",)
    _feed(node, "A", np.array([1.0, 2.0]))
    assert node.request_data("p_value").size == 0
    assert node.displays["status"] == "Shapiro requires >=3 elements"
    node.set_param("op", "D'Agostino's K-squared")
    node.request_data("p_value")
    assert node.displays["status"] == "D'Agostino requires >=8 obs (Found 2)"
    _feed(node, "A", np.linspace(-1.0, 1.0, 20))
    assert 0.0 <= node.request_data("p_value") <= 1.0
    assert node.displays["status"].startswith("P-Value: ")


def test_anova_compares_its_connected_groups():
    stats = pytest.importorskip("scipy.stats")
    from weave.plugins.numpy.nodes.hypothesis import NumpyANOVANode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyANOVANode)
    _feed(node, "A", np.array([1.0, 2.0, 3.0]))
    assert node.request_data("statistic").size == 0
    assert node.displays["status"] == "Need >=2 groups (Found 1)"
    _feed(node, "C", np.array([4.0, 5.0, 7.0]))
    expected = stats.f_oneway([1.0, 2.0, 3.0], [4.0, 5.0, 7.0])
    assert node.request_data("statistic") == pytest.approx(expected.statistic)
    assert node.request_data("p_value") == pytest.approx(expected.pvalue)
    assert node.displays["status"] == "Analyzed 2 groups"


def test_anova_keeps_its_group_port_migration():
    from weave.plugins.numpy.nodes.hypothesis import NumpyANOVANode

    meta = NumpyANOVANode.metadata()
    assert (meta["node_version"], meta["node_state_api"]) == (2, 2)
    state = {"inputs": [{"name": "Group A"}, {"name": "Group D"}]}
    migrated = meta["migrate_state"](state, 1)
    assert [p["name"] for p in migrated["inputs"]] == ["A", "D"]


def test_signal_generator_emits_the_chosen_waveform():
    from weave.plugins.numpy.nodes.signal_generator import NumpySignalGeneratorNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpySignalGeneratorNode)
    signal, time = node.request_data("signal"), node.request_data("time")
    assert signal.shape == time.shape == (1000,)
    np.testing.assert_allclose(signal, np.sin(2 * np.pi * time))
    assert node.displays["status"] == "Generated: sine\nShape: (1000)"
    node.set_param("signal_type", "square")
    node.set_param("n_samples", 4)
    node.set_param("sample_rate", 4.0)
    node.set_param("duty_cycle", 0.25)
    np.testing.assert_allclose(node.request_data("signal"), [1, -1, -1, -1])
    # An input drives its parameter over the control.
    _feed(node, "amplitude", 2.0)
    np.testing.assert_allclose(node.request_data("signal"), [2, -2, -2, -2])


def test_signal_generator_shows_only_the_rows_a_signal_uses():
    from weave.plugins.numpy.nodes.signal_generator import NumpySignalGeneratorNode

    by_name = {c.name: c for c in NumpySignalGeneratorNode.controls if getattr(c, "name", None)}
    assert "ramp" not in by_name["frequency"].show_values()
    assert set(by_name["duty_cycle"].show_values()) == {"square", "pulse"}
    assert set(by_name["f_end"].show_values()) == {"chirp_linear", "chirp_exp"}
    assert by_name["amplitude"].show_values() == ()
    labels = [label for label, _ in by_name["signal_type"].pairs()]
    assert not any(label.startswith("──") for label in labels)  # no headers


def test_signal_generator_2d_shifts_each_row():
    from weave.plugins.numpy.nodes.signal_generator import NumpySignalGenerator2DNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpySignalGenerator2DNode)
    node.set_param("n_signals", 3)
    node.set_param("n_samples", 5)
    node.set_param("phase_shift_row", np.pi / 2)
    signal, time = node.request_data("signal"), node.request_data("time")
    assert signal.shape == (3, 5)
    np.testing.assert_allclose(signal[1], np.sin(2 * np.pi * time + np.pi / 2))
    node.set_param("signal_type", "ramp")  # no phase: every row alike
    node.set_param("offset", 1.5)
    np.testing.assert_allclose(node.request_data("signal"),
                               np.tile([1.5, 1.75, 2.0, 2.25, 2.5], (3, 1)))
    assert node.displays["status"] == "2D Signal Generated\nShape: (3×5)"
    node.set_param("signal_type", "noise_pink")
    assert node.request_data("signal").std(axis=1) == pytest.approx([1.0] * 3)


def _signal_keys():
    from weave.plugins.numpy.nodes.signal_generator import _SIGNALS
    return [key for _label, key in _SIGNALS]


@pytest.mark.parametrize("sig_type", _signal_keys())
def test_signal_generator_generates_every_listed_signal(sig_type):
    from weave.plugins.numpy.nodes.signal_generator import NumpySignalGeneratorNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpySignalGeneratorNode)
    node.set_param("signal_type", sig_type)
    node.set_param("n_samples", 256)
    node.set_param("phase", 1.0)       # the step sits at 1/2π of the window
    node.set_param("frequency", 10.0)  # a few cycles in the 0.255 s window
    signal = node.request_data("signal")
    assert signal.shape == (256,)
    assert np.isfinite(signal).all()
    assert signal.std() > 0.05, "not just the offset"
    assert node.displays["status"] == f"Generated: {sig_type}\nShape: (256)"


def _unit(sig_type, n=5, sr=4.0, **params):
    """The 1-D signal for *params*, with n samples over (n-1)/sr seconds."""
    from weave.plugins.numpy.nodes.signal_generator import NumpySignalGeneratorNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpySignalGeneratorNode)
    for name, value in dict(signal_type=sig_type, n_samples=n, sample_rate=sr,
                            **params).items():
        node.set_param(name, value)
    return node.request_data("time"), node.request_data("signal")


def test_signal_generator_periodic_and_transient_values():
    # t = 0, .25, .5, .75, 1 s; one cycle per second.
    _t, fall = _unit("sawtooth_fall")
    np.testing.assert_allclose(fall, [1, 0.5, 0, -0.5, 1])
    _t, pulse = _unit("pulse", duty_cycle=0.25)
    np.testing.assert_allclose(pulse, [1, 0, 0, 0, 1])
    _t, step = _unit("step", phase=np.pi)              # at half the window
    np.testing.assert_allclose(step, [0, 0, 1, 1, 1])
    _t, ramp = _unit("ramp", amplitude=2.0)
    np.testing.assert_allclose(ramp, [0, 0.5, 1, 1.5, 2])
    _t, decay = _unit("exp_decay", width=0.25)         # tau = 0.25 s
    np.testing.assert_allclose(decay, np.exp(-np.arange(5)))
    _t, rise = _unit("exp_rise", width=0.25)
    np.testing.assert_allclose(rise, 1 - np.exp(-np.arange(5)))


def test_signal_generator_envelopes_peak_in_the_middle():
    for sig_type in ("gaussian", "sinc"):
        _t, sig = _unit(sig_type, n=101, sr=100.0, frequency=1e-9)
        assert sig[50] == pytest.approx(1.0)
        assert abs(sig[0]) < 0.1 and abs(sig[-1]) < 0.1


def test_signal_generator_chirps_sweep_from_start_to_end_frequency():
    from weave.plugins.numpy.nodes.signal_generator import _shape

    t = np.linspace(0.0, 1.0, 100_001)
    expected = {"chirp_linear": lambda s: 10.0 + 30.0 * s,
                "chirp_exp": lambda s: 10.0 * 4.0 ** s}
    for sig_type, f_at in expected.items():
        sig = _shape(sig_type, t, 0.0, t.shape, freq=10.0, duty=0.5, width=0.1, f_end=40.0)
        assert sig[0] == pytest.approx(0.0, abs=1e-9)
        # Zero crossings are half a period apart: the local frequency
        # between two of them matches the sweep at their midpoint.
        crossings = t[1:][np.diff(np.signbit(sig))]
        for a, b in ((crossings[0], crossings[1]), (crossings[-2], crossings[-1])):
            assert 1.0 / (2 * (b - a)) == pytest.approx(f_at((a + b) / 2), rel=0.01)
        assert f_at(crossings[-1]) == pytest.approx(40.0, rel=0.05)


def test_signal_generator_pink_noise_falls_off_with_frequency():
    from weave.plugins.numpy.nodes.signal_generator import _pink_noise

    np.random.seed(0)
    noise = _pink_noise((64, 4096))
    power = (np.abs(np.fft.rfft(noise, axis=-1)) ** 2).mean(axis=0)
    f = np.fft.rfftfreq(4096)
    slope = np.polyfit(np.log(f[10:]), np.log(power[10:]), 1)[0]
    assert slope == pytest.approx(-1.0, abs=0.15)
    assert noise.std(axis=-1) == pytest.approx(np.ones(64))


def test_range_nd_grows_ranges_per_dimension_and_combines_them():
    from weave.plugins.numpy.nodes.range_nd import NumpyRangeNDNode
    from weave.spec.headless import instantiate

    node = instantiate(NumpyRangeNDNode)
    assert node.facts == {"dims": 1}
    assert node.request_data("array").shape == (10,)  # shape fill: zeros
    node.set_param("dims", 2)
    assert node.facts == {"dims": 2}
    assert node.layout.control("Num 1").show_values() == ("linspace",)
    node.set_param("Stop 0", 3.0)
    node.set_param("Stop 1", 2.0)
    node.set_param("result_mode", "outer")
    np.testing.assert_array_equal(node.request_data("array"),
                                  np.multiply.outer([0, 1, 2], [0, 1]))
    node.set_param("gen_mode", "linspace")
    node.set_param("Num 0", 3)
    node.set_param("Num 1", 4)
    node.set_param("result_mode", "meshgrid_stack")
    assert node.request_data("array").shape == (2, 3, 4)
    assert node.displays["status"] == "Shape: (2×3×4)\nDtype: float64"
    node.set_param("result_mode", "shape_fill")
    node.set_param("fill_type", "full")
    node.set_param("fill_value", 7.0)
    np.testing.assert_array_equal(node.request_data("array"), np.full((3, 4), 7.0))


def test_range_nd_restores_a_graph_saved_by_the_hand_written_node():
    _app()
    from weave.plugins.numpy.nodes.range_nd import NumpyRangeNDNode
    from weave.spec.registration import canvas_class
    cls = canvas_class(NumpyRangeNDNode)
    node, again = cls(), cls()
    try:
        state = node.get_state()
        state.pop("structure", None)
        state["range_nd_meta"] = {"num_dims": 2, "params": {}}
        state["widget_data"].update({"dims": 2, "Stop 1": 4.0, "Num 1": 6})
        again.restore_state(state)
        assert again.facts == {"dims": 2}
        assert [p.name for p in again.inputs][:5] == ["dims", "Start 0", "Stop 0", "Step 0", "Num 0"]
        assert again._widget_core.get_port_value("Stop 1") == 4.0
        assert again._widget_core.get_port_value("Num 1") == 6
    finally:
        node.cleanup()
        again.cleanup()


@pytest.mark.parametrize("a, rows", [
    (np.float64(2.5), [["2.5"]]),
    (np.array([1, 2]), [["1"], ["2"]]),                       # 1-D: one column
    (np.array([[1 / 3, 2.0]]), [["0.333333", "2"]]),
    (np.arange(8).reshape(2, 2, 2), [["0", "1", "2", "3"], ["4", "5", "6", "7"]]),
    (np.array([1 + 2j]), [["(1+2j)"]]),
])
def test_table_view_lays_out_arrays_like_the_hand_written_table(a, rows):
    from weave.plugins.numpy.nodes.tableview import NumpyTableViewNode
    from weave.spec.headless import instantiate
    from weave.widgets.table_source import table_source

    node = instantiate(NumpyTableViewNode)
    _feed(node, "A", a)
    node.request_data("table_data")
    shown = node.displays["table_data"]
    assert isinstance(shown, np.ndarray), "the data itself, not rows of text"
    source = table_source(shown)
    assert (source.rows, source.cols) == (len(rows), len(rows[0]))
    assert source.window(0, 100, 0, 100) == rows
    assert source.columns() == [str(c) for c in range(len(rows[0]))]
    assert [[source.cell(r, c) for c in range(source.cols)] for r in range(source.rows)] == rows


def test_table_view_shows_a_large_array_whole_without_copying_it():
    from weave.plugins.numpy.nodes.tableview import NumpyTableViewNode
    from weave.spec.headless import instantiate
    from weave.widgets.table_source import table_source

    a = np.arange(1_000_000 * 3, dtype=np.float64).reshape(1_000_000, 3)
    node = instantiate(NumpyTableViewNode)
    _feed(node, "A", a)
    node.request_data("table_data")
    shown = node.displays["table_data"]
    assert np.shares_memory(shown, a), "no copy on the way to the display"
    source = table_source(shown)
    assert (source.rows, source.cols) == (1_000_000, 3)
    assert source.window(999_999, 10, 1, 10) == [["3e+06", "3e+06"]]
    assert source.cell(2, 0) == "6"
