# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Node declarations: what a node *is*, as data (manifest P1, plan R7).

A declaration holds everything the core, the palette, the linter and an
agent read about a node without running its code: ports and types, the
**control schema** (kinds, order, separators and headings, defaults,
ranges, choices, visibility rules), the execution mode, what decides a
dynamic shape, metadata, capabilities, examples and the saved-state
version. The format, ``weave-declaration-1``, is the one
``weave_core::declaration`` reads, whatever language a node is written in;
``weave-lint`` (tier 1) checks it.

* :func:`declare` -- a :class:`~weave.spec.NodeDef`'s declaration. No Qt.
* :func:`control_schema` / :func:`item_from_schema` -- one control or
  layout row and back; :func:`form_schema` -- the rows of one shape, the
  form a renderer builds (``weave.widgetcore.spec_render`` builds the Qt
  form from it).
* :func:`probe` -- the declaration of a hand-written Qt node class, read
  from a live instance (needs a ``QApplication``): its ports and its
  ``WidgetCore`` bindings. A widget with no declared kind is kind
  ``widget`` with its class name.
* :func:`state_signature` -- the shape of what a node saves, hashed as
  ``weave_core`` hashes it.
* :func:`lint` -- ``weave_rs.lint`` over declarations.

Run as a module it prints the declarations of every registered node::

    python -m weave.spec.declaration > declarations.json
