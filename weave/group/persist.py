# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Groups across saves, reloads and copies (``docs/NODE_GROUPS_PLAN.md``
§5, §6, phase 6).

A group is a view over its members, so nothing here stores a node: a
saved group is its :class:`GroupSpec`, and restoring it groups whatever
members came back.  The same few steps serve every path that rebuilds
nodes under a group:

* a file load: :func:`restore_groups` after the nodes and wires;
* a hot reload or a placeholder rehydration: :func:`dissolve_touching`
  before the members are rebuilt, :func:`regroup` after;
* a duplicate: :func:`duplicate_groups` over the cloned members.

A member that did not come back is left out of its group (its pane and
ports go); a group left with fewer than two members is not restored.
Ghost members group like any other node, so a group with a missing
class keeps its shape until the class returns.
"""

from __future__ import annotations

from typing import Any, Iterable, List, Mapping, Optional, Sequence

from weave.group.edit import fit_spec
from weave.group.model import GroupSpec, GroupSpecError, rename_spec
from weave.group.node import GroupNode
from weave.group.ops import group_nodes, groups_on, member_uid, ungroup
from weave.logger import get_logger

log = get_logger("GroupPersist")

__all__ = ["restore_group", "restore_groups", "dissolve_touching", "regroup",
           "duplicate_groups"]


def restore_group(canvas, spec: GroupSpec, nodes: Mapping[str, Any],
                  notes: Optional[List[str]] = None) -> Optional[GroupNode]:
    """Group the members of *spec* found in *nodes* (UUID → node).

    The spec is fitted to the members that are there and to their ports
    and wiring as they are now.  Returns the group, or ``None`` when
    fewer than two members are left or the spec does not fit; what went
    wrong is logged and, with *notes*, appended there.
    """
    def note(text: str) -> None:
        log.warning(text)
        if notes is not None:
            notes.append(text)

    present = {uid: nodes[uid] for uid in spec.members if uid in nodes}
    missing = [uid for uid in spec.members if uid not in present]
    if len(present) < 2:
        note(f"group {spec.title!r} not restored: {len(present)} of its "
             f"{len(spec.members)} members are here")
        return None
    try:
        fitted = fit_spec(spec, present)
        # Each member's saved size: the load laid the members out again
        # before this, and a member keeps its own size while grouped.
        sizes = {uid: node._restored_size for uid, node in present.items()
                 if getattr(node, "_restored_size", None) is not None}
        group = group_nodes(canvas, [present[m] for m in fitted.members], fitted,
                            sizes=sizes)
    except GroupSpecError as e:
        note(f"group {spec.title!r} not restored: {'; '.join(e.problems)}")
        return None
    if missing:
        note(f"group {spec.title!r} restored without {len(missing)} missing member(s)")
    return group


def restore_groups(canvas, records: Iterable[Mapping[str, Any]],
                   nodes: Mapping[str, Any],
                   notes: Optional[List[str]] = None) -> List[GroupNode]:
    """Restore the groups saved as *records* (``GroupSpec.to_dict``) over
    the loaded *nodes* (saved id → node).  A record that can't be read
    is skipped: its members stay on the canvas, ungrouped."""
    groups = []
    for record in records:
        try:
            spec = GroupSpec.from_dict(record)
        except (GroupSpecError, KeyError, TypeError, ValueError) as e:
            title = record.get("title", "?") if isinstance(record, Mapping) else "?"
            text = f"group {title!r} not restored: {e}"
            log.warning(text)
            if notes is not None:
                notes.append(text)
            continue
        group = restore_group(canvas, spec, nodes, notes)
        if group is not None:
            groups.append(group)
    if groups:
        canvas.clearSelection()
    return groups


def dissolve_touching(canvas, uids: Iterable[str]) -> List[GroupSpec]:
    """Ungroup every group with a member in *uids*, recording no undo.

    For code about to rebuild those members; :func:`regroup` with the
    returned specs puts the groups back over the rebuilt nodes.
    """
    wanted = set(uids)
    specs = []
    for group in groups_on(canvas):
        if wanted & set(group.members):
            specs.append(ungroup(canvas, group))
    return specs


def regroup(canvas, specs: Sequence[GroupSpec]) -> List[GroupNode]:
    """Rebuild the groups in *specs* over the nodes now on *canvas*."""
    if not specs:
        return []
    from weave.canvas.undo_commands import build_node_index

    index = build_node_index(canvas)
    groups = [g for g in (restore_group(canvas, spec, index) for spec in specs)
              if g is not None]
    canvas.clearSelection()
    return groups


def duplicate_groups(canvas, groups: Sequence[GroupNode],
                     clones: Mapping[Any, Any]) -> List[GroupNode]:
    """Group the copies of each of *groups*' members as its copy.

    *clones* maps each original member to its clone.  The copy is the
    group as it stands, under a new UUID, moved as far as the clones
    were moved from their originals.
    """
    copies = []
    for group in groups:
        pairs = [(uid, clones.get(node)) for uid, node in group.members.items()]
        cloned = {uid: clone for uid, clone in pairs if clone is not None}
        if not cloned:
            continue
        first_uid, first = next(iter(cloned.items()))
        moved = first.pos() - group.members[first_uid].pos()
        spec = group.current_spec()
        names = {uid: member_uid(cloned[uid]) if uid in cloned else uid
                 for uid in spec.members}
        copy_spec = rename_spec(spec, names, shift=(moved.x(), moved.y()))
        new = restore_group(canvas, copy_spec,
                            {member_uid(c): c for c in cloned.values()})
        if new is not None:
            copies.append(new)
    return copies
