# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Registry lifecycle — unregister, replace, generation, listeners
(HOT_RELOAD_PLAN §3.4, Phase 0).

No Qt: ``NodeRegistry`` is deliberately Qt-free, and these tests are the
proof that it stayed that way.  The acceptance criterion for the phase is
the first test here — registering a same-named class twice leaves exactly
one tree entry, which is the §1.2 defect that made every reload double
the menu.
"""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.registry.core import NodeRegistry  # noqa: E402


def make_cls(name, category="Test", subcategory="Lifecycle", **extra):
    """A stand-in node class: the registry never instantiates, only reads."""
    return type(name, (), dict(node_class=category,
                               node_subclass=subcategory, **extra))


def entries(reg, category="Test", subcategory="Lifecycle"):
    return reg.get_tree().get(category, {}).get(subcategory, [])


# ── the §1.2 defect ───────────────────────────────────────────────────────

def test_reregistering_the_same_name_leaves_one_tree_entry():
    """The acceptance criterion for Phase 0.

    A reloaded module yields a *new* class object with the same name, so
    the old identity check (``if cls not in target_list``) appended a
    second entry every time.
    """
    reg = NodeRegistry()
    reg.register(make_cls("Widget"))
    reg.register(make_cls("Widget"))       # a "reloaded" class object
    reg.register(make_cls("Widget"))

    assert [c.__name__ for c in entries(reg)] == ["Widget"]
    assert len(reg.get_all_nodes()) == 1


def test_reregistering_keeps_the_class_in_place():
    reg = NodeRegistry()
    for name in ("A", "B", "C"):
        reg.register(make_cls(name))
    reg.register(make_cls("B"))
    assert [c.__name__ for c in entries(reg)] == ["A", "B", "C"]


def test_the_flat_map_points_at_the_new_class_object():
    reg = NodeRegistry()
    old = reg.register(make_cls("Widget"))
    new = reg.register(make_cls("Widget"))
    assert reg.get_node_class("Widget") is new
    assert reg.get_node_class("Widget") is not old


# ── unregister ────────────────────────────────────────────────────────────

def test_unregister_clears_both_the_map_and_the_tree():
    reg = NodeRegistry()
    cls = reg.register(make_cls("Widget"))
    assert reg.unregister("Widget") is cls
    assert reg.get_node_class("Widget") is None
    assert entries(reg) == []
    assert "Test" not in reg.get_tree()   # get_tree() drops empties


def test_unregister_accepts_the_class_object():
    reg = NodeRegistry()
    cls = reg.register(make_cls("Widget"))
    assert reg.unregister(cls) is cls


def test_unregistering_something_absent_is_a_no_op():
    """The caller wanted it gone; it is gone."""
    reg = NodeRegistry()
    before = reg.generation
    assert reg.unregister("NeverExisted") is None
    assert reg.generation == before        # a no-op is not a mutation


# ── replace ───────────────────────────────────────────────────────────────

def test_replace_keeps_the_position_in_the_tree():
    reg = NodeRegistry()
    for name in ("A", "B", "C"):
        reg.register(make_cls(name))
    reg.replace("B", make_cls("NewB"))
    assert [c.__name__ for c in entries(reg)] == ["A", "NewB", "C"]
    assert reg.get_node_class("B") is None


def test_replace_notifies_once():
    """A listener that rebuilt a menu on the intermediate state would show
    a moment with the node missing."""
    reg = NodeRegistry()
    reg.register(make_cls("Old"))
    seen = []
    reg.add_listener(lambda event, cls: seen.append(event))
    reg.replace("Old", make_cls("New"))
    assert seen == ["replaced"]


def test_replace_across_categories_does_not_leave_a_ghost_entry():
    reg = NodeRegistry()
    reg.register(make_cls("Widget"))
    reg.register(make_cls("Widget", subcategory="Elsewhere"))
    assert entries(reg) == []
    assert [c.__name__ for c in entries(reg, subcategory="Elsewhere")] == ["Widget"]


# ── generation & listeners ────────────────────────────────────────────────

def test_generation_advances_on_every_mutation():
    reg = NodeRegistry()
    start = reg.generation
    reg.register(make_cls("A"))
    reg.register(make_cls("B"))
    reg.unregister("A")
    reg.replace("B", make_cls("C"))
    assert reg.generation == start + 4


def test_generation_changes_even_when_the_count_does_not():
    """The whole point of a counter over ``len(_flat_map)``: a reload
    replaces a class without changing the size."""
    reg = NodeRegistry()
    reg.register(make_cls("Widget"))
    size, gen = len(reg.get_all_nodes()), reg.generation
    reg.register(make_cls("Widget"))
    assert len(reg.get_all_nodes()) == size
    assert reg.generation != gen


def test_listeners_receive_the_event_and_the_class():
    reg = NodeRegistry()
    seen = []
    reg.add_listener(lambda event, cls: seen.append((event, cls)))
    cls = reg.register(make_cls("Widget"))
    reg.unregister("Widget")
    assert seen == [("registered", cls), ("unregistered", cls)]


def test_a_listener_is_only_attached_once():
    reg = NodeRegistry()
    seen = []
    listener = lambda event, cls: seen.append(event)  # noqa: E731
    reg.add_listener(listener)
    reg.add_listener(listener)
    reg.register(make_cls("Widget"))
    assert seen == ["registered"]

    reg.remove_listener(listener)
    reg.register(make_cls("Other"))
    assert seen == ["registered"]


def test_a_raising_listener_does_not_abort_the_mutation():
    """The registry is already consistent by the time listeners run — a
    broken menu is not a reason to lose a loaded suite."""
    reg = NodeRegistry()
    seen = []

    def boom(event, cls):
        raise RuntimeError("menu rebuild failed")

    reg.add_listener(boom)
    reg.add_listener(lambda event, cls: seen.append(event))
    reg.register(make_cls("Widget"))

    assert reg.get_node_class("Widget") is not None
    assert seen == ["registered"]      # the second listener still ran


# ── the supersedes index ──────────────────────────────────────────────────

def test_supersedes_is_indexed_at_registration():
    reg = NodeRegistry()
    new = reg.register(make_cls("NewName", node_supersedes=("OldName",)))
    assert reg.resolve_supersedes("OldName") is new
    assert reg.get_supersedes_index() == {"OldName": new}


def test_dropping_a_supersedes_claim_on_re_registration_clears_it():
    """A reloaded class that no longer adopts a name must not keep it."""
    reg = NodeRegistry()
    reg.register(make_cls("NewName", node_supersedes=("OldName",)))
    reg.register(make_cls("NewName"))
    assert reg.resolve_supersedes("OldName") is None


def test_unregistering_the_adopter_releases_its_claims():
    reg = NodeRegistry()
    reg.register(make_cls("NewName", node_supersedes=("OldName",)))
    reg.unregister("NewName")
    assert reg.resolve_supersedes("OldName") is None


def test_the_first_claimant_of_a_retired_name_wins():
    """Silently reassigning would hand one node's saved graphs to another."""
    reg = NodeRegistry()
    first = reg.register(make_cls("First", node_supersedes=("Retired",)))
    reg.register(make_cls("Second", node_supersedes=("Retired",)))
    assert reg.resolve_supersedes("Retired") is first


def test_the_loader_uses_the_maintained_index():
    from weave.engine.migration import build_supersedes_index

    reg = NodeRegistry()
    new = reg.register(make_cls("NewName", node_supersedes=("OldName",)))
    assert build_supersedes_index(reg) == {"OldName": new}


if __name__ == "__main__":
    import pytest
    raise SystemExit(pytest.main([__file__, "-v"]))
