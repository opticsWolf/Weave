# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Regression tests for ``ContainerTransparencyFilter``'s stylesheet scoping.

The bug these pin down was invisible to the rest of the suite, and the
reason is worth stating: the filter only ever runs inside a node body,
and a widget constructed standalone never mounts a ``WidgetCore``.  So
every test that builds a widget on its own sees correct colours, and the
breakage only appears once the widget is dropped on the canvas.

These tests drive the real filter through ``secure_node_transparency``
and then assert on **rendered pixels**, not on palette values.  A
palette check alone would have passed a scoped-by-type variant that
still defeats the ``opaque_bg`` opt-out.
"""

from __future__ import annotations

import re

import pytest

from PySide6.QtCore import Qt
from PySide6.QtGui import QColor, QPalette, QPixmap
from PySide6.QtWidgets import (
    QFrame,
    QLabel,
    QLineEdit,
    QSplitter,
    QStackedWidget,
    QVBoxLayout,
    QWidget,
)

from weave.themes.palette_bridge import secure_node_transparency
from weave.widgets.separator_line import SeparatorLine

#: A colour nothing else in a themed widget would ever paint, so "the
#: node body is showing through here" is unambiguous.
BODY = QColor(255, 0, 255)


@pytest.fixture(scope="module")
def qapp_or_skip():
    from PySide6.QtWidgets import QApplication
    app = QApplication.instance() or QApplication([])
    yield app


def _body(width: int = 240, height: int = 100) -> QWidget:
    """A host standing in for the QPainter-drawn node body."""
    host = QWidget()
    host.resize(width, height)
    host.setAutoFillBackground(True)
    pal = host.palette()
    pal.setColor(QPalette.ColorRole.Window, BODY)
    host.setPalette(pal)
    lay = QVBoxLayout(host)
    lay.setContentsMargins(8, 8, 8, 8)
    return host


def _render(host: QWidget):
    host.show()
    pm = QPixmap(host.size())
    pm.fill(Qt.GlobalColor.transparent)
    host.render(pm)
    return pm.toImage()


def _rgb(colour) -> tuple:
    return (colour.red(), colour.green(), colour.blue())


def _pixel_in(host: QWidget, child: QWidget, dx: int = 0, dy: int = 0):
    """Sample a rendered pixel at an offset from *child*'s centre."""
    img = _render(host)
    geo = child.geometry()
    centre = child.mapTo(host, geo.center() - geo.topLeft())
    return img.pixelColor(centre.x() + dx, centre.y() + dy)


def _selector_type(widget: QWidget) -> str:
    """The leading type token of *widget*'s scoped rule.

    Read with a regex rather than by slicing on "[" so this stays a
    statement about the *type* in the selector and does not quietly
    double as a check on the marker syntax.
    """
    match = re.match(r"\s*([A-Za-z_][A-Za-z0-9_]*)", widget.styleSheet())
    return match.group(1) if match else ""


def _top_edge_pixel(host: QWidget, child: QWidget):
    """Sample the middle of *child*'s top border line."""
    img = _render(host)
    geo = child.geometry()
    top = child.mapTo(host, geo.topLeft() - geo.topLeft())
    centre_x = child.mapTo(host, geo.center() - geo.topLeft()).x()
    return img.pixelColor(centre_x, top.y())


# ══════════════════════════════════════════════════════════════════════
# The bleed
# ══════════════════════════════════════════════════════════════════════

def test_a_field_inside_a_splitter_paints_its_own_background(qapp_or_skip):
    """The original bug: an unscoped sheet reached every descendant.

    The splitter's ``background: transparent`` gave it an alpha-0
    palette, QPalette inherits, and the line edit — which has no palette
    of its own — painted the node body instead of its field.
    """
    host = _body()
    splitter = QSplitter(Qt.Orientation.Horizontal)
    field = QLineEdit("hello")
    splitter.addWidget(field)
    host.layout().addWidget(splitter)

    secure_node_transparency(host)
    qapp_or_skip.processEvents()

    # Sample off-centre to stay clear of the text glyphs.
    assert _rgb(_pixel_in(host, field, dx=40)) != _rgb(BODY), (
        "node body bleeds through the line edit — the container "
        "stylesheet is reaching descendants again"
    )


def test_the_splitter_itself_is_still_transparent(qapp_or_skip):
    """The fix must not cost the transparency it exists to provide."""
    host = _body()
    splitter = QSplitter(Qt.Orientation.Horizontal)
    splitter.setAutoFillBackground(True)
    pal = splitter.palette()
    pal.setColor(QPalette.ColorRole.Window, QColor(40, 40, 40))
    splitter.setPalette(pal)
    splitter.addWidget(QLabel("x"))
    host.layout().addWidget(splitter)

    secure_node_transparency(host)
    qapp_or_skip.processEvents()

    assert _rgb(_pixel_in(host, splitter)) == _rgb(BODY), (
        "the splitter is painting its own background — node body "
        "compositing is broken"
    )


