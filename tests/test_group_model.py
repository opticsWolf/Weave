# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The node group model (docs/NODE_GROUPS_PLAN.md §3).

GroupSpec is the whole truth about a group: built from the selected
nodes, saved as a plain dict and read back, and refused with every
problem listed when it does not describe a valid group.  Also the title
rule and which member ports a group exposes.  Pure Python, no Qt.
"""

import json

import pytest

from weave.group.model import (GROUP_TITLE_MAX, SPEC_VERSION, GroupPortEntry, GroupSpec,
                               GroupSpecError, PortRef, SplitNode, Wire, build_spec,
                               default_port_label, group_title, infer_ports, prune_layout,
                               reconcile_ports, restrict_spec, splits_of)


# ── Titles ──────────────────────────────────────────────────────────

def test_title_joins_member_names():
    assert group_title(["Source", "Filter", "Plot"]) == "Group: Source + Filter + Plot"


def test_title_at_exactly_the_limit_is_kept_whole():
    name = "x" * (GROUP_TITLE_MAX - len("Group: "))
    assert group_title([name]) == "Group: " + name
    assert len(group_title([name])) == GROUP_TITLE_MAX


def test_long_title_is_cut_at_whole_names_and_marked():
    names = ["Spectrum Source", "Low Pass Filter", "Normaliser", "Peak Finder",
             "Plot", "Export"]
    title = group_title(names)
    assert len(title) <= GROUP_TITLE_MAX
    assert title.endswith(" + …")
    kept = title[len("Group: "):-len(" + …")].split(" + ")
    assert kept == names[:len(kept)]          # whole names, in order
    assert 1 <= len(kept) < len(names)
    # One more name would not have fitted.
    longer = "Group: " + " + ".join(names[:len(kept) + 1]) + " + …"
    assert len(longer) > GROUP_TITLE_MAX


def test_a_first_name_over_the_limit_is_kept_whole():
    long = "A" * 80
    assert group_title([long]) == "Group: " + long
    title = group_title([long, "B"])
    assert title == "Group: " + long + " + …"
    assert len(title) > GROUP_TITLE_MAX


def test_title_edge_cases():
    assert group_title([]) == "Group"
    assert group_title(["  ", "Plot"]) == "Group: Untitled + Plot"
    assert group_title(["A", "B"], limit=10) == "Group: A + …"


def test_default_port_label():
    assert default_port_label("Filter", "cutoff") == "Filter · cutoff"


# ── Exposed ports ───────────────────────────────────────────────────

PORTS = {
    "a": [PortRef("a", "x", False), PortRef("a", "out", True)],
    "b": [PortRef("b", "in", False), PortRef("b", "gain", False), PortRef("b", "y", True)],
}


def test_ports_wired_between_members_are_internal():
    wires = [Wire("a", "out", "b", "in")]
    exposed = infer_ports(["a", "b"], PORTS, wires)
    assert [(p.member, p.port, p.is_output) for p in exposed] == [
        ("a", "x", False), ("b", "gain", False), ("b", "y", True)]


def test_an_output_feeding_a_member_and_the_outside_is_exposed():
    wires = [Wire("a", "out", "b", "in"), Wire("a", "out", "outside", "i")]
    exposed = [(p.member, p.port, p.is_output)
               for p in infer_ports(["a", "b"], PORTS, wires)]
    assert ("a", "out", True) in exposed
    assert ("b", "in", False) not in exposed


def test_ports_wired_outside_and_free_ports_are_both_exposed_and_visible():
    wires = [Wire("outside", "o", "a", "x"), Wire("b", "y", "outside", "i")]
    exposed = infer_ports(["a", "b"], PORTS, wires)
    assert len(exposed) == 5
    assert all(p.visible and p.label is None for p in exposed)


def test_port_order_follows_members_and_counts_each_side():
    exposed = infer_ports(["b", "a"], PORTS, [])
    inputs = [(p.member, p.port, p.order) for p in exposed if not p.is_output]
    outputs = [(p.member, p.port, p.order) for p in exposed if p.is_output]
    assert inputs == [("b", "in", 0), ("b", "gain", 1), ("a", "x", 2)]
    assert outputs == [("b", "y", 0), ("a", "out", 1)]


def test_a_port_listed_under_the_wrong_member_is_refused():
    with pytest.raises(ValueError):
        infer_ports(["a"], {"a": [PortRef("b", "in", False)]}, [])


# ── Building a spec ─────────────────────────────────────────────────

def _built():
    rects = {"b": (300, 40, 120, 100), "a": (100, 50, 150, 80)}
    titles = {"a": "Source", "b": "Plot"}
    return build_spec(rects, titles, PORTS, [Wire("a", "out", "b", "in")],
                      uuid="g1", header_color_index=3)


def test_build_spec_puts_the_group_where_the_members_were():
    spec = _built()
    assert spec.uuid == "g1"
    assert spec.members == ["a", "b"]                   # reading order
    assert spec.title == "Group: Source + Plot"
    assert spec.pos == (100.0, 40.0)
    assert spec.size == (320.0, 100.0)
    assert spec.offsets == {"a": (0.0, 10.0), "b": (200.0, 0.0)}
    assert spec.header_color_index == 3
    assert spec.captions is True and spec.minimized is False
    assert [p.port for p in spec.ports_on(False)] == ["x", "gain"]
    assert [p.port for p in spec.ports_on(True)] == ["y"]
    assert spec.problems() == []


def test_build_spec_makes_a_uuid_when_none_is_given():
    spec = build_spec({"a": (0, 0, 10, 10), "b": (50, 0, 10, 10)},
                      {"a": "A", "b": "B"}, {}, [])
    assert len(spec.uuid) == 36


def test_build_spec_refuses_too_few_or_untitled_members():
    with pytest.raises(GroupSpecError):
        build_spec({"a": (0, 0, 10, 10)}, {"a": "A"}, {}, [])
    with pytest.raises(GroupSpecError):
        build_spec({"a": (0, 0, 10, 10), "b": (50, 0, 10, 10)}, {"a": "A"}, {}, [])


# ── Round trip ──────────────────────────────────────────────────────

def test_spec_survives_a_json_round_trip():
    spec = _built()
    spec.ports[0].label = "Signal"
    spec.ports[1].visible = False
    data = json.loads(json.dumps(spec.to_dict()))
    assert data["version"] == SPEC_VERSION
    assert GroupSpec.from_dict(data) == spec


def test_split_node_round_trip():
    layout = SplitNode.split("h", [SplitNode.leaf("a"),
                                   SplitNode.split("v", [SplitNode.leaf("b"),
                                                         SplitNode.leaf("c")], [1, 2])],
                             [10, 20])
    assert SplitNode.from_dict(layout.to_dict()) == layout
    assert layout.members() == ["a", "b", "c"]


# ── Validation ──────────────────────────────────────────────────────

def _spec(**changes):
    data = _built().to_dict()
    data.update(changes)
    return data


def _problems(data):
    with pytest.raises(GroupSpecError) as info:
        GroupSpec.from_dict(data)
    return " | ".join(info.value.problems)


def test_a_valid_spec_has_no_problems():
    assert GroupSpec.from_dict(_spec()).problems() == []


@pytest.mark.parametrize("changes, expected", [
    ({"members": ["a"], "offsets": {"a": [0, 0]}, "layout": {"member": "a"}},
     "at least two members"),
    ({"members": ["a", "a"]}, "listed twice"),
    ({"layout": {"orientation": "h", "sizes": [1, 1],
                 "children": [{"member": "a"}, {"member": "c"}]}},
     "without a pane"),
    ({"layout": {"orientation": "h", "sizes": [1, 1, 1],
                 "children": [{"member": "a"}, {"member": "b"}, {"member": "b"}]}},
     "two panes"),
    ({"layout": {"orientation": "x", "sizes": [1, 1],
                 "children": [{"member": "a"}, {"member": "b"}]}},
     "orientation"),
    ({"layout": {"orientation": "h", "sizes": [1],
                 "children": [{"member": "a"}, {"member": "b"}]}},
     "1 sizes for 2 panes"),
    ({"layout": {"orientation": "v", "sizes": [1],
                 "children": [{"orientation": "h", "sizes": [1, 1],
                               "children": [{"member": "a"}, {"member": "b"}]}]}},
     "at least two panes"),
    ({"offsets": {"a": [0, 0]}}, "offset"),
    ({"ports": [{"member": "zz", "port": "p", "is_output": False}]}, "non-member"),
    ({"ports": [{"member": "a", "port": "x", "is_output": False},
                {"member": "a", "port": "x", "is_output": False}]}, "exposed twice"),
    ({"size": [-1, 10]}, "negative"),
    ({"version": SPEC_VERSION + 1}, "newer"),
])
def test_invalid_specs_are_refused_with_the_reason(changes, expected):
    assert expected in _problems(_spec(**changes))


def test_every_problem_is_reported_at_once():
    problems = _problems(_spec(members=["a", "a"], size=[-1, -1],
                               ports=[{"member": "zz", "port": "p", "is_output": True}]))
    assert "listed twice" in problems
    assert "negative" in problems
    assert "non-member" in problems


def test_malformed_data_is_a_spec_error_not_a_crash():
    data = _spec()
    del data["layout"]
    assert "malformed" in _problems(data)
    assert "malformed" in _problems(_spec(pos="nowhere"))


def test_exposed_ports_sort_by_order_per_side():
    spec = _built()
    spec.ports = [GroupPortEntry("a", "x", False, order=2),
                  GroupPortEntry("b", "gain", False, order=0),
                  GroupPortEntry("b", "y", True, order=5)]
    assert [p.port for p in spec.ports_on(False)] == ["gain", "x"]
    assert [p.port for p in spec.ports_on(True)] == ["y"]


# ── Editing (the configuration dialog) ──────────────────────────────

def _tree():
    """h[ a, v[ b, c ] ]"""
    return SplitNode.split("h", [SplitNode.leaf("a"),
                                 SplitNode.split("v", [SplitNode.leaf("b"), SplitNode.leaf("c")],
                                                 [10, 20])],
                           [100, 200])


def test_pruning_collapses_a_split_left_with_one_pane():
    pruned = prune_layout(_tree(), {"a", "c"})
    assert pruned == SplitNode.split("h", [SplitNode.leaf("a"), SplitNode.leaf("c")], [100, 200])
    assert prune_layout(_tree(), {"b"}) == SplitNode.leaf("b")
    assert prune_layout(_tree(), set()) is None
    assert prune_layout(_tree(), {"a", "b", "c"}) == _tree()


def test_splits_are_listed_outermost_first():
    tree = _tree()
    assert [s.orientation for s in splits_of(tree)] == ["h", "v"]
    assert splits_of(SplitNode.leaf("a")) == []


def test_restricting_a_spec_drops_a_member_everywhere():
    spec = GroupSpec(uuid="g", title="G", pos=(0, 0), size=(10, 10),
                     members=["a", "b", "c"], offsets={"a": (0, 0), "b": (5, 0), "c": (5, 5)},
                     layout=_tree(),
                     ports=[GroupPortEntry("a", "x", False), GroupPortEntry("c", "y", True)])
    cut = restrict_spec(spec, ["a", "b"])
    assert cut.members == ["a", "b"] and set(cut.offsets) == {"a", "b"}
    assert cut.layout.members() == ["a", "b"]
    assert [p.member for p in cut.ports] == ["a"]
    assert cut.problems() == []
    assert spec.members == ["a", "b", "c"]          # the original is untouched


def _refs():
    return {"a": [PortRef("a", "in", False), PortRef("a", "out", True)],
            "b": [PortRef("b", "in", False), PortRef("b", "out", True)]}


def test_reconcile_keeps_entries_and_follows_the_wiring():
    entries = [GroupPortEntry("b", "in", False, label="B in", visible=False, order=0),
               GroupPortEntry("a", "in", False, order=1),
               GroupPortEntry("a", "out", True, order=0),
               GroupPortEntry("b", "out", True, order=1)]
    # Wire a.out -> b.in: both drop out.
    wired = reconcile_ports(entries, ["a", "b"], _refs(), [Wire("a", "out", "b", "in")])
    assert [(e.member, e.port, e.order) for e in wired] == [("a", "in", 0), ("b", "out", 0)]
    # Unwire again: they come back last on their side, fresh.
    free = reconcile_ports(wired, ["a", "b"], _refs(), [])
    assert [(e.member, e.port, e.order, e.label) for e in free] == [
        ("a", "in", 0, None), ("b", "in", 1, None), ("b", "out", 0, None), ("a", "out", 1, None)]


def test_reconcile_without_renumbering_restores_an_offered_entry():
    original = [GroupPortEntry("b", "in", False, label="B in", order=0),
                GroupPortEntry("a", "in", False, order=1)]
    wired = reconcile_ports(original, ["a", "b"], _refs(), [Wire("a", "out", "b", "in")],
                            renumber=False)
    assert [(e.port, e.order) for e in wired if not e.is_output] == [("in", 1)]
    back = reconcile_ports(wired + original, ["a", "b"], _refs(), [], renumber=False)
    inputs = sorted((e for e in back if not e.is_output), key=lambda e: e.order)
    assert [(e.member, e.label, e.order) for e in inputs] == [("b", "B in", 0), ("a", None, 1)]
