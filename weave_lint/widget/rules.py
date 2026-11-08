#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

weave_widget_lint.rules — rule registry and rule implementations.

Every rule is a small function decorated with @rule(...) taking a FileModel
and a Reporter. Adding a rule means writing one function; no other module
in the package needs to change.

Rule codes (numeric WVWxxx) group by category:
  WVW1xx class structure / declaration   WVW2xx CompositeValueWidget contract
  WVW3xx MirrorContract declaration      WVW4xx action widgets
  WVW5xx decorative / structural         WVW6xx lifecycle & hygiene
"""
from __future__ import annotations

import ast
from dataclasses import dataclass
from typing import Callable, Iterable, Optional

from .. import layout
from .model import (
    # constants
    ACTION_Q_BASES,
    ARTIFACT_RE,
    COMPOSITE_BASE,
    COMPOSITE_PROPERTIES,
    DECORATIVE_NAME_RE,
    ITEM_VIEW_Q_BASES,
    MIRROR_ACTION_KEYS,
    MIRROR_VALUE_KEYS,
    QT_BUILTIN_SIGNALS,
    QWIDGET_PROPERTIES,
    QWIDGET_SURFACE_BASES,
    SCROLL_AREA_Q_BASES,
    TABLE_VIEW_Q_BASES,
    TREE_VIEW_Q_BASES,
    VIEW_STATE_NAMES,
    # severity / mode + shorthand
    Severity,
    Mode,
    E,
    W,
    IN,
    X,
    # diagnostic + semantic dataclasses
    Diagnostic,
    MirrorInfo,
    WidgetInfo,
    FileModel,
    # ast helpers
    _self_attr,
    dotted_name,
    is_truthy_const,
    last_segment,
    str_const,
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
        RULES[code] = RuleMeta(code, name, section,
                               {Mode.STRICT: strict, Mode.RELAXED: relaxed,
                                Mode.LOOSE: loose},
                               fn, heuristic)
        return fn
    return deco


def widgets(fm: FileModel) -> Iterable[WidgetInfo]:
    return (c for c in fm.classes if c.kind == "widget")


# helpers shared across rules ------------------------------------------------


def _calls_or_connects_notify(c: WidgetInfo) -> bool:
    """True if the class calls self._notify_value_changed() anywhere, or
    connects a signal to it. CompositeValueWidget subclasses must do one of
    these or the mirror appears dead (§12.2 / §18.6)."""
    for m in c.methods.values():
        for n in ast.walk(m.node):
            if isinstance(n, ast.Call):
                fn = dotted_name(n.func) or ""
                # direct call: self._notify_value_changed(...)
                if last_segment(fn) == "_notify_value_changed":
                    return True
                # connect(self._notify_value_changed)
                if fn.endswith(".connect"):
                    for a in n.args:
                        if last_segment(dotted_name(a)) == "_notify_value_changed":
                            return True
    return False


def _inner_signal_connects(c: WidgetInfo) -> list[tuple[str, str, ast.Call]]:
    """Every `self.X.<signal>.connect(<target>)` in the class.
    Returns (inner_attr, target_tail, call)."""
    out: list[tuple[str, str, ast.Call]] = []
    for m in c.methods.values():
        for n in ast.walk(m.node):
            if not (isinstance(n, ast.Call)
                    and (dotted_name(n.func) or "").endswith(".connect")):
                continue
            recv = dotted_name(n.func) or ""
            parts = recv.split(".")
            # self.X.<signal>.connect  -> parts = [self, X, signal, connect]
            if len(parts) >= 4 and parts[0] == "self":
                inner_attr = parts[1]
                target = last_segment(dotted_name(n.args[0])) if n.args else None
                out.append((inner_attr, target or "", n))
    return out


def _internal_sources_return_attrs(c: WidgetInfo) -> Optional[set[str]]:
    """Parse `_internal_signal_sources` and return the set of `self.X` attr
    names it returns in a list/tuple literal. None if the method is absent or
    not a simple literal return."""
    m = c.method("_internal_signal_sources")
    if not m:
        return None
    attrs: set[str] = set()
    found_return = False
    for n in ast.walk(m.node):
        if isinstance(n, ast.Return) and isinstance(n.value, (ast.List, ast.Tuple)):
            found_return = True
            for el in n.value.elts:
                a = _self_attr(el)
                if a:
                    attrs.add(a)
    return attrs if found_return else None


def _emits_signal(c: WidgetInfo, signal: str) -> bool:
    """True if the class contains `self.<signal>.emit(...)` anywhere."""
    for m in c.methods.values():
        for n in ast.walk(m.node):
            if isinstance(n, ast.Call):
                fn = dotted_name(n.func) or ""
                if fn == f"self.{signal}.emit":
                    return True
    return False


def _clone_lambda(mirror: MirrorInfo) -> Optional[ast.Lambda]:
    cl = mirror.keywords.get("clone")
    return cl if isinstance(cl, ast.Lambda) else None


def _mirror_signal_names(mirror: MirrorInfo) -> list[tuple[str, str]]:
    """Every signal name a contract references, as (key, signal_name)."""
    out: list[tuple[str, str]] = []
    for key in ("value_signal", "action_signal"):
        s = str_const(mirror.keywords.get(key))
        if s:
            out.append((key, s))
    dp = mirror.keywords.get("display_properties")
    if isinstance(dp, (ast.List, ast.Tuple)):
        for el in dp.elts:
            if isinstance(el, (ast.List, ast.Tuple)) and len(el.elts) >= 2:
                sig = str_const(el.elts[1])
                if sig:
                    out.append(("display_properties", sig))
    return out


# ═══════════════════ WVW1xx — class structure & declaration ════════════════


def _exposes_value_surface(c: WidgetInfo) -> bool:
    """Heuristic: does this widget look like it carries a logical value?
    Deliberately narrow — a generic `*_changed` state signal (e.g.
    `diff_mode_changed`) is not enough; we require the canonical
    `value_changed` signal, a USER property, or value accessor methods."""
    if c.is_composite or c.user_properties:
        return True
    if "value_changed" in c.signals:
        return True
    method_names = set(c.methods)
    return bool(method_names & {"get_value", "set_value", "value",
                                "_read", "_write"})


@rule("WVW101", "custom value widget has neither a MirrorContract nor a "
                "CompositeValueWidget base", "§12.1", IN, IN, X, heuristic=True)
def wvw101(fm, r):
    for c in widgets(fm):
        if c.is_composite or c.mirror is not None:
            continue
        if c.user_properties:
            continue  # auto-synthesis from a USER property still works (§12.1)
        if not _exposes_value_surface(c):
            continue
        r.emit(c.lineno, c.node.col_offset,
               f"'{c.name}' looks like a value-bearing widget but declares no "
               f"__mirror__ and is not a CompositeValueWidget — the mirror "
               f"resolver may not be able to sync it into dock panels (§12.1)")


@rule("WVW102", "widget __init__ does not accept a `parent` parameter",
      "§12.2", W, IN, X, heuristic=True)
def wvw102(fm, r):
    for c in widgets(fm):
        # only meaningful for widgets the panel system actually clones —
        # internal sub-components (e.g. a gutter pane) are always parented by
        # construction and never mirrored.
        if not (c.is_composite or c.mirror is not None):
            continue
        init = c.method("__init__")
        if not init:
            continue
        argnames = {a.arg for a in init.node.args.args}
        argnames |= {a.arg for a in init.node.args.kwonlyargs}
        if "parent" not in argnames:
            r.emit(init.lineno, 0,
                   f"'{c.name}.__init__' has no `parent` parameter — Qt "
                   f"parenting and the mirror clone factory both rely on it")


def _is_guard_clause(stmt: ast.stmt) -> bool:
    """A leading `if <cond>: raise ...` validation guard — permitted to
    precede super().__init__() (§12.2 allows the single raise-guard case)."""
    if not isinstance(stmt, ast.If):
        return False
    body_ok = bool(stmt.body) and all(isinstance(s, ast.Raise) for s in stmt.body)
    else_ok = all(isinstance(s, ast.Raise) for s in stmt.orelse)
    return body_ok and else_ok


@rule("WVW103", "super().__init__() must be the first statement of __init__",
      "§12.2", E, E, E)
def wvw103(fm, r):
    for c in widgets(fm):
        init = c.method("__init__")
        if not init:
            continue
        body = init.body_after_docstring()
        # skip any leading raise-guard clauses
        i = 0
        while i < len(body) and _is_guard_clause(body[i]):
            i += 1
        rest = body[i:]
        ok = False
        if rest and isinstance(rest[0], ast.Expr) \
                and isinstance(rest[0].value, ast.Call):
            ok = dotted_name(rest[0].value.func) == "super.__init__"
        if not ok:
            ln = rest[0].lineno if rest else (body[0].lineno if body
                                              else init.lineno)
            r.emit(ln, 0,
                   f"'{c.name}.__init__' must call super().__init__(...) as its "
                   f"first statement (only leading `if ...: raise` validation "
                   f"guards may precede it)")


@rule("WVW104", "widget __init__ never forwards `parent` to super().__init__()",
      "§12.2", W, W, IN)
def wvw104(fm, r):
    for c in widgets(fm):
        init = c.method("__init__")
        if not init:
            continue
        argnames = {a.arg for a in init.node.args.args}
        argnames |= {a.arg for a in init.node.args.kwonlyargs}
        if "parent" not in argnames:
            continue  # WVW102 already covers the missing-parameter case
        forwards = False
        for n in ast.walk(init.node):
            if isinstance(n, ast.Call) and dotted_name(n.func) == "super.__init__":
                for a in n.args:
                    if isinstance(a, ast.Name) and a.id == "parent":
                        forwards = True
                for kw in n.keywords:
                    if isinstance(kw.value, ast.Name) and kw.value.id == "parent":
                        forwards = True
        if not forwards:
            r.emit(init.lineno, 0,
                   f"'{c.name}.__init__' accepts `parent` but never forwards it "
                   f"to super().__init__(...) — the widget is created unparented")


# ═══════════════════ WVW2xx — CompositeValueWidget contract ════════════════


@rule("WVW201", "CompositeValueWidget subclass does not implement _read()",
      "§12.2", E, E, E)
def wvw201(fm, r):
    for c in widgets(fm):
        if not c.is_composite:
            continue
        if c.effective_method("_read") is None:
            r.emit(c.lineno, c.node.col_offset,
                   f"'{c.name}' subclasses CompositeValueWidget but never "
                   f"implements _read() — the base raises NotImplementedError")


@rule("WVW202", "CompositeValueWidget subclass does not implement _write()",
      "§12.2", E, E, E)
def wvw202(fm, r):
    for c in widgets(fm):
        if not c.is_composite:
            continue
        if c.effective_method("_write") is None:
            r.emit(c.lineno, c.node.col_offset,
                   f"'{c.name}' subclasses CompositeValueWidget but never "
                   f"implements _write() — the base raises NotImplementedError")


@rule("WVW203", "CompositeValueWidget subclass never reaches "
                "_notify_value_changed", "§12.2 / §18.6", W, W, IN,
      heuristic=True)
def wvw203(fm, r):
    for c in widgets(fm):
        if not c.is_composite:
            continue
        # only meaningful for widgets with editable inner widgets — i.e. those
        # that connect inner-widget signals at all. A genuinely read-only
        # display widget (NumpyTableWidget) connects nothing and is exempt.
        if not _inner_signal_connects(c):
            continue
        if not _calls_or_connects_notify(c):
            r.emit(c.lineno, c.node.col_offset,
                   f"'{c.name}' wires inner-widget signals but never calls or "
                   f"connects self._notify_value_changed — user edits will not "
                   f"propagate and the mirror appears dead (§18.6)")


@rule("WVW204", "CompositeValueWidget subclass overrides set_value() instead "
                "of _write()", "§12.2 / §18.7", W, IN, X, heuristic=True)
def wvw204(fm, r):
    for c in widgets(fm):
        if not c.is_composite:
            continue
        if "set_value" in c.methods:
            r.emit(c.methods["set_value"].lineno, 0,
                   f"'{c.name}' overrides set_value() — this bypasses the base "
                   f"class dedup and signal-blocking; override _write() "
                   f"instead. To skip the dedup for a value with no scalar "
                   f"equality (ndarray, DataFrame) override _values_equal() "
                   f"— that hook exists so the write path does not get "
                   f"copied.")


@rule("WVW205", "inner widget connected to _notify_value_changed is missing "
                "from _internal_signal_sources()", "§12.2", W, W, IN,
      heuristic=True)
def wvw205(fm, r):
    for c in widgets(fm):
        if not c.is_composite:
            continue
        sources = _internal_sources_return_attrs(c)
        if sources is None:
            continue  # method absent or non-literal — can't reason precisely
        for inner_attr, target, call in _inner_signal_connects(c):
            if target == "_notify_value_changed" and inner_attr not in sources:
                r.emit(call.lineno, call.col_offset,
                       f"'{c.name}': self.{inner_attr} is connected directly to "
                       f"_notify_value_changed but is not returned by "
                       f"_internal_signal_sources() — programmatic set_value() "
                       f"writes will feed back and emit twice")


@rule("WVW206", "_read/_write/_internal_signal_sources calls self.set_value()",
      "§12.2", W, W, W, heuristic=True)
def wvw206(fm, r):
    hooks = ("_read", "_write", "_internal_signal_sources")
    for c in widgets(fm):
        if not c.is_composite:
            continue
        for hook in hooks:
            m = c.method(hook)
            if not m:
                continue
            for cl in m.calls:
                if cl.func in ("self.set_value", "self.set_path",
                               "self.set_markdown", "self.set_code"):
                    r.emit(cl.lineno, cl.col,
                           f"'{c.name}.{hook}' calls {cl.func}() — re-entering "
                           f"the public write path from a contract hook risks "
                           f"infinite recursion; mutate inner widgets directly")


@rule("WVW207", "CompositeValueWidget subclass re-declares value_changed / "
                "value", "§12.2", W, IN, X)
def wvw207(fm, r):
    for c in widgets(fm):
        if not c.is_composite:
            continue
        if "value_changed" in c.signals:
            r.emit(c.lineno, c.node.col_offset,
                   f"'{c.name}' re-declares the `value_changed` Signal — it is "
                   f"inherited from CompositeValueWidget; shadowing it can "
                   f"detach the mirror's canonical change signal")
        if "value" in c.plain_properties:
            r.emit(c.lineno, c.node.col_offset,
                   f"'{c.name}' re-declares the `value` Property — it is "
                   f"inherited from CompositeValueWidget; redefining it can "
                   f"break the mirror engine's USER-property auto-synthesis")


# ═══════════════════ WVW3xx — MirrorContract declaration ═══════════════════


@rule("WVW301", "__mirror__ must be a class attribute, not module-level",
      "§12.1 / §14 / §18.8", E, E, E)
def wvw301(fm, r):
    for ln in fm.module_mirror_lines:
        r.emit(ln, 0,
               "module-level `__mirror__ = ...` — resolve_mirror_contract() "
               "looks up cls.__dict__['__mirror__'] and walks the MRO; a "
               "module-level binding is invisible and the widget falls back "
               "to a generic clone (§18.8)")


@rule("WVW302", "__mirror__ clone lambda reads an attribute never assigned in "
                "__init__", "§14 / §18.8", W, W, W, heuristic=True)
def wvw302(fm, r):
    for c in widgets(fm):
        if c.mirror is None or c.mirror.module_level:
            continue
        lam = _clone_lambda(c.mirror)
        if lam is None or not lam.args.args:
            continue
        src_param = lam.args.args[0].arg
        method_names = set(c.methods)
        for base in c.bases_resolved:
            method_names |= set(base.methods)
        known_attrs = set(c.init_self_attrs)
        for base in c.bases_resolved:
            known_attrs |= base.init_self_attrs
        for n in ast.walk(lam.body):
            # bare attribute access src._foo  (NOT src.foo() method call)
            if not (isinstance(n, ast.Attribute)
                    and isinstance(n.value, ast.Name)
                    and n.value.id == src_param):
                continue
            attr = n.attr
            # only private attributes — public ones are commonly inherited and
            # would produce false positives.
            if not attr.startswith("_"):
                continue
            if attr in method_names or attr in known_attrs:
                continue
            r.emit(getattr(n, "lineno", c.mirror.lineno),
                   getattr(n, "col_offset", 0),
                   f"'{c.name}': clone lambda reads {src_param}.{attr} but "
                   f"'{attr}' is never assigned in __init__ — clone() will "
                   f"raise AttributeError and the manager silently falls back "
                   f"to a vanilla widget")


@rule("WVW303", "CompositeValueWidget subclass declares read_value/write_value "
                "in __mirror__", "§12.2 / §18.7", E, W, X, heuristic=True)
def wvw303(fm, r):
    for c in widgets(fm):
        if not c.is_composite or c.mirror is None:
            continue
        offenders = [k for k in ("read_value", "write_value", "value_signal")
                     if c.mirror.has(k)]
        if offenders:
            r.emit(c.mirror.lineno, c.mirror.col,
                   f"'{c.name}' is a CompositeValueWidget but its __mirror__ "
                   f"declares {', '.join(offenders)} — value sync already "
                   f"flows through the inherited USER `value` property; "
                   f"declare `clone` only (§18.7)")


@rule("WVW304", "__mirror__ declares no clone factory", "§12.1 / §14",
      W, W, IN)
def wvw304(fm, r):
    for c in widgets(fm):
        if c.mirror is None or c.mirror.module_level:
            continue
        if not c.mirror.has("clone"):
            r.emit(c.mirror.lineno, c.mirror.col,
                   f"'{c.name}': __mirror__ declares no `clone` factory — the "
                   f"panel system cannot clone this widget into a dock mirror "
                   f"and will fall back to a generic placeholder")


@rule("WVW305", "__mirror__ clone lambda has the wrong arity", "§14",
      E, E, E, heuristic=True)
def wvw305(fm, r):
    for c in widgets(fm):
        if c.mirror is None:
            continue
        lam = _clone_lambda(c.mirror)
        if lam is None:
            continue
        a = lam.args
        n_pos = len(a.args)
        has_var = a.vararg is not None
        # the resolver calls clone(widget, builder) — needs to accept 2 args
        if not has_var and n_pos != 2:
            r.emit(getattr(lam, "lineno", c.mirror.lineno),
                   getattr(lam, "col_offset", c.mirror.col),
                   f"'{c.name}': clone lambda takes {n_pos} parameter(s) — the "
                   f"resolver invokes it as clone(src, builder); it must "
                   f"accept exactly 2 (use `lambda src, _b: ...`)")


@rule("WVW306", "__mirror__ references a signal that is not defined on the "
                "widget", "§13", W, W, IN, heuristic=True)
def wvw306(fm, r):
    for c in widgets(fm):
        if c.mirror is None:
            continue
        known = c.effective_signals() | QT_BUILTIN_SIGNALS
        for key, sig in _mirror_signal_names(c.mirror):
            if sig not in known:
                r.emit(c.mirror.lineno, c.mirror.col,
                       f"'{c.name}': __mirror__ {key}='{sig}' but no Signal "
                       f"named '{sig}' is declared on the class (or inherited "
                       f"as a known Qt signal) — the mirror binding silently "
                       f"fails to connect")


@rule("WVW307", "__mirror__ display_properties entry is not a (property, "
                "signal) pair", "§13.3", W, W, IN)
def wvw307(fm, r):
    for c in widgets(fm):
        if c.mirror is None:
            continue
        dp = c.mirror.keywords.get("display_properties")
        if dp is None:
            continue
        if not isinstance(dp, (ast.List, ast.Tuple)):
            r.emit(c.mirror.lineno, c.mirror.col,
                   f"'{c.name}': display_properties should be a tuple/list of "
                   f"(property_name, signal_name) pairs")
            continue
        for el in dp.elts:
            if not (isinstance(el, (ast.List, ast.Tuple)) and len(el.elts) == 2):
                r.emit(getattr(el, "lineno", c.mirror.lineno),
                       getattr(el, "col_offset", c.mirror.col),
                       f"'{c.name}': each display_properties entry must be a "
                       f"2-tuple (property_name, signal_name)")


@rule("WVW308", "__mirror__ value_signal is never emitted by the widget",
      "§13", W, IN, X, heuristic=True)
def wvw308(fm, r):
    for c in widgets(fm):
        if c.mirror is None:
            continue
        sig = str_const(c.mirror.keywords.get("value_signal"))
        if not sig:
            continue
        if sig not in c.signals:
            continue  # WVW306 handles the undefined-signal case
        if not _emits_signal(c, sig):
            r.emit(c.mirror.lineno, c.mirror.col,
                   f"'{c.name}': __mirror__ value_signal='{sig}' but the widget "
                   f"never calls self.{sig}.emit(...) — the mirror will never "
                   f"observe a value change from this widget")



# helpers for the mirror wiring rules (WVW310–312) ---------------------------


def _chain(c: WidgetInfo) -> list[WidgetInfo]:
    return [c, *c.bases_resolved]


def _external_bases(c: WidgetInfo) -> set[str]:
    """The bases along the chain that the linter could not resolve to a
    project class: the Qt classes, plus any project class outside the
    linted paths."""
    resolved = {b.name for b in c.bases_resolved}
    out: set[str] = set()
    for ci in _chain(c):
        for b in ci.bases:
            short = last_segment(b) or b
            if short not in resolved:
                out.add(short)
    return out


def _surface_known(c: WidgetInfo) -> bool:
    """Every base the linter cannot see is a Qt class (or the composite
    base): nothing unseen can add methods, signals or properties."""
    return all(b.startswith("Q") or b == COMPOSITE_BASE
               for b in _external_bases(c))


def _chain_methods(c: WidgetInfo) -> set[str]:
    return {name for ci in _chain(c) for name in ci.methods}


def _chain_properties(c: WidgetInfo) -> set[str]:
    out = {p for ci in _chain(c) for p in ci.plain_properties}
    if c.is_composite:
        out |= COMPOSITE_PROPERTIES
    return out


def _cap(name: str) -> str:
    return name[:1].upper() + name[1:]


def _camel(name: str) -> str:
    head, *rest = name.split("_")
    return head + "".join(_cap(p) for p in rest if p)


@rule("WVW310", "__mirror__ display property the mirror cannot read or write",
      "§13.3 / §20", W, W, IN, heuristic=True)
def wvw310(fm, r):
    """``wire_display_properties`` resolves each name the Qt way: the
    reader is ``is{Name}()`` or ``{name}()``, the writer ``set{Name}()``
    (first letter capitalised, nothing else changed), and either falls
    back to a Qt ``Property`` of that name.  A pair it cannot resolve is
    skipped with a debug log, so the state never reaches a mirror and
    nothing says so.  The classic slip is a snake_case name:
    ``library_path`` looks for ``setLibrary_path()``, never
    ``set_library_path()``.

    Qt property names never contain ``_``, so a snake_case name without
    its accessors is certain to fail.  A camelCase name is only checked
    when the widget's Qt surface is plain QWidget (every
    CompositeValueWidget), where the Qt fallback's names are known."""
    for c in widgets(fm):
        if c.mirror is None:
            continue
        dp = c.mirror.keywords.get("display_properties")
        if not isinstance(dp, (ast.List, ast.Tuple)):
            continue  # WVW307
        methods = _chain_methods(c)
        props = _chain_properties(c)
        qt_known = (_surface_known(c)
                    and _external_bases(c) <= QWIDGET_SURFACE_BASES)
        for el in dp.elts:
            if not (isinstance(el, (ast.List, ast.Tuple)) and el.elts):
                continue
            name = str_const(el.elts[0])
            if not name or name in props:
                continue
            missing = []
            if f"is{_cap(name)}" not in methods and name not in methods:
                missing.append(f"reader ({name}() or is{_cap(name)}())")
            if f"set{_cap(name)}" not in methods:
                missing.append(f"writer (set{_cap(name)}())")
            if not missing:
                continue
            if "_" not in name and (not qt_known
                                    or name in QWIDGET_PROPERTIES):
                continue  # a Qt property may supply it
            hint = ""
            if "_" in name:
                camel = _camel(name)
                snake = f"set_{name}" if f"set_{name}" in methods else None
                hint = (f" — name it the Qt way: '{camel}' with {camel}() / "
                        f"set{_cap(camel)}()"
                        + (f", forwarding to {snake}()" if snake else ""))
            r.emit(getattr(el, "lineno", c.mirror.lineno),
                   getattr(el, "col_offset", c.mirror.col),
                   f"'{c.name}': display property '{name}' has no "
                   f"{' and no '.join(missing)} and no Qt Property of that "
                   f"name — the mirror skips the pair, so this state never "
                   f"reaches a panel mirror{hint}")


