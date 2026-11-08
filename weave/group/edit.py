# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Applying the configuration dialog's changes (``docs/NODE_GROUPS_PLAN.md``
§2.6, §4.6).

The dialog hands back a :class:`GroupEdit`: the edited spec, the member
inputs it rewired and the members it removed.  :func:`apply_edit` makes
the change as one undo step, built from commands that already exist:

1. ``UngroupCommand``: the group is dissolved as it stood;
2. ``RemoveConnectionsCommand`` / ``AddConnectionCommand``: the rewired
   inputs, now plain canvas wiring;
3. ``MoveNodesCommand``: removed members set down below the group;
4. ``GroupNodesCommand``: the group rebuilt from the edited spec, its
   ports reconciled with the new wiring.

Undo runs them backwards, so it rebuilds the group exactly as it was.
A rebuild moves every member widget twice, which is cheap next to a
dialog and keeps one well-tested path for building a group.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any, Dict, List, Optional, Tuple

from PySide6.QtCore import QPointF

from weave.group.model import GroupSpec, Wire, reconcile_ports, restrict_spec
from weave.group.node import GroupNode
from weave.group.ops import _ports, _wires, group_nodes, member_uid, ungroup
from weave.logger import get_logger

log = get_logger("GroupEdit")

__all__ = ["GroupEdit", "apply_edit", "fit_spec", "wired_outside", "member_wires",
           "member_ports", "REMOVED_GAP"]

#: Space between the group and the members removed from it, set below it.
REMOVED_GAP = 40.0

#: A member port: (member UUID, port name).
PortKey = Tuple[str, str]


@dataclass
class GroupEdit:
    """What the configuration dialog changed."""
    #: The edited spec: labels, visibility and order of the ports,
    #: captions, layout; over the members that stay.
    spec: GroupSpec
    #: Member input → the member output that should feed it, or ``None``
    #: for no internal wire (exposed).  Only the inputs that changed.
    inputs: Dict[PortKey, Optional[PortKey]] = field(default_factory=dict)
    #: Members given back to the canvas.
    removed: List[str] = field(default_factory=list)
    #: Dissolve the group (the dialog's Ungroup button).
    dissolve: bool = False


def wired_outside(member: str, port: str, is_output: bool, members, wires) -> bool:
    """Whether a member port has a wire to a node outside *members*."""
    inside = set(members)
    for w in wires:
        if is_output and (w.src_member, w.src_port) == (member, port):
            if w.dst_member not in inside:
                return True
        if not is_output and (w.dst_member, w.dst_port) == (member, port):
            if w.src_member not in inside:
                return True
    return False


def _port(node: Any, name: str, is_output: bool):
    ports = getattr(node, "outputs" if is_output else "inputs", [])
    return next((p for p in ports if p.name == name), None)


def _unchanged(group: GroupNode, edit: GroupEdit) -> bool:
    return (not edit.inputs and not edit.removed
            and _normal(edit.spec) == _normal(group.current_spec()))


def _normal(spec: GroupSpec) -> Dict[str, Any]:
    """*spec* as a dict, its ports in side and port order (the list's own
    order means nothing)."""
    data = spec.to_dict()
    data["ports"] = sorted(data["ports"], key=lambda p: (p["is_output"], p["order"],
                                                         p["member"], p["port"]))
    return data


