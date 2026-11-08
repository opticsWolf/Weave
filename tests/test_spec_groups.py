# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Declarative dynamic nodes inside node groups (guidelines §21.4,
``weave/plugins/numpy/DYNAMIC_PORTS_CHECK.md``).

A group shows its members' ports as alias ports and follows a member's
``port_added`` / ``port_removed``.  A declarative node changes shape only
through the port API on the GUI thread, so a group must follow every kind
of reshape: a control edit, an upstream value driving the count, data
driving controls, and an in-place retype (which has no add/remove signal
and is forwarded by ``NodePort.set_datatype`` instead).
"""
from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

import numpy as np  # noqa: E402
from interaction_harness import make_canvas_and_view, pump  # noqa: E402

from weave.group.ops import group_nodes, ungroup  # noqa: E402
from weave.node.port_utils import ConnectionFactory  # noqa: E402
from weave.spec.registration import canvas_class  # noqa: E402


def _node(canvas, defn, pos):
    node = canvas_class(defn)()
    canvas.add_node(node, pos)
    pump(40)
    return node


def _aliased(group, member):
    return sorted((a._stands_for.name, a._stands_for.is_output)
                  for a in group.alias_ports() if a._stands_for.node is member)


def _wait(predicate, ms=3000):
    waited = 0
    while not predicate() and waited < ms:
        pump(40)
        waited += 40
    return predicate()


@pytest.fixture
def canvas_view():
    canvas, view = make_canvas_and_view()
    yield canvas
    canvas.undo_manager.clear()
    view.close()


def test_a_grouped_count_edit_reaches_the_group(canvas_view):
    from weave.library.multi_output import MultiFloatOutputNode
    from weave.library.advanced_paths import AdvancedPathNode
    canvas = canvas_view
    multi = _node(canvas, MultiFloatOutputNode, (0, 0))
    other = _node(canvas, AdvancedPathNode, (300, 0))
    group = group_nodes(canvas, [multi, other])
    pump(80)
    assert ("float_1", True) in _aliased(group, multi)

    multi._widget_core.apply_port_value("count", 4)
    assert _wait(lambda: ("float_3", True) in _aliased(group, multi))
    # The member's WidgetCore lives in the group now; its new rows are in it.
    assert multi._widget_core.has_binding("internal_float_3")

    multi._widget_core.apply_port_value("count", 1)
    assert _wait(lambda: ("float_1", True) not in _aliased(group, multi))
    assert ("float_0", True) in _aliased(group, multi)

    ungroup(canvas, group)
    pump(80)
    assert [p.name for p in multi.outputs] == ["float_0"]
    assert all(p._alias is None for p in multi.outputs)


def test_an_upstream_count_reshapes_a_grouped_member(canvas_view):
    from weave.library.advanced_paths import AdvancedPathNode
    from weave.library.multi_output import MultiFloatOutputNode, MultiIntOutputNode
    canvas = canvas_view
    feed = _node(canvas, MultiIntOutputNode, (-300, 0))
    multi = _node(canvas, MultiFloatOutputNode, (0, 0))
    other = _node(canvas, AdvancedPathNode, (300, 0))
    group = group_nodes(canvas, [multi, other])
    pump(80)

    feed._widget_core.apply_port_value("internal_int_0", 5)
    count_in = multi.find_port("count", is_output=False)
    assert ConnectionFactory.create(canvas, feed.find_port("int_0", is_output=True), count_in)
    assert _wait(lambda: multi.facts == {"count": 5})
    assert _wait(lambda: ("float_4", True) in _aliased(group, multi))
    assert multi._widget_core.get_port_value("count") == 2, "the control did not move"


def test_a_grouped_retype_reaches_the_group_port(canvas_view):
    from weave.library.advanced_paths import AdvancedPathNode
    from weave.library.multi_output import MultiFloatOutputNode, MultiTextOutputNode
    from weave.library.type_adapter import TypeAdapterNode
    canvas = canvas_view
    floats = _node(canvas, MultiFloatOutputNode, (-300, 0))
    texts = _node(canvas, MultiTextOutputNode, (-300, 300))
    adapter = _node(canvas, TypeAdapterNode, (0, 0))
    other = _node(canvas, AdvancedPathNode, (300, 0))
    data_in = adapter.find_port("data_in", is_output=False)
    assert ConnectionFactory.create(canvas, floats.find_port("float_0", is_output=True), data_in)
    assert _wait(lambda: adapter.facts == {"type": "float"})

    group = group_nodes(canvas, [adapter, other])
    pump(80)
    out = adapter.find_port("data_out", is_output=True)
    assert out._alias is not None and out._alias.datatype == "float"

    for t in list(data_in.connected_traces):
        ConnectionFactory.remove(t, trigger_compute=True)
    texts._widget_core.apply_port_value("internal_text_0", "hello")
    assert ConnectionFactory.create(canvas, texts.find_port("text_0", is_output=True), data_in)
    assert _wait(lambda: adapter.facts == {"type": "string"})
    assert adapter.find_port("data_out", is_output=True) is out, "retyped in place"
    assert out._alias is not None and out._alias.datatype == "string"
    assert out._alias.port_type is out.port_type
    assert out._alias in group.outputs


def test_data_driven_controls_appear_in_a_grouped_member(canvas_view):
    from weave.engine.headless import HeadlessNode  # noqa: F401  (import check only)
    from weave.library.advanced_paths import AdvancedPathNode
    from weave.plugins.numpy.nodes.range import NumpyRange2DNode
    from weave.plugins.numpy.nodes.slicer import NumpyArraySlicerNode
    canvas = canvas_view
    source = _node(canvas, NumpyRange2DNode, (-300, 0))
    slicer = _node(canvas, NumpyArraySlicerNode, (0, 0))
    other = _node(canvas, AdvancedPathNode, (300, 0))
    group = group_nodes(canvas, [slicer, other])
    pump(80)
    assert ConnectionFactory.create(canvas, source.outputs[0],
                                    slicer.find_port("A", is_output=False))
    assert _wait(lambda: slicer.facts == {"shape": [10, 10]})
    wc = slicer._widget_core
    assert wc.has_binding("mode_1")
    wc.apply_port_value("mode_0", "Index")
    wc.apply_port_value("idx_0", 2)
    assert _wait(lambda: slicer._get_cached_value("result") is not None
                 and np.asarray(slicer._get_cached_value("result")).shape == (10,))
    assert group.members                  # still grouped throughout


def test_a_grouped_members_panel_follows_a_reshape_in_order(canvas_view):
    from test_spec_dynamic import _node_and_panel_shapes
    from weave.library.advanced_paths import AdvancedPathNode
    from weave.panel.core import NodePanel
    from weave.plugins.numpy.nodes.range import NumpyRange2DNode
    from weave.plugins.numpy.nodes.slicer import NumpyArraySlicerNode
    canvas = canvas_view
    source = _node(canvas, NumpyRange2DNode, (-300, 0))
    slicer = _node(canvas, NumpyArraySlicerNode, (0, 0))
    other = _node(canvas, AdvancedPathNode, (300, 0))
    group = group_nodes(canvas, [slicer, other])
    pump(80)
    panel = NodePanel()
    panel.bind_node(group)
    pump(80)
    member_panel = panel.group_view.panel(slicer.unique_id)
    assert ConnectionFactory.create(canvas, source.outputs[0],
                                    slicer.find_port("A", is_output=False))
    assert _wait(lambda: slicer.facts == {"shape": [10, 10]})
    pump(80)
    node_rows, panel_rows = _node_and_panel_shapes(slicer, member_panel)
    assert panel_rows == node_rows and node_rows.count("sep") == 2
    panel.unbind()
