# -*- coding: utf-8 -*-
"""Weave paints with Lace's LaceStyle, its knobs following the dock theme."""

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
        # The basics draw no field outline; their neo twins do.
        apply_dock_theme("mocha")
        assert style.field_outline is False
        apply_dock_theme("mocha_neo")
        assert style.field_outline is True
        assert widget_style.theme_style_tokens()["field_outline"] is True
    finally:
        apply_dock_theme("dark")
        style.deleteLater()
