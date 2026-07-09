#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
weave_widget_lint.cli — argparse front-end, config file loader, auto-fixers, --explain.

This is where user-facing flags are parsed and dispatched to the engine.
The actual analysis lives in `engine`; the rules in `rules`; the model in
`model`.
"""
from __future__ import annotations

import argparse
import ast
import difflib
import os
import re
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable, Optional

try:
    import tomllib  # Python 3.11+
except ModuleNotFoundError:  # pragma: no cover
    tomllib = None  # type: ignore[assignment]

from .model import (
    CITE_RE,
    MODE_BY_NAME,
    Mode,
    Severity,
    dotted_name,
    last_segment,
    str_const,
)
from .rules import RULES
from .engine import (
    C,
    _iter_python_files,
    _sev_color,
    apply_baseline,
    load_baseline,
    report_github,
    report_human,
    report_json,
    report_line,
    run_ruff,
    run_weave_widget_linter,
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


def find_config(explicit: Optional[str]) -> Optional[str]:
    if explicit:
        return explicit if Path(explicit).is_file() else None
    for name in ("weavewidgetlint.toml", "pyproject.toml"):
        if Path(name).is_file():
            return name
    return None


def load_config(path: Optional[str]) -> Config:
    cfg = Config()
    if not path or tomllib is None:
        return cfg
    try:
        with open(path, "rb") as fh:
            data = tomllib.load(fh)
    except Exception:  # noqa: BLE001 — config must never crash a run
        return cfg
    section = data.get("tool", {}).get("weave_widget_lint", {}) \
        if "tool" in data else data.get("weave_widget_lint", data)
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
# Only mechanical, always-safe rewrites are auto-fixable. The result is
# re-parsed to guarantee the edit kept the file valid before it is written.


def _fix_wvw602(source: str) -> tuple[str, int]:
    """Strip leftover `[cite: N]` authoring artifacts (TODO/FIXME are left
    alone — removing real reminders would be unsafe)."""
    n = len(re.findall(r"\[cite:\s*\d+\]", source))
    if n == 0:
        return source, 0
    return CITE_RE.sub("", source), n


FIXERS: dict[str, Callable[[str], tuple[str, int]]] = {
    "WVW602": _fix_wvw602,   # [cite: N] authoring artifacts
}


def _fix_one(source: str) -> tuple[str, dict[str, int]]:
    applied: dict[str, int] = {}
    for code, fixer in FIXERS.items():
        source, n = fixer(source)
        if n:
            applied[code] = n
    return source, applied


def run_fixers(paths: list[str], exclude: list[str], use_color: bool,
               diff_only: bool = False) -> int:
    total = 0
    for path in _iter_python_files(paths, exclude):
        try:
            original = Path(path).read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        source, applied = _fix_one(original)
        if source == original:
            continue
        try:  # never emit / write something that no longer parses
            ast.parse(source)
        except SyntaxError:
            print(f"{C.YELLOW}weave-widget-lint --fix: skipped {path} "
                  f"(edit would break parsing){C.RESET}", file=sys.stderr)
            continue
        detail = ", ".join(f"{k}×{v}" for k, v in applied.items())
        if diff_only:
            diff = difflib.unified_diff(
                original.splitlines(keepends=True),
                source.splitlines(keepends=True),
                fromfile=f"a/{path}", tofile=f"b/{path}")
            for line in diff:
                if use_color and line.startswith("+") \
                        and not line.startswith("+++"):
                    sys.stdout.write(f"{C.GREEN}{line}{C.RESET}")
                elif use_color and line.startswith("-") \
                        and not line.startswith("---"):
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


RULE_DOCS: dict[str, str] = {
    "WVW101": "The mirror resolver (§12.1) searches: class __mirror__, the "
              "custom registry, built-in types, then auto-synthesis from a "
              "USER Qt property. A custom widget that hits none of those "
              "cannot be mirrored into a dock panel. Either subclass "
              "CompositeValueWidget or declare a __mirror__.",
    "WVW102": "Qt widgets take `parent` as their first constructor argument; "
              "the mirror clone factory and node-body parenting both rely on "
              "it. Keep `def __init__(self, parent=None, ...)`.",
    "WVW103": "super().__init__() builds the QWidget half of the object — "
              "layouts, the focus proxy, and (for CompositeValueWidget) the "
              "suppression flag. Running widget code before it touches "
              "half-initialised state. A `raise` guard clause may precede it.",
    "WVW104": "A widget that accepts `parent` but drops it on the floor is "
              "created unparented; it can leak or render in the wrong window. "
              "Forward it: super().__init__(parent).",
    "WVW201": "CompositeValueWidget._read raises NotImplementedError. A "
              "subclass that never implements it crashes the first time the "
              "mirror engine reads the widget's value.",
    "WVW202": "CompositeValueWidget._write raises NotImplementedError. Without "
              "it, every programmatic value write (restore, upstream push) "
              "crashes.",
    "WVW203": "A CompositeValueWidget must route its inner widgets' native "
              "change signals to self._notify_value_changed (directly or via "
              "an intermediate slot). Skip it and user edits never reach the "
              "mirror — the widget looks dead. Read-only widgets that wire no "
              "inner signals at all are exempt.",
    "WVW204": "Overriding set_value() instead of _write() bypasses the base "
              "class's dedup and inner-signal blocking, reopening the feedback "
              "loops the base exists to prevent. The one defensible exception "
              "is dodging the scalar `==` check for ndarray/DataFrame values "
              "(see NumpyTableWidget) — hence relaxed downgrades this to info.",
    "WVW205": "set_value() blocks the signals of every widget returned by "
              "_internal_signal_sources() before calling _write(). An inner "
              "widget wired straight to _notify_value_changed but absent from "
              "that list will re-fire during a programmatic write and emit "
              "value_changed twice.",
    "WVW206": "_read / _write / _internal_signal_sources are called *by* "
              "set_value(); calling set_value() back from inside one of them "
              "risks unbounded recursion. Mutate the inner widgets directly.",
    "WVW207": "value_changed and the USER `value` Property are defined once on "
              "CompositeValueWidget. Re-declaring either on a subclass shadows "
              "the canonical version the mirror engine binds to.",
    "WVW301": "resolve_mirror_contract() looks up cls.__dict__['__mirror__'] "
              "and walks the MRO. A module-level __mirror__ is invisible to "
              "it, so the manager falls through to a generic clone — the "
              "widget loses its custom mirroring. Move it inside the class.",
    "WVW302": "The clone lambda runs `WidgetClass(arg=src._foo)`. If `_foo` is "
              "never stored on self in __init__, the attribute access raises "
              "AttributeError and MirrorManagerMixin silently substitutes a "
              "vanilla widget. Store every constructor arg on self.",
    "WVW303": "A CompositeValueWidget already exposes a USER `value` property "
              "that the resolver's auto-synthesis path picks up. Adding "
              "explicit read_value/write_value/value_signal to its __mirror__ "
              "creates a second, competing value path. Declare `clone` only.",
    "WVW304": "Without a `clone` factory the panel system has no way to "
              "construct the docked copy of the widget and falls back to a "
              "generic placeholder. Every __mirror__ needs at least `clone`.",
    "WVW305": "The resolver invokes the clone factory as clone(src, builder) — "
              "two positional arguments. A one-arg lambda raises TypeError at "
              "clone time. Use `lambda src, _b: ...`.",
    "WVW306": "value_signal / action_signal / display_properties name Qt "
              "signals by string. A name with no matching `Signal(...)` class "
              "attribute means the mirror binding silently never connects — "
              "usually a typo.",
    "WVW307": "Each display_properties entry must be a (property_name, "
              "signal_name) 2-tuple so the mirror knows which property to read "
              "and which signal announces its change.",
    "WVW308": "A __mirror__ value_signal that the widget never emits means the "
              "mirror is bound to a signal that never fires — the docked copy "
              "never observes a value change. Emit it from your setter.",
    "WVW401": "An action widget's __mirror__ needs action_signal (typically "
              "\"clicked\") so the dock mirror can forward clicks back to the "
              "source. value_signal alone mirrors the label but drops the "
              "click (§18.9).",
    "WVW402": "ACTION policy is contract-driven: it is forced when __mirror__ "
              "declares action_signal (or you set default_role='action'). A "
              "button whose contract does neither resolves to DEFAULT policy, "
              "and a click can be misread as a value write that cancels a "
              "running worker.",
    "WVW403": "QPushButton emits no signal on enable/disable. To mirror the "
              "`enabled` property a custom action widget must override "
              "changeEvent() and emit its paired signal on "
              "QEvent.Type.EnabledChange — otherwise setEnabled() never "
              "reaches the dock mirror.",
    "WVW501": "Separators, dividers and headers carry no value and fire no "
              "actions. A decorative __mirror__ that declares read_value / "
              "write_value / value_signal / action_signal makes the framework "
              "treat scenery as stateful. Declare `clone` only (§14).",
    "WVW502": "WidgetCore's ContainerTransparencyFilter forces `border: none` "
              "on QFrames in the node body so the body shows through. A "
              "decorative QFrame must opt out with "
              "setProperty('opaque_bg', True) or it renders borderless and "
              "invisible.",
    "WVW601": "Registering with StyleManager (or any similar registry) without "
              "a matching unregister(self) in cleanup() leaves the widget "
              "pinned for theme callbacks for the rest of the process. Mirror "
              "every register() with an unregister().",
    "WVW602": "Leftover `[cite: N]` / TODO / FIXME authoring artifacts. The "
              "[cite:] form is auto-strippable with --fix; TODO/FIXME are left "
              "for you to triage.",
    "WVW603": "A bare print() in widget code writes to stdout in production. "
              "Use the framework logger (get_logger) instead — it is "
              "level-controlled and routed.",
}


def explain_rule(code: str) -> int:
    code = code.upper()
    if code not in RULES:
        print(f"weave-widget-lint: unknown rule '{code}' (see --list-rules)",
              file=sys.stderr)
        return 2
    m = RULES[code]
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
    if code in FIXERS:
        print(f"  auto-fix  : {C.GREEN}yes{C.RESET} — `--fix` rewrites this "
              f"(preview with `--diff`)")
    doc = RULE_DOCS.get(code)
    if doc:
        print()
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


def list_rules() -> None:
    print(f"{C.BOLD}Weave widget linter — rule catalog{C.RESET}")
    print(f"{'CODE':<9} {'STRICT':<8}{'RELAXED':<9}{'LOOSE':<7} "
          f"{'§':<22} NAME")
    print("-" * 100)
    for code in sorted(RULES):
        m = RULES[code]
        s = m.severities
        flag = "*" if m.heuristic else " "
        fixable = "✎" if code in FIXERS else " "
        print(f"{code:<9} "
              f"{s[Mode.STRICT].label:<8}"
              f"{s[Mode.RELAXED].label:<9}"
              f"{s[Mode.LOOSE].label:<7} "
              f"{m.section:<22} {m.name}{flag}{fixable}")
    print("\n* = heuristic rule (static analysis cannot be 100% precise).")
    print("✎ = auto-fixable with --fix (preview with --diff).")
    print("Severities: error gates the exit code; warning / info do not; "
          "off = disabled in that mode.")
    print("Run  --explain WVWxxx  for a rule's full rationale.")


# ───────────────────────────── main ───────────────────────────────────────


def build_arg_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        prog="weave_widget_lint.py",
        description="Ruff pass + Weave custom-widget linter "
                    "(strict/relaxed/loose).",
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    p.add_argument("paths", nargs="*", help="files or directories to lint")
    p.add_argument("--mode", choices=list(MODE_BY_NAME),
                   help="rule severity calibration (default: relaxed, "
                        "or the config file's value)")
    p.add_argument("--format", choices=["human", "line", "json", "github"],
                   default="human", help="output format (default: human)")
    p.add_argument("--select", metavar="CODES",
                   help="comma-separated WVW codes to run exclusively")
    p.add_argument("--ignore", metavar="CODES", default="",
                   help="comma-separated WVW codes to skip")
    p.add_argument("--exclude", metavar="GLOBS", default="",
                   help="comma-separated path globs to skip")
    p.add_argument("--config", metavar="FILE",
                   help="config file (default: auto-detect "
                        "weavewidgetlint.toml / pyproject.toml in cwd)")
    p.add_argument("--no-config", action="store_true",
                   help="ignore any config file")
    p.add_argument("--baseline", metavar="FILE",
                   help="suppress diagnostics recorded in this baseline file")
    p.add_argument("--write-baseline", metavar="FILE",
                   help="write current diagnostics to a baseline file, exit 0")
    p.add_argument("--fix", action="store_true",
                   help="apply auto-fixers (WVW602) in place, then lint")
    p.add_argument("--diff", action="store_true",
                   help="preview what --fix would change as a unified diff; "
                        "writes nothing")
    p.add_argument("--explain", metavar="WVWxxx",
                   help="print the rationale for one rule and exit")
    p.add_argument("--no-ruff", action="store_true",
                   help="skip the ruff pass, run only the Weave widget linter")
    p.add_argument("--no-color", action="store_true",
                   help="disable ANSI colour")
    p.add_argument("--list-rules", action="store_true",
                   help="print the rule catalog with per-mode severities, "
                        "exit")
    return p


def main(argv: Optional[list[str]] = None) -> int:
    args = build_arg_parser().parse_args(argv)

    use_color = (not args.no_color) and sys.stdout.isatty() \
        and os.environ.get("NO_COLOR") is None
    if use_color:
        C.enable()

    if args.list_rules:
        list_rules()
        return 0

    if args.explain:
        return explain_rule(args.explain)

    if not args.paths:
        print("weave-widget-lint: no paths given (see --help)", file=sys.stderr)
        return 2

    cfg = Config() if args.no_config else load_config(find_config(args.config))
    mode_name = args.mode or cfg.mode or "relaxed"
    if mode_name not in MODE_BY_NAME:
        print(f"weave-widget-lint: invalid mode '{mode_name}'", file=sys.stderr)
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
            print(f"{C.BOLD}=== weave-widget-lint --diff "
                  f"(preview, no writes) ==={C.RESET}")
        n = run_fixers(args.paths, exclude, use_color, diff_only=True)
        if not quiet:
            print(f"{C.DIM}({n} fix(es) would be applied — rerun with --fix "
                  f"to write){C.RESET}" if n
                  else f"{C.DIM}(nothing to fix){C.RESET}")
        return 0
    if args.fix:
        if not quiet:
            print(f"{C.BOLD}=== weave-widget-lint --fix ==={C.RESET}")
        n = run_fixers(args.paths, exclude, use_color)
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

    # ── 2. Weave widget linter ───────────────────────────────────────────
    if not quiet:
        print(f"\n{C.BOLD}=== Weave widget linter ({mode_name}) ==={C.RESET}")
    diags, files, _models = run_weave_widget_linter(
        args.paths, mode, select, ignore, overrides, exclude)

    # ── baseline handling ────────────────────────────────────────────────
    if args.write_baseline:
        write_baseline(diags, args.write_baseline)
        print(f"{C.GREEN}wrote baseline{C.RESET} {args.write_baseline} "
              f"({len(diags)} entr{'y' if len(diags) == 1 else 'ies'})")
        return 0
    if args.baseline:
        base = load_baseline(args.baseline)
        if base is None:
            print(f"{C.YELLOW}weave-widget-lint: could not read baseline "
                  f"{args.baseline} — ignoring{C.RESET}", file=sys.stderr)
        else:
            before = len(diags)
            diags = apply_baseline(diags, base)
            if not quiet:
                print(f"{C.DIM}(baseline suppressed {before - len(diags)} "
                      f"known finding(s)){C.RESET}")

    reporter = {"human": report_human, "line": report_line,
                "json": report_json, "github": report_github}[args.format]
    reporter(diags, mode, files)

    # ── exit code ────────────────────────────────────────────────────────
    weave_errors = sum(1 for d in diags if d.severity == Severity.ERROR)
    if weave_errors > 0 or (ruff_rc not in (0, None)):
        return 1
    return 0
