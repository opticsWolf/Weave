# -*- coding: utf-8 -*-
"""
Weave: a modular framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Node declarations: what a node *is*, as data.

A declaration holds everything a core, a palette, a linter and an agent
read about a node without running its code: ports and types, the
**control schema** (kinds, order, separators and headings, defaults,
ranges, choices, visibility rules), the execution mode, what decides a
dynamic shape, metadata, capabilities, examples and the saved-state
version. The format, ``weave-declaration-2``, is the one
``weave_core::declaration`` reads, whatever language a node is written
in, and ``weave-lint`` (tier 1) checks it.

* :func:`declare` -- a :class:`~weave_node.spec.NodeDef`'s declaration. No Qt.
* :func:`control_schema` / :func:`item_from_schema` -- one control or
  layout row and back; :func:`form_schema` -- the rows of one shape, the
  form a renderer builds.
* :func:`current_controls` -- a dynamic node's control rows for some facts.
* :func:`state_signature` -- the shape of what a node saves, hashed as
  ``weave_core`` hashes it.
* :func:`lint` -- the Rust linter (``weave-lint``) over declarations.

Reading a hand-written widget class's declaration needs that widget, so
it belongs to the host that has one; this module only serialises what a
definition declares.
"""
from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
import tempfile
from typing import Any, Dict, Iterable, List, Optional, Sequence, Type, Union

from weave_node.spec.fields import (Action, Bool, Choice, Code, Control, Display, Dynamic,
                               Float, Heading, Int, LayoutItem, Markdown, Path, PermissionTree,
                               Progress, Separator, Table, Text, TextList, Tree, ValueControl)

__all__ = ["FORMAT", "declare", "control_schema", "item_from_schema", "form_schema",
           "current_controls", "state_signature", "lint"]

FORMAT = "weave-declaration-2"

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
        if c.icon:
            out["icon"] = c.icon
        if c.tone:
            out["tone"] = c.tone
        if c.icon_only:
            out["icon_only"] = True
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
        args["icon"] = schema.get("icon", "")
        args["tone"] = schema.get("tone", "")
        args["icon_only"] = bool(schema.get("icon_only", False))
    if "default" in schema and kind != "action":
        default = schema["default"]
        args["default"] = tuple(default) if isinstance(default, list) else default
    return klass(schema["name"], schema.get("label"), **args)


def form_schema(layout: Any) -> List[Dict[str, Any]]:
    """The rows of one shape (a ``weave_node.spec.structure.Layout``), in form
    order, each with its role: what a renderer builds the form from."""
    rows = []
    for _key, item in layout.rows():
        rows.append(control_schema(item, layout.role_of(item) if isinstance(item, Control) else None))
    return rows


# ───────────────────────────── declarations ───────────────────────────────

