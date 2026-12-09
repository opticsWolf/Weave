# -*- coding: utf-8 -*-
"""
Weave: a modular framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Code lint for Python nodes: weave-lint tier 3 (manifest P5).

Tier 1 checks a node's declaration and tier 2 runs its build; this tier
reads its source. Ruff has no plugin interface (its rules are compiled
in), so the Weave rules are checks of their own over Python's AST, and
Ruff runs beside them through an adapter when it is installed. Both write
the findings record the other tiers write: ``{rule, severity, plugin,
kind, location, message, fix}``, ``location`` as ``file:line:col``.

Weave's rules (:data:`RULES`) look at *compute code* -- a function made a
node with ``@node``, and every ``compute`` method -- and at *main-thread
hooks* -- ``on_finished``, ``cleanup`` and the methods an ``Action``
names with ``on_click``:

* WL520 -- the file does not parse;
* WL521 -- Qt in compute code: it runs on a worker thread, in a worker
  process or headless, where there is no Qt;
* WL522 -- the module imports Qt at its top: it cannot be served by a
  worker (``weave_node.worker``) or loaded headless;
* WL523 -- hidden global state: compute code that writes a module-level
  name (``global``, or mutating a module-level list, dict or set), which
  two nodes, two workers or a reload see differently;
* WL524 -- a blocking call in a main-thread hook (``time.sleep``, network,
  ``subprocess``, ``input``): the canvas freezes while it runs;
* WL525 -- unseeded randomness or the clock in compute code: two runs
  differ, which the conformance lint (WL204) reports too;
* WL526 -- ``print`` in compute code: it goes to the log; ``ctx.display``
  shows it on the node.

Ruff's findings are ``ruff:<code>``: syntax errors and undefined names
(``E9``, ``F82``) are errors, the rest of ``F`` and ``B`` warnings.
"""
from __future__ import annotations

import ast
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Set, Tuple, Union

__all__ = ["RULES", "is_qt_import", "lint_source", "lint_file", "ruff_findings", "main"]

#: ``(rule, severity, summary)``.
RULES: Tuple[Tuple[str, str, str], ...] = (
    ("WL520", "error", "the file does not parse"),
    ("WL521", "error", "Qt in compute code"),
    ("WL522", "warning", "the module imports Qt at its top"),
    ("WL523", "warning", "compute code writes module-level state"),
    ("WL524", "warning", "a blocking call in a main-thread hook"),
    ("WL525", "warning", "unseeded randomness or the clock in compute code"),
    ("WL526", "info", "print in compute code"),
    ("WL527", "error", "the node file does not import (weave lint, tier 1)"),
)

#: The package this linter ships in: the submodules named below are its
#: Qt-only ones.
_PACKAGE = __name__.split(".")[0]

#: Module-name roots that mean a Qt binding.  Matched by prefix plus a
#: version, so every binding and version is covered without listing them,
#: and this module carries no import of what it checks for.
_QT_ROOTS = ("PySide", "PyQt", "shiboken", "qtpy")

#: Submodules of this package that need Qt: the canvas and widget layers,
#: which a worker process and a headless run do not have.
_QT_SUBMODULES = ("canvas", "widgetcore", "node", "widgets")
_QT_NAMES = {"QWidget", "QApplication", "QObject", "QTimer", "QThread", "QPainter", "QImage", "QPixmap",
             "QColor", "QThreadPool", "Signal", "Slot"}
_BLOCKING = {("time", "sleep"), ("subprocess", "run"), ("subprocess", "call"), ("subprocess", "check_call"),
             ("subprocess", "check_output"), ("socket", "create_connection"), ("urllib.request", "urlopen"),
             ("requests", "get"), ("requests", "post"), ("requests", "put"), ("requests", "delete"),
             ("requests", "request"), ("httpx", "get"), ("httpx", "post"), ("os", "system")}
_RANDOM = {("random", f) for f in ("random", "randint", "randrange", "choice", "choices", "shuffle", "sample",
                                    "uniform", "gauss", "normalvariate")}
_RANDOM |= {("numpy.random", f) for f in ("rand", "randn", "randint", "random", "choice", "shuffle", "normal",
                                           "uniform", "permutation", "random_sample")}