def _has_q_base(c: WidgetInfo, names: set[str]) -> bool:
    return bool(_external_bases(c) & names)


@rule("WVW311", "__mirror__ syncs view state the widget has no view surface "
                "for", "§13", W, W, IN, heuristic=True)
def wvw311(fm, r):
    """``sync_selection`` wires ``selectionModel()`` on both ends and
    ``view_state_sync`` wires ``expanded``/``collapsed`` signals, the
    scroll bars and ``horizontalHeader()``.  Each is looked up with
    ``hasattr`` and silently skipped when the widget lacks it, so a
    composite that wraps a view must delegate them: ``selectionModel()``
    returning the inner view's, ``expanded``/``collapsed`` re-emitted,
    ``expand()``/``collapse()`` and the scroll bars forwarded.  A state
    name outside the known set is ignored outright."""
    for c in widgets(fm):
        if c.mirror is None:
            continue
        kw = c.mirror.keywords
        states = kw.get("view_state_sync")
        wants_sel = is_truthy_const(kw.get("sync_selection"))
        names: list[tuple[Optional[str], ast.AST]] = []
        if isinstance(states, (ast.List, ast.Tuple)):
            names = [(str_const(e), e) for e in states.elts]
        if not wants_sel and not names:
            continue
        for name, e in names:
            if name and name not in VIEW_STATE_NAMES:
                r.emit(getattr(e, "lineno", c.mirror.lineno),
                       getattr(e, "col_offset", c.mirror.col),
                       f"'{c.name}': view_state_sync names '{name}', which "
                       f"the mirror does not know and ignores — known: "
                       f"{', '.join(sorted(VIEW_STATE_NAMES))}")
        if not _surface_known(c):
            continue
        methods = _chain_methods(c)
        signals = c.effective_signals()
        missing: list[str] = []
        if wants_sel and not (_has_q_base(c, ITEM_VIEW_Q_BASES)
                              or "selectionModel" in methods):
            missing.append("sync_selection needs selectionModel()")
        wanted = {n for n, _e in names if n in VIEW_STATE_NAMES}
        if wanted & {"expanded", "collapsed"} and not (
                _has_q_base(c, TREE_VIEW_Q_BASES)
                or ({"expanded", "collapsed"} <= signals
                    and {"expand", "collapse", "model"} <= methods)):
            missing.append("'expanded'/'collapsed' need expanded/collapsed "
                           "signals and expand()/collapse()/model()")
        for bar in ("horizontalScrollBar", "verticalScrollBar"):
            if bar in wanted and not (_has_q_base(c, SCROLL_AREA_Q_BASES)
                                      or bar in methods):
                missing.append(f"'{bar}' needs {bar}()")
        if "headerDataChanged" in wanted and not (
                _has_q_base(c, TABLE_VIEW_Q_BASES)
                or "horizontalHeader" in methods):
            missing.append("'headerDataChanged' needs horizontalHeader()")
        if missing:
            r.emit(c.mirror.lineno, c.mirror.col,
                   f"'{c.name}' lacks the view surface its "
                   f"__mirror__ syncs: {'; '.join(missing)} — the mirror "
                   f"finds nothing to wire and the sync silently does "
                   f"nothing; a wrapper forwards them to its inner view")


