# -*- coding: utf-8 -*-
"""
Weave: a modular framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

``python -m weave_node``: the Python node SDK from a shell.

    python -m weave_node declare NODES.py        the declarations, as JSON
    python -m weave_node check NODES.py [--json] tiers 1 and 3 (exit 0/1/2); an alias
                                                of `weave lint` for one release
    python -m weave_node serve NODES.py          the worker (weave_node.worker)
    python -m weave_node component NODES.py -o NODES.wasm
                                                a WASM component (componentize-py;
                                                pure Python only)
    python -m weave_node scaffold-rust DECL -o DIR [--kind KIND]
                                                gone: `weave-dev scaffold rust DIR
                                                --kind KIND` writes the Rust kernel
                                                crate now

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
    parser = argparse.ArgumentParser(prog="python -m weave_node")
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
    r = sub.add_parser("scaffold-rust", help="retired: write Rust kernel crates with `weave-dev scaffold rust`")
    r.add_argument("source", nargs="?", help=argparse.SUPPRESS)
    r.add_argument("-o", "--out", help=argparse.SUPPRESS)
    r.add_argument("--kind", help=argparse.SUPPRESS)
    r.add_argument("--overwrite", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args(argv)
    if args.command == "scaffold-rust":
        # Scaffolding moved to the Rust tools in 0.3.0: a crate's skeletons
        # are theirs to keep in step with the guest SDK, and the Python
        # package no longer carries a second copy to drift from it.
        print("scaffold-rust: gone in weave-node-py 0.3.0; write the crate with "
              "`weave-dev scaffold rust DIR --kind KIND`", file=sys.stderr)
        return 2
    if args.command == "component":
        from weave_node.component import build
        done = build(args.file, args.out, args.path)
        print(f"{done['out']}: {done['bytes'] / 1e6:.1f} MB in {done['seconds']:.1f} s")
        return 0
    if args.command == "serve":
        from weave_node.worker import main as serve
        return serve([args.file])
    from weave_node import check, declarations, load
    if args.command == "declare":
        print(json.dumps(declarations(load(args.file)), indent=2))
        return 0
    print("python -m weave_node check: an alias of `weave lint` for one release; use `weave lint`", file=sys.stderr)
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
