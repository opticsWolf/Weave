# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

The group node (``docs/NODE_GROUPS_PLAN.md`` §4.1).

A ``GroupNode`` is a visual shell over live members: a ``Node``, not a
``BaseControlNode``, so it has no ``compute()`` and the engine never
sees it.  Its body is a :class:`~weave.group.body.GroupBody` holding the
members' own widget cores, and its ports are alias ports
(:mod:`weave.group.ports`) for the members' exposed ports.  It is built from a
:class:`~weave.group.model.GroupSpec` and reads its live state back into
one (:meth:`GroupNode.current_spec`).

Grouping and ungrouping -- hiding the members, moving their widgets --
is :mod:`weave.group.ops`'s job; the node only holds the result.

While grouped, the hidden members follow the group: moving the group
moves each member to the group's position plus its offset.  So a
member's position is always where ungrouping puts it back, and anything
that reads it (saving, the minimap) sees the right place.
"""

from __future__ import annotations

import copy
from pathlib import Path
from typing import Any, Dict, Iterable, List, Mapping, Optional, Tuple

from PySide6.QtCore import QPointF, QTimer
from PySide6.QtGui import QColor, QFont
from PySide6.QtWidgets import QGraphicsItem, QGraphicsProxyWidget, QWidget

from weave.group.body import GroupBody
from weave.group.model import GroupPortEntry, GroupSpec, default_port_label
from weave.group.ports import make_group_port
from weave.logger import get_logger
from weave.node.core import Node
from weave.node.enums import NodeState
from weave.node.port import NodePort
from weave.node.subcomponents import DiamondButton
from weave.widgetcore.proxy_mixin import ProxyMixin

log = get_logger("GroupNode")

__all__ = ["GroupNode", "GroupCores", "is_group_node", "derived_state"]

#: How loudly a member state shows on the group, loudest last.
_STATE_RANK = {
    NodeState.NORMAL: 0,
    NodeState.PASSTHROUGH: 1,
    NodeState.DISABLED: 2,
    NodeState.COMPUTING: 3,
    NodeState.ERROR: 4,
}

#: The states the header's slider cycles through.
_USER_STATES = (NodeState.NORMAL, NodeState.PASSTHROUGH, NodeState.DISABLED)


def derived_state(states: Iterable[NodeState]) -> NodeState:
    """The state a group shows for its members' *states*: the worst
    (ERROR > computing > DISABLED > PASSTHROUGH > NORMAL)."""
    return max(states, key=lambda s: _STATE_RANK.get(s, 0), default=NodeState.NORMAL)


def is_group_node(item: Any) -> bool:
    return isinstance(item, GroupNode)


class GroupCores(ProxyMixin):
    """The group's stand-in for a ``WidgetCore``.

    The canvas asks ``node._widget_core`` what lies under the mouse
    (interactive? a popup? a binding's menu?).  For a group the answer
    is in the group's proxy, which holds every member's core; this
    resolves it there, and a binding through the member core that owns
    the widget hit.  It carries no bindings of its own -- the members'
    cores keep theirs, and undo, saving and evaluation still reach them
    through the members.
    """

    def __init__(self, group: "GroupNode") -> None:
        self._group = group

    def _find_proxy(self) -> Optional[QGraphicsProxyWidget]:  # type: ignore[override]
        return self._group.widget_host._proxy

    def bindings(self) -> Dict[str, Any]:
        return {}

    def member_core_of(self, widget: QWidget):
        """The member ``WidgetCore`` that *widget* sits in, or ``None``."""
        cores = {id(core): core for core in self._group.member_cores()}
        cursor: Optional[QWidget] = widget
        while cursor is not None:
            core = cores.get(id(cursor))
            if core is not None:
                return core
            cursor = cursor.parentWidget()
        return None

    def get_binding_at(self, scene_pos: QPointF):
        hit = self.widget_at(scene_pos)
        if hit is None:
            return None
        leaf, _local = hit
        core = self.member_core_of(leaf)
        return core.binding_for_widget(leaf) if core is not None else None


class GroupNode(Node):
    """A node whose body shows its members' widgets."""

    node_name = "Group"
    node_icon = "stack-2"
    node_icon_path = str(Path(__file__).parent.parent / "resources" / "node_icons")

    def __init__(self, spec: GroupSpec, titles: Mapping[str, str]) -> None:
        super().__init__(title=spec.title)
        self.unique_id = spec.uuid
        self._spec = copy.deepcopy(spec)
        #: member UUID → live member node; filled by ``ops.group_nodes``.
        self.members: Dict[str, Node] = {}
        #: The group's ports, each with its spec entry, in spec order.
        self._port_entries: List[Tuple[NodePort, GroupPortEntry]] = []
        self.group_body = GroupBody(spec.layout, titles, captions=spec.captions)
        self.set_content_widget(self.group_body)
        self._widget_core = GroupCores(self)
        if spec.header_color_index is not None:
            self.set_header_color_by_index(spec.header_color_index)
        self.set_outline_style("double")
        self.group_button = DiamondButton(self.header, on_click=self.configure,
                                       tooltip="Configure group")
        self.header.add_button(self.group_button)

    def configure(self) -> None:
        """The group button's action: the configuration dialog
        (``docs/NODE_GROUPS_PLAN.md`` §2.6)."""
        provider = getattr(self.scene(), "_context_menu_provider", None)
        if provider is None:
            log.debug(f"group {self._spec.title!r}: no canvas to configure on")
            return
        # After the click that asked for it: a modal loop inside the
        # canvas' mouse handling would leave the gesture half done.
        QTimer.singleShot(0, lambda: provider.cmd_configure_group(self))

    # ── Members ──────────────────────────────────────────────────────

    @property
    def spec(self) -> GroupSpec:
        """The spec the group was built from (do not edit in place)."""
        return self._spec

    def attach_members(self, members: Mapping[str, Node]) -> None:
        """Take *members* (UUID → node, already hidden) and alias their
        exposed ports onto the group's edges."""
        self.members = dict(members)
        self._make_aliases()
        for member in self.members.values():
            member.state_changed.connect(self._on_member_state)
            member.port_added.connect(self._on_member_ports)
            member.port_removed.connect(self._on_member_ports)
        self._set_caption_icons()
        self._refresh_state()
        self._follow()
        self.auto_resize()
        self.update_geometry()
        self._update_all_connected_traces()

    def _make_aliases(self) -> None:
        """One port on the group's edge per spec entry."""
        titles = {uid: m.header.full_title() for uid, m in self.members.items()}
        for is_output in (False, True):
            for entry in self._spec.ports_on(is_output):
                member = self.members.get(entry.member)
                port = (member.find_port(entry.port, is_output=is_output)
                        if member is not None else None)
                if port is None:
                    log.warning(f"group {self._spec.title!r}: member port "
                                f"{entry.member}.{entry.port} not found; not exposed")
                    continue
                label = entry.label or default_port_label(
                    titles.get(entry.member, entry.member), entry.port)
                alias = make_group_port(self, port, label)
                self._port_entries.append((alias, entry))
                (self.outputs if is_output else self.inputs).append(alias)
                if hasattr(self, "_overlay_color"):
                    alias.set_state_overlay(self._overlay_color)
                port._alias = alias
                if not entry.visible or self.is_minimized:
                    alias.setVisible(False)

    def _drop_aliases(self) -> None:
        for alias, _entry in self._port_entries:
            target = alias._stands_for
            if target is not None and target._alias is alias:
                target._alias = None
            self._detach_port(alias)
        self._port_entries = []

    # ── Members whose ports change ───────────────────────────────────
    #
    # A member may add or remove ports while grouped: dynamic port
    # counts, or a port count set by an input value.  The group's ports
    # follow, by the rule grouping uses (``model.reconcile_ports``):
    # existing entries keep their label, visibility and place, a new
    # port goes last on its side, a removed one goes.  Deferred one
    # event-loop turn, so a burst of changes syncs once.

    def _on_member_ports(self, _port=None) -> None:
        if getattr(self, "_port_sync_pending", False):
            return
        self._port_sync_pending = True
        QTimer.singleShot(0, self._deferred_port_sync)

    def _deferred_port_sync(self) -> None:
        self._port_sync_pending = False
        try:
            if self.members and self.scene() is not None:
                self.sync_ports()
        except RuntimeError as e:   # the group went away meanwhile
            log.debug(f"group port sync skipped: {e}")

    def sync_ports(self) -> bool:
        """Bring the group's ports in line with its members' ports.
        Returns whether anything changed."""
        from weave.group.edit import wired_outside
        from weave.group.model import reconcile_ports
        from weave.group.ops import _ports, _wires

        wires = _wires(self.members)
        members = self._spec.members
        ports = reconcile_ports(self._spec.ports, members,
                                {uid: _ports(m, uid) for uid, m in self.members.items()},
                                wires)
        for entry in ports:
            if not entry.visible and wired_outside(entry.member, entry.port,
                                                   entry.is_output, members, wires):
                entry.visible = True
        live = [(alias._stands_for, entry) for alias, entry in self._port_entries]
        if (_key(ports) == _key(self._spec.ports)
                and all(_owns(port) for port, _entry in live)):
            return False
        self._spec.ports = ports
        self._drop_aliases()
        self._make_aliases()
        self._rebuild_after_port_change()
        return True

    def detach_members(self) -> Dict[str, Node]:
        """Let go of the members: their ports are their own again.

        The alias ports stay (owning no traces) until the group node is
        removed.  Returns the members.
        """
        for alias in self.alias_ports():
            if alias._stands_for._alias is alias:
                alias._stands_for._alias = None
        for member in self.members.values():
            for signal, slot in ((member.state_changed, self._on_member_state),
                                 (member.port_added, self._on_member_ports),
                                 (member.port_removed, self._on_member_ports)):
                try:
                    signal.disconnect(slot)
                except (RuntimeError, TypeError):
                    pass
        members, self.members = self.members, {}
        return members

    def alias_ports(self) -> List[NodePort]:
        return [port for port, _entry in self._port_entries]

    def entry_of(self, port: NodePort) -> Optional[GroupPortEntry]:
        """The spec entry behind one of the group's ports."""
        for alias, entry in self._port_entries:
            if alias is port:
                return entry
        return None

    def _set_ports_visible(self, visible: bool):
        """Minimize hides every port and expanding shows every port; a
        port the spec hides stays hidden."""
        super()._set_ports_visible(visible)
        if visible:
            for alias, entry in self._port_entries:
                if not entry.visible:
                    alias.setVisible(False)

    def _update_all_connected_traces(self):
        """The group's own traces (none) and every trace on an aliased
        member port: they end at the group."""
        super()._update_all_connected_traces()
        for alias, _entry in getattr(self, "_port_entries", []):
            for trace in list(alias._stands_for.connected_traces):
                try:
                    trace.update_path()
                except (RuntimeError, AttributeError) as e:
                    log.debug(f"group trace update skipped: {e}")

    def member_cores(self):
        cores = []
        for member in self.members.values():
            core = getattr(member, "_widget_core", None)
            if core is not None:
                cores.append(core)
        return cores

    def member_pos(self, member: str) -> Tuple[float, float]:
        """Where *member* belongs: the group's position plus its offset."""
        dx, dy = self._spec.offsets[member]
        return self.pos().x() + dx, self.pos().y() + dy

    def _follow(self) -> None:
        for uid, member in self.members.items():
            x, y = self.member_pos(uid)
            if member.pos() != QPointF(x, y):
                member.setPos(x, y)

    def current_spec(self) -> GroupSpec:
        """The spec as the group stands now: position, size, title, layout."""
        spec = copy.deepcopy(self._spec)
        spec.pos = (self.pos().x(), self.pos().y())
        spec.size = (float(self._width), float(self._total_height))
        spec.title = self.header.full_title() or spec.title
        spec.layout = self.group_body.to_tree()
        spec.minimized = bool(self.is_minimized)
        spec.header_color_index = self.get_header_color_index()
        return spec

    # ── Colour ───────────────────────────────────────────────────────

    def set_header_color_by_index(self, index: Optional[int]) -> None:
        """Colour the group's header, and its members' headers with it.

        The members share the group's colour (grouping gave them its
        colour), so they come back out of an ungroup in it.  An undo of
        the change goes through here too and gives them the old one.
        """
        super().set_header_color_by_index(index)
        for member in getattr(self, "members", {}).values():
            member.set_header_color_by_index(index)

    # ── State ────────────────────────────────────────────────────────
    #
    # The group shows its members' worst state, and its slider sets the
    # state of every member.  The members keep their own states: the
    # engine sees them, not the group.

    def state_targets(self) -> List[Node]:
        """The nodes a state change on the group applies to."""
        return list(self.members.values())

    def set_state(self, state: NodeState) -> None:
        """Set *state* on every member; the group then shows it.

        Only the user states fan out; COMPUTING and ERROR belong to a
        member's own evaluation.
        """
        if state not in _USER_STATES:
            log.debug(f"group {self._spec.title!r}: {state} is not set on members")
            return
        for member in self.state_targets():
            member.set_state(state)
        self._refresh_state()

    def cycle_state(self, reverse: bool = False) -> None:
        """The slider: NORMAL → PASSTHROUGH → DISABLED for all members,
        from the state the group shows.  From ERROR it lands on NORMAL."""
        if self._state == NodeState.ERROR:
            self.set_state(NodeState.NORMAL)
            return
        base = self._state if self._state in _USER_STATES else NodeState.NORMAL
        step = -1 if reverse else 1
        self.set_state(_USER_STATES[(_USER_STATES.index(base) + step) % len(_USER_STATES)])

    def _on_member_state(self, _old: Any = None, _new: Any = None) -> None:
        self._refresh_state()

    def _refresh_state(self) -> None:
        """Show the members' worst state and tint each caption."""
        for uid, member in self.members.items():
            self.group_body.pane(uid).caption.set_tint(self.state_tint(member.state))
        shown = derived_state(m.state for m in self.members.values())
        if shown != self._state:
            super().set_state(shown)

    def state_tint(self, state: NodeState) -> Optional[QColor]:
        """A caption's tint for a member in *state*: the state's overlay,
        or for a computing member its icon colour, faint."""
        visuals = self._config.get('state_visuals', {}).get(state.name, {})
        if state == NodeState.COMPUTING:
            color = _as_color(visuals.get('icon_color'))
            if color is not None:
                color.setAlpha(72)
            return color
        color = _as_color(visuals.get('overlay'))
        return color if color is not None and color.alpha() > 0 else None

    def icon_class(self) -> type:
        """The class whose icon the header shows: the chosen member's
        (``spec.icon``), or the group's own."""
        # The header asks while Node.__init__ runs, before the spec is set.
        spec = getattr(self, "_spec", None)
        members = getattr(self, "members", {})
        member = members.get(spec.icon) if spec is not None and spec.icon else None
        return type(member) if member is not None else type(self)

    def _set_caption_icons(self) -> None:
        """Each caption shows its member's icon and title in the header's
        unselected style: its font, and the icon's height and stroke."""
        font = self.caption_font()
        base = self.caption_icon_stroke()
        for uid, member in self.members.items():
            caption = self.group_body.pane(uid).caption
            caption.set_title_font(font)
            caption.show_icon_of(type(member), base)

    def caption_font(self) -> QFont:
        """The header title's font as it is when not selected."""
        cfg = self._config
        font = QFont(cfg['font_family'], cfg['font_size'])
        font.setWeight(cfg['font_weight'])
        font.setItalic(cfg['font_italic'])
        return font

    def caption_icon_stroke(self) -> float:
        """The header's icon stroke, before the font weight scales it."""
        return float(self._config.get('header_icon_default_width', 1.5))

    # ── Qt ───────────────────────────────────────────────────────────

    def itemChange(self, change: QGraphicsItem.GraphicsItemChange, value):
        if (change == QGraphicsItem.GraphicsItemChange.ItemPositionHasChanged
                and getattr(self, "members", None)):
            self._follow()
        return super().itemChange(change, value)


def _key(entries: Iterable[GroupPortEntry]) -> List[Tuple[Any, ...]]:
    """Port entries, comparable regardless of list order."""
    return sorted((e.is_output, e.order, e.member, e.port, e.label, e.visible)
                  for e in entries)


def _owns(port: Optional[NodePort]) -> bool:
    """Whether *port* is still one of its node's ports."""
    if port is None:
        return False
    node = port.node
    return port in (node.outputs if port.is_output else node.inputs)


def _as_color(value: Any) -> Optional[QColor]:
    """A theme colour as a fresh QColor (the theme may give a list)."""
    if isinstance(value, QColor):
        return QColor(value)
    if isinstance(value, (list, tuple)) and len(value) >= 3:
        return QColor(*[int(v) for v in value[:4]])
    return None