@rule("WVW312", "sync_selection widget swaps its model after construction",
      "§13", IN, IN, X, heuristic=True)
def wvw312(fm, r):
    """Selection sync connects to the selection models current when the
    mirror is wired.  ``setModel()`` gives a view a new selection model,
    so a widget that swaps models later (a reload, a filter proxy set on
    demand) stops syncing selection until the mirror is rebuilt.  Refill
    the model in place (``beginResetModel``/``endResetModel``) instead."""
    for c in widgets(fm):
        if c.mirror is None or not is_truthy_const(
                c.mirror.keywords.get("sync_selection")):
            continue
        for m in c.methods.values():
            if m.name == "__init__":
                continue
            for call in m.calls:
                if call.tail == "setModel":
                    r.emit(call.lineno, call.col,
                           f"'{c.name}.{m.name}' calls {call.func}() — the "
                           f"view gets a new selection model and the "
                           f"mirror's selection sync stays on the old one; "
                           f"reset the model in place instead")

# ═══════════════════════ WVW4xx — action widgets ══════════════════════════


def _is_button_widget(c: WidgetInfo) -> bool:
    """Subclasses a Qt button base — a genuine command surface."""
    for b in c.bases:
        if (last_segment(b) or b) in ACTION_Q_BASES:
            return True
    for base in c.bases_resolved:
        for b in base.bases:
            if (last_segment(b) or b) in ACTION_Q_BASES:
                return True
    return False


