#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

weave_lint.cli — argparse front-end, config file loader, --fix, --explain.

Domain-generic: `main(domain, argv)` drives either rule set. The fixers
and per-rule docs come from the Domain descriptor; the analysis lives in
`engine`; the rules and model in the domain packages.
"""
from __future__ import annotations

import argparse
import ast
import difflib
import os
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Optional

try:
    import tomllib  # Python 3.11+
except ModuleNotFoundError:  # pragma: no cover
    tomllib = None  # type: ignore[assignment]

from .common import MODE_BY_NAME, Mode, Severity
from .domain import Domain
from .engine import (
    C,
    _iter_python_files,
    _sev_color,
    apply_baseline,
    load_baseline,
    prune_baseline,
    split_baseline_key,
    stale_baseline_entries,
    report_github,
    report_human,
    report_json,
    report_line,
    run_linter,
    run_ruff,
    write_baseline,
)


@dataclass
class Config:
    mode: Optional[str] = None
    select: Optional[set[str]] = None
    ignore: set[str] = field(default_factory=set)
    exclude: list[str] = field(default_factory=list)
    per_rule: dict[str, Severity] = field(default_factory=dict)
    no_ruff: Optional[bool] = None


_SEVERITY_BY_NAME = {
    "error": Severity.ERROR, "warning": Severity.WARNING,
    "warn": Severity.WARNING, "info": Severity.INFO,
    "off": Severity.OFF, "disabled": Severity.OFF,
}


def find_config(domain: Domain, explicit: Optional[str]) -> Optional[str]:
    if explicit:
        return explicit if Path(explicit).is_file() else None
    for name in domain.config_files:
        if Path(name).is_file():
            return name
    return None


def load_config(domain: Domain, path: Optional[str]) -> Config:
    cfg = Config()
    if not path or tomllib is None:
        return cfg
    try:
        with open(path, "rb") as fh:
            data = tomllib.load(fh)
    except Exception:  # noqa: BLE001 — config must never crash a run
        return cfg
    section = data.get("tool", {}).get(domain.config_section, {}) \
        if "tool" in data else data.get(domain.config_section, data)
    if not isinstance(section, dict):
        return cfg
    if isinstance(section.get("mode"), str):
        cfg.mode = section["mode"]
    if isinstance(section.get("select"), list):
        cfg.select = {str(c).upper() for c in section["select"]}
    if isinstance(section.get("ignore"), list):
        cfg.ignore = {str(c).upper() for c in section["ignore"]}
    if isinstance(section.get("exclude"), list):
        cfg.exclude = [str(p) for p in section["exclude"]]
    if isinstance(section.get("no_ruff"), bool):
        cfg.no_ruff = section["no_ruff"]
    per_rule = section.get("per_rule", {})
    if isinstance(per_rule, dict):
        for code, sev in per_rule.items():
            s = _SEVERITY_BY_NAME.get(str(sev).lower())
            if s is not None:
                cfg.per_rule[str(code).upper()] = s
    return cfg


# ───────────────────────────── fixers (--fix) ─────────────────────────────
# The fixer implementations live in each domain's `fixers` module; only the
# generic apply/preview loop lives here. The result is re-parsed to
# guarantee the edit kept the file valid before it is written back.


def _fix_one(domain: Domain, source: str) -> tuple[str, dict[str, int]]:
    """Run every fixer over one source string; return (new_source, {code: n})."""
    applied: dict[str, int] = {}
    for code, fixer in domain.fixers.items():
        source, n = fixer(source)
        if n:
            applied[code] = n
    return source, applied


def run_fixers(domain: Domain, paths: list[str], exclude: list[str],
               use_color: bool, diff_only: bool = False) -> int:
    """Apply (or, with diff_only, preview) every auto-fixer over every target
    file. Returns the total number of fixes applied / previewed."""
    total = 0
    for path in _iter_python_files(paths, exclude, domain.cli_name):
        try:
            original = Path(path).read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        source, applied = _fix_one(domain, original)
        if source == original:
            continue
        try:  # never emit / write something that no longer parses
            ast.parse(source)
        except SyntaxError:
            print(f"{C.YELLOW}{domain.cli_name} --fix: skipped {path} "
                  f"(edit would break parsing){C.RESET}", file=sys.stderr)
            continue
        detail = ", ".join(f"{k}×{v}" for k, v in applied.items())
        if diff_only:
            diff = difflib.unified_diff(
                original.splitlines(keepends=True),
                source.splitlines(keepends=True),
                fromfile=f"a/{path}", tofile=f"b/{path}")
            for line in diff:
                if use_color and line.startswith("+") and not line.startswith("+++"):
                    sys.stdout.write(f"{C.GREEN}{line}{C.RESET}")
                elif use_color and line.startswith("-") and not line.startswith("---"):
                    sys.stdout.write(f"{C.RED}{line}{C.RESET}")
                else:
                    sys.stdout.write(line)
            print(f"  {C.DIM}↑ {path}  ({detail}) — preview only{C.RESET}")
        else:
            Path(path).write_text(source, encoding="utf-8")
            print(f"  {C.GREEN}fixed{C.RESET} {path}  ({detail})")
        total += sum(applied.values())
    return total


# ─────────────────────── --explain / rule rationale ───────────────────────


def explain_rule(domain: Domain, code: str) -> int:
    code = code.upper()
    if code not in domain.rules:
        print(f"{domain.cli_name}: unknown rule '{code}' (see --list-rules)",
              file=sys.stderr)
        return 2
    m = domain.rules[code]
    s = m.severities
    print(f"{C.BOLD}{C.CYAN}{code}{C.RESET}  {C.BOLD}{m.name}{C.RESET}")
    print(f"  guideline : {m.section}")
    print(f"  severity  : strict={_sev_color(s[Mode.STRICT])}"
          f"{s[Mode.STRICT].label}{C.RESET}  "
          f"relaxed={_sev_color(s[Mode.RELAXED])}"
          f"{s[Mode.RELAXED].label}{C.RESET}  "
          f"loose={_sev_color(s[Mode.LOOSE])}{s[Mode.LOOSE].label}{C.RESET}")
    print(f"  heuristic : "
          f"{'yes — may have edge-case false positives' if m.heuristic else 'no'}")
    if code in domain.fixers:
        print(f"  auto-fix  : {C.GREEN}yes{C.RESET} — `--fix` rewrites this "
              f"(preview with `--diff`)")
    doc = domain.rule_docs.get(code)
    if doc:
        print()
        # simple wrap at ~76 cols
        words, line = doc.split(), ""
        for w in words:
            if len(line) + len(w) + 1 > 76:
                print(f"  {line}")
                line = w
            else:
                line = f"{line} {w}".strip()
        if line:
            print(f"  {line}")
    print(f"\n  suppress inline with:  # noqa: {code}")
    return 0


# ───────────────────────────── --list-rules ───────────────────────────────


def list_rules(domain: Domain) -> None:
    code_col = max(8, len(domain.code_prefix) + 6)
    sec_col = domain.section_col
    print(f"{C.BOLD}{domain.display_name} — rule catalog{C.RESET}")
    print(f"{'CODE':<{code_col}} {'STRICT':<8}{'RELAXED':<9}{'LOOSE':<7} "
          f"{'§':<{sec_col}} NAME")
    print("-" * (78 + code_col + sec_col - 22))
    for code in sorted(domain.rules):
        m = domain.rules[code]
        s = m.severities
        flag = "*" if m.heuristic else " "
        fixable = "✎" if code in domain.fixers else " "
        print(f"{code:<{code_col}} "
              f"{s[Mode.STRICT].label:<8}"
              f"{s[Mode.RELAXED].label:<9}"
              f"{s[Mode.LOOSE].label:<7} "
              f"{m.section:<{sec_col}} {m.name}{flag}{fixable}")
    print("\n* = heuristic rule (static analysis cannot be 100% precise).")
    print("✎ = auto-fixable with --fix (preview with --diff).")
    print("Severities: error gates the exit code; warning / info do not; "
          "off = disabled in that mode.")
    print(f"Run  --explain {domain.code_prefix}xxx  for a rule's full rationale.")


# ───────────────────────────── main ───────────────────────────────────────


def build_arg_parser(domain: Domain) -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        prog=f"weave_lint {domain.key}",
        description=domain.description,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    fixer_codes = ", ".join(sorted(domain.fixers)) or "none"
    p.add_argument("paths", nargs="*", help="files or directories to lint")
    p.add_argument("--mode", choices=list(MODE_BY_NAME),
                   help="rule severity calibration (default: relaxed, "
                        "or the config file's value)")
    p.add_argument("--format", choices=["human", "line", "json", "github"],
                   default="human", help="output format (default: human)")
    p.add_argument("--select", metavar="CODES",
                   help=f"comma-separated {domain.code_prefix} codes to run "
                        f"exclusively")
    p.add_argument("--ignore", metavar="CODES", default="",
                   help=f"comma-separated {domain.code_prefix} codes to skip")
    p.add_argument("--exclude", metavar="GLOBS", default="",
                   help="comma-separated path globs to skip")
    p.add_argument("--config", metavar="FILE",
                   help=f"config file (default: auto-detect "
                        f"{' / '.join(domain.config_files)} in cwd)")
    p.add_argument("--no-config", action="store_true",
                   help="ignore any config file")
    p.add_argument("--baseline", metavar="FILE",
                   help="suppress diagnostics recorded in this baseline file")
    p.add_argument("--write-baseline", metavar="FILE",
                   help="write current diagnostics to a baseline file and exit 0")
    p.add_argument("--check-baseline", action="store_true",
                   help="also report --baseline entries this run proved "
                        "obsolete (the file was linted, the rule is live, "
                        "the finding is gone) and exit non-zero if any; "
                        "add --prune-baseline to drop them in place")
    p.add_argument("--prune-baseline", action="store_true",
                   help="with --check-baseline: rewrite the baseline file "
                        "without its obsolete entries and exit 0")
    p.add_argument("--write-state-manifest", metavar="FILE", nargs="?",
                   const="", default=None,
                   help="record the persisted-state shape of every node class "
                        "(default: weave_lint/node_state_manifest.json) and "
                        "exit 0 — the second revision WV521 compares against; "
                        "commit it, and regenerate it as part of the change "
                        "that bumps node_state_api")
    p.add_argument("--fix", action="store_true",
                   help=f"apply auto-fixers ({fixer_codes}) in place, then lint")
    p.add_argument("--diff", action="store_true",
                   help="preview what --fix would change as a unified diff; "
                        "writes nothing")
    p.add_argument("--explain", metavar=f"{domain.code_prefix}xxx",
                   help="print the rationale for one rule and exit")
    p.add_argument("--no-ruff", action="store_true",
                   help=f"skip the ruff pass, run only the {domain.display_name}")
    p.add_argument("--no-color", action="store_true", help="disable ANSI colour")
    p.add_argument("--list-rules", action="store_true",
                   help="print the rule catalog with per-mode severities and exit")
    return p


def main(domain: Domain, argv: Optional[list[str]] = None) -> int:
    args = build_arg_parser(domain).parse_args(argv)

    # Windows consoles/redirects may default to cp1252, which cannot encode
    # the ✎ / ↑ glyphs — degrade gracefully instead of crashing.
    try:
        sys.stdout.reconfigure(errors="replace")  # type: ignore[union-attr]
        sys.stderr.reconfigure(errors="replace")  # type: ignore[union-attr]
    except (AttributeError, OSError):
        pass

    use_color = (not args.no_color) and sys.stdout.isatty() \
        and os.environ.get("NO_COLOR") is None
    if use_color:
        C.enable()

    if args.list_rules:
        list_rules(domain)
        return 0

    if args.explain:
        return explain_rule(domain, args.explain)

    if not args.paths:
        print(f"{domain.cli_name}: no paths given (see --help)", file=sys.stderr)
        return 2

    # ── config (CLI flags always win over the config file) ───────────────
    cfg = Config() if args.no_config \
        else load_config(domain, find_config(domain, args.config))
    mode_name = args.mode or cfg.mode or "relaxed"
    if mode_name not in MODE_BY_NAME:
        print(f"{domain.cli_name}: invalid mode '{mode_name}'", file=sys.stderr)
        return 2
    mode = MODE_BY_NAME[mode_name]

    select = ({c.strip().upper() for c in args.select.split(",") if c.strip()}
              if args.select else cfg.select)
    ignore = {c.strip().upper() for c in args.ignore.split(",") if c.strip()}
    ignore |= cfg.ignore
    exclude = [g.strip() for g in args.exclude.split(",") if g.strip()]
    exclude += cfg.exclude
    overrides = cfg.per_rule
    quiet = args.format in ("json", "github")

    # ── 0. auto-fix / diff preview pass (optional) ───────────────────────
    if args.diff:
        if not quiet:
            print(f"{C.BOLD}=== {domain.cli_name} --diff "
                  f"(preview, no writes) ==={C.RESET}")
        n = run_fixers(domain, args.paths, exclude, use_color, diff_only=True)
        if not quiet:
            print(f"{C.DIM}({n} fix(es) would be applied — rerun with --fix "
                  f"to write){C.RESET}" if n
                  else f"{C.DIM}(nothing to fix){C.RESET}")
        return 0
    if args.fix:
        if not quiet:
            print(f"{C.BOLD}=== {domain.cli_name} --fix ==={C.RESET}")
        n = run_fixers(domain, args.paths, exclude, use_color)
        if not quiet:
            print(f"{C.DIM}(applied {n} fix(es)){C.RESET}\n"
                  if n else f"{C.DIM}(nothing to fix){C.RESET}\n")

    # ── 1. ruff pass ─────────────────────────────────────────────────────
    no_ruff = args.no_ruff or (cfg.no_ruff is True)
    ruff_rc: Optional[int] = 0
    if not no_ruff:
        if not quiet:
            print(f"{C.BOLD}=== ruff check ==={C.RESET}")
        ruff_rc = run_ruff(args.paths, use_color)
        if ruff_rc is None:
            if not quiet:
                print(f"{C.DIM}(ruff not installed — skipping; "
                      f"`pip install ruff` to enable){C.RESET}")
            ruff_rc = 0
        elif ruff_rc == 0 and not quiet:
            print(f"{C.GREEN}ruff: clean{C.RESET}")

    # ── 2. Weave linter ──────────────────────────────────────────────────
    if not quiet:
        print(f"\n{C.BOLD}=== {domain.display_name} ({mode_name}) ==={C.RESET}")
    diags, files, _models = run_linter(
        domain, args.paths, mode, select, ignore, overrides, exclude)

    # ── state manifest (WV521/WV522) ─────────────────────────────────────
    if getattr(args, "write_state_manifest", None) is not None \
            and domain.key == "node":
        from weave_lint.node import state_signature

        target = args.write_state_manifest
        if not target:
            root = None
            for path in args.paths:
                root = state_signature.repo_root_for(path)
                if root:
                    break
            if root is None:
                print(f"{C.YELLOW}could not locate the repo root "
                      f"(no weave_lint/ above the given paths){C.RESET}",
                      file=sys.stderr)
                return 2
            target = str(root / state_signature.MANIFEST_RELPATH)

        n = state_signature.write_manifest(_models, target)
        state_signature.clear_cache()
        print(f"{C.GREEN}wrote state manifest{C.RESET} {target} "
              f"({n} class{'' if n == 1 else 'es'})")
        return 0

    # ── baseline handling ────────────────────────────────────────────────
    if args.write_baseline:
        write_baseline(diags, args.write_baseline)
        print(f"{C.GREEN}wrote baseline{C.RESET} {args.write_baseline} "
              f"({len(diags)} entr{'y' if len(diags) == 1 else 'ies'})")
        return 0
    if args.check_baseline and not args.baseline:
        print(f"{domain.cli_name}: --check-baseline needs --baseline FILE",
              file=sys.stderr)
        return 2

    stale_found = False
    if args.baseline:
        base = load_baseline(args.baseline)
        if base is None:
            print(f"{C.YELLOW}{domain.cli_name}: could not read baseline "
                  f"{args.baseline} — ignoring{C.RESET}", file=sys.stderr)
        else:
            # Judged against the *unsuppressed* diagnostics: an entry is
            # obsolete when the finding it records no longer happens, which
            # is only visible before the baseline is applied.
            if args.check_baseline:
                active = {
                    code for code, meta in domain.rules.items()
                    if (select is None or code in select)
                    and code not in ignore
                    and overrides.get(code, meta.severities[mode])
                    != Severity.OFF
                }
                stale = stale_baseline_entries(base, diags, _models, active)
                if stale and args.prune_baseline:
                    n = prune_baseline(args.baseline, set(stale))
                    print(f"{C.GREEN}pruned baseline{C.RESET} "
                          f"{args.baseline} ({n} obsolete entr"
                          f"{'y' if n == 1 else 'ies'} dropped)")
                    return 0
                if stale:
                    stale_found = True
                    print(f"\n{C.BOLD}=== obsolete baseline entries "
                          f"({len(stale)}) ==={C.RESET}")
                    for entry in stale:
                        path, code, msg = split_baseline_key(entry)
                        print(f"  {path}  {C.YELLOW}{code}{C.RESET}  {msg}")
                    print(f"{C.DIM}(these suppress nothing — the rule is live "
                          f"and the file was linted. Rerun with "
                          f"--prune-baseline to drop them){C.RESET}")
                elif not quiet:
                    print(f"{C.GREEN}baseline: no obsolete entries{C.RESET}")
                if args.prune_baseline:
                    return 0
            before = len(diags)
            diags = apply_baseline(diags, base)
            if not quiet:
                print(f"{C.DIM}(baseline suppressed {before - len(diags)} "
                      f"known finding(s)){C.RESET}")

    reporter = {"human": report_human, "line": report_line,
                "json": report_json, "github": report_github}[args.format]
    reporter(domain, diags, mode, files)

    # ── exit code ────────────────────────────────────────────────────────
    weave_errors = sum(1 for d in diags if d.severity == Severity.ERROR)
    if weave_errors > 0 or stale_found or (ruff_rc not in (0, None)):
        return 1
    return 0
