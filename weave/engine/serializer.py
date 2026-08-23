# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Headless graph serialization — save/load engine graphs with no Qt.

Structure mirrors the canvas ``GraphSerializer`` (a ``nodes`` list plus
a ``connections`` list keyed by node id + port name) so tooling can
treat both formats uniformly, but this format is independent and
versioned separately: canvas graphs carry Qt-specific state (geometry,
widget data) that has no headless counterpart.

Usage::

    from weave.engine import serializer

    data = serializer.save_graph([src, dbl, sink])
    serializer.save_graph_file("pipeline.json", [src, dbl, sink])

    registry = serializer.build_registry(Double, Sink)
    nodes = serializer.load_graph(data, registry)
    serializer.run_graph(nodes)   # re-exported convenience

Custom node classes must be instantiable with no arguments (declare
their ports in ``__init__``, as canvas nodes do) and round-trip any
extra internal state via ``get_state()`` / ``restore_state()``.
"""

from __future__ import annotations

import json
from typing import Any, Dict, Iterable, List, Optional, Type

from weave.engine.headless import HeadlessNode, connect, run_graph  # noqa: F401
from weave.logger import get_logger

log = get_logger("EngineSerializer")

__all__ = [
    "FORMAT",
    "build_registry",
    "save_graph",
    "load_graph",
    "save_graph_file",
    "load_graph_file",
]

FORMAT = "weave-headless-1.0"


def build_registry(*classes: Type[HeadlessNode]) -> Dict[str, Type[HeadlessNode]]:
    """Map class names → classes for :func:`load_graph`."""
    return {cls.__name__: cls for cls in classes}


def save_graph(nodes: Iterable[HeadlessNode]) -> Dict[str, Any]:
    """Serialize *nodes* and every connection among them to a dict."""
    node_list = list(nodes)
    ids = {id(n) for n in node_list}

    node_entries: List[Dict[str, Any]] = []
    connections: List[Dict[str, Any]] = []

    for node in node_list:
        node_entries.append({
            "id": node.uid,
            "class": type(node).__name__,
            "title": node.title,
            "inputs": [[p.name, p.data_type] for p in node.inputs],
            "outputs": [[p.name, p.data_type] for p in node.outputs],
            "state": node.get_state(),
        })
        for port in node.outputs:
            for trace in port.connected_traces:
                target = trace.target
                if target is None or id(target.node) not in ids:
                    continue  # dangling or points outside the saved set
                connections.append({
                    "source": [node.uid, port.name],
                    "target": [target.node.uid, target.name],
                })

    return {"format": FORMAT, "nodes": node_entries, "connections": connections}


def load_graph(
    data: Dict[str, Any],
    registry: Optional[Dict[str, Type[HeadlessNode]]] = None,
) -> List[HeadlessNode]:
    """Rebuild a graph saved by :func:`save_graph`.

    Args:
        data: The saved dict.
        registry: Class-name → class map for custom node types
            (see :func:`build_registry`).  Unknown classes fall back to
            plain :class:`HeadlessNode` with the saved port layout —
            structure is preserved, custom ``compute()`` obviously not
            — and a warning is logged.

    Returns:
        The rebuilt nodes in saved order, fully reconnected.
    """
    fmt = data.get("format")
    if fmt != FORMAT:
        raise ValueError(f"Unsupported graph format: {fmt!r} (expected {FORMAT!r})")

    registry = registry or {}
    by_uid: Dict[str, HeadlessNode] = {}
    nodes: List[HeadlessNode] = []

    for entry in data.get("nodes", []):
        cls_name = entry.get("class", "HeadlessNode")
        cls = registry.get(cls_name)
        if cls is None and cls_name != "HeadlessNode":
            log.warning(
                f"load_graph: class {cls_name!r} not in registry — "
                f"rebuilding as plain HeadlessNode (structure only).")

        if cls is not None:
            node = cls()
            node.title = entry.get("title", node.title)
        else:
            node = HeadlessNode(title=entry.get("title", ""))

        # Ensure every saved port exists (subclass __init__ usually
        # creates them; plain nodes and dynamically-ported nodes get
        # them from the file).
        have_in = {p.name for p in node.inputs}
        for name, dtype in entry.get("inputs", []):
            if name not in have_in:
                node.add_input(name, datatype=dtype)
        have_out = {p.name for p in node.outputs}
        for name, dtype in entry.get("outputs", []):
            if name not in have_out:
                node.add_output(name, datatype=dtype)

        node.restore_state(entry.get("state", {}))
        node.uid = entry.get("id", node.uid)

        by_uid[node.uid] = node
        nodes.append(node)

    for conn in data.get("connections", []):
        src_uid, src_port = conn["source"]
        dst_uid, dst_port = conn["target"]
        src_node = by_uid.get(src_uid)
        dst_node = by_uid.get(dst_uid)
        if src_node is None or dst_node is None:
            log.warning(f"load_graph: dropping connection with unknown node "
                        f"({src_uid} -> {dst_uid})")
            continue
        try:
            connect(src_node.output(src_port), dst_node.input(dst_port))
        except KeyError as exc:
            log.warning(f"load_graph: dropping connection, missing port: {exc}")

    return nodes


def save_graph_file(path: str, nodes: Iterable[HeadlessNode], indent: int = 2) -> None:
    """Serialize *nodes* to a JSON file."""
    with open(path, "w", encoding="utf-8") as fh:
        json.dump(save_graph(nodes), fh, indent=indent)


def load_graph_file(
    path: str,
    registry: Optional[Dict[str, Type[HeadlessNode]]] = None,
) -> List[HeadlessNode]:
    """Rebuild a graph from a JSON file written by :func:`save_graph_file`."""
    with open(path, "r", encoding="utf-8") as fh:
        return load_graph(json.load(fh), registry)
