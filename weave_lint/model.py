#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
weave_lint.model — semantic model used by every rule.

Pure data layer: constants, severity / mode enums, the Diagnostic record,
the dataclasses that describe a parsed file (FileModel, ClassInfo, …),
small AST utilities, and the model-builder pipeline (parse → classify →
enrich → resolve inheritance).

Nothing in here knows about the rule set, argparse, ruff, baselines, or
fixers — every other module in the package imports from here.
"""
from __future__ import annotations

import ast
import re
from dataclasses import dataclass, field
from enum import IntEnum
from pathlib import Path
from typing import Any, Optional


# ───────────────────────────── constants ──────────────────────────────────

NODE_BASES = {"ActiveNode", "ManualNode", "ThreadedNode", "ThreadedManualNode"}
THREADED_BASES = {"ThreadedNode", "ThreadedManualNode"}

REQUIRED_CLASSVARS = [
    "node_class", "node_subclass", "node_name",
    "node_description", "node_tags", "node_icon", "vertical_size_policy",
]

# §4.2 datatype registry identifiers (the rulebook's canonical set).
STRICT_DATATYPES = {
    "generic", "number", "float", "int", "bool", "string",
    "collection", "list", "tuple", "set", "dict", "json",
    "ndarray", "dataframe",
    "image", "qimage", "qpixmap", "pilimage", "color",
    "datetime", "filepath", "dirpath", "enum", "regex", "exec",
    "pathbase", "bytes", "qcolor",
}
# extra identifiers the known-good reference nodes actually use.
EXAMPLE_EXTRA_DATATYPES = {"str", "any"}

# methods that are safe to call on `self` from inside compute() (worker thread).
COMPUTE_SAFE_SELF_METHODS = {
    "is_compute_cancelled", "emit_stream", "pulse", "cancel_compute",
}

NOQA_RE = re.compile(r"#\s*noqa(?::\s*([A-Z0-9,\s]+))?", re.IGNORECASE)
ARTIFACT_RE = re.compile(r"\[cite:\s*\d+\]|#\s*(TODO|FIXME|XXX)\b", re.IGNORECASE)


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

# shorthand for the severity table
E, W, IN, X = Severity.ERROR, Severity.WARNING, Severity.INFO, Severity.OFF

# ───────────────────────────── diagnostics ────────────────────────────────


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


# ───────────────────────────── semantic model ─────────────────────────────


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
    node: ast.FunctionDef
    lineno: int
    calls: list[CallInfo] = field(default_factory=list)

    @property
    def call_tails(self) -> set[str]:
        return {c.tail for c in self.calls}

    def body_after_docstring(self) -> list[ast.stmt]:
        body = self.node.body
        if body and isinstance(body[0], ast.Expr) and isinstance(
            getattr(body[0], "value", None), ast.Constant
        ) and isinstance(body[0].value.value, str):
            return body[1:]
        return body


@dataclass
class RegisteredPort:
    name: Optional[str]
    role: Optional[str]          # INTERNAL / DISPLAY / BIDIRECTIONAL / INPUT / OUTPUT
    datatype: Optional[str]
    policy: Optional[str]        # ACTION / PASSIVE / STREAM_ONLY / TRANSIENT / debounced / None
    ctor: Optional[str]          # widget constructor name, if resolvable
    widget_attr: Optional[str]   # attribute name (no `self.`) if widget is `self.X`
    lineno: int


@dataclass
class GraphPort:
    name: Optional[str]
    datatype: Optional[str]
    lineno: int


@dataclass
class ClassInfo:
    name: str
    node: ast.ClassDef
    lineno: int
    bases: list[str]
    decorators: list[str]
    classvars: dict[str, ast.AnnAssign | ast.Assign]
    methods: dict[str, MethodInfo]
    kind: str                    # "node" | "widget" | "helper"
    base_kind: Optional[str]     # one of NODE_BASES if a node
    is_threaded: bool
    has_register_node: bool
    has_mirror_classattr: bool
    # enriched for nodes:
    widget_core_attr: str = "_widget_core"   # attr holding the WidgetCore instance
    widget_ctors: dict[str, str] = field(default_factory=dict)   # var -> ctor name
    registered: list[RegisteredPort] = field(default_factory=list)
    inputs: list[GraphPort] = field(default_factory=list)
    outputs: list[GraphPort] = field(default_factory=list)
    # inheritance (filled by resolve_inheritance):
    bases_resolved: list["ClassInfo"] = field(default_factory=list)
    is_abstract_base: bool = False   # a node base class others subclass, itself
                                     # not @register_node — skip "concrete" rules

    def method(self, name: str) -> Optional[MethodInfo]:
        return self.methods.get(name)

    def effective_method(self, name: str) -> Optional[MethodInfo]:
        """This class's method, or the first project-local base that defines it."""
        if name in self.methods:
            return self.methods[name]
        for base in self.bases_resolved:
            if name in base.methods:
                return base.methods[name]
        return None

    def effective_init_call_tails(self) -> set[str]:
        """Call tails from this __init__ unioned with every base __init__ — so a
        node whose set_node()/set_content_widget() lives in a shared base class
        is not falsely flagged for 'missing' it."""
        tails: set[str] = set()
        for ci in [self, *self.bases_resolved]:
            init = ci.methods.get("__init__")
            if init:
                tails |= init.call_tails
        return tails

    def effective_classvars(self) -> set[str]:
        names: set[str] = set()
        for ci in [self, *self.bases_resolved]:
            names |= set(ci.classvars)
        return names


