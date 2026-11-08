# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Node version resolution — the compatibility ladder, with NO Qt.

Covers the truth table of ``resolve_node`` (§3.2 of
docs/HOT_RELOAD_PLAN.md) including the three ways a migration can fail
(returning None, raising, returning a non-dict), all of which must land
in DEGRADED rather than crashing a load, plus rename resolution through
``node_supersedes`` and the degraded-placement heuristic.
"""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.engine.migration import (  # noqa: E402
    LoadReport,
    Outcome,
    build_supersedes_index,
    resolve_node,
    suggest_degraded_state,
)


# ── stand-in node classes (no Qt, no framework base needed) ─────────────

class PlainNode:
    """A class with no version metadata — every pre-versioning node."""


class V1Node:
    node_version = 1
    node_state_api = 1


class V3Node:
    node_version = 3
    node_state_api = 1


class ApiTwoNode:
    node_version = 5
    node_state_api = 2

    @classmethod
    def migrate_state(cls, state, from_version):
        migrated = dict(state)
        migrated["migrated_from"] = from_version
        return migrated


class RefusesToMigrate:
    node_version = 2
    node_state_api = 2

    @classmethod
    def migrate_state(cls, state, from_version):
        return None


class MigrationRaises:
    node_version = 2
    node_state_api = 2

    @classmethod
    def migrate_state(cls, state, from_version):
        raise ValueError("nope")


class MigrationReturnsGarbage:
    node_version = 2
    node_state_api = 2

    @classmethod
    def migrate_state(cls, state, from_version):
        return ["not", "a", "dict"]


class NoMigrator:
    node_version = 2
    node_state_api = 2


class RenamedNode:
    node_version = 1
    node_state_api = 1
    node_supersedes = ("OldName",)


REGISTRY = {
    "PlainNode": PlainNode,
    "V1Node": V1Node,
    "V3Node": V3Node,
    "ApiTwoNode": ApiTwoNode,
    "RefusesToMigrate": RefusesToMigrate,
    "MigrationRaises": MigrationRaises,
    "MigrationReturnsGarbage": MigrationReturnsGarbage,
    "NoMigrator": NoMigrator,
    "RenamedNode": RenamedNode,
}

STATE = {"title": "x", "inputs": [], "outputs": [], "widget_data": {"a": 1}}


def _resolve(name, version=None, api=None, state=None):
    return resolve_node(name, version, api, state if state is not None else STATE,
                        REGISTRY)


# ── the five outcomes ───────────────────────────────────────────────────

def test_exact():
    res = _resolve("V1Node", 1, 1)
    assert res.outcome is Outcome.EXACT
    assert res.target_cls is V1Node
    assert res.state == STATE


def test_unversioned_file_against_unversioned_class_is_exact():
    """The additivity guarantee: an old file, an untouched class, no noise."""
    res = _resolve("PlainNode", None, None)
    assert res.outcome is Outcome.EXACT


def test_compatible_when_only_version_differs():
    res = _resolve("V3Node", 1, 1)
    assert res.outcome is Outcome.COMPATIBLE
    assert res.state == STATE          # state passes through untouched
    assert "v1" in res.note and "v3" in res.note


def test_migrated():
    res = _resolve("ApiTwoNode", 4, 1)
    assert res.outcome is Outcome.MIGRATED
    assert res.state["migrated_from"] == 4
    assert res.original_state == STATE  # original kept alongside


def test_degraded_when_migration_returns_none():
    res = _resolve("RefusesToMigrate", 1, 1)
    assert res.outcome is Outcome.DEGRADED
    assert res.state == STATE


def test_degraded_when_migration_raises():
    res = _resolve("MigrationRaises", 1, 1)
    assert res.outcome is Outcome.DEGRADED
    assert "ValueError" in res.note


def test_degraded_when_migration_returns_non_dict():
    res = _resolve("MigrationReturnsGarbage", 1, 1)
    assert res.outcome is Outcome.DEGRADED


def test_degraded_when_no_migrator_exists():
    res = _resolve("NoMigrator", 1, 1)
    assert res.outcome is Outcome.DEGRADED
    assert "migrate_state" in res.note


def test_missing_names_the_suite():
    res = resolve_node("GoneNode", 2, 1, STATE, REGISTRY,
                       suite="weave.plugins.foo")
    assert res.outcome is Outcome.MISSING
    assert res.target_cls is None
    assert "weave.plugins.foo" in res.note
    assert res.original_state == STATE


# ── renames ─────────────────────────────────────────────────────────────

def test_supersedes_resolves_a_rename():
    index = build_supersedes_index(REGISTRY)
    assert index["OldName"] is RenamedNode
    res = resolve_node("OldName", 1, 1, STATE, REGISTRY, supersedes_index=index)
    assert res.outcome is Outcome.COMPATIBLE
    assert res.target_cls is RenamedNode
    assert res.renamed_from == "OldName"


def test_supersedes_index_built_on_demand():
    res = _resolve("OldName", 1, 1)
    assert res.target_cls is RenamedNode


# ── degraded placement ──────────────────────────────────────────────────

def _cast(a, b):
    return a == b


def test_degraded_placement_disabled_without_ports():
    assert suggest_degraded_state({"inputs": [], "outputs": []}, _cast) == "DISABLED"


def test_degraded_placement_passthrough_when_types_line_up():
    state = {"inputs": [{"datatype": "float"}], "outputs": [{"datatype": "float"}]}
    assert suggest_degraded_state(state, _cast) == "PASSTHROUGH"


def test_degraded_placement_disabled_on_unrelated_types():
    """Passing an image out of a float port would inject garbage downstream."""
    state = {"inputs": [{"datatype": "float"}], "outputs": [{"datatype": "image"}]}
    assert suggest_degraded_state(state, _cast) == "DISABLED"


# ── the report ──────────────────────────────────────────────────────────

def test_report_counts_and_attention():
    report = LoadReport()
    report.add(_resolve("V1Node", 1, 1))
    report.add(_resolve("V3Node", 1, 1))
    report.add(_resolve("RefusesToMigrate", 1, 1))
    report.add(resolve_node("GoneNode", 1, 1, STATE, REGISTRY))

    assert report.counts == {"exact": 1, "compatible": 1,
                             "degraded": 1, "missing": 1}
    assert len(report.needs_attention) == 2
    assert not report.is_clean
    lines = report.summary_lines()
    assert lines and lines[0].startswith("MISSING")
    assert report.to_dict()["counts"]["missing"] == 1


def test_clean_report_says_nothing():
    report = LoadReport()
    report.add(_resolve("V1Node", 1, 1))
    assert report.is_clean
    assert report.summary_lines() == []


if __name__ == "__main__":
    import pytest
    raise SystemExit(pytest.main([__file__, "-v"]))
