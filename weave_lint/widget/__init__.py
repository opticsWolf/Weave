"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

weave_lint.widget — the custom-widget rule domain (WVWxxx)."""
from __future__ import annotations

from weave_lint.domain import Domain

from . import model
from .fixers import FIXERS, RULE_DOCS
from .rules import RULES, Reporter, RuleMeta  # noqa: F401 — re-exported

DOMAIN = Domain(
    key="widget",
    cli_name="weave-widget-lint",
    display_name="Weave widget linter",
    description="Ruff pass + Weave custom-widget linter (strict/relaxed/loose).",
    code_prefix="WVW",
    internal_code="WVW000",
    config_files=("weavewidgetlint.toml", "pyproject.toml"),
    config_section="weave_widget_lint",
    model=model,
    rules=RULES,
    reporter_cls=Reporter,
    fixers=FIXERS,
    rule_docs=RULE_DOCS,
    section_col=22,
)

__all__ = ["DOMAIN", "RULES", "RuleMeta", "Reporter", "model"]
