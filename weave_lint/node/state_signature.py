#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

weave_lint.node.state_signature — the second revision a version rule needs.

"The state shape changed but ``node_state_api`` did not" is a claim about
two revisions of a file, and a linter sees one.  The missing half is a
committed artifact: ``weave_lint/node_state_manifest.json`` records, per
node class, the shape of its persisted state the last time the manifest
was written.  WV521 compares; ``--write-state-manifest`` rewrites, the
same discipline as a lockfile.

The signature is built from the model, not the source text
(``docs/HOT_RELOAD_PLAN.md`` §5.2):

    ("in",  name, datatype)                   per graph input
    ("out", name, datatype)                   per graph output
    ("wdg", port_name, role, datatype, ctor)  per persisted widget binding
    ("custom", <ast hash of get_state>, <ast hash of restore_state>)

The binding records the *widget class* bound to it, and the manifest
carries a second section keyed by widget class (§5.5).  A widget's
serialized value travels inside ``widget_data`` under the node's binding
name, so a widget that changes its payload from a 2-tuple to a dict, with
the node file untouched, would otherwise be invisible — and the node is
the thing carrying the version number.  The widget's own signature comes
from its ``MirrorContract``: ``default_datatype`` plus the structure of
``read_value`` / ``write_value``, the three declarations that decide the
payload shape, so a refactor elsewhere in the widget does not fire.

Two deliberate precision choices keep false positives down.  ``DISPLAY``
bindings are excluded — they are computed and never persisted, so
including them would flag every cosmetic UI edit.  And the custom arm
hashes ``ast.dump`` of the normalised body, so comments, docstrings and
reformatting do not trip it.
"""
from __future__ import annotations

import ast
import hashlib
import json
import os
import sys
from pathlib import Path
from typing import Any, Optional

from ..common import keyword_map, str_const

#: ``ast.dump`` stopped printing ``None`` and empty-list fields in 3.13, so
#: the same source dumps differently across interpreters. Asking for every
#: field keeps a fingerprint, and so the committed manifest, the same on all
#: supported versions.
_DUMP_KW = {"show_empty": True} if sys.version_info >= (3, 13) else {}


def _dump(node) -> str:
    return ast.dump(node, annotate_fields=True, **_DUMP_KW)

#: Widget binding roles whose value is persisted in ``widget_data``.
#: DISPLAY is excluded on purpose: it is documented as computed /
#: read-only, not persisted and not exposed as a graph port.
PERSISTED_ROLES = {"INPUT", "OUTPUT", "BIDIRECTIONAL", "INTERNAL"}

#: Default location of the committed manifest, relative to the repo root.
MANIFEST_RELPATH = os.path.join("weave_lint", "node_state_manifest.json")

MANIFEST_VERSION = 2

#: The class-level ``__mirror__ = MirrorContract(...)`` declaration.
MIRROR_ATTR = "__mirror__"

#: The contract members that decide the *payload* shape.  Anything else
#: on the contract is presentation or wiring, and changing it does not
#: change what lands in ``widget_data``.
MIRROR_PAYLOAD_KEYS = ("read_value", "write_value")


# ───────────────────────────── signature ──────────────────────────────────

def _norm_role(role: Optional[str]) -> str:
    """``PortRole.INTERNAL`` / ``"internal"`` → ``INTERNAL``."""
    if not role:
        return ""
    return str(role).rsplit(".", 1)[-1].strip("'\"").upper()


def _ast_fingerprint(method) -> str:
    """Stable hash of a method's *structure*.

    ``ast.dump`` after dropping the docstring: renaming a local or
    editing a comment does not change the dump, but any real change to
    the statements does.
    """
    if method is None:
        return ""
    try:
        body = method.body_after_docstring()
        dumped = "".join(_dump(stmt) for stmt in body)
    except Exception:
        dumped = repr(method.name)
    return hashlib.sha256(dumped.encode("utf-8")).hexdigest()[:16]


def signature_parts(ci) -> list[tuple]:
    """The canonical, sorted tuple list a signature hashes.

    Exposed separately so a failing WV521 can say *what* changed rather
    than only that something did.
    """
    parts: list[tuple] = []
    for p in ci.inputs:
        parts.append(("in", p.name or "", (p.datatype or "").lower()))
    for p in ci.outputs:
        parts.append(("out", p.name or "", (p.datatype or "").lower()))
    for rp in ci.registered:
        role = _norm_role(rp.role)
        if role and role not in PERSISTED_ROLES:
            continue
        parts.append(("wdg", rp.name or "", role, (rp.datatype or "").lower(),
                      rp.ctor or ""))
    parts.sort()

    get_state = ci.methods.get("get_state")
    # A declarative node restores its extra state through set_state().
    restore_state = ci.methods.get(
        "set_state" if getattr(ci, "is_spec", False) else "restore_state")
    if get_state is not None or restore_state is not None:
        parts.append(("custom",
                      _ast_fingerprint(get_state),
                      _ast_fingerprint(restore_state)))

    # A dynamic declarative node persists controls its structure() code
    # creates, which no declaration shows — so that code is the shape.
    if getattr(ci, "is_spec", False):
        from .model import spec_classvar, spec_method
        if spec_classvar(ci, "structure_keys") is not None:
            parts.append(("dynamic", *(
                _ast_fingerprint(spec_method(ci, name))
                for name in ("structure", "facts", "legacy_facts"))))
    return parts


def _expr_fingerprint(expr) -> str:
    """Stable hash of one expression's structure (or ``""`` when absent)."""
    if expr is None:
        return ""
    try:
        dumped = _dump(expr)
    except Exception:
        dumped = repr(expr)
    return hashlib.sha256(dumped.encode("utf-8")).hexdigest()[:16]


