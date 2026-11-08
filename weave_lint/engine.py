#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

weave_lint.engine — running the rules, ruff pass, reporters, baselines.

Domain-generic: every function takes the Domain descriptor (or only the
data it needs), so the same engine drives the node and widget rule sets.
Knows nothing about argparse, config files, or auto-fixers — those live
in `cli`.
"""
from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path
from typing import Iterable, Optional

from .common import Diagnostic, Mode, Severity
from .domain import Domain


def run_linter(domain: Domain, paths: list[str], mode: Mode,
               select: Optional[set[str]],
               ignore: set[str],
               overrides: Optional[dict[str, Severity]] = None,
               exclude: Optional[list[str]] = None,
               ) -> tuple[list[Diagnostic], int, list]:
    """Two-phase analysis.

    Phase 1 parses every file and builds the domain's ProjectIndex so
    cross-module rules work. Phase 2 enriches each file with that index,
    resolves inheritance, and runs the rule set. Returns
    (diagnostics, files_analyzed, models).
    """
    model = domain.model
    overrides = overrides or {}
    diagnostics: list[Diagnostic] = []
    files = list(_iter_python_files(paths, exclude or [], domain.cli_name))

    # ── phase 1: parse all files ──────────────────────────────────────────
    models: list = []
    for path in files:
        fm, err = model.build_file_model(path)
        if err is not None:
            diagnostics.append(err)
            continue
        assert fm is not None
        models.append(fm)

    project = model.build_project_index(models)

    # ── phase 2: enrich + resolve inheritance + run rules ─────────────────
    for fm in models:
        model.enrich_file(fm, project)
    model.resolve_inheritance(models, project)

    for fm in models:
        file_diags: list[Diagnostic] = []
        for code, meta in domain.rules.items():
            if select is not None and code not in select:
                continue
            if code in ignore:
                continue
            severity = overrides.get(code, meta.severities[mode])
            if severity == Severity.OFF:
                continue
            reporter = domain.reporter_cls(fm, code, severity, file_diags)
            try:
                meta.func(fm, reporter)
            except Exception as exc:  # a rule bug must not abort the run
                file_diags.append(Diagnostic(
                    fm.path, 0, 0, domain.internal_code, Severity.WARNING,
                    f"internal error in rule {code}: {exc}"))
        diagnostics.extend(_apply_noqa(file_diags, fm))

    return diagnostics, len(files), models


def _apply_noqa(diags: list[Diagnostic], fm) -> list[Diagnostic]:
    if not fm.noqa:
        return diags
    kept: list[Diagnostic] = []
    for d in diags:
        if d.path == fm.path and d.lineno in fm.noqa:
            codes = fm.noqa[d.lineno]
            if codes is None or d.code in codes:
                continue
        kept.append(d)
    return kept


def _iter_python_files(paths: list[str], exclude: list[str],
                       cli_name: str = "weave-lint") -> Iterable[str]:
    def excluded(p: str) -> bool:
        return any(Path(p).match(pat) or pat in p for pat in exclude)

    for p in paths:
        path = Path(p)
        if path.is_dir():
            for sub in sorted(path.rglob("*.py")):
                if not excluded(str(sub)):
                    yield str(sub)
        elif path.suffix == ".py":
            if not excluded(str(path)):
                yield str(path)
        elif path.exists():
            # explicitly named non-.py file — skip silently
            continue
        else:
            print(f"{cli_name}: path not found: {p}", file=sys.stderr)


# ───────────────────────────── ruff pass ──────────────────────────────────


def run_ruff(paths: list[str], use_color: bool) -> Optional[int]:
    """Run `ruff check` over the paths. Returns ruff's exit code, or None if
    ruff is not installed."""
    cmd = ["ruff", "check", "--color", "always" if use_color else "never"]
    cmd += paths
    try:
        proc = subprocess.run(cmd, capture_output=True, text=True)
    except FileNotFoundError:
        return None
    if proc.stdout:
        sys.stdout.write(proc.stdout)
        if not proc.stdout.endswith("\n"):
            sys.stdout.write("\n")
    if proc.stderr:
        sys.stderr.write(proc.stderr)
    return proc.returncode


# ───────────────────────────── reporters ──────────────────────────────────


class C:
    """ANSI colours (blanked when colour is disabled)."""
    RESET = BOLD = DIM = RED = YELLOW = BLUE = GREEN = CYAN = ""

    @classmethod
    def enable(cls):
        cls.RESET, cls.BOLD, cls.DIM = "\033[0m", "\033[1m", "\033[2m"
        cls.RED, cls.YELLOW, cls.BLUE = "\033[31m", "\033[33m", "\033[34m"
        cls.GREEN, cls.CYAN = "\033[32m", "\033[36m"


def _sev_color(sev: Severity) -> str:
    return {Severity.ERROR: C.RED, Severity.WARNING: C.YELLOW,
            Severity.INFO: C.BLUE}.get(sev, "")


def _counts(diags: list[Diagnostic]) -> dict[Severity, int]:
    out = {Severity.ERROR: 0, Severity.WARNING: 0, Severity.INFO: 0}
    for d in diags:
        out[d.severity] = out.get(d.severity, 0) + 1
    return out


def report_human(domain: Domain, diags: list[Diagnostic],
                 mode: Mode, files: int) -> None:
    by_file: dict[str, list[Diagnostic]] = {}
    for d in diags:
        by_file.setdefault(d.path, []).append(d)

    for path in sorted(by_file):
        items = sorted(by_file[path], key=lambda d: d.sort_key())
        print(f"\n{C.BOLD}{path}{C.RESET}")
        for d in items:
            col = _sev_color(d.severity)
            sev = f"{col}{d.severity.label:<7}{C.RESET}"
            loc = f"{C.DIM}{d.lineno}:{d.col}{C.RESET}"
            print(f"  {loc:<18} {sev} {C.CYAN}{d.code}{C.RESET}  {d.message}")

    counts = _counts(diags)
    print()
    if not diags:
        print(f"{C.GREEN}{domain.display_name}: clean{C.RESET} "
              f"({files} file{'s' if files != 1 else ''}, mode={mode.name.lower()})")
    else:
        summary = (f"{C.RED}{counts[Severity.ERROR]} error(s){C.RESET}, "
                   f"{C.YELLOW}{counts[Severity.WARNING]} warning(s){C.RESET}, "
                   f"{C.BLUE}{counts[Severity.INFO]} info{C.RESET}")
        print(f"{domain.display_name}: {summary} "
              f"across {files} file{'s' if files != 1 else ''} "
              f"(mode={mode.name.lower()})")


def report_line(domain: Domain, diags: list[Diagnostic],
                mode: Mode, files: int) -> None:
    for d in sorted(diags, key=lambda d: d.sort_key()):
        print(f"{d.path}:{d.lineno}:{d.col}: {d.code} {d.severity.label}: "
              f"{d.message}")


def report_json(domain: Domain, diags: list[Diagnostic],
                mode: Mode, files: int) -> None:
    rules = domain.rules
    payload = {
        "mode": mode.name.lower(),
        "files_analyzed": files,
        "summary": {k.label: v for k, v in _counts(diags).items()},
        "diagnostics": [
            {
                "path": d.path, "line": d.lineno, "col": d.col,
                "code": d.code, "severity": d.severity.label,
                "message": d.message,
                "rule": rules[d.code].name if d.code in rules else None,
                "section": rules[d.code].section if d.code in rules else None,
            }
            for d in sorted(diags, key=lambda d: d.sort_key())
        ],
    }
    print(json.dumps(payload, indent=2))


def report_github(domain: Domain, diags: list[Diagnostic],
                  mode: Mode, files: int) -> None:
    """GitHub Actions workflow-command annotations."""
    level = {Severity.ERROR: "error", Severity.WARNING: "warning",
             Severity.INFO: "notice"}
    for d in sorted(diags, key=lambda d: d.sort_key()):
        msg = d.message.replace("\n", " ")
        print(f"::{level[d.severity]} file={d.path},line={d.lineno},"
              f"col={d.col + 1},title={d.code}::{d.code} {msg}")


# ───────────────────────────── baseline ───────────────────────────────────
# A baseline lets a team adopt a stricter mode without drowning in legacy
# findings: diagnostics recorded in the baseline file are suppressed on later
# runs. Matching is on (path, code, message) — never line number, so the
# baseline survives unrelated edits that shift lines.


# The key separator: a byte that cannot occur in a path, a code or a
# message, so the three fields split back apart unambiguously.
_KEY_SEP = "\0"


def _baseline_key(d: Diagnostic) -> str:
    r"""Identity of one finding, stable across platforms.

    The separator is normalised because a baseline is committed and then
    read on whatever machine runs CI: a finding recorded as
    ``weave\node\base.py`` on Windows has to match the same one reported
    as ``weave/node/base.py`` on Linux, or every entry misses and the
    baseline suppresses nothing.
    """
    path = str(d.path).replace("\\", "/")
    return f"{path}{_KEY_SEP}{d.code}{_KEY_SEP}{d.message}"


def split_baseline_key(entry: str) -> Optional[tuple[str, str, str]]:
    """(path, code, message) of a baseline entry, or None if malformed."""
    parts = entry.split(_KEY_SEP)
    return (parts[0], parts[1], parts[2]) if len(parts) == 3 else None


def _dump_baseline(path: str, data: dict) -> None:
    """Write a baseline the way it is kept in the repo, so a rewrite
    diffs only the entries it changed: UTF-8 text as is (an "—" stays
    "—", not \\u2014; the \\u0000 key separators stay escaped, json
    always escapes control characters), a closing newline, and the
    file's own line endings (a CRLF checkout stays CRLF)."""
    target = Path(path)
    newline = "\n"
    try:
        if b"\r\n" in target.read_bytes():
            newline = "\r\n"
    except OSError:
        pass                               # a new file: plain LF
    text = json.dumps(data, indent=2, ensure_ascii=False) + "\n"
    target.write_bytes(text.replace("\n", newline).encode("utf-8"))


