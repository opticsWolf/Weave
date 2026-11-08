# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The One-Way ANOVA node's inputs are "A".."D" (state api 2).

They were "Group A".."Group D", which a squeezed node elided to four
identical "Group…" labels (lint WV207).  A graph saved before comes
through migrate_state with its ports renamed.
"""

from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from weave.plugins.numpy.nodes.hypothesis import NumpyANOVANode  # noqa: E402


def test_the_rename_bumps_the_state_api():
    assert NumpyANOVANode.node_state_api == 2


def test_a_saved_group_port_list_is_renamed():
    state = {"inputs": [{"name": f"Group {g}", "datatype": "ndarray"}
                        for g in "ABCD"],
             "outputs": [{"name": "statistic"}]}

    migrated = NumpyANOVANode.migrate_state(state, 1)

    assert [p["name"] for p in migrated["inputs"]] == ["A", "B", "C", "D"]
    assert migrated["outputs"] == [{"name": "statistic"}]


def test_a_state_without_ports_passes_through():
    assert NumpyANOVANode.migrate_state({}, 1) == {}