"""
from __future__ import annotations

import hashlib
import json
from typing import Any, Dict, Iterable, List, Optional, Sequence, Type, Union

from weave.spec.fields import (Action, Bool, Choice, Code, Control, Display, Dynamic,
                               Float, Heading, Int, LayoutItem, Markdown, Path, PermissionTree,
                               Progress, Separator, Table, Text, TextList, Tree, ValueControl)

__all__ = ["FORMAT", "declare", "control_schema", "item_from_schema", "form_schema",
           "probe", "declare_class", "state_signature", "lint", "registered_declarations",
           "registered_classes", "load_bundled", "known_port_types", "load_suite_from"]

FORMAT = "weave-declaration-1"

Item = Union[Control, LayoutItem]

#: Value kinds: saved with the node and handed to ``compute``.
VALUE_KINDS = ("float", "int", "bool", "choice", "text", "path", "markdown", "code", "tree", "table",
               "list", "permission_tree")

_KINDS: Dict[str, type] = {
    "float": Float, "int": Int, "bool": Bool, "choice": Choice, "text": Text, "path": Path,
    "markdown": Markdown, "code": Code, "tree": Tree, "table": Table, "list": TextList,
    "permission_tree": PermissionTree,
    "display": Display, "progress": Progress, "action": Action,
    "separator": Separator, "heading": Heading, "dynamic": Dynamic,
}


def _json(value: Any) -> Any:
    """*value* as plain JSON data (tuples to lists; anything else by repr)."""
    try:
        return json.loads(json.dumps(value))
    except (TypeError, ValueError):
        return repr(value)


# ───────────────────────────── the control schema ─────────────────────────

def control_schema(item: Item, role: Optional[str] = None) -> Dict[str, Any]:
    """One row of the control schema: a control or a layout item as data.

    *role* is the control's binding role in its shape (``Layout.role_of``);
    without it a value control is ``INTERNAL``. Keys come in a fixed
    order, so a schema serialises the same every time.
    """
    if isinstance(item, Heading):
        return {"kind": "heading", "text": item.text}
    if isinstance(item, LayoutItem):
        return {"kind": item.kind}
    c = item
    out: Dict[str, Any] = {"kind": c.kind, "name": c.name, "label": c.label,
                           "description": c.description}
    if isinstance(c, Action):
        out["role"] = "ACTION"
    elif isinstance(c, ValueControl):
        out["role"] = role or "INTERNAL"
    else:
        out["role"] = "DISPLAY"
    out["datatype"] = c.datatype
    out["persisted"] = bool(c.persisted)
    if isinstance(c, ValueControl):
        out["default"] = _json(c.initial())
    elif hasattr(c, "default"):
        out["default"] = _json(c.default)
    if c.show_when is not None:
        out["show_when"] = {"control": c.show_trigger, "values": _json(list(c.show_values()))}
    if isinstance(c, (Float, Int)):
        out["minimum"], out["maximum"], out["step"] = c.minimum, c.maximum, c.step
        if isinstance(c, Float):
            out["decimals"] = c.decimals
        out["suffix"] = c.suffix
    elif isinstance(c, Bool):
        out["text"] = c.text
    elif isinstance(c, Choice):
        out["options"] = [{"label": label, "value": _json(value)} for label, value in c.pairs()]
        # How an option is spelled: a bare string is shown and stored as
        # itself (a renderer then reads back text), a pair stores its value.
        out["option_pairs"] = [not isinstance(o, str) for o in c.options]
    elif isinstance(c, Text):
        out["placeholder"] = c.placeholder
        if c.multiline:
            out["multiline"] = True
    elif isinstance(c, Path):
        out["mode"] = c.mode
        out["filters"] = list(c.filters)
        out["placeholder"] = c.placeholder
        if c.history:
            out["history"] = c.history
    elif isinstance(c, Code):
        out["language"] = c.language
    elif isinstance(c, Tree):
        out["options"] = _tree_options(c.options)
        out["checkable"] = c.checkable
    elif isinstance(c, Table):
        out["columns"] = list(c.columns)
        out["editable"] = c.editable
    elif isinstance(c, TextList):
        out["placeholder"] = c.placeholder
        out["editable"] = c.editable
        if c.mode:
            out["mode"] = c.mode
    elif isinstance(c, Display):
        out["muted"] = c.muted
        if c.format != "plain":
            out["format"] = c.format
        if c.format in ("code", "diff"):
            out["language"] = c.language
        if c.format == "table":
            out["columns"] = list(c.columns)
    elif isinstance(c, Action):
        out["on_click"] = c.on_click
        out["enabled"] = c.enabled
    if isinstance(c, ValueControl):
        out["debounce_ms"] = c.debounce_ms
    return out


def _tree_options(items: Any) -> List[Dict[str, Any]]:
    """``Tree.options`` (``(label, value, children)``) as schema rows; a
    leaf has no ``children`` key."""
    out = []
    for label, value, children in items:
        row: Dict[str, Any] = {"label": label, "value": _json(value)}
        if children:
            row["children"] = _tree_options(children)
        out.append(row)
    return out


def item_from_schema(schema: Dict[str, Any]) -> Item:
    """The declaration a control-schema row describes (:func:`control_schema`
    backwards): what a renderer in another process or language would hold."""
    kind = schema["kind"]
    klass = _KINDS.get(kind)
    if klass is None:
        raise ValueError(f"no control kind {kind!r}")
    if kind == "heading":
        return Heading(schema.get("text", ""))
    if kind in ("separator", "dynamic"):
        return klass()
    args: Dict[str, Any] = {"description": schema.get("description") or ""}
    show = schema.get("show_when")
    if show:
        values = show["values"]
        args["show_when"] = (show["control"], values[0] if len(values) == 1 else tuple(values))
    if kind in VALUE_KINDS:
        args["debounce_ms"] = schema.get("debounce_ms", 0)
    if kind in ("float", "int"):
        for key in ("minimum", "maximum", "step", "suffix") + (("decimals",) if kind == "float" else ()):
            if key in schema:
                args[key] = schema[key]
    if kind == "bool":
        args["text"] = schema.get("text", "")
    if kind == "choice":
        pairs = schema.get("option_pairs") or [True] * len(schema.get("options", []))
        args["options"] = tuple((o["label"], o["value"]) if pair else o["value"]
                                for o, pair in zip(schema.get("options", []), pairs, strict=True))
    if kind == "text":
        args["placeholder"] = schema.get("placeholder", "")
        args["multiline"] = bool(schema.get("multiline", False))
    if kind == "path":
        args["mode"] = schema.get("mode", "file")
        args["filters"] = tuple(schema.get("filters", ()))
        args["placeholder"] = schema.get("placeholder", "")
        args["history"] = int(schema.get("history", 0))
    if kind == "code":
        args["language"] = schema.get("language") or "python"
    if kind == "tree":
        args["options"] = tuple(schema.get("options") or ())
        args["checkable"] = bool(schema.get("checkable", False))
    if kind == "table":
        args["columns"] = tuple(schema.get("columns") or ())
        args["editable"] = schema.get("editable", True)
    if kind == "list":
        args["placeholder"] = schema.get("placeholder", "")
        args["editable"] = schema.get("editable", True)
        args["mode"] = schema.get("mode") or ""
    if kind == "display":
        args["muted"] = schema.get("muted", True)
        args["format"] = schema.get("format", "plain")
        if args["format"] in ("code", "diff"):
            args["language"] = schema.get("language") or "python"
        if args["format"] == "table":
            args["columns"] = tuple(schema.get("columns") or ())
    if kind == "action":
        args["on_click"] = schema.get("on_click", "")
        args["enabled"] = schema.get("enabled", True)
    if "default" in schema and kind != "action":
        default = schema["default"]
        args["default"] = tuple(default) if isinstance(default, list) else default
    return klass(schema["name"], schema.get("label"), **args)


def form_schema(layout: Any) -> List[Dict[str, Any]]:
    """The rows of one shape (a ``weave.spec.structure.Layout``), in form
    order, each with its role: what a renderer builds the form from."""
    rows = []
    for _key, item in layout.rows():
        rows.append(control_schema(item, layout.role_of(item) if isinstance(item, Control) else None))
    return rows


# ───────────────────────────── declarations ───────────────────────────────

def _port(p: Any, datatype: Optional[str] = None) -> Dict[str, Any]:
    return {"name": p.name, "datatype": datatype or getattr(p, "datatype", None) or "any",
            "description": getattr(p, "description", "") or ""}


def _meta(cls: type) -> Dict[str, Any]:
    get = lambda name: getattr(cls, name, None)  # noqa: E731
    tags = get("node_tags") or []
    return {
        "name": get("node_name"),
        "class": get("node_class"),
        "subclass": get("node_subclass"),
        "description": get("node_description"),
        "tags": [str(t) for t in tags],
        "icon": get("node_icon"),
        "title": get("node_title") or get("node_name") or cls.__name__,
        "version": _json(get("node_version")),
        "supersedes": [str(s) for s in (get("node_supersedes") or [])],
    }


def _base(cls: type, source: str, execution: str) -> Dict[str, Any]:
    return {
        "format": FORMAT,
        "kind": cls.__name__,
        "module": cls.__module__,
        "language": "python",
        "provider": "python",
        "source": source,
        "meta": _meta(cls),
        "execution": execution,
    }


def _finish(decl: Dict[str, Any], cls: type) -> Dict[str, Any]:
    decl["capabilities"] = [str(c) for c in (getattr(cls, "node_capabilities", None) or ())]
    decl["examples"] = [_json(e) for e in (getattr(cls, "node_examples", None) or ())]
    decl["native_kernel"] = getattr(cls, "rust_kernel", None)
    api = getattr(cls, "node_state_api", None)
    decl["state"] = {"api": int(api) if isinstance(api, int) else 1, "signature": ""}
    decl["state"]["signature"] = state_signature(decl)
    return decl


def declare(defn: Type[Any]) -> Dict[str, Any]:
    """The declaration of a ``NodeDef`` subclass: its static declaration
    (a dynamic node's ``Dynamic`` marker in place), with roles."""
    layout = defn.static_layout()
    decl = _base(defn, "definition", defn.execution.value)
    if getattr(defn, "resident", False):
        # Written only when set, as weave-core writes it.
        decl["resident"] = True
    decl["inputs"] = [_port(p) for p in defn.inputs]
    decl["outputs"] = [_port(p) for p in defn.outputs]
    decl["controls"] = [control_schema(item, layout.role_of(item) if isinstance(item, Control) else None)
                        for item in defn.controls]
    decl["structure"] = {"keys": list(defn.structure_keys), "dynamic": defn.is_dynamic()}
    return _finish(decl, defn)


def current_controls(cls: type, facts: Dict[str, Any]) -> Optional[List[Dict[str, Any]]]:
    """A dynamic node's control rows for *facts*: the declared rows with
    the ``Dynamic`` marker replaced by what ``structure(facts)`` gives,
    with roles from that shape (what ``node.describe`` sends as
    ``"controls"``). *cls* is a definition or a canvas class made from
    one; ``None`` for any other class or a static definition."""
    from weave.spec.definition import NodeDef
    from weave.spec.structure import Layout
    defn = getattr(cls, "node_definition", None) or cls
    if not (isinstance(defn, type) and issubclass(defn, NodeDef)) or not defn.is_dynamic():
        return None
    # structure() is a pure function of the facts: any instance gives it.
    layout = Layout(defn, defn().structure(dict(facts or {})))
    return [control_schema(item, layout.role_of(item) if isinstance(item, Control) else None)
            for item in layout.items]


def state_signature(decl: Dict[str, Any]) -> str:
    """``"sha256:<hex>"`` of what *decl*'s node saves: ports, persisted
    controls (name, kind, value type) and what decides its shape -- the
    same bytes ``weave_core::declaration::Declaration::signature`` hashes."""
    def ports(side: str) -> List[List[str]]:
        return [[p["name"], p["datatype"]] for p in decl.get(side, [])]
    state = []
    for c in decl.get("controls", []):
        value = c.get("kind") in VALUE_KINDS or (c.get("kind") == "widget" and c.get("persisted") is True)
        if value and c.get("persisted") is not False and c.get("name") is not None:
            state.append([c["name"], c["kind"], c.get("datatype") or ""])
    structure = decl.get("structure") or {}
    shape = {"inputs": ports("inputs"), "outputs": ports("outputs"), "state": state,
             "structure": {"dynamic": bool(structure.get("dynamic", False)),
                           "keys": list(structure.get("keys", []))}}
    text = json.dumps(shape, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return "sha256:" + hashlib.sha256(text.encode("utf-8")).hexdigest()


# ───────────────────────────── hand-written nodes ─────────────────────────

#: Qt widget class name → control kind (``spec_render.WIDGET_FOR_KIND``
#: backwards, plus the common hand-written equivalents).
_KIND_OF_WIDGET = {
    "QDoubleSpinBox": "float", "QSpinBox": "int", "QCheckBox": "bool",
    "QComboBox": "choice", "QLineEdit": "text", "QLabel": "display",
    "QProgressBar": "progress", "SyncButton": "action", "QPushButton": "action",
    "QToolButton": "action", "MarkdownWidget": "markdown", "CodeWidget": "code",
}


def _widget_kind(widget: Any) -> str:
    for klass in type(widget).__mro__:
        kind = _KIND_OF_WIDGET.get(klass.__name__)
        if kind is not None:
            return kind
    return "widget"


def _probed_control(name: str, binding: Any, inputs: Sequence[str]) -> Dict[str, Any]:
    widget = binding.widget
    kind = _widget_kind(widget)
    role = getattr(binding.role, "name", str(binding.role))
    persisted = bool(getattr(binding.policy, "persist", True)) and role not in ("DISPLAY", "OUTPUT")
    fmt = "plain"
    if kind in ("markdown", "code"):
        # A readout is a Markdown, code or diff display. An editor stays a
        # widget for now: as `markdown`/`code` its saved state's signature
        # would change (WL502), so it gets the kind when M4 converts the
        # node to a definition.
        fmt = kind
        if kind == "code" and getattr(widget, "mode", lambda: "")() == "diff":
            fmt = "diff"
        kind = "display" if role in ("DISPLAY", "OUTPUT") else "widget"
    if kind in VALUE_KINDS and not persisted:
        kind = "widget"         # a value widget used as a readout: no declared kind fits
    if kind == "display" and role not in ("DISPLAY", "OUTPUT"):
        kind = "widget"
    if kind == "action" and role not in ("ACTION",):
        # A button bound as a value (a toggle, a sync button's state).
        kind = "widget" if role != "INTERNAL" or persisted else "action"
    out: Dict[str, Any] = {"kind": kind, "name": name, "label": None,
                           "description": getattr(binding, "description", "") or "",
                           "role": "ACTION" if kind == "action" else role,
                           "datatype": getattr(binding, "datatype", "any") or "any",
                           "persisted": persisted, "default": _json(binding.default)}
    if kind == "widget":
        out["widget_class"] = type(widget).__name__
        return out
    try:
        if kind in ("float", "int"):
            out["minimum"], out["maximum"] = widget.minimum(), widget.maximum()
            out["step"] = widget.singleStep()
            if kind == "float":
                out["decimals"] = widget.decimals()
            out["suffix"] = widget.suffix()
            lo, hi = out["minimum"], out["maximum"]
            if isinstance(out["default"], (int, float)) and not lo <= out["default"] <= hi:
                out["default"] = widget.value()     # Qt clamps it: what the node starts with
        elif kind == "choice":
            options, values = [], []
            for i in range(widget.count()):
                data = widget.itemData(i)
                value = widget.itemText(i) if data is None else _json(data)
                if value in values:
                    continue
                values.append(value)
                options.append({"label": widget.itemText(i), "value": value})
            out["options"] = options
            if out["default"] not in values:
                out["default"] = values[widget.currentIndex()] if 0 <= widget.currentIndex() < len(values) \
                    else (values[0] if values else None)
        elif kind == "bool":
            out["text"] = widget.text()
            if not isinstance(out["default"], bool):
                out["default"] = bool(widget.isChecked())
        elif kind == "text":
            out["placeholder"] = widget.placeholderText()
            if not isinstance(out["default"], str):
                out["default"] = widget.text()
        elif kind == "action":
            out.pop("default", None)
            out["enabled"] = bool(widget.isEnabled())
        elif kind == "display" and fmt == "markdown":
            out["format"] = "markdown"
            if not isinstance(out["default"], str):
                out["default"] = widget.get_markdown()
        elif kind == "display" and fmt in ("code", "diff"):
            out["format"] = fmt
            if fmt == "code":
                out["language"] = str(widget.language())
            if not isinstance(out["default"], str):
                out["default"] = widget.get_code() if fmt == "code" else widget.get_diff_text()
        elif kind == "display":
            out["default"] = widget.text() if not isinstance(out["default"], str) else out["default"]
    except (AttributeError, RuntimeError, TypeError):
        out["kind"], out["widget_class"] = "widget", type(widget).__name__
    if out["role"] in ("BIDIRECTIONAL", "INPUT") and name not in inputs and kind != "widget":
        out["role"] = "INTERNAL"
    return out


#: The canvas base class a hand-written node derives from → its execution
#: mode, most specific first.
_EXECUTION_OF_BASE = (
    ("MultiprocessingManualNode", "process_manual"), ("MultiprocessingNode", "process"),
    ("ThreadedManualNode", "threaded_manual"), ("ThreadedNode", "threaded"),
    ("ManualNode", "manual"),
)


def probe(cls: type) -> Dict[str, Any]:
    """The declaration of a hand-written Qt node class, read from a live
    instance: ports, and one control per ``WidgetCore`` binding (kind from
    its widget class, range and options from the widget). Needs a
    ``QApplication``; the instance is cleaned up again."""
    bases = {k.__name__ for k in cls.__mro__}
    execution = next((mode for base, mode in _EXECUTION_OF_BASE if base in bases), "active")
    node = cls()
    try:
        decl = _base(cls, "probe", execution)
        decl["inputs"] = [_port(p) for p in node.inputs]
        decl["outputs"] = [_port(p) for p in node.outputs]
        names = [p.name for p in node.inputs]
        wc = getattr(node, "_widget_core", None)
        bindings = wc.bindings() if wc is not None else {}
        decl["controls"] = [_probed_control(name, b, names) for name, b in bindings.items()]
        decl["structure"] = {"keys": [], "dynamic": False}
        return _finish(decl, cls)
    finally:
        try:
            node.cleanup()
        except Exception:  # noqa: BLE001 - a probe never fails on cleanup
            pass
        # Deleted now, not by a later garbage collection (suite_loader._release).
        from weave.engine.suite_loader import delete_now
        delete_now(node)


def declare_class(cls: type) -> Dict[str, Any]:
    """:func:`declare` for a definition (or a canvas class generated from
    one), :func:`probe` for a hand-written node class."""
    defn = getattr(cls, "node_definition", None)
    if defn is not None:
        return declare(defn)
    from weave.spec.definition import NodeDef
    if isinstance(cls, type) and issubclass(cls, NodeDef):
        return declare(cls)
    return probe(cls)


def load_bundled() -> Dict[str, str]:
    """Import every bundled node suite (``weave.library`` and each suite
    ``weave.engine.suite_loader`` finds), as the app does at start.
    Returns the modules that failed to import, with why."""
    import weave.library
    from weave.engine.suite_loader import discover_suites, load_suite
    failed = dict(getattr(weave.library, "IMPORT_FAILURES", {}) or {})
    for suite in discover_suites():
        try:
            result = load_suite(suite.name)
        except Exception as exc:  # noqa: BLE001 - reported
            failed[suite.module] = repr(exc)
            continue
        failed.update(getattr(result, "failures", None) or {})
    return failed


def registered_classes() -> Dict[str, type]:
    """Every registered node class, by class name."""
    from weave.registry import NODE_REGISTRY
    return {cls.__name__: cls for cls in NODE_REGISTRY.get_all_nodes()}


def registered_declarations(registry: Optional[Dict[str, type]] = None,
                            skip: Iterable[str] = ()) -> List[Dict[str, Any]]:
    """The declaration of every registered node class (``NODE_REGISTRY``
    after discovery), sorted by kind. A class whose declaration cannot be
    made gives a declaration with ``"error"`` set instead."""
    if registry is None:
        registry = registered_classes()
    skip = set(skip)
    out = []
    for name in sorted(registry):
        if name in skip:
            continue
        cls = registry[name]
        try:
            out.append(declare_class(cls))
        except Exception as exc:  # noqa: BLE001 - reported, not raised
            out.append({"format": FORMAT, "kind": name, "module": getattr(cls, "__module__", ""),
                        "error": f"{type(exc).__name__}: {exc}"})
    return out


# ───────────────────────────── linting ────────────────────────────────────

def known_port_types() -> List[str]:
    """The port type names the registry resolves (``PortRegistry``), plus
    ``any``, which every host reads as ``generic``."""
    from weave.node.port_registry import PortRegistry
    return sorted(set(PortRegistry._by_name) | {"any"})


def lint(declarations: Union[Dict[str, Any], Sequence[Dict[str, Any]]], plugin: str = "",
         known_types: Optional[Iterable[str]] = None,
         manifest: Optional[Dict[str, Any]] = None) -> List[Dict[str, Any]]:
    """Tier-1 findings for *declarations* (``weave_rs.lint``)."""
    import weave_rs
    if isinstance(declarations, dict):
        declarations = [declarations]
    return weave_rs.lint(json.dumps(list(declarations)), plugin,
                         None if known_types is None else sorted(known_types),
                         None if manifest is None else json.dumps(manifest))


def load_suite_from(path: str, name: str) -> Dict[str, type]:
    """Import the node suite *name* from the directory *path* (a plugin set
    checked out beside Weave: Silk, Veil) as ``weave.plugins.<name>``;
    returns the classes it registered."""
    import importlib
    import weave.plugins
    from weave._discovery import import_node_tree
    if path not in weave.plugins.__path__:
        weave.plugins.__path__.append(path)
    package = f"weave.plugins.{name}"
    importlib.import_module(package)
    import_node_tree(package)
    # By module, not by what is new: a suite in weave/plugins (Silk, a
    # submodule) was already imported with the bundled ones.
    return {n: c for n, c in registered_classes().items()
            if c.__module__ == package or c.__module__.startswith(package + ".")}


def _main(argv: Optional[Sequence[str]] = None) -> int:
    import argparse
    import os
    parser = argparse.ArgumentParser(
        prog="python -m weave.spec.declaration",
        description="Print the declarations of the registered nodes, or lint them (weave-lint tier 1).")
    parser.add_argument("--probe", action="store_true",
                        help="also probe hand-written Qt node classes (starts an offscreen QApplication)")
    parser.add_argument("--plugins", metavar="DIR",
                        help="a directory holding plugin sets to load as weave.plugins.<name>")
    parser.add_argument("--suite", action="append", default=[], metavar="NAME",
                        help="only these suites (from --plugins), probed; repeatable")
    parser.add_argument("--lint", action="store_true", help="print findings instead of declarations")
    parser.add_argument("--manifest", metavar="FILE", help="with --lint: check against a state manifest")
    args = parser.parse_args(argv)
    # JSON is UTF-8; a Windows pipe defaults to the ANSI code page, which
    # cannot print every label (a "√" in a node's options, say).
    import sys
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    load_bundled()
    classes = registered_classes()
    probing = args.probe or bool(args.suite)
    if probing:
        os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
        from PySide6.QtWidgets import QApplication
        QApplication.instance() or QApplication([])
    if args.suite:
        if not args.plugins:
            parser.error("--suite needs --plugins")
        classes = {}
        for name in args.suite:
            classes.update(load_suite_from(os.path.abspath(args.plugins), name))
    if probing:
        decls = registered_declarations(classes)
    else:
        decls = [declare_class(c) for _n, c in sorted(classes.items())
                 if getattr(c, "node_definition", None) is not None]
    if not args.lint:
        print(json.dumps(decls, indent=2, ensure_ascii=False))
        return 0
    broken = [d for d in decls if "error" in d]
    manifest = None
    if args.manifest:
        with open(args.manifest, encoding="utf-8") as fh:
            manifest = json.load(fh)
    findings = lint([d for d in decls if "error" not in d], plugin=",".join(args.suite) or "weave",
                    known_types=known_port_types(), manifest=manifest)
    print(json.dumps({"declarations": len(decls), "kinds": sorted(d["kind"] for d in decls),
                      "broken": broken, "findings": findings}, indent=2, ensure_ascii=False))
    return 1 if broken or any(f["severity"] == "error" for f in findings) else 0


if __name__ == "__main__":  # pragma: no cover
    raise SystemExit(_main())
