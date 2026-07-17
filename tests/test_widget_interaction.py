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
    """F1: policy resolves for the *contracted ancestor*, not just the leaf."""
    _require_pyqtgraph()
    from PySide6.QtWidgets import QLabel, QLineEdit, QWidget

    from weave.library.basic import FloatInputNode

    canvas, view = make_canvas_and_view()
    reg = canvas.interaction_router.registry

    # 1. Plot viewport leaf resolves to the PlotWidget ancestor (LMB pan).
    plot = add_plot_node(canvas, (0, 0))
    proxy_root = plot._widget_core.get_proxy().widget()
    viewport = plot._plot_widget.viewport()
    pol, owner = reg.resolve_policy_at(viewport, proxy_root)
    assert pol is not None and owner is plot._plot_widget, \
        f"plot viewport did not resolve to the PlotWidget (got {owner!r})"
    assert Qt.MouseButton.LeftButton in pol.native_buttons, \
        "plot contract must claim LMB for panning"

    # 2. Spinbox's internal QLineEdit resolves to an LMB-native contract.
    spin = FloatInputNode()
    canvas.add_node(spin, (400, 0))
    pump(50)
    spin_root = spin._widget_core.get_proxy().widget()
    line = spin_root.findChild(QLineEdit)
    assert line is not None, "spinbox internal QLineEdit not found"
    pol2, _ = reg.resolve_policy_at(line, spin_root)
    assert pol2 is not None and Qt.MouseButton.LeftButton in pol2.native_buttons, \
        "spinbox leaf did not resolve to an LMB-native contract"

    # 3. Passive widget (QLabel): a policy with no native buttons (falls through).
    label = QLabel("x")
    pol3, _ = reg.resolve_policy_at(label, label)
    assert pol3 is not None and not pol3.native_buttons, \
        "QLabel should resolve to a passive (no-native-button) contract"

    # 4. Unregistered plain widget resolves to nothing.
    pol4, owner4 = reg.resolve_policy_at(QWidget(), None)
    assert pol4 is None and owner4 is None, \
        "a plain unregistered QWidget must resolve to (None, None)"


def test_A3_proxy_press_claiming():
    """F2: proxy keeps the grab when the embedded widget ignores a claimed press."""
    _require_pyqtgraph()
    from interaction_harness import press, release

    canvas, view, node = _plot_scene()
    proxy = node._widget_core.get_proxy()

    # Press on the plot background: the embedded pg widget ignores it, but the
    # PlotWidget contract claims LMB, so the proxy keeps the grab — the Node
    # never becomes the grabber (Defect B blocked).
    center = widget_center_scenepos(node)
    press(canvas, center)
    pump(10)
    g = grabber(canvas)
    assert g is proxy, f"proxy did not keep the grab (grabber={type(g).__name__ if g else None})"
    assert g is not node, "the node must not be the grabber during a plot press"
    release(canvas, center, center)
    pump(10)
    assert grabber(canvas) is None, "grab leaked after release"

    # Press on the node header (outside the proxy) falls through normally —
    # the node (a movable item) becomes the grabber.
    header_pos = node.scenePos() + QPointF(40, 8)
    press(canvas, header_pos)
    pump(10)
    g2 = grabber(canvas)
    assert g2 is not proxy, "header press must not be claimed by the proxy"
    release(canvas, header_pos, header_pos)
    pump(10)


# ══════════════════════════════════════════════════════════════════════════
# B. Interactions that must NOT change  (skeleton — filled across commits)
# ══════════════════════════════════════════════════════════════════════════

def test_B4_node_drag_still_works():
    """Dragging a plot node by its header still moves the node + records undo."""
    _require_pyqtgraph()
    canvas, view, node = _plot_scene()
    node.setSelected(True)

    um = canvas.undo_manager
    n_before = len(um._undo_stack)
    pos0 = node.pos()

    header_start = node.scenePos() + QPointF(40, 8)
    drag(canvas, header_start, header_start + QPointF(120, 90), steps=8)

    assert node.pos() != pos0, "node did not move when dragged by the header"
    assert len(um._undo_stack) == n_before + 1, \
        "header drag should push exactly one undo command"
    from weave.canvas.undo_commands import MoveNodesCommand
    assert isinstance(um._undo_stack[-1], MoveNodesCommand), \
        f"expected MoveNodesCommand, got {type(um._undo_stack[-1]).__name__}"