def _is_action_widget(c: WidgetInfo) -> bool:
    # action_signal alone does NOT make a widget an action surface for
    # policy purposes (composites use it for mirror click-forwarding),
    # but for mirror-wiring rules (WVW401/403) it is a fine signal.
    if c.mirror is not None and c.mirror.has("action_signal"):
        return True
    return _is_button_widget(c)


@rule("WVW401", "action widget __mirror__ declares value_signal but no "
                "action_signal", "§13.3 / §18.9", W, W, IN, heuristic=True)
def wvw401(fm, r):
    for c in widgets(fm):
        if c.mirror is None or not _is_action_widget(c):
            continue
        if c.mirror.has("value_signal") and not c.mirror.has("action_signal"):
            r.emit(c.mirror.lineno, c.mirror.col,
                   f"'{c.name}' is an action widget whose __mirror__ has "
                   f"value_signal but no action_signal — dock-mirror clicks "
                   f"are not forwarded back to the source (§18.9)")


@rule("WVW402", "action widget __mirror__ does not declare default_policy=ACTION",
      "§5.2 / §13", IN, IN, X, heuristic=True)
def wvw402(fm, r):
    for c in widgets(fm):
        if c.mirror is None or c.mirror.module_level:
            continue
        # Button bases only: composites carry action_signal for mirror
        # click-forwarding without being action surfaces.
        if not _is_button_widget(c):
            continue
        # ACTION is contract-driven: the contract must state it explicitly.
        if c.mirror.has("default_policy"):
            continue
        r.emit(c.mirror.lineno, c.mirror.col,
               f"'{c.name}' looks like an action/button widget but its "
               f"__mirror__ does not declare default_policy=ACTION — "
               f"registered without an explicit policy it will resolve to "
               f"DEFAULT and a label change can be treated as a value write")


