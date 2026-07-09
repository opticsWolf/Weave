#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
weave_lint.cli — argparse front-end, config file loader, auto-fixers, --explain.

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
    run_weave_linter,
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
    for name in ("weavelint.toml", "pyproject.toml"):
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
    except (OSError, Exception):  # noqa: BLE001 — config must never crash a run
        return cfg
    section = data.get("tool", {}).get("weave_lint", {}) \
        if "tool" in data else data.get("weave_lint", data)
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
# Only mechanical, unambiguous rewrites are auto-fixable. Each fixer takes the
# source text and returns (new_text, n_fixes). The result is re-parsed to
# guarantee the edit kept the file valid before it is written back.

_ANNOTATION_FIX = {
    "node_class": "ClassVar[str]",
    "node_subclass": "ClassVar[str]",
    "node_name": "ClassVar[Optional[str]]",
    "node_description": "ClassVar[Optional[str]]",
    "node_tags": "ClassVar[Optional[List[str]]]",
    "node_icon": "ClassVar[Optional[str]]",
    "vertical_size_policy": "ClassVar[VerticalSizePolicy]",
}


def _fix_wv104(source: str) -> tuple[str, int]:
    """Rewrite ClassVar metadata annotations to the documented Optional[...] form."""
    try:
        tree = ast.parse(source)
    except SyntaxError:
        return source, 0
    edits: list[tuple[int, int, int, str]] = []  # (lineno, col, end_col, new)
    for node in ast.walk(tree):
        if not isinstance(node, ast.ClassDef):
            continue
        for stmt in node.body:
            if isinstance(stmt, ast.AnnAssign) and isinstance(stmt.target, ast.Name):
                want = _ANNOTATION_FIX.get(stmt.target.id)
                if not want or stmt.annotation is None:
                    continue
                cur = ast.unparse(stmt.annotation)
                if cur.replace(" ", "") != want.replace(" ", ""):
                    edits.append((stmt.annotation.lineno,
                                  stmt.annotation.col_offset,
                                  stmt.annotation.end_col_offset, want))
    if not edits:
        return source, 0
    lines = source.splitlines(keepends=True)
    # apply per line, right-to-left so columns stay valid
    by_line: dict[int, list[tuple[int, int, str]]] = {}
    for ln, col, end, new in edits:
        by_line.setdefault(ln, []).append((col, end, new))
    for ln, spans in by_line.items():
        line = lines[ln - 1]
        for col, end, new in sorted(spans, reverse=True):
            line = line[:col] + new + line[end:]
        lines[ln - 1] = line
    return "".join(lines), len(edits)


def _fix_wv801(source: str) -> tuple[str, int]:
    """Strip leftover `[cite: N]` authoring artifacts (TODO/FIXME are left alone —
    removing real reminders would be unsafe)."""
    n = len(re.findall(r"\[cite:\s*\d+\]", source))
    if n == 0:
        return source, 0
    # also clean a doubled space left behind by the removal
    cleaned = re.sub(r" *\[cite:\s*\d+\]", "", source)
    return cleaned, n


def _fix_wv702(source: str) -> tuple[str, int]:
    """Delete redundant `set_dirty('port_removed')` statements — the rulebook
    states cache invalidation after remove_ports() is automatic, so the call is
    a guaranteed no-op. Only standalone single-line statements are removed (a
    trailing comment on the same line is removed with them)."""
    try:
        tree = ast.parse(source)
    except SyntaxError:
        return source, 0
    lines = source.splitlines()
    drop: set[int] = set()
    for node in ast.walk(tree):
        if not (isinstance(node, ast.Expr) and isinstance(node.value, ast.Call)):
            continue
        call = node.value
        if last_segment(dotted_name(call.func)) != "set_dirty" or not call.args:
            continue
        if str_const(call.args[0]) != "port_removed":
            continue
        if node.lineno != getattr(node, "end_lineno", node.lineno):
            continue  # multi-line — leave it alone
        if not (1 <= node.lineno <= len(lines)):
            continue
        line = lines[node.lineno - 1]
        before = line[:node.col_offset]
        after = line[getattr(node, "end_col_offset", len(line)):]
        # standalone iff only indentation precedes it and only blank / a
        # comment follows it on the same physical line
        if before.strip() == "" and (after.strip() == "" or
                                     after.lstrip().startswith("#")):
            drop.add(node.lineno)
    if not drop:
        return source, 0
    kept = [ln for i, ln in enumerate(source.splitlines(keepends=True), 1)
            if i not in drop]
    return "".join(kept), len(drop)


# Only mechanical, always-safe rewrites are auto-fixable. We deliberately keep
# this set small — a linter must never silently rewrite semantic structure.
FIXERS: dict[str, Callable[[str], tuple[str, int]]] = {
    "WV104": _fix_wv104,   # ClassVar annotation form
    "WV702": _fix_wv702,   # redundant set_dirty('port_removed')
    "WV801": _fix_wv801,   # [cite: N] authoring artifacts
}


