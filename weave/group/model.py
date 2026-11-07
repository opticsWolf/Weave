# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

The group model (``docs/NODE_GROUPS_PLAN.md`` §3).

:class:`GroupSpec` is the whole truth about a group.  The group node is
built from it, the configuration dialog edits a copy, undo keeps two,
and the file saves it.  Members are named by UUID only, never held as
objects, so a spec survives hot reload, ghosts and undo unchanged.

Also here, all pure: the title rule (:func:`group_title`), which member
ports a group exposes (:func:`infer_ports`), and :func:`build_spec`,
which puts a new group's spec together from what the canvas knows about
the selected nodes.  For the configuration dialog: :func:`restrict_spec`
drops members, :func:`reconcile_ports` follows a change of wiring, and
:func:`splits_of` lists the layout's splits.

No Qt: positions and sizes are plain tuples.
"""

from __future__ import annotations

import copy
import uuid as _uuid
from dataclasses import dataclass, field, replace
from typing import (Any, Collection, Dict, Iterator, List, Mapping, NamedTuple,
                    Optional, Sequence, Tuple)

__all__ = [
    "GROUP_TITLE_MAX", "SPEC_VERSION",
    "GroupSpecError", "PortRef", "Wire",
    "GroupPortEntry", "SplitNode", "GroupSpec",
    "group_title", "default_port_label", "infer_ports", "build_spec",
    "prune_layout", "restrict_spec", "reconcile_ports", "splits_of", "rename_spec",
]

#: Version of the spec's dict form, written with every spec.
SPEC_VERSION = 1

#: Longest generated title, in characters (see :func:`group_title`).
GROUP_TITLE_MAX = 64

_TITLE_PREFIX = "Group: "
_TITLE_JOIN = " + "
_TITLE_MORE = " + …"
_ORIENTATIONS = ("h", "v")


class GroupSpecError(ValueError):
    """A spec that does not describe a valid group.

    ``problems`` lists every problem found, not just the first.
    """

    def __init__(self, problems: Sequence[str]) -> None:
        self.problems = list(problems)
        super().__init__("invalid group spec: " + "; ".join(self.problems))


class PortRef(NamedTuple):
    """One member port: its member's UUID, its name and its side."""
    member: str
    port: str
    is_output: bool


class Wire(NamedTuple):
    """A connection, from an output port to an input port."""
    src_member: str
    src_port: str
    dst_member: str
    dst_port: str


# ── Spec parts ──────────────────────────────────────────────────────

@dataclass
class GroupPortEntry:
    """A member port the group exposes as one of its own ports."""
    member: str
    port: str
    is_output: bool
    #: The group port's label; ``None`` shows ``Member · port``.
    label: Optional[str] = None
    visible: bool = True
    #: Position among the group's ports on the same side.
    order: int = 0

    @property
    def ref(self) -> PortRef:
        return PortRef(self.member, self.port, self.is_output)

    def to_dict(self) -> Dict[str, Any]:
        return {
            "member": self.member, "port": self.port, "is_output": self.is_output,
            "label": self.label, "visible": self.visible, "order": self.order,
        }

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> "GroupPortEntry":
        return cls(
            member=str(data["member"]), port=str(data["port"]),
            is_output=bool(data["is_output"]),
            label=data.get("label"), visible=bool(data.get("visible", True)),
            order=int(data.get("order", 0)),
        )