def mirror_contract_call(ci) -> Optional[ast.Call]:
    """The ``MirrorContract(...)`` call in this class's ``__mirror__``."""
    assign = getattr(ci, "classvars", {}).get(MIRROR_ATTR)
    value = getattr(assign, "value", None)
    return value if isinstance(value, ast.Call) else None


def widget_signature(ci) -> Optional[str]:
    """A widget's payload signature, or ``None`` if it declares no contract.

    ``None`` is the honest answer for a widget with no ``__mirror__``:
    it has not told anyone what it persists, so there is nothing to
    compare and nothing to claim.
    """
    call = mirror_contract_call(ci)
    if call is None:
        return None
    kw = keyword_map(call)
    parts = [
        ("datatype", (str_const(kw.get("default_datatype")) or "").lower()),
        *[(key, _expr_fingerprint(kw.get(key))) for key in MIRROR_PAYLOAD_KEYS],
    ]
    payload = json.dumps(parts, sort_keys=True, separators=(",", ":"))
    return "sha256:" + hashlib.sha256(payload.encode("utf-8")).hexdigest()


def bound_widgets(ci) -> list[str]:
    """Widget class names bound to this node's *persisted* bindings."""
    names: list[str] = []
    for rp in ci.registered:
        role = _norm_role(rp.role)
        if role and role not in PERSISTED_ROLES:
            continue
        if rp.ctor and rp.ctor not in names:
            names.append(rp.ctor)
    return names


def state_signature(ci) -> str:
    """``sha256:…`` over the class's persisted-state shape."""
    payload = json.dumps(signature_parts(ci), sort_keys=True,
                         separators=(",", ":"))
    return "sha256:" + hashlib.sha256(payload.encode("utf-8")).hexdigest()


# ───────────────────────────── manifest ───────────────────────────────────

def repo_root_for(path: str) -> Optional[Path]:
    """Nearest ancestor directory containing ``weave_lint/``."""
    try:
        here = Path(path).resolve()
    except OSError:
        return None
    for parent in [here, *here.parents]:
        if (parent / "weave_lint").is_dir():
            return parent
    return None


def manifest_path_for(path: str) -> Optional[Path]:
    root = repo_root_for(path)
    return (root / MANIFEST_RELPATH) if root else None


def rel_file(fm) -> str:
    """Repo-relative, forward-slash path of a linted file.

    The manifest is committed and read on other machines, so absolute
    paths would make it useless the moment it left this checkout.
    """
    root = repo_root_for(fm.path)
    try:
        p = Path(fm.path).resolve()
        return p.relative_to(root).as_posix() if root else p.name
    except (OSError, ValueError):
        return os.path.basename(fm.path)


def module_path(rel: str) -> str:
    """``weave/plugins/foo/nodes/bar.py`` → ``weave.plugins.foo.nodes.bar``."""
    stem = rel[:-3] if rel.endswith(".py") else rel
    return stem.replace("/", ".").replace("\\", ".")