def test_a_field_added_after_the_walk_is_also_clean(qapp_or_skip):
    """The filter is reactive, so the late-child path needs its own guard.

    ``ChildAdded`` installs on widgets that arrive long after
    ``secure_node_transparency`` returned.  A scoping scheme could pass
    the initial walk and still leak here.
    """
    host = _body()
    splitter = QSplitter(Qt.Orientation.Horizontal)
    host.layout().addWidget(splitter)

    secure_node_transparency(host)
    qapp_or_skip.processEvents()

    field = QLineEdit("hello")          # arrives after the walk
    splitter.addWidget(field)
    qapp_or_skip.processEvents()

    assert _rgb(_pixel_in(host, field, dx=40)) != _rgb(BODY)


def test_a_palette_change_does_not_reopen_the_bleed(qapp_or_skip):
    """A theme switch pushes PaletteChange through the whole tree."""
    host = _body()
    splitter = QSplitter(Qt.Orientation.Horizontal)
    field = QLineEdit("hello")
    splitter.addWidget(field)
    host.layout().addWidget(splitter)

    secure_node_transparency(host)
    qapp_or_skip.processEvents()

    recoloured = QColor(200, 0, 200)
    pal = host.palette()
    pal.setColor(QPalette.ColorRole.Window, recoloured)
    host.setPalette(pal)
    qapp_or_skip.processEvents()

    assert _rgb(_pixel_in(host, field, dx=40)) != _rgb(recoloured)


# ══════════════════════════════════════════════════════════════════════
# The contract the sheet still has to carry
# ══════════════════════════════════════════════════════════════════════

def test_a_managed_frame_still_loses_its_border(qapp_or_skip):
    """WVW502 and §14 both depend on this.

    Dropping the stylesheet entirely would fix the bleed too, but it
    would silently retire ``border: none`` — and the ``opaque_bg``
    opt-out exists precisely because decorative frames need to escape
    it.  Keep the guarantee the opt-out is an escape from.
    """
    host = _body()
    frame = QFrame()
    frame.setFrameShape(QFrame.Shape.Box)
    frame.setFrameShadow(QFrame.Shadow.Plain)
    frame.setLineWidth(3)
    host.layout().addWidget(frame)

    secure_node_transparency(host)
    qapp_or_skip.processEvents()

    assert _rgb(_top_edge_pixel(host, frame)) == _rgb(BODY), (
        "a managed QFrame kept its border — WVW502 tells widget authors "
        "the filter strips it"
    )


def test_a_nested_opt_out_keeps_its_border(qapp_or_skip):
    """The opt-out must survive a same-type ancestor.

    QSplitter, QScrollArea and QStackedWidget all inherit QFrame, so a
    rule scoped only by type would still match a decorative QFrame
    nested inside a managed one — defeating ``opaque_bg`` for the
    SeparatorLine pattern.  Only per-instance scoping holds here.
    """
    host = _body()
    outer = QFrame()
    host.layout().addWidget(outer)
    inner_lay = QVBoxLayout(outer)
    inner_lay.setContentsMargins(6, 6, 6, 6)

    inner = QFrame()
    inner.setProperty("opaque_bg", True)
    inner.setFrameShape(QFrame.Shape.Box)
    inner.setFrameShadow(QFrame.Shadow.Plain)
    inner.setLineWidth(3)
    inner_lay.addWidget(inner)

    secure_node_transparency(host)
    qapp_or_skip.processEvents()

    assert _rgb(_top_edge_pixel(host, inner)) != _rgb(BODY), (
        "an opted-out QFrame lost its border to an ancestor's rule — "
        "the scope is wider than one widget"
    )


def test_a_real_separator_line_survives_a_managed_ancestor(qapp_or_skip):
    """The shipped widget, not a stand-in — this is the concrete case.

    SeparatorLine draws itself *as* a frame border and opts out with
    ``opaque_bg`` for exactly that reason.  Nested inside any managed
    container it used to come out blank, because the ancestor's
    unscoped rule stripped the border the opt-out was protecting.

    Only the nested placement was ever affected: a separator sitting
    directly under the node body root is fine, since the root is a
    plain QWidget and never gets a rule at all.  That is why this
    survived in the wild — the common placement works.
    """
    host = _body()
    group = QFrame()
    host.layout().addWidget(group)
    group_lay = QVBoxLayout(group)
    group_lay.setContentsMargins(6, 6, 6, 6)

    separator = SeparatorLine()
    group_lay.addWidget(separator)

    secure_node_transparency(host)
    qapp_or_skip.processEvents()

    img = _render(host)
    geo = separator.geometry()
    top = separator.mapTo(host, geo.topLeft() - geo.topLeft())
    centre_x = separator.mapTo(host, geo.center() - geo.topLeft()).x()
    drawn = any(
        _rgb(img.pixelColor(centre_x, top.y() + dy)) != _rgb(BODY)
        for dy in range(geo.height())
    )
    assert drawn, (
        "SeparatorLine rendered blank inside a managed container — its "
        "opaque_bg opt-out was overridden by an ancestor's rule"
    )


