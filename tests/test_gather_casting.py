# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Casting at the gather site -- step 3 of docs/PORT_CASTING_AUDIT.md.

The cast table spent its whole life answering only *"may these two ports
connect?"*: ``PortType.cast_value()`` had no callers, so a value crossed
a wire between two different types untouched.  ``_gather_inputs`` now
applies the table.  It is on by default; ``WEAVE_PORT_CASTS=0`` and
``set_port_casts_enabled()`` turn it off, which is how a graph that
behaves unexpectedly gets bisected against the change.

Two properties matter more than the conversion itself.  With casting
off nothing may change at all, because that is what makes the opt-out
worth having.  And ``None`` is never converted, because at this site it
means four different things -- unconnected, disabled upstream, a failed
widget read, and occasionally a real value -- of which only the last is
data.
"""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import pytest  # noqa: E402


def _process_events(app, ms: int = 80) -> None:
    from PySide6.QtCore import QEventLoop, QTimer

    loop = QEventLoop()
    QTimer.singleShot(ms, loop.quit)
    loop.exec()


def _make_app():
    from PySide6.QtWidgets import QApplication

    return QApplication.instance() or QApplication([])


@pytest.fixture
def casting_on():
    """Turn casting on for one test and put it back afterwards."""
    from weave.node.port_registry import set_port_casts_enabled

    previous = set_port_casts_enabled(True)
    try:
        yield
    finally:
        set_port_casts_enabled(previous)


@pytest.fixture
def casting_off():
    """The other direction, stated rather than assumed.

    The whole suite is meant to be runnable with ``WEAVE_PORT_CASTS=0``
    as well as with the default -- that is how the blast radius stays
    measurable -- so a test about the off behaviour must set it rather
    than inherit whatever the environment happens to say.
    """
    from weave.node.port_registry import set_port_casts_enabled

    previous = set_port_casts_enabled(False)
    try:
        yield
    finally:
        set_port_casts_enabled(previous)


def _wire(canvas, datatype_out, datatype_in, value):
    """A two-node graph: a source emitting *value*, and a sink recording it."""
    from weave.node.base import BaseControlNode
    from weave.node.port_utils import ConnectionFactory

    class Source(BaseControlNode):
        def __init__(self):
            super().__init__("Source")
            self.add_output("out", datatype=datatype_out)
            self.value = value

        def compute(self, inputs):
            return {"out": self.value}

    class Sink(BaseControlNode):
        def __init__(self):
            super().__init__("Sink")
            self.add_input("in", datatype=datatype_in)
            self.add_output("out", datatype="any")
            self.seen = []

        def compute(self, inputs):
            self.seen.append(inputs.get("in"))
            return {"out": None}

    src, sink = Source(), Sink()
    canvas.add_node(src, (0, 0))
    canvas.add_node(sink, (200, 0))
    trace = ConnectionFactory.create(canvas, src.outputs[0], sink.inputs[0])
    assert trace is not None, f"{datatype_out} -> {datatype_in} must connect"
    return src, sink


def _canvas():
    from weave.canvas.core import Canvas
    from weave.evalcontext import get_eval_context

    canvas = Canvas()
    return canvas, get_eval_context(canvas)


# ── the flag ────────────────────────────────────────────────────────────

def test_casting_is_on_unless_the_environment_opts_out():
    """Step 5: casting is the default, and WEAVE_PORT_CASTS=0 is the escape.

    Asserted against the variable rather than the live flag, because the
    suite is deliberately run both ways.
    """
    import os

    from weave.node.port_registry import port_casts_enabled

    if os.environ.get("WEAVE_PORT_CASTS", "1") == "0":
        assert not port_casts_enabled(), "the opt-out must be honoured"
    else:
        assert port_casts_enabled(), "on is the default"


def test_with_the_flag_off_the_value_is_untouched(casting_off):
    app = _make_app()
    canvas, _ = _canvas()
    _, sink = _wire(canvas, "list", "tuple", [1, 2, 3])
    _process_events(app)

    assert sink.seen, "the sink must have evaluated"
    assert sink.seen[-1] == [1, 2, 3]
    assert isinstance(sink.seen[-1], list), "no conversion with the flag off"


# ── conversion ──────────────────────────────────────────────────────────

def test_a_class_a_rule_converts(casting_on):
    app = _make_app()
    canvas, _ = _canvas()
    _, sink = _wire(canvas, "list", "tuple", [1, 2, 3])
    _process_events(app)

    assert sink.seen[-1] == (1, 2, 3)
    assert isinstance(sink.seen[-1], tuple)


def test_a_class_b_rule_passes_the_value_through(casting_on):
    """The wire is legal and the value is not a repr of itself."""
    app = _make_app()
    canvas, _ = _canvas()
    _, sink = _wire(canvas, "dict", "string", {"a": 1})
    _process_events(app)

    assert sink.seen[-1] == {"a": 1}, "Dict -> String used to hand over str(d)"


def test_an_identical_pair_is_not_disturbed(casting_on):
    app = _make_app()
    canvas, _ = _canvas()
    value = [1, 2, 3]
    _, sink = _wire(canvas, "list", "list", value)
    _process_events(app)

    assert sink.seen[-1] is value, "identity must not copy"


# ── None ────────────────────────────────────────────────────────────────

def test_none_is_never_converted(casting_on):
    """51 of 77 converters raise on None and 26 fabricate a value."""
    app = _make_app()
    canvas, ctx = _canvas()
    from weave.node.enums import NodeState

    _, sink = _wire(canvas, "string", "regex", None)
    _process_events(app)

    assert sink.seen[-1] is None, "absence must stay absence"
    assert sink._state != NodeState.ERROR, (
        "String -> Regex is re.compile(None), which raises -- an unwired "
        "typed port must not become an ERROR")
    assert ctx.is_idle


# ── failure ─────────────────────────────────────────────────────────────

def test_a_converter_that_raises_puts_the_node_in_error(casting_on):
    app = _make_app()
    canvas, ctx = _canvas()
    from weave.node.enums import NodeState
    from weave.node.port_registry import PortCastError

    _, sink = _wire(canvas, "json", "dict", "definitely not json")
    _process_events(app)

    assert sink._state == NodeState.ERROR
    assert isinstance(sink.last_error[0], PortCastError)
    assert "JSON -> Dict" in str(sink.last_error[0]), (
        "the message must name the wire; the original says only "
        "'Expecting value: line 1 column 1'")
    assert sink.last_error[0].__cause__ is not None, "the original is kept"
    assert ctx.is_idle, "a cast failure must not leak the fence"
    assert not sink.seen, "compute() must not run on a failed gather"


def test_the_flag_can_be_turned_back_off_mid_session(casting_on):
    """It is read per value, not captured, so a graph runs both ways."""
    app = _make_app()
    canvas, _ = _canvas()
    from weave.node.port_registry import set_port_casts_enabled

    src, sink = _wire(canvas, "list", "tuple", [1, 2])
    _process_events(app)
    assert sink.seen[-1] == (1, 2)

    set_port_casts_enabled(False)
    src.set_dirty("flag_changed")
    _process_events(app)
    assert sink.seen[-1] == [1, 2]
