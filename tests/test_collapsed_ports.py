# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The minimize button's three steps.

A click collapses the node's ports into the summary ports at the ends of
its header, keeping the body and its widgets; the next click minimizes
it; the third brings the full node back.  Undo walks the same steps
back, and a saved node keeps its ports collapsed.
"""

from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from interaction_harness import make_canvas_and_view, press, pump, release  # noqa: E402
from PySide6.QtCore import QAbstractAnimation, QDeadlineTimer, Qt  # noqa: E402
from test_group_ops import _Double, _quiet, _Sink, _Source  # noqa: E402

from weave.group.model import GroupSpec  # noqa: E402
from weave.group.ops import group_nodes  # noqa: E402
from weave.node.port_utils import ConnectionFactory  # noqa: E402


@pytest.fixture
def rig():
    """Source → Double → Sink, Double in the middle."""
    canvas, view = make_canvas_and_view()
    src, dbl, sink = _Source(), _Double(), _Sink()
    canvas.add_node(src, (0, 0))
    canvas.add_node(dbl, (300, 20))
    canvas.add_node(sink, (700, 0))
    ConnectionFactory.create(canvas, src.outputs[0], dbl.inputs[0])
    ConnectionFactory.create(canvas, dbl.outputs[0], sink.inputs[0])
    pump(100)
    _quiet(canvas)
    canvas.undo_manager.clear()
    view.centerOn(dbl)
    pump(20)
    yield canvas, dbl
    canvas.undo_manager.clear()
    view.close()


def _settle(node) -> None:
    deadline = QDeadlineTimer(2000)
    while (node._anim.state() == QAbstractAnimation.State.Running
           and not deadline.hasExpired()):
        pump(10)
    pump(10)


# What the scene gets for a Shift press: the view adds Ctrl for selection.
SHIFT = Qt.KeyboardModifier.ShiftModifier | Qt.KeyboardModifier.ControlModifier
CTRL = Qt.KeyboardModifier.ControlModifier


def _click_minimize(canvas, node, mods=Qt.KeyboardModifier.NoModifier) -> None:
    btn = node.header.buttons()[0]
    pos = btn.mapToScene(btn.boundingRect().center())
    press(canvas, pos, modifiers=mods)
    pump(10)
    release(canvas, pos, pos, modifiers=mods)
    _settle(node)
    _quiet(canvas)


def _step(node) -> str:
    if node.is_minimized:
        return "minimized"
    return "collapsed" if node.ports_collapsed else "full"


def _ports_shown(node):
    return [p.isVisible() for p in node.inputs + node.outputs]


def _summaries_shown(node):
    return [node._summary_input.isVisible(), node._summary_output.isVisible()]


def test_the_button_cycles_full_collapsed_minimized_full(rig):
    canvas, node = rig
    full_h = node._total_height
    steps = []
    for _ in range(3):
        _click_minimize(canvas, node)
        steps.append(_step(node))
    assert steps == ["collapsed", "minimized", "full"]
    assert node._total_height == pytest.approx(full_h, abs=0.5)
    assert all(_ports_shown(node)) and not any(_summaries_shown(node))


def test_ctrl_click_steps_like_a_plain_click(rig):
    # Ctrl stays free for Ctrl+double-click, which clones the node.
    canvas, node = rig
    steps = []
    for _ in range(3):
        _click_minimize(canvas, node, CTRL)
        steps.append(_step(node))
    assert steps == ["collapsed", "minimized", "full"]


def test_shift_click_toggles_between_full_and_collapsed(rig):
    canvas, node = rig
    full_h = node._total_height
    steps = []
    for _ in range(3):
        _click_minimize(canvas, node, SHIFT)
        steps.append(_step(node))
    assert steps == ["collapsed", "full", "collapsed"]
    assert canvas.undo_manager.undo()
    _settle(node)
    _quiet(canvas)
    assert _step(node) == "full"
    assert node._total_height == pytest.approx(full_h, abs=0.5)


@pytest.mark.parametrize("collapsed", [False, True])
def test_shift_click_expands_a_minimized_node_to_collapsed(rig, collapsed):
    canvas, node = rig
    node.set_ports_collapsed(collapsed)
    _settle(node)
    node.toggle_minimize()
    _settle(node)
    assert _step(node) == "minimized"
    _click_minimize(canvas, node, SHIFT)
    assert _step(node) == "collapsed"
    assert node.body.isVisible() and not any(_ports_shown(node))


@pytest.mark.parametrize("collapsed, minimized",
                         [(True, False), (False, True), (True, True)])
def test_a_clone_expands_with_its_widgets(rig, collapsed, minimized):
    canvas, node = rig
    node.set_ports_collapsed(collapsed)
    _settle(node)
    if minimized:
        node.toggle_minimize()
        _settle(node)
    clone = canvas.clone_nodes([node])[0]
    pump(200)
    assert (clone.ports_collapsed, clone.is_minimized) == (collapsed, minimized)
    if minimized:
        clone.toggle_minimize()
        _settle(clone)
    clone.set_ports_collapsed(False)
    _settle(clone)
    assert clone.widget_host._proxy.isVisible()
    assert all(_ports_shown(clone)) and not any(_summaries_shown(clone))
    assert all(p._label.isVisible() for p in clone.inputs + clone.outputs)
    assert clone._total_height >= clone._calculate_expanded_min_size()[1] - 0.5


def test_collapsed_keeps_the_body_and_hides_the_ports(rig):
    canvas, node = rig
    full_h = node._total_height
    extent = node._port_area_extent()
    _click_minimize(canvas, node)
    assert not any(_ports_shown(node))
    assert all(_summaries_shown(node))
    assert node.body.isVisible() and node.widget_host.isVisible()
    assert node._total_height == pytest.approx(full_h - extent, abs=0.5)


@pytest.mark.parametrize("padding", [10, 16])
def test_collapsed_widgets_keep_the_body_padding_above_them(rig, padding):
    canvas, node = rig
    node._config['body_padding'] = padding
    node.update_geometry()
    _click_minimize(canvas, node)
    rect = node.widget_host.boundingRect()
    body_h = node._total_height - node.header.get_height()
    assert rect.top() == pytest.approx(padding)
    assert rect.left() == pytest.approx(padding)
    assert node._width - rect.right() == pytest.approx(padding)
    assert body_h - rect.bottom() == pytest.approx(padding, abs=0.5)


def test_traces_end_at_the_summary_ports_while_collapsed(rig):
    canvas, node = rig
    _click_minimize(canvas, node)
    assert node.inputs[0].get_visual_target() is node._summary_input
    assert node.outputs[0].get_visual_target() is node._summary_output
    trace = node.inputs[0].connected_traces[0]
    end = trace.mapToScene(trace.path().pointAtPercent(1.0))
    centre = node._summary_input.get_scene_center()
    assert abs(end.x() - centre.x()) <= 1 and abs(end.y() - centre.y()) <= 1


def test_undo_walks_the_steps_back(rig):
    canvas, node = rig
    full_h = node._total_height
    for _ in range(3):
        _click_minimize(canvas, node)
    seen = []
    for _ in range(3):
        assert canvas.undo_manager.undo()
        _settle(node)
        _quiet(canvas)
        seen.append(_step(node))
    assert seen == ["minimized", "collapsed", "full"]
    assert node.ports_collapsed is False
    assert node._total_height == pytest.approx(full_h, abs=0.5)


def test_a_hidden_port_stays_hidden_through_the_cycle(rig):
    canvas, node = rig
    node.add_input("extra", datatype="any")
    extra = node.inputs[1]
    node.set_port_visible(extra, False)
    for _ in range(3):
        _click_minimize(canvas, node)
    assert node.inputs[0].isVisible() and not extra.isVisible()


def test_a_port_added_while_collapsed_waits_to_show(rig):
    canvas, node = rig
    _click_minimize(canvas, node)
    port = node.add_input("late", datatype="any")
    assert not port.isVisible()
    node.set_ports_collapsed(False)
    _settle(node)
    assert port.isVisible() and port._label.isVisible()


def test_collapsed_ports_are_saved_and_restored(rig):
    canvas, node = rig
    _click_minimize(canvas, node)
    state = node.get_state()
    assert state["ports_collapsed"] is True
    node.set_ports_collapsed(False)
    _settle(node)
    node.restore_state(state)
    pump(20)
    assert node.ports_collapsed and not node.is_minimized
    assert not any(_ports_shown(node)) and all(_summaries_shown(node))


def test_a_full_node_saves_no_collapse_key(rig):
    _canvas, node = rig
    assert "ports_collapsed" not in node.get_state()


def test_a_group_collapses_and_keeps_it_in_its_spec(rig):
    canvas, node = rig
    src = next(n for n in canvas._node_manager.nodes if isinstance(n, _Source))
    group = group_nodes(canvas, [src, node])
    pump(50)
    group.set_ports_collapsed(True)
    _settle(group)
    assert group.outputs[0].get_visual_target() is group._summary_output
    # A member's port follows its alias to the group's summary port.
    assert node.outputs[0].get_visual_target() is group._summary_output
    spec = GroupSpec.from_dict(group.current_spec().to_dict())
    assert spec.ports_collapsed
    canvas.undo_manager.clear()