def test_B7_no_shake_during_plot_drag():
    """F4: a zig-zag drag inside the plot pans it and never triggers the shake
    gesture (which would disconnect traces)."""
    _require_pyqtgraph()
    from interaction_harness import press, release
    from weave.canvas.states import shake_gesture

    canvas, view, node = _plot_scene()
    node.setSelected(True)

    shake_calls = []
    orig = shake_gesture.ShakeGestureRouter.trigger_shake_disconnect
    shake_gesture.ShakeGestureRouter.trigger_shake_disconnect = \
        staticmethod(lambda *a, **k: shake_calls.append(a))
    try:
        center = widget_center_scenepos(node)
        vr0 = viewrange(node)
        press(canvas, center)
        pump(10)
        last = center
        # hard zig-zag — would trip the shake recognizer on a node-body drag
        for i in range(12):
            dx = 40 if i % 2 == 0 else -40
            cur = center + QPointF(dx, i * 2)
            from interaction_harness import move
            move(canvas, cur, last, down=center)
            app.processEvents()
            last = cur
        release(canvas, last, last, down=center)
        pump(10)
    finally:
        shake_gesture.ShakeGestureRouter.trigger_shake_disconnect = orig

    assert not shake_calls, "shake gesture fired during a plot drag"
    assert viewrange(node) != vr0, "plot did not pan during the zig-zag drag"


def test_B7_rubberband_and_shake_unaffected():
    # kept name for the plan's map; delegates to the concrete shake test above.
    test_B7_no_shake_during_plot_drag()


def test_ctrl_lmb_box_zoom_coexists_with_pan():
    """Ctrl+LMB draws a rubber-band zoom box; plain LMB still pans; RMB still
    scales. The node never moves."""
    _require_pyqtgraph()
    canvas, view, node = _plot_scene()
    vb = plot_viewbox(node)

    def width():
        a = vb.viewRange()[0]
        return a[1] - a[0]

    center = widget_center_scenepos(node)

    # plain LMB drag → pan (width unchanged, origin shifts)
    vb.setRange(xRange=(0, 100), yRange=(0, 100), padding=0)
    pump(20)
    w0, x0 = width(), vb.viewRange()[0][0]
    drag(canvas, center, center + QPointF(40, 0), steps=8)
    pump(20)
    assert abs(width() - w0) < 1.0, "plain LMB drag should pan, not zoom"
    assert abs(vb.viewRange()[0][0] - x0) > 1.0, "plain LMB drag should move the view"

    # Ctrl+LMB drag → zoom to the drawn box (width shrinks sharply)
    vb.setRange(xRange=(0, 100), yRange=(0, 100), padding=0)
    pump(20)
    w1 = width()
    drag(canvas, center, center + QPointF(45, 35), steps=10,
         modifiers=Qt.KeyboardModifier.ControlModifier)
    pump(30)
    assert width() < w1 - 5, "Ctrl+LMB drag should zoom to the box"
    assert node.pos() == QPointF(0, 0), "node must not move during box zoom"

    # the rubber-band box is themed to the node's header colour (resolved via
    # the theming engine), not pyqtgraph's default yellow
    pen_name = vb.rbScaleBox.pen().color().name()
    assert pen_name not in ("#ffff64", "#ffff00"), \
        f"zoom box still using pyqtgraph's default yellow ({pen_name})"
    assert pen_name == node._zoom_box_color().name(), \
        "zoom box colour should match the node's theme-resolved header colour"


# ══════════════════════════════════════════════════════════════════════════
# C. Context menus
# ══════════════════════════════════════════════════════════════════════════

def test_C10_custom_widget_menu_dispatch_intact():
    """A registered custom widget-menu builder still wins (F3 doesn't touch
    the context-menu pipeline — only press-claiming)."""
    from PySide6.QtWidgets import QMenu, QWidget

    from weave.widgetcore import menus as widget_menus

    class _MenuProbeWidget(QWidget):
        pass

    seen = []

    def _builder(widget, binding, canvas):
        seen.append(widget)
        return QMenu()

    widget_menus.register(_MenuProbeWidget, _builder)
    w = _MenuProbeWidget()
    result = widget_menus.build_for(w, binding=None, canvas=None)
    assert result is not None and seen == [w], \
        "custom widget-menu builder was not dispatched"