_RANDOM |= {("uuid", "uuid4"), ("time", "time"), ("time", "perf_counter"), ("datetime.datetime", "now"),
            ("os", "urandom"), ("secrets", "token_hex")}
_MUTATORS = {"append", "extend", "insert", "pop", "remove", "clear", "update", "setdefault", "add", "discard",
             "popitem", "sort", "reverse"}


def _finding(rule: str, severity: str, plugin: str, kind: Optional[str], path: str, node: ast.AST,
             message: str, fix: Optional[str] = None) -> Dict[str, Any]:
    return {"rule": rule, "severity": severity, "plugin": plugin, "kind": kind,
            "location": f"{path}:{getattr(node, 'lineno', 0)}:{getattr(node, 'col_offset', 0) + 1}",
            "message": message, "fix": fix}


def is_qt_import(module: str) -> bool:
    """Whether *module* (a dotted import name) is Qt, or a Qt-only part of
    this package: what a node file cannot import and still run in a worker
    or headless."""
    root = module.partition(".")[0]
    for prefix in _QT_ROOTS:
        version = root[len(prefix):] if root.startswith(prefix) else None
        if version is not None and (version == "" or version.isdigit()):
            return True
    for sub in _QT_SUBMODULES:
        full = f"{_PACKAGE}.{sub}"
        if module == full or module.startswith(full + "."):
            return True
    return False


class _Imports(ast.NodeVisitor):
    """Names bound to modules (``np`` -> ``numpy``) and module-level names."""

    def __init__(self) -> None:
        self.aliases: Dict[str, str] = {}

    def visit_Import(self, node: ast.Import) -> None:
        for a in node.names:
            self.aliases[a.asname or a.name.split(".")[0]] = a.name if a.asname else a.name.split(".")[0]

    def visit_ImportFrom(self, node: ast.ImportFrom) -> None:
        if node.module and node.level == 0:
            for a in node.names:
                self.aliases[a.asname or a.name] = f"{node.module}.{a.name}"


def _dotted(node: ast.AST) -> Optional[str]:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        base = _dotted(node.value)
        return f"{base}.{node.attr}" if base else None
    return None


def _resolve(name: str, aliases: Dict[str, str]) -> str:
    head, _, rest = name.partition(".")
    full = aliases.get(head, head)
    return f"{full}.{rest}" if rest else full


def _is_node_decorator(d: ast.AST) -> bool:
    target = d.func if isinstance(d, ast.Call) else d
    name = _dotted(target) or ""
    return name == "node" or name.endswith(".node")


def _module_names(tree: ast.Module) -> Set[str]:
    """Names assigned at module level (not functions, classes or imports)."""
    out: Set[str] = set()
    for stmt in tree.body:
        targets: List[ast.AST] = []
        if isinstance(stmt, ast.Assign):
            targets = list(stmt.targets)
        elif isinstance(stmt, (ast.AnnAssign, ast.AugAssign)):
            targets = [stmt.target]
        for t in targets:
            for n in ast.walk(t):
                if isinstance(n, ast.Name):
                    out.add(n.id)
    return out


def _local_names(fn: ast.AST) -> Set[str]:
    out: Set[str] = set()
    args = getattr(fn, "args", None)
    if args is not None:
        for a in args.posonlyargs + args.args + args.kwonlyargs:
            out.add(a.arg)
        for a in (args.vararg, args.kwarg):
            if a is not None:
                out.add(a.arg)
    for n in ast.walk(fn):
        if isinstance(n, ast.Name) and isinstance(n.ctx, ast.Store):
            out.add(n.id)
    return out


def _action_handlers(cls: ast.ClassDef) -> Set[str]:
    out: Set[str] = set()
    for n in ast.walk(cls):
        if isinstance(n, ast.Call) and (_dotted(n.func) or "").split(".")[-1] == "Action":
            for kw in n.keywords:
                if kw.arg == "on_click" and isinstance(kw.value, ast.Constant) and isinstance(kw.value.value, str):
                    out.add(kw.value.value)
    return out


