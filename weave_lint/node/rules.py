#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

weave_lint.rules — rule registry and rule implementations.

Every rule is a small function decorated with @rule(...) taking a FileModel
and a Reporter. Adding a rule means writing one function; no other module
in the package needs to change.

Rule codes (numeric WVxxx) group by category:
  WV1xx structure/construction   WV2xx ports/roles      WV3xx threading/compute
  WV4xx write pathways           WV5xx lifecycle/state  WV6xx widgets/mirror
  WV7xx dynamic structure        WV8xx style/hygiene
"""
from __future__ import annotations

import ast
import re
from dataclasses import dataclass
from contextvars import ContextVar
from typing import Callable, Iterable, Optional

from . import state_signature
from .. import layout
from .model import (
    # constants
    NODE_BASES,
    REQUIRED_CLASSVARS,
    STRICT_DATATYPES,
    EXAMPLE_EXTRA_DATATYPES,
    ARTIFACT_RE,
    # severity / mode + their shorthand
    Severity,
    Mode,
    E,
    W,
    IN,
    X,
    # diagnostic + semantic dataclasses
    Diagnostic,
    MethodInfo,
    RegisteredPort,
    ClassInfo,
    FileModel,
    # ast helpers
    dotted_name,
    str_const,
    keyword_map,
    last_segment,
    is_truthy_const,
)


@dataclass
class RuleMeta:
    code: str
    name: str
    section: str
    severities: dict[Mode, Severity]
    func: Callable
    heuristic: bool = False


RULES: dict[str, RuleMeta] = {}

#: Rules about code a declarative node (weave.spec.NodeDef) does not
#: contain because the canvas host writes it once for every such node:
#: the base-class choice, the __init__ construction recipe, signal
#: wiring, the on_evaluate_finished / cleanup / restore discipline, and
#: imperative visibility.  ``nodes()`` hides spec classes from these.
SPEC_EXEMPT = frozenset({
    "WV102",                                   # base is NodeDef by design
    "WV111", "WV112", "WV113", "WV114", "WV115", "WV116", "WV117", "WV120",
    "WV501", "WV502", "WV503", "WV504", "WV505", "WV506", "WV507", "WV508",
    "WV512", "WV513", "WV514",
})

_CURRENT_RULE: ContextVar[Optional[str]] = ContextVar("weave_lint_rule", default=None)


class Reporter:
    """Passed to a rule; emit() stamps the rule's code + resolved severity."""

    def __init__(self, fm: FileModel, code: str, severity: Severity,
                 sink: list[Diagnostic]):
        self.fm = fm
        self.code = code
        self.severity = severity
        self.sink = sink
        self._seen: set[tuple[int, int, str]] = set()

    def emit(self, lineno: int, col: int, message: str) -> None:
        key = (lineno, col, message)
        if key in self._seen:
            return
        self._seen.add(key)
        self.sink.append(Diagnostic(self.fm.path, lineno, col, self.code,
                                    self.severity, message))


def rule(code: str, name: str, section: str,
         strict: Severity, relaxed: Severity, loose: Severity,
         heuristic: bool = False):
    def deco(fn: Callable) -> Callable:
        def run(fm, r, _fn=fn, _code=code):
            token = _CURRENT_RULE.set(_code)
            try:
                return _fn(fm, r)
            finally:
                _CURRENT_RULE.reset(token)
        run.__name__ = fn.__name__
        run.__doc__ = fn.__doc__
        RULES[code] = RuleMeta(code, name, section,
                               {Mode.STRICT: strict, Mode.RELAXED: relaxed,
                                Mode.LOOSE: loose},
                               run, heuristic)
        return fn
    return deco


def nodes(fm: FileModel) -> Iterable[ClassInfo]:
    skip_spec = _CURRENT_RULE.get() in SPEC_EXEMPT
    return (c for c in fm.classes
            if c.kind == "node" and not (skip_spec and c.is_spec))


def widgets(fm: FileModel) -> Iterable[ClassInfo]:
    return (c for c in fm.classes if c.kind == "widget")


# ═══════════════════════════ WV1xx — structure ════════════════════════════


@rule("WV101", "missing @register_node", "§2", E, E, E)
def wv101(fm, r):
    for c in nodes(fm):
        if c.is_abstract_base:
            continue  # an abstract base others subclass is intentionally not registered
        if not c.has_register_node:
            r.emit(c.lineno, c.node.col_offset,
                   f"node class '{c.name}' is not decorated with @register_node")


@rule("WV102", "node must subclass exactly one known base class", "§1", E, E, W)
def wv102(fm, r):
    for c in nodes(fm):
        node_bases = [b for b in c.bases if b in NODE_BASES]
        # a node may instead subclass a project-local node base — that resolves
        # transitively to a framework base, so it is not a violation.
        if not node_bases and c.bases_resolved:
            continue
        if len(node_bases) == 0:
            r.emit(c.lineno, c.node.col_offset,
                   f"'{c.name}' is a node but subclasses none of "
                   f"{sorted(NODE_BASES)}")
        elif len(node_bases) > 1:
            r.emit(c.lineno, c.node.col_offset,
                   f"'{c.name}' subclasses multiple node base classes: {node_bases}")


@rule("WV103", "missing required ClassVar metadata", "§2", E, W, IN)
def wv103(fm, r):
    for c in nodes(fm):
        if c.is_abstract_base:
            continue  # bases may legitimately leave metadata to concrete nodes
        have = c.effective_classvars()   # own + inherited
        missing = [cv for cv in REQUIRED_CLASSVARS if cv not in have]
        if missing:
            r.emit(c.lineno, c.node.col_offset,
                   f"'{c.name}' is missing ClassVar metadata: {', '.join(missing)}")


@rule("WV104", "ClassVar annotation should use documented Optional[...] form",
      "§2", W, X, X)
def wv104(fm, r):
    want = {
        "node_class": "ClassVar[str]",
        "node_subclass": "ClassVar[str]",
        "node_name": "ClassVar[Optional[str]]",
        "node_description": "ClassVar[Optional[str]]",
        "node_tags": "ClassVar[Optional[List[str]]]",
        "node_icon": "ClassVar[Optional[str]]",
        "vertical_size_policy": "ClassVar[VerticalSizePolicy]",
    }
    for c in nodes(fm):
        for cv, expected in want.items():
            stmt = c.classvars.get(cv)
            if not isinstance(stmt, ast.AnnAssign):
                continue
            ann = ast.unparse(stmt.annotation) if stmt.annotation else ""
            ann_norm = ann.replace(" ", "")
            if ann_norm and ann_norm != expected.replace(" ", ""):
                r.emit(stmt.lineno, stmt.col_offset,
                       f"{cv}: annotation '{ann}' differs from documented "
                       f"'{expected}'")


@rule("WV105", "node_icon stem has no matching SVG in the icon directory",
      "§2", W, W, IN)
def wv105(fm, r):
    """The icon stems (``node_icon`` / ``node_class_icon`` /
    ``node_subclass_icon``) must resolve to ``<stem>.svg`` in the node icon
    directory, or the node renders without any icon — including the
    default. Checked against ``weave/resources/node_icons`` unless the
    class overrides ``node_icon_path`` (then resolution is dynamic and
    skipped)."""
    from pathlib import Path as _Path

    icon_dir = (_Path(__file__).resolve().parents[2]
                / "weave" / "resources" / "node_icons")
    if not icon_dir.is_dir():
        return  # linter running outside the repo — nothing to check against

    for c in nodes(fm):
        if "node_icon_path" in c.classvars:
            continue  # custom directory — resolved at runtime
        for cv in ("node_icon", "node_class_icon", "node_subclass_icon"):
            stmt = c.classvars.get(cv)
            if stmt is None:
                continue
            value = getattr(stmt, "value", None)
            if not (isinstance(value, ast.Constant)
                    and isinstance(value.value, str)):
                continue
            stem = value.value
            if not stem or stem.startswith(":/"):
                continue
            if not (icon_dir / f"{stem}.svg").exists():
                r.emit(stmt.lineno, stmt.col_offset,
                       f"'{c.name}.{cv}' = '{stem}' has no "
                       f"'{stem}.svg' in {icon_dir.name}/ — the node will "
                       f"render without an icon (not even the default)")


