# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Dock panels and group members (docs/NODE_GROUPS_PLAN.md §7, the
frozen dock).

Mirroring a group must not show any widget as a window of its own: on
Windows, Lace's native-frame theme gives a shown window a native handle,
and a native widget inside a dock makes the dock and its neighbours
native, which stops their title bars taking clicks.

A node that joins a group loses its panels, as a deleted node does: a
mirror closes, an inspector lets go and follows the selection.
"""

from __future__ import annotations

import json
from pathlib import Path

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from interaction_harness import pump  # noqa: E402
from lace import native_frame  # noqa: E402
from PySide6.QtCore import QEvent, QObject, Qt  # noqa: E402
from PySide6.QtWidgets import QApplication, QWidget  # noqa: E402
from test_group_ops import _quiet  # noqa: E402
import test_group_panel  # noqa: E402
from test_group_panel import _inspector, _mirror, _select  # noqa: E402

from weave.canvas.undo_commands import get_node_uid  # noqa: E402
from weave.group.ops import find_group, ungroup  # noqa: E402

#: The window, canvas and group of ``test_group_panel``.
host = test_group_panel.host


class _WindowSpy(QObject):
    """Records every widget shown as a window."""

    def __init__(self) -> None:
        super().__init__()
        self.shown: list = []

    def eventFilter(self, obj, event) -> bool:
        if (event.type() == QEvent.Type.Show and obj.isWidgetType()
                and obj.isWindow()):
            self.shown.append(type(obj).__name__)
        return False


@pytest.fixture
def window_spy():
    spy = _WindowSpy()
    app = QApplication.instance()
    app.installEventFilter(spy)
    yield spy
    app.removeEventFilter(spy)


@pytest.fixture
def real_frames(monkeypatch):
    """Lace's native-frame theme as on Windows: it calls winId() on every
    window it themes (the DWM calls themselves are no-ops)."""
    monkeypatch.setattr(native_frame, "_has_dwm", lambda: True)
    monkeypatch.setattr(native_frame, "_dwm_set", lambda *a: True)
    monkeypatch.setattr(native_frame, "_frame_changed", lambda *a: None)


def _natives(commands) -> list:
    window = commands._get_main_window()
    return [type(w).__name__ for w in window.findChildren(QWidget)
            if w.testAttribute(Qt.WidgetAttribute.WA_NativeWindow)]


def _static(commands, node):
    return commands._static_docks.get(commands._node_uuid_str(node))


# ── No window of its own ────────────────────────────────────────────

def test_mirroring_a_group_shows_no_window(host, window_spy):
    commands, _canvas, group, *_rest = host
    _mirror(commands, group)
    assert window_spy.shown == []


def test_an_inspector_on_a_group_shows_no_window(host, window_spy):
    commands, canvas, group, *_rest, sink = host
    dock = _inspector(commands)
    for item in (group, sink, group):
        _select(canvas, item)
    assert dock.panel.node is group
    assert window_spy.shown == []


def test_a_group_mirror_makes_no_dock_native(host, real_frames):
    commands, _canvas, group, *_rest = host
    _mirror(commands, group)
    assert _natives(commands) == []


def test_a_plain_mirror_after_a_group_mirror_is_not_native(host, real_frames):
    commands, _canvas, group, *_rest, sink = host
    _mirror(commands, group)
    commands.cmd_mirror_node(sink)
    pump(20)
    assert _static(commands, sink) is not None
    assert _natives(commands) == []


# ── A grouped node's panels ─────────────────────────────────────────

@pytest.fixture
def loose(host):
    """The host with its group dissolved: src, dbl, extra, sink loose."""
    commands, canvas, group, src, dbl, extra, sink = host
    ungroup(canvas, group)
    _quiet(canvas)
    pump(20)
    canvas.undo_manager.clear()
    return commands, canvas, src, dbl, extra, sink


def _group(commands, canvas, *nodes):
    canvas.clearSelection()
    for node in nodes:
        node.setSelected(True)
    group = commands.cmd_group_selected()
    _quiet(canvas)
    pump(30)
    return group


def test_grouping_a_mirrored_node_closes_its_mirror(loose):
    commands, canvas, src, dbl, *_rest = loose
    commands.cmd_mirror_node(src)
    pump(20)
    dock = _static(commands, src)
    assert dock is not None

    _group(commands, canvas, src, dbl)

    assert _static(commands, src) is None
    assert commands._node_uuid_str(src) not in commands._static_docks


def test_a_hidden_mirror_of_a_grouped_node_goes_too(loose):
    commands, canvas, src, dbl, *_rest = loose
    commands.cmd_mirror_node(src)
    pump(20)
    _static(commands, src).hide_dock()
    pump(20)
    _group(commands, canvas, src, dbl)
    assert _static(commands, src) is None


def test_a_pinned_inspector_on_a_grouped_node_follows_the_group(loose):
    commands, canvas, src, dbl, *_rest = loose
    dock = _inspector(commands)
    _select(canvas, src)
    dock.panel._header.set_pin_checked(True)
    dock.panel._on_pin_toggled(True)

    group = _group(commands, canvas, src, dbl)

    assert not dock.panel.is_pinned
    assert dock.panel.node is group


def test_undoing_the_group_brings_no_mirror_back(loose):
    commands, canvas, src, dbl, *_rest = loose
    commands.cmd_mirror_node(src)
    pump(20)
    _group(commands, canvas, src, dbl)
    commands.cmd_undo()
    _quiet(canvas)
    pump(30)
    assert getattr(src, "_group", None) is None
    assert _static(commands, src) is None


def test_a_group_member_is_not_mirrored(host):
    commands, _canvas, _group_node, src, *_rest = host
    commands.cmd_mirror_node(src)
    pump(20)
    assert _static(commands, src) is None


def test_a_files_mirror_of_a_member_is_not_reopened(host, tmp_path):
    commands, canvas, group, src, *_rest = host
    path = tmp_path / "graph.json"
    commands.save_file(str(path))
    data = json.loads(Path(path).read_text(encoding="utf-8"))
    # A hand-edited entry: a mirror of the member itself.
    data["panels"]["static"].append({"node_uuid": get_node_uid(src),
                                     "title": "member", "hidden": False})
    Path(path).write_text(json.dumps(data), encoding="utf-8")

    commands._clear_canvas_silent()
    _quiet(canvas)
    pump(20)
    commands.load_file(str(path))
    _quiet(canvas)
    pump(50)

    loaded = find_group(canvas, group.unique_id)
    assert loaded is not None
    assert commands._static_docks == {}