@rule("WVW403", "action widget mirrors `enabled` but never overrides "
                "changeEvent", "§13.3", W, IN, X, heuristic=True)
def wvw403(fm, r):
    for c in widgets(fm):
        if c.mirror is None:
            continue
        dp = c.mirror.keywords.get("display_properties")
        mirrors_enabled = False
        if isinstance(dp, (ast.List, ast.Tuple)):
            for el in dp.elts:
                if isinstance(el, (ast.List, ast.Tuple)) and el.elts:
                    if str_const(el.elts[0]) == "enabled":
                        mirrors_enabled = True
        if not mirrors_enabled:
            return  # nothing references `enabled` on this widget
        if "changeEvent" not in c.methods:
            r.emit(c.mirror.lineno, c.mirror.col,
                   f"'{c.name}': __mirror__ mirrors the `enabled` property but "
                   f"the class never overrides changeEvent() to emit the "
                   f"paired signal on EnabledChange — setEnabled() will not "
                   f"propagate to the dock mirror")


# ═══════════════════ WVW5xx — decorative / structural ═════════════════════


def _looks_decorative(c: WidgetInfo) -> bool:
    if DECORATIVE_NAME_RE.search(c.name):
        return True
    if any((last_segment(b) or b) == "QFrame" for b in c.bases):
        # QFrame with no value surface == scenery
        return not _exposes_value_surface(c)
    return False