def _init_calls(c: ClassInfo) -> set[str]:
    init = c.method("__init__")
    return init.call_tails if init else set()


@rule("WV111", "super().__init__() must be the first statement of __init__",
      "§3", E, E, E)
def wv111(fm, r):
    for c in nodes(fm):
        init = c.method("__init__")
        if not init:
            continue
        body = init.body_after_docstring()
        ok = False
        if body and isinstance(body[0], ast.Expr) and isinstance(body[0].value, ast.Call):
            ok = dotted_name(body[0].value.func) == "super.__init__"
        if not ok:
            ln = body[0].lineno if body else init.lineno
            r.emit(ln, 0, f"'{c.name}.__init__' must call super().__init__() "
                          f"as its first statement")


@rule("WV112", "WidgetCore.set_node(self) not called in __init__", "§3", E, E, E)
def wv112(fm, r):
    for c in nodes(fm):
        if c.is_abstract_base or not c.method("__init__"):
            continue
        if "set_node" not in c.effective_init_call_tails():
            r.emit(c.method("__init__").lineno, 0,
                   f"'{c.name}.__init__' never calls _widget_core.set_node(self) "
                   f"(the WidgetCore back-reference)")


@rule("WV113", "set_content_widget() not called in __init__", "§3", E, E, E)
def wv113(fm, r):
    for c in nodes(fm):
        if c.is_abstract_base or not c.method("__init__"):
            continue
        if "set_content_widget" not in c.effective_init_call_tails():
            r.emit(c.method("__init__").lineno, 0,
                   f"'{c.name}.__init__' never calls set_content_widget()")


@rule("WV114", "patch_proxy() not called in __init__", "§3", E, X, X)
def wv114(fm, r):
    for c in nodes(fm):
        if c.is_abstract_base or not c.method("__init__"):
            continue
        if "patch_proxy" not in c.effective_init_call_tails():
            r.emit(c.method("__init__").lineno, 0,
                   f"'{c.name}.__init__' never calls _widget_core.patch_proxy() "
                   f"(step 5 of the construction recipe)")


@rule("WV115", "refresh_widget_palettes() not called in __init__", "§3", W, X, X)
def wv115(fm, r):
    for c in nodes(fm):
        if c.is_abstract_base or not c.method("__init__"):
            continue
        if "refresh_widget_palettes" not in c.effective_init_call_tails():
            r.emit(c.method("__init__").lineno, 0,
                   f"'{c.name}.__init__' never calls "
                   f"_widget_core.refresh_widget_palettes()")


@rule("WV116", "on_ui_change() not called at end of __init__", "§3", W, X, X)
def wv116(fm, r):
    for c in nodes(fm):
        if c.is_abstract_base or not c.method("__init__"):
            continue
        if "on_ui_change" not in c.effective_init_call_tails():
            r.emit(c.method("__init__").lineno, 0,
                   f"'{c.name}.__init__' never calls self.on_ui_change() "
                   f"for the initial structural sync")


@rule("WV120", "__init__ should accept and forward **kwargs to super()",
      "§3", W, W, IN)
def wv120(fm, r):
    for c in nodes(fm):
        init = c.method("__init__")
        if not init:
            continue
        if init.node.args.kwarg is None:
            r.emit(init.lineno, 0,
                   f"'{c.name}.__init__' does not accept **kwargs — the "
                   f"construction recipe requires "
                   f"`def __init__(self, ..., **kwargs)`")
            continue
        kwname = init.node.args.kwarg.arg
        forwards = False
        for n in ast.walk(init.node):
            if isinstance(n, ast.Call) and dotted_name(n.func) == "super.__init__":
                for kw in n.keywords:
                    if kw.arg is None and isinstance(kw.value, ast.Name) \
                            and kw.value.id == kwname:
                        forwards = True
        if not forwards:
            r.emit(init.lineno, 0,
                   f"'{c.name}.__init__' never forwards **{kwname} to "
                   f"super().__init__() — extra constructor kwargs are dropped")


@rule("WV117", "manual wiring of value_changed / port_value_written", "§3",
      E, W, IN, heuristic=True)
def wv117(fm, r):
    for c in nodes(fm):
        for m in c.methods.values():
            for n in ast.walk(m.node):
                if isinstance(n, ast.Call):
                    fn = dotted_name(n.func) or ""
                    if fn.endswith(".connect"):
                        mid = fn.split(".")
                        if len(mid) >= 2 and mid[-2] in ("value_changed",
                                                         "port_value_written"):
                            r.emit(n.lineno, n.col_offset,
                                   f"'{c.name}' manually wires "
                                   f"'{mid[-2]}.connect(...)' — WidgetCore "
                                   f"handles this binding")


_RAPID_TYPER_CTORS = {"QLineEdit", "QTextEdit", "QPlainTextEdit"}


@rule("WV118", "rapid-typer widget registered without debounced() policy",
      "§5.1", W, IN, X)
def wv118(fm, r):
    for c in nodes(fm):
        for rp in c.registered:
            if rp.ctor in _RAPID_TYPER_CTORS and rp.role in (
                    "INTERNAL", "INPUT", "BIDIRECTIONAL"):
                if rp.policy not in ("debounced", "PASSIVE", "STREAM_ONLY"):
                    r.emit(rp.lineno, 0,
                           f"'{c.name}': {rp.ctor} widget '{rp.name}' has no "
                           f"debounced(...) policy — rapid typing will storm "
                           f"the evaluator (§5.1)")


@rule("WV119", "DISPLAY widget given a non-transient binding policy",
      "§5.2 / §6", W, W, X)
def wv119(fm, r):
    ok_policies = {None, "TRANSIENT", "STREAM_ONLY"}
    for c in nodes(fm):
        for rp in c.registered:
            if rp.role == "DISPLAY" and rp.policy not in ok_policies:
                r.emit(rp.lineno, 0,
                       f"'{c.name}': DISPLAY widget '{rp.name}' has explicit "
                       f"policy '{rp.policy}' — DISPLAY widgets must stay "
                       f"TRANSIENT (or STREAM_ONLY); they are never persisted "
                       f"and never trigger eval")


# ═══════════════════════════ WV2xx — ports/roles ══════════════════════════


@rule("WV201", "INTERNAL widget must not also create a graph port", "§4 / §18.2",
      E, E, E)
def wv201(fm, r):
    for c in nodes(fm):
        input_names = {p.name for p in c.inputs if p.name}
        for rp in c.registered:
            if rp.role == "INTERNAL" and rp.name in input_names:
                r.emit(rp.lineno, 0,
                       f"'{c.name}': INTERNAL widget '{rp.name}' also has a "
                       f"matching add_input() — INTERNAL widgets are "
                       f"auto-gathered, remove the add_input()")


@rule("WV202", "INPUT/BIDIRECTIONAL widget without a matching add_input()",
      "§18.1", E, W, IN)
def wv202(fm, r):
    for c in nodes(fm):
        input_names = {p.name for p in c.inputs if p.name}
        for rp in c.registered:
            if rp.role in ("INPUT", "BIDIRECTIONAL") and rp.name and \
                    rp.name not in input_names:
                r.emit(rp.lineno, 0,
                       f"'{c.name}': widget '{rp.name}' registered as {rp.role} "
                       f"but has no matching add_input('{rp.name}')")


@rule("WV203", "DISPLAY widget must not create an input graph port", "§4",
      E, E, W)
def wv203(fm, r):
    # A DISPLAY widget sharing a name with an add_output() is the legitimate
    # "cosmetic mirror of an output port" pattern (see CountdownTimerNode).
    # The genuine §4 violation is a DISPLAY widget that backs a graph *input*:
    # DISPLAY widgets are not persisted and never reach compute().
    for c in nodes(fm):
        input_names = {p.name for p in c.inputs if p.name}
        for rp in c.registered:
            if rp.role == "DISPLAY" and rp.name in input_names:
                r.emit(rp.lineno, 0,
                       f"'{c.name}': DISPLAY widget '{rp.name}' also backs a "
                       f"graph input — DISPLAY widgets are never persisted and "
                       f"never reach compute()")


