# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Tests for :mod:`weave.node.item_ownership`.

A node's child items must be owned by their parent item.  A child left
owned by Python is freed from its wrapper -- inside the garbage collector
when the node sits in a reference cycle -- and its destructor then runs
the parent's Python ``itemChange`` mid-collection.  Downstream (Veil) that
was a deterministic access violation under "Garbage-collecting".

The two PySide traps are a parent passed to a ``QGraphicsObject``
constructor, and ``scene()`` answered with ``None``.
"""

from __future__ import annotations

import gc

import pytest
from PySide6.QtCore import QRectF
from PySide6.QtWidgets import (
    QGraphicsObject, QGraphicsRectItem, QGraphicsScene,
)

from weave.node.base import Node
from weave.node.item_ownership import ParentOwnedItem

shiboken6 = pytest.importorskip("shiboken6")


@pytest.fixture(scope="module")
def qapp():
    from PySide6.QtWidgets import QApplication
    yield QApplication.instance() or QApplication([])


def _descendants(item):
    for child in item.childItems():
        yield child
        yield from _descendants(child)


def _python_owned(node):
    return [type(c).__name__ for c in _descendants(node)
            if shiboken6.ownedByPython(c)]


class _Plain(QGraphicsObject):
    def boundingRect(self):
        return QRectF()

    def paint(self, *_args):
        pass


class _Owned(ParentOwnedItem, _Plain):
    pass


# ======================================================================
# The PySide behaviour the mixin exists for
# ======================================================================

def test_pyside_still_releases_an_unscened_item_on_scene(qapp):
    """If this starts failing, PySide fixed it and the mixin can go."""
    parent = QGraphicsRectItem()
    item = _Plain()
    item.setParentItem(parent)

    item.scene()

    assert shiboken6.ownedByPython(item)


# ======================================================================
# ParentOwnedItem
# ======================================================================

def test_scene_on_an_unscened_child_keeps_it_parent_owned(qapp):
    parent = QGraphicsRectItem()
    item = _Owned()
    item.setParentItem(parent)

    assert item.scene() is None
    assert not shiboken6.ownedByPython(item)


def test_scene_in_a_scene_is_unchanged(qapp):
    scene = QGraphicsScene()
    parent = QGraphicsRectItem()
    scene.addItem(parent)
    item = _Owned()
    item.setParentItem(parent)

    assert item.scene() is scene
    assert not shiboken6.ownedByPython(item)


def test_scene_on_a_top_level_item_leaves_it_alone(qapp):
    item = _Owned()

    assert item.scene() is None
    assert shiboken6.ownedByPython(item)


# ======================================================================
# Real nodes
# ======================================================================

def test_every_child_of_a_fresh_node_is_parent_owned(qapp):
    node = Node(title="probe")

    assert list(_descendants(node)), "the node grew no children"
    assert _python_owned(node) == []


def test_children_stay_parent_owned_after_a_config_refresh(qapp):
    """Config refreshes are where the ``if self.scene():`` guards run."""
    node = Node(title="probe")

    for child in _descendants(node):
        refresh = getattr(child, "update_config", None)
        if callable(refresh):
            refresh()

    assert _python_owned(node) == []


def test_collecting_a_node_cycle_never_runs_itemchange(qapp, monkeypatch):
    """The crash path itself: Python ``itemChange`` inside the collector."""
    calls = {"in_gc": 0}
    collecting = {"on": False}
    real = Node.itemChange

    def counting(self, change, value):
        if collecting["on"]:
            calls["in_gc"] += 1
        return real(self, change, value)

    monkeypatch.setattr(Node, "itemChange", counting)
    gc.collect()
    for _ in range(20):
        node = Node(title="cycle")
        node._self_ref = node            # guarantee a cycle
    del node

    collecting["on"] = True
    try:
        gc.collect()
    finally:
        collecting["on"] = False

    assert calls["in_gc"] == 0
