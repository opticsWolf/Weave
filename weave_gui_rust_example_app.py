# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Weave: the Lace-docked demo on the Rust core
=============================================

The same fully-docked layout as ``weave_gui_example_app.py``, but every
evaluation runs as a ``weave_core`` job on the canvas's ``weave_rs.Engine``
(``WEAVE_RUST_CANVAS=1``, docs/RUST_UNTANGLE_PLAN.md R5c): node results
live in the engine, wires are gathered there, and the Python side only
schedules and draws.

Needs the compiled extension (rust/crates/weave-py), built into the
interpreter running this demo::

    maturin develop --release -m rust/crates/weave-py/Cargo.toml

The demo refuses to start without it, so a run can never fall back to the
Python engine unnoticed. The Log pane reports how many nodes the engine
holds as the graph changes.

The canvas serves the control API with a plugin host
(``weave.canvas.rust_control``, ``plugins.*`` from ``weave-control
1.1-draft``), so a Silk agent with the ``node_dev`` tools hot-loads the
Rust and WASM kernels it builds into this canvas and benches them here.
Capabilities a set asks for are put to you in a dialog, and the answers
are kept in ``~/.weave/demo-project/.weave/grants.json``. A plugin whose
build changes on disk reloads in place.
"""

import os
import sys
from pathlib import Path

# Before any weave import: the canvas reads the switches when it is built.
# The control API serves the document history, so the undo manager runs
# on the Rust history too.
os.environ["WEAVE_RUST_CANVAS"] = "1"
os.environ["WEAVE_RUST_UNDO"] = "1"

from PySide6.QtCore import QTimer
from PySide6.QtWidgets import QApplication, QMainWindow
from lace import DockManager, DockWidget, DockWidgetArea, DockWidgetFeature

#: The project whose grants the demo's plugin host keeps.
PLUGIN_PROJECT = Path.home() / ".weave" / "demo-project"


def main():
    from weave.canvas.rust_canvas import available
    if not available():
        sys.exit(
            "weave_rs is not built in this interpreter -- build it with:\n"
            "  maturin develop --release -m rust/crates/weave-py/Cargo.toml"
        )

    # The WeaveCanvas logger sits at WARNING until set up, which would
    # drop this demo's INFO lines before they reach the Log pane.
    import logging
    from weave.logger import setup_logging
    setup_logging(logging.INFO)

    app = QApplication.instance() or QApplication(sys.argv)

    try:
        from weave.themes.theme_bridge import AppThemeBridge
        from weave.themes.lace_themes import LaceThemeBridge
        theme_bridges = (AppThemeBridge(), LaceThemeBridge())  # noqa: F841 -- keep-alive
    except ImportError:
        theme_bridges = None

    # ── Scene + View ─────────────────────────────────────────────────
    scene = Canvas()
    if scene.canvas_engine is None:
        sys.exit("The canvas did not start on the Rust engine.")
    view = CanvasView(scene)

    minimap = CanvasMinimap(view, parent=view)
    minimap.show()

    # ── Main window + Lace dock manager ──────────────────────────────
    win = QMainWindow()
    win.setWindowTitle("Weave — Rust Core Demo")

    manager = DockManager(win)
    win.setCentralWidget(manager._root)
    win.dock_manager = manager

    movable = (DockWidgetFeature.movable | DockWidgetFeature.floatable
               | DockWidgetFeature.pinnable)

    canvas_dock = DockWidget("Canvas", win)
    canvas_dock.set_widget(view)
    canvas_dock.set_features(movable)
    manager.add_dock_widget(DockWidgetArea.center, canvas_dock)

    log_dock = DockWidget("Log", win)
    log_dock.set_widget(LogPane())
    log_dock.set_features(movable)
    log_dock.weave_home_area = DockWidgetArea.bottom
    manager.add_dock_widget(DockWidgetArea.bottom, log_dock)

    # Decision Inbox: every waiting agent, pinned to the right sidebar.
    if "weave.plugins.silk" in sys.modules:
        from weave.plugins.silk.widgets.decision_inbox import DecisionInboxDock
        DecisionInboxDock.attach(win, area=DockWidgetArea.right, pinned=True)

    win.resize(1400, 900)

    from weave.bootstrap import wire_session
    session = wire_session(app, win, scene, dock_manager=manager)  # noqa: F841 -- keep-alive

    from weave.canvas.rust_control import serve_with_plugins
    served = serve_with_plugins(scene, project=PLUGIN_PROJECT, view=view, window=win)  # noqa: F841 -- keep-alive

    view.centerOn(0, 0)
    win.show()

    from weave.logger import get_logger
    log = get_logger("RustDemo")
    import weave_rs
    log.info("Rust core demo started (weave_rs %s)",
             getattr(weave_rs, "__version__", "unversioned"))
    log.info("control API served with a plugin host (grants in %s)", PLUGIN_PROJECT)

    # Report engine membership when the graph changes (debounced).
    engine = scene.canvas_engine
    report = QTimer(win)
    report.setSingleShot(True)
    report.setInterval(250)
    report.timeout.connect(lambda: log.info(
        "engine holds %d node(s), %d evaluate through it",
        engine.held, engine.linked))
    scene.node_added.connect(lambda _n: report.start())
    scene.node_removed.connect(lambda _n: report.start())

    sys.exit(app.exec())


if __name__ == "__main__":
    from weave.canvas import Canvas
    from weave.canvas.view import CanvasView
    from weave.canvas.minimap import CanvasMinimap
    from weave.logpane import LogPane

    import weave.library  # noqa: F401 — register built-in nodes
    import weave.plugins.numpy   # noqa: F401 — optional: numpy suite
    import weave.plugins.polars  # noqa: F401 — optional: polars suite
    import weave.plugins.silk    # noqa: F401 — optional: Silk agent suite
    main()
