# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Layout inference: from the members' rectangles on the canvas to a
splitter tree (``docs/NODE_GROUPS_PLAN.md`` §4.2).

A recursive guillotine ("X-Y") cut:

1. Cluster the rectangles along X: rectangles whose X extents overlap
   share a cluster.  Two or more clusters are columns, side by side --
   a horizontal split with one pane per cluster.  Likewise along Y for
   rows -- a vertical split.  When both axes cut, the one giving more
   panes wins, then the one with the wider gap, then columns (graphs
   mostly read left to right).
2. Each cluster is laid out the same way, recursively.
3. When neither axis cuts (the nodes overlap), the rectangles are
   ordered by centre along the axis where the centres spread more, and
   cut in two at the largest jump between neighbouring centres.  So an
   overlapping pile still gives a sensible tree.

Pane sizes are the clusters' extents along the split, in canvas pixels.
They are weights: the group body scales them to its own size.

Pure Python, no Qt: rectangles are plain ``(x, y, w, h)`` tuples.
"""

from __future__ import annotations

from typing import Dict, List, Mapping, NamedTuple, Sequence, Tuple

from weave.group.model import SplitNode

__all__ = ["Rect", "infer_layout"]

HORIZONTAL = "h"     # panes side by side: the cut runs along X
VERTICAL = "v"       # panes stacked: the cut runs along Y


class Rect(NamedTuple):
    """A member's rectangle in scene coordinates."""
    x: float
    y: float
    w: float
    h: float

    def span(self, axis: str) -> Tuple[float, float]:
        """Start and end along *axis* (``"h"`` → X, ``"v"`` → Y)."""
        if axis == HORIZONTAL:
            return self.x, self.x + self.w
        return self.y, self.y + self.h

    def centre(self, axis: str) -> float:
        start, end = self.span(axis)
        return (start + end) / 2.0


def infer_layout(rects: Mapping[str, Sequence[float]]) -> SplitNode:
    """Splitter tree for members at *rects* (member UUID → ``(x, y, w, h)``).

    Ties are broken by the mapping's order, so the result is
    deterministic for a given input.

    Raises:
        ValueError: *rects* is empty, or a rectangle has a negative size.
    """
    if not rects:
        raise ValueError("infer_layout needs at least one rectangle")
    boxes: Dict[str, Rect] = {}
    for member, r in rects.items():
        box = Rect(*(float(v) for v in r))
        if box.w < 0 or box.h < 0:
            raise ValueError(f"rectangle of {member!r} has a negative size: {box}")
        boxes[member] = box
    return _layout(list(boxes), boxes)


def _layout(ids: List[str], boxes: Dict[str, Rect]) -> SplitNode:
    if len(ids) == 1:
        return SplitNode.leaf(ids[0])

    axis, groups = _clean_cut(ids, boxes)
    if axis is None:
        axis, groups = _forced_cut(ids, boxes)

    children = [_layout(group, boxes) for group in groups]
    sizes = [_extent(group, boxes, axis) for group in groups]
    return _flatten(SplitNode.split(axis, children, sizes))


# ── Cutting ─────────────────────────────────────────────────────────

def _clusters(ids: List[str], boxes: Dict[str, Rect], axis: str
              ) -> Tuple[List[List[str]], float]:
    """Groups of *ids* whose extents along *axis* overlap, in order.

    Also returns the narrowest gap between neighbouring groups (0 when
    there is a single group).  Touching edges do not overlap: two nodes
    placed edge to edge are two panes.
    """
    order = sorted(ids, key=lambda i: (boxes[i].span(axis)[0], ids.index(i)))
    groups: List[List[str]] = []
    gaps: List[float] = []
    end = None
    for i in order:
        start, stop = boxes[i].span(axis)
        if end is None or start >= end:
            if end is not None:
                gaps.append(start - end)
            groups.append([i])
            end = stop
        else:
            groups[-1].append(i)
            end = max(end, stop)
    # Inside a group, keep the caller's order (reading order is the
    # recursion's job, not the clustering's).
    groups = [sorted(g, key=ids.index) for g in groups]
    return groups, (min(gaps) if gaps else 0.0)


def _clean_cut(ids: List[str], boxes: Dict[str, Rect]):
    """The axis and groups of a cut no rectangle crosses, or ``(None, [])``."""
    best = None
    for rank, axis in enumerate((HORIZONTAL, VERTICAL)):
        groups, gap = _clusters(ids, boxes, axis)
        if len(groups) < 2:
            continue
        # More panes first, then the wider gap, then columns.
        key = (len(groups), gap, -rank)
        if best is None or key > best[0]:
            best = (key, axis, groups)
    if best is None:
        return None, []
    return best[1], best[2]


def _forced_cut(ids: List[str], boxes: Dict[str, Rect]):
    """Cut an overlapping pile in two at the largest jump between centres."""
    def spread(axis: str) -> float:
        centres = [boxes[i].centre(axis) for i in ids]
        return max(centres) - min(centres)

    axis = HORIZONTAL if spread(HORIZONTAL) >= spread(VERTICAL) else VERTICAL
    order = sorted(ids, key=lambda i: (boxes[i].centre(axis), ids.index(i)))
    centres = [boxes[i].centre(axis) for i in order]
    jumps = [centres[k + 1] - centres[k] for k in range(len(order) - 1)]
    widest = max(jumps)
    # The first of the widest jumps; with identical centres (all jumps 0)
    # that is a cut after the first node.
    at = jumps.index(widest) + 1
    return axis, [order[:at], order[at:]]


def _extent(group: List[str], boxes: Dict[str, Rect], axis: str) -> int:
    """The group's bounding extent along *axis*, as a pane size (≥ 1)."""
    starts, ends = zip(*(boxes[i].span(axis) for i in group), strict=True)
    return max(1, int(round(max(ends) - min(starts))))


def _flatten(node: SplitNode) -> SplitNode:
    """Merge child splits of the same orientation into their parent.

    A forced cut can produce ``h[h[a, b], c]``; that is one row of three
    panes, and one splitter shows it better than two nested ones.
    """
    children: List[SplitNode] = []
    sizes: List[int] = []
    for child, size in zip(node.children, node.sizes, strict=True):
        if not child.is_leaf and child.orientation == node.orientation:
            total = sum(child.sizes) or 1
            for grandchild, part in zip(child.children, child.sizes, strict=True):
                children.append(grandchild)
                sizes.append(max(1, int(round(size * part / total))))
        else:
            children.append(child)
            sizes.append(size)
    return SplitNode.split(node.orientation, children, sizes)
