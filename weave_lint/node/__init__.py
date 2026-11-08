"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

weave_lint.node — the custom-node rule domain (WVxxx)."""
from __future__ import annotations

from weave_lint.domain import Domain

from . import model
from .fixers import FIXERS, RULE_DOCS
from .rules import RULES, Reporter, RuleMeta  # noqa: F401 — re-exported

DOMAIN = Domain(
    key="node",
    cli_name="weave-lint",
    display_name="Weave node linter",
    description="Ruff pass + Weave custom-node linter (strict/relaxed/loose).",
    code_prefix="WV",
    internal_code="WV000",
    config_files=("weavelint.toml", "pyproject.toml"),
    config_section="weave_lint",
    model=model,
    rules=RULES,
    reporter_cls=Reporter,
    fixers=FIXERS,
    rule_docs=RULE_DOCS,
    section_col=14,
)

__all__ = ["DOMAIN", "RULES", "RuleMeta", "Reporter", "model"]