@dataclass
class ProjectIndex:
    """Whole-project facts gathered in a pre-pass, so single-file rules can
    reason across module boundaries (custom types, widget classes, …)."""
    custom_types: set[str] = field(default_factory=set)       # lowercased names
    widget_classes: set[str] = field(default_factory=set)     # class names
    node_classes: set[str] = field(default_factory=set)
    class_kinds: dict[str, str] = field(default_factory=dict)  # name -> kind
    class_infos: dict[str, ClassInfo] = field(default_factory=dict)  # name -> info
    node_base_names: set[str] = field(default_factory=set)    # node classes used
                                                              # as a base elsewhere


@dataclass
class FileModel:
    path: str
    source: str
    lines: list[str]
    tree: ast.Module
    classes: list[ClassInfo]
    module_mirror_lines: list[int]   # line numbers of module-level `__mirror__ =`
    noqa: dict[int, Optional[set[str]]]   # line -> codes set, or None for "all"
    imports: set[str] = field(default_factory=set)   # imported bare names
    project: Optional[ProjectIndex] = None           # set after the project pass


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


_WIDGET_SUFFIXES = ("Widget", "Button", "Picker", "PlotWidget", "Line", "Bar")


def looks_like_widget_ctor(name: Optional[str]) -> bool:
    if not name:
        return False
    short = last_segment(name) or ""
    if len(short) >= 2 and short[0] == "Q" and short[1].isupper():
        return True
    if short.endswith(_WIDGET_SUFFIXES):
        return True
    return short in {"SeparatorLine"}


# ───────────────────────────── model builder ──────────────────────────────


def _collect_calls(fn: ast.FunctionDef) -> list[CallInfo]:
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


def _classify(bases: list[str], decorators: list[str],
              has_mirror: bool) -> tuple[str, Optional[str], bool]:
    base_kind = next((b for b in bases if b in NODE_BASES), None)
    is_node = base_kind is not None or "register_node" in {
        last_segment(d) for d in decorators
    }
    if is_node:
        is_threaded = any(b in THREADED_BASES for b in bases)
        return "node", base_kind, is_threaded
    is_widget = has_mirror or any(
        (last_segment(b) or "").startswith("Q") or
        (last_segment(b) or "").endswith(("Widget", "PlotWidget")) or
        last_segment(b) == "CompositeValueWidget"
        for b in bases
    )
    return ("widget" if is_widget else "helper"), None, False


