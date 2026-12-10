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

:func:`lint_source` finds the code, then asks one helper per rule group
about each node of it: :func:`_compute_qt_findings` (:data:`_QT_ROOTS`
imports and names), :func:`_state_findings` (module-level state) and
:func:`_call_findings` (randomness, the clock, ``print``) for compute
code, :func:`_blocking_findings` for a main-thread hook. Each answers
with findings in source order, so the record is what one pass over the
tree would have written. What they all read of the module -- its path,
its plugin, its imports and its module-level names -- is one
:class:`_LintCtx`, so a group takes the node it is asked about and what
is local to that node beside it.
"""
from __future__ import annotations

import ast
import json
import os
import shutil
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Set, Tuple, Union

__all__ = ["RULES", "is_qt_import", "lint_source", "lint_file", "ruff_findings", "main"]

#: One findings record, as the other tiers write it.
Finding = Dict[str, Any]

#: A rule group's findings, in source order.
Findings = List[Finding]

#: *kind* and the function its rule group reads: a compute, or a hook.
Target = Tuple[str, ast.AST]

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


@dataclass(frozen=True)
class _LintCtx:
    """What every rule group of one module reads, in one record: the file
    *path*, the *plugin* it belongs to, the module's import *aliases*
    (``np`` -> ``numpy``) and its module-level *names* (what WL523's writes
    are checked against). A group takes what is left -- the node, its kind
    and its locals -- beside it."""

    path: str
    plugin: str
    aliases: Dict[str, str]
    module_level: Set[str]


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


def _syntax_finding(exc: SyntaxError, path: str, plugin: str) -> Finding:
    """WL520: the file does not parse, at the place it stopped."""
    return {"rule": "WL520", "severity": "error", "plugin": plugin, "kind": None,
            "location": f"{path}:{exc.lineno or 0}:{exc.offset or 0}", "message": f"syntax error: {exc.msg}",
            "fix": None}


def _import_targets(node: ast.AST) -> List[str]:
    """The dotted modules one ``import`` statement in compute code names."""
    if isinstance(node, ast.Import):
        return [a.name for a in node.names]
    if isinstance(node, ast.ImportFrom):
        return [node.module or ""]
    return []


def _top_level_import_targets(stmt: ast.AST) -> List[str]:
    """The dotted modules a module-level ``import`` statement names: a
    relative import names none of them."""
    if isinstance(stmt, ast.ImportFrom):
        return [stmt.module] if stmt.module and stmt.level == 0 else []
    return _import_targets(stmt)


def _write_root(target: ast.AST) -> Optional[ast.Name]:
    """The name a subscript or attribute assignment *target* roots at."""
    if not isinstance(target, (ast.Subscript, ast.Attribute)):
        return None
    base: ast.AST = target
    while isinstance(base, (ast.Subscript, ast.Attribute)):
        base = base.value
    return base if isinstance(base, ast.Name) else None


def _module_write_name(target: ast.AST, module_level: Set[str], local: Set[str]) -> Optional[str]:
    """The module-level name *target* writes, if it writes one the function
    does not shadow."""
    root = _write_root(target)
    if root is None or root.id in local or root.id not in module_level:
        return None
    return root.id


def _is_module_mutation(node: ast.AST, module_level: Set[str], local: Set[str]) -> bool:
    """Whether *node* calls a mutator (``append``, ``update`` ...) on a
    module-level list, dict or set the function does not shadow."""
    if not isinstance(node, ast.Call) or not isinstance(node.func, ast.Attribute):
        return False
    func = node.func
    if func.attr not in _MUTATORS or not isinstance(func.value, ast.Name):
        return False
    return func.value.id in module_level and func.value.id not in local


def _class_targets(cls: ast.ClassDef) -> Tuple[List[Target], List[Target]]:
    """The compute methods and main-thread hooks of one node class."""
    handlers = _action_handlers(cls) | {"on_finished", "cleanup"}
    computes: List[Target] = []
    hooks: List[Target] = []
    for item in cls.body:
        if not isinstance(item, (ast.FunctionDef, ast.AsyncFunctionDef)):
            continue
        if item.name == "compute":
            computes.append((cls.name, item))
        elif item.name in handlers:
            hooks.append((cls.name, item))
    return computes, hooks


def _targets(tree: ast.Module) -> Tuple[List[Target], List[Target]]:
    """Where the compute code and the main-thread hooks are."""
    computes: List[Target] = []
    hooks: List[Target] = []
    for stmt in tree.body:
        if isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef)):
            if any(map(_is_node_decorator, stmt.decorator_list)):
                computes.append((stmt.name, stmt))
        elif isinstance(stmt, ast.ClassDef):
            class_computes, class_hooks = _class_targets(stmt)
            computes.extend(class_computes)
            hooks.extend(class_hooks)
    return computes, hooks


def _module_qt_findings(tree: ast.Module, ctx: _LintCtx) -> Findings:
    """WL522: Qt at the top of a node module."""
    found: Findings = []
    for stmt in tree.body:
        for m in _top_level_import_targets(stmt):
            if is_qt_import(m):
                found.append(_finding("WL522", "warning", ctx.plugin, None, ctx.path, stmt,
                                      f"the module imports {m}: it cannot run in a worker or headless",
                                      "import Qt inside the widget code that needs it, not in the node module"))
    return found


def _compute_qt_findings(node: ast.AST, kind: str, ctx: _LintCtx, local: Set[str]) -> Findings:
    """WL521: one node of compute code that reaches Qt."""
    if isinstance(node, (ast.Import, ast.ImportFrom)):
        found: Findings = []
        for m in _import_targets(node):
            if is_qt_import(m):
                found.append(_finding("WL521", "error", ctx.plugin, kind, ctx.path, node,
                                      f"compute imports {m}; compute runs where there is no Qt",
                                      "return data; let the widget draw it"))
        return found
    if not isinstance(node, ast.Name) or not isinstance(node.ctx, ast.Load) or node.id in local:
        return []
    full = _resolve(node.id, ctx.aliases)
    if (node.id in _QT_NAMES and node.id in ctx.aliases) or (node.id in ctx.aliases and is_qt_import(full)):
        return [_finding("WL521", "error", ctx.plugin, kind, ctx.path, node,
                         f"compute uses {full}; compute runs where there is no Qt",
                         "return data; let the widget draw it")]
    return []


def _assign_findings(node: Union[ast.Assign, ast.AugAssign], kind: str, ctx: _LintCtx,
                     local: Set[str]) -> Findings:
    """WL523: each module-level name one assignment writes."""
    targets = node.targets if isinstance(node, ast.Assign) else [node.target]
    found: Findings = []
    for target in targets:
        written = _module_write_name(target, ctx.module_level, local)
        if written is not None:
            found.append(_finding("WL523", "warning", ctx.plugin, kind, ctx.path, node,
                                  f"compute writes module-level {written}",
                                  "keep state on the node (get_state/set_state)"))
    return found


def _state_findings(node: ast.AST, kind: str, ctx: _LintCtx, local: Set[str]) -> Findings:
    """WL523: one node of compute code that writes module-level state."""
    if isinstance(node, (ast.Global, ast.Nonlocal)):
        return [_finding("WL523", "warning", ctx.plugin, kind, ctx.path, node,
                         f"compute declares {', '.join(node.names)} {type(node).__name__.lower()}: "
                         f"state every node and every worker sees differently",
                         "keep state on the node (get_state/set_state) or pass it as an input")]
    if isinstance(node, (ast.Assign, ast.AugAssign)):
        return _assign_findings(node, kind, ctx, local)
    if _is_module_mutation(node, ctx.module_level, local):
        func = node.func
        return [_finding("WL523", "warning", ctx.plugin, kind, ctx.path, node,
                         f"compute changes module-level {func.value.id} ({func.attr})",
                         "keep state on the node (get_state/set_state)")]
    return []


def _call_findings(node: ast.AST, kind: str, ctx: _LintCtx) -> Findings:
    """WL525 and WL526: one call in compute code that is randomness, the
    clock or ``print``."""
    if not isinstance(node, ast.Call):
        return []
    name = _dotted(node.func)
    if not name:
        return []
    full = _resolve(name, ctx.aliases)
    mod, _, fn_name = full.rpartition(".")
    if (mod, fn_name) in _RANDOM:
        return [_finding("WL525", "warning", ctx.plugin, kind, ctx.path, node,
                         f"compute calls {full}(): two runs give different outputs",
                         "take a seed as a control (numpy.random.default_rng(seed))")]
    if full == "print":
        return [_finding("WL526", "info", ctx.plugin, kind, ctx.path, node,
                         "print in compute goes to the log",
                         "ctx.display(name, value) shows it on the node")]
    return []


def _blocking_findings(node: ast.AST, kind: str, ctx: _LintCtx, hook: str) -> Findings:
    """WL524: one call in a main-thread hook that blocks the canvas."""
    if not isinstance(node, ast.Call):
        return []
    name = _dotted(node.func)
    if not name:
        return []
    full = _resolve(name, ctx.aliases)
    mod, _, fn_name = full.rpartition(".")
    if (mod, fn_name) not in _BLOCKING and full != "input":
        return []
    return [_finding("WL524", "warning", ctx.plugin, kind, ctx.path, node,
                     f"{hook} runs on the GUI thread and calls {full}()",
                     "do it in compute (a worker thread), or start it and return")]


def _compute_findings(kind: str, fn: ast.AST, ctx: _LintCtx) -> Findings:
    """Every Weave rule for the compute *fn*, in source order."""
    local = _local_names(fn)
    found: Findings = []
    for node in ast.walk(fn):
        found.extend(_compute_qt_findings(node, kind, ctx, local))
        found.extend(_state_findings(node, kind, ctx, local))
        found.extend(_call_findings(node, kind, ctx))
    return found


def _hook_findings(kind: str, fn: ast.AST, ctx: _LintCtx) -> Findings:
    """Every Weave rule for the main-thread hook *fn*, in source order."""
    hook = getattr(fn, "name", "hook")
    found: Findings = []
    for node in ast.walk(fn):
        found.extend(_blocking_findings(node, kind, ctx, hook))
    return found


def lint_source(source: str, path: str = "<source>", plugin: str = "") -> List[Dict[str, Any]]:
    """Tier-3 findings for the Python *source* of a node module."""
    try:
        tree = ast.parse(source, filename=path)
    except SyntaxError as exc:
        return [_syntax_finding(exc, path, plugin)]
    imports = _Imports()
    imports.visit(tree)
    ctx = _LintCtx(path=path, plugin=plugin, aliases=imports.aliases,
                   module_level=_module_names(tree))
    computes, hooks = _targets(tree)
    found: Findings = []
    # WL522: a node module that imports Qt cannot run in a worker or headless.
    if computes or hooks:
        found.extend(_module_qt_findings(tree, ctx))
    for kind, fn in computes:
        found.extend(_compute_findings(kind, fn, ctx))
    for kind, fn in hooks:
        found.extend(_hook_findings(kind, fn, ctx))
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
