# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Plugin folders Weave remembers: a ToolBox that promotes node-dev kinds
into a folder of its own has Weave load that folder at every start."""

from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtCore", reason="the settings store is QSettings")

from weave.plugin import (  # noqa: E402
    default_roots,
    forget_root,
    remember_root,
    remembered_roots,
)


@pytest.fixture(autouse=True)
def _clean():
    for root in remembered_roots():
        forget_root(root)
    yield
    for root in remembered_roots():
        forget_root(root)


def test_a_remembered_folder_is_a_default_root(tmp_path):
    folder = tmp_path / "plugins"
    folder.mkdir()
    assert remember_root(folder) is True
    assert remember_root(folder) is False, "once is enough"
    assert folder.resolve() in default_roots()
    assert default_roots().count(folder.resolve()) == 1

    assert forget_root(folder) is True
    assert folder.resolve() not in default_roots()
    assert forget_root(folder) is False


def test_a_missing_folder_is_skipped_not_forgotten(tmp_path):
    folder = tmp_path / "unmounted"
    folder.mkdir()
    remember_root(folder)
    folder.rmdir()
    assert folder.resolve() not in remembered_roots()

    folder.mkdir()
    assert folder.resolve() in remembered_roots(), "it comes back"


def test_the_user_plugin_folder_is_not_remembered(tmp_path, monkeypatch):
    monkeypatch.setenv("WEAVE_USER_PLUGIN_DIR", str(tmp_path))
    assert remember_root(tmp_path) is False
    assert remembered_roots() == []