@rule("WV204", "unknown or non-lowercase datatype identifier", "§4.2", W, IN, X)
def wv204(fm, r):
    def check(dt: Optional[str], lineno: int, where: str, mode_extra: set[str]):
        if dt is None:
            return
        if dt != dt.lower():
            r.emit(lineno, 0, f"datatype '{dt}' ({where}) should be lowercase")
            return
        if dt not in STRICT_DATATYPES and dt not in mode_extra:
            r.emit(lineno, 0,
                   f"datatype '{dt}' ({where}) is not a known registry "
                   f"identifier (§4.2)")
    # the relaxed/info severity already implies tolerance; widen the known set
    # whenever the rule is not running at ERROR severity.
    extra = set() if r.severity == Severity.ERROR else EXAMPLE_EXTRA_DATATYPES
    # A type the project registers via PortRegistry.register() *is* a known
    # registry identifier -- the registry is populated at import, and §4.2's
    # list is only the builtin half of it. Without this, every plugin port
    # type is permanently unknown to WV204 and no edit can ever satisfy it.
    # Not severity-gated: a registration is a fact, not a tolerance. On a
    # single-file lint the index only ever sees that one file, so a type
    # registered elsewhere is still flagged -- honest, since nothing in the
    # run says otherwise. WV206 is the rule that judges registration itself.
    if fm.project is not None:
        extra = extra | fm.project.custom_types
    for c in nodes(fm):
        for rp in c.registered:
            check(rp.datatype, rp.lineno, f"register_widget '{rp.name}'", extra)
        for p in c.inputs + c.outputs:
            check(p.datatype, p.lineno, f"port '{p.name}'", extra)


@rule("WV205", "duplicate graph port name", "§4", E, E, W)
def wv205(fm, r):
    # A name shared between an input and an output is a legitimate passthrough.
    # The bug is the *same* name added twice on the same side AND co-reachable.
    # Dynamic nodes legitimately declare the same port name in mutually
    # exclusive if/elif branches (see AdvancedPathNode) — those are NOT dupes,
    # so duplicates only count when both calls share the exact branch path.
    for c in nodes(fm):
        for m in c.methods.values():
            seen: dict[tuple[str, str, tuple], int] = {}
            for call, kind, name, path in _add_port_calls_with_paths(m.node):
                if name is None:
                    continue
                key = (kind, name, path)
                if key in seen:
                    r.emit(call.lineno, call.col_offset,
                           f"'{c.name}': duplicate {kind.split('_')[1]} port "
                           f"'{name}' on the same code path "
                           f"(first added at line {seen[key]})")
                else:
                    seen[key] = call.lineno


def _add_port_calls_with_paths(fn: ast.FunctionDef):
    """Yield (call, 'add_input'|'add_output', name, branch_path) for every port
    declaration in a method. branch_path uniquely identifies the if/elif/else
    or try/except branch the call sits in, so calls in divergent branches get
    different paths and are never treated as duplicates of one another."""
    results: list[tuple[ast.Call, str, Optional[str], tuple]] = []

    def visit(stmts, path):
        for st in stmts:
            if isinstance(st, ast.If):
                visit(st.body, path + ((id(st), "if"),))
                visit(st.orelse, path + ((id(st), "else"),))
            elif isinstance(st, ast.Try):
                visit(st.body, path + ((id(st), "try"),))
                for h in st.handlers:
                    visit(h.body, path + ((id(h), "except"),))
                visit(st.orelse, path + ((id(st), "tryelse"),))
                visit(st.finalbody, path + ((id(st), "finally"),))
            elif isinstance(st, (ast.For, ast.While, ast.With,
                                 ast.AsyncFor, ast.AsyncWith)):
                visit(st.body, path)              # loops/with do not diverge
                visit(getattr(st, "orelse", []), path)
            else:
                for n in ast.walk(st):
                    if isinstance(n, ast.Call):
                        t = (dotted_name(n.func) or "").rsplit(".", 1)[-1]
                        if t in ("add_input", "add_output"):
                            nm = str_const(n.args[0]) if n.args else None
                            results.append((n, t, nm, path))

    visit(fn.body, ())
    return results


@rule("WV207", "ports on one side look the same once a squeezed node elides them",
      "§4.3", IN, IN, X)
def wv207(fm, r):
    # A squeezed node elides port labels to their first label_min_chars
    # characters -- the name's.  Two names on one side that share those
    # read the same ("wavele…", "wavele…"), and only the tooltip tells
    # them apart.  Only co-reachable declarations count (as for WV205):
    # ports in exclusive branches never stand side by side.
    for c in nodes(fm):
        for m in c.methods.values():
            seen: dict[tuple[str, str], list[tuple[str, tuple, int]]] = {}
            for call, kind, name, path in _add_port_calls_with_paths(m.node):
                if not name:
                    continue
                key = (kind, layout.elided_prefix(name))
                clash = next(
                    (other for other, opath, _ in seen.get(key, ())
                     if other != name and (path[:len(opath)] == opath
                                           or opath[:len(path)] == path)),
                    None)
                if clash is not None:
                    side = "input" if kind == "add_input" else "output"
                    r.emit(call.lineno, call.col_offset,
                           f"'{c.name}': {side} ports '{clash}' and '{name}' "
                           f"both elide to '{key[1]}…' when the node is "
                           f"squeezed — make them differ within their first "
                           f"{layout.LABEL_MIN_CHARS} characters")
                seen.setdefault(key, []).append((name, path, call.lineno))


@rule("WV206", "datatype refers to a custom type never registered in the project",
      "§16", W, IN, X)
def wv206(fm, r):
    # only meaningful with a project index (directory lint). A datatype that is
    # neither a builtin nor registered via PortRegistry.register anywhere.
    if fm.project is None:
        return
    known = STRICT_DATATYPES | EXAMPLE_EXTRA_DATATYPES | fm.project.custom_types

    def check(dt: Optional[str], lineno: int, where: str):
        if dt is None:
            return
        if dt.lower() not in known:
            r.emit(lineno, 0,
                   f"datatype '{dt}' ({where}) is not a builtin and is never "
                   f"registered via PortRegistry.register() in the project — "
                   f"register it in plugin init (§16.3)")
    for c in nodes(fm):
        for rp in c.registered:
            check(rp.datatype, rp.lineno, f"register_widget '{rp.name}'")
        for p in c.inputs + c.outputs:
            check(p.datatype, p.lineno, f"port '{p.name}'")


# ═══════════════════════════ WV3xx — threading ════════════════════════════


def _compute_widget_access(c: ClassInfo) -> list[tuple[int, int, str]]:
    """Heuristic: find Qt/WidgetCore/widget access inside compute()."""
    comp = c.method("compute")
    if not comp:
        return []
    hits: list[tuple[int, int, str]] = []
    seen_lines: set[int] = set()
    widget_attrs = set(c.widget_ctors)
    wc = c.widget_core_attr
    for n in ast.walk(comp.node):
        if not isinstance(n, (ast.Attribute, ast.Call)):
            continue
        dn = dotted_name(n) if isinstance(n, ast.Attribute) else dotted_name(n.func)
        if not dn:
            continue
        ln = getattr(n, "lineno", comp.lineno)
        if ln in seen_lines:
            continue
        # WidgetCore access — always main-thread-only
        if dn == f"self.{wc}" or dn.startswith(f"self.{wc}."):
            seen_lines.add(ln)
            hits.append((ln, getattr(n, "col_offset", 0),
                         f"accesses self.{wc} (WidgetCore)"))
            continue
        # tracked Qt widget attribute access
        for attr in widget_attrs:
            if dn == f"self.{attr}" or dn.startswith(f"self.{attr}."):
                seen_lines.add(ln)
                hits.append((ln, getattr(n, "col_offset", 0),
                             f"accesses Qt widget self.{attr}"))
                break
    return hits


@rule("WV301", "Qt / WidgetCore / widget access inside compute()",
      "§8 / §18.11", E, E, E, heuristic=True)
def wv301(fm, r):
    for c in nodes(fm):
        for ln, col, what in _compute_widget_access(c):
            r.emit(ln, col,
                   f"'{c.name}.compute()' {what} — compute() runs on a worker "
                   f"thread and must not touch Qt objects (read from `inputs`)")


