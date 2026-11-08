# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Kinds from WASM, library and process components, as node classes (P9).

A plugin kind that a ``python`` component provides is a Python class
already. A kind from a WASM, library or process component is only a
declaration and a kernel in ``weave_rs``: a ``RustDocument`` builds it
there, but the canvas and its menus know node classes. This module makes
one from the declaration -- a ``NodeDef`` whose ports and controls are the
declaration's and whose ``compute`` runs the plugin kernel
(``weave_rs.PluginKernel``) -- and registers it, so a plugin kind is
placed, saved, undone and evaluated like any node. The kernel follows
reloads: after ``PluginHost.reload`` the node's next compute runs on the
new build, its state carried over.

:class:`PluginHost` calls :func:`register_component_kinds` after a load and
:func:`unregister_component_kinds` when a set goes.
"""
from __future__ import annotations

import json
from typing import Any, Dict, Iterable, List, Optional

from weave.logger import get_logger

log = get_logger(__name__)

__all__ = ["UNREVIEWED", "definition_for", "register_component_kinds", "release_component_kinds", "unregister_component_kinds",
           "component_kind_names"]

#: The tag a scratch set's kinds carry (``weave_plugin::UNREVIEWED``):
#: nobody has reviewed them yet.
UNREVIEWED = "unreviewed"

#: The module generated classes claim (their saved ``module``).
MODULE = "weave.plugins.components"

_registered: Dict[str, Any] = {}
#: Which hosts (by :func:`id`) hold each registered kind: a class lives
#: while one does, so a host that refused a set, or never loaded it, does
#: not find another host's kinds.
_owners: Dict[str, set] = {}


def _controls(rows: Iterable[Dict[str, Any]]) -> tuple:
    from weave.spec.declaration import item_from_schema
    out = []
    for row in rows:
        try:
            out.append(item_from_schema(row))
        except (KeyError, TypeError, ValueError) as exc:
            log.warning("plugin kind control %r skipped (%s)", row.get("name"), exc)
    return tuple(out)


def definition_for(decl: Dict[str, Any]) -> type:
    """A ``NodeDef`` subclass for the plugin kind *decl* declares."""
    import weave_rs
    from weave.spec.definition import Execution, NodeDef
    from weave.spec.fields import Input, Output

    kind = decl["kind"]
    meta = decl.get("meta") or {}
    tags = list(meta.get("tags") or [])
    unreviewed = UNREVIEWED in tags

    def compute(self: Any, values: Dict[str, Any], ctx: Any) -> Dict[str, Any]:
        if self._kernel is None:
            self._kernel = weave_rs.PluginKernel(kind)
            if self._pending_state is not None:
                self._kernel.set_state(self._pending_state)
                self._pending_state = None
        return dict(self._kernel.compute(dict(values)))

    def get_state(self: Any) -> Dict[str, Any]:
        if self._kernel is None:
            return {"plugin_state": self._pending_state} if self._pending_state is not None else {}
        state = self._kernel.get_state()
        return {"plugin_state": state} if state is not None else {}

    def set_state(self: Any, state: Dict[str, Any]) -> None:
        saved = (state or {}).get("plugin_state")
        if self._kernel is not None:
            self._kernel.set_state(saved)
        else:
            self._pending_state = saved

    attrs: Dict[str, Any] = {
        "__module__": MODULE,
        "__qualname__": kind,
        "__doc__": meta.get("description") or f"{kind} (a plugin component's kind)",
        # A scratch set's kind says so wherever its name shows: the
        # palette, menus and a new node's header.
        "node_name": (meta.get("name") or kind) + (" (unreviewed)" if unreviewed else ""),
        "node_class": meta.get("class") or "Plugins",
        "node_subclass": meta.get("subclass"),
        "node_description": meta.get("description") or "",
        "node_tags": tags,
        "node_unreviewed": unreviewed,
        "node_examples": list(decl.get("examples") or []),
        "node_capabilities": list(decl.get("capabilities") or []),
        "node_state_api": int((decl.get("state") or {}).get("api") or 1),
        "node_plugin_kind": kind,
        "execution": Execution.ACTIVE,
        "inputs": tuple(Input(p["name"], p.get("datatype") or "any") for p in decl.get("inputs", [])),
        "outputs": tuple(Output(p["name"], p.get("datatype") or "any") for p in decl.get("outputs", [])),
        "controls": _controls(decl.get("controls") or []),
        "compute": compute,
        "get_state": get_state,
        "set_state": set_state,
        "_kernel": None,
        "_pending_state": None,
    }
    return type(kind, (NodeDef,), attrs)


def component_kind_names() -> List[str]:
    """The plugin kinds registered as classes now."""
    return sorted(_registered)


def register_component_kinds(kinds: Iterable[str], registry: Any = None, owner: Optional[int] = None) -> List[str]:
    """Register a class for each of *kinds* that ``weave_rs`` serves and
    that has no class yet; returns those registered. *owner* (a host's
    id) holds the class until it releases it."""
    import weave_rs
    if not hasattr(weave_rs, "PluginKernel"):
        return []
    if registry is None:
        from weave.registry import NODE_REGISTRY as registry
    from weave.spec.registration import materialize
    decls = {k: json.loads(t) for k, t in weave_rs.plugin_kinds()}
    out = []
    for kind in kinds:
        if kind in _registered and owner is not None:
            _owners.setdefault(kind, set()).add(owner)
        if kind in _registered or kind not in decls or registry.get_node_class(kind) is not None:
            continue
        defn = definition_for(decls[kind])
        cls = materialize(defn)
        registry.register(cls)
        _registered[kind] = cls
        if owner is not None:
            _owners.setdefault(kind, set()).add(owner)
        out.append(kind)
    return out


def release_component_kinds(owner: int, kinds: Optional[Iterable[str]] = None, registry: Any = None) -> List[str]:
    """*owner* lets go of *kinds* (all it holds when None); a class no host
    holds leaves the registry. Returns the kinds unregistered."""
    held = [k for k, o in _owners.items() if owner in o] if kinds is None else list(kinds)
    gone = []
    for kind in held:
        o = _owners.get(kind)
        if o is None:
            continue
        o.discard(owner)
        if not o:
            del _owners[kind]
            gone.append(kind)
    return unregister_component_kinds(gone, registry)


def unregister_component_kinds(kinds: Iterable[str], registry: Any = None) -> List[str]:
    """Take the classes of *kinds* back out of the registry."""
    if registry is None:
        from weave.registry import NODE_REGISTRY as registry
    out = []
    for kind in kinds:
        _owners.pop(kind, None)
        cls = _registered.pop(kind, None)
        if cls is not None and registry.get_node_class(kind) is cls:
            registry.unregister(cls)
            out.append(kind)
    return out


def definition_of_kind(kind: str) -> Optional[type]:
    """The generated definition behind a registered plugin kind."""
    cls = _registered.get(kind)
    return getattr(cls, "node_definition", cls) if cls is not None else None
