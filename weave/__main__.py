# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

``weave`` (the console script) and ``python -m weave``: Weave's commands.

    weave lint PATH...      every node linter in one run (weave.lint)

No Qt is imported to dispatch.
"""
from __future__ import annotations

import sys
from typing import Optional, Sequence

COMMANDS = {"lint": "every node linter in one run: WV rules, tier 1 and tier 3 (weave.lint)"}


def main(argv: Optional[Sequence[str]] = None) -> int:
    args = list(sys.argv[1:] if argv is None else argv)
    if not args or args[0] in ("-h", "--help"):
        print("usage: weave COMMAND [ARGS...]\n\ncommands:")
        for name, text in COMMANDS.items():
            print(f"  {name:<8} {text}")
        return 0 if args else 2
    command, rest = args[0], args[1:]
    if command == "lint":
        from weave.lint import main as lint
        return lint(rest, prog="weave lint")
    print(f"weave: unknown command {command!r} (commands: {', '.join(COMMANDS)})", file=sys.stderr)
    return 2


if __name__ == "__main__":
    try:
        sys.exit(main())
    except BrokenPipeError:
        sys.exit(0)