def _fix_one(source: str) -> tuple[str, dict[str, int]]:
    """Run every fixer over one source string; return (new_source, {code: n})."""
    applied: dict[str, int] = {}
    for code, fixer in FIXERS.items():
        source, n = fixer(source)
        if n:
            applied[code] = n
    return source, applied


def run_fixers(paths: list[str], exclude: list[str], use_color: bool,
               diff_only: bool = False) -> int:
    """Apply (or, with diff_only, preview) every auto-fixer over every target
    file. Returns the total number of fixes applied / previewed."""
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
            print(f"{C.YELLOW}weave-lint --fix: skipped {path} "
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
# Short rationale per rule: the failure mode it prevents and the fix pattern.
# Rules absent here fall back to their catalog row + emit-message wording.

RULE_DOCS: dict[str, str] = {
    "WV101": "Only @register_node classes are discoverable by the node graph. "
             "An undecorated concrete node silently never appears in the "
             "palette. Fix: decorate the class. (Abstract base classes that "
             "other nodes subclass are exempt.)",
    "WV102": "Every node must ultimately derive from exactly one of "
             "ActiveNode / ManualNode / ThreadedNode / ThreadedManualNode — "
             "they provide incompatible evaluation machinery. Deriving from a "
             "project-local base that itself resolves to one of these is fine.",
    "WV103": "node_class … vertical_size_policy drive palette grouping, search "
             "and layout. Missing metadata yields an unsearchable, mis-sized "
             "node. Inherited metadata counts.",
    "WV104": "The documented annotation forms keep the metadata block "
             "consistent and tooling-friendly. Auto-fixable with --fix.",
    "WV111": "super().__init__() wires up ports, the proxy and signals; running "
             "any node code before it touches half-initialised state. It must "
             "be the very first statement.",
    "WV112": "WidgetCore needs a back-reference to its node to route port "
             "values; without set_node(self) the widgets are inert.",
    "WV113": "set_content_widget() mounts the WidgetCore into the node body — "
             "skip it and the node renders empty.",
    "WV114": "patch_proxy() finalises the QGraphicsProxyWidget embedding. Note "
             "this is strict-only: some reference nodes deliberately omit it "
             "(see the FIX 3 comment in the pyqtgraph node).",
    "WV115": "refresh_widget_palettes() applies the active theme to freshly "
             "built widgets; without it new nodes ignore the current theme "
             "until the next theme switch.",
    "WV116": "The initial on_ui_change() performs the first structural sync so "
             "the graph sees the node's ports. Without it the node may not "
             "evaluate until the first manual UI change.",
    "WV117": "WidgetCore already binds widget value_changed / port_value_written "
             "signals. Wiring them again causes double updates and feedback "
             "loops. Just register the widget and let WidgetCore bind it.",
    "WV118": "QLineEdit/QTextEdit emit on every keystroke; without a "
             "debounced(...) policy each character triggers a graph "
             "evaluation. Fix: policy=debounced(300).",
    "WV119": "DISPLAY widgets are cosmetic — never persisted, never evaluated. "
             "A non-transient policy makes the framework treat a display as "
             "stateful. Leave it default, or STREAM_ONLY for streamed values.",
    "WV120": "The construction recipe is `def __init__(self, ..., **kwargs)` "
             "forwarding to `super().__init__(..., **kwargs)`. Dropping kwargs "
             "breaks deserialisation and future base-class parameters.",
    "WV201": "INTERNAL widgets are auto-gathered into compute()'s inputs; also "
             "calling add_input() for the same name creates a duplicate, "
             "conflicting port. Remove the add_input().",
    "WV202": "A widget registered INPUT/BIDIRECTIONAL is meant to back a graph "
             "port — without the matching add_input() the port never exists "
             "and upstream connections cannot be made.",
    "WV203": "DISPLAY widgets are never persisted and never reach compute(); "
             "backing a graph *input* with one means the input value is "
             "silently dropped. (Sharing a name with an output is fine.)",
    "WV204": "Datatypes must be lowercase registry identifiers so ports "
             "type-check at connection time. Unknown identifiers connect to "
             "anything or nothing.",
    "WV205": "Two ports with the same name on the same side collide; the "
             "second silently shadows the first. Branch-exclusive declarations "
             "in dynamic nodes are not duplicates.",
    "WV206": "A datatype that is neither builtin nor registered via "
             "PortRegistry.register() anywhere in the project will not "
             "type-check. Register custom types in plugin init (§16.3).",
    "WV301": "compute() runs on a worker thread. Touching Qt widgets or "
             "WidgetCore from it is a data race that crashes unpredictably. "
             "Read everything from the `inputs` dict; push UI updates via "
             "signals or on_evaluate_finished().",
    "WV302": "The evaluator maps compute()'s return dict onto output ports by "
             "key. Returning a non-dict (or bare return) means downstream "
             "nodes receive nothing.",
    "WV303": "Long compute() loops should poll is_compute_cancelled() at chunk "
             "boundaries so the node stops promptly when inputs change or the "
             "graph is torn down.",
    "WV304": "A return-dict key that is not a declared output port is dropped "
             "silently — almost always a typo. Make the key match an "
             "add_output() name.",
    "WV311": "on_upstream_stream() must hand ports it does not itself handle to "
             "super().on_upstream_stream(), or streamed values for those ports "
             "vanish.",
    "WV312": "on_pulse() overrides must call super().on_pulse(); ManualNode "
             "relies on the base implementation to auto-trigger execute().",
    "WV321": "emit_stream() with a name that is not a declared output port or "
             "registered widget streams the value into the void — usually a "
             "typo in the port name.",
    "WV322": "A widget registered STREAM_ONLY only ever updates via "
             "emit_stream(). If the node never emits that name the widget is "
             "permanently dead. Emit it, or use a different policy.",
    "WV401": "Calling setText() directly on a DISPLAY widget bypasses "
             "WidgetCore, so dock mirrors and persistence desync. Use "
             "push_display('name', value) instead.",
    "WV402": "apply_port_value() on an action/button widget is interpreted as a "
             "value write and can cancel the running worker. Use "
             "btn.set_label(...) / btn.setEnabled(...) directly.",
    "WV403": "user_edit=True tells the framework a write came from the human, "
             "polluting undo history and triggering eval. It is framework-"
             "internal — never pass it from node code.",
    "WV501": "on_evaluate_finished() must call super() first; the base "
             "implementation refreshes cached values that your override then "
             "reads.",
    "WV502": "super().cleanup() must be the LAST statement — it detaches "
             "signals and the proxy. Code after it runs against a half-"
             "destroyed node and can segfault.",
    "WV503": "A threaded node's cleanup() should cancel_compute() before "
             "super().cleanup() so no worker thread is still running as the "
             "node is torn down.",
    "WV504": "Threaded nodes own a worker thread and signal connections; "
             "without a cleanup() those leak. An inherited cleanup() counts.",
    "WV505": "restore_state() must wrap value restoration in "
             "`with self._widget_core.suppress_signals():` — otherwise each "
             "restored value triggers eval and writes false undo history.",
    "WV506": "Overriding get_state() without restore_state() means the node's "
             "dynamic structure is saved but never rebuilt on load.",
    "WV507": "A custom signal connected but never disconnected in cleanup() "
             "leaves a cross-thread callback that can fire into a half-"
             "destroyed node. Mirror every connect() with a disconnect().",
    "WV511": "set_state(NodeState.COMPUTING) is driven by ThreadedNode "
             "internals. Setting it by hand desyncs the evaluator's state "
             "machine.",
    "WV512": "An on_ui_change() override must call super().on_ui_change() or "
             "the graph is never marked dirty and the node stops re-"
             "evaluating.",
    "WV513": "Imperative setVisible() in on_ui_change() fights the framework's "
             "layout pass. Declare visibility once with bind_visibility() in "
             "__init__.",
    "WV514": "bind_visibility() referencing a port name that was never "
             "registered silently does nothing — usually a typo.",
    "WV601": "MirrorContract must be a class attribute; a module-level "
             "__mirror__ is never found by the mirror resolver, so the widget "
             "will not mirror into docks.",
    "WV602": "A CompositeValueWidget must connect its inner widgets' signals to "
             "self._notify_value_changed, or the composite never reports value "
             "changes and looks dead.",
    "WV603": "Declaring both an explicit read_value/write_value contract and a "
             "USER Qt property gives the resolver two competing value paths. "
             "Pick one (strict-only — a reference widget intentionally does "
             "both).",
    "WV604": "A decorative widget (separator, divider) should declare only "
             "`clone` in its __mirror__; value/action keys make the framework "
             "treat scenery as stateful.",
    "WV701": "remove_ports() takes a list. Passing a bare string iterates it "
             "character-by-character and throws. Use remove_ports(['name']).",
    "WV702": "Cache invalidation after remove_ports() is automatic; an explicit "
             "set_dirty('port_removed') is a guaranteed no-op. Auto-removable "
             "with --fix.",
    "WV801": "Leftover `[cite: N]` / TODO / FIXME authoring artifacts. The "
             "[cite:] form is auto-strippable with --fix; TODO/FIXME are left "
             "for you to triage.",
}


def explain_rule(code: str) -> int:
    code = code.upper()
    if code not in RULES:
        print(f"weave-lint: unknown rule '{code}' (see --list-rules)",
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
    print(f"  heuristic : {'yes — may have edge-case false positives' if m.heuristic else 'no'}")
    if code in FIXERS:
        print(f"  auto-fix  : {C.GREEN}yes{C.RESET} — `--fix` rewrites this "
              f"(preview with `--diff`)")
    doc = RULE_DOCS.get(code)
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


def list_rules() -> None:
    print(f"{C.BOLD}Weave node linter — rule catalog{C.RESET}")
    print(f"{'CODE':<8} {'STRICT':<8}{'RELAXED':<9}{'LOOSE':<7} {'§':<14} NAME")
    print("-" * 92)
    for code in sorted(RULES):
        m = RULES[code]
        s = m.severities
        flag = "*" if m.heuristic else " "
        fixable = "✎" if code in FIXERS else " "
        print(f"{code:<8} "
              f"{s[Mode.STRICT].label:<8}"
              f"{s[Mode.RELAXED].label:<9}"
              f"{s[Mode.LOOSE].label:<7} "
              f"{m.section:<14} {m.name}{flag}{fixable}")
    print("\n* = heuristic rule (static analysis cannot be 100% precise).")
    print("✎ = auto-fixable with --fix (preview with --diff).")
    print("Severities: error gates the exit code; warning / info do not; "
          "off = disabled in that mode.")
    print("Run  --explain WVxxx  for a rule's full rationale.")


# ───────────────────────────── main ───────────────────────────────────────


def build_arg_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        prog="weave_lint.py",
        description="Ruff pass + Weave custom-node linter (strict/relaxed/loose).",
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    p.add_argument("paths", nargs="*", help="files or directories to lint")
    p.add_argument("--mode", choices=list(MODE_BY_NAME),
                   help="rule severity calibration (default: relaxed, "
                        "or the config file's value)")
    p.add_argument("--format", choices=["human", "line", "json", "github"],
                   default="human", help="output format (default: human)")
    p.add_argument("--select", metavar="CODES",
                   help="comma-separated WV codes to run exclusively")
    p.add_argument("--ignore", metavar="CODES", default="",
                   help="comma-separated WV codes to skip")
    p.add_argument("--exclude", metavar="GLOBS", default="",
                   help="comma-separated path globs to skip")
    p.add_argument("--config", metavar="FILE",
                   help="config file (default: auto-detect weavelint.toml / "
                        "pyproject.toml in cwd)")
    p.add_argument("--no-config", action="store_true",
                   help="ignore any config file")
    p.add_argument("--baseline", metavar="FILE",
                   help="suppress diagnostics recorded in this baseline file")
    p.add_argument("--write-baseline", metavar="FILE",
                   help="write current diagnostics to a baseline file and exit 0")
    p.add_argument("--fix", action="store_true",
                   help="apply auto-fixers (WV104, WV702, WV801) in place, then lint")
    p.add_argument("--diff", action="store_true",
                   help="preview what --fix would change as a unified diff; "
                        "writes nothing")
    p.add_argument("--explain", metavar="WVxxx",
                   help="print the rationale for one rule and exit")
    p.add_argument("--no-ruff", action="store_true",
                   help="skip the ruff pass, run only the Weave linter")
    p.add_argument("--no-color", action="store_true", help="disable ANSI colour")
    p.add_argument("--list-rules", action="store_true",
                   help="print the rule catalog with per-mode severities and exit")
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
        print("weave-lint: no paths given (see --help)", file=sys.stderr)
        return 2

    # ── config (CLI flags always win over the config file) ───────────────
    cfg = Config() if args.no_config else load_config(find_config(args.config))
    mode_name = args.mode or cfg.mode or "relaxed"
    if mode_name not in MODE_BY_NAME:
        print(f"weave-lint: invalid mode '{mode_name}'", file=sys.stderr)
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
            print(f"{C.BOLD}=== weave-lint --diff (preview, no writes) ==={C.RESET}")
        n = run_fixers(args.paths, exclude, use_color, diff_only=True)
        if not quiet:
            print(f"{C.DIM}({n} fix(es) would be applied — rerun with --fix "
                  f"to write){C.RESET}" if n
                  else f"{C.DIM}(nothing to fix){C.RESET}")
        return 0
    if args.fix:
        if not quiet:
            print(f"{C.BOLD}=== weave-lint --fix ==={C.RESET}")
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

    # ── 2. Weave node linter ─────────────────────────────────────────────
    if not quiet:
        print(f"\n{C.BOLD}=== Weave node linter ({mode_name}) ==={C.RESET}")
    diags, files, _models = run_weave_linter(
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
            print(f"{C.YELLOW}weave-lint: could not read baseline "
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
