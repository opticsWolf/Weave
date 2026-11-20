# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Grouping and ungrouping on the live canvas (``docs/NODE_GROUPS_PLAN.md``
§4.6).

:func:`group_nodes` builds a :class:`~weave.group.node.GroupNode` over
the given members: it hides them, moves their content widgets into the
group's panes, hides the traces between them and aliases the members'
other ports onto the group, so outside traces end there.  :func:`ungroup`
reverses it exactly and removes the group node.  Nothing is rewired and
nothing is recomputed: the members stay live nodes throughout.

Both are driven by specs, so undo can replay them: a group rebuilt from
its spec puts every member widget back in the pane it had.  Neither
records undo itself -- :mod:`weave.group.commands` does.
"""

from __future__ import annotations

from typing import Any, Dict, Iterable, List, Optional, Sequence, Tuple

from PySide6.QtWidgets import QWidget

from weave.group.model import GroupSpec, GroupSpecError, PortRef, Wire, build_spec
from weave.group.node import GroupNode, is_group_node
from weave.logger import get_logger
from weave.widgets.layout_items import item_widget

log = get_logger("GroupOps")

__all__ = ["group_nodes", "ungroup", "find_group", "groups_on", "member_uid",
           "can_group"]


def member_uid(node: Any) -> str:
    from weave.canvas.undo_commands import get_node_uid
    return get_node_uid(node)


def _canvas_nodes(canvas) -> List[Any]:
    manager = getattr(canvas, "_node_manager", None)
    return list(manager.nodes) if manager is not None else list(canvas.items())


def groups_on(canvas) -> List[GroupNode]:
    """Every group node on *canvas*."""
    return [n for n in _canvas_nodes(canvas) if is_group_node(n)]


def find_group(canvas, uuid: str) -> Optional[GroupNode]:
    for group in groups_on(canvas):
        if member_uid(group) == uuid:
            return group
    return None


def can_group(nodes: Sequence[Any]) -> bool:
    """Whether *nodes* can become one group: two or more plain nodes,
    none a group or in one already."""
    return (len(nodes) >= 2
            and not any(is_group_node(n) or getattr(n, "_group", None) is not None
                        for n in nodes))


# ── Reading the canvas ──────────────────────────────────────────────

def _title(node: Any) -> str:
    header = getattr(node, "header", None)
    if header is not None and hasattr(header, "full_title"):
        return header.full_title()
    return type(node).__name__


def _ports(node: Any, uid: str) -> List[PortRef]:
    refs = [PortRef(uid, p.name, False) for p in getattr(node, "inputs", [])]
    refs += [PortRef(uid, p.name, True) for p in getattr(node, "outputs", [])]
    return refs


def _traces(nodes: Iterable[Any]):
    """Every trace touching *nodes*, once each."""
    seen = set()
    for node in nodes:
        for attr in ("inputs", "outputs"):
            for port in getattr(node, attr, []):
                for trace in list(getattr(port, "connected_traces", [])):
                    if id(trace) not in seen:
                        seen.add(id(trace))
                        yield trace


def _internal_traces(members: Dict[str, Any]):
    """Traces with both ends on members."""
    inside = {id(n) for n in members.values()}
    for trace in _traces(members.values()):
        src, dst = getattr(trace, "source", None), getattr(trace, "target", None)
        if (src is not None and dst is not None
                and id(getattr(src, "node", None)) in inside
                and id(getattr(dst, "node", None)) in inside):
            yield trace


def _wires(members: Dict[str, Any]) -> List[Wire]:
    uid_of = {id(n): uid for uid, n in members.items()}
    wires = []
    for trace in _traces(members.values()):
        src, dst = trace.source, trace.target
        wires.append(Wire(uid_of.get(id(src.node), member_uid(src.node)), src.name,
                          uid_of.get(id(dst.node), member_uid(dst.node)), dst.name))
    return wires


def _spec_for(nodes: Sequence[Any]) -> GroupSpec:
    members = {member_uid(n): n for n in nodes}
    rects = {uid: (n.pos().x(), n.pos().y(), float(n._width), float(n._total_height))
             for uid, n in members.items()}
    spec = build_spec(rects, {uid: _title(n) for uid, n in members.items()},
                      {uid: _ports(n, uid) for uid, n in members.items()},
                      _wires(members))
    first = color_source(nodes)
    if hasattr(first, "get_header_color_index"):
        spec.header_color_index = first.get_header_color_index()
    return spec


def color_source(nodes: Sequence[Any]) -> Any:
    """The node a new group takes its header colour from: the top-left
    one (topmost, then leftmost), the first in reading order."""
    return min(nodes, key=lambda n: (n.pos().y(), n.pos().x()))


# ── Moving the member widgets ───────────────────────────────────────

def _host_layout(member: Any):
    return member.widget_host._widget.layout()


def _take_content(member: Any) -> List[QWidget]:
    """Lift the member's content widgets out of its proxy root."""
    layout = _host_layout(member)
    widgets = []
    for i in range(layout.count()):
        widget = item_widget(layout, i)
        if widget is not None:
            widgets.append(widget)
    for widget in widgets:
        layout.removeWidget(widget)
    return widgets


