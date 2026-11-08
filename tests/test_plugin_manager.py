# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The Plugin Manager, end to end (HOT_RELOAD_PLAN Phase 2 acceptance).

The phase's acceptance criterion is one sentence: *drop a new plugin
folder in, click Load, place its node, and rehydrate a ghost from a
previously-degraded file — no restart.*  This file is that sentence,
executed.
"""

from __future__ import annotations

import json
import os
import sys
import textwrap

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.engine import suite_loader  # noqa: E402

ID_A = "55555555-5555-4555-8555-555555555555"
ID_B = "66666666-6666-4666-8666-666666666666"

SUITE_NODE = textwrap.dedent('''
    from weave.node.base import BaseControlNode
    from weave.registry import register_node


    @register_node
    class DroppedInNode(BaseControlNode):
        node_class = "Test"
        node_subclass = "DroppedIn"
        node_name = "Dropped In"
        node_description = "Arrived without a restart."
        node_tags = ()

        def __init__(self, title: str = "Dropped In", **kw):
            super().__init__(title, **kw)
            self.add_input("in", datatype="any")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            return {"out": inputs.get("in")}
''')


def _app():
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


@pytest.fixture
def dropped_in(tmp_path, monkeypatch):
    """A brand-new plugin folder, exactly as a user would drop one in.

    The suite keeps its modules after the test, on purpose.  Unloading a
    module whose classes still have live instances — a node the test
    holds, a Qt object queued for deletion — leaves those instances with
    a cleared globals dict, and the crash lands in an unrelated test
    much later.  The application never does that either; suites are
    loaded, not unloaded.  A per-test directory name keeps the runs
    independent instead.
    """
    name = f"dropped_{abs(hash(tmp_path)) % 10 ** 8}"
    root = tmp_path / "plugins"
    suite = root / name
    (suite / "nodes").mkdir(parents=True)
    (suite / "__init__.py").write_text("", encoding="utf-8")
    (suite / "nodes" / "__init__.py").write_text("", encoding="utf-8")
    (suite / "nodes" / "dropped.py").write_text(SUITE_NODE, encoding="utf-8")
    monkeypatch.setenv(suite_loader.USER_DIR_ENV, str(root))
    return name


@pytest.fixture
def canvas():
    """A canvas that is torn down *before* any suite is unloaded.

    Nodes queue a post-init evaluation timer, so a canvas left alive
    holding instances of a class whose module has been removed crashes
    the next test that pumps the event loop.  The application never
    unloads a suite under a live canvas; the test has to be as careful.
    """
    from PySide6.QtWidgets import QApplication

    _app()                       # a scene without an application crashes Qt

    from weave.canvas.core import Canvas
    scene = Canvas()
    yield scene
    try:
        scene._node_manager.clear_all()
    except Exception:  # noqa: BLE001 — teardown is best effort
        pass
    QApplication.processEvents()


def _graph_needing(cls_name="DroppedInNode"):
    return {
        "meta": {"version": "4.0"}, "canvas": {},
        "nodes": [{
            "id": ID_B, "class": cls_name,
            "suite": "weave_user_plugins.dropped",
            "version": 1, "state_api": 1,
            "state": {
                "id": ID_B, "title": "Waiting", "pos": (120.0, 30.0),
                "inputs": [{"name": "in", "datatype": "any",
                            "is_output": False, "description": ""}],
                "outputs": [{"name": "out", "datatype": "any",
                             "is_output": True, "description": ""}],
                "widget_data": {"kept": True},
            },
        }],
        "connections": [],
    }


def test_the_phase_2_acceptance_criterion(dropped_in, canvas):
    """Drop a folder in, load it, place its node, and the ghost comes back."""
    app = _app()  # noqa: F841

    from weave.canvas.plugin_manager import load_suite_into_session
    from weave.canvas.serializer import GraphSerializer
    from weave.registry.core import NodeRegistry

    registry = NodeRegistry()
    serializer = GraphSerializer(registry)

    # The file arrives before the plugin does.
    serializer.deserialize(json.dumps(_graph_needing()), canvas)
    ghosts = [i for i in canvas.items() if getattr(i, "is_ghost", False)]
    assert len(ghosts) == 1

    report = load_suite_into_session(dropped_in, canvas, registry)

    assert report.ok and report.committed
    assert report.classes == ("DroppedInNode",)
    assert report.rehydrated == ("DroppedInNode",)

    # The node type is placeable — no restart.
    cls = registry.get_node_class("DroppedInNode")
    assert cls is not None
    canvas.add_node(cls(), (400, 400))

    # And the ghost is gone, replaced by the real thing with its data.
    assert not [i for i in canvas.items() if getattr(i, "is_ghost", False)]
    revived = [i for i in canvas.items() if isinstance(i, cls)]
    assert len(revived) == 2                       # rehydrated + placed
    saved = json.loads(serializer.serialize(canvas))
    written = next(n for n in saved["nodes"] if n["id"] == ID_B)
    assert written["class"] == "DroppedInNode"


def test_a_failed_load_leaves_the_canvas_alone(tmp_path, monkeypatch, canvas):
    """The session must be exactly as it was — placeholders included."""
    app = _app()  # noqa: F841

    root = tmp_path / "plugins"
    suite = root / "broken"
    (suite / "nodes").mkdir(parents=True)
    (suite / "__init__.py").write_text("", encoding="utf-8")
    (suite / "nodes" / "__init__.py").write_text("", encoding="utf-8")
    (suite / "nodes" / "boom.py").write_text(
        "raise RuntimeError('not today')\n", encoding="utf-8")
    monkeypatch.setenv(suite_loader.USER_DIR_ENV, str(root))

    from weave.canvas.plugin_manager import load_suite_into_session
    from weave.canvas.serializer import GraphSerializer
    from weave.registry.core import NodeRegistry

    registry = NodeRegistry()
    serializer = GraphSerializer(registry)
    serializer.deserialize(json.dumps(_graph_needing()), canvas)

    report = load_suite_into_session("broken", canvas, registry)

    assert not report.ok
    assert registry.get_all_nodes() == []
    assert len([i for i in canvas.items() if getattr(i, "is_ghost", False)]) == 1


def test_the_dialog_lists_suites_without_importing_them(dropped_in):
    app = _app()  # noqa: F841

    from weave.canvas.plugin_manager import PluginManagerDialog

    dialog = PluginManagerDialog()
    try:
        rows = {dialog._tree.topLevelItem(i).text(0): dialog._tree.topLevelItem(i)
                for i in range(dialog._tree.topLevelItemCount())}
        assert dropped_in in rows
        assert rows[dropped_in].text(1) == "user"
        assert rows[dropped_in].text(2) == "available"
        assert f"weave_user_plugins.{dropped_in}" not in sys.modules, \
            "opening the window must not execute a user directory"
    finally:
        from PySide6.QtWidgets import QApplication
        dialog.deleteLater()
        QApplication.processEvents()


if __name__ == "__main__":
    raise SystemExit(pytest.main([__file__, "-v"]))
