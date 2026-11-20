# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

``python -m weave.control serve --canvas``: a Qt canvas, offscreen, serving
its control API over TCP.

The host for graphs whose nodes are still Qt node classes (V6 nodes),
which a headless Weave cannot build, until they are converted (M4 of
``docs/RUST_APP_PLAN.md``). The GPUI window opens such a graph by
connecting to it (``weave-gpui --connect ADDR``, or ``--legacy``, which
starts this host itself and connects).

* The node classes are those the imported modules register: ``--load
  MODULE`` (``weave.plugins.silk``, say) and ``--bundled`` (Weave's own
  suites). ``--plugins ROOT`` serves ``plugins.*`` over the sets under ROOT,
  as the headless server does.
* ``--session FILE`` loads a session file through the canvas first.
* It listens on ``--tcp`` (default ``127.0.0.1:0``) and prints
  ``weave-control: listening on HOST:PORT`` to standard error, then runs
  until its last client has gone.

The canvas is the Qt app's (``WEAVE_RUST_CANVAS=1``, ``WEAVE_RUST_UNDO=1``):
a client's edits are its undo steps, and its nodes evaluate as they do in
the Qt app.
"""
from __future__ import annotations

import os
import sys
from typing import Any

__all__ = ["run", "LISTENING"]

#: What the host prints, with its address, once it listens.
LISTENING = "weave-control: listening on"


def run(args: Any) -> int:
    """Serve a canvas as *args* (``serve``'s parsed arguments) say."""
    # Before any canvas module: the canvas reads these when it is built,
    # and Qt needs no display.
    os.environ.pop("WEAVE_HEADLESS", None)
    os.environ["WEAVE_RUST_CANVAS"] = "1"
    os.environ["WEAVE_RUST_UNDO"] = "1"
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    if args.mcp:
        print("weave-control: --canvas serves weave-control, not MCP", file=sys.stderr)
        return 2

    from PySide6.QtCore import QTimer
    from PySide6.QtWidgets import QApplication
    app = QApplication.instance() or QApplication([sys.argv[0]])

    import importlib
    from weave.canvas import rust_canvas
    if not rust_canvas.available():
        print("weave-control: --canvas needs weave_rs (the Rust engine) built", file=sys.stderr)
        return 1
    if args.bundled:
        from weave.spec.declaration import load_bundled
        for module, why in load_bundled().items():
            print(f"weave-control: {module} did not load: {why}", file=sys.stderr)
    for module in args.load:
        importlib.import_module(module)

    from weave.canvas.core import Canvas
    from weave.canvas.rust_control import serve_canvas
    canvas = Canvas()
    # A load goes through the canvas's file commands, as File → Open does.
    options: dict = {"file_ops": getattr(canvas, "_context_menu_provider", None)}
    if args.plugins is not None:
        from weave.plugin import PluginHost, grant_all, grant_none
        options["plugins"] = PluginHost(project=args.project, ask=grant_all if args.grant_new else grant_none)
        options["plugin_roots"] = args.plugins
    # The draft too: the GPUI window uses its methods where a host has them.
    control = serve_canvas(canvas, drafts=True, **options)
    if args.plugins is not None:
        # The sets first: the session's nodes may be of their kinds.
        report = control.call("plugins.load")
        for line in report.get("sets", ()):
            if line.get("outcome") not in ("loaded", "unchanged"):
                print(f"weave-control: plugin set {line.get('id')}: {line.get('outcome')} "
                      f"{line.get('reason', '')}".rstrip(), file=sys.stderr)
    if args.session:
        with open(args.session, encoding="utf-8") as f:
            text = f.read()
        control.call("session.load", text=text)

    host, port = control.listen_tcp(args.tcp or "127.0.0.1:0")
    print(f"{LISTENING} {host}:{port}", file=sys.stderr, flush=True)

    # Until the last client has gone, once one came: a client is seen
    # open, or by the requests it sent (one may come and go between two
    # looks at the connections).
    served = [False]
    begin = control.host.begin

    def begin_request() -> None:
        served[0] = True
        begin()
    control.host.begin = begin_request

    def check() -> None:
        if control.server.connections():
            served[0] = True
        elif served[0]:
            app.quit()
    watch = QTimer()
    watch.setInterval(100)
    watch.timeout.connect(check)
    watch.start()
    app.exec()
    control.close()
    return 0
