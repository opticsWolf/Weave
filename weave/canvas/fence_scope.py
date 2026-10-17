# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

The evaluations an undo step actually waits for (R5b).

An undo macro waits for the evaluation fence so the cascade an edit sets
off -- downstream recomputes, the commands they push -- lands in the same
undo step, and a restore waits so the recompute's echoes are not recorded
as new edits. Waiting on the *whole* fence also waits on every unrelated
compute in the graph: an LLM node mid-generation holds every undo for as
long as it runs.

The commands say which nodes they touch (``get_affected_node_uuids``); the
canvas says what is downstream of those. :func:`scoped_fence` counts only
the holds of that cascade, plus what it is blocked on upstream (a dirty
node of the cascade waits at its barrier for a computing source), plus
every hold nothing is known about (anonymous tokens, host holds, holds
whose owner died, owners that are not graph nodes). A command that affects dataflow but names no node
makes the scope unknown, and the whole fence is counted, as before.

``weave_core`` does the same for the Rust document
(``Engine.cascade_of`` / ``Engine.fence_count_for``).
"""
from __future__ import annotations

from typing import Any, Iterable, List, Optional, Set

from weave.canvas.undo_commands import CompoundCommand, build_node_index
from weave.engine.dataflow import DataFlowCore
from weave.engine.scene_scheduler import _downstream_dataflow_nodes

__all__ = ["command_scope", "cascade_nodes", "scoped_fence"]


def _leaves(cmd: Any) -> Iterable[Any]:
    if isinstance(cmd, CompoundCommand):
        for child in cmd.children:
            yield from _leaves(child)
    else:
        yield cmd


def command_scope(commands: Iterable[Any]) -> Optional[Set[str]]:
    """The node uids *commands* touch, or ``None`` when one of them
    affects dataflow without saying where (wait on everything)."""
    uids: Set[str] = set()
    for cmd in commands:
        for leaf in _leaves(cmd):
            touched = set(leaf.get_affected_node_uuids() or ())
            if not touched:
                if getattr(leaf, "affects_dataflow", True):
                    return None
                continue
            uids |= touched
    return uids


def _waiting(node: Any) -> bool:
    """Dirty or queued: it will evaluate, after whatever blocks it."""
    return bool(getattr(node, "_is_dirty", False) or getattr(node, "_eval_pending", False))


def cascade_nodes(canvas: Any, uids: Set[str]) -> List[Any]:
    """The nodes an edit of *uids* can set evaluating: themselves, their
    downstream, and the upstream computes those are blocked on."""
    if not uids:
        return []
    index = build_node_index(canvas)
    stack = [index[u] for u in uids if u in index]
    seen = {}
    while stack:
        node = stack.pop()
        if id(node) in seen:
            continue
        seen[id(node)] = node
        stack.extend(_downstream_dataflow_nodes(node))
    # What the cascade waits on: barrier blockers of its waiting nodes.
    pending = [n for n in seen.values() if _waiting(n)]
    visited = set()
    while pending:
        node = pending.pop()
        if id(node) in visited:
            continue
        visited.add(id(node))
        blockers = getattr(node, "_barrier_blockers", None)
        if blockers is None:
            continue
        try:
            upstream = blockers()
        except (RuntimeError, AttributeError):
            continue
        for src in upstream:
            seen.setdefault(id(src), src)
            if not getattr(src, "_is_computing", False):
                pending.append(src)          # queued or dirty: follow its own blockers
    return list(seen.values())


def scoped_fence(ctx: Any, canvas: Any, commands: Iterable[Any]) -> int:
    """Fence tokens the history should wait on for *commands*."""
    scope = command_scope(commands)
    if scope is None:
        return ctx.count
    members = {id(n) for n in cascade_nodes(canvas, scope)}
    # Only graph nodes outside the cascade are left out; any other owner
    # (a worker object, a tool) is counted, since nothing says where it is.
    return ctx.count_where(
        lambda owner: id(owner) in members or not isinstance(owner, DataFlowCore))
