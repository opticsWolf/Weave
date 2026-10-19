# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

``python -m weave.plugin [ROOT ...]``: load the plugin sets under the
roots (default: ``$WEAVE_PLUGIN_PATH``, the user plugin directory and
``weave/plugins``) and print what happened.

``--plan`` resolves without starting anything. ``--project DIR`` keeps
capability answers in ``DIR/.weave/grants.json``; ``--yes`` grants what a
set asks for, else only what the project granted before loads. ``--json``
prints the report as JSON. The exit status is 1 if any set was refused.
"""
from __future__ import annotations

import argparse
import json
import os
import sys


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(prog="python -m weave.plugin", description=__doc__.split("\n\n")[1])
    parser.add_argument("roots", nargs="*", help="directories holding plugin sets, or sets")
    parser.add_argument("--plan", action="store_true", help="resolve only; start nothing")
    parser.add_argument("--project", help="where .weave/grants.json is kept")
    parser.add_argument("--yes", action="store_true", help="grant what the sets ask for")
    parser.add_argument("--json", action="store_true", help="print the report as JSON")
    args = parser.parse_args(argv)

    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from weave.plugin import PluginHost, grant_all, grant_none

    host = PluginHost(project=args.project, ask=grant_all if args.yes else grant_none)
    roots = args.roots or None
    if args.plan:
        print(json.dumps(host.plan(roots), indent=2))
        return 0
    report = host.load(roots)
    print(report.to_json() if args.json else "\n".join(report.summary_lines()))
    return 1 if report.refused else 0


if __name__ == "__main__":
    sys.exit(main())