def _build_class(cd: ast.ClassDef) -> ClassInfo:
    bases = [dotted_name(b) or "" for b in cd.bases]
    decorators = [dotted_name(d) or "" for d in cd.decorator_list]

    classvars: dict[str, Any] = {}
    has_mirror = False
    for stmt in cd.body:
        if isinstance(stmt, ast.AnnAssign) and isinstance(stmt.target, ast.Name):
            classvars[stmt.target.id] = stmt
            if stmt.target.id == "__mirror__":
                has_mirror = True
        elif isinstance(stmt, ast.Assign):
            for t in stmt.targets:
                if isinstance(t, ast.Name):
                    classvars.setdefault(t.id, stmt)
                    if t.id == "__mirror__":
                        has_mirror = True

    methods: dict[str, MethodInfo] = {}
    for stmt in cd.body:
        if isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef)):
            methods[stmt.name] = MethodInfo(
                name=stmt.name, node=stmt, lineno=stmt.lineno,
                calls=_collect_calls(stmt),
            )

    kind, base_kind, is_threaded = _classify(bases, decorators, has_mirror)
    ci = ClassInfo(
        name=cd.name, node=cd, lineno=cd.lineno, bases=bases,
        decorators=decorators, classvars=classvars, methods=methods,
        kind=kind, base_kind=base_kind, is_threaded=is_threaded,
        has_register_node="register_node" in {last_segment(d) for d in decorators},
        has_mirror_classattr=has_mirror,
    )
    return ci


def _resolve_widget_ctor(expr: ast.AST, widget_ctors: dict[str, str]) -> Optional[str]:
    """Resolve the constructor name behind a widget expression in register_widget."""
    if isinstance(expr, ast.Call):
        return last_segment(dotted_name(expr.func))
    if isinstance(expr, ast.Attribute) and isinstance(expr.value, ast.Name) \
            and expr.value.id == "self":
        return widget_ctors.get(expr.attr)
    if isinstance(expr, ast.Name):
        return widget_ctors.get(expr.id)
    return None


def _widget_attr(expr: ast.AST) -> Optional[str]:
    if isinstance(expr, ast.Attribute) and isinstance(expr.value, ast.Name) \
            and expr.value.id == "self":
        return expr.attr
    return None


def _enrich_node(ci: ClassInfo, project: Optional[ProjectIndex]) -> None:
    """Populate widget_core_attr / widget_ctors / registered ports / graph ports.

    `project`, when supplied, lets ctor resolution recognise widget classes
    defined elsewhere in the project (not just Q*/`*Widget` heuristics)."""
    init = ci.method("__init__")
    proj_widgets = project.widget_classes if project else set()

    def _is_widget_ctor(name: Optional[str]) -> bool:
        return looks_like_widget_ctor(name) or (
            last_segment(name) in proj_widgets if name else False
        )

    if init:
        for stmt in ast.walk(init.node):
            if not (isinstance(stmt, ast.Assign) and isinstance(stmt.value, ast.Call)):
                continue
            ctor = last_segment(dotted_name(stmt.value.func))
            # detect which attribute holds the WidgetCore instance
            if ctor == "WidgetCore":
                for tgt in stmt.targets:
                    if isinstance(tgt, ast.Attribute) and isinstance(
                            tgt.value, ast.Name) and tgt.value.id == "self":
                        ci.widget_core_attr = tgt.attr
            if not _is_widget_ctor(ctor):
                continue
            for tgt in stmt.targets:
                if isinstance(tgt, ast.Attribute) and isinstance(tgt.value, ast.Name) \
                        and tgt.value.id == "self":
                    ci.widget_ctors[tgt.attr] = ctor or ""
                elif isinstance(tgt, ast.Name):
                    ci.widget_ctors[tgt.id] = ctor or ""

    # register_widget / add_input / add_output calls across all methods
    for m in ci.methods.values():
        for c in m.calls:
            tail = c.tail
            if tail == "register_widget":
                args = c.node.args
                kw = keyword_map(c.node)
                name = str_const(args[0]) if len(args) >= 1 else str_const(kw.get("name"))
                widget_expr = args[1] if len(args) >= 2 else kw.get("widget")
                role = last_segment(dotted_name(kw.get("role")))
                dt = str_const(kw.get("datatype"))
                pol = kw.get("policy")
                if isinstance(pol, ast.Call):
                    policy = last_segment(dotted_name(pol.func))
                else:
                    policy = last_segment(dotted_name(pol)) if pol is not None else None
                ctor = _resolve_widget_ctor(widget_expr, ci.widget_ctors) if widget_expr else None
                ci.registered.append(RegisteredPort(
                    name=name, role=role, datatype=dt, policy=policy,
                    ctor=ctor, widget_attr=_widget_attr(widget_expr) if widget_expr else None,
                    lineno=c.lineno,
                ))
            elif tail in ("add_input", "add_output"):
                args = c.node.args
                kw = keyword_map(c.node)
                name = str_const(args[0]) if len(args) >= 1 else None
                dt = None
                if len(args) >= 2:
                    dt = str_const(args[1])
                if dt is None:
                    dt = str_const(kw.get("datatype"))
                port = GraphPort(name=name, datatype=dt, lineno=c.lineno)
                (ci.inputs if tail == "add_input" else ci.outputs).append(port)


