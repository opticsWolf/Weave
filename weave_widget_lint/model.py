#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
weave_widget_lint.model — semantic model used by every rule.

Pure data layer: constants, severity / mode enums, the Diagnostic record,
dataclasses describing a parsed file (FileModel, WidgetInfo, MirrorInfo, …),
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

# The recommended base for ~95% of custom value-bearing widgets (§12.2).
COMPOSITE_BASE = "CompositeValueWidget"

# Qt base classes that are *not* widgets — a class deriving from these is a
# model/object/thread, not something WidgetCore embeds. Keeps NumpyTableModel,
# validators, etc. out of the widget rule set.
NON_WIDGET_Q_BASES = {
    "QObject", "QThread", "QRunnable", "QAbstractTableModel",
    "QAbstractListModel", "QAbstractItemModel", "QStandardItemModel",
    "QSortFilterProxyModel", "QValidator", "QSyntaxHighlighter",
    "QTextDocument", "QTimer", "QSettings", "QAbstractItemDelegate",
    "QStyledItemDelegate", "QItemDelegate",
}

# Known signal attributes contributed by framework widget base classes, so
# contract signal-name checks don't false-positive on inherited signals.
BASE_CLASS_SIGNALS = {
    COMPOSITE_BASE: {"value_changed"},
}

# Common built-in Qt widget signals. A MirrorContract may legitimately name
# one of these (e.g. action_signal="clicked") without the class re-declaring
# it, so contract signal-name checks must treat them as known.
QT_BUILTIN_SIGNALS = {
    "clicked", "pressed", "released", "toggled", "triggered",
    "textChanged", "textEdited", "editingFinished", "returnPressed",
    "valueChanged", "stateChanged", "currentIndexChanged",
    "currentTextChanged", "currentChanged", "activated", "highlighted",
    "selectionChanged", "cursorPositionChanged", "sliderMoved",
    "rangeChanged", "dateChanged", "timeChanged", "dateTimeChanged",
}

# §12.1 / §13: keys a MirrorContract may legitimately declare.
MIRROR_VALUE_KEYS = {"read_value", "write_value", "value_signal"}
MIRROR_ACTION_KEYS = {"action_signal"}
MIRROR_ALL_KEYS = {
    "clone", "read_value", "write_value", "value_signal", "action_signal",
    "display_properties", "default_role", "default_datatype",
    "suppress_on_write", "shared_model",
}

# names that look like decorative / structural scenery (§14).
DECORATIVE_NAME_RE = re.compile(r"(Separator|Divider|Header|Line|Spacer|Rule)",
                                re.IGNORECASE)

# button-ish Qt bases — a widget whose value is a presentation label (§13).
ACTION_Q_BASES = {"QPushButton", "QToolButton", "QCommandLinkButton"}

NOQA_RE = re.compile(r"#\s*noqa(?::\s*([A-Z0-9,\s]+))?", re.IGNORECASE)
ARTIFACT_RE = re.compile(r"\[cite:\s*\d+\]|#\s*(TODO|FIXME|XXX)\b", re.IGNORECASE)
CITE_RE = re.compile(r" *\[cite:\s*\d+\]")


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
    func: str               # dotted name, e.g. "self.line_edit.textChanged.connect"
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
class MirrorInfo:
    """A resolved `__mirror__ = MirrorContract(...)` assignment."""
    node: ast.Call                       # the MirrorContract(...) call
    lineno: int
    col: int
    module_level: bool                   # True => declared outside a class body
    keywords: dict[str, ast.AST] = field(default_factory=dict)

    def has(self, key: str) -> bool:
        return key in self.keywords


@dataclass
class WidgetInfo:
    name: str
    node: ast.ClassDef
    lineno: int
    bases: list[str]
    decorators: list[str]
    methods: dict[str, MethodInfo]
    signals: set[str]                    # class-level Qt Signal attribute names
    user_properties: set[str]            # Property(..., user=True) attr names
    plain_properties: set[str]           # any Property(...) attr names
    init_self_attrs: set[str]            # `self.X = ...` names assigned in __init__
    inner_widget_attrs: dict[str, str]   # self.X -> ctor name, for widget-ish ctors
    mirror: Optional[MirrorInfo]
    kind: str                            # "widget" | "helper"
    # filled by resolve_inheritance:
    bases_resolved: list["WidgetInfo"] = field(default_factory=list)
    is_composite: bool = False           # CompositeValueWidget (direct/transitive)

    def method(self, name: str) -> Optional[MethodInfo]:
        return self.methods.get(name)

    def effective_method(self, name: str) -> Optional[MethodInfo]:
        if name in self.methods:
            return self.methods[name]
        for base in self.bases_resolved:
            if name in base.methods:
                return base.methods[name]
        return None

    def effective_signals(self) -> set[str]:
        out = set(self.signals)
        for base in self.bases_resolved:
            out |= base.signals
        for b in self.bases:
            out |= BASE_CLASS_SIGNALS.get(b, set())
        for base in self.bases_resolved:
            for b in base.bases:
                out |= BASE_CLASS_SIGNALS.get(b, set())
        # CompositeValueWidget contributes value_changed to every subclass
        if self.is_composite:
            out |= BASE_CLASS_SIGNALS[COMPOSITE_BASE]
        return out