def apply_edit(canvas, group: GroupNode, edit: GroupEdit, manager) -> Optional[GroupNode]:
    """Apply *edit* to *group* as one undo step on *manager*.

    Returns the rebuilt group, or ``None`` when the group was dissolved
    (by the edit, or because fewer than two members are left).
    """
    from weave.group.commands import GroupNodesCommand, UngroupCommand

    if edit.dissolve:
        manager.push(UngroupCommand(ungroup(canvas, group)))
        return None
    if _unchanged(group, edit):
        return group

    manager.begin_macro("Edit group")
    try:
        bottom = group.pos().y() + group._total_height
        left = group.pos().x()
        old = ungroup(canvas, group)
        manager.push(UngroupCommand(old))
        members = _live_members(canvas, old)

        _rewire(canvas, members, edit.inputs, manager)

        keep = [m for m in edit.spec.members if m in members and m not in edit.removed]
        removed = [m for m in edit.removed if m in members]
        _set_down(members, removed, left, bottom, manager)
        if len(keep) < 2:
            log.info(f"group {old.title!r} dissolved: {len(keep)} member(s) left")
            return None

        spec = fit_spec(edit.spec, {m: members[m] for m in keep})
        rebuilt = group_nodes(canvas, [members[m] for m in spec.members], spec)
        manager.push(GroupNodesCommand(rebuilt.current_spec()))
        return rebuilt
    finally:
        manager.end_macro()


def _live_members(canvas, spec: GroupSpec) -> Dict[str, Any]:
    from weave.canvas.undo_commands import build_node_index
    index = build_node_index(canvas)
    return {uid: index[uid] for uid in spec.members if uid in index}


def fit_spec(edited: GroupSpec, kept: Dict[str, Any]) -> GroupSpec:
    """*edited* over the *kept* members, its ports following the wiring
    as it is now.  A port wired to the outside can't stay hidden."""
    spec = restrict_spec(edited, kept)
    spec.members = spec.layout.members()
    wires = _wires(kept)
    spec.ports = reconcile_ports(spec.ports, spec.members,
                                 {uid: _ports(n, uid) for uid, n in kept.items()}, wires)
    for entry in spec.ports:
        if not entry.visible and wired_outside(entry.member, entry.port, entry.is_output,
                                               spec.members, wires):
            entry.visible = True
    return spec.validate()


def _rewire(canvas, members: Dict[str, Any], inputs: Dict[PortKey, Optional[PortKey]],
            manager) -> None:
    from weave.canvas.undo_commands import AddConnectionCommand, RemoveConnectionsCommand
    from weave.node.port_utils import ConnectionFactory

    removed: List[Tuple[str, str, str, str]] = []
    added: List[Tuple[str, str, str, str]] = []
    for (dst_member, dst_name), source in inputs.items():
        dst = _port(members.get(dst_member), dst_name, False)
        src = _port(members.get(source[0]), source[1], True) if source else None
        if dst is None or (source is not None and src is None):
            log.warning(f"rewiring {dst_member}.{dst_name}: a port is gone; skipped")
            continue
        traces = list(dst.connected_traces)
        if src is not None and any(t.source is src for t in traces):
            continue
        for trace in traces:
            removed.append((member_uid(trace.source.node), trace.source.name,
                            dst_member, dst_name))
            ConnectionFactory.remove(trace, trigger_compute=True)
        if src is not None and ConnectionFactory.create(
                canvas, src, dst, validate=False, trigger_compute=True) is not None:
            added.append((source[0], source[1], dst_member, dst_name))
    if removed:
        manager.push(RemoveConnectionsCommand(removed))
    for connection in added:
        manager.push(AddConnectionCommand(connection))


def _set_down(members: Dict[str, Any], removed: List[str], left: float, bottom: float,
              manager) -> None:
    """Set the *removed* members down in a row below the group."""
    if not removed:
        return
    from weave.canvas.undo_commands import MoveNodesCommand

    moves = {}
    x, y = left, bottom + REMOVED_GAP
    for uid in removed:
        node = members[uid]
        old = QPointF(node.pos())
        node.setPos(x, y)
        moves[uid] = (old, QPointF(x, y))
        x += float(node._width) + REMOVED_GAP
        node._update_all_connected_traces()
    manager.push(MoveNodesCommand(moves))


def member_wires(group: GroupNode) -> List[Wire]:
    """Every connection touching the group's members, as wires."""
    return _wires(group.members)


def member_ports(group: GroupNode) -> Dict[str, list]:
    """Member UUID → its live ports, inputs then outputs."""
    return {uid: list(n.inputs) + list(n.outputs) for uid, n in group.members.items()}