@rule("WV302", "compute() must return a dict", "§8", E, E, E)
def wv302(fm, r):
    bad = (ast.List, ast.Tuple, ast.Set, ast.Constant)
    for c in nodes(fm):
        comp = c.method("compute")
        if not comp:
            continue
        for n in ast.walk(comp.node):
            if isinstance(n, ast.Return):
                if n.value is None:
                    r.emit(n.lineno, n.col_offset,
                           f"'{c.name}.compute()' has a bare `return` — it must "
                           f"return a dict keyed by output port name")
                elif isinstance(n.value, bad) and not isinstance(n.value, ast.Dict):
                    # ast.Constant None is also "bad" here
                    kind = type(n.value).__name__
                    r.emit(n.lineno, n.col_offset,
                           f"'{c.name}.compute()' returns a {kind}, not a dict")


@rule("WV303", "compute() should check is_compute_cancelled()", "§8.2",
      W, IN, X)
def wv303(fm, r):
    for c in nodes(fm):
        comp = c.method("compute")
        if not comp:
            continue
        if c.is_spec and not c.is_threaded:
            continue    # nothing can cancel a main-thread declarative run
        poll = "is_cancelled" if c.is_spec else "is_compute_cancelled"
        if poll not in comp.call_tails:
            where = "ctx.is_cancelled()" if c.is_spec else "is_compute_cancelled()"
            r.emit(comp.lineno, 0,
                   f"'{c.name}.compute()' never checks {where} "
                   f"— add cooperative cancellation at chunk boundaries")


# keys the framework / examples legitimately use that are not declared ports
_NON_PORT_RETURN_KEYS = {"_sync_dims"}


@rule("WV304", "compute() returns dict keys that do not match declared output ports",
      "§8", W, W, IN)
def wv304(fm, r):
    for c in nodes(fm):
        comp = c.method("compute")
        if not comp:
            continue
        out_names = {p.name for p in c.outputs if p.name}
        # also accept names registered as OUTPUT-role widgets
        out_names |= {rp.name for rp in c.registered if rp.role == "OUTPUT" and rp.name}
        if not out_names:
            continue  # can't validate without declared outputs
        for n in ast.walk(comp.node):
            if not (isinstance(n, ast.Return) and isinstance(n.value, ast.Dict)):
                continue
            for k in n.value.keys:
                key = str_const(k)
                if key is None:
                    continue  # dynamic key, skip
                if key not in out_names and key not in _NON_PORT_RETURN_KEYS \
                        and not key.startswith("_"):
                    r.emit(getattr(k, "lineno", n.lineno),
                           getattr(k, "col_offset", 0),
                           f"'{c.name}.compute()' returns key '{key}' which is "
                           f"not a declared output port "
                           f"({', '.join(sorted(out_names)) or 'none'})")


@rule("WV311", "on_upstream_stream() override must delegate unhandled ports to super()",
      "§9.1", W, W, IN)
def wv311(fm, r):
    for c in nodes(fm):
        m = c.method("on_upstream_stream")
        if not m:
            continue
        calls_super = any(
            dotted_name(n.func) == "super.on_upstream_stream"
            for n in ast.walk(m.node) if isinstance(n, ast.Call)
        )
        if not calls_super:
            r.emit(m.lineno, 0,
                   f"'{c.name}.on_upstream_stream' never calls "
                   f"super().on_upstream_stream(...) — unhandled ports must be "
                   f"delegated to the base implementation")


@rule("WV312", "on_pulse() override must delegate to super()", "§9.2",
      W, W, IN)
def wv312(fm, r):
    for c in nodes(fm):
        m = c.method("on_pulse")
        if not m:
            continue
        calls_super = any(
            dotted_name(n.func) == "super.on_pulse"
            for n in ast.walk(m.node) if isinstance(n, ast.Call)
        )
        if not calls_super:
            r.emit(m.lineno, 0,
                   f"'{c.name}.on_pulse' never calls super().on_pulse(...) — "
                   f"ManualNode relies on it to auto-call execute()")


def _emit_stream_names(c: ClassInfo) -> list[tuple[Optional[str], int, int]]:
    """All (port_name, lineno, col) targeted by emit_stream() across the class."""
    out: list[tuple[Optional[str], int, int]] = []
    for m in c.methods.values():
        for cl in m.calls:
            if cl.tail == "emit_stream" and cl.node.args:
                out.append((str_const(cl.node.args[0]), cl.lineno, cl.col))
    return out


@rule("WV321", "emit_stream() targets an undeclared port", "§9", W, W, IN)
def wv321(fm, r):
    for c in nodes(fm):
        known = {p.name for p in (c.inputs + c.outputs) if p.name}
        known |= {rp.name for rp in c.registered if rp.name}
        if not known:
            continue
        for name, ln, col in _emit_stream_names(c):
            if name is not None and name not in known:
                r.emit(ln, col,
                       f"'{c.name}': emit_stream('{name}', ...) — '{name}' is "
                       f"not a declared output port or registered widget; the "
                       f"streamed value goes nowhere")


@rule("WV322", "STREAM_ONLY widget never receives an emit_stream()", "§9 / §5",
      W, W, IN)
def wv322(fm, r):
    for c in nodes(fm):
        streamed = {n for n, _, _ in _emit_stream_names(c) if n}
        for rp in c.registered:
            if rp.policy == "STREAM_ONLY" and rp.name and rp.name not in streamed:
                r.emit(rp.lineno, 0,
                       f"'{c.name}': widget '{rp.name}' is registered "
                       f"STREAM_ONLY but the node never calls "
                       f"emit_stream('{rp.name}', ...) — the widget is wired to "
                       f"a stream that is never produced")


# ═══════════════════════════ WV4xx — write pathways ═══════════════════════


def _registered_by_attr(c: ClassInfo) -> dict[str, RegisteredPort]:
    out: dict[str, RegisteredPort] = {}
    for rp in c.registered:
        if rp.widget_attr:
            out[rp.widget_attr] = rp
    return out


@rule("WV401", "direct .setText() on a registered DISPLAY widget",
      "§6.2 / §18.4", E, E, W, heuristic=True)
def wv401(fm, r):
    for c in nodes(fm):
        by_attr = _registered_by_attr(c)
        display_attrs = {a for a, rp in by_attr.items() if rp.role == "DISPLAY"}
        if not display_attrs:
            continue
        for m in c.methods.values():
            for n in ast.walk(m.node):
                if isinstance(n, ast.Call):
                    fn = dotted_name(n.func) or ""
                    parts = fn.split(".")
                    if len(parts) == 3 and parts[0] == "self" and \
                            parts[1] in display_attrs and \
                            parts[2] in ("setText", "setPlainText", "setHtml"):
                        r.emit(n.lineno, n.col_offset,
                               f"'{c.name}': direct self.{parts[1]}.{parts[2]}() "
                               f"on a DISPLAY widget bypasses WidgetCore — use "
                               f"push_display('{by_attr[parts[1]].name}', ...)")


@rule("WV402", "apply_port_value() targeting an action / button widget",
      "§13.2 / §18.10", E, E, E, heuristic=True)
def wv402(fm, r):
    action_ctors = {"SyncButton", "QPushButton", "QToolButton"}
    for c in nodes(fm):
        action_names = {
            rp.name for rp in c.registered
            if rp.name and (rp.ctor in action_ctors or rp.policy == "ACTION")
        }
        if not action_names:
            continue
        for m in c.methods.values():
            for cl in m.calls:
                if cl.tail == "apply_port_value" and cl.node.args:
                    nm = str_const(cl.node.args[0])
                    if nm in action_names:
                        r.emit(cl.lineno, cl.col,
                               f"'{c.name}': apply_port_value('{nm}', ...) targets "
                               f"an action widget — use btn.set_label(...) / "
                               f"btn.setEnabled(...) directly")


@rule("WV403", "user_edit=True passed to apply_port_value from node code",
      "§6.1", E, E, W)
def wv403(fm, r):
    for c in nodes(fm):
        for m in c.methods.values():
            for cl in m.calls:
                if cl.tail == "apply_port_value":
                    kw = keyword_map(cl.node)
                    if "user_edit" in kw and is_truthy_const(kw["user_edit"]):
                        r.emit(cl.lineno, cl.col,
                               f"'{c.name}': apply_port_value(..., user_edit=True) "
                               f"— that flag is reserved for the framework, never "
                               f"pass it from node code")


