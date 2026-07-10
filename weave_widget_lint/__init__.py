"""
weave_widget_lint — deprecated alias for ``weave_lint.widget``.

The widget linter merged into the unified ``weave_lint`` package.
Use ``python -m weave_lint widget`` (or import ``weave_lint.widget``)
instead. This shim keeps old invocations and imports working.
"""
from __future__ import annotations

from typing import Optional

from weave_lint.common import Diagnostic, Mode, Severity  # noqa: F401
from weave_lint.widget import DOMAIN, RULES, RuleMeta  # noqa: F401
from weave_lint.widget.model import FileModel  # noqa: F401


def main(argv: Optional[list[str]] = None) -> int:
    from weave_lint.cli import main as cli_main
    return cli_main(DOMAIN, argv)


__all__ = [
    "main",
    "Diagnostic",
    "FileModel",
    "Mode",
    "Severity",
    "RULES",
    "RuleMeta",
]