@dataclass
class SplitNode:
    """A node of the layout tree: a member pane, or a split of panes.

    A leaf has ``member`` set and nothing else.  A split has an
    ``orientation`` (``"h"``: panes side by side, ``"v"``: stacked), two
    or more ``children``, and one size per child.  Sizes are weights
    (canvas pixels when inferred); the body scales them to its size.
    """
    orientation: Optional[str] = None
    sizes: List[int] = field(default_factory=list)
    children: List["SplitNode"] = field(default_factory=list)
    member: Optional[str] = None

    @classmethod
    def leaf(cls, member: str) -> "SplitNode":
        return cls(member=member)

    @classmethod
    def split(cls, orientation: Optional[str], children: Sequence["SplitNode"],
              sizes: Sequence[int]) -> "SplitNode":
        return cls(orientation=orientation, children=list(children), sizes=list(sizes))

    @property
    def is_leaf(self) -> bool:
        return self.member is not None

    def members(self) -> List[str]:
        """Member UUIDs in reading order: left to right, top to bottom."""
        return list(self._walk())

    def _walk(self) -> Iterator[str]:
        if self.is_leaf:
            yield self.member  # type: ignore[misc]
            return
        for child in self.children:
            yield from child._walk()

    def problems(self, path: str = "layout") -> List[str]:
        """What is wrong with this subtree's shape (empty when valid)."""
        found: List[str] = []
        if self.is_leaf:
            if self.orientation is not None or self.children or self.sizes:
                found.append(f"{path}: a member pane has no orientation, sizes or children")
            if not self.member:
                found.append(f"{path}: a member pane needs a member UUID")
            return found
        if self.orientation not in _ORIENTATIONS:
            found.append(f"{path}: orientation must be 'h' or 'v', not {self.orientation!r}")
        if len(self.children) < 2:
            found.append(f"{path}: a split needs at least two panes")
        if len(self.sizes) != len(self.children):
            found.append(f"{path}: {len(self.sizes)} sizes for {len(self.children)} panes")
        if any(s < 0 for s in self.sizes):
            found.append(f"{path}: pane sizes cannot be negative")
        for k, child in enumerate(self.children):
            found.extend(child.problems(f"{path}[{k}]"))
        return found

    def to_dict(self) -> Dict[str, Any]:
        if self.is_leaf:
            return {"member": self.member}
        return {
            "orientation": self.orientation, "sizes": list(self.sizes),
            "children": [c.to_dict() for c in self.children],
        }

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> "SplitNode":
        if "member" in data:
            return cls.leaf(str(data["member"]))
        return cls.split(
            data.get("orientation"),
            [cls.from_dict(c) for c in data.get("children", [])],
            [int(s) for s in data.get("sizes", [])],
        )


# ── The spec ────────────────────────────────────────────────────────

@dataclass
class GroupSpec:
    """Everything that defines one group (``docs/NODE_GROUPS_PLAN.md`` §3)."""
    uuid: str
    title: str
    pos: Tuple[float, float]
    size: Tuple[float, float]
    #: Member node UUIDs in reading order (the layout's leaf order).
    members: List[str]
    #: Member position minus group position, to put members back on ungroup.
    offsets: Dict[str, Tuple[float, float]]
    layout: SplitNode
    ports: List[GroupPortEntry] = field(default_factory=list)
    captions: bool = True
    header_color_index: Optional[int] = None
    minimized: bool = False
    #: The group's ports collapsed into its header's summary ports.
    ports_collapsed: bool = False
    #: The member whose icon the group's header shows; None for the
    #: group icon.
    icon: Optional[str] = None

    def problems(self) -> List[str]:
        """Every way this spec is not a valid group (empty when valid)."""
        found: List[str] = []
        if not self.uuid:
            found.append("a group needs a UUID")
        if len(self.members) < 2:
            found.append(f"a group needs at least two members, not {len(self.members)}")
        if len(set(self.members)) != len(self.members):
            found.append("a member is listed twice")

        found.extend(self.layout.problems())
        members = set(self.members)
        panes = self.layout.members()
        if len(set(panes)) != len(panes):
            found.append("a member has two panes in the layout")
        if set(panes) != members:
            missing = sorted(members - set(panes))
            extra = sorted(set(panes) - members)
            if missing:
                found.append(f"members without a pane: {missing}")
            if extra:
                found.append(f"panes for non-members: {extra}")

        if set(self.offsets) != members:
            found.append("every member needs an offset, and only members")

        seen = set()
        for entry in self.ports:
            if entry.member not in members:
                found.append(f"port {entry.port!r} belongs to non-member {entry.member!r}")
            if entry.ref in seen:
                found.append(f"port {entry.port!r} of {entry.member!r} is exposed twice")
            seen.add(entry.ref)
        if self.icon is not None and self.icon not in members:
            found.append(f"the icon's member {self.icon!r} is not a member")
        if self.size[0] < 0 or self.size[1] < 0:
            found.append("a group's size cannot be negative")
        return found

    def validate(self) -> "GroupSpec":
        """Raise :class:`GroupSpecError` unless valid; returns ``self``."""
        found = self.problems()
        if found:
            raise GroupSpecError(found)
        return self

    def ports_on(self, is_output: bool) -> List[GroupPortEntry]:
        """The exposed ports on one side, in their order."""
        side = [p for p in self.ports if p.is_output == is_output]
        return sorted(side, key=lambda p: p.order)

    def to_dict(self) -> Dict[str, Any]:
        return {
            "version": SPEC_VERSION,
            "uuid": self.uuid,
            "title": self.title,
            "pos": list(self.pos),
            "size": list(self.size),
            "members": list(self.members),
            "offsets": {m: list(o) for m, o in self.offsets.items()},
            "layout": self.layout.to_dict(),
            "ports": [p.to_dict() for p in self.ports],
            "captions": self.captions,
            "header_color_index": self.header_color_index,
            "minimized": self.minimized,
            "icon": self.icon,
            **({"ports_collapsed": True} if self.ports_collapsed else {}),
        }

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> "GroupSpec":
        """Rebuild a spec from :meth:`to_dict` output, and validate it.

        Raises:
            GroupSpecError: the data is not a valid group, or comes from
                a newer spec version.
        """
        version = int(data.get("version", SPEC_VERSION))
        if version > SPEC_VERSION:
            raise GroupSpecError([f"spec version {version} is newer than {SPEC_VERSION}"])
        try:
            spec = cls(
                uuid=str(data["uuid"]),
                title=str(data.get("title", "")),
                pos=_pair(data.get("pos", (0, 0))),
                size=_pair(data.get("size", (0, 0))),
                members=[str(m) for m in data["members"]],
                offsets={str(m): _pair(o) for m, o in data.get("offsets", {}).items()},
                layout=SplitNode.from_dict(data["layout"]),
                ports=[GroupPortEntry.from_dict(p) for p in data.get("ports", [])],
                captions=bool(data.get("captions", True)),
                header_color_index=data.get("header_color_index"),
                minimized=bool(data.get("minimized", False)),
                ports_collapsed=bool(data.get("ports_collapsed", False)),
                icon=None if data.get("icon") is None else str(data["icon"]),
            )
        except (KeyError, TypeError, ValueError) as exc:
            raise GroupSpecError([f"malformed spec data: {exc!r}"]) from exc
        return spec.validate()


