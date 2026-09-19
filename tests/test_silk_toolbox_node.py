# -*- coding: utf-8 -*-
"""The Silk ToolBox node's three selectors and where each one lives.

Sandbox roots come from the wire and nowhere else; the group checkboxes
decide what is *attached*; the per-tool ticks decide what survives. The
third is the subtle one — it has to tell a tool the user unticked from a
tool the user has never been shown, or switching a group on would add
its tools already-excluded.
"""

from __future__ import annotations

import os
import sys

import pytest

QT = pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from PySide6.QtWidgets import QApplication  # noqa: E402

from weave.plugins.silk.functions.hook_catalog import (  # noqa: E402
    GATING_HOOKS,
    HOOK_CATALOG,
)
from weave.plugins.silk.functions.toolset_build import (  # noqa: E402
    build_toolset,
    tool_catalog,
)
from weave.plugins.silk.functions.tools.toolchains import (  # noqa: E402
    ToolchainEnv,
)
from weave.plugins.silk.nodes.toolbox import SilkToolBoxNode  # noqa: E402


@pytest.fixture(scope="module")
def qapp() -> QApplication:
    return QApplication.instance() or QApplication([])


def _inputs(node: SilkToolBoxNode, root, **over) -> dict:
    base = {
        "sandbox_roots": [str(root)],
        "enable_read": True,
        "enable_ripgrep": True,
        "max_read_kib": 512,
        "hooks_config": node._hook_select.get_value(),
        "enabled_tools": [],
    }
    base.update(over)
    return base


def _names(toolbox) -> set:
    return {entry["name"] for entry in tool_catalog(toolbox)}


def _build(node: SilkToolBoxNode, root, **over) -> tuple:
    """compute(), then the UI step compute() cannot do for itself."""
    out = node.compute(_inputs(node, root, **over))
    catalog = tool_catalog(out["toolbox"]) if out["toolbox"] else []
    node._adopt_new_tools(catalog)
    return out, {entry["name"] for entry in catalog}


# ── (a) the roots are wired, not typed ───────────────────────────────


def test_the_node_has_no_root_picker(qapp):
    """The ceiling is readable off the canvas or it is not readable."""
    node = SilkToolBoxNode()
    assert not hasattr(node, "path_picker")
    assert "sandbox_root" not in set(node._widget_core.bindings())


def test_without_a_wired_root_there_is_no_toolbox(qapp, tmp_path):
    node = SilkToolBoxNode()
    assert node.compute({"sandbox_roots": []}) == {
        "toolbox": None, "root_paths": [],
    }


def test_a_wired_root_is_the_root(qapp, tmp_path):
    node = SilkToolBoxNode()
    out, _ = _build(node, tmp_path)
    assert out["root_paths"] == [str(tmp_path)]
    assert out["toolbox"].base_sandbox.root_dir == tmp_path


# ── (c) per-tool selection ───────────────────────────────────────────


def test_the_first_build_narrows_nothing(qapp, tmp_path):
    """Nothing has been offered yet, so nothing can have been refused."""
    node = SilkToolBoxNode()
    out, names = _build(node, tmp_path)

    assert names, "the fixture must attach some tools"
    assert "tool_selection" not in [s for s, _ in out["toolbox"].build_recipe]
    assert set(node._tool_tree.get_value()) == names, (
        "every tool the tree has just been shown starts ticked"
    )


def test_unticking_a_tool_drops_it_from_the_box(qapp, tmp_path):
    node = SilkToolBoxNode()
    _out, names = _build(node, tmp_path)
    victim = sorted(names)[0]

    out2, _ = _build(node, tmp_path,
                     enabled_tools=sorted(names - {victim}))

    assert _names(out2["toolbox"]) == names - {victim}
    assert "tool_selection" in [s for s, _ in out2["toolbox"].build_recipe]


def test_a_group_switched_on_later_arrives_ticked(qapp, tmp_path):
    """The case that makes _seen_tools necessary.

    Write tools have never been offered, so they must not be swept up by
    a selection that could not have mentioned them — while the tool the
    user did untick stays out.
    """
    node = SilkToolBoxNode()
    _out, names = _build(node, tmp_path)
    victim = sorted(names)[0]
    kept = sorted(names - {victim})

    out2, _ = _build(node, tmp_path, enabled_tools=kept, enable_write=True)
    after = _names(out2["toolbox"])

    assert after - names, "enabling write tools must add tools"
    assert victim not in after, "an untick must survive a group change"


def test_the_narrowing_replays_into_a_derived_toolset(qapp, tmp_path):
    """A ToolSet must not come back holding what its ToolBox dropped.

    The filter is the last recipe entry rather than something compute()
    applies, exactly so that build_toolset's replay re-applies it.
    """
    node = SilkToolBoxNode()
    _out, names = _build(node, tmp_path)
    victim = sorted(names)[0]
    kept = sorted(names - {victim})

    out2, _ = _build(node, tmp_path, enabled_tools=kept)
    # Ask the derived set for *everything*, including the dropped tool.
    derived = build_toolset(out2["toolbox"], selected_names=sorted(names))

    assert victim not in derived.tools


# ── (d) hooks ────────────────────────────────────────────────────────


def test_hooks_start_on_except_the_ones_that_gate(qapp):
    node = SilkToolBoxNode()
    names = set(node._hook_select.get_value()["names"])

    assert names == set(HOOK_CATALOG) - GATING_HOOKS
    assert not names & GATING_HOOKS, (
        "a hook that can refuse a call or stop to ask is the user's "
        "choice to make, not the node's default"
    )


def test_the_default_hooks_actually_attach(qapp, tmp_path):
    """A default that fails to build would be worse than no default."""
    node = SilkToolBoxNode()
    out, _ = _build(node, tmp_path)

    attached = set(getattr(out["toolbox"], "catalog_hook_names", ()) or ())
    assert attached == set(node._hook_select.get_value()["names"])


# ── (g) toolchain tools are ordinary tools ───────────────────────────


def test_toolchain_tools_appear_in_the_tree(qapp, tmp_path):
    """They are registered on the box like any other, under their own
    categories, so the overview lists them without a special case."""
    node = SilkToolBoxNode()
    chain = ToolchainEnv(
        id="python", executable=sys.executable, version="3.x", label="probe",
    )
    out, _ = _build(node, tmp_path, toolchains=[chain])

    catalog = tool_catalog(out["toolbox"])
    from_chain = [e for e in catalog if e["category"] == "code"]
    assert from_chain, "the python toolchain pack must reach the catalog"
    assert "run_python" in {e["name"] for e in from_chain}


# ── state ────────────────────────────────────────────────────────────


def test_seen_tools_survive_a_save(qapp, tmp_path):
    """Without this, a reload makes every tool look new and un-unticks it."""
    node = SilkToolBoxNode()
    _out, names = _build(node, tmp_path)
    state = node.get_state()

    assert set(state["seen_tools"]) == names

    fresh = SilkToolBoxNode()
    fresh.restore_state(state)
    assert fresh._seen_tools == names
