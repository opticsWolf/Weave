# -*- coding: utf-8 -*-
"""bind_visibility → node auto-resize regressions (Silk Role "Allow All" bug).

Hiding widgets via ``bind_visibility`` must shrink a ``VerticalSizePolicy.FIT``
node on **every** pathway, not just direct user clicks:

- user edit (checkbox click)                     — worked before the fix
- programmatic ``apply_port_value`` (presets)    — was stale: the re-fit ran
  synchronously against a size hint that only settles one event-loop tick
  after ``setVisible()``, and the LayoutRequest firewall deduped the
  corrective pass (``WidgetCore._apply_visibility_rules`` now re-arms the
  firewall and flushes again next tick)
- toggled while minimized, then maximized        — was stale: the content
  notification was dropped by the minimized/animating guard
  (``notify_content_changed`` now queues it; ``_on_anim_finished`` replays)
- toggled during the minimize animation          — same as above

Runs in a **subprocess** (same rationale as test_silk_nodes_spawn): full
node widgets outside a canvas leave lingering Qt C++ state that corrupts
later in-process Qt tests.
"""

from __future__ import annotations

import os
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def _run_checks() -> None:
    """Child-process body."""
    import time

    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication, QGraphicsScene

    app = QApplication.instance() or QApplication([])

    import weave.plugins.silk  # noqa: F401 — registers SilkRoleNode
    from weave.registry import NODE_REGISTRY

    def fresh():
        node = NODE_REGISTRY.instantiate("SilkRoleNode")
        scene = QGraphicsScene()
        scene.addItem(node)
        app.processEvents()
        node._sync_to_widget_size()
        app.processEvents()
        return node, scene

    def wait(ticks=80):
        for _ in range(ticks):
            app.processEvents()
            time.sleep(0.01)

    def assert_fitted(node, tag):
        required = node._calculate_expanded_min_size()[1]
        assert abs(node._total_height - required) <= 1, (
            f"{tag}: node height {node._total_height:.0f} != required "
            f"{required:.0f} — stale after visibility change"
        )
        # The proxy must actually follow the intended rect. A resize can be
        # clamped by the proxy's stale cached min-size hint; if the _rect
        # guard then latches, the widget overflows the node body (the
        # "hooks bleed past the node edge" symptom).
        host = node.widget_host
        if host is not None:
            proxy_h = host._proxy.size().height()
            rect_h = host._rect.height()
            assert abs(proxy_h - rect_h) <= 1, (
                f"{tag}: proxy height {proxy_h:.0f} != intended "
                f"{rect_h:.0f} — clamped resize was latched; content "
                f"overflows the node body"
            )

    # Sanity: hiding must reduce the required height at all (the tree alone
    # reserves 140px), otherwise the fitted assertions prove nothing.
    node, scene = fresh()
    h_visible = node._calculate_expanded_min_size()[1]

    # 1. user edit path
    node.chk_allow_all.setChecked(True)
    wait(10)
    h_hidden = node._calculate_expanded_min_size()[1]
    assert h_hidden < h_visible - 100, (
        f"hiding widgets did not reduce required height "
        f"({h_visible:.0f} -> {h_hidden:.0f})"
    )
    assert_fitted(node, "user check")
    node.chk_allow_all.setChecked(False)
    wait(10)
    assert_fitted(node, "user uncheck")
    node.cleanup()
    print("PASS user edit path")

    # 2. programmatic write path (presets / graph scripting)
    node, scene = fresh()
    node._widget_core.apply_port_value("allow_all", True)
    wait(10)
    assert_fitted(node, "apply_port_value")
    node.cleanup()
    print("PASS apply_port_value path")

    # 3. restore_state path (graph load)
    node, scene = fresh()
    state = node.get_state()
    state["widget_data"]["allow_all"] = True
    node.cleanup()
    node, scene = fresh()
    node.restore_state(state)
    wait(10)
    assert_fitted(node, "restore_state")
    node.cleanup()
    print("PASS restore_state path")

    # 4. toggled while minimized, then maximized
    node, scene = fresh()
    node.toggle_minimize()
    wait()
    node.chk_allow_all.setChecked(True)
    wait(10)
    node.toggle_minimize()
    wait()
    assert_fitted(node, "minimized toggle")
    node.cleanup()
    print("PASS minimized-toggle path")

    # 5. toggled during the minimize animation
    node, scene = fresh()
    node.toggle_minimize()
    node.chk_allow_all.setChecked(True)  # while the animation runs
    wait()
    node.toggle_minimize()
    wait()
    assert_fitted(node, "mid-animation toggle")
    node.cleanup()
    print("PASS mid-animation path")

    # 6. canvas scenario: populated catalog + inherited hooks, then toggle
    #    (the original screenshot: hooks list bleeding past the node edge)
    catalog = [
        {"name": f"tool_{i}", "category": "file", "risk": "low",
         "tags": ["x"], "description": "d", "parameters": {}}
        for i in range(17)
    ]
    node, scene = fresh()
    node._tool_tree.set_catalog(catalog)
    node._hook_select.set_inherited(["log_tool_calls", "timing"])
    wait(10)
    node.chk_allow_all.setChecked(True)
    wait(10)
    assert_fitted(node, "populated toggle")
    # the hooks widget must sit fully inside the content widget
    core = node._widget_core
    hooks_bottom = node._hook_select.y() + node._hook_select.height()
    assert hooks_bottom <= core.height() + 1, (
        f"hooks widget bottom {hooks_bottom} exceeds content height "
        f"{core.height()} — widgets overflow the node body"
    )
    node.cleanup()
    print("PASS populated-catalog overflow path")


def test_bind_visibility_resizes_node_on_all_paths():
    proc = subprocess.run(
        [sys.executable, os.path.abspath(__file__)],
        capture_output=True, text=True, timeout=180,
    )
    assert proc.returncode == 0, (
        f"visibility-resize check failed (exit {proc.returncode}):\n"
        f"{proc.stdout}\n{proc.stderr}"
    )


if __name__ == "__main__":
    _run_checks()
    print("PASS test_bind_visibility_resizes_node_on_all_paths")
