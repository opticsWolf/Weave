# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The dock chrome follows Weave's theme by name (LaceThemeBridge)."""

import pytest
from lace.dock_style_manager import DockStyleManager, apply_dock_theme
from PySide6.QtWidgets import QApplication

from weave.themes.custom_theme import THEMES
from weave.themes.lace_themes import LaceThemeBridge
from weave.themes.styles import StyleManager


@pytest.fixture
def manager():
    QApplication.instance() or QApplication([])
    sm = StyleManager.instance()
    previous = sm.current_theme
    yield sm
    sm.apply_theme(previous)


def test_every_theme_lands_lace_on_the_same_name(manager):
    # The hard start: Weave already on the first theme, so its apply below
    # is skipped as "already active" and emits nothing, while Lace is
    # elsewhere. Only the bridge's start-up sync can close that gap -- as
    # in the app, where the bridge is built after Weave restored a theme.
    first = next(iter(THEMES))
    manager.apply_theme(first)
    apply_dock_theme("mocha" if first != "mocha" else "dark")

    bridge = LaceThemeBridge()
    try:
        for name in THEMES:
            assert manager.apply_theme(name)
            assert DockStyleManager.instance().current_theme == name
    finally:
        del bridge


def test_an_unknown_theme_leaves_the_chrome(manager):
    bridge = LaceThemeBridge(sync_on_start=False)
    try:
        assert bridge.apply_for_weave_theme("mocha")
        assert not bridge.apply_for_weave_theme("no_such_theme")
        assert DockStyleManager.instance().current_theme == "mocha"
    finally:
        del bridge


def test_a_persisted_retired_theme_falls_back_to_the_default(manager, monkeypatch):
    # The old hand-written "warm" is gone, with no alias.
    monkeypatch.setattr(StyleManager, "_load_persisted_theme_name",
                        staticmethod(lambda: "warm"))
    assert manager.restore_theme() == manager.default_theme
    assert manager.current_theme == manager.default_theme