@rule("WVW501", "decorative widget __mirror__ declares value/action keys",
      "§14", W, W, X, heuristic=True)
def wvw501(fm, r):
    for c in widgets(fm):
        if c.mirror is None or not _looks_decorative(c):
            continue
        forbidden = [k for k in (MIRROR_VALUE_KEYS | MIRROR_ACTION_KEYS
                                 | {"display_properties"})
                     if c.mirror.has(k)]
        if forbidden:
            r.emit(c.mirror.lineno, c.mirror.col,
                   f"'{c.name}' looks decorative/structural but its __mirror__ "
                   f"declares {', '.join(sorted(forbidden))} — decorative "
                   f"widgets declare `clone` only (§14)")


@rule("WVW502", "decorative QFrame widget does not set the `opaque_bg` "
                "property", "§14", IN, IN, X, heuristic=True)
def wvw502(fm, r):
    for c in widgets(fm):
        if not _looks_decorative(c):
            continue
        if not any((last_segment(b) or b) == "QFrame" for b in c.bases):
            continue
        sets_opaque = False
        init = c.method("__init__")
        if init:
            for n in ast.walk(init.node):
                if isinstance(n, ast.Call) \
                        and last_segment(dotted_name(n.func)) == "setProperty" \
                        and n.args and str_const(n.args[0]) == "opaque_bg":
                    sets_opaque = True
        if not sets_opaque:
            r.emit((init or c).lineno, 0,
                   f"'{c.name}': decorative QFrame never calls "
                   f"setProperty('opaque_bg', True) — WidgetCore's "
                   f"ContainerTransparencyFilter will strip its border in the "
                   f"node body (§14)")