def _pair(value: Sequence[float]) -> Tuple[float, float]:
    a, b = value
    return float(a), float(b)


# ── Building a new group ────────────────────────────────────────────

def group_title(names: Sequence[str], limit: int = GROUP_TITLE_MAX) -> str:
    """``Group: A + B + C``, at most *limit* characters, cut at whole names.

    Names are added in order while they fit.  When any are left out the
    title ends in `` + …``, which counts toward the limit.  The first
    name is always included whole, so a title whose first name alone is
    too long is longer than *limit* rather than cut inside a name.
    """
    names = [n.strip() or "Untitled" for n in names]
    if not names:
        return _TITLE_PREFIX.rstrip(": ")
    full = _TITLE_PREFIX + _TITLE_JOIN.join(names)
    if len(full) <= limit:
        return full
    kept = [names[0]]
    for name in names[1:]:
        if len(_TITLE_PREFIX + _TITLE_JOIN.join(kept + [name]) + _TITLE_MORE) > limit:
            break
        kept.append(name)
    more = _TITLE_MORE if len(kept) < len(names) else ""
    return _TITLE_PREFIX + _TITLE_JOIN.join(kept) + more


def default_port_label(member_title: str, port: str) -> str:
    """A group port's label when the user has not named it."""
    return f"{member_title} · {port}"