def lint_source(source: str, path: str = "<source>", plugin: str = "") -> List[Dict[str, Any]]:
    """Tier-3 findings for the Python *source* of a node module."""
    try:
        tree = ast.parse(source, filename=path)
    except SyntaxError as exc:
        return [{"rule": "WL520", "severity": "error", "plugin": plugin, "kind": None,
                 "location": f"{path}:{exc.lineno or 0}:{exc.offset or 0}", "message": f"syntax error: {exc.msg}",
                 "fix": None}]
    imports = _Imports()
    imports.visit(tree)
    aliases = imports.aliases
    module_level = _module_names(tree)
    found: List[Dict[str, Any]] = []

    # Where the compute code and the main-thread hooks are.
    computes: List[Tuple[str, ast.AST]] = []
    hooks: List[Tuple[str, ast.AST]] = []
    for stmt in tree.body:
        if isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef)) and any(map(_is_node_decorator, stmt.decorator_list)):
            computes.append((stmt.name, stmt))
        elif isinstance(stmt, ast.ClassDef):
            handlers = _action_handlers(stmt) | {"on_finished", "cleanup"}
            for item in stmt.body:
                if isinstance(item, (ast.FunctionDef, ast.AsyncFunctionDef)):
                    if item.name == "compute":
                        computes.append((stmt.name, item))
                    elif item.name in handlers:
                        hooks.append((stmt.name, item))
    has_nodes = bool(computes or hooks)

    # WL522: Qt at the top of a node module.
    if has_nodes:
        for stmt in tree.body:
            mods: List[str] = []
            if isinstance(stmt, ast.Import):
                mods = [a.name for a in stmt.names]
            elif isinstance(stmt, ast.ImportFrom) and stmt.module and stmt.level == 0:
                mods = [stmt.module]
            for m in mods:
                if is_qt_import(m):
                    found.append(_finding("WL522", "warning", plugin, None, path, stmt,
                                          f"the module imports {m}: it cannot run in a worker or headless",
                                          "import Qt inside the widget code that needs it, not in the node module"))

    for kind, fn in computes:
        local = _local_names(fn)
        for n in ast.walk(fn):
            # WL521: Qt in compute.
            if isinstance(n, (ast.Import, ast.ImportFrom)):
                mods = [a.name for a in n.names] if isinstance(n, ast.Import) else [n.module or ""]
                for m in mods:
                    if is_qt_import(m):
                        found.append(_finding("WL521", "error", plugin, kind, path, n,
                                              f"compute imports {m}; compute runs where there is no Qt",
                                              "return data; let the widget draw it"))
            elif isinstance(n, ast.Name) and isinstance(n.ctx, ast.Load) and n.id not in local:
                full = _resolve(n.id, aliases)
                if (n.id in _QT_NAMES and n.id in aliases) or (n.id in aliases and is_qt_import(full)):
                    found.append(_finding("WL521", "error", plugin, kind, path, n,
                                          f"compute uses {full}; compute runs where there is no Qt",
                                          "return data; let the widget draw it"))
            # WL523: hidden global state.
            if isinstance(n, (ast.Global, ast.Nonlocal)):
                found.append(_finding("WL523", "warning", plugin, kind, path, n,
                                      f"compute declares {', '.join(n.names)} {type(n).__name__.lower()}: "
                                      f"state every node and every worker sees differently",
                                      "keep state on the node (get_state/set_state) or pass it as an input"))
            elif isinstance(n, (ast.Assign, ast.AugAssign)):
                for t in (n.targets if isinstance(n, ast.Assign) else [n.target]):
                    if isinstance(t, (ast.Subscript, ast.Attribute)):
                        base = t.value
                        while isinstance(base, (ast.Subscript, ast.Attribute)):
                            base = base.value
                        if isinstance(base, ast.Name) and base.id in module_level and base.id not in local:
                            found.append(_finding("WL523", "warning", plugin, kind, path, n,
                                                  f"compute writes module-level {base.id}",
                                                  "keep state on the node (get_state/set_state)"))
            elif (isinstance(n, ast.Call) and isinstance(n.func, ast.Attribute) and n.func.attr in _MUTATORS
                  and isinstance(n.func.value, ast.Name) and n.func.value.id in module_level
                  and n.func.value.id not in local):
                found.append(_finding("WL523", "warning", plugin, kind, path, n,
                                      f"compute changes module-level {n.func.value.id} ({n.func.attr})",
                                      "keep state on the node (get_state/set_state)"))
            # WL525 and WL526.
            if isinstance(n, ast.Call):
                name = _dotted(n.func)
                if name:
                    full = _resolve(name, aliases)
                    mod, _, fn_name = full.rpartition(".")
                    if (mod, fn_name) in _RANDOM:
                        found.append(_finding("WL525", "warning", plugin, kind, path, n,
                                              f"compute calls {full}(): two runs give different outputs",
                                              "take a seed as a control (numpy.random.default_rng(seed))"))
                    elif full == "print":
                        found.append(_finding("WL526", "info", plugin, kind, path, n,
                                              "print in compute goes to the log",
                                              "ctx.display(name, value) shows it on the node"))

    for kind, fn in hooks:
        for n in ast.walk(fn):
            if isinstance(n, ast.Call):
                name = _dotted(n.func)
                if not name:
                    continue
                full = _resolve(name, aliases)
                mod, _, fn_name = full.rpartition(".")
                if (mod, fn_name) in _BLOCKING or full == "input":
                    found.append(_finding("WL524", "warning", plugin, kind, path, n,
                                          f"{getattr(fn, 'name', 'hook')} runs on the GUI thread and calls {full}()",
                                          "do it in compute (a worker thread), or start it and return"))
    return found


