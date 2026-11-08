# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Tests for the graph-level ToolSet derivation and the preset store.

Qt-free: exercises the silk functions layer only — catalog extraction,
recipe-based toolset rebuilding with per-toolset sandboxes derived from
``file_permissions`` structures, and JSON/pydantic preset persistence.
"""

from __future__ import annotations

import json
import os
import sys

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.plugins.silk.functions.tool_box import ToolBox
from weave.plugins.silk.functions.tools.file_sandbox import FileToolSandbox
from weave.plugins.silk.functions.tools.file_read import attach_file_read_tools
from weave.plugins.silk.functions.tools.ripgrep_tool import attach_ripgrep_tools
from weave.plugins.silk.functions.toolset_build import (
    INFRASTRUCTURE_TOOLS,
    build_toolset,
    catalog_categories,
    sandbox_from_permissions,
    split_by_ceiling,
    tool_catalog,
)
from weave.plugins.silk.functions.presets import (
    PresetStore,
    RolePreset,
    ToolSetPreset,
)


# ── helpers ──────────────────────────────────────────────────────────────


def make_source_toolbox(tmp_path) -> ToolBox:
    """A ToolBox the way the SilkToolBoxNode builds one (with recipe)."""
    sandbox = FileToolSandbox(root_dir=tmp_path)
    recipe = [
        ("file_read", attach_file_read_tools),
        ("ripgrep", attach_ripgrep_tools),
    ]
    box = ToolBox()
    for source_name, attacher in recipe:
        with box._attributing_to(source_name):
            attacher(box, sandbox)
    box.build_recipe = tuple(recipe)
    box.base_sandbox = sandbox
    return box


# ── catalog ──────────────────────────────────────────────────────────────


def test_catalog_lists_all_tools_with_metadata(tmp_path):
    box = make_source_toolbox(tmp_path)
    catalog = tool_catalog(box)
    names = {entry["name"] for entry in catalog}

    assert "read_file" in names
    assert "load_capability" not in names, "infrastructure tools stay hidden"
    for entry in catalog:
        assert entry["category"] in ("file", "search")
        assert entry["risk"] in ("low", "medium", "high")
        assert isinstance(entry["tags"], list)
    assert catalog_categories(catalog) == ["file", "search"]


# ── toolset derivation ───────────────────────────────────────────────────


def test_build_toolset_restricts_to_selection(tmp_path):
    box = make_source_toolbox(tmp_path)
    toolset = build_toolset(box, ["read_file"])

    user_tools = set(toolset.tools) - INFRASTRUCTURE_TOOLS
    assert user_tools == {"read_file"}
    # The source toolbox is untouched.
    assert "ripgrep_search" in box.tools or len(box.tools) > 2


def test_build_toolset_is_independent_instance(tmp_path):
    box = make_source_toolbox(tmp_path)
    a = build_toolset(box, ["read_file"])
    b = build_toolset(box, ["read_file"])
    assert a is not b and a is not box
    # Independent instances: concurrent RoleBindings cannot collide.
    a._role_binding = object()
    assert getattr(b, "_role_binding", None) is None


def test_build_toolset_without_recipe_raises(tmp_path):
    plain = ToolBox()
    with pytest.raises(ValueError, match="recipe"):
        build_toolset(plain, ["read_file"])


def test_build_toolset_inherits_base_sandbox(tmp_path):
    box = make_source_toolbox(tmp_path)
    toolset = build_toolset(box, ["read_file"])
    assert toolset.base_sandbox is box.base_sandbox


# ── permissions → sandbox ────────────────────────────────────────────────


def test_sandbox_from_permissions_paths_and_write_split(tmp_path):
    readable = tmp_path / "docs"
    writable = tmp_path / "out"
    readable.mkdir()
    writable.mkdir()
    secret = tmp_path / "secret"
    secret.mkdir()

    permissions = {
        "root": str(tmp_path),
        "entries": [
            {"path": str(readable), "mode": "read"},
            {"path": str(writable), "mode": "read_write"},
        ],
    }
    sandbox = sandbox_from_permissions(permissions)

    assert sandbox.is_allowed(readable / "a.txt")
    assert sandbox.is_allowed(writable / "b.txt")
    assert not sandbox.is_allowed(secret / "c.txt"), "unlisted path is invisible"
    assert sandbox.is_writable(writable / "b.txt")
    assert not sandbox.is_writable(readable / "a.txt"), "read grant is read-only"


def test_sandbox_from_permissions_empty_entries_blocks_everything(tmp_path):
    sandbox = sandbox_from_permissions({"root": str(tmp_path), "entries": []})
    assert not sandbox.read_enabled
    assert not sandbox.write_enabled


def test_new_files_inherit_folder_grant_and_overrides_win(tmp_path):
    """A folder grant covers files created later (agent writes, user drops);
    a per-path override — including an explicit block — beats the folder."""
    import pytest

    folder = tmp_path / "work"
    (folder / "sub").mkdir(parents=True)
    permissions = {
        "root": str(tmp_path),
        "entries": [
            {"path": str(folder), "mode": "read_write"},               # dir grant
            {"path": str(folder / "secret.txt"), "mode": "blocked"},   # block override
            {"path": str(folder / "ref.txt"), "mode": "read"},         # downgrade
        ],
    }
    sb = sandbox_from_permissions(permissions)

    # A not-yet-existing file inherits the folder's read+write.
    newfile = folder / "created_by_agent.txt"
    assert sb.is_allowed(newfile) and sb.is_writable(newfile)
    assert sb.is_writable(folder / "sub" / "deep.txt"), "nested new file inherits"

    # Explicit block beats the granting parent.
    assert not sb.is_allowed(folder / "secret.txt")
    # Explicit read override → visible but read-only.
    assert sb.is_allowed(folder / "ref.txt")
    assert not sb.is_writable(folder / "ref.txt")
    with pytest.raises(PermissionError):
        sb.assert_writable(folder / "ref.txt")
    sb.assert_writable(newfile)  # inherited read+write: no raise


def test_upgrade_override_within_read_only_folder(tmp_path):
    folder = tmp_path / "ro"
    folder.mkdir()
    sb = sandbox_from_permissions({
        "root": str(tmp_path),
        "entries": [
            {"path": str(folder), "mode": "read"},
            {"path": str(folder / "editable.txt"), "mode": "read_write"},
        ],
    })
    assert sb.is_allowed(folder / "anything.txt")          # inherits read
    assert not sb.is_writable(folder / "anything.txt")
    assert sb.is_writable(folder / "editable.txt")         # upgraded override


def test_build_toolset_with_permissions_gets_own_sandbox(tmp_path):
    box = make_source_toolbox(tmp_path)
    sub = tmp_path / "sub"
    sub.mkdir()
    permissions = {
        "root": str(tmp_path),
        "entries": [{"path": str(sub), "mode": "read"}],
    }
    toolset = build_toolset(box, ["read_file"], permissions)
    assert toolset.base_sandbox is not box.base_sandbox
    assert toolset.base_sandbox.is_allowed(sub / "x.txt")
    assert not toolset.base_sandbox.is_writable(sub / "x.txt")


# ── hard ceiling (ToolBox sandbox roots) ─────────────────────────────────


def test_ceiling_drops_entries_outside_sandbox_roots(tmp_path):
    root_a = tmp_path / "rootA"
    other = tmp_path / "other"
    root_a.mkdir()
    other.mkdir()
    (root_a / "ok.txt").touch()
    (other / "escape.txt").touch()

    base = FileToolSandbox(root_dir=root_a, allowed_paths=[root_a])
    permissions = {
        "root": str(tmp_path),  # declared root itself outside the ceiling
        "entries": [
            {"path": str(root_a / "ok.txt"), "mode": "read_write"},
            {"path": str(other / "escape.txt"), "mode": "read_write"},
        ],
    }

    inside, outside = split_by_ceiling(permissions, base)
    assert [e["path"] for e in inside] == [str(root_a / "ok.txt")]
    assert [e["path"] for e in outside] == [str(other / "escape.txt")]

    sandbox = sandbox_from_permissions(permissions, base)
    assert sandbox.is_allowed(root_a / "ok.txt")
    assert not sandbox.is_allowed(other / "escape.txt"), \
        "grants outside the ToolBox roots must never be honoured"
    # The declared root was outside the ceiling → fall back to the base root.
    assert sandbox.root_dir == base.root_dir


def test_ceiling_multiple_roots(tmp_path):
    root_a = tmp_path / "a"
    root_b = tmp_path / "b"
    root_a.mkdir()
    root_b.mkdir()

    base = FileToolSandbox(root_dir=root_a, allowed_paths=[root_a, root_b])
    permissions = {
        "root": str(root_b),
        "roots": [str(root_b)],
        "entries": [
            {"path": str(root_a / "x.txt"), "mode": "read"},
            {"path": str(root_b / "y.txt"), "mode": "read_write"},
        ],
    }

    inside, outside = split_by_ceiling(permissions, base)
    assert len(inside) == 2 and not outside

    sandbox = sandbox_from_permissions(permissions, base)
    assert sandbox.is_allowed(root_a / "x.txt")
    assert sandbox.is_writable(root_b / "y.txt")
    assert not sandbox.is_writable(root_a / "x.txt")
    # Declared root b is inside the ceiling → kept as working root.
    assert str(sandbox.root_dir) == str(root_b.resolve())


def test_no_base_means_no_ceiling(tmp_path):
    somewhere = tmp_path / "anywhere"
    somewhere.mkdir()
    permissions = {
        "root": str(somewhere),
        "entries": [{"path": str(somewhere / "f.txt"), "mode": "read"}],
    }
    inside, outside = split_by_ceiling(permissions, None)
    assert len(inside) == 1 and not outside


# ── presets ──────────────────────────────────────────────────────────────


def test_preset_store_round_trip(tmp_path):
    store = PresetStore("toolsets_test", ToolSetPreset, directory=tmp_path)
    store.upsert(ToolSetPreset(name="readers", checked_tools=["read_file"]))
    store.upsert(ToolSetPreset(name="empty"))

    reloaded = PresetStore("toolsets_test", ToolSetPreset, directory=tmp_path)
    assert reloaded.names() == ["empty", "readers"]
    assert reloaded.get("readers").checked_tools == ["read_file"]


def test_preset_store_remove(tmp_path):
    store = PresetStore("toolsets_test", ToolSetPreset, directory=tmp_path)
    store.upsert(ToolSetPreset(name="gone"))
    assert store.remove("gone") is True
    assert store.remove("gone") is False
    assert PresetStore("toolsets_test", ToolSetPreset, directory=tmp_path).names() == []


def test_preset_store_skips_invalid_entries(tmp_path):
    path = tmp_path / "roles_test.json"
    path.write_text(json.dumps({
        "version": 1,
        "presets": [
            {"name": "good", "role_id": "r", "max_rounds": 4},
            {"role_id": "missing-name"},              # invalid: no name
            {"name": "bad-types", "max_rounds": "x"},  # invalid: not an int
        ],
    }), encoding="utf-8")

    store = PresetStore("roles_test", RolePreset, directory=tmp_path)
    assert store.names() == ["good"]
    assert store.get("good").max_rounds == 4


def test_preset_store_unreadable_file_yields_empty(tmp_path):
    path = tmp_path / "broken_test.json"
    path.write_text("{not json", encoding="utf-8")
    store = PresetStore("broken_test", ToolSetPreset, directory=tmp_path)
    assert store.names() == []


# ── permission mode clamping (library helpers) ───────────────────────────


def test_mode_clamp_and_cycle():
    from weave.library.file_permission.widgets.file_permission_list import (
        clamp_mode, cycle_mode,
    )

    assert clamp_mode("read_write", "read") == "read"
    assert clamp_mode("read", "read_write") == "read"
    assert clamp_mode("blocked", "read_write") == "blocked"

    # Full ceiling: cycle through all three states.
    assert cycle_mode("blocked", "read_write") == "read"
    assert cycle_mode("read", "read_write") == "read_write"
    assert cycle_mode("read_write", "read_write") == "blocked"

    # Read ceiling: read_write is unreachable.
    assert cycle_mode("blocked", "read") == "read"
    assert cycle_mode("read", "read") == "blocked"

    # Blocked ceiling: pinned.
    assert cycle_mode("blocked", "blocked") == "blocked"
