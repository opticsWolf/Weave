# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Dock identity for layout persistence.

Lace keys saved layouts by ``objectName``, which its ``DockWidget``
initialises to the constructor title.  That drifts for docks whose
title is dynamic (numbered inspectors, renamed node mirrors), so the
``NodeDockAdapter`` factories pin an explicit, deterministic
``objectName`` instead.  These tests hold that contract: a saved
layout only round-trips if these names are stable.
"""

from __future__ import annotations

import pytest

QT = pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtWidgets import QApplication, QGraphicsScene  # noqa: E402

from weave.dockadapter import NodeDockAdapter  # noqa: E402
from weave.node.base import Node  # noqa: E402


@pytest.fixture(scope="module")
def qapp() -> QApplication:
    return QApplication.instance() or QApplication([])


def test_dynamic_dock_identity_is_namespaced_and_deterministic(qapp):
    scene = QGraphicsScene()
    dock = NodeDockAdapter.create_dynamic("Inspector", scene)
    assert dock.objectName() == "weave:inspector:Inspector"
    dock2 = NodeDockAdapter.create_dynamic("Inspector (2)", scene)
    assert dock2.objectName() == "weave:inspector:Inspector (2)"


def test_static_dock_identity_is_keyed_by_node_uuid(qapp):
    node = Node("Probe")
    dock = NodeDockAdapter.create_static("Fallback", node)
    assert dock.objectName() == f"weave:node_panel:{node.get_uuid_string()}"


def test_static_dock_identity_survives_title_change(qapp):
    node = Node("Probe")
    dock = NodeDockAdapter.create_static("Fallback", node)
    before = dock.objectName()
    # A rename must touch the window title, never the layout identity.
    dock.setWindowTitle("Renamed")
    assert dock.objectName() == before
