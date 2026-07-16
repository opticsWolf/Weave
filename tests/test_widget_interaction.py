# -*- coding: utf-8 -*-
"""
Native mouse interaction for embedded view-like widgets (pyqtgraph).

See WIDGET_INTERACTION_PLAN.md. The suite is built on the shared
synthetic-event harness (``tests/interaction_harness.py``) so it drives the
real scene event path — state machine + interaction router + Qt grab/forward
— rather than calling handlers directly.

Test map (plan §3):
  A  repro / core fix           A1 plot pan · A2 policy resolution · A3 proxy claim
  B  interactions unchanged     node drag, contracts, ports/resize, rubber-band, wheel, MMB
  C  context menus              custom widget menu, RMB over plot, canvas/node menus
  D  state & undo integrity     undo hygiene, escape hatch, lock lifecycle

pyqtgraph is an optional dep; the pg-dependent tests skip cleanly without it.

Run standalone:
  QT_QPA_PLATFORM=offscreen <devpython> tests/test_widget_interaction.py
"""

from __future__ import annotations

import os

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

from PySide6.QtCore import QPointF, Qt  # noqa: E402

from interaction_harness import (  # noqa: E402
    add_plot_node, app, drag, grabber, is_movable, make_canvas_and_view,
    plot_viewbox, pump, viewrange, widget_center_scenepos,
)

try:
    import pyqtgraph  # noqa: F401
    HAS_PYQTGRAPH = True
except ImportError:
    HAS_PYQTGRAPH = False


# ── skip plumbing (works under pytest and the __main__ runner) ───────────

class _Skip(Exception):
    pass


def _require_pyqtgraph():
    if not HAS_PYQTGRAPH:
        raise _Skip("pyqtgraph not installed")


# ── fixtures ─────────────────────────────────────────────────────────────

def _plot_scene():
    """Canvas + view + one PyQtPlotNode with a known, autorange-off view range."""
    canvas, view = make_canvas_and_view()
    node = add_plot_node(canvas, (0.0, 0.0))
    view.centerOn(node)
    pump(100)
    vb = plot_viewbox(node)
    vb.disableAutoRange()
    vb.setRange(xRange=(0.0, 10.0), yRange=(0.0, 10.0), padding=0)
    pump(30)
    return canvas, view, node


# ══════════════════════════════════════════════════════════════════════════
# A. Repro / core fix
# ══════════════════════════════════════════════════════════════════════════

def test_A1_plot_pan_does_not_move_node():
    """RED REPRO: LMB-drag inside the plot pans the view, not the node.

    Before the fix: the node moves and the view range is unchanged.
    After the fix: the node stays put, the view range changes, and the
    scene grab + node mobility are cleaned up on release.
    """
    _require_pyqtgraph()
    canvas, view, node = _plot_scene()

    center = widget_center_scenepos(node)
    pos0 = node.pos()
    vr0 = viewrange(node)

    drag(canvas, center, center + QPointF(70, 45), steps=8)

    pos1 = node.pos()
    vr1 = viewrange(node)

    assert pos1 == pos0, f"node moved during plot drag: {pos0} -> {pos1}"
    assert vr1 != vr0, f"plot did not pan (view range unchanged): {vr0}"
    assert grabber(canvas) is None, "scene mouse grab leaked after release"
    assert is_movable(node), "node mobility not restored after release"


def test_A2_policy_resolution_ancestor_walk():
    """F1: policy resolves for the *contracted ancestor*, not just the leaf.

    Filled in with commit 2 (F1). Skeleton asserts the current shape so the
    suite imports; the real assertions land when resolve_policy_at exists.
    """
    _require_pyqtgraph()
    # TODO(commit 2 / F1): plot viewport leaf -> PlotWidgetContract;
    # spinbox internal QLineEdit -> LMB-native; QLabel -> passive;
    # unregistered plain widget -> None.
    raise _Skip("pending F1 (commit 2)")


def test_A3_proxy_press_claiming():
    """F2: proxy keeps the grab when the embedded widget ignores a claimed press.

    Filled in with commit 3 (F2).
    """
    _require_pyqtgraph()
    raise _Skip("pending F2 (commit 3)")


# ══════════════════════════════════════════════════════════════════════════
# B. Interactions that must NOT change  (skeleton — filled across commits)
# ══════════════════════════════════════════════════════════════════════════

def test_B4_node_drag_still_works():
    raise _Skip("pending (commit 3+)")


def test_B7_rubberband_and_shake_unaffected():
    raise _Skip("pending F4 (commit 5)")


# ══════════════════════════════════════════════════════════════════════════
# C. Context menus
# ══════════════════════════════════════════════════════════════════════════

def test_C11_rmb_over_plot_uses_weave_menu():
    raise _Skip("pending F3 (commit 4)")


# ══════════════════════════════════════════════════════════════════════════
# D. State & undo integrity
# ══════════════════════════════════════════════════════════════════════════

def test_D13_no_undo_pollution_from_plot_drag():
    raise _Skip("pending F4 (commit 5)")


# ── standalone runner (mirrors the other suites) ─────────────────────────

_TESTS = [
    test_A1_plot_pan_does_not_move_node,
    test_A2_policy_resolution_ancestor_walk,
    test_A3_proxy_press_claiming,
    test_B4_node_drag_still_works,
    test_B7_rubberband_and_shake_unaffected,
    test_C11_rmb_over_plot_uses_weave_menu,
    test_D13_no_undo_pollution_from_plot_drag,
]


def main() -> int:
    passed = failed = skipped = 0
    for t in _TESTS:
        name = t.__name__
        try:
            t()
        except _Skip as s:
            skipped += 1
            print(f"SKIP {name}: {s}")
        except AssertionError as a:
            failed += 1
            print(f"FAIL {name}: {a}")
        except Exception as e:  # noqa: BLE001
            failed += 1
            print(f"ERROR {name}: {type(e).__name__}: {e}")
        else:
            passed += 1
            print(f"PASS {name}")
        app.processEvents()
    print(f"\n{passed} passed, {failed} failed, {skipped} skipped")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