def test_C11_rmb_click_shows_menu_drag_zooms():
    """RMB drag zooms the plot with no menu; RMB click requests exactly one
    weave menu; weave's scene menu is suppressed for the plot."""
    _require_pyqtgraph()
    from interaction_harness import press, release

    canvas, view, node = _plot_scene()
    # The node's real handler opens a modal menu (blocks headless); observe the
    # request signal instead.
    try:
        node._plot_widget.context_menu_requested.disconnect(
            node._show_widget_context_menu)
    except (RuntimeError, TypeError):
        pass
    reqs = []
    node._plot_widget.context_menu_requested.connect(lambda gp: reqs.append(gp))

    center = widget_center_scenepos(node)

    # 1. RMB drag → pyqtgraph zoom, and NO menu request (pg emits no click).
    vr0 = viewrange(node)
    drag(canvas, center, center + QPointF(60, 40), steps=8,
         button=Qt.MouseButton.RightButton)
    pump(20)
    assert viewrange(node) != vr0, "RMB drag did not zoom the plot"
    assert len(reqs) == 0, "RMB drag (zoom) wrongly requested a context menu"

    # 2. RMB click → exactly one menu request, no zoom.
    reqs.clear()
    vr1 = viewrange(node)
    press(canvas, center, button=Qt.MouseButton.RightButton)
    pump(5)
    release(canvas, center, center, button=Qt.MouseButton.RightButton)
    pump(40)
    assert viewrange(node) == vr1, "RMB click should not zoom"
    assert len(reqs) == 1, f"RMB click should request one menu, got {len(reqs)}"

    # 3. weave's scene-level menu is suppressed for the plot (it shows its own).
    m = canvas._context_menu_provider.create_menu(
        center, node._widget_core.get_proxy())
    assert m is None, "weave scene menu must be suppressed for the plot"

    # 4. the menu the widget would raise is a real weave widget menu.
    from weave.widgetcore.menus import build_for
    binding = node._widget_core.get_binding("plot_data")
    built = build_for(node._plot_widget, binding, canvas)
    assert built is not None, "the plot's own weave widget menu built empty"


# ══════════════════════════════════════════════════════════════════════════
# D. State & undo integrity
# ══════════════════════════════════════════════════════════════════════════

def test_D13_no_undo_pollution_from_plot_drag():
    """A plot pan pushes zero undo commands; a subsequent header drag pushes
    exactly one MoveNodesCommand (no pollution from the widget interaction)."""
    _require_pyqtgraph()
    from weave.canvas.undo_commands import MoveNodesCommand

    canvas, view, node = _plot_scene()
    node.setSelected(True)
    um = canvas.undo_manager

    n0 = len(um._undo_stack)
    center = widget_center_scenepos(node)
    drag(canvas, center, center + QPointF(60, 40), steps=8)
    assert len(um._undo_stack) == n0, \
        f"plot pan polluted the undo stack (+{len(um._undo_stack) - n0})"

    header_start = node.scenePos() + QPointF(40, 8)
    drag(canvas, header_start, header_start + QPointF(100, 70), steps=8)
    assert len(um._undo_stack) == n0 + 1, \
        "header drag after a plot pan should push exactly one command"
    assert isinstance(um._undo_stack[-1], MoveNodesCommand), \
        "the pushed command should be a MoveNodesCommand"


# ── standalone runner (mirrors the other suites) ─────────────────────────

_TESTS = [
    test_A1_plot_pan_does_not_move_node,
    test_A2_policy_resolution_ancestor_walk,
    test_A3_proxy_press_claiming,
    test_B4_node_drag_still_works,
    test_B7_no_shake_during_plot_drag,
    test_ctrl_lmb_box_zoom_coexists_with_pan,
    test_C10_custom_widget_menu_dispatch_intact,
    test_C11_rmb_click_shows_menu_drag_zooms,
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