@dataclass
class ProjectIndex:
    """Whole-project facts gathered in a pre-pass."""
    widget_names: set[str] = field(default_factory=set)
    class_infos: dict[str, WidgetInfo] = field(default_factory=dict)


@dataclass
class FileModel:
    path: str
    source: str
    lines: list[str]
    tree: ast.Module
    classes: list[WidgetInfo]
    module_mirror_lines: list[int]       # line numbers of module-level __mirror__
    noqa: dict[int, Optional[set[str]]]  # line -> codes set, or None for "all"
    project: Optional[ProjectIndex] = None


# ───────────────────────────── ast helpers ────────────────────────────────


def dotted_name(node: ast.AST | None) -> Optional[str]:
    """Best-effort dotted name for an expression used as a callable/attribute."""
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


_WIDGET_CTOR_SUFFIXES = ("Widget", "Button", "Picker", "Line", "Bar", "Edit",
                         "Box", "View", "Label", "Slider", "Frame", "Area")


def looks_like_widget_ctor(name: Optional[str]) -> bool:
    """True if `name` looks like a Qt / custom widget constructor."""
    short = last_segment(name) or ""
    if not short:
        return False
    if len(short) >= 2 and short[0] == "Q" and short[1].isupper() \
            and short not in NON_WIDGET_Q_BASES:
        return True
    return short.endswith(_WIDGET_CTOR_SUFFIXES)


def _self_attr(expr: ast.AST) -> Optional[str]:
    """`self.X` -> 'X', else None."""
    if isinstance(expr, ast.Attribute) and isinstance(expr.value, ast.Name) \
            and expr.value.id == "self":
        return expr.attr
    return None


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


def _mirror_from_assign(stmt: ast.AST, module_level: bool) -> Optional[MirrorInfo]:
    """Build a MirrorInfo from a `__mirror__ = MirrorContract(...)` assignment."""
    value = getattr(stmt, "value", None)
    targets: list[ast.AST] = []
    if isinstance(stmt, ast.Assign):
        targets = list(stmt.targets)
    elif isinstance(stmt, ast.AnnAssign):
        targets = [stmt.target]
    else:
        return None
    if not any(isinstance(t, ast.Name) and t.id == "__mirror__" for t in targets):
        return None
    if not isinstance(value, ast.Call):
        # __mirror__ assigned to something other than a call — still record it
        # so WVW301/304 can speak, but with no keywords.
        return MirrorInfo(node=ast.Call(func=ast.Name(id="?"), args=[], keywords=[]),
                          lineno=getattr(stmt, "lineno", 0),
                          col=getattr(stmt, "col_offset", 0),
                          module_level=module_level, keywords={})
    return MirrorInfo(node=value, lineno=value.lineno, col=value.col_offset,
                      module_level=module_level, keywords=keyword_map(value))


def _classify(bases: list[str], has_mirror: bool) -> str:
    """'widget' or 'helper'. Widgets are what WidgetCore embeds and mirrors."""
    for b in bases:
        short = last_segment(b) or ""
        if short == COMPOSITE_BASE:
            return "widget"
        if short in NON_WIDGET_Q_BASES:
            return "helper"
    if has_mirror:
        return "widget"
    for b in bases:
        short = last_segment(b) or ""
        if len(short) >= 2 and short[0] == "Q" and short[1].isupper():
            return "widget"
        if short.endswith(("Widget", "Button", "Picker")):
            return "widget"
    return "helper"


