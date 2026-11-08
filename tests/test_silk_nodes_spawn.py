# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Spawn smoke test for the Silk node suite (and its file-permission feeders).

Instantiates every silk node through NODE_REGISTRY — exactly what the
canvas does — and tears it down again. Catches construction-time errors
that import-level tests cannot see (bad widget arguments, missing port
types, broken layout wiring), e.g. the PathPickerWidget mode typo that
only surfaced on first spawn.

Runs in a **subprocess**: spawning and destroying full node widgets
outside a canvas leaves lingering Qt C++ state (queued deletions, model
helper threads) that intermittently corrupts *later* in-process Qt tests
with access violations. Isolation makes the guard deterministic — the
child process takes all side effects to its grave.
"""

from __future__ import annotations

import os
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

SILK_NODE_CLASSES = [
    "SilkToolBoxNode",
    "SilkToolSetNode",
    "SilkRoleNode",
    "SilkAgentNode",
    "SilkWorkerNode",
    "SilkOrchestratorNode",
    "SilkHookMonitorNode",
    "SilkPlanViewerNode",
    "ToolchainNode",
    "GGUFLNode",
    "ChatDisplayNode",
]


# Library nodes reworked alongside silk (permission pipeline feeding the
# ToolSet node) — spawn-guarded here for the same reason.
LIBRARY_NODE_CLASSES = [
    "FileSelectorNode",
    "FilePermissionNode",
    "FolderListNode",
]


def _spawn_all() -> None:
    """Child-process body: spawn and clean up every guarded node class."""
    from PySide6.QtWidgets import QApplication

    app = QApplication.instance() or QApplication([])  # noqa: F841

    import weave.plugins.silk as silk
    import weave.library.file_tree  # noqa: F401
    import weave.library.file_permission.nodes.file_permission  # noqa: F401
    import weave.library.folder_list  # noqa: F401
    from weave.registry import NODE_REGISTRY

    assert not silk.IMPORT_FAILURES, f"silk modules failed to import: {silk.IMPORT_FAILURES}"

    for name in SILK_NODE_CLASSES + LIBRARY_NODE_CLASSES:
        assert NODE_REGISTRY.get_node_class(name) is not None, f"{name} not registered"
        node = NODE_REGISTRY.instantiate(name)
        assert node is not None, f"{name} failed to instantiate"
        node.cleanup()
        print(f"spawned {name}")

    # Icon guard: every registered node must resolve its node_icon to a
    # real SVG. Catches both a broken default node_icon_path (the
    # weave/node/resources regression) and stems that reference
    # nonexistent icon files.
    import weave.library  # noqa: F401 — register the full built-in library
    from weave.node.icons import NodeIconProvider

    unresolved = []
    for cls in NODE_REGISTRY.get_all_nodes():
        path = NodeIconProvider._resolve_full_path(cls, "node_icon", "node_icon_path")
        if path is None:
            unresolved.append(
                f"{cls.__name__} (stem={getattr(cls, 'node_icon', None)!r})"
            )
    assert not unresolved, f"node icons unresolved: {unresolved}"
    print("node icons resolved for all registered classes")


def test_all_silk_nodes_spawn_and_cleanup():
    proc = subprocess.run(
        [sys.executable, os.path.abspath(__file__)],
        capture_output=True, text=True, timeout=180,
    )
    assert proc.returncode == 0, (
        f"node spawn check failed (exit {proc.returncode}):\n"
        f"{proc.stdout}\n{proc.stderr}"
    )


if __name__ == "__main__":
    _spawn_all()
    print("PASS test_all_silk_nodes_spawn_and_cleanup")