# ═══════════════════════════ WV5xx — lifecycle/state ══════════════════════


def _first_stmt_call(m: MethodInfo) -> Optional[str]:
    body = m.body_after_docstring()
    if body and isinstance(body[0], ast.Expr) and isinstance(body[0].value, ast.Call):
        return dotted_name(body[0].value.func)
    return None


def _last_stmt_call(m: MethodInfo) -> Optional[str]:
    body = m.node.body
    if body and isinstance(body[-1], ast.Expr) and isinstance(body[-1].value, ast.Call):
        return dotted_name(body[-1].value.func)
    return None


@rule("WV501", "on_evaluate_finished() must call super() first", "§8.3",
      E, E, E)
def wv501(fm, r):
    for c in nodes(fm):
        m = c.method("on_evaluate_finished")
        if not m:
            continue
        if _first_stmt_call(m) != "super.on_evaluate_finished":
            r.emit(m.lineno, 0,
                   f"'{c.name}.on_evaluate_finished' must call "
                   f"super().on_evaluate_finished() as its first statement")


@rule("WV502", "cleanup() must call super().cleanup() last", "§11.2", E, E, E)
def wv502(fm, r):
    for c in nodes(fm):
        m = c.method("cleanup")
        if not m:
            continue
        if "cleanup" not in m.call_tails:
            r.emit(m.lineno, 0,
                   f"'{c.name}.cleanup' never calls super().cleanup()")
        elif _last_stmt_call(m) != "super.cleanup":
            r.emit(m.lineno, 0,
                   f"'{c.name}.cleanup' must call super().cleanup() as its "
                   f"LAST statement (prevents ghost-signal segfaults)")


@rule("WV503", "threaded node cleanup() should call cancel_compute()", "§11.2",
      W, W, IN)
def wv503(fm, r):
    for c in nodes(fm):
        if not c.is_threaded:
            continue
        m = c.method("cleanup")
        if m and "cancel_compute" not in m.call_tails:
            r.emit(m.lineno, 0,
                   f"'{c.name}.cleanup' (threaded node) should call "
                   f"cancel_compute() before super().cleanup()")


@rule("WV504", "threaded node should define cleanup()", "§11.2", W, X, X)
def wv504(fm, r):
    for c in nodes(fm):
        if c.is_abstract_base:
            continue  # a base may legitimately leave cleanup to concrete nodes
        if c.is_threaded and not c.effective_method("cleanup"):
            r.emit(c.lineno, c.node.col_offset,
                   f"'{c.name}' is a threaded node but defines no cleanup() "
                   f"to cancel pending compute and tear down signals")


def _signal_attrs(c: ClassInfo) -> set[str]:
    """Names of class-level Qt Signal attributes (own + inherited)."""
    out: set[str] = {"node_streamed"}   # framework signal examples manage by hand
    for ci in [c, *c.bases_resolved]:
        for name, stmt in ci.classvars.items():
            val = getattr(stmt, "value", None)
            if isinstance(val, ast.Call) and \
                    last_segment(dotted_name(val.func)) == "Signal":
                out.add(name)
    return out


@rule("WV507", "custom signal connected but never disconnected in cleanup()",
      "§11.2", W, W, IN, heuristic=True)
def wv507(fm, r):
    for c in nodes(fm):
        sigs = _signal_attrs(c)
        connected: dict[str, int] = {}
        for m in c.methods.values():
            if m.name == "cleanup":
                continue
            for cl in m.calls:
                parts = cl.func.split(".")
                if cl.tail == "connect" and len(parts) >= 3 and \
                        parts[0] == "self" and parts[-2] in sigs:
                    connected.setdefault(parts[-2], cl.lineno)
        if not connected:
            continue
        cleanup = c.method("cleanup")
        disconnected: set[str] = set()
        if cleanup:
            for cl in cleanup.calls:
                parts = cl.func.split(".")
                if cl.tail == "disconnect" and len(parts) >= 3 and \
                        parts[-2] in sigs:
                    disconnected.add(parts[-2])
        for sig, ln in sorted(connected.items()):
            if sig not in disconnected:
                r.emit(ln, 0,
                       f"'{c.name}': signal '{sig}' is connected but never "
                       f"disconnected in cleanup() — leftover cross-thread "
                       f"callbacks can fire into a half-destroyed node")


def _init_self_widget_attrs(c: ClassInfo) -> dict[str, tuple[str, int]]:
    """`self.X = Ctor(...)` in __init__ -> {X: (Ctor, lineno)}."""
    out: dict[str, tuple[str, int]] = {}
    init = c.method("__init__")
    if not init:
        return out
    for stmt in ast.walk(init.node):
        if not (isinstance(stmt, ast.Assign) and isinstance(stmt.value, ast.Call)):
            continue
        ctor = last_segment(dotted_name(stmt.value.func))
        if not ctor:
            continue
        for tgt in stmt.targets:
            if isinstance(tgt, ast.Attribute) and isinstance(tgt.value, ast.Name)                     and tgt.value.id == "self":
                out.setdefault(tgt.attr, (ctor, stmt.lineno))
    return out


def _class_defines_cleanup(name: str, project) -> bool:
    """True if project class *name* (or a project-local base) defines cleanup()."""
    seen: set[str] = set()
    todo = [name]
    while todo:
        cur = todo.pop()
        if cur in seen:
            continue
        seen.add(cur)
        ci = project.class_infos.get(cur)
        if ci is None:
            continue
        if "cleanup" in ci.methods:
            return True
        todo.extend(last_segment(b) or b for b in ci.bases)
    return False


@rule("WV508", "node owns a widget with a cleanup() hook but never calls it",
      "§11.2", W, W, IN, heuristic=True)
def wv508(fm, r):
    project = fm.project
    if project is None:
        return
    for c in nodes(fm):
        owned = _init_self_widget_attrs(c)
        if not owned:
            continue
        called: set[str] = set()
        for ci in [c, *c.bases_resolved]:
            m = ci.methods.get("cleanup")
            if not m:
                continue
            for cl in m.calls:
                parts = cl.func.split(".")
                if len(parts) == 3 and parts[0] == "self"                         and parts[2] == "cleanup":
                    called.add(parts[1])
        for attr, (ctor, lineno) in sorted(owned.items()):
            if attr in called or attr == c.widget_core_attr:
                continue
            if project.class_kinds.get(ctor) != "widget":
                continue
            if not _class_defines_cleanup(ctor, project):
                continue
            r.emit(lineno, 0,
                   f"'{c.name}': self.{attr} is a {ctor}, which defines "
                   f"cleanup(), but the node's cleanup() never calls "
                   f"self.{attr}.cleanup() — WidgetCore does not forward "
                   f"teardown to widgets, so its deferred work (timers, "
                   f"subscriptions) can fire on the orphaned node")


@rule("WV505", "restore_state() must restore values under suppress_signals()",
      "§11.1 / §18.12", E, E, W, heuristic=True)
def wv505(fm, r):
    for c in nodes(fm):
        m = c.method("restore_state")
        if not m:
            continue
        does_apply = "apply_port_value" in m.call_tails
        has_suppress = "suppress_signals" in m.call_tails
        if does_apply and not has_suppress:
            r.emit(m.lineno, 0,
                   f"'{c.name}.restore_state' calls apply_port_value(...) without "
                   f"`with self._widget_core.suppress_signals():` — this pollutes "
                   f"undo history and can cause eval storms")


@rule("WV506", "get_state() override without a matching restore_state()",
      "§11.1", W, W, IN)
def wv506(fm, r):
    for c in nodes(fm):
        if c.method("get_state") and not c.method("restore_state"):
            r.emit(c.method("get_state").lineno, 0,
                   f"'{c.name}' overrides get_state() but not restore_state() "
                   f"— dynamic structure must be restorable")


@rule("WV511", "never call set_state(NodeState.COMPUTING)", "§10.1", E, E, E)
def wv511(fm, r):
    for c in nodes(fm):
        for m in c.methods.values():
            for cl in m.calls:
                if cl.tail == "set_state" and cl.node.args:
                    arg = cl.node.args[0]
                    if last_segment(dotted_name(arg)) == "COMPUTING":
                        r.emit(cl.lineno, cl.col,
                               f"'{c.name}': set_state(NodeState.COMPUTING) is "
                               f"reserved for ThreadedNode internals — never set "
                               f"it manually")