# ═══════════════════ WVW6xx — lifecycle & hygiene ═════════════════════════


@rule("WVW601", "widget registers with StyleManager but defines no cleanup() "
                "that unregisters", "§11.2", W, IN, X, heuristic=True)
def wvw601(fm, r):
    for c in widgets(fm):
        registers_at: Optional[int] = None
        for m in c.methods.values():
            for cl in m.calls:
                if cl.tail == "register" and cl.node.args \
                        and isinstance(cl.node.args[0], ast.Name) \
                        and cl.node.args[0].id == "self":
                    registers_at = cl.lineno
        if registers_at is None:
            continue
        cleanup = c.effective_method("cleanup")
        unregisters = bool(cleanup) and "unregister" in cleanup.call_tails
        if not unregisters:
            r.emit(registers_at, 0,
                   f"'{c.name}' registers itself with a StyleManager-style "
                   f"registry but has no cleanup() that calls unregister(self) "
                   f"— the registration leaks across the widget's lifetime")


@rule("WVW602", "leftover authoring artifact ([cite:N] / TODO / FIXME)",
      "—", IN, X, X)
def wvw602(fm, r):
    for idx, line in enumerate(fm.lines, start=1):
        m = ARTIFACT_RE.search(line)
        if m:
            r.emit(idx, m.start(),
                   f"leftover authoring artifact: '{m.group(0).strip()}'")


@rule("WVW603", "stray print() call in widget code", "—", W, IN, X)
def wvw603(fm, r):
    for c in widgets(fm):
        for m in c.methods.values():
            for cl in m.calls:
                if cl.func == "print":
                    r.emit(cl.lineno, cl.col,
                           f"'{c.name}.{m.name}' contains a bare print() — use "
                           f"the framework logger (get_logger) instead of "
                           f"writing to stdout from widget code")


# ═══════════ WVW3xx (cont.) — mirror display-state coverage ═════════════════


def _is_self(expr: Optional[ast.AST]) -> bool:
    return isinstance(expr, ast.Name) and expr.id == "self"


@rule("WVW604", "widget arms deferred self-work but has no cleanup() that "
                "cancels it", "§11.2", W, IN, X, heuristic=True)
def wvw604(fm, r):
    for c in widgets(fm):
        # QTimer.singleShot(ms, self, callback): the context-object form,
        # used when the callback does real work on this widget.
        single_shots: list[int] = []
        for m in c.methods.values():
            for cl in m.calls:
                if cl.tail == "singleShot" and len(cl.node.args) >= 3                         and _is_self(cl.node.args[1]):
                    single_shots.append(cl.lineno)
        # self.X = QTimer(self): an owned timer that can still fire.
        timers: dict[str, int] = {}
        init = c.method("__init__")
        if init:
            for n in ast.walk(init.node):
                if not (isinstance(n, ast.Assign)
                        and isinstance(n.value, ast.Call)
                        and last_segment(dotted_name(n.value.func)) == "QTimer"
                        and n.value.args and _is_self(n.value.args[0])):
                    continue
                for tgt in n.targets:
                    attr = _self_attr(tgt)
                    if attr:
                        timers.setdefault(attr, n.lineno)
        if not single_shots and not timers:
            continue
        cleanup = c.effective_method("cleanup")
        if cleanup is None:
            first = min(single_shots + list(timers.values()))
            r.emit(first, 0,
                   f"'{c.name}' arms deferred work on itself (singleShot "
                   f"with self as context / an owned QTimer) but defines no "
                   f"cleanup() — a node torn down before it fires runs it "
                   f"on an orphaned widget tree; add cleanup() that cancels "
                   f"it and call it from the node's cleanup() (WV508)")
            continue
        stopped = {cl.func.split(".")[1] for cl in cleanup.calls
                   if cl.tail == "stop" and cl.func.count(".") == 2
                   and cl.func.startswith("self.")}
        for attr, ln in sorted(timers.items()):
            if attr not in stopped:
                r.emit(ln, 0,
                       f"'{c.name}': timer self.{attr} is never stopped in "
                       f"cleanup() — it can still fire after the owning "
                       f"node is torn down")


@rule("WVW309", "public display-state setters not covered by "
                "display_properties", "§15 / §20", IN, IN, X, heuristic=True)
