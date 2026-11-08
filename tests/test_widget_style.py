# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Weave paints with Lace's LaceStyle, its knobs following the dock theme."""

import pytest
from lace.dock_style_manager import apply_dock_theme
from lace.lace_style import LaceStyle
from PySide6.QtWidgets import QApplication

from weave.themes import widget_style
from weave.widgetcore.theme_mixin import get_proxy_style


@pytest.fixture
def app():
    return QApplication.instance() or QApplication([])


def test_node_widgets_get_a_shared_lace_style(app):
    style = get_proxy_style()
    assert isinstance(style, LaceStyle)
    assert get_proxy_style() is style
    assert style.parent() is app      # no node widget owns the shared style


def test_app_bridge_installs_lace_style(app):
    from weave.themes.theme_bridge import AppThemeBridge

    previous = app.style().name()
    bridge = AppThemeBridge()
    try:
        assert isinstance(app.style(), LaceStyle)
    finally:
        app.setStyle(previous)
        del bridge


def test_app_bridge_still_takes_a_qt_style_name(app):
    from weave.themes.theme_bridge import AppThemeBridge

    previous = app.style().name()
    bridge = AppThemeBridge(style_name="Fusion")
    try:
        assert not isinstance(app.style(), LaceStyle)
        assert app.style().name().lower() == "fusion"
    finally:
        app.setStyle(previous)
        del bridge


def test_tokens_follow_the_dock_theme(app):
    style = widget_style.create_widget_style(parent=app)
    try:
        # The basics keep their outlines, faint and at low contrast (Lace
        # 0.8.5); their neo twins draw them stronger.
        apply_dock_theme("mocha")
        assert style.field_outline is True
        assert style.outline_contrast == "low"
        faint = style.outline_strength
        apply_dock_theme("mocha_neo")
        assert style.outline_strength > faint
        assert style.outline_contrast == "auto"
        assert widget_style.theme_style_tokens()["outline_contrast"] == "auto"
    finally:
        apply_dock_theme("dark")
        style.deleteLater()


def test_node_palette_accent_is_the_header_colour(app):
    # LaceStyle's accent (checked, focus, progress) is the Accent role on
    # Qt >= 6.6; a node's widgets must get the header colour there too.
    from PySide6.QtGui import QColor, QPalette

    from weave.themes.palette_bridge import build_theme_palette, resolve_node_colors

    accent = getattr(QPalette.ColorRole, "Accent", None)
    if accent is None:
        pytest.skip("Qt without QPalette.Accent")
    header = QColor(60, 200, 110)
    colors = resolve_node_colors(header, QColor(46, 39, 35))
    pal = build_theme_palette(window_color=colors.body_bg, colors=colors)
    assert pal.color(QPalette.ColorRole.Highlight) == header
    assert pal.color(accent) == header
    assert pal.color(QPalette.ColorGroup.Disabled, accent) != header