@rule("WV512", "overridden on_ui_change() must call super().on_ui_change()",
      "§7", E, E, E)
def wv512(fm, r):
    for c in nodes(fm):
        m = c.method("on_ui_change")
        if not m:
            continue
        calls_super = any(
            dotted_name(n.func) == "super.on_ui_change"
            for n in ast.walk(m.node) if isinstance(n, ast.Call)
        )
        if not calls_super:
            r.emit(m.lineno, 0,
                   f"'{c.name}.on_ui_change' never calls super().on_ui_change() "
                   f"— required to trigger graph dirty/eval")


@rule("WV513", "on_ui_change() should not call setVisible() — use bind_visibility()",
      "§7 / §18.14", W, IN, X)
def wv513(fm, r):
    for c in nodes(fm):
        m = c.method("on_ui_change")
        if not m:
            continue
        for cl in m.calls:
            if cl.tail in ("setVisible", "setHidden", "hide", "show"):
                r.emit(cl.lineno, cl.col,
                       f"'{c.name}.on_ui_change' calls {cl.tail}() — declare "
                       f"visibility rules with bind_visibility() in __init__ "
                       f"instead")


@rule("WV514", "bind_visibility() references an unregistered port name",
      "§7", W, W, IN)
def wv514(fm, r):
    for c in nodes(fm):
        known = {rp.name for rp in c.registered if rp.name}
        known |= {p.name for p in (c.inputs + c.outputs) if p.name}
        if not known:
            continue
        for m in c.methods.values():
            for cl in m.calls:
                if cl.tail != "bind_visibility":
                    continue
                kw = keyword_map(cl.node)
                # trigger_port
                trig = str_const(kw.get("trigger_port"))
                if trig and trig not in known:
                    r.emit(cl.lineno, cl.col,
                           f"'{c.name}': bind_visibility(trigger_port='{trig}') "
                           f"— '{trig}' is not a registered port/widget")
                # mapping values: dict of label -> [port names]
                mapping = kw.get("mapping")
                if isinstance(mapping, ast.Dict):
                    for vlist in mapping.values:
                        if isinstance(vlist, (ast.List, ast.Tuple)):
                            for el in vlist.elts:
                                nm = str_const(el)
                                if nm and nm not in known:
                                    r.emit(getattr(el, "lineno", cl.lineno),
                                           getattr(el, "col_offset", 0),
                                           f"'{c.name}': bind_visibility mapping "
                                           f"references '{nm}' — not a "
                                           f"registered port/widget")




# ── version metadata (docs/HOT_RELOAD_PLAN.md §5.2) ───────────────────────
# A version field nobody enforces is worse than no version field: it
# manufactures confidence.  A loader that trusts node_state_api to mean
# "the shape is unchanged" is more dangerous than one that knows it has
# no information — which is why these ship with the field itself.


def _int_classvar(ci, name):
    """(value, ast_node) for a literal int classvar declared on this class.

    Returns (None, node) when declared but not an int literal — the case
    WV520 reports, because the loader compares integers and a string
    version silently compares as unequal to everything.
    """
    node = ci.classvars.get(name)
    if node is None:
        return None, None
    value = getattr(node, "value", None)
    if isinstance(value, ast.Constant) and isinstance(value.value, int) \
            and not isinstance(value.value, bool):
        return value.value, node
    return None, node


@rule("WV520", "node version metadata is coherent", "§3.1 / hot-reload",
      E, W, IN)
def wv520(fm, r):
    for c in nodes(fm):
        # 1. declared numbers must be literal ints >= 1
        for attr in ("node_version", "node_state_api"):
            value, node = _int_classvar(c, attr)
            if node is None:
                continue
            if value is None:
                r.emit(node.lineno, getattr(node, "col_offset", 0),
                       f"'{c.name}.{attr}' must be a literal int — the loader "
                       f"compares integers, so a string or an expression "
                       f"never matches anything")
            elif value < 1:
                r.emit(node.lineno, getattr(node, "col_offset", 0),
                       f"'{c.name}.{attr}' is {value}; versions start at 1")

        if c.is_abstract_base:
            continue

        api_value, api_node = _int_classvar(c, "node_state_api")
        has_migrate = c.method("migrate_state") is not None

        # 2. a class that owns its state shape must own its number
        custom_state = c.method("get_state") or c.method(
            "set_state" if c.is_spec else "restore_state")
        if custom_state is not None and "node_state_api" not in c.classvars:
            r.emit(custom_state.lineno, 0,
                   f"'{c.name}' overrides {custom_state.name}() but does not "
                   f"declare node_state_api — the framework cannot derive the "
                   f"shape of a hand-written state dict, so its author has to "
                   f"own the number")

        # 3. a bumped api needs somewhere for old files to go
        if api_value is not None and api_value > 1 and not has_migrate:
            r.emit(api_node.lineno, getattr(api_node, "col_offset", 0),
                   f"'{c.name}.node_state_api' is {api_value} but the class "
                   f"defines no migrate_state() — every older file degrades "
                   f"instead of migrating")

        # 4. …and a migration with nothing to migrate from is dead code
        if has_migrate and (api_value is None or api_value == 1) \
                and "node_state_api" in c.classvars:
            r.emit(c.method("migrate_state").lineno, 0,
                   f"'{c.name}.migrate_state' is never called: node_state_api "
                   f"is 1, so no saved file can be at an older api")

        # 5. a rename must not hijack a live class's saved graphs
        supersedes = c.classvars.get("node_supersedes")
        value = getattr(supersedes, "value", None)
        if isinstance(value, (ast.Tuple, ast.List)):
            known = getattr(getattr(fm, "project", None), "node_classes", set())
            for el in value.elts:
                name = str_const(el)
                if name and name in known:
                    r.emit(getattr(el, "lineno", c.lineno),
                           getattr(el, "col_offset", 0),
                           f"'{c.name}.node_supersedes' names '{name}', which "
                           f"is a registered class — loading a graph would "
                           f"hand that node's saved state to this one")


def _changed_widgets(fm, c, widget_manifest):
    """Bound widgets whose *payload* shape moved since the manifest.

    A widget carries no version number of its own (§5.5, deliberately),
    so the change surfaces here — on the nodes that bind it, which is
    where the node_state_api bump has to happen anyway.
    """
    if not widget_manifest:
        return []
    index = getattr(getattr(fm, "project", None), "class_infos", {})
    changed = []
    for name in state_signature.bound_widgets(c):
        recorded = widget_manifest.get(name)
        widget_ci = index.get(name)
        if not recorded or widget_ci is None:
            continue                # unknown widget: no claim to make
        current = state_signature.widget_signature(widget_ci)
        if current is not None and current != recorded.get("signature"):
            changed.append(name)
    return changed


@rule("WV521", "state shape changed without a node_state_api bump",
      "§3.1 / hot-reload", E, E, W, heuristic=True)
def wv521(fm, r):
    manifest = state_signature.manifest_for(fm)
    if not manifest:
        return                      # nothing to compare against yet
    widget_manifest = state_signature.widget_manifest_for(fm)
    for c in nodes(fm):
        if c.is_abstract_base:
            continue
        recorded = manifest.get(c.name)
        if not recorded:
            continue                # new class — recorded on the next write
        changed_widgets = _changed_widgets(fm, c, widget_manifest)
        if recorded.get("signature") == state_signature.state_signature(c) \
                and not changed_widgets:
            continue
        if state_signature.effective_state_api(c) != recorded.get("state_api"):
            continue                # shape changed AND the api was bumped: fine
        if changed_widgets:
            r.emit(c.lineno, c.node.col_offset,
                   f"'{c.name}' binds {', '.join(changed_widgets)}, whose "
                   f"mirror contract changed the shape of the value it "
                   f"persists, but node_state_api is still "
                   f"{recorded.get('state_api')} — the widget carries no "
                   f"version of its own, so the bump belongs here. Bump "
                   f"node_state_api (and add migrate_state), or regenerate "
                   f"the manifest if the payload did not actually change")
            continue
        r.emit(c.lineno, c.node.col_offset,
               f"'{c.name}': the shape of its persisted state changed since "
               f"the manifest was written, but node_state_api is still "
               f"{recorded.get('state_api')} — every saved graph will restore "
               f"the old shape into the new class. Bump node_state_api (and "
               f"add migrate_state), or regenerate the manifest if the change "
               f"does not affect what is persisted")


