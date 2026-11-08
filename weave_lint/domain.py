#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

weave_lint.domain — the descriptor that makes the engine and CLI generic.

A Domain bundles everything rule-set-specific: the semantic-model module,
the rule registry, fixers, per-rule docs, and the strings the CLI prints.
`weave_lint.node` and `weave_lint.widget` each export one instance.
"""
from __future__ import annotations

from dataclasses import dataclass
from types import ModuleType
from typing import Callable


@dataclass(frozen=True)
class Domain:
    key: str                       # "node" | "widget"
    cli_name: str                  # e.g. "weave-lint"
    display_name: str              # e.g. "Weave node linter"
    description: str               # argparse description
    code_prefix: str               # "WV" | "WVW"
    internal_code: str             # code for linter-internal errors
    config_files: tuple[str, ...]  # auto-detected config file names, in order
    config_section: str            # [tool.<section>] key in TOML config
    model: ModuleType              # build_file_model / build_project_index /
                                   # enrich_file / resolve_inheritance
    rules: dict                    # code -> RuleMeta
    reporter_cls: type             # the domain's Reporter
    fixers: dict[str, Callable]    # code -> fixer(source) -> (source, n)
    rule_docs: dict[str, str]      # code -> --explain rationale
    section_col: int               # width of the § column in --list-rules