def declared_state_api(ci) -> Optional[int]:
    """``node_state_api`` as declared **on this class**, if it is a literal."""
    node = ci.classvars.get("node_state_api")
    value = getattr(node, "value", None)
    if isinstance(value, ast.Constant) and isinstance(value.value, int) \
            and not isinstance(value.value, bool):
        return value.value
    return None


def effective_state_api(ci) -> int:
    """Own declaration, else the nearest project-local base's, else 1."""
    for candidate in [ci, *getattr(ci, "bases_resolved", [])]:
        value = declared_state_api(candidate)
        if value is not None:
            return value
    return 1


def entry_for(fm, ci) -> dict[str, Any]:
    rel = rel_file(fm)
    return {
        "suite": module_path(rel),
        "file": rel,
        "state_api": effective_state_api(ci),
        "signature": state_signature(ci),
    }


def widget_entry_for(fm, ci, signature: str) -> dict[str, Any]:
    return {"file": rel_file(fm), "signature": signature}


def build_manifest(models) -> dict[str, Any]:
    """Manifest payload for every node class in the analysed files.

    Widgets travel in their own section: they carry no version number of
    their own — deliberately, §5.5 — so what is recorded here is the
    payload shape a node's ``node_state_api`` is implicitly promising.
    """
    entries: dict[str, Any] = {}
    widgets: dict[str, Any] = {}
    for fm in models:
        for ci in getattr(fm, "classes", []):
            signature = widget_signature(ci)
            if signature is not None:
                widgets[ci.name] = widget_entry_for(fm, ci, signature)
            if getattr(ci, "kind", "") != "node":
                continue
            if getattr(ci, "is_abstract_base", False):
                continue
            entries[ci.name] = entry_for(fm, ci)
    return {"version": MANIFEST_VERSION,
            "classes": dict(sorted(entries.items())),
            "widgets": dict(sorted(widgets.items()))}


def write_manifest(models, path: str) -> int:
    payload = build_manifest(models)
    # The declaration lint (weave-lint tier 1, manifest P1) records its own
    # signature beside ours: keep it for every class still here.
    previous = load_manifest_full(path) or {}
    old_classes = previous.get("classes") if isinstance(previous.get("classes"), dict) else {}
    for name, entry in payload["classes"].items():
        recorded = (old_classes.get(name) or {}).get("declaration_signature")
        if recorded:
            entry["declaration_signature"] = recorded
    Path(path).write_text(json.dumps(payload, indent=2) + "\n",
                          encoding="utf-8")
    _MANIFEST_CACHE.pop(str(path), None)
    return len(payload["classes"])


_MANIFEST_CACHE: dict[str, Optional[dict]] = {}


def load_manifest(path: str) -> Optional[dict[str, Any]]:
    """Read a manifest, cached per path.  ``None`` when absent or invalid.

    A missing manifest is not an error: WV521 and WV522 simply have no
    second revision to compare against and stay silent, which is the
    correct behaviour before anyone has written one.
    """
    data = load_manifest_full(path)
    classes = data.get("classes") if isinstance(data, dict) else None
    return classes if isinstance(classes, dict) else None


def load_manifest_full(path: str) -> Optional[dict[str, Any]]:
    """The whole manifest document, cached per path."""
    key = str(path)
    if key in _MANIFEST_CACHE:
        return _MANIFEST_CACHE[key]
    try:
        data = json.loads(Path(path).read_text(encoding="utf-8"))
        result = data if isinstance(data, dict) else None
    except (OSError, json.JSONDecodeError, AttributeError):
        result = None
    _MANIFEST_CACHE[key] = result
    return result


def manifest_for(fm) -> Optional[dict[str, Any]]:
    """The manifest governing this file, if one is committed."""
    path = manifest_path_for(fm.path)
    return load_manifest(str(path)) if path else None


def widget_manifest_for(fm) -> dict[str, Any]:
    """The widget section of the manifest governing this file."""
    path = manifest_path_for(fm.path)
    data = load_manifest_full(str(path)) if path else None
    widgets = data.get("widgets") if isinstance(data, dict) else None
    return widgets if isinstance(widgets, dict) else {}


def clear_cache() -> None:
    """Drop the manifest cache — for tests and for --write-state-manifest."""
    _MANIFEST_CACHE.clear()
