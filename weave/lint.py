# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

``weave lint``: one command over Weave's two rule sets (decision D2).

    weave lint PATH...            (or python -m weave.lint, python -m weave lint)

Each file goes to the engine its nodes need:

* **WV** (the ``weave_lint`` package, node domain) for Qt node classes --
  classes on ``ActiveNode``, ``ManualNode``, ``ThreadedNode``,
  ``ThreadedManualNode`` or with ``@register_node`` -- and for ``NodeDef``
  classes, which it reads from the AST;
* **tier 1** (``weave-lint`` in Rust: the declaration rules) for a
  declaration JSON file, and for the declarations a ``NodeDef`` or
  ``@node`` file makes when imported;
* **tier 3** (:mod:`weave.sdk.lint`) for the code of ``NodeDef`` and
  ``@node`` files.

A file with both kinds of node gets both. Ruff runs once per Python file
(when installed), not once per engine. The WV engine is imported only when
a file needs it, and nothing on the tier-1 and tier-3 path imports Qt.

Tier 1 on a Python file imports it, as ``python -m weave.sdk check`` does;
``--no-import`` skips that (tier 3 still reads the source). A file that
fails to import is ``WL527``.

Every engine's findings become one record, ``{engine, file, line, col,
rule, severity, plugin, kind, location, message, fix}``, written as lines,
``--json`` or ``--sarif`` (SARIF 2.1.0). The exit status is 0 when clean
or info only, 1 with warnings, 2 with errors.

