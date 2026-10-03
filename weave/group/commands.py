# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Undo commands for grouping (``docs/NODE_GROUPS_PLAN.md`` §4.6).

Each holds a :class:`~weave.group.model.GroupSpec` and finds everything
else by UUID, so it survives the group node and the members being
rebuilt in between.  Like every Weave command, it is pushed after the
action was performed (``UndoManager.push`` records, it does not run).
"""

from __future__ import annotations

import copy
from typing import Set

from weave.canvas.undo_commands import UndoCommand, build_node_index
from weave.group.model import GroupSpec
from weave.group.ops import find_group, group_nodes, ungroup
from weave.logger import get_logger

log = get_logger("GroupCommands")

__all__ = ["GroupNodesCommand", "UngroupCommand"]


def _regroup(canvas, spec: GroupSpec) -> None:
    index = build_node_index(canvas)
    missing = [uid for uid in spec.members if uid not in index]
    if missing:
        log.warning(f"cannot regroup {spec.title!r}: members {missing} are gone")
        return
    group_nodes(canvas, [index[uid] for uid in spec.members], copy.deepcopy(spec))


class _GroupCommand(UndoCommand):
    # Grouping only moves widgets and hides items; nothing recomputes.
    affects_dataflow = False

    def __init__(self, spec: GroupSpec) -> None:
        super().__init__()
        self._spec = copy.deepcopy(spec)

    @property
    def spec(self) -> GroupSpec:
        return self._spec

    def get_affected_node_uuids(self) -> Set[str]:
        return set(self._spec.members) | {self._spec.uuid}


class GroupNodesCommand(_GroupCommand):
    """The group in *spec* was made."""

    @property
    def description(self) -> str:
        return f"Group {len(self._spec.members)} nodes"

    def undo(self, canvas) -> None:
        group = find_group(canvas, self._spec.uuid)
        if group is not None:
            # Redo rebuilds the group as it was when undone, not as made.
            self._spec = ungroup(canvas, group)

    def redo(self, canvas) -> None:
        _regroup(canvas, self._spec)


class UngroupCommand(_GroupCommand):
    """The group in *spec* was dissolved."""

    @property
    def description(self) -> str:
        return "Ungroup"

    def undo(self, canvas) -> None:
        _regroup(canvas, self._spec)

    def redo(self, canvas) -> None:
        group = find_group(canvas, self._spec.uuid)
        if group is not None:
            # Undo rebuilds the group as it was when dissolved again.
            self._spec = ungroup(canvas, group)
