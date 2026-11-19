# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

``python -m weave.control serve``: a headless Weave serving its control API.

    python -m weave.control serve [--mcp] [--tcp ADDR] [--load MODULE]...
                                  [--bundled] [--session FILE]
                                  [--drafts] [--plugins ROOT]... [--project DIR]
                                  [--grant-new]

Serves standard input and output (JSON-RPC, or MCP with ``--mcp``), or TCP
connections on ADDR (its address is printed to standard error). The graph
can build the definitions *MODULE* registers (``--bundled``: Weave's own
suites) and the native kernels; ``--session`` loads a saved session first.
No Qt is imported.

``--canvas`` serves a Qt canvas instead, offscreen, over TCP (``--tcp``,
default ``127.0.0.1:0``): the host for graphs whose nodes are still Qt node
classes, which only a canvas can build. The GPUI window opens these with
``--connect`` (or ``--legacy``, which starts this host itself); see
:mod:`weave.control.canvas_host`.

``--drafts`` serves ``weave-control 1.1-draft`` too. With ``--plugins``,
its ``plugins.*`` methods load the plugin sets under each ROOT (``--project``
keeps the capability answers in DIR's ``.weave/grants.json``); a
capability the project has not granted is refused unless the server was
started with ``--grant-new`` -- the API itself never grants one. With
``--watch SECONDS`` the server reloads components whose artefact changed.
"""
from __future__ import annotations

import argparse
import os
import sys


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(prog="python -m weave.control")
    sub = parser.add_subparsers(dest="command", required=True)
    s = sub.add_parser("serve", help="serve a headless Weave")
    s.add_argument("--mcp", action="store_true", help="speak MCP instead of weave-control JSON-RPC")
    s.add_argument("--tcp", metavar="ADDR", help="listen on ADDR (host:port) instead of stdio")
    s.add_argument("--load", action="append", default=[], metavar="MODULE",
                   help="import MODULE and register its definitions")
    s.add_argument("--bundled", action="store_true", help="load Weave's own node suites")
    s.add_argument("--session", metavar="FILE", help="load a session file first")
    s.add_argument("--drafts", action="store_true", help="serve weave-control 1.1-draft too")
    s.add_argument("--plugins", action="append", default=None, metavar="ROOT",
                   help="serve plugins.* over the plugin sets under ROOT")
    s.add_argument("--project", metavar="DIR", help="keep capability answers in DIR/.weave/grants.json")
    s.add_argument("--grant-new", action="store_true",
                   help="say yes to capabilities the project has not granted")
    s.add_argument("--watch", type=float, metavar="SECONDS", default=0.0,
                   help="with --plugins: reload components whose artefact changed, every SECONDS")
    s.add_argument("--canvas", action="store_true",
                   help="serve an offscreen Qt canvas over TCP, for graphs with Qt node classes")
    args = parser.parse_args(argv)
    if args.canvas:
        from weave.control.canvas_host import run
        return run(args)

    # No canvas here: definitions register as themselves, without Qt.
    os.environ.setdefault("WEAVE_HEADLESS", "1")
    from weave.control import headless_document, serve

    # Standard output is the transport: anything else goes to stderr.
    real_stdout = sys.stdout
    sys.stdout = sys.stderr
    doc = headless_document(args.load, bundled=args.bundled)
    plugins = None
    if args.plugins is not None or args.drafts:
        from weave.plugin import PluginHost, grant_all, grant_none
        plugins = PluginHost(project=args.project, ask=grant_all if args.grant_new else grant_none)
    if args.session:
        doc.load_file(args.session)
    server = serve(doc, plugins=plugins, plugin_roots=args.plugins, drafts=True if args.drafts else None)
    if args.tcp:
        host, port = server.listen_tcp(args.tcp, args.mcp)
        print(f"weave-control: listening on {host}:{port}", file=sys.stderr, flush=True)
    else:
        sys.stdout = real_stdout
        server.attach_stdio(args.mcp)
    if plugins is not None and args.watch > 0:
        # Requests and reloads on this one thread, which owns the document.
        import time
        from weave.plugin import PluginWatcher
        watcher = PluginWatcher(plugins, interval=args.watch)
        served = False
        while True:
            if server.poll():
                served = True
            else:
                time.sleep(0.01)
            watcher.tick()
            if served and server.connections() == 0:
                return 0
    server.serve()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
