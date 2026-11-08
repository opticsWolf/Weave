# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The Polars Table node, and who owns the conversion into it.

The node arrived with a ``compute()`` that built the frame itself and
answered a payload polars refused with ``None`` -- an empty table. That
branch could not be reached from a wire: the cast table runs at the
gather site, *ahead* of ``compute`` (see ``docs/PORT_CASTING_AUDIT.md``),
so a ragged dict failed there first. The two disagreed about what a bad
frame means, and an empty table is the weaker answer because it looks
like a result.

What is pinned here is that the wire owns the conversion, that a
refusal names the wire, and that the view clears rather than keeping a
frame that is no longer true.
"""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import pytest  # noqa: E402

pl = pytest.importorskip("polars")


def _process_events(ms: int = 300) -> None:
    from PySide6.QtCore import QEventLoop, QTimer

    loop = QEventLoop()
    QTimer.singleShot(ms, loop.quit)
    loop.exec()


@pytest.fixture(scope="module", autouse=True)
def qt_app():
    from PySide6.QtWidgets import QApplication

    app = QApplication.instance() or QApplication([])
    yield app


@pytest.fixture
def casting_on():
    from weave.node.port_registry import set_port_casts_enabled

    previous = set_port_casts_enabled(True)
    try:
        yield
    finally:
        set_port_casts_enabled(previous)


def _view():
    from weave.plugins.polars.nodes.tableview import PolarsTableViewNode

    return PolarsTableViewNode()


def _wired(payload, datatype="dict"):
    """A source of *datatype* feeding one Polars Table node."""
    from weave.canvas.core import Canvas
    from weave.node.base import BaseControlNode
    from weave.node.port_utils import ConnectionFactory

    class Source(BaseControlNode):
        def __init__(self):
            super().__init__("Source")
            self.add_output("out", datatype=datatype)

        def compute(self, inputs):
            return {"out": payload}

    canvas = Canvas()
    src, view = Source(), _view()
    canvas.add_node(src, (0, 0))
    canvas.add_node(view, (300, 0))
    trace = ConnectionFactory.create(canvas, src.outputs[0], view.inputs[0])
    assert trace is not None, f"{datatype} -> DataFrame must connect"
    return canvas, src, view


# ── the wire converts ───────────────────────────────────────────────────

@pytest.mark.parametrize("payload,datatype,shape", [
    ({"backend": "llama", "model": "x"}, "dict", (1, 2)),
    (["a.txt", "b.txt"], "list", (2, 1)),
])
def test_the_wire_delivers_a_frame_the_node_never_built(
    payload, datatype, shape, casting_on,
):
    """Dict -> DataFrame and List -> DataFrame went live with this node.

    Nothing declared a ``DataFrame`` port before it, which is why the
    audit recorded all nine polars rules as dormant.
    """
    _canvas, _src, view = _wired(payload, datatype)
    _process_events()

    frame = view._get_cached_value("table_data")
    assert isinstance(frame, pl.DataFrame), "the cast, not compute(), built it"
    assert frame.shape == shape


def test_the_node_converts_nothing_itself():
    """compute() is a pass-through, so the widget stays the only net.

    Called directly -- no wire, no cast -- a dict comes straight back
    out. If this ever starts returning a DataFrame, conversion has crept
    back into the node and the two answers can disagree again.
    """
    payload = {"a": [1, 2]}
    assert _view().compute({"table": payload})["table_data"] is payload


# ── a refusal names the wire ────────────────────────────────────────────

def test_a_frame_polars_refuses_errors_the_node_instead_of_showing_nothing(
    casting_on,
):
    from weave.node.enums import NodeState
    from weave.node.port_registry import PortCastError

    _canvas, _src, view = _wired({"a": [1, 2, 3], "b": [1]})
    _process_events()

    assert view._state == NodeState.ERROR, (
        "an empty table looks like an answer; this is not one")
    error = view.last_error[0]
    assert isinstance(error, PortCastError)
    assert "Dict -> DataFrame" in str(error), "the message must name the wire"
    assert "height of column" in str(error), "and keep polars' reason"


# ── the view does not keep a stale frame ────────────────────────────────

def test_the_view_clears_when_the_value_goes_away():
    """A table left on screen after its input went away still reads as data."""
    view = _view()
    widget = view._table_widget

    view._widget_core.push_display("table_data", pl.DataFrame({"a": [1, 2]}))
    assert widget.model.df is not None
    assert widget._label_shape.text() == "2 rows × 1 cols"

    view._widget_core.push_display("table_data", None)
    assert widget.model.df is None, "the frame must not outlive its input"
    assert widget._label_shape.text() == "empty"


# ── identity ────────────────────────────────────────────────────────────

def test_the_node_is_registered_with_a_resolvable_icon():
    """The icon path pointed at weave/library/node_icons, which does not exist.

    The resolver's last step is ``return None``, so the node simply had
    no icon rather than failing loudly.
    """
    import weave.plugins.polars  # noqa: F401
    from weave.plugins.polars.nodes.tableview import PolarsTableViewNode
    from weave.node.icons import NodeIconProvider
    from weave.registry import NODE_REGISTRY

    assert PolarsTableViewNode in NODE_REGISTRY.get_all_nodes(), (
        "importing the suite must register it")
    assert PolarsTableViewNode.node_class == "Polars"

    resolved = NodeIconProvider._resolve_full_path(PolarsTableViewNode)
    assert resolved is not None, "the icon stem must resolve to a real file"
    assert resolved.endswith("table.svg")
    assert os.path.exists(resolved)
