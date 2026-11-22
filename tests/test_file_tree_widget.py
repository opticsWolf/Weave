# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Live-widget behavior for the file-permission tree (multi-root + ceiling).

Runs in a subprocess (like test_silk_nodes_spawn) because it builds real Qt
widgets and spins the event loop for QFileSystemModel's async directory
loading — leaving that state in the shared in-process QApplication can corrupt
later Qt tests.
"""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def _run_checks() -> None:
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtCore import Qt
    from PySide6.QtWidgets import QApplication

    app = QApplication.instance() or QApplication([])
    from weave.library.file_access import resolve_mode
    from weave.widgets.permission_tree import PermissionFileTreeWidget

    def pump(cond, n=400):
        for _ in range(n):
            app.processEvents()
            time.sleep(0.01)
            if cond():
                return True
        return False

    def visible_top(w):
        m, t = w._model, w._tree
        anchor = t.rootIndex()
        pump(lambda: m.rowCount(anchor) >= 1)
        w._apply_hiding()
        return sorted(
            Path(m.filePath(m.index(r, 0, anchor))).name
            for r in range(m.rowCount(anchor))
            if not t.isRowHidden(r, anchor)
        )

    # ── multi-root: both roots as top items, unrelated hidden, no combo ──
    tmp = Path(tempfile.mkdtemp())
    a, b = tmp / "projA", tmp / "projB"
    a.mkdir(); b.mkdir(); (tmp / "unrelated").mkdir()
    (a / "f.txt").write_text("x")

    w = PermissionFileTreeWidget()
    w.set_roots([str(a), str(b)])
    assert not hasattr(w, "_root_combo"), "root switcher combo must be gone"
    assert visible_top(w) == ["projA", "projB"], "both roots show; sibling hidden"

    w.set_all_mode("read_write")
    modes = w._model.get_modes()
    assert resolve_mode(modes, str(a / "new.txt")) == "read_write"
    assert resolve_mode(modes, str(b / "new.txt")) == "read_write"
    w.deleteLater()
    print("PASS multi-root")

    # ── ceiling (downselect): default keeps, downgrade works, no upgrade ──
    root = Path(tempfile.mkdtemp()) / "work"
    (root / "sub").mkdir(parents=True)
    (root / "a.txt").write_text("x")

    w2 = PermissionFileTreeWidget()
    w2.set_available([str(root)], [{"path": str(root), "mode": "read_write"}])
    m2, t2 = w2._model, w2._tree
    anchor = t2.rootIndex()
    pump(lambda: m2.rowCount(anchor) >= 1)
    root_idx = m2.index(0, 0, anchor)
    pump(lambda: m2.rowCount(root_idx) >= 1)

    # Default: keep the grant.
    assert m2._resolve((root / "a.txt").as_posix()) == "read_write"
    assert m2._resolve((root / "unseen.txt").as_posix()) == "read_write"
    # Downgrade a.txt (rw → blocked at a rw ceiling).
    a_row = next(r for r in range(m2.rowCount(root_idx))
                 if Path(m2.filePath(m2.index(r, 0, root_idx))).name == "a.txt")
    m2.setData(m2.index(a_row, 0, root_idx), 0, Qt.ItemDataRole.CheckStateRole)
    assert m2._resolve((root / "a.txt").as_posix()) == "blocked"
    w2.deleteLater()
    print("PASS ceiling downselect")

    # Read-only ceiling pins the max at read.
    w3 = PermissionFileTreeWidget()
    w3.set_available([str(root)], [{"path": str(root), "mode": "read"}])
    assert w3._model._cycle(root.as_posix()) == "blocked", "cannot exceed read"
    # Set all and set a level are capped as they are set.
    w3.set_all_mode("read_write")
    assert w3._model.get_modes() == {}, "capped to the read grant: no rule"
    w3.set_level_mode(str(root / "sub"), "blocked")
    assert w3._model.get_modes() == {(root / "sub").as_posix(): "blocked"}
    w3.set_all_mode("read")
    assert w3._model.get_modes() == {}, "set all clears the rules under the root"
    # Its menu: read + write greyed out, the level entries for a selection.
    w3._tree.setCurrentIndex(w3._model.index(str(root / "sub")))
    menu = w3._create_base_menu()
    labels = {a.text(): a.isEnabled() for a in menu.actions() if a.text()}
    assert labels["Set All to Read + Write"] is False and labels["Set All to Read"] is True
    assert labels["Set “sub” and Below to Read + Write"] is False
    assert labels["Block “sub” and Below"] is True and "Copy Path" in labels
    w3.deleteLater()
    print("PASS read-only ceiling")

    # ── no eval loop: set_available (run every eval) must not notify ──
    # Regression: applying the ceiling emitted a value-changed notify, which
    # re-dirtied the node → endless "compute_finished / eval_fence_idle".
    w4 = PermissionFileTreeWidget()
    notifs = []
    orig = w4._notify_value_changed
    w4._notify_value_changed = lambda *a, **k: (notifs.append(1), orig(*a, **k))
    entries = [{"path": str(root), "mode": "read_write"}]
    w4.set_available([str(root)], entries)
    pump(lambda: True, n=50)
    baseline = len(notifs)
    for _ in range(5):                       # simulate repeated evaluations
        w4.set_available([str(root)], entries)
        pump(lambda: True, n=10)
    assert len(notifs) == baseline, (
        f"repeated set_available notified {len(notifs) - baseline} times "
        f"— eval loop"
    )
    w4.deleteLater()
    print("PASS no eval loop")


def test_file_tree_widget_multiroot_and_ceiling():
    proc = subprocess.run(
        [sys.executable, os.path.abspath(__file__)],
        capture_output=True, text=True, timeout=180,
    )
    assert proc.returncode == 0, (
        f"file-tree widget check failed (exit {proc.returncode}):\n"
        f"{proc.stdout}\n{proc.stderr}"
    )


if __name__ == "__main__":
    _run_checks()
    print("PASS test_file_tree_widget_multiroot_and_ceiling")
