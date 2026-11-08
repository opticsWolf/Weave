# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Canvas menus resolve icons the same way widget menus do.

``weave.widgetcore.menus._icon`` has always fallen back to the shared
``widget_icons`` pool when the curated ``menu_icons`` set lacks a stem.
Canvas menus did not, so the same name worked in a widget menu and came
back ``None`` in a canvas one -- and the way round that was to copy SVG
files between two directories in the same repository.
"""

from __future__ import annotations

import pathlib

import pytest

RESOURCES = pathlib.Path(__file__).resolve().parents[1] / "weave" / "resources"


@pytest.fixture(scope="module")
def qapp():
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


@pytest.fixture(autouse=True)
def _fresh_fallback():
    """The fallback provider is a module global; don't leak it between tests."""
    from weave.canvas import menu_controllers as mc
    original = mc._widget_icon_provider
    yield
    mc._widget_icon_provider = original


def _stems(directory):
    return {p.stem for p in (RESOURCES / directory).glob("*.svg")}


def test_a_stem_only_the_widget_pool_has_now_resolves(qapp):
    from weave.canvas.menu_controllers import _icon

    only_widget = sorted(_stems("widget_icons") - _stems("menu_icons"))
    assert only_widget, "fixture assumption: the pools are not identical"

    unresolved = [n for n in only_widget[:40] if _icon(n) is None]
    assert not unresolved, f"canvas menu could not resolve {unresolved}"


def test_the_curated_set_still_answers(qapp):
    from weave.canvas.menu_controllers import _icon

    for stem in sorted(_stems("menu_icons"))[:40]:
        assert _icon(stem) is not None, stem


def test_a_name_in_neither_pool_is_still_none(qapp):
    """The fallback must not turn a typo into a silent success.

    Two live call sites ask for stems that exist nowhere; this keeps
    that answerable rather than papered over.
    """
    from weave.canvas.menu_controllers import _icon

    assert _icon("definitely-not-an-icon") is None


def test_the_fallback_is_not_built_until_something_misses(qapp):
    """A canvas that only asks for curated stems pays for one directory."""
    from weave.canvas import menu_controllers as mc

    mc._widget_icon_provider = None
    assert mc._icon("undo") is not None, "fixture assumption: undo is curated"
    assert mc._widget_icon_provider is None

    assert mc._icon("zoom-in") is not None, "fixture assumption: zoom-in is not"
    assert mc._widget_icon_provider is not None
