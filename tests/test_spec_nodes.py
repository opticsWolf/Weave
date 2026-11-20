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
    "weave.library.long_task", "weave.library.markdown",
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
