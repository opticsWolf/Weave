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
refusal names the wire, that the view clears rather than keeping a
frame that is no longer true, and -- since the node is a definition --
that the frame reaches the table display whole, read a window at a time.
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
    """The canvas node generated from the definition."""
    from weave.plugins.polars.nodes.tableview import PolarsTableViewNode
    from weave.spec.registration import canvas_class

    return canvas_class(PolarsTableViewNode)()


def _headless(value=None, *, fed=True):
    from weave.engine.headless import HeadlessNode, connect
    from weave.plugins.polars.nodes.tableview import PolarsTableViewNode
    from weave.spec.headless import instantiate

    node = instantiate(PolarsTableViewNode)
    if fed:
        src = HeadlessNode(outputs=["out"])
        src.set_output("out", value)
        connect(src.output("out"), node.input("table"))
    node.request_data("table_data")
    return node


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

    frame = view._widget_core.get_widget("table_data").get_value()
    assert isinstance(frame, pl.DataFrame), "the cast, not compute(), built it"
    assert frame.shape == shape


def test_a_frame_reaches_the_display_as_it_is():
    """The frame itself is the display value: no copy, no rows of text."""
    df = pl.DataFrame({"a": [1, 2], "b": ["x", None]})
    node = _headless(df)
    assert node.displays["table_data"] is df
    assert node.displays["shape"] == "2 rows × 2 cols"


def test_only_a_casts_off_session_has_the_node_convert():
    """With ``WEAVE_PORT_CASTS=0`` a dict arrives raw; the node still shows
    it as a frame, and refuses text, which polars would read as a column
    of characters."""
    shown = _headless({"a": [1, 2]}).displays["table_data"]
    assert isinstance(shown, pl.DataFrame) and shown.shape == (2, 1)
    node = _headless("not a table")
    assert node.displays["table_data"] is None
    assert node.displays["shape"] == "empty"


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
    node = _headless(fed=False)
    assert node.displays["table_data"] is None
    assert node.displays["shape"] == "empty"


def test_the_table_widget_reads_the_frame_with_its_own_columns():
    from weave.widgets.table_display import TableDisplayWidget
    from weave.widgets.table_source import FrameSource

    w = TableDisplayWidget()
    w.set_value(pl.DataFrame({"x": [1.5, None], "name": ["a", "b"]}))
    assert isinstance(w.source(), FrameSource)
    m = w.model
    assert (m.rowCount(), m.columnCount()) == (2, 2)
    assert w.columns() == ["x", "name"]
    assert m.data(m.index(1, 0)) == "null"

    w.set_value(None)
    assert (m.rowCount(), m.columnCount()) == (0, 0), "the frame must not outlive its input"


# ── identity ────────────────────────────────────────────────────────────

def test_the_node_is_registered_with_a_resolvable_icon():
    """The icon path pointed at weave/library/node_icons, which does not exist.

    The resolver's last step is ``return None``, so the node simply had
    no icon rather than failing loudly.
    """
    import weave.plugins.polars  # noqa: F401
    from weave.node.icons import NodeIconProvider
    from weave.registry import NODE_REGISTRY

    registered = {c.__name__: c for c in NODE_REGISTRY.get_all_nodes()}
    assert "PolarsTableViewNode" in registered, "importing the suite must register it"
    cls = registered["PolarsTableViewNode"]
    assert cls.node_class == "Polars"

    resolved = NodeIconProvider._resolve_full_path(cls)
    assert resolved is not None, "the icon stem must resolve to a real file"
    assert resolved.endswith("table.svg")
    assert os.path.exists(resolved)
