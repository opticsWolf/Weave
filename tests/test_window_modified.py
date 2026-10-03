# -*- coding: utf-8 -*-
"""The window-modified marker follows the dirty flag (canvas/session.py).

Qt shows it from a ``[*]`` placeholder in the window title and warns on
every ``setWindowModified`` when the title has none; a host without the
placeholder chose not to show the marker, so Weave leaves it alone.
"""

from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtCore import qInstallMessageHandler  # noqa: E402
from PySide6.QtWidgets import QApplication, QMainWindow  # noqa: E402

from weave.canvas.session import bind_window_modified  # noqa: E402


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
