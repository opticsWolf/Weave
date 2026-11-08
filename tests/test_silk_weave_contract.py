# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

What Silk needs from Weave, and what happens when it moves (G20, D82).

Silk reaches into Weave internals that are stable by convention: the port
registry's private dicts, the node registry, the undo command map, the
panel mirror contract. The gap this closes is not that a refactor breaks
Silk -- it is that it breaks Silk *silently*, as an `AttributeError` from
inside a run.

The first test is the one that earns the module: it fails on the Weave
this tree contains the day one of those internals is renamed, and names
which. The rest pin the reporting behaviour, which is what makes such a
failure readable rather than merely present.
"""

from __future__ import annotations

import os
import sys


sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.plugins.silk.functions.weave_contract import (  # noqa: E402
    KIND_CALLABLE,
    KIND_CLASS,
    KIND_MAPPING,
    REQUIREMENTS,
    Requirement,
    check_contract,
    contract_report,
    log_contract,
)


def test_this_weave_provides_everything_silk_reaches_for():
    findings = check_contract()
    assert findings == [], "\n".join(findings)


def test_every_requirement_says_why():
    """A list without reasons decays into a list nobody dares to edit."""
    for req in REQUIREMENTS:
        assert req.why.strip(), req.path
        assert req.kind in ("any", KIND_CALLABLE, KIND_MAPPING, KIND_CLASS)


def test_a_missing_attribute_is_reported_with_its_reason():
    gone = Requirement("weave.registry", "no_such_thing",
                       "the thing Silk wanted it for")
    findings = check_contract([gone])
    assert len(findings) == 1
    assert "weave.registry.no_such_thing" in findings[0]
    assert "the thing Silk wanted it for" in findings[0], (
        "the reason is what turns a finding into a decision"
    )


def test_a_module_that_will_not_import_is_a_finding_not_a_crash():
    findings = check_contract([
        Requirement("weave.this_module_does_not_exist", "x", "why"),
    ])
    assert len(findings) == 1 and "import failed" in findings[0]


def test_the_check_is_total():
    """One broken seam must not hide the rest."""
    findings = check_contract([
        Requirement("weave.nope", "a", "first"),
        Requirement("weave.registry", "also_not_there", "second"),
    ])
    assert len(findings) == 2


def test_a_seam_that_changed_shape_is_reported():
    """`_by_name` becoming a method is a break, and `hasattr` would miss it."""
    findings = check_contract([
        Requirement("weave.registry", "register_node", "why", KIND_MAPPING),
    ])
    assert len(findings) == 1 and "no longer a mapping" in findings[0]


def test_the_report_is_empty_when_nothing_is_missing():
    assert contract_report() == ""
    assert log_contract() == ""


def test_the_report_names_every_finding():
    reqs = [Requirement("weave.nope", "a", "first"),
            Requirement("weave.registry", "b", "second")]
    report = contract_report(reqs)
    assert "2 Weave internal(s)" in report
    assert "weave.nope.a" in report and "weave.registry.b" in report


# -- the node metadata half (G20's second half) ---------------------------


def _silk_node_classes():
    from weave.registry import NODE_REGISTRY
    return [cls for cls in NODE_REGISTRY.get_all_nodes()
            if getattr(cls, "__module__", "").startswith(
                "weave.plugins.silk.")]


def test_the_silk_nodes_are_registered_at_all():
    assert _silk_node_classes(), "no Silk node reached the registry"


def test_every_stateful_silk_node_declares_both_numbers():
    """`node_state_api` is what a load compares; `node_version` is what a
    change announces. A node that hand-writes its state must declare both,
    because the framework cannot derive the shape it saved."""
    for cls in _silk_node_classes():
        own = cls.__dict__
        if "get_state" not in own and "restore_state" not in own:
            continue
        assert isinstance(getattr(cls, "node_state_api", None), int), cls
        assert isinstance(getattr(cls, "node_version", None), int), cls


def test_an_older_version_of_the_same_state_shape_still_restores():
    """The point of separating the two numbers: routine edits must not
    hand the user a migration banner."""
    from weave.engine.migration import Outcome, resolve_node
    from weave.registry import NODE_REGISTRY

    cls = next(c for c in _silk_node_classes()
               if isinstance(getattr(c, "node_state_api", None), int))
    res = resolve_node(cls.__name__, 0, cls.node_state_api, {"a": 1},
                       NODE_REGISTRY)
    assert res.outcome in (Outcome.EXACT, Outcome.COMPATIBLE)
    assert res.outcome.is_clean and res.target_cls is cls


def test_a_silk_node_from_a_suite_that_is_not_installed_names_its_suite():
    """MISSING is where "install Silk" gets said, so the record has to
    carry the module it came from."""
    from weave.engine.migration import Outcome, resolve_node
    from weave.registry import NODE_REGISTRY

    res = resolve_node("SilkNodeThatNeverWas", 1, 1, {},
                       NODE_REGISTRY, suite="weave.plugins.silk.nodes.nope")
    assert res.outcome is Outcome.MISSING
    assert res.suite == "weave.plugins.silk.nodes.nope"
    assert res.original_state == {}, "the saved state is never rewritten"