def _port(p: Any, datatype: Optional[str] = None) -> Dict[str, Any]:
    return {"name": p.name, "type": datatype or getattr(p, "datatype", None) or "any",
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


def _base(cls: type, execution: str) -> Dict[str, Any]:
    return {
        "format": FORMAT,
        "kind": cls.__name__,
        "module": cls.__module__,
        "language": "python",
        "provider": "python",
        "meta": _meta(cls),
        "execution": execution,
    }


def _finish(decl: Dict[str, Any], cls: type) -> Dict[str, Any]:
    decl["capabilities"] = [str(c) for c in (getattr(cls, "node_capabilities", None) or ())]
    decl["examples"] = [_json(e) for e in (getattr(cls, "node_examples", None) or ())]
    decl["native_kernel"] = getattr(cls, "rust_kernel", None)
    api = getattr(cls, "node_state_api", None)
    decl["state"] = {"api": int(api) if isinstance(api, int) else 2, "signature": ""}
    decl["state"]["signature"] = state_signature(decl)
    return decl


def declare(defn: Type[Any]) -> Dict[str, Any]:
    """The declaration of a ``NodeDef`` subclass: its static declaration
    (a dynamic node's ``Dynamic`` marker in place), with roles."""
    layout = defn.static_layout()
    decl = _base(defn, defn.execution.value)
    if getattr(defn, "resident", False):
        # Written only when set, as weave-core writes it.
        decl["resident"] = True
    decl["ports"] = {
        "inputs": [_port(p) for p in defn.inputs],
        "outputs": [_port(p) for p in defn.outputs],
    }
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
    from weave_node.spec.definition import NodeDef
    from weave_node.spec.structure import Layout
    defn = getattr(cls, "node_definition", None) or cls
    if not (isinstance(defn, type) and issubclass(defn, NodeDef)) or not defn.is_dynamic():
        return None
    # structure() is a pure function of the facts: any instance gives it.
    layout = Layout(defn, defn().structure(dict(facts or {})))
    return [control_schema(item, layout.role_of(item) if isinstance(item, Control) else None)
            for item in layout.items]


def state_signature(decl: Dict[str, Any]) -> str:
    """``"sha256:<hex>"`` of what *decl*'s node saves: ports, persisted
    controls (name, kind, value type and, for a choice, its option values)
    and what decides its shape -- the same bytes
    ``weave_core::declaration::Declaration::signature`` hashes."""
    ports_decl = decl.get("ports") or {}
    def ports(side: str) -> List[List[str]]:
        return [[p["name"], p["type"]] for p in ports_decl.get(side, [])]
    state = []
    for c in decl.get("controls", []):
        value = c.get("kind") in VALUE_KINDS or (c.get("kind") == "widget" and c.get("persisted") is True)
        if value and c.get("persisted") is not False and c.get("name") is not None:
            datatype = c.get("datatype") or ""
            if c.get("kind") == "choice":
                state.append([c["name"], c["kind"], datatype,
                              [o["value"] for o in c.get("options") or []]])
            else:
                state.append([c["name"], c["kind"], datatype])
    structure = decl.get("structure") or {}
    shape = {"inputs": ports("inputs"), "outputs": ports("outputs"), "state": state,
             "structure": {"dynamic": bool(structure.get("dynamic", False)),
                           "keys": list(structure.get("keys", []))}}
    text = json.dumps(shape, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return "sha256:" + hashlib.sha256(text.encode("utf-8")).hexdigest()


# ───────────────────────────── linting ────────────────────────────────────

#: The Rust linter the Weave workspace builds (``cargo build -p weave-lint``).
_LINTER = "weave-lint"


def _linter() -> str:
    """The linter executable: ``$WEAVE_RUST_TOOLS``, else ``PATH``.

    A standalone installation carries no Rust extension, so the linter is
    the workspace's own binary; without one there is nothing to lint with
    and the caller is told how to get it.
    """
    folder = os.environ.get("WEAVE_RUST_TOOLS")
    if folder:
        exe = os.path.join(folder, _LINTER + (".exe" if os.name == "nt" else ""))
        if os.path.isfile(exe):
            return exe
    found = shutil.which(_LINTER)
    if found:
        return found
    raise RuntimeError(
        f"the declaration linter ({_LINTER}) is not on PATH: build it in the Weave "
        f"workspace (cargo build -p weave-lint) and put its folder on PATH or in "
        f"$WEAVE_RUST_TOOLS")


def lint(declarations: Union[Dict[str, Any], Sequence[Dict[str, Any]]], plugin: str = "",
         known_types: Optional[Iterable[str]] = None,
         manifest: Optional[Dict[str, Any]] = None) -> List[Dict[str, Any]]:
    """Tier-1 findings for *declarations* (``weave-lint``, the Rust linter).

    *known_types* are the port types a host resolves (a declaration using
    any other is reported); *manifest* is a state manifest to check the
    declarations against, as the command line takes one. Findings are
    ``{rule, severity, plugin, kind, location, message, fix}``. Raises
    ``RuntimeError`` when the linter is not installed.
    """
    if isinstance(declarations, dict):
        declarations = [declarations]
    args = [_linter(), "-", "--format", "json", "--plugin", plugin]
    if known_types is not None:
        args += ["--types", ",".join(sorted(known_types))]
    temporary = ""
    try:
        if manifest is not None:
            handle, temporary = tempfile.mkstemp(prefix="weave-manifest-", suffix=".json")
            with os.fdopen(handle, "w", encoding="utf-8") as fh:
                json.dump(manifest, fh)
            args += ["--manifest", temporary]
        done = subprocess.run(args, input=json.dumps(list(declarations)),
                              capture_output=True, text=True, timeout=300)
    finally:
        if temporary:
            try:
                os.unlink(temporary)
            except OSError:
                pass
    if done.returncode not in (0, 1):
        raise RuntimeError(f"{_LINTER}: {(done.stderr or done.stdout).strip()[:2000]}")
    return json.loads(done.stdout or "[]")
