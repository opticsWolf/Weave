#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

weave_lint.node.model — semantic model used by every node rule.

Node-domain data layer: constants, the dataclasses that describe a parsed
file (FileModel, ClassInfo, …), and the model-builder pipeline (parse →
classify → enrich → resolve inheritance). The domain-neutral pieces
(Severity/Mode, Diagnostic, CallInfo/MethodInfo, AST helpers, noqa parsing)
live in ``weave_lint.common`` and are re-exported here so the rules module
keeps a single import source.

Nothing in here knows about the rule set, argparse, ruff, baselines, or
fixers — every other module in the domain imports from here.
"""
from __future__ import annotations

import ast
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Optional

from weave_lint.common import (  # noqa: F401 — re-exported for rules/fixers
    ARTIFACT_RE,
    NOQA_RE,
    CallInfo,
    Diagnostic,
    E,
    IN,
    MODE_BY_NAME,
    MethodInfo,
    Mode,
    Severity,
    W,
    X,
    build_noqa_map,
    collect_calls as _collect_calls,
    dotted_name,
    is_truthy_const,
    keyword_map,
    last_segment,
    str_const,
)


# ───────────────────────────── constants ──────────────────────────────────

NODE_BASES = {"ActiveNode", "ManualNode", "ThreadedNode", "ThreadedManualNode"}
THREADED_BASES = {"ThreadedNode", "ThreadedManualNode"}

# Declarative nodes (weave.spec): a NodeDef subclass declares its ports
# and controls as data; the canvas host generates the Qt class.  The
# model reads those declarations so the same port / signature / version
# rules apply, and the boilerplate rules (which check code the host now
# writes) are skipped — see rules.SPEC_EXEMPT.
SPEC_BASES = {"NodeDef"}
SPEC_THREADED_EXECUTIONS = {"THREADED", "THREADED_MANUAL"}

#: Control kind (spec class name) → (datatype, widget class the Qt
#: renderer binds).  Mirrors weave.widgetcore.spec_render.WIDGET_FOR_KIND
#: — a test keeps the two in step — so a state signature can be computed
#: without importing Qt.
SPEC_CONTROLS: dict[str, tuple[Optional[str], str]] = {
    "Float": ("float", "QDoubleSpinBox"),
    "Int": ("int", "QSpinBox"),
    "Bool": ("bool", "QCheckBox"),
    "Choice": ("string", "QComboBox"),
    "Text": ("string", "QLineEdit"),
    "Path": ("string", "PathPickerWidget"),
    "Markdown": ("string", "MarkdownWidget"),
    "Code": ("string", "CodeWidget"),
    "Tree": ("any", "TreeChoiceWidget"),
    "Table": ("list", "TableValueWidget"),
    "TextList": ("list", "TextListWidget"),
    "PermissionTree": ("list", "PermissionFileTreeWidget"),
    "Display": ("string", "QLabel"),
    "Progress": ("float", "QProgressBar"),
    "Action": (None, "SyncButton"),
}
SPEC_VALUE_CONTROLS = {"Float", "Int", "Bool", "Choice", "Text", "Path", "Markdown", "Code", "Tree", "Table",
                       "TextList", "PermissionTree"}
#: Value controls debounced unless the declaration says otherwise.
SPEC_DEFAULT_DEBOUNCE = {"Text": 300, "Path": 300, "Markdown": 300, "Code": 300}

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

# ───────────────────────────── semantic model ─────────────────────────────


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
    # project-local non-node bases (mixins such as a declarative node's
    # shared structure() hooks), in base order; searched by spec lookups:
    mixins_resolved: list["ClassInfo"] = field(default_factory=list)
    is_abstract_base: bool = False   # a node base class others subclass, itself
                                     # not @register_node — skip "concrete" rules
    is_spec: bool = False            # declarative weave.spec.NodeDef subclass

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


def _classify(bases: list[str], decorators: list[str],
              has_mirror: bool) -> tuple[str, Optional[str], bool]:
    spec_base = next((b for b in bases if last_segment(b) in SPEC_BASES), None)
    if spec_base is not None:
        return "node", last_segment(spec_base), False   # threading: see _enrich_spec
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
        is_spec=base_kind in SPEC_BASES,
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

    def collect_mixins(ci: ClassInfo, seen: set[str]) -> list[ClassInfo]:
        out: list[ClassInfo] = []
        for b in ci.bases:
            # NodeDef itself is a project class too: its defaults are not a
            # mixin's declarations.
            if b in SPEC_BASES or b in NODE_BASES:
                continue
            base = project.class_infos.get(b)
            if base is None or base.kind != "helper" or base.name in seen:
                continue
            seen.add(base.name)
            out.append(base)
            out.extend(collect_mixins(base, seen))
        return out

    for fm in file_models:
        for c in fm.classes:
            if c.kind != "node":
                continue
            c.bases_resolved = collect(c, {c.name})
            seen_mixins: set[str] = set()
            c.mixins_resolved = [m for ci in [c, *c.bases_resolved]
                                 for m in collect_mixins(ci, seen_mixins)]
            c.is_abstract_base = (
                c.name in project.node_base_names and not c.has_register_node
            )

    # A class deriving from a project-local NodeDef subclass is declarative
    # too, and inherits whatever ports / controls / execution it does not
    # redeclare.  Re-read its declarations now that its bases are known.
    for fm in file_models:
        for c in fm.classes:
            if c.kind == "node" and not c.is_spec and any(
                    b.is_spec for b in c.bases_resolved):
                c.is_spec = True
                c.base_kind = "NodeDef"
                c.inputs, c.outputs, c.registered = [], [], []
                _enrich_spec(c)


def spec_classvar(ci: ClassInfo, attr: str) -> Any:
    """*attr*'s declaration on *ci* or, failing that, a project-local mixin
    or its nearest spec base."""
    for candidate in [ci, *ci.mixins_resolved, *ci.bases_resolved]:
        stmt = candidate.classvars.get(attr)
        if stmt is not None:
            return stmt
    return None


def spec_method(ci: ClassInfo, name: str) -> Optional[MethodInfo]:
    """*name* as defined on *ci* or inherited from a project-local mixin or base."""
    for candidate in [ci, *ci.mixins_resolved, *ci.bases_resolved]:
        m = candidate.methods.get(name)
        if m is not None:
            return m
    return None


def _spec_items(ci: ClassInfo, attr: str) -> list[ast.Call]:
    """The call expressions in a ``inputs = (...)``-style class attribute."""
    stmt = spec_classvar(ci, attr)
    value = getattr(stmt, "value", None)
    if isinstance(value, (ast.Tuple, ast.List)):
        return [el for el in value.elts if isinstance(el, ast.Call)]
    return []


def _spec_name_arg(call: ast.Call, index: int, key: str) -> Optional[str]:
    if len(call.args) > index:
        return str_const(call.args[index])
    return str_const(keyword_map(call).get(key))


def _enrich_spec(ci: ClassInfo) -> None:
    """Fill ports / registered bindings from a NodeDef's declarations.

    Produces the same RegisteredPort records a hand-written node with the
    same shape yields from its register_widget() calls, so the signature
    and port rules need no spec-specific branch.
    """
    execution = spec_classvar(ci, "execution")
    ci.is_threaded = last_segment(dotted_name(getattr(execution, "value", None))) \
        in SPEC_THREADED_EXECUTIONS

    for attr, ports in (("inputs", ci.inputs), ("outputs", ci.outputs)):
        for call in _spec_items(ci, attr):
            ports.append(GraphPort(
                name=_spec_name_arg(call, 0, "name"),
                datatype=_spec_name_arg(call, 1, "datatype") or "any",
                lineno=call.lineno))

    input_names = {p.name for p in ci.inputs}
    for call in _spec_items(ci, "controls"):
        kind = last_segment(dotted_name(call.func)) or ""
        if kind not in SPEC_CONTROLS:
            continue                       # Separator / Heading / unknown
        datatype, ctor = SPEC_CONTROLS[kind]
        name = _spec_name_arg(call, 0, "name")
        kw = keyword_map(call)
        if kind == "Text" and is_truthy_const(kw.get("multiline")):
            ctor = "QTextEdit"             # spec_render._text's text box
        if kind == "Action":
            role = None                    # the button contract decides
        elif kind not in SPEC_VALUE_CONTROLS:
            role = "DISPLAY"
        else:
            role = "BIDIRECTIONAL" if name in input_names else "INTERNAL"
        debounce = kw.get("debounce_ms")
        if debounce is None:
            debounced = kind in SPEC_DEFAULT_DEBOUNCE
        else:
            debounced = is_truthy_const(debounce)
        ci.registered.append(RegisteredPort(
            name=name, role=role, datatype=datatype,
            policy="debounced" if debounced and kind in SPEC_VALUE_CONTROLS else None,
            ctor=ctor, widget_attr=None, lineno=call.lineno))


def enrich_file(fm: FileModel, project: Optional[ProjectIndex]) -> None:
    """Second model-building phase: project-aware enrichment of node classes."""
    fm.project = project
    for c in fm.classes:
        if c.kind == "node":
            if c.is_spec:
                _enrich_spec(c)
            else:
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
    noqa = build_noqa_map(lines)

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

