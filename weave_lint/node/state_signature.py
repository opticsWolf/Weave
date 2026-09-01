#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
weave_lint.node.state_signature — the second revision a version rule needs.

"The state shape changed but ``node_state_api`` did not" is a claim about
two revisions of a file, and a linter sees one.  The missing half is a
committed artifact: ``weave_lint/node_state_manifest.json`` records, per
node class, the shape of its persisted state the last time the manifest
was written.  WV521 compares; ``--write-state-manifest`` rewrites, the
same discipline as a lockfile.

The signature is built from the model, not the source text
(``docs/HOT_RELOAD_PLAN.md`` §5.2):

    ("in",  name, datatype)              per graph input
    ("out", name, datatype)              per graph output
    ("wdg", port_name, role, datatype)   per persisted widget binding
    ("custom", <ast hash of get_state>, <ast hash of restore_state>)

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
from pathlib import Path
from typing import Any, Optional

#: Widget binding roles whose value is persisted in ``widget_data``.
#: DISPLAY is excluded on purpose: it is documented as computed /
#: read-only, not persisted and not exposed as a graph port.
PERSISTED_ROLES = {"INPUT", "OUTPUT", "BIDIRECTIONAL", "INTERNAL"}

#: Default location of the committed manifest, relative to the repo root.
MANIFEST_RELPATH = os.path.join("weave_lint", "node_state_manifest.json")

MANIFEST_VERSION = 1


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
        dumped = "".join(ast.dump(stmt, annotate_fields=True) for stmt in body)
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
        parts.append(("wdg", rp.name or "", role, (rp.datatype or "").lower()))
    parts.sort()

    get_state = ci.methods.get("get_state")
    restore_state = ci.methods.get("restore_state")
    if get_state is not None or restore_state is not None:
        parts.append(("custom",
                      _ast_fingerprint(get_state),
                      _ast_fingerprint(restore_state)))
    return parts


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


def build_manifest(models) -> dict[str, Any]:
    """Manifest payload for every node class in the analysed files."""
    entries: dict[str, Any] = {}
    for fm in models:
        for ci in getattr(fm, "classes", []):
            if getattr(ci, "kind", "") != "node":
                continue
            if getattr(ci, "is_abstract_base", False):
                continue
            entries[ci.name] = entry_for(fm, ci)
    return {"version": MANIFEST_VERSION,
            "classes": dict(sorted(entries.items()))}


def write_manifest(models, path: str) -> int:
    payload = build_manifest(models)
    Path(path).write_text(json.dumps(payload, indent=2) + "\n",
                          encoding="utf-8")
    return len(payload["classes"])


_MANIFEST_CACHE: dict[str, Optional[dict]] = {}


def load_manifest(path: str) -> Optional[dict[str, Any]]:
    """Read a manifest, cached per path.  ``None`` when absent or invalid.

    A missing manifest is not an error: WV521 and WV522 simply have no
    second revision to compare against and stay silent, which is the
    correct behaviour before anyone has written one.
    """
    key = str(path)
    if key in _MANIFEST_CACHE:
        return _MANIFEST_CACHE[key]
    try:
        data = json.loads(Path(path).read_text(encoding="utf-8"))
        classes = data.get("classes")
        result = classes if isinstance(classes, dict) else None
    except (OSError, json.JSONDecodeError, AttributeError):
        result = None
    _MANIFEST_CACHE[key] = result
    return result


def manifest_for(fm) -> Optional[dict[str, Any]]:
    """The manifest governing this file, if one is committed."""
    path = manifest_path_for(fm.path)
    return load_manifest(str(path)) if path else None


def clear_cache() -> None:
    """Drop the manifest cache — for tests and for --write-state-manifest."""
    _MANIFEST_CACHE.clear()
