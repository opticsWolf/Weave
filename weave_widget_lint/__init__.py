"""
weave_widget_lint — a linter for Weave custom-widget implementations.

The package is split into four submodules:

  model    constants, severity enum, dataclasses, AST helpers, model builder
  rules    rule registry + every WVWxxx rule function
  engine   running the rules, ruff pass, reporters, baseline
  cli      argparse, config file, auto-fixers, --explain / --list-rules, main()

Run the linter with:

    python -m weave_widget_lint path [path ...]

or import `main` from this package.
"""
from .cli import main
from .model import Diagnostic, FileModel, Mode, Severity
from .rules import RULES, RuleMeta

__all__ = [
    "main",
    "Diagnostic",
    "FileModel",
    "Mode",
    "Severity",
    "RULES",
    "RuleMeta",
]