def _give_content(member: Any, widgets: List[QWidget]) -> None:
    layout = _host_layout(member)
    for widget in widgets:
        layout.addWidget(widget)
        widget.show()


def _retheme(member: Any) -> None:
    """Theme a member's core for the proxy it now sits in.

    The palette and translucency are set on the core's proxy root, which
    a move changes (``theme_mixin``).  The focus and hover flags too.
    """
    core = getattr(member, "_widget_core", None)
    if core is None:
        return
    try:
        if hasattr(core, "_patch_parent_proxy"):
            core._patch_parent_proxy()
        if hasattr(core, "_apply_full_proxy_theme"):
            core._apply_full_proxy_theme()
        if hasattr(member, "_update_colors"):
            member._update_colors(member.isSelected())
    except RuntimeError as e:
        log.debug(f"retheme of a grouped member failed: {e}")


# ── The operations ──────────────────────────────────────────────────

def group_nodes(canvas, nodes: Sequence[Any],
                spec: Optional[GroupSpec] = None,
                sizes: Optional[Dict[str, Tuple[float, float]]] = None) -> GroupNode:
    """Group *nodes* into a new group node on *canvas* and return it.

    Without *spec* the layout, ports and title are inferred from the
    canvas.  With one (undo, a file) it is used as given; its members
    must be exactly *nodes*.

    Raises:
        GroupSpecError: the nodes cannot form a group, or *spec* does
            not match them.
    """
    nodes = list(nodes)
    if not can_group(nodes):
        raise GroupSpecError(["a group needs two or more nodes, none of them grouped"])
    if spec is None:
        spec = _spec_for(nodes)
    spec.validate()
    members = {member_uid(n): n for n in nodes}
    if set(members) != set(spec.members):
        raise GroupSpecError(["the spec's members are not the nodes given"])
    members = {uid: members[uid] for uid in spec.members}

    group = GroupNode(spec, {uid: _title(n) for uid, n in members.items()})
    canvas.add_node(group, spec.pos)

    for uid, member in members.items():
        member.setSelected(False)
        # Its own size, kept while its content lives in the group: what it
        # saves as and what ungrouping gives back. Once the content is
        # gone, a relayout would shrink it to its header.
        member._size_before_group = (sizes or {}).get(uid) or (
            float(member._width), float(member._total_height))
        widgets = _take_content(member)
        group.group_body.pane(uid).adopt(widgets)
        member._group = group
        member.setVisible(False)
    for trace in _internal_traces(members):
        trace.setVisible(False)
    group.attach_members(members)
    for member in members.values():
        _retheme(member)

    group.notify_content_changed()
    group.apply_resize(*spec.size)
    if spec.minimized and not group.is_minimized:
        group.toggle_minimize()
    # After minimizing: a minimized group only shrinks the height it
    # expands to.
    group.set_ports_collapsed(spec.ports_collapsed)
    canvas.clearSelection()
    group.setSelected(True)
    return group


def ungroup(canvas, group: GroupNode) -> GroupSpec:
    """Dissolve *group*: members back where they belong, widgets back in
    their own bodies, internal traces shown, the group node removed.

    Returns the group's spec as it stood, which regroups it exactly.
    """
    spec = group.current_spec()
    positions = {uid: group.member_pos(uid) for uid in group.members}
    members = group.detach_members()
    for uid, member in members.items():
        _give_content(member, group.group_body.pane(uid).release())
        member._group = None
        member.setPos(*positions[uid])
        member.setVisible(True)
        size = getattr(member, "_size_before_group", None)
        member._size_before_group = None
        if size is not None and hasattr(member, "apply_resize"):
            member.apply_resize(*size)
    for trace in _internal_traces(members):
        trace.setVisible(True)
    for member in members.values():
        # Traces that ended at the group's ports end at the member again.
        member._update_all_connected_traces()

    canvas.remove_node(group)
    for member in members.values():
        _retheme(member)
        if hasattr(member, "notify_content_changed"):
            member.notify_content_changed()

    canvas.clearSelection()
    for member in members.values():
        member.setSelected(True)
    return spec
