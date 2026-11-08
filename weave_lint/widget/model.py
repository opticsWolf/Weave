#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

weave_lint.widget.model — semantic model used by every widget rule.

Widget-domain data layer: constants, dataclasses describing a parsed file
(FileModel, WidgetInfo, MirrorInfo, …), and the model-builder pipeline
(parse → classify → enrich → resolve inheritance). The domain-neutral
pieces (Severity/Mode, Diagnostic, CallInfo/MethodInfo, AST helpers, noqa
parsing) live in ``weave_lint.common`` and are re-exported here so the
rules module keeps a single import source.

Nothing in here knows about the rule set, argparse, ruff, baselines, or
fixers — every other module in the domain imports from here.
"""
from __future__ import annotations

import ast
import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Optional

from weave_lint.common import (  # noqa: F401 — re-exported for rules/fixers
    ARTIFACT_RE,
    CITE_RE,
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
    "suppress_on_write", "shared_model", "sync_selection", "view_state_sync",
    "action_invoker", "default_policy",
}

# Qt meta properties every QWidget carries (QObject's objectName included).
# The mirror resolver falls back to these when a display property has no
# accessor pair, so a widget whose Qt surface is exactly QWidget (every
# CompositeValueWidget) can have its display_properties checked in full.
QWIDGET_PROPERTIES = frozenset({
    "acceptDrops", "accessibleDescription", "accessibleIdentifier",
    "accessibleName", "autoFillBackground", "baseSize", "childrenRect",
    "childrenRegion", "contextMenuPolicy", "cursor", "enabled", "focus",
    "focusPolicy", "font", "frameGeometry", "frameSize", "fullScreen",
    "geometry", "height", "inputMethodHints", "isActiveWindow",
    "layoutDirection", "locale", "maximized", "maximumHeight", "maximumSize",
    "maximumWidth", "minimized", "minimumHeight", "minimumSize",
    "minimumSizeHint", "minimumWidth", "modal", "mouseTracking",
    "normalGeometry", "objectName", "palette", "pos", "rect", "size",
    "sizeHint", "sizeIncrement", "sizePolicy", "statusTip", "styleSheet",
    "tabletTracking", "toolTip", "toolTipDuration", "updatesEnabled",
    "visible", "whatsThis", "width", "windowFilePath", "windowIcon",
    "windowIconText", "windowModality", "windowModified", "windowOpacity",
    "windowTitle", "x", "y",
})

# Bases whose Qt surface is exactly QWidget's: CompositeValueWidget adds
# only its USER `value` Property.
QWIDGET_SURFACE_BASES = {"QWidget", COMPOSITE_BASE}
COMPOSITE_PROPERTIES = frozenset({"value"})

# Qt item views: each brings selectionModel() and scroll bars.
ITEM_VIEW_Q_BASES = {
    "QAbstractItemView", "QTableView", "QTableWidget", "QTreeView",
    "QTreeWidget", "QListView", "QListWidget", "QColumnView", "QUndoView",
    "QHeaderView",
}
TREE_VIEW_Q_BASES = {"QTreeView", "QTreeWidget"}
TABLE_VIEW_Q_BASES = {"QTableView", "QTableWidget"}
# Everything with horizontalScrollBar() / verticalScrollBar().
SCROLL_AREA_Q_BASES = ITEM_VIEW_Q_BASES | {
    "QAbstractScrollArea", "QScrollArea", "QTextEdit", "QPlainTextEdit",
    "QTextBrowser", "QGraphicsView", "QMdiArea",
}
# The state names wire_view_state_sync knows; it ignores any other.
VIEW_STATE_NAMES = {"expanded", "collapsed", "horizontalScrollBar",
                    "verticalScrollBar", "headerDataChanged"}

# names that look like decorative / structural scenery (§14).
DECORATIVE_NAME_RE = re.compile(r"(Separator|Divider|Header|Line|Spacer|Rule)",
                                re.IGNORECASE)

# button-ish Qt bases — a widget whose value is a presentation label (§13).
ACTION_Q_BASES = {"QPushButton", "QToolButton", "QCommandLinkButton"}

# ───────────────────────────── semantic model ─────────────────────────────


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
    noqa = build_noqa_map(lines)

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

