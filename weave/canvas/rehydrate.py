# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Bringing placeholders back to life after a hot load
(``docs/HOT_RELOAD_PLAN.md`` §3.3, Phase 2).

A graph loaded without its plugin holds ghosts (class unknown) and
degraded nodes (class known, state unreadable), each carrying its
original record verbatim.  Loading the missing suite is what turns those
records back into nodes: this pass asks the loader to resolve each
placeholder again and, where the answer is now a real node, rebuilds it
in place — same UUID, same position, same wires.

The rebuild goes through the serializer rather than around it.  The
record a placeholder holds *is* a save record, so the code that restores
a node from a file is the code that restores it from a placeholder;
there is only one restore path to keep correct.
"""

from __future__ import annotations

from contextlib import nullcontext
from dataclasses import dataclass, field
from typing import Any, Dict, List

from weave.engine.migration import Outcome, build_supersedes_index, resolve_node
from weave.logger import get_logger

log = get_logger("Rehydrate")


__all__ = ["RehydrationReport", "is_placeholder", "rehydrate_placeholders"]


@dataclass
class RehydrationReport:
    """Which placeholders came back, and which are still waiting."""

    revived: List[str] = field(default_factory=list)
    still_missing: List[str] = field(default_factory=list)
    failed: Dict[str, str] = field(default_factory=dict)

    @property
    def count(self) -> int:
        return len(self.revived)

    def summary_lines(self) -> List[str]:
        lines: List[str] = []
        if self.revived:
            lines.append(f"Restored {len(self.revived)} placeholder"
                         f"{'' if len(self.revived) == 1 else 's'}: "
                         + ", ".join(sorted(set(self.revived))))
        for name, error in sorted(self.failed.items()):
            lines.append(f"{name} could not be rebuilt: {error}")
        return lines


def is_placeholder(node: Any) -> bool:
    """True for a ghost or a node parked on unreadable state."""
    from weave.canvas.serializer import DEGRADED_RECORD_ATTR

    if getattr(node, "is_ghost", False):
        return True
    return isinstance(getattr(node, DEGRADED_RECORD_ATTR, None), dict)


def _placeholders(canvas) -> List[Any]:
    return [item for item in canvas.items() if is_placeholder(item)]


def rehydrate_placeholders(canvas, registry=None,
                           serializer=None) -> RehydrationReport:
    """Rebuild every placeholder whose class the session now has.

    Safe to call when nothing is waiting: with no placeholders it walks
    the scene once and returns an empty report, which is why the hot
    loader can call it unconditionally.
    """
    report = RehydrationReport()
    if canvas is None:
        return report

    from weave.canvas.serializer import GraphSerializer

    if registry is None:
        from weave.registry import NODE_REGISTRY
        registry = NODE_REGISTRY
    if serializer is None:
        serializer = GraphSerializer(registry)

    pending = _placeholders(canvas)
    if not pending:
        return report

    supersedes = build_supersedes_index(registry)

    # 1. Decide first, change nothing.  A placeholder whose class is
    #    still absent must be left exactly as it is — including its
    #    verbatim record, which is the only copy of that data.
    records: Dict[Any, Dict[str, Any]] = {}
    for node in pending:
        try:
            record = serializer._serialize_node(node)
        except Exception as exc:  # noqa: BLE001 — never lose the node
            log.exception("Could not read placeholder record")
            report.failed[str(getattr(node, "ghost_class", node))] = repr(exc)
            continue

        resolution = resolve_node(
            record.get("class"), record.get("version"),
            record.get("state_api"), record.get("state", {}),
            registry, supersedes_index=supersedes,
            suite=record.get("suite"),
        )
        if resolution.outcome in (Outcome.MISSING, Outcome.DEGRADED):
            report.still_missing.append(str(record.get("class")))
            continue
        records[node] = record

    if not records:
        return report

    # 2. Dissolve the groups over placeholders about to be rebuilt (a
    #    group holds its members' widgets); they are rebuilt at the end.
    from weave.canvas.serializer import _get_node_id
    from weave.group.persist import dissolve_touching, regroup

    group_specs = dissolve_touching(canvas, (_get_node_id(n) for n in records))

    # 3. Capture the wires before the placeholders go.  Connections are
    #    recorded by node id and port name, so they survive the swap.

    id_map = {item: _get_node_id(item) for item in canvas.items()
              if hasattr(item, "get_state") and hasattr(item, "unique_id")}
    doomed_ids = {id_map.get(node) for node in records}
    connections = [
        conn for conn in serializer._serialize_connections(canvas, id_map)
        if conn.get("source_node_id") in doomed_ids
        or conn.get("target_node_id") in doomed_ids
    ]

    batch = nullcontext()
    try:
        from weave.evalcontext import ensure_eval_context
        batch = ensure_eval_context(canvas).restore_batch()
    except Exception as exc:  # noqa: BLE001 — a plain scene has no context
        log.debug("No evaluation context for rehydration: %r", exc)

    with batch:
        node_map = {node_id: item for item, node_id in id_map.items()
                    if node_id not in doomed_ids}

        for node, record in records.items():
            name = str(record.get("class"))
            try:
                if hasattr(canvas, "remove_node"):
                    canvas.remove_node(node)
                else:
                    canvas.removeItem(node)
            except Exception as exc:  # noqa: BLE001
                log.exception("Could not remove placeholder '%s'", name)
                report.failed[name] = repr(exc)
                continue

            rebuilt = serializer._restore_node(canvas, record,
                                               supersedes=supersedes)
            if rebuilt is None:
                # The record is gone from the scene and the node did not
                # come back — say so loudly rather than let it look like
                # a successful load.
                report.failed[name] = "the class resolved but would not build"
                log.error("Rehydration lost '%s': it resolved but the node "
                          "would not build", name)
                continue

            node_map[record.get("id")] = rebuilt
            report.revived.append(name)

        if report.revived:
            serializer._restore_connections(connections, canvas, node_map)

        regroup(canvas, group_specs)

    for line in report.summary_lines():
        log.info(line)
    return report