@rule("WV522", "a class in the state manifest has vanished from its file",
      "§3.1 / hot-reload", W, W, IN)
def wv522(fm, r):
    manifest = state_signature.manifest_for(fm)
    if not manifest:
        return
    here = state_signature.rel_file(fm)
    present = {c.name for c in fm.classes}
    project = getattr(getattr(fm, "project", None), "class_infos", {})
    for name, entry in manifest.items():
        if entry.get("file") != here or name in present:
            continue
        if name in project:
            continue                # moved to another module, not removed
        r.emit(1, 0,
               f"'{name}' is recorded in the state manifest as living here but "
               f"no longer exists — every saved graph containing it now loads "
               f"it as a missing-node placeholder. If it was replaced, add "
               f"node_supersedes = (\'{name}\',) to the replacement; this is "
               f"the only moment anyone will think of it")

@rule("WV523", "deprecated node class is still registered", "§2", W, X, X)
def wv523(fm, r):
    for c in nodes(fm):
        flag = c.classvars.get("node_deprecated")
        if flag is None or not is_truthy_const(getattr(flag, "value", None)):
            continue
        r.emit(c.lineno, c.node.col_offset,
               f"node class '{c.name}' is deprecated (node_deprecated = "
               "True): the palette hides it and saved scenes still load "
               "it; remove the class and the flag in the next release")


# ═══════════════════════════ WV6xx — widgets/mirror ═══════════════════════


@rule("WV601", "__mirror__ must be a class attribute, not module-level",
      "§12 / §18.8", E, E, E)
def wv601(fm, r):
    for ln in fm.module_mirror_lines:
        r.emit(ln, 0,
               "module-level `__mirror__ = ...` — MirrorContract must be a "
               "class attribute or the resolver will never find it")


def _class_mirror_call(c: ClassInfo) -> Optional[ast.Call]:
    stmt = c.classvars.get("__mirror__")
    if isinstance(stmt, ast.Assign) and isinstance(stmt.value, ast.Call):
        return stmt.value
    if isinstance(stmt, ast.AnnAssign) and isinstance(stmt.value, ast.Call):
        return stmt.value
    return None


@rule("WV602", "CompositeValueWidget must connect inner signals to "
               "_notify_value_changed", "§12.2 / §18.6", W, W, IN, heuristic=True)
def wv602(fm, r):
    for c in widgets(fm):
        if not any(last_segment(b) == "CompositeValueWidget" for b in c.bases):
            continue
        connects_notify = False
        for n in ast.walk(c.node):
            if isinstance(n, ast.Call) and (dotted_name(n.func) or "").endswith(
                    ".connect"):
                for a in n.args:
                    if last_segment(dotted_name(a)) == "_notify_value_changed":
                        connects_notify = True
        if not connects_notify:
            r.emit(c.lineno, c.node.col_offset,
                   f"'{c.name}' subclasses CompositeValueWidget but never "
                   f"connects an inner signal to self._notify_value_changed — "
                   f"the mirror will appear dead")


@rule("WV603", "explicit read_value/write_value contract alongside a USER property",
      "§18.7", E, X, X, heuristic=True)
def wv603(fm, r):
    for c in widgets(fm):
        mc = _class_mirror_call(c)
        if mc is None:
            continue
        kw = keyword_map(mc)
        has_rw = "read_value" in kw or "write_value" in kw
        if not has_rw:
            continue
        # look for a `... = Property(..., user=True)` in the class body
        has_user_prop = False
        for stmt in c.node.body:
            if isinstance(stmt, ast.Assign) and isinstance(stmt.value, ast.Call):
                if last_segment(dotted_name(stmt.value.func)) == "Property":
                    pkw = keyword_map(stmt.value)
                    if "user" in pkw and is_truthy_const(pkw["user"]):
                        has_user_prop = True
        if has_user_prop:
            r.emit(mc.lineno, mc.col_offset,
                   f"'{c.name}': __mirror__ declares explicit read_value/"
                   f"write_value AND the class exposes a USER property — pick "
                   f"one path (§18.7)")


@rule("WV604", "decorative widget __mirror__ should declare clone only",
      "§14", W, W, X, heuristic=True)
def wv604(fm, r):
    decorative_hint = re.compile(r"(Separator|Divider|Header|Line|Spacer)",
                                 re.IGNORECASE)
    for c in widgets(fm):
        mc = _class_mirror_call(c)
        if mc is None:
            continue
        looks_decorative = bool(decorative_hint.search(c.name)) or \
            any(last_segment(b) == "QFrame" for b in c.bases)
        if not looks_decorative:
            continue
        kw = keyword_map(mc)
        forbidden = [k for k in ("read_value", "write_value", "value_signal",
                                 "action_signal") if k in kw]
        if forbidden:
            r.emit(mc.lineno, mc.col_offset,
                   f"'{c.name}' looks decorative but its __mirror__ declares "
                   f"{', '.join(forbidden)} — decorative widgets declare only "
                   f"`clone`")


@rule("WV605", "labelled button with no icon never collapses", "§13.1",
      IN, IN, X)
def wv605(fm, r):
    for lineno, col, msg in layout.iconless_buttons(fm.tree):
        r.emit(lineno, col, msg)


@rule("WV606", "plain QSplitter instead of WeaveSplitter", "§14.1", W, IN, X)
def wv606(fm, r):
    for lineno, col, msg in layout.plain_splitters(fm.tree):
        r.emit(lineno, col, msg)


@rule("WV607", "stacked WeaveSplitter restacks without bounded_only", "§14.1",
      W, W, IN)
def wv607(fm, r):
    for lineno, col, msg in layout.unbounded_upright_restack(fm.tree):
        r.emit(lineno, col, msg)


# ═══════════════════════════ WV7xx — dynamic structure ════════════════════


@rule("WV701", "remove_ports() takes a list, not a string", "§15 / §18.16",
      E, E, E)
def wv701(fm, r):
    for c in nodes(fm):
        for m in c.methods.values():
            for cl in m.calls:
                if cl.tail == "remove_ports" and cl.node.args:
                    a0 = cl.node.args[0]
                    if isinstance(a0, ast.Constant) and isinstance(a0.value, str):
                        r.emit(cl.lineno, cl.col,
                               f"'{c.name}': remove_ports('{a0.value}', ...) is "
                               f"called with a string — it takes a list: "
                               f"remove_ports(['{a0.value}'], ...)")


@rule("WV702", "do not manually call set_dirty('port_removed')", "§15",
      W, W, IN)
def wv702(fm, r):
    for c in nodes(fm):
        for m in c.methods.values():
            for cl in m.calls:
                if cl.tail == "set_dirty" and cl.node.args:
                    if str_const(cl.node.args[0]) == "port_removed":
                        r.emit(cl.lineno, cl.col,
                               f"'{c.name}': set_dirty('port_removed') is "
                               f"redundant — cache invalidation after "
                               f"remove_ports() is automatic")


# ═══════════════════════════ WV8xx — style/hygiene ════════════════════════


@rule("WV801", "leftover authoring artifact ([cite:N] / TODO / FIXME)",
      "—", IN, X, X)
def wv801(fm, r):
    for idx, line in enumerate(fm.lines, start=1):
        m = ARTIFACT_RE.search(line)
        if m:
            r.emit(idx, m.start(),
                   f"leftover authoring artifact: '{m.group(0).strip()}'")


def _main_guard_ranges(tree: ast.Module) -> list[tuple[int, int]]:
    """Line ranges of ``if __name__ == "__main__":`` blocks (self-tests).

    Prints inside these are CLI/self-test output and are exempt.
    """
    ranges: list[tuple[int, int]] = []
    for node in ast.walk(tree):
        if not isinstance(node, ast.If):
            continue
        test = node.test
        if (isinstance(test, ast.Compare)
                and isinstance(test.left, ast.Name)
                and test.left.id == "__name__"
                and len(test.comparators) == 1
                and isinstance(test.comparators[0], ast.Constant)
                and test.comparators[0].value == "__main__"):
            lo = node.lineno
            hi = max((getattr(n, "lineno", lo) for n in ast.walk(node)),
                     default=lo)
            ranges.append((lo, hi))
    return ranges


