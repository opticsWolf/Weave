# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Title and port-label elision.

The header title and the port labels each have two widths: the whole
text (what a node is born showing -- the title capped at
``title_max_width``) and their shortest elision (the first
``*_min_chars`` characters and an ellipsis: the node's hard minimum).
Both are measured from the full text, so a drag can squeeze the node
to the floor but never wear the text away.
"""

from __future__ import annotations

import pytest

QT = pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtCore import QDeadlineTimer, QEventLoop  # noqa: E402
from PySide6.QtWidgets import QApplication, QLabel, QVBoxLayout  # noqa: E402

from weave.canvas import Canvas  # noqa: E402
from weave.node.base import ActiveNode  # noqa: E402
from weave.widgetcore import WidgetCore  # noqa: E402

ELLIPSIS = "…"
LONG_TITLE = "A Rather Long Node Title For Testing Elision Behaviour Today"


@pytest.fixture(scope="module")
def qapp() -> QApplication:
    return QApplication.instance() or QApplication([])


class _Node(ActiveNode):  # noqa: WV101,WV103 -- a test fixture, not a library node
    node_class = "Test"
    node_subclass = "Test"
    node_name = "Elision"

    def __init__(self, title="Elision", ins=(), outs=(), **kw):
        super().__init__(title=title, **kw)
        for name, desc in ins:
            self.add_input(name, datatype="any", desc=desc)
        for name, desc in outs:
            self.add_output(name, datatype="any", desc=desc)
        form = QVBoxLayout()
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        form.addWidget(QLabel("x"))
        self.set_content_widget(self._widget_core)

    def compute(self, inputs):
        return {}


def _settle(app, ms=100):
    deadline = QDeadlineTimer(ms)
    while not deadline.hasExpired():
        app.processEvents(QEventLoop.ProcessEventsFlag.AllEvents, 10)


def _placed(app, **kw):
    canvas = Canvas()
    node = _Node(**kw)
    canvas.add_node(node)
    _settle(app)
    return canvas, node


def _shown_title(node):
    return node.header._title.toPlainText()


def _squeeze(app, node):
    node.apply_resize(10, node._total_height)
    _settle(app)


# ── the title ────────────────────────────────────────────────────────

def test_a_node_is_born_showing_its_whole_title(qapp):
    title = "Material Library"
    _canvas, node = _placed(qapp, title=title)
    assert node.header.title_full_width() <= node._config["title_max_width"]
    assert node.header.title_full_width() + node.header.chrome_width() > (
        node._config["width"])                     # wider than the default
    assert _shown_title(node) == title


def test_a_very_long_title_is_born_at_the_cap(qapp):
    _canvas, node = _placed(qapp, title=LONG_TITLE)
    cap = node._config["title_max_width"]
    shown = _shown_title(node)
    assert shown.endswith(ELLIPSIS)
    assert node._width == pytest.approx(node.header.chrome_width() + cap,
                                        abs=1)
    assert len(shown) > node._config["title_min_chars"] + 1


def test_a_drag_keeps_the_first_characters(qapp):
    _canvas, node = _placed(qapp, title=LONG_TITLE)
    keep = node._config["title_min_chars"]

    _squeeze(qapp, node)

    assert _shown_title(node) == LONG_TITLE[:keep] + ELLIPSIS
    assert node.header._title.toolTip() == LONG_TITLE


def test_the_title_floor_does_not_wear_down(qapp):
    """The minimum comes from the full title, not the elided one."""
    _canvas, node = _placed(qapp, title=LONG_TITLE)
    _squeeze(qapp, node)
    floor = node._width
    shown = _shown_title(node)

    for _ in range(4):
        _squeeze(qapp, node)

    assert node._width == floor
    assert _shown_title(node) == shown


def test_a_short_title_is_never_elided(qapp):
    _canvas, node = _placed(qapp, title="Short")
    _squeeze(qapp, node)
    assert _shown_title(node) == "Short"


def test_a_header_below_its_floor_still_shows_an_ellipsis(qapp):
    _canvas, node = _placed(qapp, title=LONG_TITLE)
    node.header.set_width(40)
    assert _shown_title(node) == ELLIPSIS


def test_a_longer_name_grows_an_unsqueezed_node(qapp):
    title = "Library"
    _canvas, node = _placed(qapp, title=title)
    born = node._width

    longer = title + " Browser"
    # As NodeTitleCommand applies a rename.
    node.header._title.setToolTip(longer)
    node.header._title.setPlainText(longer)
    node.header._recalculate_layout()
    node.enforce_min_dimensions()

    assert node.header.title_full_width() <= node._config["title_max_width"]
    assert node._width > born
    assert _shown_title(node) == longer


# ── the port labels ──────────────────────────────────────────────────

INS = (("library", "the material library the browser reads"),
       ("wavelengths", "sample points"))
OUTS = (("material", "the selected material record"),)


def _labels(ports):
    return [p._label for p in ports]


def test_a_node_is_born_with_whole_port_labels(qapp):
    _canvas, node = _placed(qapp, ins=INS, outs=OUTS)
    for label in _labels(node.inputs + node.outputs):
        assert label._text_lines == label._full_lines
        assert not label.toolTip()


def test_a_squeezed_node_elides_its_port_labels(qapp):
    _canvas, node = _placed(qapp, ins=INS, outs=OUTS)
    heights = [label.get_height() for label in _labels(node.inputs)]

    _squeeze(qapp, node)

    labels = _labels(node.inputs + node.outputs)
    assert any(line.endswith(ELLIPSIS)
               for label in labels for line in label._text_lines)
    for label in labels:
        if label._text_lines != label._full_lines:
            assert label.toolTip() == label._text          # full on hover
        assert label.get_width() <= label.full_width()
        assert label.get_width() >= label.floor_width() - 1
    assert [label.get_height() for label in _labels(node.inputs)] == heights


def test_the_labels_keep_their_first_characters(qapp):
    _canvas, node = _placed(qapp, ins=INS, outs=OUTS)
    keep = node._port_config["label_min_chars"]
    _squeeze(qapp, node)
    for label in _labels(node.inputs + node.outputs):
        first = label._text_lines[0]
        assert first.startswith(label._full_lines[0][:keep].rstrip())


def test_the_labels_return_with_the_room(qapp):
    _canvas, node = _placed(qapp, ins=INS, outs=OUTS)
    born = node._width
    _squeeze(qapp, node)

    node.apply_resize(born, node._total_height)
    _settle(qapp)

    for label in _labels(node.inputs + node.outputs):
        assert label._text_lines == label._full_lines
        assert not label.toolTip()


def test_the_minimum_makes_room_for_the_floors_not_the_labels(qapp):
    _canvas, node = _placed(qapp, ins=INS, outs=OUTS)
    hard, _ = node.calculate_min_size()
    full_ports = (max(p.get_label_full_width() for p in node.inputs)
                  + max(p.get_label_full_width() for p in node.outputs))
    assert hard < full_ports
    assert node._width >= full_ports


def test_the_wider_side_gets_more_room(qapp):
    _canvas, node = _placed(
        qapp, ins=(("a", "an input with a rather long description"),),
        outs=(("b", "short"),))
    node.apply_resize(node._width * 0.6, node._total_height)
    _settle(qapp)
    left = node.inputs[0].get_label_width()
    right = node.outputs[0].get_label_width()
    assert left > right


def test_both_sides_squeezed_share_in_proportion(qapp):
    """Both sides elide, the longer keeps more -- not half each."""
    _canvas, node = _placed(
        qapp, ins=(("wavelengthsamplingpoints", ""),),
        outs=(("materialrecord", ""),))
    hard, _ = node.calculate_min_size()
    node.apply_resize((hard + node._width) / 2, node._total_height)
    _settle(qapp)
    left, right = node.inputs[0]._label, node.outputs[0]._label
    assert left._text_lines != left._full_lines
    assert right._text_lines != right._full_lines
    assert left.get_width() > right.get_width() + 10


def test_a_label_never_goes_below_its_floor(qapp):
    _canvas, node = _placed(qapp, ins=INS, outs=OUTS)
    label = node.inputs[0]._label
    node.inputs[0].set_label_room(0)
    assert label.get_width() >= label.floor_width() - 1
    assert label._text_lines[0].endswith(ELLIPSIS)


def test_log_messages_name_the_node_by_its_full_title(qapp):
    _canvas, node = _placed(qapp, title=LONG_TITLE)
    _squeeze(qapp, node)
    assert _shown_title(node) != LONG_TITLE
    assert node._get_title_text() == LONG_TITLE