def _build_class(cd: ast.ClassDef) -> WidgetInfo:
    bases = [dotted_name(b) or "" for b in cd.bases]
    decorators = [dotted_name(d) or "" for d in cd.decorator_list]

    methods: dict[str, MethodInfo] = {}
    signals: set[str] = set()
    user_props: set[str] = set()
    plain_props: set[str] = set()
    mirror: Optional[MirrorInfo] = None

    for stmt in cd.body:
        if isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef)):
            methods[stmt.name] = MethodInfo(
                name=stmt.name, node=stmt, lineno=stmt.lineno,
                calls=_collect_calls(stmt),
            )
            continue
        if isinstance(stmt, (ast.Assign, ast.AnnAssign)):
            mi = _mirror_from_assign(stmt, module_level=False)
            if mi is not None:
                mirror = mi
            # class-level Signal / Property attributes
            value = getattr(stmt, "value", None)
            tgt_names: list[str] = []
            if isinstance(stmt, ast.Assign):
                tgt_names = [t.id for t in stmt.targets if isinstance(t, ast.Name)]
            elif isinstance(stmt, ast.AnnAssign) and isinstance(stmt.target, ast.Name):
                tgt_names = [stmt.target.id]
            if isinstance(value, ast.Call):
                callee = last_segment(dotted_name(value.func))
                if callee == "Signal":
                    signals.update(tgt_names)
                elif callee == "Property":
                    plain_props.update(tgt_names)
                    pkw = keyword_map(value)
                    if "user" in pkw and is_truthy_const(pkw["user"]):
                        user_props.update(tgt_names)

    # __init__ self-attribute assignments + inner widget constructors
    init_self_attrs: set[str] = set()
    inner_widgets: dict[str, str] = {}
    init = methods.get("__init__")
    if init:
        for n in ast.walk(init.node):
            if not isinstance(n, ast.Assign):
                continue
            for tgt in n.targets:
                attr = _self_attr(tgt)
                if attr is None:
                    continue
                init_self_attrs.add(attr)
                if isinstance(n.value, ast.Call):
                    ctor = last_segment(dotted_name(n.value.func))
                    if ctor and looks_like_widget_ctor(ctor):
                        inner_widgets[attr] = ctor

    kind = _classify(bases, has_mirror=mirror is not None)
    return WidgetInfo(
        name=cd.name, node=cd, lineno=cd.lineno, bases=bases,
        decorators=decorators, methods=methods, signals=signals,
        user_properties=user_props, plain_properties=plain_props,
        init_self_attrs=init_self_attrs, inner_widget_attrs=inner_widgets,
        mirror=mirror, kind=kind,
    )


def build_file_model(path: str) -> tuple[Optional[FileModel], Optional[Diagnostic]]:
    try:
        source = Path(path).read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        return None, Diagnostic(path, 0, 0, "WVW000", Severity.ERROR,
                                f"could not read file: {exc}")
    try:
        tree = ast.parse(source, filename=path)
    except SyntaxError as exc:
        return None, Diagnostic(path, exc.lineno or 0, (exc.offset or 1) - 1,
                                "WVW000", Severity.ERROR,
                                f"syntax error: {exc.msg}")
    lines = source.splitlines()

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
        if isinstance(stmt, (ast.Assign, ast.AnnAssign)):
            mi = _mirror_from_assign(stmt, module_level=True)
            if mi is not None:
                module_mirror_lines.append(mi.lineno)

    return FileModel(path=path, source=source, lines=lines, tree=tree,
                     classes=classes, module_mirror_lines=module_mirror_lines,
                     noqa=noqa), None


def build_project_index(file_models: list[FileModel]) -> ProjectIndex:
    idx = ProjectIndex()
    for fm in file_models:
        for c in fm.classes:
            idx.class_infos[c.name] = c
            if c.kind == "widget":
                idx.widget_names.add(c.name)
    return idx


def resolve_inheritance(file_models: list[FileModel],
                        project: ProjectIndex) -> None:
    """Link each widget to its project-local widget bases (recursively) and
    compute the `is_composite` flag (CompositeValueWidget, direct/transitive)."""
    def collect(ci: WidgetInfo, seen: set[str]) -> list[WidgetInfo]:
        out: list[WidgetInfo] = []
        for b in ci.bases:
            short = last_segment(b) or b
            base = project.class_infos.get(b) or project.class_infos.get(short)
            if base is None or base.name in seen:
                continue
            seen.add(base.name)
            out.append(base)
            out.extend(collect(base, seen))
        return out

    for fm in file_models:
        for c in fm.classes:
            c.bases_resolved = collect(c, {c.name})

    for fm in file_models:
        for c in fm.classes:
            direct = any((last_segment(b) or b) == COMPOSITE_BASE
                         for b in c.bases)
            via_base = any(
                any((last_segment(b) or b) == COMPOSITE_BASE for b in bc.bases)
                or bc.is_composite
                for bc in c.bases_resolved
            )
            # second pass settles transitive cases; cheap to recompute
            c.is_composite = direct or via_base
    # one more sweep so deep chains converge
    for _ in range(3):
        changed = False
        for fm in file_models:
            for c in fm.classes:
                if c.is_composite:
                    continue
                if any(bc.is_composite for bc in c.bases_resolved):
                    c.is_composite = True
                    changed = True
        if not changed:
            break


def enrich_file(fm: FileModel, project: Optional[ProjectIndex]) -> None:
    fm.project = project

