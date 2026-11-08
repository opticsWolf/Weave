# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Alias ports on a group (docs/NODE_GROUPS_PLAN.md phase 3).

A group's ports stand in for its members' exposed ports.  Traces stay on
the member ports and are drawn to the group's; wiring to a group port
wires the member port, so a trace only ever joins real ports.
"""

from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from interaction_harness import drag, make_canvas_and_view, pump  # noqa: E402
from PySide6.QtCore import QAbstractAnimation, QDeadlineTimer, QPointF  # noqa: E402
from test_group_ops import _Double, _quiet, _Sink, _Source  # noqa: E402

from weave.group.ops import group_nodes, ungroup  # noqa: E402
from weave.group.ports import is_group_port  # noqa: E402
from weave.node.port import NodePort  # noqa: E402
from weave.node.port_utils import ConnectionFactory, PortUtils  # noqa: E402


@pytest.fixture
def rig():
    """Source → Double → Sink, plus a free Sink; nothing grouped yet."""
    canvas, view = make_canvas_and_view()
    src, dbl, sink, spare = _Source(), _Double(), _Sink(), _Sink()
    canvas.add_node(src, (0, 0))
    canvas.add_node(dbl, (300, 20))
    canvas.add_node(sink, (700, 0))
    canvas.add_node(spare, (700, 300))
    inner = ConnectionFactory.create(canvas, src.outputs[0], dbl.inputs[0])
    outer = ConnectionFactory.create(canvas, dbl.outputs[0], sink.inputs[0])
    pump(100)
    _quiet(canvas)
    canvas.undo_manager.clear()
    yield canvas, view, src, dbl, sink, spare, inner, outer
    canvas.undo_manager.clear()
    view.close()


def _ends(trace):
    path = trace.path()
    return (trace.mapToScene(path.pointAtPercent(0.0)),
            trace.mapToScene(path.pointAtPercent(1.0)))


def _toggle_minimize(node) -> None:
    """Minimize or expand *node* and wait out the animation."""
    node.toggle_minimize()
    deadline = QDeadlineTimer(2000)
    while (node._anim.state() == QAbstractAnimation.State.Running
           and not deadline.hasExpired()):
        pump(10)
    pump(10)

def _near(a: QPointF, b: QPointF, tol: float = 1.0) -> bool:
    return abs(a.x() - b.x()) <= tol and abs(a.y() - b.y()) <= tol


# ── The ports ───────────────────────────────────────────────────────

def test_group_ports_alias_the_exposed_member_ports(rig):
    canvas, _view, src, dbl, _sink, _spare, _inner, _outer = rig
    group = group_nodes(canvas, [src, dbl])
    pump(50)

    # src.out and dbl.in are wired to each other: internal.
    assert group.inputs == []
    assert [p._stands_for for p in group.outputs] == [dbl.outputs[0]]
    alias = group.outputs[0]
    assert is_group_port(alias) and type(alias) is NodePort
    assert group.entry_of(alias).port == "out"
    assert alias.name == "Double · out"
    assert dbl.outputs[0]._alias is alias
    assert src.outputs[0]._alias is None
    assert PortUtils.resolve_alias(alias) is dbl.outputs[0]


def test_an_output_feeding_inside_and_outside_stays_exposed(rig):
    canvas, _view, src, dbl, _sink, spare, _inner, _outer = rig
    ConnectionFactory.create(canvas, src.outputs[0], spare.inputs[0])
    group = group_nodes(canvas, [src, dbl])
    pump(50)
    assert {p._stands_for for p in group.outputs} == {src.outputs[0], dbl.outputs[0]}


def test_outside_traces_end_at_the_group_port(rig):
    canvas, _view, src, dbl, sink, _spare, _inner, outer = rig
    group = group_nodes(canvas, [src, dbl])
    pump(50)

    start, end = _ends(outer)
    assert _near(start, group.outputs[0].get_scene_center())
    assert _near(end, sink.inputs[0].get_scene_center())
    # The trace itself is unchanged: still the member port's.
    assert outer.source is dbl.outputs[0]
    assert outer in dbl.outputs[0].connected_traces
    assert group.outputs[0].connected_traces == []


def test_an_input_alias_carries_the_outside_trace(rig):
    canvas, _view, src, dbl, sink, _spare, inner, _outer = rig
    group = group_nodes(canvas, [dbl, sink])
    pump(50)

    assert [p._stands_for for p in group.inputs] == [dbl.inputs[0]]
    assert group.outputs == []
    _start, end = _ends(inner)
    assert _near(end, group.inputs[0].get_scene_center())


def test_moving_the_group_moves_the_trace_ends(rig):
    canvas, _view, src, dbl, _sink, _spare, _inner, outer = rig
    group = group_nodes(canvas, [src, dbl])
    pump(50)

    group.setPos(group.pos() + QPointF(40, 120))
    pump(50)
    start, _end = _ends(outer)
    assert _near(start, group.outputs[0].get_scene_center())


def test_a_minimized_group_chains_to_its_summary_ports(rig):
    canvas, _view, src, dbl, _sink, _spare, _inner, outer = rig
    group = group_nodes(canvas, [src, dbl])
    pump(50)

    _toggle_minimize(group)
    assert dbl.outputs[0].get_visual_target() is group._summary_output
    start, _end = _ends(outer)
    assert _near(start, group._summary_output.get_scene_center())

    _toggle_minimize(group)
    assert dbl.outputs[0].get_visual_target() is group.outputs[0]
    start, _end = _ends(outer)
    assert _near(start, group.outputs[0].get_scene_center())


# ── Wiring through a group port ─────────────────────────────────────

def test_wiring_to_a_group_port_wires_the_member(rig):
    canvas, _view, src, dbl, _sink, spare, _inner, _outer = rig
    group = group_nodes(canvas, [src, dbl])
    pump(50)

    trace = ConnectionFactory.create(canvas, group.outputs[0], spare.inputs[0])
    assert trace is not None
    assert trace.source is dbl.outputs[0] and trace.target is spare.inputs[0]
    assert trace in dbl.outputs[0].connected_traces
    assert group.outputs[0].connected_traces == []


def test_dragging_onto_a_group_port_wires_the_member(rig):
    canvas, _view, src, dbl, sink, _spare, inner, _outer = rig
    group = group_nodes(canvas, [dbl, sink])
    pump(50)
    inner.remove_from_scene()
    pump(20)
    assert not dbl.inputs[0].connected_traces

    drag(canvas, src.outputs[0].get_scene_center(),
         group.inputs[0].get_scene_center())
    pump(50)
    traces = dbl.inputs[0].connected_traces
    assert len(traces) == 1 and traces[0].source is src.outputs[0]


def test_dragging_from_a_group_port_wires_the_member(rig):
    canvas, _view, src, dbl, _sink, spare, _inner, _outer = rig
    group = group_nodes(canvas, [src, dbl])
    pump(50)

    drag(canvas, group.outputs[0].get_scene_center(),
         spare.inputs[0].get_scene_center())
    pump(50)
    traces = spare.inputs[0].connected_traces
    assert len(traces) == 1 and traces[0].source is dbl.outputs[0]


def test_group_ports_do_not_wire_to_each_other(rig):
    canvas, _view, src, dbl, _sink, _spare, _inner, _outer = rig
    extra = _Double()                       # its input is free, so exposed
    canvas.add_node(extra, (300, 300))
    group = group_nodes(canvas, [src, dbl, extra])
    pump(50)

    group_in = next(p for p in group.inputs if p._stands_for is extra.inputs[0])
    group_out = next(p for p in group.outputs if p._stands_for is dbl.outputs[0])
    assert not PortUtils.are_compatible(group_out, group_in)
    assert ConnectionFactory.create(canvas, group_out, group_in) is None


# ── Hidden and visible ──────────────────────────────────────────────

def test_a_hidden_entry_has_a_hidden_port_through_minimize(rig):
    canvas, _view, src, dbl, _sink, _spare, _inner, _outer = rig
    group = group_nodes(canvas, [src, dbl])
    spec = ungroup(canvas, group)
    spec.ports[0].visible = False
    group = group_nodes(canvas, [src, dbl], spec)
    pump(50)

    alias = group.outputs[0]
    assert not alias.isVisible()
    _toggle_minimize(group)
    _toggle_minimize(group)
    assert not alias.isVisible()


def test_alias_ports_hide_with_the_minimized_group(rig):
    canvas, _view, src, dbl, _sink, _spare, _inner, _outer = rig
    group = group_nodes(canvas, [src, dbl])
    pump(50)
    alias = group.outputs[0]
    assert alias.isVisible()
    _toggle_minimize(group)
    assert not alias.isVisible()
    _toggle_minimize(group)
    assert alias.isVisible()


# ── Ungrouping and disconnecting ────────────────────────────────────

def test_ungroup_returns_the_traces_to_the_members(rig):
    canvas, _view, src, dbl, sink, _spare, _inner, outer = rig
    group = group_nodes(canvas, [src, dbl])
    pump(50)
    ungroup(canvas, group)
    pump(50)

    assert dbl.outputs[0]._alias is None
    start, end = _ends(outer)
    assert _near(start, dbl.outputs[0].get_scene_center())
    assert _near(end, sink.inputs[0].get_scene_center())


def test_disconnecting_a_group_removes_outside_traces_only(rig):
    canvas, _view, src, dbl, sink, _spare, inner, _outer = rig
    group = group_nodes(canvas, [src, dbl])
    pump(50)
    canvas.clearSelection()
    group.setSelected(True)
    assert canvas._context_menu_provider.cmd_disconnect_selected() == 1
    pump(50)
    _quiet(canvas)

    assert not sink.inputs[0].connected_traces
    assert not dbl.outputs[0].connected_traces
    assert inner in dbl.inputs[0].connected_traces            # internal kept
