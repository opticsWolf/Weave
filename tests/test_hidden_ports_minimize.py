# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Ports hidden on purpose stay hidden through minimize and expand.

Minimizing hides every port and expanding shows them again, but not a
port hidden with ``set_port_visible(port, False)``: that one stays
hidden until it is shown on purpose.  Group nodes hide the ports their
spec hides the same way.
"""

from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from interaction_harness import make_canvas_and_view, pump  # noqa: E402
from test_group_ops import _Double, _quiet, _Source  # noqa: E402
from test_group_ports import _toggle_minimize  # noqa: E402

from weave.group.ops import group_nodes  # noqa: E402


@pytest.fixture
def rig():
    canvas, view = make_canvas_and_view()
    node = _Double()
    node.add_input("extra", datatype="any")
    canvas.add_node(node, (0, 0))
    pump(50)
    _quiet(canvas)
    canvas.undo_manager.clear()
    yield canvas, node
    canvas.undo_manager.clear()
    view.close()


def test_a_hidden_port_stays_hidden_through_minimize(rig):
    _canvas, node = rig
    shown, hidden = node.inputs
    node.set_port_visible(hidden, False)
    assert not hidden.isVisible()

    _toggle_minimize(node)
    assert not shown.isVisible() and not hidden.isVisible()
    _toggle_minimize(node)
    assert shown.isVisible()
    assert not hidden.isVisible()


def test_hiding_a_port_while_minimized_holds_after_expand(rig):
    _canvas, node = rig
    _shown, hidden = node.inputs
    _toggle_minimize(node)
    node.set_port_visible(hidden, False)
    _toggle_minimize(node)
    assert not hidden.isVisible()


def test_showing_a_port_while_minimized_waits_for_expand(rig):
    _canvas, node = rig
    _shown, port = node.inputs
    node.set_port_visible(port, False)
    _toggle_minimize(node)
    node.set_port_visible(port, True)
    assert not port.isVisible()
    _toggle_minimize(node)
    assert port.isVisible()


def test_the_filter_hides_ports_through_minimize(rig):
    _canvas, node = rig
    node.set_ports_visible_by_filter(lambda p: p.name != "extra")
    _toggle_minimize(node)
    _toggle_minimize(node)
    assert [p.isVisible() for p in node.inputs] == [True, False]


def test_a_minimized_node_saves_only_hidden_ports_as_hidden(rig):
    _canvas, node = rig
    node.set_port_visible(node.inputs[1], False)
    _toggle_minimize(node)
    state = node.get_state()
    visible = [p.get("visible", True) for p in state["inputs"] + state["outputs"]]
    assert visible == [True, False, True]


def test_a_restored_hidden_port_stays_hidden_through_minimize(rig):
    _canvas, node = rig
    node.set_port_visible(node.inputs[1], False)
    state = node.get_state()
    node.restore_state(state)
    pump(20)
    hidden = node.inputs[1]
    assert not hidden.isVisible()
    _toggle_minimize(node)
    _toggle_minimize(node)
    assert node.inputs[0].isVisible()
    assert not hidden.isVisible()


def test_a_hidden_group_port_stays_hidden_through_minimize():
    canvas, view = make_canvas_and_view()
    src, dbl = _Source(), _Double()
    canvas.add_node(src, (0, 0))
    canvas.add_node(dbl, (300, 20))
    pump(50)
    _quiet(canvas)
    group = group_nodes(canvas, [src, dbl])
    pump(50)
    try:
        alias = group.outputs[0]
        group.set_port_visible(alias, False)
        _toggle_minimize(group)
        _toggle_minimize(group)
        assert not alias.isVisible()
        group.set_port_visible(alias, True)
        assert alias.isVisible()
    finally:
        canvas.undo_manager.clear()
        view.close()