# Debug-helper functions whose whole point is a (flag-gated) print.
_DEBUG_HELPER_NAMES = {"_dbg", "_debug", "_debug_print", "_trace_print"}


def _exempt_print_ranges(tree: ast.Module) -> list[tuple[int, int]]:
    """Line ranges where a ``print`` is legitimate: ``__main__`` self-tests
    and the bodies of debug-helper functions (``_dbg`` etc.)."""
    ranges = _main_guard_ranges(tree)
    for node in ast.walk(tree):
        if isinstance(node, ast.FunctionDef) and node.name in _DEBUG_HELPER_NAMES:
            lo = node.lineno
            hi = max((getattr(n, "lineno", lo) for n in ast.walk(node)),
                     default=lo)
            ranges.append((lo, hi))
    return ranges


@rule("WV802", "bare print() in library code (use logging; perf)",
      "PERF", W, W, IN)
def wv802(fm, r):
    """P2.1: bare ``print`` is synchronous console I/O (slow on Windows)
    and bypasses the logging config. Allowed in ``__main__`` self-tests and
    inside gated debug-helper functions (``_dbg``/``_debug_print``)."""
    exempt = _exempt_print_ranges(fm.tree)
    for node in ast.walk(fm.tree):
        if (isinstance(node, ast.Call)
                and isinstance(node.func, ast.Name)
                and node.func.id == "print"):
            if any(lo <= node.lineno <= hi for lo, hi in exempt):
                continue
            r.emit(node.lineno, node.col_offset,
                   "bare print() in library code — use logging (a gated "
                   "_dbg helper for debug output), not stdout")


@rule("WV803", "unguarded _dbg(f\"...\") on a possibly-hot path (perf)",
      "PERF", IN, X, X, heuristic=True)
def wv803(fm, r):
    """P2.2: an ``_dbg(f"…")`` call builds its f-string (and runs any calls
    inside it) even when debugging is off. In a module that defines a
    module-level ``_DEBUG`` flag, wrap hot-path calls in ``if _DEBUG:`` so
    the formatting is skipped. Heuristic: only flags f-string args in
    modules that declare ``_DEBUG``, not guarded by an enclosing
    ``if _DEBUG``."""
    defines_debug = any(
        isinstance(n, ast.Name) and n.id == "_DEBUG"
        for stmt in fm.tree.body if isinstance(stmt, ast.Assign)
        for n in stmt.targets
    )
    if not defines_debug:
        return

    # Line ranges already inside an `if _DEBUG…` block are exempt.
    guard_ranges: list[tuple[int, int]] = []
    for node in ast.walk(fm.tree):
        if isinstance(node, ast.If) and _refs_debug(node.test):
            lo = node.lineno
            hi = max((getattr(n, "lineno", lo) for n in ast.walk(node)),
                     default=lo)
            guard_ranges.append((lo, hi))

    for node in ast.walk(fm.tree):
        if (isinstance(node, ast.Call)
                and isinstance(node.func, ast.Name)
                and node.func.id == "_dbg"
                and node.args
                and isinstance(node.args[0], ast.JoinedStr)):
            if any(lo <= node.lineno <= hi for lo, hi in guard_ranges):
                continue
            r.emit(node.lineno, node.col_offset,
                   "_dbg(f\"…\") builds its f-string even when _DEBUG is "
                   "off — wrap hot-path calls in `if _DEBUG:`")


def _refs_debug(expr: ast.expr) -> bool:
    return any(isinstance(n, ast.Name) and n.id == "_DEBUG"
               for n in ast.walk(expr))


# ═══════════════════════════ WV9xx — layering ═════════════════════════════
#
# One-directional layer dependency: these lower layers must not *eagerly*
# import the higher ``weave.canvas`` layer. A module-level import creates a
# package import cycle (canvas → widget/theme → canvas) that only survives
# today because of lazy ``__init__`` re-exports. Function-level (lazy) and
# ``if TYPE_CHECKING:`` imports are allowed — they're the sanctioned escape
# hatch when a lower layer genuinely needs a runtime call-up (e.g. a node
# subcomponent pushing an undo command) and they don't cause a cycle.

_LOWER_LAYER_PKGS = frozenset({
    "engine", "node", "themes", "widgetcore", "registry",
})
_FORBIDDEN_UP = "weave.canvas"


def _file_layer(path: str) -> Optional[str]:
    """Return the lower-layer package a file belongs to, or None."""
    parts = path.replace("\\", "/").split("/")
    if "weave" in parts:
        i = parts.index("weave")
        if i + 1 < len(parts) and parts[i + 1] in _LOWER_LAYER_PKGS:
            return parts[i + 1]
    return None


def _imports_forbidden_up(stmt: ast.stmt) -> bool:
    """True if a top-level import statement targets ``weave.canvas``."""
    if isinstance(stmt, ast.ImportFrom):
        mod = stmt.module or ""
        return mod == _FORBIDDEN_UP or mod.startswith(_FORBIDDEN_UP + ".")
    if isinstance(stmt, ast.Import):
        return any(a.name == _FORBIDDEN_UP or a.name.startswith(_FORBIDDEN_UP + ".")
                   for a in stmt.names)
    return False


@rule("WV901", "upward layer import: lower layer imports weave.canvas",
      "ARCH", E, W, IN)
def wv901(fm, r):
    """A lower layer (engine/node/themes/widgetcore/registry) must not import
    ``weave.canvas`` at module level — that couples the layers into an import
    cycle. Move the shared piece down to a neutral module (as the menu-icon
    provider was moved to ``weave.themes.menu_icons``), or use a function-level
    import if a genuine runtime call-up is unavoidable. Only *top-level*
    imports are flagged; lazy and ``TYPE_CHECKING`` imports are allowed."""
    layer = _file_layer(fm.path)
    if layer is None:
        return
    for stmt in fm.tree.body:          # module level only — skips lazy / guarded
        if _imports_forbidden_up(stmt):
            r.emit(stmt.lineno, stmt.col_offset,
                   f"'{layer}' layer imports '{_FORBIDDEN_UP}' at module level "
                   f"— lower layers must not eagerly import the canvas layer "
                   f"(import cycle). Relocate the shared piece down, or use a "
                   f"function-level import for a genuine runtime call-up.")


# ── WV902: node registered in a non-discovered role folder ───────────────────
# A role-structured suite splits into `nodes/` (auto-discovered), `widgets/`
# and `functions/` (plain namespaces, imported only via the nodes that use
# them). Discovery scans flat top-level modules and `nodes/` subpackages only,
# so a `@register_node` class dropped into `widgets/` or `functions/` silently
# never registers. This rule turns that silent footgun into a loud error.
# It keys off the *new* convention dir names, so legacy `default_widgets/` etc.
# don't match and the current tree stays green until a suite opts in.

_NON_NODE_ROLE_DIRS = ("widgets", "functions")


def _path_segments(path: str) -> list[str]:
    return path.replace("\\", "/").split("/")


@rule("WV902", "node registered outside a nodes/ package",
      "ARCH", E, W, IN)
def wv902(fm, r):
    """A ``@register_node`` class must live in a discovered location — a flat
    library/plugin module or a ``nodes/`` subpackage. Discovery never scans a
    suite's ``widgets/`` or ``functions/`` folder (those hold plain, directly
    imported modules), so a node placed there registers nowhere and vanishes
    from the palette with no error. Move the class into the suite's ``nodes/``
    package."""
    parts = _path_segments(fm.path)
    bad = next((d for d in _NON_NODE_ROLE_DIRS if d in parts), None)
    if bad is None:
        return
    for c in nodes(fm):
        if c.has_register_node:
            r.emit(c.lineno, c.node.col_offset,
                   f"@register_node in a '{bad}/' package — modules under "
                   f"'{bad}/' are never scanned by discovery (only flat "
                   f"library/plugin modules and 'nodes/' subpackages are), so "
                   f"this node silently fails to register. Move it into the "
                   f"suite's 'nodes/' package.")

