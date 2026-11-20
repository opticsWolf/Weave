# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The window title: the file name and the modified marker (canvas/session.py).

Qt shows the marker from a ``[*]`` placeholder in the window title and
warns on every ``setWindowModified`` when the title has none; a host
without the placeholder chose not to show the marker, so Weave leaves it
alone.  ``bind_window_title`` puts the file name and the placeholder in
front of the host's title.
"""

from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtCore import qInstallMessageHandler  # noqa: E402
from PySide6.QtWidgets import QApplication, QMainWindow  # noqa: E402

from interaction_harness import make_canvas_and_view, pump  # noqa: E402
from weave.canvas.session import bind_window_modified, bind_window_title  # noqa: E402


@pytest.fixture(scope="module")
def qapp() -> QApplication:
    return QApplication.instance() or QApplication([])


class _Undo:
    """The slice of the undo manager the marker reads."""

    def __init__(self) -> None:
        self.is_dirty = False
        self._listeners: list = []

    def add_change_listener(self, fn) -> None:
        self._listeners.append(fn)

    def remove_change_listener(self, fn) -> None:
        self._listeners.remove(fn)

    def set_dirty(self, dirty: bool) -> None:
        self.is_dirty = dirty
        for fn in list(self._listeners):
            fn(self)


class _Canvas:
    def __init__(self) -> None:
        self.undo_manager = _Undo()


@pytest.fixture
def qt_messages():
    messages: list = []
    previous = qInstallMessageHandler(lambda _kind, _ctx, msg: messages.append(msg))
    yield messages
    qInstallMessageHandler(previous)


def _bind(title: str):
    window, canvas = QMainWindow(), _Canvas()
    window.setWindowTitle(title)
    window.show()          # Qt warns only for a window that is shown
    unbind = bind_window_modified(window, canvas)
    return window, canvas.undo_manager, unbind


def test_a_title_with_the_placeholder_shows_the_marker(qapp, qt_messages):
    window, undo, unbind = _bind("Weave[*]")
    undo.set_dirty(True)
    assert window.isWindowModified()
    undo.set_dirty(False)
    assert not window.isWindowModified()
    unbind()
    assert not [m for m in qt_messages if "[*]" in m]


def test_a_title_without_the_placeholder_gets_no_warning(qapp, qt_messages):
    window, undo, unbind = _bind("Weave")
    undo.set_dirty(True)
    undo.set_dirty(False)
    unbind()
    assert not [m for m in qt_messages if "[*]" in m]
    assert not window.isWindowModified()


def test_a_placeholder_added_later_is_honoured(qapp, qt_messages):
    window, undo, unbind = _bind("Weave")
    undo.set_dirty(True)
    window.setWindowTitle("Weave[*]")
    undo.set_dirty(True)
    assert window.isWindowModified()
    unbind()
    assert not [m for m in qt_messages if "[*]" in m]


# ── The file name ───────────────────────────────────────────────────

@pytest.fixture
def titled(qapp):
    canvas, view = make_canvas_and_view()
    window = QMainWindow()
    window.setWindowTitle("Weave — Demo[*]")
    window.show()
    unbind_title = bind_window_title(window, canvas)
    unbind_marker = bind_window_modified(window, canvas)
    yield window, canvas._context_menu_provider, unbind_title
    unbind_marker()
    unbind_title()
    view.close()
    window.close()


def test_an_unsaved_document_is_untitled(titled):
    window, _commands, _unbind = titled
    assert window.windowTitle() == "Untitled[*] — Weave — Demo"


def test_save_open_and_new_show_in_the_title(titled, tmp_path):
    window, commands, _unbind = titled
    path = tmp_path / "graph.json"
    commands.save_file(str(path))
    assert window.windowTitle() == "graph.json[*] — Weave — Demo"
    other = tmp_path / "other.json"
    commands.save_file(str(other))
    commands.load_file(str(path))
    pump(20)
    assert window.windowTitle() == "graph.json[*] — Weave — Demo"
    commands.cmd_new()
    assert window.windowTitle() == "Untitled[*] — Weave — Demo"


def test_the_marker_shows_next_to_the_file_name(titled, qt_messages):
    from test_group_ops import _quiet
    from weave.library.basic import IntInputNode
    from weave.spec.registration import canvas_class

    window, commands, _unbind = titled
    canvas = commands._canvas
    assert not window.isWindowModified()
    node = canvas_class(IntInputNode)()
    canvas.add_node(node, (0, 0))
    commands._on_change_header_color_by_index([node], 1)      # an undo step
    _quiet(canvas)
    assert canvas.undo_manager.is_dirty and window.isWindowModified()
    canvas.undo_manager.mark_clean()
    assert not window.isWindowModified()
    assert not [m for m in qt_messages if "[*]" in m]


def test_unbinding_gives_the_host_its_title_back(titled):
    window, _commands, unbind = titled
    unbind()
    assert window.windowTitle() == "Weave — Demo[*]"
