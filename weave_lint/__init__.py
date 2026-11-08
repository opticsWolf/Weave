"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

weave_lint — linters for Weave custom-node and custom-widget implementations.

One shared infrastructure (``common`` data layer, ``engine``, ``cli``),
two rule domains:

  node    WVxxx rules for custom nodes      (weave_lint.node)
  widget  WVWxxx rules for custom widgets   (weave_lint.widget)

Run the linter with:

    python -m weave_lint [node|widget] path [path ...]

The domain defaults to ``node``, so existing ``python -m weave_lint``
invocations behave exactly as before. ``python -m weave_widget_lint``
remains as a deprecated alias for the widget domain.
"""
from __future__ import annotations

import sys
from typing import Optional

# Backward-compatible re-exports (the node domain, as before the merge).
from .common import Diagnostic, Mode, Severity
from .node.model import FileModel
from .node.rules import RULES, RuleMeta

DOMAIN_KEYS = ("node", "widget")


def get_domain(key: str):
    """Return the Domain descriptor for *key* ("node" or "widget")."""
    if key == "widget":
        from .widget import DOMAIN
    else:
        from .node import DOMAIN
    return DOMAIN


def main(argv: Optional[list[str]] = None) -> int:
    """Unified entry point: ``weave_lint [node|widget] <args>``.

    A leading ``node`` / ``widget`` token selects the rule domain;
    without one the node linter runs (pre-merge behaviour).
    """
    args = list(sys.argv[1:] if argv is None else argv)
    key = "node"
    if args and args[0] in DOMAIN_KEYS:
        key = args.pop(0)
    from .cli import main as cli_main
    return cli_main(get_domain(key), args)


__all__ = [
    "main",
    "get_domain",
    "Diagnostic",
    "FileModel",
    "Mode",
    "Severity",
    "RULES",
    "RuleMeta",
]
