# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The viewport travels with the graph.

``_serialize_view`` and ``_restore_view`` were placeholders returning
``{}`` and doing nothing, so every save, every autosave snapshot and
every relaunch handoff carried an empty ``view`` section: the graph came
back and the user's place in it did not.
"""

from __future__ import annotations

import json
import os
import sys

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


@pytest.fixture
def scene_and_view():
    from PySide6.QtWidgets import QApplication

    QApplication.instance() or QApplication([])
    from weave.canvas.core import Canvas
    from weave.canvas.view import CanvasView

    scene = Canvas()
    view = CanvasView(scene)
    view.resize(800, 600)
    yield scene, view
    try:
        scene._node_manager.clear_all()
    except Exception:                       # noqa: BLE001 — best effort
        pass
    view.deleteLater()
    QApplication.processEvents()


def _serializer(scene):
    """The canvas's own serializer, registry map and all."""
    from weave.canvas.session import commands_for
    return commands_for(scene)._get_serializer()


def test_zoom_and_centre_round_trip(scene_and_view):
    from PySide6.QtCore import QPointF

    scene, view = scene_and_view
    serializer = _serializer(scene)
    view._perform_safe_zoom_and_center(1.75, QPointF(320.0, -140.0))

    saved = json.loads(serializer.serialize(scene, view))
    assert saved["view"]["zoom"] == pytest.approx(1.75)

    view._perform_safe_zoom_and_center(1.0, QPointF(0.0, 0.0))
    serializer.deserialize(json.dumps(saved), scene, view)

    assert view._current_zoom == pytest.approx(1.75)
    centre = view.mapToScene(view.viewport().rect().center())
    assert centre.x() == pytest.approx(320.0, abs=2.0)
    assert centre.y() == pytest.approx(-140.0, abs=2.0)


def test_a_file_without_a_view_section_still_loads(scene_and_view):
    """Every graph saved before this change is one of those."""
    scene, view = scene_and_view
    serializer = _serializer(scene)
    saved = json.loads(serializer.serialize(scene, view))
    saved.pop("view")

    serializer.deserialize(json.dumps(saved), scene, view)
    assert view._current_zoom == pytest.approx(1.0)


@pytest.mark.parametrize("section", [
    {},                                  # written by a view that refused
    {"zoom": 2.0},                       # half a section
    {"zoom": "wide", "center": [1, 2]},  # hand-edited
    {"zoom": 0.0, "center": [1, 2]},     # a transform that cannot exist
    {"zoom": 1.5, "center": None},
])
def test_an_unusable_view_section_is_ignored(scene_and_view, section):
    """A viewport is a convenience; it must never cost the graph.

    The user hand-edits these files, and an older or a newer Weave will
    write sections this one does not know.
    """
    scene, view = scene_and_view
    serializer = _serializer(scene)
    saved = json.loads(serializer.serialize(scene, view))
    saved["view"] = section

    serializer.deserialize(json.dumps(saved), scene, view)
    assert view._current_zoom == pytest.approx(1.0)


def test_an_absurd_zoom_is_clamped_not_obeyed(scene_and_view):
    """Otherwise the graph is somewhere off the edge of a blank field."""
    scene, view = scene_and_view
    serializer = _serializer(scene)
    saved = json.loads(serializer.serialize(scene, view))
    saved["view"] = {"zoom": 5000.0, "center": [0.0, 0.0]}

    serializer.deserialize(json.dumps(saved), scene, view)
    assert view._current_zoom <= view._config.get("zoom_max", 10.0)


def test_the_session_snapshot_carries_the_viewport(scene_and_view, tmp_path):
    """The reason this matters: a relaunch restores a place, not a graph."""
    from PySide6.QtCore import QPointF

    from weave.canvas.session import SessionAutosave

    scene, view = scene_and_view
    view._perform_safe_zoom_and_center(0.5, QPointF(-90.0, 60.0))
    saver = SessionAutosave(scene, directory=tmp_path)
    try:
        snapshot = saver.snapshot()
    finally:
        saver.stop()

    assert snapshot is not None
    assert snapshot.graph["view"]["zoom"] == pytest.approx(0.5)
    assert snapshot.graph["view"]["center"][0] == pytest.approx(-90.0, abs=2.0)
