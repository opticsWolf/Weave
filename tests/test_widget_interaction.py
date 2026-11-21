# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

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

from PySide6.QtCore import QEvent, QPointF, Qt  # noqa: E402

from interaction_harness import (  # noqa: E402
    add_plot_node, app, drag, grabber, is_movable, make_canvas_and_view,
    plot_viewbox, plot_widget, pump, view_mouse, viewrange, widget_center_scenepos,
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
    from weave.spec.registration import canvas_class

    canvas, view = make_canvas_and_view()
    reg = canvas.interaction_router.registry

    # 1. Plot viewport leaf resolves to the PlotWidget ancestor (LMB pan).
    plot = add_plot_node(canvas, (0, 0))
    proxy_root = plot._widget_core.get_proxy().widget()
    viewport = plot_widget(plot).viewport()
    pol, owner = reg.resolve_policy_at(viewport, proxy_root)
    assert pol is not None and owner is plot_widget(plot), \
        f"plot viewport did not resolve to the PlotWidget (got {owner!r})"
    assert Qt.MouseButton.LeftButton in pol.native_buttons, \
        "plot contract must claim LMB for panning"

    # 2. Spinbox's internal QLineEdit resolves to an LMB-native contract.
    spin = canvas_class(FloatInputNode)()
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
    from weave.widgets.theme_plot import node_header_colour
    assert pen_name == node_header_colour(node).name(), \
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
        plot_widget(node).context_menu_requested.disconnect()
    except (RuntimeError, TypeError):
        pass
    reqs = []
    plot_widget(node).context_menu_requested.connect(lambda gp: reqs.append(gp))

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
    built = build_for(plot_widget(node), binding, canvas)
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


# ══════════════════════════════════════════════════════════════════════════
# E. Node-movement regressions
# ══════════════════════════════════════════════════════════════════════════

def _passive_widget_node():
    """A minimal node whose only widget is a passive QLabel.

    Deliberately local: the point is a node the user can grab *through* its
    widget area, with no pyqtgraph dependency.
    """
    from PySide6.QtWidgets import QFormLayout, QLabel

    from weave.node.base import ActiveNode
    from weave.widgetcore import PortRole, WidgetCore

    class _LabelNode(ActiveNode):
        node_class = "Test"
        node_subclass = "Test"
        node_name = "Label Node"

        def __init__(self, title="Label Node", **kw):
            super().__init__(title=title, **kw)
            self.add_output("out", datatype="string")
            form = QFormLayout()
            self._widget_core = WidgetCore(layout=form)
            self._widget_core.set_node(self)
            self._label = QLabel("passive")
            form.addRow("Info:", self._label)
            self._widget_core.register_widget(
                "status", self._label, role=PortRole.DISPLAY,
                datatype="str", add_to_layout=False,
            )
            self.set_content_widget(self._widget_core)
            if hasattr(self._widget_core, "patch_proxy"):
                self._widget_core.patch_proxy()

        def compute(self, inputs):
            return {"out": ""}

    return _LabelNode()


def _header_pt(node) -> QPointF:
    return node.scenePos() + QPointF(node._width / 2.0, 8.0)


def test_E1_drag_from_widget_area_still_snaps_to_grid():
    """A node drag that *starts on an embedded widget* honours grid snapping.

    The scene focuses the node's proxy on any press over the widget area — even
    a passive label that ignored the press and let the node take the drag. When
    snapping was gated on ``is_widget_active()`` (which reports that focus),
    those drags moved by the raw mouse delta and landed off-grid.
    """
    canvas, view = make_canvas_and_view()
    canvas.set_config(snapping_enabled=True, grid_spacing=20)
    grid = canvas.grid_spacing

    node = _passive_widget_node()
    canvas.add_node(node, (100.0, 100.0))
    pump(100)
    node.setSelected(True)

    def on_grid(p):
        return abs(p.x() % grid) < 1e-6 and abs(p.y() % grid) < 1e-6

    # deliberately un-round deltas: only snapping can land these on the grid
    header = _header_pt(node)
    drag(canvas, header, header + QPointF(107, 63))
    assert on_grid(node.pos()), f"header drag landed off-grid at {node.pos()}"

    proxy = node._widget_core.get_proxy()
    widget_pt = proxy.mapToScene(proxy.boundingRect().center())
    drag(canvas, widget_pt, widget_pt + QPointF(107, 63))
    assert on_grid(node.pos()), \
        f"drag started on the widget area landed off-grid at {node.pos()}"

    # a press the passive widget ignored leaves no focus on its proxy, so
    # canvas keys such as Delete still reach the canvas
    router = canvas.interaction_router
    assert not router.is_widget_active(), "the proxy kept focus after a missed press"
    assert not router.owns_mouse_gesture(), \
        "a passive widget must not own the gesture (the node took the drag)"


def test_E2_stale_mouse_grab_cannot_teleport_a_node():
    """A grab that outlived its release must not hijack the next press.

    Qt delivers a press straight to an existing mouse grabber without
    re-storing its button-down position, so a leaked grab made that item jump
    by the distance between the old and new press points — while the node the
    user actually clicked stayed put.
    """
    from interaction_harness import move, press, release

    canvas, view = make_canvas_and_view()
    canvas.set_config(snapping_enabled=False, grid_spacing=20)

    node = _passive_widget_node()
    canvas.add_node(node, (200.0, 200.0))
    pump(100)
    node.setSelected(True)

    # Leak a grab: press the node, then let the release go missing.
    header = _header_pt(node)
    press(canvas, header)
    pump(10)
    assert grabber(canvas) is node, "expected the node to hold the implicit grab"

    # A fresh press far away must not be routed to the stale grabber.
    far = QPointF(1200.0, 1100.0)
    pos_before = node.pos()
    press(canvas, far)
    pump(10)
    assert grabber(canvas) is not node, "stale grab survived a fresh press"

    move(canvas, far + QPointF(30, 0), far, down=far)
    pump(10)
    delta = node.pos() - pos_before
    assert abs(delta.x()) < 1 and abs(delta.y()) < 1, \
        f"stale grabber teleported the node by ({delta.x():.0f}, {delta.y():.0f})"
    release(canvas, far + QPointF(30, 0), far, down=far)
    pump(10)

    # A second button pressed mid-gesture is a genuine grab — leave it alone.
    press(canvas, _header_pt(node))
    pump(10)
    live = grabber(canvas)
    from interaction_harness import scene_mouse
    scene_mouse(
        canvas, QEvent.Type.GraphicsSceneMousePress, _header_pt(node),
        button=Qt.MouseButton.RightButton,
        buttons=Qt.MouseButton.LeftButton | Qt.MouseButton.RightButton,
    )
    pump(10)
    assert grabber(canvas) is live, \
        "a second button press dropped a live multi-button grab"
    release(canvas, _header_pt(node), _header_pt(node))
    pump(10)


def test_E3_mmb_pan_stays_out_of_the_scene():
    """Middle-button panning scrolls the view without touching the scene.

    The pan is driven by replaying the middle press as a synthetic *left*
    press (Qt only hand-scrolls on LMB). That press used to reach the scene:
    it grabbed and selected the node under the cursor, and if the real middle
    release went missing the grab leaked (see E2). The view now goes
    non-interactive for the duration, and recovers on the next press.
    """
    canvas, view = make_canvas_and_view()
    node = _passive_widget_node()
    canvas.add_node(node, (200.0, 200.0))
    pump(100)
    canvas.clearSelection()

    start = _header_pt(node)
    h0, v0 = view.horizontalScrollBar().value(), view.verticalScrollBar().value()
    pos0 = node.pos()

    view_mouse(view, QEvent.Type.MouseButtonPress, start,
               button=Qt.MouseButton.MiddleButton,
               buttons=Qt.MouseButton.MiddleButton)
    pump(10)
    assert view._is_panning, "middle press did not start panning"
    assert grabber(canvas) is None, "MMB pan leaked a scene mouse grab"
    assert not node.isSelected(), "MMB pan selected the node under the cursor"

    for i in range(1, 6):
        view_mouse(view, QEvent.Type.MouseMove, start + QPointF(-20 * i, -10 * i),
                   button=Qt.MouseButton.NoButton,
                   buttons=Qt.MouseButton.MiddleButton)
    pump(10)
    assert (view.horizontalScrollBar().value() != h0
            or view.verticalScrollBar().value() != v0), "the pan did not scroll"
    assert node.pos() == pos0, "the node moved during a pan"

    # Release goes missing; the next press must recover the view.
    view_mouse(view, QEvent.Type.MouseButtonPress, start,
               button=Qt.MouseButton.LeftButton,
               buttons=Qt.MouseButton.LeftButton)
    pump(10)
    assert not view._is_panning, "a lost middle release left the view panning"
    assert view.isInteractive(), "view left non-interactive after a lost release"
    view_mouse(view, QEvent.Type.MouseButtonRelease, start,
               button=Qt.MouseButton.LeftButton,
               buttons=Qt.MouseButton.NoButton)
    pump(10)


# ── standalone runner (mirrors the other suites) ─────────────────────────

# == F - mouse-handling defects reported against the canvas =================

def _combo_node():
    """A shipped node that has both a QComboBox and a visible output port.

    BoolInputNode is exactly the shape these tests need — a dropdown to
    open, a port to click — so the fixtures exercise a real node rather than
    a bespoke one that might not behave like anything users have.
    """
    from PySide6.QtWidgets import QComboBox

    from weave.library.basic import BoolInputNode
    from weave.spec.registration import canvas_class

    node = canvas_class(BoolInputNode)()
    node.combo = node._widget_core.findChild(QComboBox)
    return node


def _visible_port(node):
    """The node's first *visible* port.

    Nodes carry hidden exec ports that never take a hit; picking blind makes
    a hit-testing assertion pass for the wrong reason.
    """
    from weave.node.port import NodePort

    return next(c for c in node.childItems()
                if isinstance(c, NodePort) and c.isVisible())


def _popup_item_scenepos(node, row: int) -> QPointF:
    """Scene position of *row* inside the node's open combo popup."""
    view = node.combo.view()
    rect = view.visualRect(node.combo.model().index(row, 0))
    popup_item = node.scene().mouseGrabberItem()
    local = view.mapTo(view.parentWidget(), rect.center())
    return popup_item.mapToScene(QPointF(local))


def test_F1_a_covered_port_does_not_steal_a_click_from_the_node_on_top():
    """Overlapping nodes: the node in front owns a click on its own body.

    ``resolve_port_at`` walked the z-sorted hit list for the topmost *port*,
    which is not the topmost *item*. A node in front has an opaque body, but
    the walk stepped straight past it and returned a port of the node behind
    - so clicking the front node started a connection drag from a port the
    user could not see.
    """
    from weave.canvas.states.utils import ItemResolver

    canvas, _view = make_canvas_and_view()
    back = _combo_node()
    canvas.add_node(back, (0.0, 0.0))
    pump(100)

    port = _visible_port(back)
    pos = port.sceneBoundingRect().center()
    assert ItemResolver.resolve_port_at(canvas, pos) is port, \
        "fixture must start from a point where the port really is hit"

    # Bury it: a second node in front, offset so that its *body* covers that
    # point. Overlapping the two exactly would put the front node's own port
    # there instead, which it is entitled to keep.
    front = _combo_node()
    canvas.add_node(front, (0.0, 0.0))
    pump(100)
    front.setPos(back.pos() + QPointF(back._width / 2.0, 0.0))
    front.setZValue(back.zValue() + 1)
    pump(50)

    assert front.sceneBoundingRect().contains(pos), \
        "fixture must place the front node over the back node's port"
    assert ItemResolver.resolve_node_at(canvas, pos) is front, \
        "fixture must make the front node the topmost node at that point"
    assert _visible_port(front).sceneBoundingRect().center() != pos, \
        "fixture must not put the front node's own port on that point"

    assert ItemResolver.resolve_port_at(canvas, pos) is None, \
        "a port buried under another node's body must not take the click"


def test_F1b_a_port_sticking_out_past_the_cover_still_resolves():
    """The guard is about coverage, not about being behind.

    Ports protrude past the node body. Where the front node does not actually
    cover the point, the buried node's port is the topmost thing there and
    must still work - otherwise the fix would break ordinary connecting.
    """
    from weave.canvas.states.utils import ItemResolver

    canvas, _view = make_canvas_and_view()
    node = _combo_node()
    canvas.add_node(node, (0.0, 0.0))
    other = _combo_node()
    canvas.add_node(other, (600.0, 600.0))   # nowhere near
    pump(100)

    port = _visible_port(node)
    pos = port.sceneBoundingRect().center()
    assert ItemResolver.resolve_port_at(canvas, pos) is port


def test_F2_a_combo_popup_keeps_its_mouse_grab():
    """Picking an item in an embedded dropdown must commit the selection.

    An embedded popup grabs the mouse - that is how it receives the click
    that picks an item. ``_drop_stale_grab`` assumed every grabber was Qt's
    implicit press grab and dropped it on the next press, which was that very
    click: the popup hovered on, highlight following the cursor (hover needs
    no grab), and nothing was ever selected.
    """
    from interaction_harness import press, release

    canvas, _view = make_canvas_and_view()
    node = _combo_node()
    canvas.add_node(node, (0.0, 0.0))
    pump(100)

    start = node.combo.currentIndex()
    target = 1 - start

    node.combo.showPopup()
    pump(100)
    popup = grabber(canvas)
    assert popup is not None and popup.isPanel(), \
        "expected the open popup to hold the scene mouse grab"

    pos = _popup_item_scenepos(node, target)
    press(canvas, pos)
    pump(50)
    release(canvas, pos, pos)
    pump(100)

    assert node.combo.currentIndex() == target, \
        (f"clicking row {target} left the combo on "
         f"{node.combo.currentIndex()} - the popup lost its grab")


def test_F3_focus_frames_the_whole_node_not_the_fragment_clicked():
    """Ctrl+double-RMB frames the node, at a scale that shows all of it.

    ``itemAt`` returns the leaf under the cursor - a port, a header, the
    widget proxy - so the framing was computed from whichever fragment was
    clicked. And the zoom was pinned to ``zoom_max`` whatever the size, so a
    node bigger than the viewport at that scale was framed with its edges cut
    off.
    """
    canvas, view = make_canvas_and_view(1000, 700)
    node = _combo_node()
    canvas.add_node(node, (0.0, 0.0))
    pump(100)
    port = _visible_port(node)

    assert view._owning_node(port) is node, \
        "a port must resolve to the node that owns it"

    # Small node: zooms in, capped at zoom_max, fully visible.
    view._focus_on_item(port)
    pump(50)
    visible = view.mapToScene(view.viewport().rect()).boundingRect()
    assert visible.contains(node.sceneBoundingRect())
    assert view._current_zoom <= view._config.get("zoom_max", 3.0) + 1e-6

    # Grown past the viewport: must zoom *out* far enough to show all of it.
    node.prepareGeometryChange()
    node._width = 2400.0
    node._total_height = 1800.0
    node.update()
    # The scene grows to fit it on a 50 ms debounce after the scene's
    # changed signal; until then centerOn clamps to the old scene rect.
    for _ in range(40):
        pump(25)
        if canvas.sceneRect().contains(node.sceneBoundingRect()):
            break

    view._focus_on_item(port)
    pump(50)
    rect = node.sceneBoundingRect()
    visible = view.mapToScene(view.viewport().rect()).boundingRect()
    assert visible.contains(rect), (
        f"node {rect.width():.0f}x{rect.height():.0f} does not fit the framed "
        f"view {visible.width():.0f}x{visible.height():.0f} "
        f"at zoom {view._current_zoom:.3f}")


def test_F4_plot_menu_opens_at_the_physical_cursor():
    """The plot's context menu must not drift with canvas zoom.

    The plot is a QGraphicsView inside a proxy, so the ``screenPos`` of its
    inner scene's event is mapped without the outer canvas transform: right
    at 100% zoom, offset everywhere else. The position now comes from
    ``QCursor``, which no transform touches.
    """
    _require_pyqtgraph()
    from PySide6.QtGui import QCursor

    canvas, _view = make_canvas_and_view()
    node = add_plot_node(canvas, (0.0, 0.0))
    plot = plot_widget(node)

    # The node's own slot would exec() a modal menu; record the position
    # instead — the position is what this test is about.
    plot.context_menu_requested.disconnect()
    seen = []
    plot.context_menu_requested.connect(seen.append)

    class _Ev:
        def button(self):
            return Qt.MouseButton.RightButton

        def screenPos(self):
            raise AssertionError(
                "the menu position must not come from the event's screenPos")

    plot._on_scene_clicked(_Ev())
    pump(50)

    assert seen, "right-click did not request a menu"
    assert seen[0] == QCursor.pos(), \
        f"menu asked for {seen[0]}, cursor is at {QCursor.pos()}"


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
    test_E1_drag_from_widget_area_still_snaps_to_grid,
    test_E2_stale_mouse_grab_cannot_teleport_a_node,
    test_E3_mmb_pan_stays_out_of_the_scene,
    test_F1_a_covered_port_does_not_steal_a_click_from_the_node_on_top,
    test_F1b_a_port_sticking_out_past_the_cover_still_resolves,
    test_F2_a_combo_popup_keeps_its_mouse_grab,
    test_F3_focus_frames_the_whole_node_not_the_fragment_clicked,
    test_F4_plot_menu_opens_at_the_physical_cursor,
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
