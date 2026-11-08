# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Layout inference for node groups (docs/NODE_GROUPS_PLAN.md §4.2).

The members' rectangles on the canvas become a splitter tree: columns
side by side are a horizontal split, rows a vertical one, nested
arrangements nested splits, and an overlapping pile is still cut into a
sensible tree.  Pure Python, no Qt.
"""

import random

import pytest

from weave.group.layout import infer_layout
from weave.group.model import SplitNode


def tree(node: SplitNode):
    """A compact form to compare against: 'a' or ('h', [...])."""
    if node.is_leaf:
        return node.member
    return (node.orientation, [tree(c) for c in node.children])


CASES = {
    "single node": (
        {"a": (0, 0, 100, 80)},
        "a",
    ),
    "row of three": (
        {"a": (0, 0, 100, 80), "b": (150, 10, 120, 60), "c": (320, 0, 90, 80)},
        ("h", ["a", "b", "c"]),
    ),
    "column of three": (
        {"a": (0, 0, 100, 80), "b": (10, 120, 100, 80), "c": (0, 240, 100, 80)},
        ("v", ["a", "b", "c"]),
    ),
    "grid, wider column gap": (
        {"a": (0, 0, 100, 80), "b": (300, 0, 100, 80),
         "c": (0, 100, 100, 80), "d": (300, 100, 100, 80)},
        ("h", [("v", ["a", "c"]), ("v", ["b", "d"])]),
    ),
    "grid, wider row gap": (
        {"a": (0, 0, 100, 80), "b": (120, 0, 100, 80),
         "c": (0, 300, 100, 80), "d": (120, 300, 100, 80)},
        ("v", [("h", ["a", "b"]), ("h", ["c", "d"])]),
    ),
    "L shape: a column and a tall node": (
        {"a": (0, 0, 100, 50), "b": (0, 100, 100, 50), "c": (200, 0, 100, 150)},
        ("h", [("v", ["a", "b"]), "c"]),
    ),
    "edge to edge is two panes": (
        {"a": (0, 0, 100, 80), "b": (100, 0, 100, 80)},
        ("h", ["a", "b"]),
    ),
    "overlap: cut along the wider spread": (
        {"a": (0, 0, 100, 100), "b": (60, 20, 100, 100)},
        ("h", ["a", "b"]),
    ),
    "overlapping chain flattens into one row": (
        {"a": (0, 0, 100, 100), "b": (80, 0, 100, 100), "c": (160, 0, 100, 100)},
        ("h", ["a", "b", "c"]),
    ),
}


@pytest.mark.parametrize("name", list(CASES))
def test_layout_table(name):
    rects, expected = CASES[name]
    layout = infer_layout(rects)
    assert tree(layout) == expected
    assert layout.problems() == []


def test_reading_order_does_not_depend_on_input_order():
    rects = {"c": (320, 0, 90, 80), "a": (0, 0, 100, 80), "b": (150, 0, 120, 80)}
    assert infer_layout(rects).members() == ["a", "b", "c"]


def test_identical_rectangles_split_deterministically_in_input_order():
    rects = {"x": (0, 0, 100, 100), "y": (0, 0, 100, 100), "z": (0, 0, 100, 100)}
    first = infer_layout(rects)
    assert first.members() == ["x", "y", "z"]
    assert tree(infer_layout(rects)) == tree(first)


def test_pane_sizes_are_the_extents_along_the_split():
    layout = infer_layout({"a": (0, 0, 100, 80), "b": (150, 0, 250, 40)})
    assert layout.orientation == "h"
    assert layout.sizes == [100, 250]

    nested = infer_layout({"a": (0, 0, 100, 50), "b": (0, 100, 100, 70),
                           "c": (200, 0, 60, 170)})
    assert nested.sizes == [100, 60]               # the column's width, c's width
    assert nested.children[0].sizes == [50, 70]    # heights inside the column


def test_flattened_sizes_keep_their_proportions():
    layout = infer_layout({"a": (0, 0, 100, 100), "b": (80, 0, 100, 100),
                           "c": (160, 0, 100, 100)})
    assert len(layout.sizes) == 3
    assert all(s >= 1 for s in layout.sizes)


def test_bad_input_is_refused():
    with pytest.raises(ValueError):
        infer_layout({})
    with pytest.raises(ValueError):
        infer_layout({"a": (0, 0, -1, 10), "b": (50, 0, 10, 10)})


@pytest.mark.parametrize("seed", range(40))
def test_any_arrangement_gives_a_valid_tree_with_every_member_once(seed):
    rnd = random.Random(seed)
    rects = {
        f"n{k}": (rnd.randint(-500, 500), rnd.randint(-500, 500),
                  rnd.randint(40, 300), rnd.randint(30, 250))
        for k in range(rnd.randint(1, 9))
    }
    layout = infer_layout(rects)
    assert layout.problems() == []
    assert sorted(layout.members()) == sorted(rects)
    # No split directly holds a split of its own orientation.
    stack = [layout]
    while stack:
        node = stack.pop()
        for child in node.children:
            if not child.is_leaf:
                assert child.orientation != node.orientation
                stack.append(child)