The old entry points (``python -m weave_lint``, ``python -m
weave.sdk.lint``, ``python -m weave.sdk check``) still run and say they
are aliases for this one; they go away after one release.
"""
from __future__ import annotations

import argparse
import ast
import hashlib
import json
import os
import re
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Dict, Iterable, List, Optional, Sequence, Set, Tuple

__all__ = ["classify", "collect", "lint_paths", "to_sarif", "main", "QT_NODE_BASES"]

#: The bases that make a class a Qt node (``weave_lint.node.model.NODE_BASES``;
#: a test keeps the two equal, so routing needs no import of the WV engine).
QT_NODE_BASES = frozenset({"ActiveNode", "ManualNode", "ThreadedNode", "ThreadedManualNode"})
SPEC_BASES = frozenset({"NodeDef"})

ENGINES = ("wv", "tier1", "tier3", "ruff")
_SKIP_DIRS = {"__pycache__", ".git", ".venv", "venv", "node_modules", "target", ".mypy_cache",
              ".ruff_cache", ".pytest_cache", "build", "dist"}
_LOC = re.compile(r"^(?P<file>.+?):(?P<line>\d+)(?::(?P<col>\d+))?$")


# ───────────────────────────── routing ────────────────────────────────────


@dataclass
class Route:
    """What one file holds, and so which engines read it."""
    path: str
    qt: bool = False           # Qt node classes: WV
    spec: bool = False         # NodeDef classes: WV, tier 1, tier 3
    sdk: bool = False          # @node functions: tier 1, tier 3
    declarations: bool = False  # a declaration JSON file: tier 1
    broken: Optional[str] = None  # does not parse (tier 3 reports it)

    @property
    def engines(self) -> Tuple[str, ...]:
        if self.declarations:
            return ("tier1",)
        if self.broken is not None:
            return ("tier3",)
        out = []
        if self.qt or self.spec:
            out.append("wv")
        if self.spec or self.sdk:
            out += ["tier1", "tier3"]
        return tuple(out)


def _last(node: ast.AST) -> str:
    target = node.func if isinstance(node, ast.Call) else node
    if isinstance(target, ast.Name):
        return target.id
    if isinstance(target, ast.Attribute):
        return target.attr
    return ""


def classify(path: str, source: Optional[str] = None) -> Route:
    """Route one file by reading it (Python: its AST; JSON: its shape)."""
    route = Route(path)
    p = Path(path)
    if p.suffix == ".json":
        try:
            doc = json.loads(source if source is not None else p.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return route
        route.declarations = _looks_like_declarations(doc)
        return route
    try:
        text = source if source is not None else p.read_text(encoding="utf-8")
        tree = ast.parse(text, filename=path)
    except (OSError, UnicodeDecodeError) as exc:
        route.broken = str(exc)
        return route
    except SyntaxError as exc:
        route.broken = str(exc)
        return route
    for n in ast.walk(tree):
        if isinstance(n, ast.ClassDef):
            bases = {_last(b) for b in n.bases}
            if bases & QT_NODE_BASES or "register_node" in {_last(d) for d in n.decorator_list}:
                route.qt = True
            if bases & SPEC_BASES:
                route.spec = True
        elif isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)):
            if any(_last(d) == "node" for d in n.decorator_list):
                route.sdk = True
    return route


def _looks_like_declarations(doc: Any) -> bool:
    if isinstance(doc, dict) and isinstance(doc.get("declarations"), list):
        doc = doc["declarations"]
    items = doc if isinstance(doc, list) else [doc]
    return bool(items) and all(isinstance(d, dict) and "kind" in d
                               and any(k in d for k in ("inputs", "outputs", "controls", "format"))
                               for d in items)


def collect(paths: Iterable[str], exclude: Sequence[str] = ()) -> Tuple[List[Route], List[str]]:
    """The files under *paths* that hold nodes, routed; and the paths not
    found. A file named outright is kept even when it holds no node (a
    named JSON file goes to tier 1, which says what it is not)."""
    routes: List[Route] = []
    missing: List[str] = []
    seen: Set[str] = set()

    def excluded(p: Path) -> bool:
        return any(p.match(pat) or pat in str(p) for pat in exclude)

    def add(route: Route) -> None:
        key = os.path.normcase(os.path.abspath(route.path))
        if key not in seen:
            seen.add(key)
            routes.append(route)

    for raw in paths:
        p = Path(raw)
        if p.is_dir():
            for sub in sorted(_walk(p)):
                if excluded(sub):
                    continue
                route = classify(str(sub))
                if route.engines:
                    add(route)
        elif p.is_file():
            if excluded(p):
                continue
            route = classify(str(p))
            if p.suffix == ".json" and not route.declarations:
                route.declarations = True  # named: tier 1 reports the format
            add(route)
        else:
            missing.append(raw)
    return routes, missing


def _walk(root: Path) -> Iterable[Path]:
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = sorted(d for d in dirnames if d not in _SKIP_DIRS and not d.startswith("."))
        for f in filenames:
            if f.endswith((".py", ".json")):
                yield Path(dirpath) / f


# ───────────────────────────── the engines ────────────────────────────────


def _record(engine: str, file: str, rule: str, severity: str, message: str, *, line: int = 0, col: int = 0,
            plugin: str = "", kind: Optional[str] = None, location: Optional[str] = None,
            fix: Optional[str] = None) -> Dict[str, Any]:
    return {"engine": engine, "file": file, "line": line, "col": col, "rule": rule, "severity": severity,
            "plugin": plugin, "kind": kind, "location": location if location is not None else
            (f"{file}:{line}:{col}" if line else file), "message": message, "fix": fix}


def _from_sdk(engine: str, file: str, f: Dict[str, Any]) -> Dict[str, Any]:
    """A tier-1/3 or Ruff finding as the common record."""
    loc = str(f.get("location") or "")
    m = _LOC.match(loc)
    line = col = 0
    if m and (m.group("file") == file or Path(m.group("file")).resolve() == Path(file).resolve()):
        line, col = int(m.group("line")), int(m.group("col") or 0)
    rule = str(f.get("rule", ""))
    if engine == "tier3" and rule.startswith("ruff:"):
        engine = "ruff"
    return _record(engine, file, rule, str(f.get("severity", "warning")), str(f.get("message", "")),
                   line=line, col=col, plugin=str(f.get("plugin") or ""), kind=f.get("kind") or None,
                   location=loc or file, fix=f.get("fix"))


@dataclass
class Options:
    plugin: str = ""
    ruff: bool = True
    import_files: bool = True
    mode: Optional[str] = None
    config: Optional[str] = None
    use_config: bool = True
    baseline: Optional[str] = None
    select: Optional[Set[str]] = None
    ignore: Set[str] = field(default_factory=set)
    exclude: List[str] = field(default_factory=list)


def _run_wv(files: List[str], opts: Options) -> Tuple[List[Dict[str, Any]], str]:
    from weave_lint import get_domain
    from weave_lint.cli import find_config, load_config
    from weave_lint.common import MODE_BY_NAME
    from weave_lint.engine import apply_baseline, load_baseline, run_linter
    domain = get_domain("node")
    cfg = load_config(domain, find_config(domain, opts.config)) if opts.use_config else load_config(domain, None)
    mode_name = opts.mode or cfg.mode or "relaxed"
    mode = MODE_BY_NAME[mode_name]
    diags, _n, _models = run_linter(domain, files, mode, cfg.select, set(cfg.ignore), cfg.per_rule,
                                    list(cfg.exclude))
    if opts.baseline:
        base = load_baseline(opts.baseline)
        if base is not None:
            diags = apply_baseline(diags, base)
    out = []
    for d in sorted(diags, key=lambda d: d.sort_key()):
        meta = domain.rules.get(d.code)
        out.append(_record("wv", d.path, d.code, d.severity.label, d.message, line=d.lineno, col=d.col + 1,
                           plugin=opts.plugin, kind=meta.name if meta else None))
    return out, mode_name


def _module_name(path: str) -> str:
    digest = hashlib.sha1(os.path.abspath(path).encode()).hexdigest()[:10]
    return f"weave_lint_target_{Path(path).stem}_{digest}"


def _run_tier1_json(path: str, opts: Options) -> List[Dict[str, Any]]:
    from weave.spec.declaration import lint
    try:
        doc = json.loads(Path(path).read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        return [_record("tier1", path, "WL100", "error", f"not a declaration file: {exc}")]
    if isinstance(doc, dict) and isinstance(doc.get("declarations"), list):
        doc = doc["declarations"]
    try:
        found = lint(doc, plugin=opts.plugin)
    except Exception as exc:  # noqa: BLE001 -- a format tier 1 refuses is a finding, not a crash
        return [_record("tier1", path, "WL100", "error", str(exc))]
    return [_from_sdk("tier1", path, f) for f in found]


def _run_python_sdk(path: str, opts: Options, tier1: bool) -> List[Dict[str, Any]]:
    from weave.sdk.lint import lint_source
    out: List[Dict[str, Any]] = []
    if tier1 and opts.import_files:
        from weave.sdk import declarations, load
        try:
            decls = declarations(load(path, name=_module_name(path)))
        except Exception as exc:  # noqa: BLE001 -- running user code: any failure is a finding
            out.append(_record("tier1", path, "WL527", "error",
                               f"the node file does not import: {type(exc).__name__}: {exc}",
                               plugin=opts.plugin,
                               fix="run it with python to see the traceback, or pass --no-import"))
        else:
            if decls:
                from weave.spec.declaration import lint
                out.extend(_from_sdk("tier1", path, f) for f in lint(decls, plugin=opts.plugin))
    try:
        text = Path(path).read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        return out + [_record("tier3", path, "WL520", "error", f"the file cannot be read: {exc}")]
    out.extend(_from_sdk("tier3", path, f) for f in lint_source(text, path, opts.plugin))
    return out


def lint_paths(paths: Sequence[str], opts: Optional[Options] = None) -> Dict[str, Any]:
    """Lint *paths*: ``{files, engines, missing, mode, findings}``."""
    opts = opts or Options()
    routes, missing = collect(paths, opts.exclude)
    findings: List[Dict[str, Any]] = []
    engines_run: Set[str] = set()
    wv_files = [r.path for r in routes if "wv" in r.engines]
    mode = None
    if wv_files:
        found, mode = _run_wv(wv_files, opts)
        findings += found
        engines_run.add("wv")
    for r in routes:
        if r.declarations:
            findings += _run_tier1_json(r.path, opts)
            engines_run.add("tier1")
        elif "tier3" in r.engines:
            findings += _run_python_sdk(r.path, opts, tier1="tier1" in r.engines)
            engines_run.update(e for e in r.engines if e != "wv")
    if opts.ruff:
        from weave.sdk.lint import ruff_findings
        for r in routes:
            if r.path.endswith(".py"):
                got = ruff_findings(r.path, opts.plugin)
                if got is None:
                    break  # not installed
                findings += [_from_sdk("ruff", r.path, f) for f in got]
                engines_run.add("ruff")
    findings = [f for f in findings if _selected(f["rule"], opts)]
    findings.sort(key=lambda f: (f["file"], f["line"], f["col"], f["rule"]))
    return {"files": [{"path": r.path, "engines": list(r.engines)} for r in routes],
            "engines": sorted(engines_run, key=ENGINES.index), "missing": missing, "mode": mode,
            "findings": findings}


def _selected(rule: str, opts: Options) -> bool:
    def hit(codes: Set[str]) -> bool:
        return any(rule == c or rule.startswith(c) for c in codes)
    if opts.select is not None and not hit(opts.select):
        return False
    return not hit(opts.ignore)


# ───────────────────────────── rules, output ──────────────────────────────


def rules() -> List[Dict[str, str]]:
    """Every rule of every engine: ``{id, engine, severity, text}``."""
    out: List[Dict[str, str]] = []
    try:
        import weave_rs
        sarif = json.loads(weave_rs.lint_sarif("[]"))
        for r in sarif["runs"][0]["tool"]["driver"]["rules"]:
            level = r["defaultConfiguration"]["level"]
            out.append({"id": r["id"], "engine": "tier1", "severity": "info" if level == "note" else level,
                        "text": r["shortDescription"]["text"]})
    except Exception:  # noqa: BLE001 -- without the extension, tier 1 is not listed
        pass
    from weave.sdk.lint import RULES as SDK_RULES
    out += [{"id": c, "engine": "tier3", "severity": s, "text": t} for c, s, t in SDK_RULES]
    try:
        from weave_lint import get_domain
        from weave_lint.common import Mode
        for code, meta in sorted(get_domain("node").rules.items()):
            out.append({"id": code, "engine": "wv", "severity": meta.severities[Mode.RELAXED].label,
                        "text": meta.name})
    except Exception:  # noqa: BLE001
        pass
    return out


def explain(code: str) -> Optional[str]:
    code = code.upper()
    if code.startswith("WV"):
        from weave_lint import get_domain
        domain = get_domain("node")
        meta = domain.rules.get(code)
        if meta is None:
            return None
        doc = domain.rule_docs.get(code, "")
        return f"{code} ({meta.name}, §{meta.section})\n\n{doc}".rstrip()
    for r in rules():
        if r["id"] == code:
            return f"{code} [{r['engine']}, {r['severity']}]: {r['text']}"
    return None


_LEVEL = {"error": "error", "warning": "warning", "info": "note"}


def to_sarif(result: Dict[str, Any], base: Optional[str] = None) -> Dict[str, Any]:
    """The findings as one SARIF 2.1.0 run, rules from every engine."""
    known = {r["id"]: r for r in rules()}
    used = sorted({f["rule"] for f in result["findings"]})
    rule_list = []
    for rid in used:
        r = known.get(rid)
        entry: Dict[str, Any] = {"id": rid}
        if r:
            entry["shortDescription"] = {"text": r["text"]}
            entry["defaultConfiguration"] = {"level": _LEVEL.get(r["severity"], "warning")}
            entry["properties"] = {"engine": r["engine"]}
        rule_list.append(entry)
    root = Path(base or os.getcwd()).resolve()
    results = []
    for f in result["findings"]:
        p = Path(f["file"]).resolve()
        try:
            uri = p.relative_to(root).as_posix()
        except ValueError:
            uri = p.as_uri()
        physical: Dict[str, Any] = {"artifactLocation": {"uri": uri}}
        if f["line"]:
            physical["region"] = {"startLine": f["line"], **({"startColumn": f["col"]} if f["col"] else {})}
        location: Dict[str, Any] = {"physicalLocation": physical}
        if f["engine"] == "tier1" and f["location"] != f["file"]:
            location["logicalLocations"] = [{"fullyQualifiedName":
                                             f"{f['plugin']}/{f['kind'] or ''}/{f['location']}",
                                             "kind": "member"}]
        message = f["message"] + (f" (fix: {f['fix']})" if f.get("fix") else "")
        results.append({"ruleId": f["rule"], "level": _LEVEL.get(f["severity"], "warning"),
                        "message": {"text": message}, "locations": [location],
                        "properties": {"engine": f["engine"]}})
    return {"version": "2.1.0", "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
            "runs": [{"tool": {"driver": {"name": "weave-lint", "informationUri":
                                          "https://github.com/opticsWolf/Weave", "rules": rule_list}},
                      "originalUriBaseIds": {"SRCROOT": {"uri": root.as_uri() + "/"}},
                      "results": results}]}


def exit_status(findings: Sequence[Dict[str, Any]]) -> int:
    severities = {f["severity"] for f in findings}
    return 2 if "error" in severities else 1 if "warning" in severities else 0


def _codes(text: Optional[str]) -> Optional[Set[str]]:
    if text is None:
        return None
    return {c.strip().upper() for c in text.split(",") if c.strip()}


def main(argv: Optional[Sequence[str]] = None, prog: str = "weave lint") -> int:
    os.environ.setdefault("WEAVE_HEADLESS", "1")
    os.environ.setdefault("WEAVE_SDK_WORKER", "1")
    parser = argparse.ArgumentParser(prog=prog, description=(
        "Lint Weave nodes: Qt node classes with the WV rules, declarations with tier 1, "
        "NodeDef and @node code with tier 3, and Ruff once per file."))
    parser.add_argument("paths", nargs="*", help="files or folders")
    out = parser.add_mutually_exclusive_group()
    out.add_argument("--json", action="store_true", help="the findings as JSON")
    out.add_argument("--sarif", action="store_true", help="the findings as SARIF 2.1.0")
    parser.add_argument("-o", "--output", metavar="FILE", help="write the report here, not to stdout")
    parser.add_argument("--plugin", default="", help="the plugin set the files belong to")
    parser.add_argument("--no-ruff", action="store_true")
    parser.add_argument("--no-import", action="store_true",
                        help="do not import Python files (no tier 1 for them; tier 3 still runs)")
    parser.add_argument("--mode", choices=["strict", "relaxed", "loose"], help="the WV rules' mode")
    parser.add_argument("--config", metavar="FILE", help="the WV config (default: weavelint.toml, pyproject.toml)")
    parser.add_argument("--no-config", action="store_true")
    parser.add_argument("--baseline", metavar="FILE", help="a WV baseline whose findings are not reported")
    parser.add_argument("--select", metavar="CODES", help="only these rules (codes or prefixes, comma-separated)")
    parser.add_argument("--ignore", metavar="CODES", default="", help="not these rules")
    parser.add_argument("--exclude", metavar="GLOBS", default="", help="paths to skip, comma-separated")
    parser.add_argument("--fix", action="store_true", help="apply the WV auto-fixes to Qt node files")
    parser.add_argument("--diff", action="store_true", help="with --fix: show the fixes, change nothing")
    parser.add_argument("--list-rules", action="store_true", help="every rule of every engine")
    parser.add_argument("--explain", metavar="CODE", help="what a rule checks and why")
    args = parser.parse_args(argv)

    if args.list_rules:
        for r in rules():
            print(f"{r['id']:<10} {r['engine']:<6} {r['severity']:<8} {r['text']}")
        return 0
    if args.explain:
        text = explain(args.explain)
        if text is None:
            print(f"{prog}: no rule {args.explain}", file=sys.stderr)
            return 2
        print(text)
        return 0
    if not args.paths:
        parser.error("name at least one file or folder")
    opts = Options(plugin=args.plugin, ruff=not args.no_ruff, import_files=not args.no_import,
                   mode=args.mode, config=args.config, use_config=not args.no_config, baseline=args.baseline,
                   select=_codes(args.select), ignore=_codes(args.ignore) or set(),
                   exclude=[g.strip() for g in args.exclude.split(",") if g.strip()])
    if args.fix:
        routes, _ = collect(args.paths, opts.exclude)
        qt = [r.path for r in routes if "wv" in r.engines]
        if qt:
            from weave_lint import get_domain
            from weave_lint.cli import run_fixers
            n = run_fixers(get_domain("node"), qt, opts.exclude, use_color=False, diff_only=args.diff)
            print(f"{prog}: {n} fix(es) {'shown' if args.diff else 'applied'}", file=sys.stderr)
        if args.diff:
            return 0
    result = lint_paths(args.paths, opts)
    for m in result["missing"]:
        print(f"{prog}: path not found: {m}", file=sys.stderr)
    if args.sarif:
        text = json.dumps(to_sarif(result), indent=2)
    elif args.json:
        text = json.dumps(result, indent=2)
    else:
        lines = []
        for f in result["findings"]:
            kind = f" [{f['kind']}]" if f.get("kind") and f["engine"] != "wv" else ""
            if f["line"]:
                where = f"{f['file']}:{f['line']}:{f['col']}"
            elif f["location"] != f["file"]:
                where = f"{f['file']}: {f['location']}"
            else:
                where = f["file"]
            lines.append(f"{where}: {f['severity']} {f['rule']}{kind}: {f['message']}")
        counts = {s: sum(1 for f in result["findings"] if f["severity"] == s) for s in ("error", "warning", "info")}
        lines.append(f"{len(result['files'])} file(s), engines: {', '.join(result['engines']) or 'none'}; "
                     f"{counts['error']} error(s), {counts['warning']} warning(s), {counts['info']} info")
        text = "\n".join(lines)
    if args.output:
        Path(args.output).write_text(text + "\n", encoding="utf-8")
    else:
        print(text)
    status = exit_status(result["findings"])
    return 2 if result["missing"] and status < 2 else status


if __name__ == "__main__":
    try:
        sys.exit(main(prog="python -m weave.lint"))
    except BrokenPipeError:
        sys.exit(0)
