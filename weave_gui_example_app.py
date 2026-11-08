# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Weave: NodeDockAdapter usage example (Lace docking)
====================================================

Demonstrates a **fully-docked** layout on the `lace-dock` system:

- A ``lace.DockManager`` hosts the whole layout as the QMainWindow's
  central widget and is exposed as ``win.dock_manager`` (the attribute
  ``PanelCommands`` reads for dock placement).
- The **canvas** lives inside a ``lace.DockWidget`` in the center area —
  non-closable, but movable and floatable.
- A **logger pane** in the bottom area displays live log output.
- Additional inspector / pinned docks are created by the panel commands
  (Canvas menu → Layouts) and placed through the same manager.
- A full Weave session is wired in one call — autosave, the
  unsaved-changes close guard, crash recovery, the dock-layout save on
  close and restore at boot — via ``wire_session``.
- With the compiled extension built (``weave_rs``), the canvas runs on
  the Rust core and serves the control API with a plugin host, so a Silk
  agent hot-loads the Rust and WASM kernels it builds into it. Without
  the extension the demo runs on the Python engine and says so in the Log.
"""

import importlib.util
import sys
import os
from pathlib import Path
os.environ["WEAVE_UNDO_DEBUG"] = "1"

# Before any weave import: the canvas reads the switches when it is built.
# The Rust core when the extension is built; set either to "0" to opt out.
RUST_CORE = importlib.util.find_spec("weave_rs") is not None
if RUST_CORE:
    os.environ.setdefault("WEAVE_RUST_CANVAS", "1")
    os.environ.setdefault("WEAVE_RUST_UNDO", "1")

from PySide6.QtWidgets import QApplication, QMainWindow
from lace import DockManager, DockWidget, DockWidgetArea, DockWidgetFeature

#: The project whose grants the demo's plugin host keeps.
PLUGIN_PROJECT = Path.home() / ".weave" / "demo-project"


def main():
    # The WeaveCanvas logger sits at WARNING until set up, which would
    # drop the demo's INFO lines before they reach the Log pane.
    import logging
    from weave.logger import setup_logging
    setup_logging(logging.INFO)

    app = QApplication.instance() or QApplication(sys.argv)

    # Optional: skin the whole app to match the active Weave theme, and
    # keep Lace's dock chrome set together with it.  The tuple anchors
    # both bridges: StyleManager holds subscribers weakly, so an
    # unanchored QObject bridge is collected right after construction
    # (it would apply its initial theme and then silently stop syncing).
    try:
        from weave.themes.theme_bridge import AppThemeBridge
        from weave.themes.lace_themes import LaceThemeBridge
        theme_bridges = (AppThemeBridge(), LaceThemeBridge())
    except ImportError:
        theme_bridges = None

    # ── Scene + View ─────────────────────────────────────────────────
    scene = Canvas()
    view = CanvasView(scene)

    minimap = CanvasMinimap(view, parent=view)
    #minimap.set_config(width=220, height=160)
    minimap.show()

    # ── Main window + Lace dock manager ──────────────────────────────
    win = QMainWindow()
    # wire_session puts the graph's file name and the unsaved-changes
    # marker in front: "graph.json* — Weave — Lace Dock Demo".
    win.setWindowTitle("Weave — Lace Dock Demo")

    manager = DockManager(win)
    win.setCentralWidget(manager._root)
    # The host attribute PanelCommandsMixin reads for panel placement.
    win.dock_manager = manager

    # ── Canvas dock — main view (center) ─────────────────────────────
    canvas_dock = DockWidget("Canvas", win)
    canvas_dock.set_widget(view)
    canvas_dock.set_features(
        DockWidgetFeature.movable | DockWidgetFeature.floatable
        | DockWidgetFeature.pinnable   # to a left or right sidebar
    )
    manager.add_dock_widget(DockWidgetArea.center, canvas_dock)

    # ── Logger dock — bottom ─────────────────────────────────────────
    log_dock = DockWidget("Log", win)
    log_dock.set_widget(LogPane())
    log_dock.set_features(
        DockWidgetFeature.movable | DockWidgetFeature.floatable
        | DockWidgetFeature.pinnable   # to a left or right sidebar
    )
    # Where Layouts -> Dock Panels -> Log puts it back when it is
    # re-opened after having been closed (a closed dock is restored with
    # no dock area at all).
    log_dock.weave_home_area = DockWidgetArea.bottom
    manager.add_dock_widget(DockWidgetArea.bottom, log_dock)

    # ── Decision Inbox — right sidebar, when Silk is loaded ──────────
    # Every agent waiting on a human, in one place. Pinned, so it is a
    # tab on the window's edge until opened; it cannot be closed. Added
    # before wire_session so a saved layout can place it.
    if "weave.plugins.silk" in sys.modules:
        from weave.plugins.silk.widgets.decision_inbox import DecisionInboxDock
        DecisionInboxDock.attach(win, area=DockWidgetArea.right, pinned=True)

    win.resize(1400, 900)

    # ── Session: autosave, close guard, recovery, dock layout ────────
    # One call wires the ordered startup sequence. The dock manager is
    # handed in only now that its docks exist (Lace re-attaches the
    # saved layout by objectName). No suites: this demo relies on the
    # registry weave already assembled at import.
    from weave.bootstrap import wire_session
    session = wire_session(app, win, scene, dock_manager=manager)
    # theme_bridges above needs the keep-alive (StyleManager holds it
    # weakly); session's parts are parented to the window and exit via
    # the shutdown handlers wire_session installed.

    # ── Control API with a plugin host (Rust core only) ─────────────
    from weave.canvas import rust_control
    served = None   # keep-alive: (control server, plugin watcher)
    if rust_control.available(scene):
        served = rust_control.serve_with_plugins(
            scene, project=PLUGIN_PROJECT, view=view, window=win)

    # ── 1) Dynamic dock — follows canvas selection ───────────────────
    #     (normally created via the Canvas menu → Layouts; shown here
    #     un-commented for the demo)
    #
    # from weave.dockadapter import NodeDockAdapter
    # inspector = NodeDockAdapter.create_dynamic("Inspector", scene, parent=win)
    # manager.add_dock_widget(DockWidgetArea.right, inspector)

    # ── 2) Static dock — pinned to a specific node ───────────────────
    #
    #   from weave.example_nodes.simple_nodes import FloatNode
    #
    #   pinned_node = FloatNode(title="Pinned Float")
    #   scene.addItem(pinned_node)
    #   pinned_node.setPos(-300, 0)
    #
    #   pinned_dock = NodeDockAdapter.create_static(
    #       "Pinned: Float", pinned_node, parent=win
    #   )
    #   manager.add_dock_widget(DockWidgetArea.left, pinned_dock)

    # ── Show ─────────────────────────────────────────────────────────
    view.centerOn(0, 0)
    win.show()

    from weave.logger import get_logger
    log = get_logger("DockDemo")
    log.info("Lace Dock Demo started")
    log.info("Canvas dock: center area | non-closable | movable | floatable")
    log.info("Logger dock: bottom area | non-closable | movable | floatable")
    if served is not None:
        log.info("Rust core: control API served with a plugin host (grants in %s)", PLUGIN_PROJECT)
    else:
        log.warning("Python engine: no control API or plugin host (weave_rs %s)",
                    "is not built" if not RUST_CORE else "is switched off or too old")

    sys.exit(app.exec())


if __name__ == "__main__":
    # ── Weave imports ────────────────────────────────────────────────
    from weave.canvas import Canvas
    from weave.canvas.view import CanvasView
    from weave.canvas.minimap import CanvasMinimap
    from weave.logpane import LogPane

    import weave.library  # noqa: F401 — register built-in nodes
    # User nodes: author a package and import it here (the old in-tree
    # weave.custom_nodes folder was retired — see PLUGIN_STRUCTURE_PLAN.md).
    import weave.plugins.numpy   # noqa: F401 — optional: numpy suite
    import weave.plugins.polars  # noqa: F401 — optional: polars suite
    import weave.plugins.silk          # noqa: F401 — optional: Silk agent suite
    main()
