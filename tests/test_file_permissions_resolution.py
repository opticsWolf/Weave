# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Hierarchical file-permission resolution (pure logic; Qt-free import).

Covers the directory-rules-plus-overrides model used by the Select Files
node: a folder grant covers its subtree (so new files inherit), and a
longer per-path rule — including an explicit ``blocked`` — overrides the
folder. This is the widget-side mirror of the sandbox's resolve_mode.
"""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.library.file_tree import (
    covers, inherited_mode, min_mode, resolve_mode, resolve_mode_or_none,
)


def test_folder_rule_covers_descendants_including_unseen():
    modes = {"/root/work": "read_write"}
    assert resolve_mode(modes, "/root/work") == "read_write"
    assert resolve_mode(modes, "/root/work/new.txt") == "read_write"
    assert resolve_mode(modes, "/root/work/sub/deep.txt") == "read_write"
    assert resolve_mode(modes, "/root/other/x.txt") == "blocked"


def test_longest_rule_wins_block_and_downgrade_overrides():
    modes = {
        "/root/work": "read_write",
        "/root/work/secret.txt": "blocked",
        "/root/work/ref.txt": "read",
    }
    assert resolve_mode(modes, "/root/work/secret.txt") == "blocked"
    assert resolve_mode(modes, "/root/work/ref.txt") == "read"
    assert resolve_mode(modes, "/root/work/other.txt") == "read_write"


def test_upgrade_override_within_read_folder():
    modes = {"/root/ro": "read", "/root/ro/editable.txt": "read_write"}
    assert resolve_mode(modes, "/root/ro/any.txt") == "read"
    assert resolve_mode(modes, "/root/ro/editable.txt") == "read_write"


def test_inherited_mode_ignores_the_paths_own_rule():
    modes = {"/root/work": "read_write", "/root/work/x.txt": "blocked"}
    # x.txt's own rule is blocked, but it *inherits* read_write from the folder;
    # the widget uses this to drop a redundant override (cleanup).
    assert inherited_mode(modes, "/root/work/x.txt") == "read_write"
    assert inherited_mode(modes, "/root/work/unseen.txt") == "read_write"
    assert inherited_mode(modes, "/root/elsewhere.txt") == "blocked"


def test_covers_semantics():
    assert covers("/a/b", "/a/b")            # self
    assert covers("/a/b", "/a/b/c.txt")      # descendant
    assert not covers("/a/b", "/a/bb.txt")   # sibling prefix, not a child
    assert not covers("/a/b/c", "/a/b")      # ancestor is not covered by child


def test_min_mode_and_resolve_or_none():
    assert min_mode("read_write", "read") == "read"
    assert min_mode("read", "read_write") == "read"
    assert min_mode("blocked", "read_write") == "blocked"
    assert resolve_mode_or_none({}, "/x") is None
    assert resolve_mode_or_none({"/a": "read"}, "/a/b") == "read"


def test_downselect_merge_math():
    """Mirrors FilePermissionNode: effective = ceiling overlaid with decisions,
    each capped at its resolved ceiling; longest-prefix resolves the result."""
    ceiling = {"/root": "read_write", "/root/secret": "blocked"}
    decisions = {"/root": "read", "/root/x": "read_write"}  # x tries to exceed

    merged = dict(ceiling)
    for p, m in decisions.items():
        merged[p] = min_mode(m, resolve_mode(ceiling, p))

    # Folder downgraded to read → new/untouched files inherit read (cascade).
    assert resolve_mode(merged, "/root/new.txt") == "read"
    # Upstream block override survives the merge.
    assert resolve_mode(merged, "/root/secret/f") == "blocked"
    # An explicit per-file override (read_write, within the read_write ceiling)
    # is a longer rule, so it wins over the folder-level read downgrade.
    assert resolve_mode(merged, "/root/x") == "read_write"


if __name__ == "__main__":
    failures = 0
    for name, fn in sorted(globals().items()):
        if name.startswith("test_") and callable(fn):
            try:
                fn()
                print(f"PASS {name}")
            except Exception as exc:  # noqa: BLE001
                failures += 1
                print(f"FAIL {name}: {exc}")
    sys.exit(1 if failures else 0)