def write_baseline(diags: list[Diagnostic], path: str) -> None:
    payload = {
        "version": 1,
        "entries": sorted({_baseline_key(d) for d in diags}),
    }
    _dump_baseline(path, payload)


def load_baseline(path: str) -> Optional[set[str]]:
    try:
        data = json.loads(Path(path).read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return None
    return set(data.get("entries", []))


def apply_baseline(diags: list[Diagnostic],
                   baseline: set[str]) -> list[Diagnostic]:
    return [d for d in diags if _baseline_key(d) not in baseline]


def stale_baseline_entries(baseline: set[str],
                           diags: list[Diagnostic],
                           models: list,
                           active_codes: set[str]) -> list[str]:
    """Baseline entries this run proved obsolete.

    A baseline is a record of findings a team agreed to carry. It keys on
    the exact (path, code, message) triple, so anything that changes a
    message -- a rename, a reworded diagnostic, a rule that stops firing --
    silently turns entries into dead weight that suppresses nothing and
    that nobody notices, because a baseline's whole job is to be quiet.

    An entry is only judged when this run could have reproduced it:

    * its file was actually parsed (a path outside the run, excluded, or
      unparseable says nothing about whether the finding still exists), and
    * its rule is live here (a code switched OFF by the mode, --ignore or
      --select would miss every time; calling that stale would delete the
      record and flood the next strict run).

    What survives both filters and still matched no diagnostic is genuinely
    gone. Returns the entries, sorted; the caller decides whether that is
    worth failing over.
    """
    analyzed = {str(getattr(fm, "path", "")).replace("\\", "/")
                for fm in models}
    produced = {_baseline_key(d) for d in diags}
    stale = []
    for entry in baseline:
        parts = split_baseline_key(entry)
        if parts is None:
            continue                       # not ours to judge
        path, code, _msg = parts
        if path not in analyzed or code not in active_codes:
            continue
        if entry not in produced:
            stale.append(entry)
    return sorted(stale)


def prune_baseline(path: str, stale: set[str]) -> int:
    """Drop *stale* entries from the baseline file. Returns how many went."""
    data = json.loads(Path(path).read_text(encoding="utf-8"))
    before = list(data.get("entries", []))
    data["entries"] = [e for e in before if e not in stale]
    _dump_baseline(path, data)
    return len(before) - len(data["entries"])
