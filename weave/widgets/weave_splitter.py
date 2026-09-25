# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Themed splitter
===============

``WeaveSplitter`` is a ``QSplitter`` with a visible, theme-aware grip:
a 16 px gutter carrying a centered 2 px groove (a structural role
picked to contrast with the body at rest, ``Highlight`` on hover),
identical for both orientations.  The groove runs the full length of
the gutter; the only spacing is *across* it, 7 px either side.

The groove is painted from live palette roles — never a stylesheet,
never a hex literal.  That is not a stylistic preference: a node body
installs :class:`~weave.themes.palette_bridge.ContainerTransparencyFilter`
on every container, and a stylesheet set here would be fighting the one
the filter sets.  Painting from ``self.palette()`` sidesteps that and
follows theme switches for free.

Splitters are on ``_NO_STYLESHEET_TYPES`` in ``palette_bridge`` for this
widget's sake.  A QSplitter propagates its palette to its handles, and a
sheet on the splitter would hand it a style-derived palette instead — the
grip would freeze at Qt's default grey and stop following the theme.  The
gutter is still transparent, from the two attributes the filter sets.

Sizing is two class constants, so a caller who wants a different weight
sets them rather than reimplementing ``paintEvent``::

    class ChunkySplitter(WeaveSplitter):
        HANDLE_WIDTH = 20

    class ChunkyHandle(WeaveSplitterHandle):
        GROOVE_WIDTH = 4
"""

from __future__ import annotations

from PySide6.QtCore import QPointF, Qt
from PySide6.QtGui import (
    QEnterEvent, QPainter, QPaintEvent, QPalette, QPen,
)
from PySide6.QtWidgets import QSplitter, QSplitterHandle, QWidget

from weave.themes.palette_bridge import is_light

__all__ = ["WeaveSplitter", "WeaveSplitterHandle"]


class WeaveSplitterHandle(QSplitterHandle):
    """The grip: a palette-painted groove, highlight on hover."""

    #: Groove thickness in px.  A hairline cue, not a bar — the gutter
    #: is what the user grabs, the groove only says where it is.
    GROOVE_WIDTH = 2
    #: Clear space between the groove ends and the gutter ends, along
    #: the groove only.  0: the groove spans the whole gutter, so it
    #: reads as one continuous divider between the panes.
    END_MARGIN = 0

    def __init__(self, orientation: Qt.Orientation,
                 parent: QWidget | None = None) -> None:
        super().__init__(orientation, parent)
        self._hovered = False

    def enterEvent(self, event: QEnterEvent) -> None:
        """Hover on: the groove takes the highlight colour."""
        super().enterEvent(event)
        self._hovered = True
        self.update()

    def leaveEvent(self, event: QEnterEvent) -> None:
        """Hover off: the groove falls back to its resting role."""
        super().leaveEvent(event)
        self._hovered = False
        self.update()

    def groove_role(self) -> QPalette.ColorRole:
        """The palette role the groove is drawn in.

        Chosen against the body rather than fixed, because the
        structural roles are all derived from ``body_bg`` in a fixed
        *direction*: ``Mid`` is ``lighter(130)`` whatever the theme.  On
        Weave's light theme that puts the groove at ``#ffffff`` over a
        ``#fafcff`` body — a luminance delta of 3, which is no groove at
        all.  So a light body takes ``Dark`` and a dark body takes
        ``Light``, and the grip reads in every theme.

        ``Highlight`` needs no such treatment: it is a real accent
        colour in both directions, dark blue on the light theme and a
        bright tint on the dark ones.

        Override this, rather than ``paintEvent``, to re-map the grip.
        """
        if self._hovered:
            return QPalette.ColorRole.Highlight
        body = self.palette().color(QPalette.ColorRole.Window)
        return (QPalette.ColorRole.Dark if is_light(body)
                else QPalette.ColorRole.Light)

    def paintEvent(self, _event: QPaintEvent | None) -> None:
        """A centered groove; the gutter stays transparent so the node
        body shows through around it.

        The colour is read from ``self.palette()`` on every paint rather
        than cached, so a theme switch needs no invalidation hook: Qt
        propagates the new palette and repaints, and the next paint
        picks the new role up.
        """
        painter = QPainter(self)
        try:
            painter.setRenderHint(
                QPainter.RenderHint.Antialiasing, True)
            colour = self.palette().color(self.groove_role())
            pen = QPen(colour, self.GROOVE_WIDTH)
            # Flat, not round: the groove meets the gutter ends, where
            # a round cap would only be clipped.
            pen.setCapStyle(Qt.PenCapStyle.FlatCap)
            painter.setPen(pen)
            # The handle's own orientation, never self.splitter(): in
            # PySide 6.11 that call re-files the splitter's wrapper
            # under the handle, leaving the pair a garbage cycle whose
            # collection deletes the splitter and everything in it.
            # QSplitter keeps its handles' orientation in step.
            horizontal = self.orientation() == Qt.Orientation.Horizontal
            # The margin applies along the groove only; across it the
            # spacing is whatever the gutter leaves around the centre.
            rect = self.rect()
            m = self.END_MARGIN
            if horizontal:
                # Side-by-side panes: the grip is a vertical line.
                x = rect.left() + rect.width() / 2
                painter.drawLine(QPointF(x, rect.top() + m),
                                 QPointF(x, rect.bottom() + 1 - m))
            else:
                y = rect.top() + rect.height() / 2
                painter.drawLine(QPointF(rect.left() + m, y),
                                 QPointF(rect.right() + 1 - m, y))
        finally:
            painter.end()


class WeaveSplitter(QSplitter):
    """A ``QSplitter`` whose grip stays visible in every theme.

    16 px gutter with a centered, full-length 2 px palette-painted groove that
    contrasts with the body in light and dark themes alike, hover
    highlight, identical treatment for both orientations.  Everything
    else is stock ``QSplitter`` behaviour (opaque resize, collapsible
    panes, stretch factors, ``setSizes``).
    """

    #: Gutter width in px — doubles as the breathing room between panes.
    HANDLE_WIDTH = 16

    def __init__(self, orientation: Qt.Orientation = Qt.Orientation.Horizontal,
                 parent: QWidget | None = None) -> None:
        super().__init__(orientation, parent)
        self.setHandleWidth(self.HANDLE_WIDTH)

    def createHandle(self) -> QSplitterHandle:
        """Every grip paints the themed groove."""
        return WeaveSplitterHandle(self.orientation(), self)
