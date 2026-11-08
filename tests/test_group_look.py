# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

A group's look (docs/NODE_GROUPS_PLAN.md phase 4).

The header gains a group button left of minimize, the frame a second
stroke inside the outline, and the group shows its members' worst state
while its slider sets every member's.  Each pane's caption is tinted by
its member's state.
"""

from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from interaction_harness import press, pump, release  # noqa: E402
from PySide6.QtCore import QPointF, QVariantAnimation  # noqa: E402
from test_group_ops import _Double, _quiet, _Sink, _Source, rig  # noqa: E402,F401
from test_group_ports import _toggle_minimize  # noqa: E402

from weave.engine.enums import NodeState  # noqa: E402
from weave.group.node import derived_state  # noqa: E402
from weave.group.ops import group_nodes  # noqa: E402
from weave.node.subcomponents import MinimizeButton, DiamondButton  # noqa: E402


@pytest.fixture
def grouped(rig):  # noqa: F811 -- the shared rig fixture
    canvas, view, src, dbl, sink, _inner, _outer = rig
    group = group_nodes(canvas, [src, dbl])
    pump(50)
    view.centerOn(group)
    pump(50)
    return canvas, view, group, src, dbl, sink


def _click(canvas, scene_pos: QPointF) -> None:
    press(canvas, scene_pos)
    pump(10)
    release(canvas, scene_pos, scene_pos)
    pump(10)


def _center(item) -> QPointF:
    return item.mapToScene(item.boundingRect().center())


# ── Header buttons ──────────────────────────────────────────────────

def test_the_group_button_sits_left_of_minimize(grouped):
    _canvas, _view, group, src, _dbl, _sink = grouped
    buttons = group.header.buttons()
    assert [type(b) for b in buttons] == [MinimizeButton, DiamondButton]
    minimize, group_btn = buttons
    assert group_btn is group.group_button
    assert _center(group_btn).x() < _center(minimize).x()
    slider = group.header.get_state_slider_rect()
    assert slider.right() <= group_btn.pos().x()
    # A plain node keeps its one button.
    assert [type(b) for b in src.header.buttons()] == [MinimizeButton]


def _render_button(button):
    from PySide6.QtGui import QColor, QImage, QPainter

    rect = button.boundingRect()
    img = QImage(int(rect.width()) + 2, int(rect.height()) + 2,
                 QImage.Format.Format_ARGB32)
    img.fill(QColor(0, 0, 0, 0))
    painter = QPainter(img)
    painter.translate(-rect.left() + 1, -rect.top() + 1)
    button.paint(painter, None)
    painter.end()
    center = button._rect.center() - rect.topLeft() + QPointF(1, 1)
    return img, center


def _rgba(c):
    return (c.red(), c.green(), c.blue(), c.alpha())


def _opaque(img, x: float, y: float) -> bool:
    return img.pixelColor(int(x), int(y)).alpha() > 128


def test_the_group_button_is_a_filled_diamond(grouped):
    _canvas, _view, group, _src, _dbl, _sink = grouped
    button = group.group_button
    reach = button._btn_radius * 0.6
    for hovered, color in ((False, button._normal_color), (True, button._hover_color)):
        button._hovered = hovered
        img, c = _render_button(button)
        # Filled to the centre in the minimize button's colour, the same
        # size either way; along the axes (its corners) it reaches
        # further than along the diagonals (its sides).
        center = img.pixelColor(int(c.x()), int(c.y()))
        assert _dist(_rgba(center), _rgba(color)) <= 4
        assert _opaque(img, c.x() + reach, c.y()) and _opaque(img, c.x(), c.y() - reach)
        assert not _opaque(img, c.x() + reach, c.y() - reach)
    button._hovered = False


def _extent(img, c: QPointF) -> tuple[int, int]:
    """The opaque run's width along the centre row and height along the
    centre column."""
    row = [x for x in range(img.width()) if _opaque(img, x, c.y())]
    col = [y for y in range(img.height()) if _opaque(img, c.x(), y)]
    return row[-1] - row[0] + 1, col[-1] - col[0] + 1


def test_the_diamond_is_as_big_as_the_minimize_circle(grouped):
    _canvas, _view, group, _src, _dbl, _sink = grouped
    minimize, diamond = group.header.buttons()
    circle = _extent(*_render_button(minimize))
    square = _extent(*_render_button(diamond))
    assert all(abs(a - b) <= 1 for a, b in zip(circle, square, strict=True))


def test_the_group_button_widens_the_header_chrome(grouped):
    _canvas, _view, group, src, _dbl, _sink = grouped
    cfg = group._config
    extra = group.group_button.size() + cfg['header_button_spacing']

    def chrome(node):                      # less the node icon, which differs
        return node.header.chrome_width() - node.header._icon_reserved()

    assert chrome(group) == pytest.approx(chrome(src) + extra)


def test_clicking_the_group_button_runs_its_action(grouped):
    canvas, _view, group, _src, _dbl, _sink = grouped
    clicks = []
    group.group_button.on_click = lambda: clicks.append(1)
    _click(canvas, _center(group.group_button))
    assert clicks == [1]
    assert not group.is_minimized


def test_minimize_still_answers_its_own_click(grouped):
    canvas, _view, group, _src, _dbl, _sink = grouped
    clicks = []
    group.group_button.on_click = lambda: clicks.append(1)
    _click(canvas, _center(group.header.buttons()[0]))
    # The first step of the cycle: the ports collapse into the header.
    assert group.ports_collapsed and not group.is_minimized and clicks == []


def test_header_button_hit_test_prefers_the_nearest(grouped):
    _canvas, _view, group, _src, _dbl, _sink = grouped
    minimize, group_btn = group.header.buttons()
    mid = (minimize.pos() + group_btn.pos()) / 2
    pos = QPointF(minimize.pos().x() + minimize.boundingRect().center().x() - 1,
                  minimize.pos().y() + minimize.boundingRect().center().y())
    assert group.header.button_at(pos, 5) is minimize
    assert group.header.button_at(QPointF(-50, mid.y()), 5) is None


# ── Double outline ──────────────────────────────────────────────────

def test_a_group_has_a_double_outline(grouped):
    _canvas, _view, group, src, _dbl, _sink = grouped
    assert group.outline_style == "double" and src.outline_style == "single"
    inner = group._inner_outline
    cfg = group._config
    inset = cfg['border_width'] / 2 + cfg['group_outline_gap'] + cfg['group_outline_width'] / 2
    rect = inner._path.boundingRect()
    assert rect.left() == pytest.approx(inset)
    # In the body only: the sides end straight at the header's edge.
    header = group.header.get_height()
    assert rect.top() == pytest.approx(header)
    assert rect.right() == pytest.approx(group._width - inset)
    assert rect.bottom() == pytest.approx(group._total_height - inset)
    path = inner._path
    first, last = path.elementAt(0), path.elementAt(path.elementCount() - 1)
    assert (first.x, first.y) == pytest.approx((inset, header))
    assert (last.x, last.y) == pytest.approx((group._width - inset, header))
    assert first.isMoveTo() and path.elementAt(1).isLineTo()   # open: no top edge
    assert inner.shape().isEmpty()


def test_the_outline_style_can_be_switched(grouped):
    _canvas, _view, _group, src, _dbl, _sink = grouped
    src.set_outline_style("double")
    assert src.outline_style == "double" and src._inner_outline.scene() is src.scene()
    src.set_outline_style("single")
    assert src.outline_style == "single"
    with pytest.raises(ValueError):
        src.set_outline_style("triple")


def _rgb(img, view, scene_pos: QPointF):
    c = img.pixelColor(view.mapFromScene(scene_pos))
    return (c.red(), c.green(), c.blue())


def _dist(a, b) -> int:
    return sum(abs(x - y) for x, y in zip(a, b, strict=True))


def test_the_inner_stroke_shows_in_pixels(grouped):
    _canvas, view, group, _src, _dbl, _sink = grouped
    group.setSelected(False)
    pump(30)
    cfg = group._config
    img = view.viewport().grab().toImage()
    y = group.mapToScene(QPointF(0, group.header.get_height() + 40)).y()
    left = group.mapToScene(QPointF(0, 0)).x()
    inset = cfg['border_width'] / 2 + cfg['group_outline_gap'] + cfg['group_outline_width'] / 2
    gap = cfg['border_width'] / 2 + cfg['group_outline_gap'] / 2

    outline = group.body._outline_color
    outline = (outline.red(), outline.green(), outline.blue())
    on_stroke = _rgb(img, view, QPointF(left + inset, y))
    in_gap = _rgb(img, view, QPointF(left + gap, y))
    assert _dist(on_stroke, outline) < _dist(in_gap, outline)
    # The stroke is the outline at group_outline_opacity over the body.
    a = group._inner_outline.pen_color().alphaF()
    blend = tuple(o * a + g * (1 - a) for o, g in zip(outline, in_gap, strict=True))
    assert _dist(on_stroke, blend) < 30


def test_selection_recolours_the_inner_stroke(grouped):
    _canvas, _view, group, _src, _dbl, _sink = grouped
    group.setSelected(False)
    pump(20)
    plain = group._inner_outline.color()
    group.setSelected(True)
    pump(20)
    selected = group._inner_outline.color()
    assert selected == group.body._outline_color and selected != plain


def test_the_inner_stroke_is_a_third_less_opaque(grouped):
    _canvas, _view, group, _src, _dbl, _sink = grouped
    inner = group._inner_outline
    assert group._config['group_outline_opacity'] == pytest.approx(0.67)
    outline, pen = inner.color(), inner.pen_color()
    assert pen.rgb() == outline.rgb()
    assert pen.alphaF() == pytest.approx(outline.alphaF() * 0.67, abs=1 / 255)

    group._config['group_outline_opacity'] = 1.0
    assert inner.pen_color() == outline
    group._config['group_outline_opacity'] = 0.67


def _inner_corner_radius(group) -> float:
    path = group._inner_outline._path
    bottom = path.boundingRect().bottom()
    return bottom - path.elementAt(1).y      # the left side ends r above it


@pytest.mark.parametrize("theme, expected", [
    ("dark", lambda radius, inset: 1.0),                  # 4 < 4.25: just the extra
    ("dark_neo", lambda radius, inset: radius - inset),   # concentric
])
def test_the_inner_stroke_corners_are_rounded(grouped, theme, expected):
    from weave.themes.styles import StyleManager

    _canvas, _view, group, _src, _dbl, _sink = grouped
    sm = StyleManager.instance()
    previous = sm.current_theme
    try:
        sm.apply_theme(theme)
        pump(20)
        cfg = group._config
        r = _inner_corner_radius(group)
        assert r == pytest.approx(expected(cfg['radius'], group._inner_outline.inset()))
        assert r > 0
    finally:
        sm.apply_theme(previous)


def test_the_inner_stroke_is_gone_when_minimized(grouped):
    _canvas, _view, group, _src, _dbl, _sink = grouped
    inner = group._inner_outline
    _toggle_minimize(group)
    assert inner._path.isEmpty() and inner.boundingRect().isEmpty()
    _toggle_minimize(group)
    assert not inner._path.isEmpty()
    assert inner._path.boundingRect().top() == pytest.approx(group.header.get_height())


# ── Derived state ───────────────────────────────────────────────────

def test_derived_state_is_the_worst():
    N, P, D, C, E = (NodeState.NORMAL, NodeState.PASSTHROUGH, NodeState.DISABLED,
                     NodeState.COMPUTING, NodeState.ERROR)
    assert derived_state([]) == N
    assert derived_state([N, N]) == N
    assert derived_state([N, P]) == P
    assert derived_state([P, D, N]) == D
    assert derived_state([D, C]) == C
    assert derived_state([C, E, D]) == E


def test_the_group_shows_its_members_worst_state(grouped):
    _canvas, _view, group, src, dbl, _sink = grouped
    assert group.state == NodeState.NORMAL
    dbl.set_state(NodeState.PASSTHROUGH)
    assert group.state == NodeState.PASSTHROUGH
    src.set_state(NodeState.DISABLED)
    assert group.state == NodeState.DISABLED
    src.set_state(NodeState.NORMAL)
    dbl.set_state(NodeState.NORMAL)
    assert group.state == NodeState.NORMAL


def test_a_computing_member_pulses_the_group(grouped):
    _canvas, _view, group, src, _dbl, _sink = grouped
    src.set_state(NodeState.COMPUTING)
    assert group.state == NodeState.COMPUTING
    assert group._computing_pulse_anim.state() == QVariantAnimation.State.Running
    src.set_state(NodeState.NORMAL)
    assert group._computing_pulse_anim.state() != QVariantAnimation.State.Running


def test_captions_are_tinted_by_their_member_state(grouped):
    _canvas, _view, group, src, dbl, _sink = grouped
    src_caption = group.group_body.pane(src.unique_id).caption
    dbl_caption = group.group_body.pane(dbl.unique_id).caption
    assert src_caption.tint() is None and dbl_caption.tint() is None

    dbl.set_state(NodeState.DISABLED)
    assert src_caption.tint() is None
    assert dbl_caption.tint() == group.state_tint(NodeState.DISABLED)
    src.set_state(NodeState.COMPUTING)
    assert src_caption.tint() is not None and src_caption.tint().alpha() == 72
    src.set_state(NodeState.NORMAL)
    dbl.set_state(NodeState.NORMAL)
    assert src_caption.tint() is None and dbl_caption.tint() is None


def test_ungrouped_members_no_longer_drive_the_group(grouped):
    from weave.group.ops import ungroup

    canvas, _view, group, src, _dbl, _sink = grouped
    ungroup(canvas, group)
    src.set_state(NodeState.DISABLED)          # must not reach the gone group
    assert src.state == NodeState.DISABLED


# ── The slider sets every member ────────────────────────────────────

def test_the_group_state_fans_out_to_members(grouped):
    _canvas, _view, group, src, dbl, _sink = grouped
    group.set_state(NodeState.PASSTHROUGH)
    assert src.state == dbl.state == group.state == NodeState.PASSTHROUGH
    group.set_state(NodeState.ERROR)            # not a user state: ignored
    assert src.state == dbl.state == NodeState.PASSTHROUGH


def test_cycling_the_group_cycles_from_its_shown_state(grouped):
    _canvas, _view, group, src, dbl, _sink = grouped
    dbl.set_state(NodeState.PASSTHROUGH)
    group.cycle_state()
    assert src.state == dbl.state == NodeState.DISABLED
    group.cycle_state()
    assert src.state == dbl.state == NodeState.NORMAL


def test_clicking_the_slider_sets_all_members_in_one_undo_step(grouped):
    canvas, _view, group, src, dbl, _sink = grouped
    manager = canvas.undo_manager
    _quiet(canvas)
    manager.clear()

    slider = group.header.get_state_slider_rect()
    _click(canvas, group.mapToScene(slider.center()))
    _quiet(canvas)
    assert src.state == dbl.state == group.state == NodeState.PASSTHROUGH
    assert len(manager._undo_stack) == 1

    manager.undo()
    _quiet(canvas)
    assert src.state == dbl.state == group.state == NodeState.NORMAL
    manager.redo()
    _quiet(canvas)
    assert src.state == dbl.state == NodeState.PASSTHROUGH
