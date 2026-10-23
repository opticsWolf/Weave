# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

``python -m weave.sdk``: the Python node SDK from a shell.

    python -m weave.sdk declare NODES.py        the declarations, as JSON
    python -m weave.sdk check NODES.py [--json] tiers 1 and 3 (exit 0/1/2)
    python -m weave.sdk serve NODES.py          the worker (weave.sdk.worker)
    python -m weave.sdk component NODES.py -o NODES.wasm
                                                a WASM component (componentize-py;
                                                pure Python only)

No Qt is imported.
"""
from __future__ import annotations

import argparse
import json
import os
import sys



def main(argv=None) -> int:
    # Set here, not at import: a module that imports this one (a test that
    # imports every module) must not turn registration off for its process.
    os.environ.setdefault("WEAVE_HEADLESS", "1")
    os.environ.setdefault("WEAVE_SDK_WORKER", "1")
    parser = argparse.ArgumentParser(prog="python -m weave.sdk")
    sub = parser.add_subparsers(dest="command", required=True)
    d = sub.add_parser("declare", help="print the declarations of a node file")
    d.add_argument("file")
    c = sub.add_parser("check", help="lint a node file: declarations (tier 1) and code (tier 3)")
    c.add_argument("file")
    c.add_argument("--json", action="store_true")
    c.add_argument("--plugin", default="")
    s = sub.add_parser("serve", help="serve a node file over weave-node 1.1's child-process binding")
    s.add_argument("file")
    w = sub.add_parser("component", help="build a node file into a weave:node 1.1 WASM component")
    w.add_argument("file")
    w.add_argument("-o", "--out", required=True)
    w.add_argument("-p", "--path", action="append", default=[], help="another folder to bundle from")
    args = parser.parse_args(argv)
    if args.command == "component":
        from weave.sdk.component import build
        done = build(args.file, args.out, args.path)
        print(f"{done['out']}: {done['bytes'] / 1e6:.1f} MB in {done['seconds']:.1f} s")
        return 0
    if args.command == "serve":
        from weave.sdk.worker import main as serve
        return serve([args.file])
    from weave.sdk import check, declarations, load
    if args.command == "declare":
        print(json.dumps(declarations(load(args.file)), indent=2))
        return 0
    found = check(args.file, plugin=args.plugin)
    if args.json:
        print(json.dumps({"findings": found}, indent=2))
    else:
        for f in found:
            where = f.get("location") or ""
            kind = f" [{f['kind']}]" if f.get("kind") else ""
            print(f"{where}: {f['severity']} {f['rule']}{kind}: {f['message']}")
    severities = {f["severity"] for f in found}
    return 2 if "error" in severities else 1 if "warning" in severities else 0


if __name__ == "__main__":
    sys.exit(main())
