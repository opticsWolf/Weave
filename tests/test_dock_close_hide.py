# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Hiding and closing inspector and mirror docks.

* **Hiding** went past Lace: ``hide_dock`` hid the dock frame only, so
  its area stayed up with a tab and no content (stale paint, title bars
  drawn mid-panel).  It now hides through Lace and keeps the panel's
  node; ``show_dock`` brings the same dock back.
* **Closing** (the close button) left the dock in Lace, closed and
  unbound, while Weave forgot it: an orphan in the layout, and the next
  mirror of the node added a second dock under the same objectName.  A
  closed dock is now taken out of Lace and deleted.
"""

from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from interaction_harness import pump  # noqa: E402
from lace import DockAreaWidget  # noqa: E402
from test_panel_lifetime import _build_host, _drain, _TextNode  # noqa: E402

shiboken6 = pytest.importorskip("shiboken6")


@pytest.fixture
def host(qapp):
    window, commands, canvas = _build_host()
    window.resize(1000, 700)
    window.show()
    node, other = _TextNode(), _TextNode("Other")
    canvas.addItem(node)
    canvas.addItem(other)
    pump(30)
    yield window, commands, canvas, node, other
    commands.cmd_close_all_panels()
    _drain(qapp)
    window.close()


@pytest.fixture
def qapp():
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


def _manager(window):
    return window.dock_manager


def _areas(window):
    return [a for a in _manager(window)._root.findChildren(DockAreaWidget)
            if shiboken6.isValid(a)]


def _settle(qapp):
    pump(20)
    _drain(qapp)
    pump(20)


# ── Closing ─────────────────────────────────────────────────────────

def test_closing_a_mirror_takes_it_out_of_lace(qapp, host):
    window, commands, _canvas, node, _other = host
    commands.cmd_mirror_node(node)
    dock = commands._static_docks[node.get_uuid_string()]
    name = dock.objectName()
    areas = len(_areas(window))

    dock.toggle_view(False)                     # the close button
    _settle(qapp)

    assert not shiboken6.isValid(dock)
    assert node.get_uuid_string() not in commands._static_docks
    assert name not in _manager(window).dock_widgets_map()
    assert len(_areas(window)) == areas - 1


def test_mirroring_again_after_a_close_makes_one_dock(qapp, host):
    window, commands, _canvas, node, _other = host
    commands.cmd_mirror_node(node)
    commands._static_docks[node.get_uuid_string()].toggle_view(False)
    _settle(qapp)

    commands.cmd_mirror_node(node)
    dock = commands._static_docks[node.get_uuid_string()]
    _settle(qapp)

    named = [a for a in _areas(window)
             if any(d.objectName() == dock.objectName() for d in a.dock_widgets())]
    assert len(named) == 1
    assert dock.panel.node is node and not dock.is_closed()


def test_closing_an_inspector_takes_it_out_of_lace(qapp, host):
    window, commands, _canvas, _node, _other = host
    commands.cmd_add_dynamic_panel()
    dock = commands._dynamic_docks[0]
    name = dock.objectName()

    dock.toggle_view(False)
    _settle(qapp)

    assert commands._dynamic_docks == []
    assert not shiboken6.isValid(dock)
    assert name not in _manager(window).dock_widgets_map()


def test_closing_all_panels_leaves_only_the_host_docks(qapp, host):
    window, commands, _canvas, node, other = host
    commands.cmd_mirror_node(node)
    commands.cmd_mirror_node(other)
    commands.cmd_add_dynamic_panel()
    commands._static_docks[other.get_uuid_string()].toggle_view(False)
    _settle(qapp)

    commands.cmd_close_all_panels()
    _settle(qapp)

    assert list(_manager(window).dock_widgets_map()) == ["Canvas"]
    assert len(_areas(window)) == 1


def test_a_deleted_node_takes_its_mirror_out_of_lace(qapp, host):
    window, commands, canvas, node, _other = host
    commands.cmd_mirror_node(node)
    dock = commands._static_docks[node.get_uuid_string()]

    canvas.remove_node(node)
    _settle(qapp)

    assert not shiboken6.isValid(dock)
    assert list(_manager(window).dock_widgets_map()) == ["Canvas"]


# ── Hiding ──────────────────────────────────────────────────────────

def test_hiding_goes_through_lace_and_keeps_the_panels(qapp, host):
    window, commands, _canvas, node, _other = host
    commands.cmd_mirror_node(node)
    commands.cmd_add_dynamic_panel()
    mirror = commands._static_docks[node.get_uuid_string()]
    inspector = commands._dynamic_docks[0]
    closed = []
    mirror.dock_closed.connect(lambda: closed.append("mirror"))
    inspector.dock_closed.connect(lambda: closed.append("inspector"))
    _settle(qapp)

    commands.cmd_hide_all_panels()
    _settle(qapp)

    assert closed == []
    assert mirror.is_closed() and inspector.is_closed()
    assert not mirror.dock_area_widget().isVisible()
    assert not inspector.dock_area_widget().isVisible()
    assert mirror.panel.node is node                     # still linked
    assert commands._static_docks[node.get_uuid_string()] is mirror
    assert commands._dynamic_docks == [inspector]

    commands.cmd_show_all_panels()
    _settle(qapp)

    assert not mirror.is_closed() and mirror.isVisible()
    assert not inspector.is_closed() and inspector.isVisible()
    assert mirror.panel.node is node and mirror.panel._mirrors


def test_mirroring_a_hidden_mirror_shows_the_same_dock(qapp, host):
    _window, commands, _canvas, node, _other = host
    commands.cmd_mirror_node(node)
    dock = commands._static_docks[node.get_uuid_string()]
    dock.hide_dock()
    _settle(qapp)

    commands.cmd_mirror_node(node)
    _settle(qapp)

    assert commands._static_docks[node.get_uuid_string()] is dock
    assert not dock.is_closed() and dock.isVisible()


def test_a_new_inspector_skips_a_hidden_ones_area(qapp, host):
    _window, commands, _canvas, _node, _other = host
    commands.cmd_add_dynamic_panel()
    hidden = commands._dynamic_docks[0]
    hidden.hide_dock()
    _settle(qapp)

    commands.cmd_add_dynamic_panel()
    fresh = commands._dynamic_docks[1]
    _settle(qapp)

    assert fresh.dock_area_widget() is not hidden.dock_area_widget()
    assert fresh.isVisible() and hidden.is_closed()
