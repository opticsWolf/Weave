"""Entry point for `python -m weave_lint`.

Keeps the BrokenPipeError / KeyboardInterrupt handling that the original
single-file script used at the bottom of `if __name__ == "__main__":`.
"""
from __future__ import annotations

import sys

from .cli import main

if __name__ == "__main__":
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
