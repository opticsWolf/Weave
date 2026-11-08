"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Entry point for `python -m weave_lint`.

Keeps the BrokenPipeError / KeyboardInterrupt handling that the original
single-file script used at the bottom of `if __name__ == "__main__":`.
"""
from __future__ import annotations

import sys

from . import main

if __name__ == "__main__":
    if sys.argv[1:2] != ["widget"]:  # the widget rules have no other home yet
        print("python -m weave_lint: an alias of `weave lint` for one release; use `weave lint` (python -m weave.lint)",
              file=sys.stderr)
    try:
        sys.exit(main())
    except BrokenPipeError:
        # a downstream consumer (e.g. `| head`) closed the pipe — exit quietly
        try:
            sys.stdout.close()
        except Exception:
            pass
        sys.exit(0)
    except KeyboardInterrupt:
        sys.exit(130)
