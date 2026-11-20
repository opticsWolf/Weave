# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Walking a layout without leaving item wrappers behind
(``weave.widgets.layout_items``).

A bare ``QLayout.itemAt`` keeps the item's PySide wrapper alive as a
child of the layout's wrapper.  When the cyclic collector frees the
widget tree, that wrapper deletes an item the layout deletes again: heap
corruption (``0xC0000374``), which killed the test run at teardown.  The
helpers release each item wrapper once it has been used.
"""

from __future__ import annotations

import os
import subprocess
import sys
import textwrap
from pathlib import Path

import pytest

QT = pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

import shiboken6  # noqa: E402
from PySide6.QtWidgets import (  # noqa: E402
    QApplication, QHBoxLayout, QLabel, QVBoxLayout, QWidget,
)

from weave.widgets.layout_items import (  # noqa: E402
    item_layout, item_widget, layout_items, release_item,
)


@pytest.fixture(scope="module")
def qapp() -> QApplication:
    return QApplication.instance() or QApplication([])


def _tree():
    root = QWidget()
    layout = QVBoxLayout(root)
    label = QLabel("a")
    layout.addWidget(label)
    row = QHBoxLayout()
    layout.addLayout(row)
    layout.addStretch(1)
    return root, layout, label, row


def test_items_are_released_and_what_they_hold_is_not(qapp):
    root, layout, label, row = _tree()
    seen = []
    for item in layout_items(layout):
        seen.append(item)
        assert shiboken6.isValid(item)
    # The widget item and the spacer are released; the sub-layout's item
    # is the layout's own QObject wrapper and is left alone.
    assert [shiboken6.isValid(i) for i in seen] == [False, True, False]
    assert shiboken6.isValid(label) and label.text() == "a"
    assert shiboken6.isValid(row) and row.count() == 0
    # A fresh walk makes fresh, usable wrappers.
    fresh = layout.itemAt(0)
    assert shiboken6.isValid(fresh) and fresh.widget() is label
    release_item(fresh)


def test_widget_and_layout_lookups(qapp):
    root, layout, label, row = _tree()
    assert item_widget(layout, 0) is label
    assert item_widget(layout, 1) is None
    assert item_layout(layout, 1) is row
    assert item_layout(layout, 0) is None
    assert item_widget(layout, 99) is None
    release_item(None)                       # a no-op


_COLLECT = textwrap.dedent("""
    import gc, os, sys
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication, QLabel, QVBoxLayout, QWidget
    from weave.widgets.layout_items import layout_items

    app = QApplication([])

    def make():
        root = QWidget()
        layout = QVBoxLayout(root)
        for _ in range(3):
            layout.addWidget(QLabel("x"))
        layout.addStretch(1)
        for item in layout_items(layout):
            item.widget()
        root._self = root                    # left for the cyclic collector

    for _ in range(300):
        make()
    gc.collect()
    print("ok", flush=True)
""")


def test_cyclic_widget_trees_collect_cleanly():
    """Trees walked with the helpers and freed by the collector do not
    corrupt the heap.  A bare ``itemAt`` walk crashes this (Windows,
    PySide6 6.11) in a subprocess, so a regression cannot take the run
    down with it."""
    root = Path(__file__).resolve().parents[1]
    env = dict(os.environ)
    env["PYTHONPATH"] = os.pathsep.join(
        p for p in (str(root), env.get("PYTHONPATH")) if p)
    out = subprocess.run([sys.executable, "-c", _COLLECT], cwd=root, env=env,
                         capture_output=True, text=True, timeout=120)
    assert out.returncode == 0 and "ok" in out.stdout, (out.returncode, out.stderr[-2000:])
