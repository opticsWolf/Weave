# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

``Action`` controls and ``on_finished`` hosted by the Rust engine (C2,
manifest step C2 / plan R9).

* **Parity.**  The same script of presses and runs gives the same
  values, displays, button labels, enabled flags, activity indicator,
  outputs and number of computes on ``RustGraph`` as on the Python
  headless host (``weave.spec.headless``), for a counter with every
  ``NodeUI`` call and for the bundled countdown timer.
* **Engine rules.**  A disabled button is refused; a handler that raises
  is re-raised with what it asked first applied; ``on_finished`` runs
  after a success only, a raising one fails the evaluation, and an
  ``execute`` from inside it only marks the node dirty; a button works
  while a job holds the kernel.
* **Document and surfaces.**  A press's control edits are one undo step;
  a surface presses through the engine and follows the labels and flags
  the handler set.

Skipped when the extension is not built (``rust/crates/weave-py``).
"""
from __future__ import annotations

import threading
from typing import Any, ClassVar, Dict, List

import pytest

weave_rs = pytest.importorskip("weave_rs")

from weave.engine.rust_backend import RustGraph  # noqa: E402
from weave.engine.rust_document import RustBindings, RustDocument  # noqa: E402
from weave.spec import (Action, Display, Execution, Float, Input, NodeDef,  # noqa: E402
                        NodeUI, Output)
from weave.spec.headless import instantiate  # noqa: E402


class _Counter(NodeDef):
    """Every ``NodeUI`` call, from buttons and from ``on_finished``."""

    node_class: ClassVar[str] = "Test"
    node_name: ClassVar[str] = "Hook counter"
    execution = Execution.ACTIVE
    inputs = (Input("x", "float"),)
    outputs = (Output("y", "float"),)
    controls = (
        Float("x", "X", default=1.0),
        Float("step", "Step", default=1.0),
        Display("status", "Status", default="idle"),
        Action("add", "Add", on_click="add"),
        Action("reset", "Reset", on_click="reset", enabled=False),
        Action("boom", "Boom", on_click="boom"),
    )

    def __init__(self) -> None:
        self.computes = 0
        self.finished: List[Any] = []
        self.execute_in_finished = False
        self.raise_in_finished = False

    def compute(self, inputs: Dict[str, Any], ctx: Any) -> Dict[str, Any]:
        self.computes += 1
        return {"y": float(inputs["x"]) * float(inputs["step"])}

    def add(self, ui: NodeUI) -> None:
        ui.set("x", ui.get("x") + ui.get("step"))
        ui.set_enabled("reset", True)
        ui.set_label("add", f"Add ({ui.get('x')})")
        ui.display("status", "added")
        ui.set_busy(True)
        ui.execute()

    def reset(self, ui: NodeUI) -> None:
        ui.set("x", 1.0)
        ui.set_enabled("reset", False)
        ui.set_label("add", "Add")
        ui.set_busy(False)

    def boom(self, ui: NodeUI) -> None:
        ui.display("status", "about to fail")
        raise ValueError("boom pressed")

    def on_finished(self, ui: NodeUI) -> None:
        self.finished.append(ui.cached("y"))
        ui.display("status", f"y = {ui.cached('y')}")
        if self.execute_in_finished:
            ui.execute()
        if self.raise_in_finished:
            raise RuntimeError("on_finished failed")


# ── the two hosts behind one face ───────────────────────────────────────

class _Python:
    """``SpecHeadlessNode``, read the way the parity check reads."""

    def __init__(self, defn: type) -> None:
        self.node = instantiate(defn)
        self.logic = self.node.logic

    def set(self, name: str, value: Any) -> None:
        self.node.set_param(name, value)

    def click(self, name: str) -> None:
        self.node.click(name)

    def run(self) -> None:
        self.node.request_data(self.node.outputs[0].name)

    def execute(self) -> None:
        self.node.execute()

    def view(self, controls: List[str], outputs: List[str]) -> Dict[str, Any]:
        params = self.node.params
        return {
            "values": {c: self.node.param(c) for c in controls},
            "displays": dict(self.node.displays),
            "labels": dict(params.labels),
            "enabled": {c: params.enabled[c] for c in params.enabled},
            "busy": self.node.busy,
            "cached": {o: self.node._get_cached_value(o) for o in outputs},
            "dirty": self.node._is_dirty,
        }


class _Rust:
    def __init__(self, defn: type) -> None:
        self.graph = RustGraph()
        self.node = self.graph.add(defn)
        assert not self.node.native

    def set(self, name: str, value: Any) -> None:
        self.node.set_param(name, value)

    def click(self, name: str) -> None:
        self.node.click(name)

    def run(self) -> None:
        self.node.request(self.graph.engine.outputs(self.node.id)[0][0])

    def execute(self) -> None:
        self.node.execute()

    def view(self, controls: List[str], outputs: List[str]) -> Dict[str, Any]:
        eng, nid = self.graph.engine, self.node.id
        params = eng.params(nid)
        return {
            "values": {c: self.node.param(c) for c in controls},
            "displays": dict(self.node.displays),
            "labels": self.node.labels,
            "enabled": {c: eng.is_enabled(nid, c) for c in params},
            "busy": self.node.busy,
            "cached": {o: self.node.cached(o) for o in outputs},
            "dirty": self.node.is_dirty,
        }


def _logic(host: Any) -> Any:
    """The definition instance the host runs (the engine's kernel holds it)."""
    if isinstance(host, _Python):
        return host.logic
    return _LOGIC[id(host)]


_LOGIC: Dict[int, Any] = {}


def _rust_counter() -> _Rust:
    """A ``_Rust`` host whose definition instance the test can reach."""
    made: List[Any] = []
    original = _Counter.__init__

    def spy(self: Any) -> None:
        original(self)
        made.append(self)

    _Counter.__init__ = spy  # type: ignore[method-assign]
    try:
        host = _Rust(_Counter)
    finally:
        _Counter.__init__ = original  # type: ignore[method-assign]
    _LOGIC[id(host)] = made[-1]
    return host


CONTROLS = ["x", "step"]
OUTPUTS = ["y"]


def _script(host: Any) -> List[Dict[str, Any]]:
    views = []
    host.run()
    views.append(host.view(CONTROLS, OUTPUTS))
    host.click("add")                 # set, enabled, label, display, busy, execute
    views.append(host.view(CONTROLS, OUTPUTS))
    host.set("step", 2.5)
    host.run()
    views.append(host.view(CONTROLS, OUTPUTS))
    host.click("add")
    views.append(host.view(CONTROLS, OUTPUTS))
    host.click("reset")               # enabled again by the first add
    host.run()
    views.append(host.view(CONTROLS, OUTPUTS))
    return views


def test_a_press_script_matches_the_python_host():
    python, rust = _Python(_Counter), _rust_counter()
    expected, got = _script(python), _script(rust)
    for step, (want, have) in enumerate(zip(expected, got, strict=True)):
        assert have == want, f"step {step}"
    assert _logic(rust).computes == _logic(python).computes
    assert _logic(rust).finished == _logic(python).finished


def test_the_countdown_timer_matches_the_python_host():
    from weave.library.countdown_timer import CountdownTimerNode
    CountdownTimerNode.TICK, tick = 0.001, CountdownTimerNode.TICK
    try:
        views = []
        for host in (_Python(CountdownTimerNode), _Rust(CountdownTimerNode)):
            host.set("duration", 0.01)
            before = host.view(["duration"], ["finished"])
            host.click("btn_start_pause")   # runs to the end: threaded runs synchronously
            views.append((before, host.view(["duration"], ["remaining", "progress", "finished"])))
        (py_before, py_after), (rs_before, rs_after) = views
        assert rs_before == py_before
        assert rs_after == py_after
        assert rs_after["displays"]["status_text"] == "Finished ✓"
        assert rs_after["labels"]["btn_start_pause"] == "Start"
        assert rs_after["cached"]["finished"] is True
    finally:
        CountdownTimerNode.TICK = tick


def test_a_disabled_button_is_refused_and_a_raising_handler_is_re_raised():
    rust = _rust_counter()
    with pytest.raises(RuntimeError, match="disabled"):
        rust.click("reset")
    assert rust.node.param("x") == 1.0
    with pytest.raises(ValueError, match="boom pressed"):
        rust.click("boom")
    # What it asked before raising stands, as on the Python host.
    assert rust.node.displays["status"] == "about to fail"
    with pytest.raises(KeyError):
        rust.click("x")


def test_on_finished_runs_after_a_success_and_a_raising_one_fails_the_evaluation():
    python, rust = _Python(_Counter), _rust_counter()
    for host in (python, rust):
        _logic(host).raise_in_finished = True
        host.run()
    assert rust.node.state == python.node._state.name == "ERROR"
    assert rust.node.last_error[0] == "on_finished failed"
    assert _logic(rust).finished == _logic(python).finished == [1.0]


def test_a_pulse_from_on_finished_reloads_a_loader_in_the_engine(tmp_path):
    """``ui.pulse`` through the Rust engine: the saver's ``on_saved`` wakes
    the loader on its ``reload`` input, as on the Python host."""
    from weave.library.advanced_text_files import (AdvancedTextLoaderNode,
                                                   AdvancedTextSaverNode)
    target = tmp_path / "out.txt"
    target.write_text("old", encoding="utf-8")
    graph = RustGraph()
    text = graph.add_source([("out", "string")], values={"out": "new text"})
    save, load = graph.add(AdvancedTextSaverNode), graph.add(AdvancedTextLoaderNode)
    graph.connect(text, "out", save, "text")
    graph.connect(save, "on_saved", load, "reload")
    save.set_param("filepath", str(target))
    save.set_param("auto_save", False)
    load.set_param("filepath", str(target))
    assert load.request("text") == "old"
    assert not load.is_dirty

    save.click("btn_save")
    assert target.read_text(encoding="utf-8") == "new text"
    assert save.displays["status"] == "Saved 8 chars."
    assert load.is_dirty, "on_saved pulsed the loader"
    assert load.request("text") == "new text"


def test_execute_from_on_finished_only_marks_the_node_dirty():
    python, rust = _Python(_Counter), _rust_counter()
    for host in (python, rust):
        _logic(host).execute_in_finished = True
        host.run()
    assert _logic(rust).computes == _logic(python).computes == 1
    assert rust.node.is_dirty and python.node._is_dirty


def test_a_button_works_while_a_job_holds_the_kernel():
    rust = _rust_counter()
    eng, nid = rust.graph.engine, rust.node.id
    job = eng.prepare(nid)
    assert job is not None and eng.is_dirty(nid)
    pressed = threading.Event()

    def press() -> None:
        rust.click("add")      # its execute only marks the computing node dirty
        pressed.set()

    press()
    assert pressed.is_set() and rust.node.param("x") == 2.0
    assert rust.node.labels["add"] == "Add (2.0)"
    job.run()
    eng.finish(job)
    assert _logic(rust).computes == 1
    assert rust.node.is_dirty, "the edit made while computing still needs a run"


def test_a_document_press_is_one_undo_step():
    doc = RustDocument()
    uid = doc.add(_Counter)
    doc.settle()
    assert doc.press(uid, "add") == "collected"
    doc.settle()
    assert doc.next_undo_label == "Press 'Add'"
    assert doc.param(uid, "x") == 2.0
    nid = doc.node_id(uid)
    assert doc.engine.is_enabled(nid, "reset")
    doc.undo()
    doc.settle()
    assert doc.param(uid, "x") == 1.0
    doc.redo()
    doc.settle()
    assert doc.param(uid, "x") == 2.0
    assert doc.press(uid, "reset") == "collected"     # x back to 1.0
    doc.settle()
    assert doc.param(uid, "x") == 1.0
    # A press that edits nothing records nothing (x is 1.0 already).
    doc.engine.set_enabled(nid, "reset", True)
    depth = doc.undo_depth
    assert doc.press(uid, "reset") is None
    doc.settle()
    assert doc.undo_depth == depth


def test_a_surface_presses_through_the_engine_and_follows_the_handler():
    doc = RustDocument()
    doc.engine.record_events(True)
    uid = doc.add(_Counter)
    doc.settle()
    bindings = RustBindings(doc)
    events: List[Dict[str, Any]] = []
    view = bindings.open(uid, on_event=events.append)
    assert view.params["reset"]["enabled"] is False, "built greyed out"
    assert view.params["add"]["role"] == "ACTION" and view.value("add") == "Add"
    with pytest.raises(ValueError, match="disabled"):
        view.press("reset")
    with pytest.raises(ValueError, match="read-only"):
        view.write("add", "renamed")
    view.press("add")
    assert view.value("add") == "Add (2.0)"
    assert view.params["reset"]["enabled"] is True
    assert view.value("x") == 2.0
    assert any(e["type"] == "display" and e["name"] == "status" for e in events)
    view.press("reset")
    assert view.value("x") == 1.0 and view.params["reset"]["enabled"] is False


def test_buttons_are_not_saved_and_come_back_as_declared():
    rust = _rust_counter()
    rust.click("add")
    data = rust.graph.save()
    widget_data = data["nodes"][0]["state"]["widget_data"]
    assert set(widget_data) == {"x", "step"}
    loaded = RustGraph.load(data, [_Counter])
    node = loaded.nodes[0]
    assert node.param("x") == 2.0
    assert node.labels == {"add": "Add", "reset": "Reset", "boom": "Boom"}
    assert not node.is_enabled("reset")