def infer_ports(members: Sequence[str],
                member_ports: Mapping[str, Sequence[PortRef]],
                wires: Sequence[Wire]) -> List[GroupPortEntry]:
    """The member ports a new group exposes, all visible.

    Every port not wired to another member is exposed, whether it is
    wired to the outside or free (``docs/NODE_GROUPS_PLAN.md`` §2.3).  An
    output wired both to a member and to the outside is exposed too.
    Order: by member in *members* order, then each member's own port
    order, counted separately for inputs and outputs.
    """
    inside = set(members)
    internal = set()
    outward = set()
    for w in wires:
        if w.src_member in inside and w.dst_member in inside:
            internal.add(PortRef(w.src_member, w.src_port, True))
            internal.add(PortRef(w.dst_member, w.dst_port, False))
        elif w.src_member in inside:
            outward.add(PortRef(w.src_member, w.src_port, True))
    # An output that also feeds the outside stays exposed: its outside
    # traces need a port on the group to end at.
    internal -= outward

    entries: List[GroupPortEntry] = []
    order = {False: 0, True: 0}
    for member in members:
        for ref in member_ports.get(member, ()):
            if ref.member != member:
                raise ValueError(f"port {ref.port!r} listed under {member!r} "
                                 f"belongs to {ref.member!r}")
            if ref in internal:
                continue
            entries.append(GroupPortEntry(member, ref.port, ref.is_output,
                                          order=order[ref.is_output]))
            order[ref.is_output] += 1
    return entries


def build_spec(rects: Mapping[str, Sequence[float]],
               titles: Mapping[str, str],
               member_ports: Mapping[str, Sequence[PortRef]],
               wires: Sequence[Wire],
               *,
               uuid: Optional[str] = None,
               header_color_index: Optional[int] = None) -> GroupSpec:
    """The spec of a new group over the members at *rects*.

    Args:
        rects: Member UUID → ``(x, y, w, h)`` on the canvas.
        titles: Member UUID → node title.
        member_ports: Member UUID → its ports, in the node's port order.
        wires: The connections touching the members (others are ignored).
        uuid: The group's UUID; a new one when omitted.
        header_color_index: The group's header colour (the plan takes
            the first member's).

    The layout, the member order, the title and the exposed ports are
    all inferred.  The group sits where the members' bounding box was.

    Raises:
        GroupSpecError: fewer than two members, or a member without a
            title or rectangle.
    """
    from weave.group.layout import infer_layout

    if len(rects) < 2:
        raise GroupSpecError([f"a group needs at least two members, not {len(rects)}"])
    missing = [m for m in rects if m not in titles]
    if missing:
        raise GroupSpecError([f"members without a title: {missing}"])

    layout = infer_layout(rects)
    members = layout.members()
    boxes = {m: tuple(float(v) for v in rects[m]) for m in members}
    left = min(b[0] for b in boxes.values())
    top = min(b[1] for b in boxes.values())
    right = max(b[0] + b[2] for b in boxes.values())
    bottom = max(b[1] + b[3] for b in boxes.values())

    return GroupSpec(
        uuid=uuid or str(_uuid.uuid4()),
        title=group_title([titles[m] for m in members]),
        pos=(left, top),
        size=(right - left, bottom - top),
        members=members,
        offsets={m: (boxes[m][0] - left, boxes[m][1] - top) for m in members},
        layout=layout,
        ports=infer_ports(members, member_ports, wires),
        header_color_index=header_color_index,
    ).validate()


# ── Editing a group ─────────────────────────────────────────────────

def prune_layout(layout: SplitNode, keep: Collection[str]) -> Optional[SplitNode]:
    """*layout* with only the panes of members in *keep*.

    A split left with one pane becomes that pane, and one left with none
    goes; ``None`` when no pane is left at all.
    """
    if layout.is_leaf:
        return copy.deepcopy(layout) if layout.member in keep else None
    children: List[SplitNode] = []
    sizes: List[int] = []
    for child, size in zip(layout.children, layout.sizes, strict=True):
        pruned = prune_layout(child, keep)
        if pruned is not None:
            children.append(pruned)
            sizes.append(size)
    if not children:
        return None
    if len(children) == 1:
        return children[0]
    return SplitNode.split(layout.orientation, children, sizes)


def restrict_spec(spec: GroupSpec, keep: Collection[str]) -> GroupSpec:
    """A copy of *spec* over the members in *keep* only: their panes,
    offsets and exposed ports.  Not validated: with fewer than two
    members left it is no group, and the caller dissolves it."""
    members = [m for m in spec.members if m in keep]
    layout = prune_layout(spec.layout, members)
    return replace(
        copy.deepcopy(spec),
        members=members,
        offsets={m: spec.offsets[m] for m in members},
        layout=layout if layout is not None else SplitNode(),
        ports=[replace(p) for p in spec.ports if p.member in keep],
        icon=spec.icon if spec.icon in members else None,
    )


