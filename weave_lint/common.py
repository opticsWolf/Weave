#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

weave_lint.common — data layer shared by every lint domain.

Severity / mode enums, the Diagnostic record, the call/method dataclasses,
small AST utilities, and noqa parsing. Domain packages (`node`, `widget`)
build their semantic models on top of these; nothing here knows about any
rule set.
"""
from __future__ import annotations

import ast
import re
from dataclasses import dataclass, field
from enum import IntEnum
from typing import Optional

NOQA_RE = re.compile(r"#\s*noqa(?::\s*([A-Z0-9,\s]+))?", re.IGNORECASE)
ARTIFACT_RE = re.compile(r"\[cite:\s*\d+\]|#\s*(TODO|FIXME|XXX)\b", re.IGNORECASE)
CITE_RE = re.compile(r" *\[cite:\s*\d+\]")


class Severity(IntEnum):
    OFF = 0
    INFO = 1
    WARNING = 2
    ERROR = 3

    @property
    def label(self) -> str:
        return {1: "info", 2: "warning", 3: "error"}.get(int(self), "off")


class Mode(IntEnum):
    STRICT = 0
    RELAXED = 1
    LOOSE = 2


MODE_BY_NAME = {"strict": Mode.STRICT, "relaxed": Mode.RELAXED, "loose": Mode.LOOSE}

# shorthand for the severity tables
E, W, IN, X = Severity.ERROR, Severity.WARNING, Severity.INFO, Severity.OFF


@dataclass
class Diagnostic:
    path: str
    lineno: int
    col: int
    code: str
    severity: Severity
    message: str

    def sort_key(self):
        return (self.path, self.lineno, self.col, self.code)


@dataclass
class CallInfo:
    func: str               # dotted name, e.g. "self._widget_core.register_widget"
    node: ast.Call
    lineno: int
    col: int

    @property
    def tail(self) -> str:
        return self.func.rsplit(".", 1)[-1] if self.func else ""


@dataclass
class MethodInfo:
    name: str
    node: ast.FunctionDef | ast.AsyncFunctionDef
    lineno: int
    calls: list[CallInfo] = field(default_factory=list)

    @property
    def call_tails(self) -> set[str]:
        return {c.tail for c in self.calls}

    def body_after_docstring(self) -> list[ast.stmt]:
        body = self.node.body
        first = body[0] if body else None
        if isinstance(first, ast.Expr) and isinstance(
            first.value, ast.Constant
        ) and isinstance(first.value.value, str):
            return body[1:]
        return body


# ───────────────────────────── ast helpers ────────────────────────────────


def dotted_name(node: ast.AST | None) -> Optional[str]:
    """Best-effort dotted name for an expression used as a callable / attribute."""
    if node is None:
        return None
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        base = dotted_name(node.value)
        return f"{base}.{node.attr}" if base else node.attr
    if isinstance(node, ast.Call):
        return dotted_name(node.func)
    return None


def str_const(node: ast.AST | None) -> Optional[str]:
    if isinstance(node, ast.Constant) and isinstance(node.value, str):
        return node.value
    return None


def keyword_map(call: ast.Call) -> dict[str, ast.AST]:
    return {kw.arg: kw.value for kw in call.keywords if kw.arg}


def last_segment(name: Optional[str]) -> Optional[str]:
    return name.rsplit(".", 1)[-1] if name else None


def is_truthy_const(node: ast.AST | None) -> bool:
    return isinstance(node, ast.Constant) and bool(node.value)


def collect_calls(fn: ast.FunctionDef | ast.AsyncFunctionDef) -> list[CallInfo]:
    calls: list[CallInfo] = []
    for n in ast.walk(fn):
        if isinstance(n, ast.Call):
            calls.append(CallInfo(
                func=dotted_name(n.func) or "",
                node=n,
                lineno=getattr(n, "lineno", fn.lineno),
                col=getattr(n, "col_offset", 0),
            ))
    return calls


def build_noqa_map(lines: list[str]) -> dict[int, Optional[set[str]]]:
    """Map line number -> suppressed codes set, or None for bare `# noqa`."""
    noqa: dict[int, Optional[set[str]]] = {}
    for idx, line in enumerate(lines, start=1):
        m = NOQA_RE.search(line)
        if not m:
            continue
        codes = m.group(1)
        if codes:
            noqa[idx] = {c.strip().upper() for c in codes.split(",") if c.strip()}
        else:
            noqa[idx] = None  # bare noqa = suppress all
    return noqa