def _ruff() -> Optional[List[str]]:
    exe = shutil.which("ruff")
    if exe:
        return [exe]
    try:
        import ruff  # noqa: F401
        return [sys.executable, "-m", "ruff"]
    except ImportError:
        return None


def ruff_findings(path: Union[str, os.PathLike], plugin: str = "") -> Optional[List[Dict[str, Any]]]:
    """Ruff's findings for *path* as Weave findings, or ``None`` without Ruff."""
    cmd = _ruff()
    if cmd is None:
        return None
    out = subprocess.run(cmd + ["check", "--output-format", "json", "--no-cache", "--isolated",
                                "--select", "E9,F,B", "--target-version", "py310", "--exit-zero", str(path)],
                         capture_output=True, text=True, timeout=120)
    try:
        items = json.loads(out.stdout or "[]")
    except json.JSONDecodeError:
        return [{"rule": "ruff", "severity": "warning", "plugin": plugin, "kind": None, "location": str(path),
                 "message": f"ruff did not run: {out.stderr.strip()[:300]}", "fix": None}]
    found = []
    for it in items:
        code = it.get("code") or "E999"
        severity = "error" if code.startswith("E9") or code.startswith("F82") else "warning"
        loc = it.get("location") or {}
        fix = (it.get("fix") or {}).get("message")
        found.append({"rule": f"ruff:{code}", "severity": severity, "plugin": plugin, "kind": None,
                      "location": f"{it.get('filename', path)}:{loc.get('row', 0)}:{loc.get('column', 0)}",
                      "message": it.get("message", ""), "fix": fix})
    return found


def lint_file(path: Union[str, os.PathLike], plugin: str = "", ruff: bool = True) -> List[Dict[str, Any]]:
    """Tier 3 for one file: Weave's rules, then Ruff's (when installed)."""
    path = Path(path)
    found = lint_source(path.read_text(encoding="utf-8"), str(path), plugin)
    if ruff:
        found.extend(ruff_findings(path, plugin) or [])
    return found


def main(argv: Optional[Sequence[str]] = None) -> int:
    """``python -m weave_node.lint FILE...``: findings as lines (``--json``:
    as JSON). Exit 0 clean or info only, 1 warnings, 2 errors."""
    import argparse
    parser = argparse.ArgumentParser(prog="python -m weave_node.lint")
    parser.add_argument("files", nargs="+")
    parser.add_argument("--json", action="store_true")
    parser.add_argument("--no-ruff", action="store_true")
    parser.add_argument("--plugin", default="")
    args = parser.parse_args(argv)
    found: List[Dict[str, Any]] = []
    for f in args.files:
        found.extend(lint_file(f, args.plugin, ruff=not args.no_ruff))
    if args.json:
        print(json.dumps({"tier": 3, "findings": found}, indent=2))
    else:
        for f in found:
            print(f"{f['location']}: {f['severity']} {f['rule']}: {f['message']}")
    severities = {f["severity"] for f in found}
    return 2 if "error" in severities else 1 if "warning" in severities else 0


if __name__ == "__main__":
    print("python -m weave_node.lint: an alias of `weave lint` for one release; use `weave lint` (python -m weave.lint)", file=sys.stderr)
    raise SystemExit(main())