# ══════════════════════════════════════════════════════════════════════
# Scoping mechanics
# ══════════════════════════════════════════════════════════════════════

@pytest.mark.parametrize("shape", [QFrame.Shape.HLine, QFrame.Shape.VLine])
def test_a_plain_line_frame_is_left_to_the_style(qapp_or_skip, shape):
    """A bare ``QFrame(frameShape=HLine)`` -- as the countdown timer
    uses -- is a separator, not a container: no sheet, so Lace draws it.
    Sheeted, its ``border: none`` erased the line."""
    host = _body()
    line = QFrame(frameShape=shape)
    host.layout().addWidget(line)

    secure_node_transparency(host)
    qapp_or_skip.processEvents()

    assert line.styleSheet() == ""


def test_each_managed_widget_gets_its_own_selector(qapp_or_skip):
    host = _body()
    first, second = QFrame(), QFrame()
    host.layout().addWidget(first)
    host.layout().addWidget(second)

    secure_node_transparency(host)
    qapp_or_skip.processEvents()

    assert first.styleSheet() and second.styleSheet()
    assert first.styleSheet() != second.styleSheet(), (
        "two containers share a selector"
    )


def test_the_selector_names_the_most_derived_container_type(qapp_or_skip):
    """A stacked widget must be scoped as QStackedWidget, not as QFrame.

    ``_TRANSPARENT_CONTAINER_TYPES`` lists QFrame first, and
    QStackedWidget inherits it, so matching on the tuple rather than the
    MRO would widen every page-switcher's rule to every frame beneath it.
    """
    host = _body()
    stack = QStackedWidget()
    stack.addWidget(QLabel("x"))
    host.layout().addWidget(stack)

    secure_node_transparency(host)
    qapp_or_skip.processEvents()

    assert _selector_type(stack) == "QStackedWidget", stack.styleSheet()


def test_a_subclass_is_still_matched_by_the_base_selector(qapp_or_skip):
    """Users subclass containers; a Qt type selector covers subclasses."""

    class MyStack(QStackedWidget):
        pass

    host = _body()
    stack = MyStack()
    stack.addWidget(QLabel("x"))
    host.layout().addWidget(stack)

    secure_node_transparency(host)
    qapp_or_skip.processEvents()

    assert _selector_type(stack) == "QStackedWidget", stack.styleSheet()
    assert stack.palette().color(QPalette.ColorRole.Window).alpha() == 0, (
        "the scoped rule did not match the subclass"
    )


def test_a_splitter_is_exempt_from_the_stylesheet(qapp_or_skip):
    """A sheet on a QSplitter costs more than it buys.

    A splitter propagates its palette to its QSplitterHandle children.
    Sheeting it hands it a style-derived palette instead, so a handle
    that paints itself from palette roles freezes at Qt's default grey.
    Nothing is given up: QSplitter defaults to NoFrame with frameWidth
    0, so ``border: none`` has no border to remove there.
    """
    host = _body()
    splitter = QSplitter(Qt.Orientation.Horizontal)
    splitter.addWidget(QLabel("x"))
    host.layout().addWidget(splitter)

    secure_node_transparency(host)
    qapp_or_skip.processEvents()

    assert splitter.styleSheet() == "", (
        "the splitter was sheeted — its handles will stop following the theme"
    )
    assert QSplitter().frameWidth() == 0, (
        "a default QSplitter grew a border, so the exemption now costs "
        "something and needs rethinking"
    )


def test_the_exemption_does_not_cost_the_splitter_its_transparency(qapp_or_skip):
    """The two attributes alone still composite the gutter."""
    host = _body()
    splitter = QSplitter(Qt.Orientation.Horizontal)
    splitter.setAutoFillBackground(True)
    pal = splitter.palette()
    pal.setColor(QPalette.ColorRole.Window, QColor(40, 40, 40))
    splitter.setPalette(pal)
    splitter.addWidget(QLabel("x"))
    host.layout().addWidget(splitter)

    secure_node_transparency(host)
    qapp_or_skip.processEvents()

    assert _rgb(_pixel_in(host, splitter)) == _rgb(BODY)


def test_a_label_is_never_given_a_stylesheet(qapp_or_skip):
    """QLabel inherits QFrame, but a sheet there kills its themed text."""
    host = _body()
    label = QLabel("x")
    host.layout().addWidget(label)

    secure_node_transparency(host)
    qapp_or_skip.processEvents()

    assert label.styleSheet() == ""