def wvw309(fm, r):
    """A CompositeValueWidget whose content is (partly) fed by public
    ``set_*`` methods carries display state OUTSIDE its value. Without
    ``display_properties`` in the MirrorContract that state never reaches a
    panel mirror — the clone shows checks/decisions on an empty view.
    Heuristic: informational only; state that is deliberately canvas-only
    (e.g. a picker's MRU history) can ignore this."""
    _CONTRACT_SETTERS = {"set_value"}
    for c in widgets(fm):
        if not c.is_composite or c.mirror is None:
            continue
        if c.mirror.has("display_properties"):
            continue
        setters = [
            m for name, m in c.methods.items()
            if name.startswith("set_") and name not in _CONTRACT_SETTERS
            and not name.startswith("set__")
        ]
        if setters:
            names = ", ".join(sorted(m.name for m in setters))
            r.emit(setters[0].lineno, 0,
                   f"'{c.name}' feeds display state through public setters "
                   f"({names}) but its __mirror__ declares no "
                   f"display_properties — panel mirrors will not receive "
                   f"that state (reader/notify-signal/writer pattern, §20; "
                   f"Qt-style names: a 'fooBar' property needs fooBar() and "
                   f"setFooBar(), a snake_case name never resolves)")


# ═══════════ WVW7xx — context menus & proxy embedding ═══════════════════════


def _dotted_calls(node: "ast.AST"):
    for n in ast.walk(node):
        if isinstance(n, ast.Call):
            yield n, (dotted_name(n.func) or "")


@rule("WVW701", "QMenu parented to a proxy-embedded widget", "§20.2", W, W, IN)
def wvw701(fm, r):
    """A QMenu constructed with a widget parent is repositioned by the
    QGraphicsProxyWidget through the scene transform — the popup drifts
    away from the cursor proportionally to canvas zoom. Create context
    menus parentless (``QMenu()``), like the stock canvas builders."""
    for c in fm.classes:
        for m in c.methods.values():
            for call, fn in _dotted_calls(m.node):
                if last_segment(fn) != "QMenu" or not call.args:
                    continue
                first = call.args[0]
                is_self = isinstance(first, ast.Name) and first.id == "self"
                is_self_attr = _self_attr(first) is not None
                if is_self or is_self_attr:
                    r.emit(call.lineno, call.col_offset,
                           f"'{c.name}.{m.name}' parents a QMenu to a widget "
                           f"— inside a QGraphicsProxyWidget the popup is "
                           f"repositioned through the scene transform (zoom "
                           f"drift). Use a parentless QMenu().")


@rule("WVW702", "context menu positioned via mapToGlobal()", "§20.2", W, W, IN)
def wvw702(fm, r):
    """``QWidget.mapToGlobal()`` does not traverse the graphics-view
    transform for proxy-embedded widgets, so menu positions computed with
    it drift with canvas zoom. Open popups at ``QCursor.pos()`` instead."""
    for c in fm.classes:
        for m in c.methods.values():
            for call, fn in _dotted_calls(m.node):
                if last_segment(fn) not in ("exec", "exec_", "popup"):
                    continue
                for arg in call.args:
                    for _inner, inner_fn in _dotted_calls(arg):
                        if last_segment(inner_fn) == "mapToGlobal":
                            r.emit(call.lineno, call.col_offset,
                                   f"'{c.name}.{m.name}' positions a popup "
                                   f"via mapToGlobal() — zoom-dependent "
                                   f"inside a proxy. Use QCursor.pos().")


@rule("WVW703", "custom context menu without a canvas widget-menu builder",
      "§20.1", W, IN, X, heuristic=True)
def wvw703(fm, r):
    """A widget that owns its right-click via ``customContextMenuRequested``
    also needs a ``widget_menus.register(<Class>, builder)`` so the canvas
    path shows the same menu (the canvas resolves the *registered binding
    widget*; without a builder, ``build_for`` yields None). Heuristic: the
    registration may legitimately live in another module."""
    registered: set[str] = set()
    for n in ast.walk(fm.tree):
        if (isinstance(n, ast.Call)
                and last_segment(dotted_name(n.func) or "") == "register"
                and n.args and isinstance(n.args[0], ast.Name)):
            registered.add(n.args[0].id)

    for c in widgets(fm):
        connects_ctx = any(
            "customContextMenuRequested" in (dotted_name(call.func) or "")
            for m in c.methods.values()
            for call, _fn in _dotted_calls(m.node)
        )
        if connects_ctx and c.name not in registered:
            r.emit(c.lineno, 0,
                   f"'{c.name}' handles customContextMenuRequested but is "
                   f"never passed to widget_menus.register() in this module "
                   f"— on the canvas, right-click over this widget will "
                   f"show no menu at all (build_for returns None)")


# ═══════════════════ WVW8xx — sizing & layout ═════════════════════════════
#
# Shared with the node domain (WV605-WV607): see weave_lint.layout.


@rule("WVW801", "labelled button with no icon never collapses", "§13.1",
      IN, IN, X)
def wvw801(fm, r):
    for lineno, col, msg in layout.iconless_buttons(fm.tree):
        r.emit(lineno, col, msg)


@rule("WVW802", "plain QSplitter instead of WeaveSplitter", "§14.1", W, IN, X)
def wvw802(fm, r):
    for lineno, col, msg in layout.plain_splitters(fm.tree):
        r.emit(lineno, col, msg)


@rule("WVW803", "stacked WeaveSplitter restacks without bounded_only", "§14.1",
      W, W, IN)
def wvw803(fm, r):
    for lineno, col, msg in layout.unbounded_upright_restack(fm.tree):
        r.emit(lineno, col, msg)
