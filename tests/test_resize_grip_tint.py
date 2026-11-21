# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The resize grip's optional tint toward the node's own colours."""

import os

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

import pytest  # noqa: E402

from interaction_harness import make_canvas_and_view, pump  # noqa: E402
from weave.library.file_keyword_search import FileKeywordSearchNode  # noqa: E402
from weave.spec.registration import canvas_class  # noqa: E402
from weave.themes.styles import StyleManager  # noqa: E402


@pytest.fixture
def node():
    sm = StyleManager.instance()
    canvas, view = make_canvas_and_view(800, 600)
    n = canvas_class(FileKeywordSearchNode)()
    canvas.add_node(n, (0, 0))
    sm.apply_theme("mocha")
    pump(50)
    yield n
    sm.apply_theme("dark")
    pump(20)


def _dist(a, b):
    return sum(abs(x - y) for x, y in zip(a.getRgb()[:3], b.getRgb()[:3], strict=False))


@pytest.mark.parametrize("hover", [False, True])
def test_tint_off_is_the_plain_grip_colour(node, hover):
    node.set_config(resize_handle_tint_enabled=False)
    key = 'resize_handle_hover_color' if hover else 'resize_handle_color'
    assert node.handle._grip_color(hover) == node._config[key]


@pytest.mark.parametrize("hover", [False, True])
def test_tint_is_a_slight_pull_toward_the_outline(node, hover):
    node.set_config(resize_handle_tint_enabled=True)
    key = 'resize_handle_hover_color' if hover else 'resize_handle_color'
    base = node._config[key]
    src = node.body._outline_color
    tinted = node.handle._grip_color(hover)
    assert tinted != base
    # Closer to the grip's own colour than to the outline: only slight.
    assert _dist(tinted, base) < _dist(tinted, src)


def test_tint_follows_a_custom_header_colour(node):
    node.set_config(resize_handle_tint_enabled=True)
    before = node.handle._grip_color(False)
    node.set_header_color_by_index(4)
    assert node.handle._grip_color(False) != before


def test_tint_strength_and_source(node):
    node.set_config(resize_handle_tint_enabled=True, resize_handle_tint_strength=1.0,
                    resize_handle_tint_source='header')
    assert node.handle._grip_color(False).getRgb()[:3] == node.header._bg_color.getRgb()[:3]
    node.set_config(resize_handle_tint_strength=0.0)
    assert node.handle._grip_color(False) == node._config['resize_handle_color']