def _collect_imports(tree: ast.Module) -> set[str]:
    names: set[str] = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                names.add((alias.asname or alias.name).split(".")[0])
        elif isinstance(node, ast.ImportFrom):
            for alias in node.names:
                names.add(alias.asname or alias.name)
    return names


def build_project_index(file_models: list[FileModel]) -> ProjectIndex:
    """Pre-pass over every file: gather custom port types, class kinds, and a
    name->ClassInfo map so single-file rules can reason across modules."""
    idx = ProjectIndex()
    for fm in file_models:
        for c in fm.classes:
            idx.class_kinds[c.name] = c.kind
            idx.class_infos[c.name] = c
            if c.kind == "widget":
                idx.widget_classes.add(c.name)
            elif c.kind == "node":
                idx.node_classes.add(c.name)
        for node in ast.walk(fm.tree):
            if isinstance(node, ast.Call) and \
                    (dotted_name(node.func) or "").endswith("PortRegistry.register"):
                kw = keyword_map(node)
                nm = str_const(kw.get("name"))
                if nm is None and node.args:
                    nm = str_const(node.args[0])
                if nm:
                    idx.custom_types.add(nm.lower())
    # a node class is an "abstract base" candidate if some other node subclasses it
    for fm in file_models:
        for c in fm.classes:
            if c.kind != "node":
                continue
            for b in c.bases:
                if b in idx.node_classes and b != c.name:
                    idx.node_base_names.add(b)
    return idx


def resolve_inheritance(file_models: list[FileModel],
                        project: ProjectIndex) -> None:
    """Second project pass: link each node class to its project-local node base
    classes (recursively) and mark abstract bases. Must run after every file is
    in `project.class_infos`."""
    def collect(ci: ClassInfo, seen: set[str]) -> list[ClassInfo]:
        out: list[ClassInfo] = []
        for b in ci.bases:
            base = project.class_infos.get(b)
            if base is None or base.kind != "node" or base.name in seen:
                continue
            seen.add(base.name)
            out.append(base)
            out.extend(collect(base, seen))
        return out

    for fm in file_models:
        for c in fm.classes:
            if c.kind != "node":
                continue
            c.bases_resolved = collect(c, {c.name})
            c.is_abstract_base = (
                c.name in project.node_base_names and not c.has_register_node
            )


def enrich_file(fm: FileModel, project: Optional[ProjectIndex]) -> None:
    """Second model-building phase: project-aware enrichment of node classes."""
    fm.project = project
    for c in fm.classes:
        if c.kind == "node":
            _enrich_node(c, project)


def build_file_model(path: str) -> tuple[Optional[FileModel], Optional[Diagnostic]]:
    try:
        source = Path(path).read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        return None, Diagnostic(path, 0, 0, "WV000", Severity.ERROR,
                                f"could not read file: {exc}")
    try:
        tree = ast.parse(source, filename=path)
    except SyntaxError as exc:
        return None, Diagnostic(path, exc.lineno or 0, (exc.offset or 1) - 1,
                                "WV000", Severity.ERROR,
                                f"syntax error: {exc.msg}")
    lines = source.splitlines()

    # noqa map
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

    classes = [_build_class(n) for n in tree.body if isinstance(n, ast.ClassDef)]

    module_mirror_lines: list[int] = []
    for stmt in tree.body:
        if isinstance(stmt, ast.Assign):
            for t in stmt.targets:
                if isinstance(t, ast.Name) and t.id == "__mirror__":
                    module_mirror_lines.append(stmt.lineno)

    return FileModel(path=path, source=source, lines=lines, tree=tree,
                     classes=classes, module_mirror_lines=module_mirror_lines,
                     noqa=noqa, imports=_collect_imports(tree)), None

