# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Hot reload, end to end (HOT_RELOAD_PLAN §3.5/§3.6, Phase 3 acceptance).

The phase's acceptance criterion: *edit a node's compute() and its
widget layout, reload, and every existing instance on the canvas keeps
its position, widget values and connections while running the new code;
Ctrl+Z restores the previous session state.*  The last test here is that
sentence, executed.
"""

from __future__ import annotations

import os
import sys
import textwrap

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.engine import suite_loader  # noqa: E402
from weave.registry.core import NodeRegistry  # noqa: E402


def _app():
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


_EOL = chr(10)
_INDENT = ' ' * 8
_OUT_PORT = 'self.add_output("out", datatype="any")'
_EXTRA_PORT = 'self.add_output("extra", datatype="any")'

SUITE_V1 = textwrap.dedent('''
    from PySide6.QtWidgets import QFormLayout, QSpinBox

    from weave.node.base import BaseControlNode
    from weave.registry import register_node
    from weave.widgetcore import PortRole, WidgetCore


    @register_node
    class ReloadableNode(BaseControlNode):
        node_class = "Test"
        node_subclass = "Reloadable"
        node_name = "Reloadable"
        node_description = "First revision."
        node_tags = ()
        REVISION = 1
        LABEL = "Count:"

        def __init__(self, title: str = "Reloadable", **kw):
            super().__init__(title, **kw)
            self.add_input("in", datatype="any")
            self.add_output("out", datatype="any")

            form = QFormLayout()
            self._widget_core = WidgetCore(layout=form)
            self._widget_core.set_node(self)
            spin = QSpinBox()
            spin.setRange(0, 999)
            spin.setValue(1)
            form.addRow(self.LABEL, spin)
            self._widget_core.register_widget(
                "count", spin, role=PortRole.INTERNAL, datatype="int",
                default=1, add_to_layout=False)
            self.set_content_widget(self._widget_core)

        def compute(self, inputs):
            return {"out": "v1"}
''')

#: Second revision: new compute(), an extra port and a relabelled widget
#: row — the three edits the acceptance criterion names, in one file.
SUITE_V2 = (SUITE_V1
            .replace('REVISION = 1', 'REVISION = 2')
            .replace('"First revision."', '"Second revision."')
            .replace('LABEL = "Count:"', 'LABEL = "Iterations:"')
            .replace('return {"out": "v1"}', 'return {"out": "v2"}')
            .replace(_OUT_PORT, _OUT_PORT + _EOL + _INDENT + _EXTRA_PORT))

#: A revision that does not import at all.
SUITE_BROKEN = SUITE_V1 + _EOL + "raise RuntimeError('not today')" + _EOL

#: A revision whose output port is gone, so a wire cannot be reattached.
SUITE_NO_PORT = SUITE_V1.replace(_INDENT + _OUT_PORT + _EOL, '')


class Suite:
    """A user plugin folder whose source can be rewritten in place."""

    def __init__(self, root, name):
        self.root = root
        self.name = name
        self.file = root / name / "nodes" / "reloadable.py"

    def write(self, source: str) -> None:
        self.file.write_text(source, encoding="utf-8")


@pytest.fixture
def suite(tmp_path, monkeypatch):
    """A loadable suite on disk, with a per-test package name.

    The name is unique per test for the reason Phase 2's fixture spells
    out: suites are loaded, never unloaded, and tearing a module out
    from under live instances is what crashes an unrelated test later.
    """
    name = f"reloadable_{abs(hash(tmp_path)) % 10 ** 8}"
    root = tmp_path / "plugins"
    (root / name / "nodes").mkdir(parents=True)
    (root / name / "__init__.py").write_text("", encoding="utf-8")
    (root / name / "nodes" / "__init__.py").write_text("", encoding="utf-8")
    monkeypatch.setenv(suite_loader.USER_DIR_ENV, str(root))
    made = Suite(root, name)
    made.write(SUITE_V1)
    return made


@pytest.fixture
def canvas():
    from PySide6.QtWidgets import QApplication

    _app()
    from weave.canvas.core import Canvas
    scene = Canvas()
    yield scene
    try:
        scene._node_manager.clear_all()
    except Exception:  # noqa: BLE001 — teardown is best effort
        pass
    QApplication.processEvents()


def _revision(registry, name="ReloadableNode"):
    return getattr(registry.get_node_class(name), "REVISION", None)


# ── the registry half ─────────────────────────────────────────────────────

def test_reloading_something_never_loaded_says_so(suite):
    report = suite_loader.reload_suite(suite.name, NodeRegistry())
    assert not report.ok
    assert "use Load first" in report.note


def test_reload_replaces_the_class_in_place(suite):
    registry = NodeRegistry()
    assert suite_loader.load_suite(suite.name, registry).committed
    assert _revision(registry) == 1

    suite.write(SUITE_V2)
    report = suite_loader.reload_suite(suite.name, registry)

    assert report.ok and report.committed and report.is_reload
    assert report.replaced == ("ReloadableNode",)
    assert report.added == () and report.removed == ()
    assert _revision(registry) == 2


def test_reload_leaves_exactly_one_menu_entry(suite):
    """A reload is a replacement, not a second registration (§1.2)."""
    registry = NodeRegistry()
    suite_loader.load_suite(suite.name, registry)
    suite.write(SUITE_V2)
    suite_loader.reload_suite(suite.name, registry)

    entries = registry.get_tree()["Test"]["Reloadable"]
    assert [cls.__name__ for cls in entries] == ["ReloadableNode"]


def test_a_broken_reload_keeps_the_running_code(suite):
    registry = NodeRegistry()
    suite_loader.load_suite(suite.name, registry)
    original = registry.get_node_class("ReloadableNode")

    suite.write(SUITE_BROKEN)
    report = suite_loader.reload_suite(suite.name, registry)

    assert not report.ok
    assert report.failures
    assert "still runs the previous code" in report.note
    # The class object is the same one, and it still imports.
    assert registry.get_node_class("ReloadableNode") is original
    module = f"{suite_loader.USER_PACKAGE_PREFIX}.{suite.name}"
    assert module in sys.modules


def test_a_class_the_suite_drops_leaves_the_menu(suite):
    registry = NodeRegistry()
    suite_loader.load_suite(suite.name, registry)

    suite.write("# the suite declares nothing now\n")
    report = suite_loader.reload_suite(suite.name, registry)

    assert report.ok and report.committed
    assert report.removed == ("ReloadableNode",)
    assert registry.get_node_class("ReloadableNode") is None


# ── the canvas half ───────────────────────────────────────────────────────

def _place(canvas, registry, pos=(140.0, 60.0)):
    node = registry.get_node_class("ReloadableNode")()
    canvas.add_node(node, pos)
    return node


def test_quiesce_returns_the_nodes_that_will_not_stop(canvas, suite):
    from weave.engine.enums import NodeState
    from weave.canvas.hot_reload import quiesce

    registry = NodeRegistry()
    suite_loader.load_suite(suite.name, registry)
    node = _place(canvas, registry)
    node.set_state(NodeState.COMPUTING)

    refused = quiesce([node], timeout_ms=60)

    assert refused == [node]


def test_a_reload_refused_by_a_busy_node_changes_nothing(canvas, suite):
    from weave.engine.enums import NodeState
    from weave.canvas.hot_reload import reload_suite_into_session

    registry = NodeRegistry()
    suite_loader.load_suite(suite.name, registry)
    node = _place(canvas, registry)
    node.set_state(NodeState.COMPUTING)

    suite.write(SUITE_V2)
    report = reload_suite_into_session(suite.name, canvas, registry)

    assert not report.ok
    assert "still computing" in report.note
    assert _revision(registry) == 1
    assert type(node).REVISION == 1


def test_a_wire_the_new_ports_cannot_take_is_dropped_by_name(canvas, suite):
    from weave.canvas.hot_reload import reload_suite_into_session
    from weave.node.port_utils import ConnectionFactory

    registry = NodeRegistry()
    suite_loader.load_suite(suite.name, registry)
    upstream = _place(canvas, registry, (0.0, 0.0))
    downstream = _place(canvas, registry, (300.0, 0.0))
    ConnectionFactory.create(canvas, upstream.outputs[0], downstream.inputs[0],
                             validate=False, trigger_compute=False)

    suite.write(SUITE_NO_PORT)
    report = reload_suite_into_session(suite.name, canvas, registry)

    assert report.ok and report.committed
    assert report.swapped == 2
    assert len(report.dropped_connections) == 1
    assert "port no longer exists" in report.dropped_connections[0]


def test_the_phase_3_acceptance_criterion(canvas, suite):
    """Edit compute() and the ports, reload, and the session survives."""
    from weave.canvas.hot_reload import reload_suite_into_session
    from weave.canvas.undo_commands import build_node_index
    from weave.node.port_utils import ConnectionFactory

    registry = NodeRegistry()
    suite_loader.load_suite(suite.name, registry)

    upstream = _place(canvas, registry, (0.0, 0.0))
    downstream = _place(canvas, registry, (320.0, 40.0))
    ConnectionFactory.create(canvas, upstream.outputs[0], downstream.inputs[0],
                             validate=False, trigger_compute=False)

    uids = (upstream.unique_id, downstream.unique_id)
    assert upstream.compute({})["out"] == "v1"

    # A value the user typed, which must come through untouched.
    upstream._widget_core.apply_port_value("count", 42)

    suite.write(SUITE_V2)
    report = reload_suite_into_session(suite.name, canvas, registry,
                                       undo_manager=canvas.undo_manager)

    assert report.ok and report.committed
    assert report.swapped == 2
    assert not report.dropped_connections

    index = build_node_index(canvas)
    revived_up, revived_down = index[uids[0]], index[uids[1]]

    # Running the new code...
    assert revived_up.compute({})["out"] == "v2"
    assert type(revived_up).REVISION == 2
    # ...with the new port set...
    assert [p.name for p in revived_up.outputs] == ["out", "extra"]
    # ...at the same place, still wired, still holding what the user typed.
    assert (revived_down.pos().x(), revived_down.pos().y()) == (320.0, 40.0)
    assert revived_up.outputs[0].connected_traces
    assert revived_up._widget_core.get_port_value("count") == 42
    assert type(revived_up).LABEL == "Iterations:"

    # And one Ctrl+Z puts the previous session back.
    canvas.undo_manager.undo()
    from PySide6.QtWidgets import QApplication
    QApplication.processEvents()

    index = build_node_index(canvas)
    restored = index[uids[0]]
    assert restored.compute({})["out"] == "v1"
    assert [p.name for p in restored.outputs] == ["out"]