def reconcile_ports(entries: Sequence[GroupPortEntry],
                    members: Sequence[str],
                    member_ports: Mapping[str, Sequence[PortRef]],
                    wires: Sequence[Wire], *, renumber: bool = True) -> List[GroupPortEntry]:
    """The exposed ports once the members or their wiring changed.

    Which ports are exposed follows :func:`infer_ports`.  A port that
    stays exposed keeps its entry: label, visibility and place.  A newly
    exposed one goes last on its side, visible.  *entries* may hold more
    than one entry for a port; the first wins.

    With *renumber*, orders are renumbered from 0 on each side.  Without,
    kept entries keep their order values, so an entry offered again later
    (the dialog's undo of a choice) slots back where it was.
    """
    wanted = infer_ports(members, member_ports, wires)
    wanted_refs = {e.ref for e in wanted}
    kept: Dict[PortRef, GroupPortEntry] = {}
    for e in entries:
        if e.ref in wanted_refs and e.ref not in kept:
            kept[e.ref] = e
    result: List[GroupPortEntry] = []
    for is_output in (False, True):
        side = sorted((e for e in kept.values() if e.is_output == is_output),
                      key=lambda e: e.order)
        new = [e for e in wanted if e.is_output == is_output and e.ref not in kept]
        if renumber:
            result.extend(replace(e, order=k) for k, e in enumerate(side + new))
        else:
            start = max((e.order for e in side), default=-1) + 1
            result.extend(replace(e) for e in side)
            result.extend(replace(e, order=start + k) for k, e in enumerate(new))
    return result


def _rename_layout(layout: SplitNode, names: Mapping[str, str]) -> SplitNode:
    if layout.is_leaf:
        return SplitNode.leaf(names[layout.member])
    return SplitNode.split(layout.orientation,
                           [_rename_layout(c, names) for c in layout.children],
                           list(layout.sizes))


def rename_spec(spec: GroupSpec, names: Mapping[str, str], *,
                uuid: Optional[str] = None,
                shift: Tuple[float, float] = (0.0, 0.0)) -> GroupSpec:
    """A copy of *spec* over other members: each member UUID ``m`` becomes
    ``names[m]`` everywhere.  The copy gets *uuid* (a new one if not
    given) and its position moved by *shift*.  For duplicating a group.
    """
    return replace(
        copy.deepcopy(spec),
        uuid=uuid or str(_uuid.uuid4()),
        pos=(spec.pos[0] + shift[0], spec.pos[1] + shift[1]),
        members=[names[m] for m in spec.members],
        offsets={names[m]: off for m, off in spec.offsets.items()},
        layout=_rename_layout(spec.layout, names),
        ports=[replace(p, member=names[p.member]) for p in spec.ports],
        icon=names[spec.icon] if spec.icon is not None else None,
    )


def adopt_sizes(layout: SplitNode, sized: Optional[SplitNode]) -> SplitNode:
    """A copy of *layout* that takes its sizes from *sized* where they fit.

    For a group's dock panel, which keeps its own pane sizes beside the
    group's (§9).  *layout* stays the authority on the shape: a split
    takes *sized*'s sizes only where *sized* has a split at the same place
    with the same orientation and the same members in each pane.  Members
    missing from *layout* are pruned from *sized* first, so removing one
    keeps the sizes of the splits it was not part of.
    """
    result = copy.deepcopy(layout)
    if sized is not None:
        sized = prune_layout(sized, set(layout.members()))
    if sized is not None:
        _adopt(result, sized)
    return result


def _adopt(layout: SplitNode, sized: SplitNode) -> None:
    if layout.is_leaf or sized.is_leaf or layout.orientation != sized.orientation:
        return
    if [c.members() for c in layout.children] != [c.members() for c in sized.children]:
        return
    layout.sizes = list(sized.sizes)
    for child, sized_child in zip(layout.children, sized.children, strict=True):
        _adopt(child, sized_child)


def splits_of(layout: SplitNode) -> List[SplitNode]:
    """Every split in *layout*, outermost first (depth-first)."""
    if layout.is_leaf:
        return []
    found = [layout]
    for child in layout.children:
        found.extend(splits_of(child))
    return found
