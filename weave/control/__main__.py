# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

``python -m weave.control serve``: a headless Weave serving its control API.

    python -m weave.control serve [--mcp] [--tcp ADDR] [--load MODULE]...
                                  [--bundled] [--session FILE]

Serves standard input and output (JSON-RPC, or MCP with ``--mcp``), or TCP
connections on ADDR (its address is printed to standard error). The graph
can build the definitions *MODULE* registers (``--bundled``: Weave's own
suites) and the native kernels; ``--session`` loads a saved session first.
No Qt is imported.
"""
from __future__ import annotations

import argparse
import os
import sys

# No canvas here: definitions register as themselves, without Qt.
os.environ.setdefault("WEAVE_HEADLESS", "1")

from weave.control import headless_document, serve  # noqa: E402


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
    args = parser.parse_args(argv)

    # Standard output is the transport: anything else goes to stderr.
    real_stdout = sys.stdout
    sys.stdout = sys.stderr
    doc = headless_document(args.load, bundled=args.bundled)
    if args.session:
        doc.load_file(args.session)
    server = serve(doc)
    if args.tcp:
        host, port = server.listen_tcp(args.tcp, args.mcp)
        print(f"weave-control: listening on {host}:{port}", file=sys.stderr, flush=True)
        server.serve()
    else:
        sys.stdout = real_stdout
        server.attach_stdio(args.mcp)
        server.serve()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
