# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Panel-mirroring contracts for the silk/library composite widgets.

Reproduces what NodePanel does — clone via the widget's MirrorContract,
wire value + display properties — and asserts the mirror actually shows
the display state that arrives via direct method calls on the source
(catalog rows, detail entries, inherited hook marking, permission caps).
These were exactly the states missing from mirrors before the
display_properties declarations existed.
"""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import pytest


@pytest.fixture(scope="module")
def qapp():
    from PySide6.QtWidgets import QApplication
    app = QApplication.instance() or QApplication([])
    yield app


def _mirror_pair(source):
    """Clone + wire like the panel: value, display and action proxy."""
    from weave.panel.mirror_contracts import (
        resolve_mirror_contract,
        wire_action_proxy,
        wire_display_properties,
        read_user_property,
        write_user_property,
    )

    spec = resolve_mirror_contract(source)
    assert spec is not None
    mirror = spec.clone(source, None)
    wire_display_properties(spec, source, mirror)
    wire_action_proxy(spec, source, mirror)

    def push_value():
        write_user_property(mirror, read_user_property(source))
    push_value()
    return mirror, push_value


def test_tool_tree_mirror_shows_catalog(qapp):
    from weave.plugins.silk.widgets.tool_tree import ToolTreeWidget

    source = ToolTreeWidget(checkable=True)
    catalog = [
        {"name": "read_file", "category": "file", "risk": "low",
         "tags": ["read"], "description": "read", "parameters": {}},
        {"name": "ripgrep_search", "category": "search", "risk": "low",
         "tags": ["search"], "description": "search", "parameters": {}},
    ]
    source.set_value(["read_file"])

    mirror, push_value = _mirror_pair(source)
    source.set_catalog(catalog)   # display state arrives after wiring
    push_value()

    assert mirror._tree.topLevelItemCount() == 2, "mirror must show categories"
    assert mirror.catalog() == catalog
    assert mirror.get_value() == ["read_file"], "checks must survive in mirror"

    source.deleteLater(); mirror.deleteLater()


def test_tool_tree_mirror_selection_drives_source_detail(qapp):
    """Selecting a tool in the MIRROR must re-focus it on the source, so
    the node-wired detail preview (and its own mirror) update."""
    from weave.plugins.silk.widgets.tool_tree import (
        ToolDetailWidget, ToolTreeWidget,
    )

    tree = ToolTreeWidget(checkable=True)
    detail = ToolDetailWidget()
    tree.tool_focused.connect(detail.show_tool)   # node wiring (source side)

    catalog = [
        {"name": "read_file", "category": "file", "risk": "low",
         "tags": [], "description": "read", "parameters": {}},
        {"name": "write_file", "category": "file", "risk": "medium",
         "tags": [], "description": "write", "parameters": {}},
    ]
    tree.set_catalog(catalog)

    tree_mirror, _ = _mirror_pair(tree)
    detail_mirror, _ = _mirror_pair(detail)

    # User clicks "write_file" in the PANEL tree…
    tree_mirror.focus_tool("write_file")

    # …the source tree follows, the source detail updates, and the
    # detail's own mirror shows it too.
    assert tree._tree.currentItem().data(0, 256) == "write_file"  # UserRole
    assert detail.shownTool()["name"] == "write_file"
    assert detail_mirror.shownTool()["name"] == "write_file"

    for w in (tree, detail, tree_mirror, detail_mirror):
        w.deleteLater()


def test_tool_detail_mirror_shows_entry(qapp):
    from weave.plugins.silk.widgets.tool_tree import ToolDetailWidget

    source = ToolDetailWidget()
    mirror, _ = _mirror_pair(source)

    source.show_tool({
        "name": "write_file", "category": "file", "risk": "medium",
        "tags": ["write"], "description": "writes", "parameters": {},
    })
    assert mirror.shownTool()["name"] == "write_file"
    top = mirror._tree.topLevelItem(0)
    assert top.text(0) == "Name" and top.text(1) == "write_file"

    source.deleteLater(); mirror.deleteLater()


def test_hook_select_mirror_shows_inherited_marking(qapp):
    from weave.plugins.silk.widgets.hook_select import HookSelectWidget

    source = HookSelectWidget()
    source.set_value({"names": ["log_tool_calls"], "configs": {}})

    mirror, push_value = _mirror_pair(source)
    source.set_inherited(["log_tool_calls", "timing"])
    push_value()

    assert mirror.inheritedNames() == ["log_tool_calls", "timing"]
    texts = [
        mirror._list.item(i).text() for i in range(mirror._list.count())
    ]
    stacked = [t for t in texts if "runs twice" in t]
    marked = [t for t in texts if "already on ToolBox" in t]
    assert stacked and "log_tool_calls" in stacked[0], \
        "checked+inherited must show the stacking notice in the mirror"
    assert marked and "timing" in marked[0], \
        "unchecked inherited must show the ToolBox marking in the mirror"

    source.deleteLater(); mirror.deleteLater()


def test_permission_downselect_mirror_shows_grants(qapp, tmp_path):
    from weave.library.file_permission.widgets.file_permission_list import (
        PermissionDownselectTreeWidget,
    )

    file_a = tmp_path / "a.txt"
    file_a.touch()

    source = PermissionDownselectTreeWidget()
    mirror, push_value = _mirror_pair(source)

    source.set_available(
        [str(tmp_path)],
        [{"path": str(file_a), "mode": "read_write"}],
    )
    push_value()

    grants = mirror.availableGrants()
    assert grants["roots"] == [str(tmp_path)]
    assert grants["entries"][0]["mode"] == "read_write"
    assert mirror._tree.topLevelItemCount() >= 1, "mirror must show rows"

    source.deleteLater(); mirror.deleteLater()
