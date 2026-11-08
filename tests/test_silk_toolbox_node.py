# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The Silk ToolBox node: one selector, and what hangs off it.

Sandbox roots come from the wire and nowhere else; the per-tool ticks
decide everything else -- which groups are attached, whether the sandbox
is writable, whether plugin authoring is on. There used to be a row of
group checkboxes asking the same question a second time, and these tests
pin the properties that replaced them:

* the tree is pickable *before* a root is wired, from a static catalog;
* an unticked tool stays in the tree, or unticking would be one-way;
* a tool the tree has never offered is not treated as refused.
"""

from __future__ import annotations

import os
import sys
from pathlib import Path

import pytest

QT = pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from PySide6.QtWidgets import QApplication  # noqa: E402

from weave.plugins.silk.functions.hook_catalog import (  # noqa: E402
    DEFAULT_HOOKS,
    GATING_HOOKS,
)
from weave.plugins.silk.functions.tool_groups import (  # noqa: E402
    WRITING_GROUPS,
    default_selection,
    groups_for,
    static_catalog,
    tools_of,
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
        "max_read_kib": 512,
        "hooks_config": node._hook_select.get_value(),
        "enabled_tools": list(node._tool_tree.get_value() or ()),
    }
    base.update(over)
    return base


def _names(toolbox) -> set:
    return {entry["name"] for entry in tool_catalog(toolbox)}


def _sources(toolbox) -> list:
    return [source for source, _ in toolbox.build_recipe]


def _build(node: SilkToolBoxNode, root, **over) -> tuple:
    """compute(), then the UI step compute() cannot do for itself."""
    out = node.compute(_inputs(node, root, **over))
    if out["toolbox"] is not None:
        node._refresh_overview(node._available_catalog())
    return out, _names(out["toolbox"]) if out["toolbox"] else set()


# -- (a) the roots are wired, not typed -------------------------------


def test_the_node_has_no_root_picker(qapp):
    """The ceiling is readable off the canvas or it is not readable."""
    node = SilkToolBoxNode()
    assert not hasattr(node, "path_picker")
    assert "sandbox_root" not in set(node._widget_core.bindings())


def test_without_a_wired_root_there_is_no_toolbox(qapp):
    node = SilkToolBoxNode()
    assert node.compute({"sandbox_roots": []}) == {
        "toolbox": None, "root_paths": [],
    }


def test_a_bare_path_is_accepted_as_a_single_root(qapp, tmp_path):
    """The dirpath -> dirpath_list cast validates the wire, not the value.

    A Folder node therefore delivers a ``Path`` to this list-typed port,
    and iterating it used to raise ``TypeError`` the moment a folder was
    picked.
    """
    node = SilkToolBoxNode()
    out = node.compute(_inputs(node, tmp_path, sandbox_roots=Path(tmp_path)))

    assert out["root_paths"] == [str(tmp_path)]
    assert out["toolbox"] is not None


def test_a_wired_root_is_the_root(qapp, tmp_path):
    node = SilkToolBoxNode()
    out, _ = _build(node, tmp_path)
    assert out["root_paths"] == [str(tmp_path)]
    assert out["toolbox"].base_sandbox.root_dir == tmp_path


# -- (c) the tree is the selector -------------------------------------


def test_the_tree_is_populated_before_anything_is_wired(qapp):
    """A tree that fills in only after a root is wired cannot be set up
    first -- and the root is usually wired *because* tools are wanted."""
    node = SilkToolBoxNode()

    assert set(node._tool_tree.tool_names()) == {
        e["name"] for e in static_catalog()
    }
    assert set(node._tool_tree.get_value()) == set(default_selection())


def test_the_group_checkboxes_are_gone(qapp):
    """They asked the same question as the ticks, and could disagree."""
    node = SilkToolBoxNode()
    bindings = set(node._widget_core.bindings())

    assert not [a for a in dir(node) if a.startswith("chk_")]
    assert not bindings & set(SilkToolBoxNode._RETIRED_GROUP_KEYS)


def test_an_unticked_tool_stays_in_the_tree(qapp, tmp_path):
    """Otherwise unticking is one-way: the box drops the tool, the
    catalog stops mentioning it, and there is nothing left to tick."""
    node = SilkToolBoxNode()
    _out, names = _build(node, tmp_path)
    victim = sorted(names)[0]

    _out2, built = _build(node, tmp_path,
                          enabled_tools=sorted(names - {victim}))

    assert victim not in built
    assert victim in node._tool_tree.tool_names()


def test_a_group_with_nothing_ticked_keeps_its_row(qapp, tmp_path):
    """The way back from 'I turned all of these off'."""
    node = SilkToolBoxNode()
    _build(node, tmp_path, enabled_tools=[])

    assert set(node._tool_tree.tool_names()) >= {
        e["name"] for e in static_catalog()
    }


def test_unticking_a_tool_drops_it_from_the_box(qapp, tmp_path):
    node = SilkToolBoxNode()
    _out, names = _build(node, tmp_path)
    victim = sorted(names)[0]

    out2, built = _build(node, tmp_path,
                         enabled_tools=sorted(names - {victim}))

    assert built == names - {victim}
    assert "tool_selection" in _sources(out2["toolbox"])


def test_a_group_is_attached_because_a_tool_in_it_is_ticked(qapp, tmp_path):
    """The whole rule, now that nothing else votes."""
    node = SilkToolBoxNode()
    wanted = sorted(tools_of("task_tracker"))[0]

    out, built = _build(node, tmp_path,
                        enabled_tools=list(default_selection()) + [wanted])

    assert "task_tracker" in _sources(out["toolbox"])
    assert wanted in built


def test_write_access_follows_the_selection(qapp, tmp_path):
    """Ticking write_file *is* the request for a writable sandbox; there
    is no second switch that could say otherwise."""
    node = SilkToolBoxNode()
    out_ro, _ = _build(node, tmp_path)
    assert not out_ro["toolbox"].base_sandbox.write_enabled

    writer = sorted(tools_of(sorted(WRITING_GROUPS)[0]))[0]
    out_rw, _ = _build(node, tmp_path,
                       enabled_tools=list(default_selection()) + [writer])

    assert out_rw["toolbox"].base_sandbox.write_enabled


def test_a_dynamic_tool_arrives_ticked(qapp, tmp_path):
    """The case that makes _seen_tools necessary.

    Toolchain tools cannot be in the static catalog -- they exist only
    while a toolchain is wired -- so they must not be swept up by a
    selection that could not have mentioned them.
    """
    node = SilkToolBoxNode()
    _build(node, tmp_path)
    chain = ToolchainEnv(
        id="python", executable=sys.executable, version="3.x", label="probe",
    )

    _out, built = _build(node, tmp_path, toolchains=[chain])

    assert "run_python" in built
    assert "run_python" in node._tool_tree.get_value()


def test_the_narrowing_replays_into_a_derived_toolset(qapp, tmp_path):
    """A ToolSet must not come back holding what its ToolBox dropped.

    The filter is the last recipe entry rather than something compute()
    applies, exactly so that build_toolset's replay re-applies it.
    """
    node = SilkToolBoxNode()
    _out, names = _build(node, tmp_path)
    victim = sorted(names)[0]

    out2, _ = _build(node, tmp_path, enabled_tools=sorted(names - {victim}))
    # Ask the derived set for *everything*, including the dropped tool.
    derived = build_toolset(out2["toolbox"], selected_names=sorted(names))

    assert victim not in derived.tools


# -- (e) graph authoring lives in the tree, its grant behind the gear --


def test_graph_authoring_is_in_the_tool_overview(qapp):
    node = SilkToolBoxNode()
    assert set(node._tool_tree.tool_names()) >= tools_of("graph_authoring")


def test_the_graph_category_offers_its_settings(qapp):
    """The whitelist is a grant, not a preference -- it belongs beside
    the tools it governs, reachable from the row itself."""
    node = SilkToolBoxNode()
    assert "graph" in node._tool_tree._configurable

    node._open_group_config("graph")
    dialog = node._config_dialogs.get("graph")
    try:
        assert node._node_whitelist.parent() is not None
        assert dialog.windowTitle()
    finally:
        dialog.close()


def test_the_node_dev_category_offers_its_promote_folder(qapp):
    from weave.plugins.silk.functions.tool_groups import categories_of
    node = SilkToolBoxNode()
    category = sorted(categories_of("node_dev"))[0]
    assert category in node._tool_tree._configurable
    assert node._config_widget(category) is node._promote_root

    node._open_group_config(category)
    dialog = node._config_dialogs.get(category)
    try:
        assert node._promote_root.parent() is not None
    finally:
        dialog.close()


def test_the_promote_folder_reaches_node_dev(qapp, tmp_path):
    """Empty is Weave's user plugin folder; a chosen folder is closed
    over in the recipe, so a derived ToolSet promotes there too."""
    from weave.plugins.silk.functions.self_modify import user_plugin_root
    from weave.plugins.silk.functions.tools.node_dev_tools import promote_root_of
    node = SilkToolBoxNode()
    selection = list(default_selection()) + sorted(tools_of("node_dev"))

    out, _ = _build(node, tmp_path, enabled_tools=selection)
    assert promote_root_of(out["toolbox"]) == user_plugin_root()

    chosen = tmp_path / "my-plugins"
    out, _ = _build(node, tmp_path, enabled_tools=selection,
                    node_dev_promote_root=str(chosen))
    assert "node_dev" in _sources(out["toolbox"])
    assert promote_root_of(out["toolbox"]) == chosen
    derived = build_toolset(out["toolbox"], selected_names=sorted(tools_of("node_dev")))
    assert promote_root_of(derived) == chosen


def test_an_empty_whitelist_keeps_the_graph_pack_out(qapp, tmp_path):
    """D71: the whitelist *is* the grant, so an empty one means the pack
    has nothing to offer rather than eight tools that refuse."""
    node = SilkToolBoxNode()
    wanted = sorted(tools_of("graph_authoring"))[0]
    selection = list(default_selection()) + [wanted]

    out, _ = _build(node, tmp_path, enabled_tools=selection,
                    placeable_nodes=[])
    assert "graph_authoring" not in _sources(out["toolbox"])
    assert node._graph_hint, "a half-finished setup has to say so"

    out2, built = _build(node, tmp_path, enabled_tools=selection,
                         placeable_nodes=["Number"])
    assert "graph_authoring" in _sources(out2["toolbox"])
    assert wanted in built
    assert not node._graph_hint


# -- (f) plugin authoring is a tool group like any other --------------


def test_plugin_authoring_is_in_the_tool_overview(qapp, tmp_path):
    node = SilkToolBoxNode()
    assert set(node._tool_tree.tool_names()) >= tools_of("suite_tools")

    wanted = sorted(tools_of("suite_tools"))[0]
    out, built = _build(node, tmp_path,
                        enabled_tools=list(default_selection()) + [wanted])

    assert "suite_tools" in _sources(out["toolbox"])
    assert wanted in built
    assert out["toolbox"].base_sandbox.write_enabled, (
        "an agent that may load code it wrote needs somewhere to write it"
    )


# -- (d) hooks --------------------------------------------------------


def test_hooks_start_on_except_the_ones_that_gate(qapp):
    """The catalog minus the gates, and minus the opt-ins (a run log on disk)."""
    node = SilkToolBoxNode()
    names = set(node._hook_select.get_value()["names"])

    assert names == set(DEFAULT_HOOKS)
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


# -- (g) toolchain tools are ordinary tools ---------------------------


def test_toolchain_tools_appear_in_the_tree(qapp, tmp_path):
    """They are registered on the box like any other, under their own
    categories, so the overview lists them without a special case."""
    node = SilkToolBoxNode()
    chain = ToolchainEnv(
        id="python", executable=sys.executable, version="3.x", label="probe",
    )
    _out, built = _build(node, tmp_path, toolchains=[chain])

    assert "run_python" in built
    assert "code" in node._tool_tree.categories()


# -- state ------------------------------------------------------------


def test_seen_tools_survive_a_save(qapp, tmp_path):
    """Without this, a reload makes every tool look new and un-unticks it."""
    node = SilkToolBoxNode()
    _build(node, tmp_path)
    state = node.get_state()

    assert set(state["seen_tools"]) >= {e["name"] for e in static_catalog()}

    fresh = SilkToolBoxNode()
    fresh.restore_state(state)
    assert fresh._seen_tools == set(state["seen_tools"])


def test_the_migration_drops_the_retired_group_switches(qapp):
    """Their values are not translated into ticks: a group that was on
    never meant every tool in it was wanted, and the tools that *were*
    wanted are already in enabled_tools."""
    state = {
        "widget_data": {
            "enable_read": True, "enable_self_modify": True,
            "enabled_tools": ["read_file"],
        },
        "root_history": ["D:/old"],
    }

    migrated = SilkToolBoxNode.migrate_state(state, 2)

    assert "root_history" not in migrated
    assert migrated["widget_data"] == {"enabled_tools": ["read_file"]}


def test_groups_for_is_what_decides(qapp):
    """A direct read of the rule, so a change to it fails here first."""
    assert groups_for([]) == []
    assert groups_for(sorted(tools_of("ripgrep"))) == ["ripgrep"]
