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

Restacking
----------

``WeaveSplitter(..., restack=True)`` turns a side-by-side splitter into
a stacked one when its panes get too cramped, and back when there is
room again -- in a node body, a mirror panel or a narrow dock alike::

    detail = WeaveSplitter(Qt.Orientation.Horizontal, restack=True)
    detail = WeaveSplitter(Qt.Orientation.Horizontal, restack=480)

``True`` measures "cramped" from the panes: the splitter is narrower
than their size hints and gutters add up to.  That sum is taken while
the panes stand side by side and held for the way back, because some
widgets (pyqtgraph's view among them) hint at whatever size they have
-- stacked at full width, they would never let the splitter return.
A number is a fixed threshold in px.  Either way it is measured along the orientation the
splitter was built with, and it goes back only once it has
``RESTACK_HYSTERESIS`` px more than the threshold, so dragging a dock
edge across it does not flip it on every pixel.  Each orientation keeps
the pane sizes the user last gave it.

``saveState()`` / ``restoreState()`` keep the pane sizes, not a restack:
a state saved while stacked restores into the preferred orientation (its
sizes kept for the stacked way), and the space the splitter has now
decides again.

A node needs nothing extra: a restacked splitter asks for more height,
and the node grows to fit, as it does for any content change.

In a scroll area the splitter measures what the viewport shows of it,
not its own size: a scroll area may lay its content out taller than
the viewport (at the preferred height, when the content's height
depends on its width) and scroll, and the splitter would never see
itself cramped.  It watches the viewport's resizes for the same reason.

A restack never turns the panes side by side where their minimum widths
do not fit across the splitter.  Width is the axis nothing should
overflow: a pane scrolls down, not sideways, and a node grows taller by
default.  Stacking is never refused -- it only asks for height.

Only where the space is bounded
~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~

``bounded_only=True`` restacks only where the splitter's space is set
from outside -- inside a scroll area's viewport, as in a dock pane --
and keeps the preferred orientation where the host grows to fit its
content, as a node's body does::

    outer = WeaveSplitter(Qt.Orientation.Vertical, restack=True,
                          bounded_only=True)

A node is born at its content's minimum, so there every restacking
splitter starts out "cramped".  For a side-by-side splitter that is the
point (a narrow node stacks and grows taller); for a stacked one it is
not -- it would turn the node wide and short.  Off by default.
"""

from __future__ import annotations

from PySide6.QtCore import (
    QByteArray, QDataStream, QEvent, QObject, QPointF, QSize, Qt, Signal,
)
from PySide6.QtGui import (
    QEnterEvent, QPainter, QPaintEvent, QPalette, QPen, QResizeEvent,
    QShowEvent,
)
from shiboken6 import isValid
from PySide6.QtWidgets import QSplitter, QSplitterHandle, QWidget, QWidgetItem

from weave.themes.palette_bridge import is_light
from weave.widgets._ancestry import enclosing_scroll_area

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


def _least(widget: QWidget) -> QSize:
    """The smallest size a layout -- a splitter too -- will give *widget*.

    Not ``minimumSizeHint()``: a widget whose size policy cannot shrink
    (a plot, a fixed-policy button) is never laid out below its size
    hint, and a floor that forgot it would sit under the splitter's real
    minimum -- the splitter held there could then never restack.
    """
    return QWidgetItem(widget).minimumSize()


def _state_layout(state) -> tuple[Qt.Orientation, list[int]] | None:
    """The orientation and pane sizes in a ``QSplitter.saveState()``.

    The layout Qt writes: magic, version, the sizes (a count and one
    int each), childrenCollapsible, handleWidth, opaqueResize, then the
    orientation.  ``None`` for anything else.
    """
    stream = QDataStream(QByteArray(state))
    stream.setVersion(QDataStream.Version.Qt_5_0)
    if stream.readInt32() != 0xff:          # QSplitterPrivate's magic
        return None
    stream.readInt32()                      # version
    count = stream.readInt32()
    if not 0 <= count <= 1024:
        return None
    sizes = [stream.readInt32() for _ in range(count)]
    stream.readBool()                       # childrenCollapsible
    stream.readInt32()                      # handleWidth
    stream.readBool()                       # opaqueResize
    orientation = stream.readInt32()
    if stream.status() != QDataStream.Status.Ok or orientation not in (1, 2):
        return None
    return Qt.Orientation(orientation), sizes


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
    #: Room, in px beyond the threshold, a restacked splitter needs
    #: before it returns to its own orientation.
    RESTACK_HYSTERESIS = 40

    #: Emitted with ``True`` on restacking, ``False`` on returning.
    restacked = Signal(bool)

    def __init__(self, orientation: Qt.Orientation = Qt.Orientation.Horizontal,
                 parent: QWidget | None = None, *,
                 restack: bool | int = False,
                 bounded_only: bool = False) -> None:
        super().__init__(orientation, parent)
        self.setHandleWidth(self.HANDLE_WIDTH)
        self._preferred = orientation
        self._restack: bool | int = False
        self._bounded_only = bounded_only
        # The enclosing scroll area's viewport, watched for resizes.
        self._viewport: QWidget | None = None
        self._saved_sizes: dict[Qt.Orientation, list[int]] = {}
        self._flipping = False
        # The automatic threshold as measured side by side, held while
        # restacked (see the module docstring).
        self._held_threshold: int | None = None
        self.set_restack(restack)

    # ── restacking ───────────────────────────────────────────────────

    def set_restack(self, restack: bool | int) -> None:
        """``True``: restack when the panes are cramped; a number: below
        that many px; ``False``: never (returning now if restacked)."""
        self._restack = restack
        self._held_threshold = None
        if not restack:
            if self.is_restacked():
                self._flip(self._preferred)
            return
        self._check_restack()

    def restack(self) -> bool | int:
        """The restack setting (see :meth:`set_restack`)."""
        return self._restack

    def set_bounded_only(self, bounded_only: bool) -> None:
        """Restack only inside a scroll area (see the module docstring)."""
        self._bounded_only = bool(bounded_only)
        self._held_threshold = None
        self._check_restack()

    def is_bounded_only(self) -> bool:
        return self._bounded_only

    def preferred_orientation(self) -> Qt.Orientation:
        """The orientation the splitter returns to when there is room."""
        return self._preferred

    def is_restacked(self) -> bool:
        """Whether cramping has turned the splitter from its own way."""
        return self.orientation() != self._preferred

    def setOrientation(self, orientation: Qt.Orientation) -> None:  # noqa: N802
        """Set the preferred orientation; restacking decides from there."""
        self._preferred = orientation
        self._held_threshold = None
        super().setOrientation(orientation)
        self._check_restack()

    def restoreState(self, state) -> bool:  # noqa: N802
        """Restore the pane sizes; the orientation stays the splitter's own.

        QSplitter's state carries the orientation it was saved in --
        stacked, if it was saved while cramped -- and restoring it
        bypasses :meth:`setOrientation`, so a splitter would come back
        restacked with nothing to return it (with ``restack=False``,
        for good).  A restack answers the space at hand, not a choice
        to keep: sizes saved stacked are kept for the stacked way, the
        splitter turns back to its preferred orientation, and the space
        it has now decides again.
        """
        was_restacked = self.is_restacked()
        before = self.sizes() if not was_restacked else None
        saved = _state_layout(state)
        ok = super().restoreState(state)
        if ok and saved is not None and saved[0] != self._preferred:
            orientation, sizes = saved
            # Qt has already spread these across the other axis; the
            # stacked way gets them as saved, the preferred way what it
            # had before the restore.
            self._saved_sizes[orientation] = sizes
            self._flipping = True
            try:
                super().setOrientation(self._preferred)
                keep = self._saved_sizes.get(self._preferred) or before
                if keep and len(keep) == self.count() and sum(keep) > 0:
                    self.setSizes(keep)
            finally:
                self._flipping = False
        self._held_threshold = None
        if self.is_restacked() != was_restacked:
            self.restacked.emit(self.is_restacked())
        self._check_restack()
        return ok

    def restack_threshold(self) -> int | None:
        """The extent below which the splitter restacks, or ``None``.

        Never at or below what the panes need side by side at their
        minimum: a splitter held that wide by its own floor must still
        be able to restack, or it would sit there scrolling forever.
        """
        panes = [self.widget(i) for i in range(self.count())
                 if not self.widget(i).isHidden()]
        if not self._restack or len(panes) < 2:
            return None
        if self._held_threshold is not None and self.is_restacked():
            return self._held_threshold
        along = self._along
        gutters = self.handleWidth() * (len(panes) - 1)
        floor = sum(along(_least(w)) for w in panes) + gutters
        if self._restack is True:
            wanted = sum(max(along(w.sizeHint()), along(_least(w)))
                         for w in panes) + gutters
        else:
            wanted = int(self._restack)
        return max(wanted, floor + 1)

    def _along(self, size: QSize) -> int:
        """*size* measured along the preferred orientation."""
        return (size.width() if self._preferred == Qt.Orientation.Horizontal
                else size.height())

    def _check_restack(self) -> None:
        # Unshown widgets carry placeholder geometry (100 x 30 before
        # their first layout) -- deciding on that would restack and
        # remember sizes for a size the splitter never had.
        if self._flipping or not self._restack or not self.isVisible():
            return
        area = enclosing_scroll_area(self)
        if self._bounded_only and area is None:
            # Its host grows to fit it: back to its own way, and stay.
            if self.is_restacked():
                self._held_threshold = None
                self._flip(self._preferred)
            return
        threshold = self.restack_threshold()
        if threshold is None:
            return
        extent = self._shown_extent(area)
        if not self.is_restacked() and extent < threshold:
            other = self._other(self._preferred)
            if not self._fits_across(other):
                return
            self._held_threshold = threshold
            self._flip(other)
        elif (self.is_restacked()
              and extent >= threshold + self.RESTACK_HYSTERESIS):
            self._held_threshold = None
            self._flip(self._preferred)

    def _shown_extent(self, area) -> int:
        """The splitter's extent as far as its scroll area shows it.

        Content laid out past the viewport along the preferred axis is
        room the splitter does not really have.
        """
        extent = self._along(self.size())
        content = area.widget() if area is not None else None
        if content is not None:
            overflow = (self._along(content.size())
                        - self._along(area.viewport().size()))
            if overflow > 0:
                extent -= overflow
        return extent

    def _watch_viewport(self) -> None:
        """Follow the enclosing viewport's resizes.

        The content may not resize with it -- laid out at its preferred
        height, it keeps that height and scrolls -- so the splitter
        would hear nothing of a pane getting shorter.
        """
        area = enclosing_scroll_area(self)
        viewport = area.viewport() if area is not None else None
        old = self._viewport
        if viewport is old:
            return
        if old is not None and isValid(old):
            old.removeEventFilter(self)
        self._viewport = viewport
        if viewport is not None:
            viewport.installEventFilter(self)

    def eventFilter(self, obj: QObject, event: QEvent) -> bool:  # noqa: N802
        if obj is self._viewport and event.type() == QEvent.Type.Resize:
            self._check_restack()
        return super().eventFilter(obj, event)

    def event(self, event: QEvent) -> bool:
        if event.type() == QEvent.Type.ParentChange:
            self._watch_viewport()
        return super().event(event)

    def _fits_across(self, target: Qt.Orientation) -> bool:
        """Whether turning to *target* keeps within the splitter's width.

        Only side by side can overflow it; stacked only asks for height.
        """
        if target != Qt.Orientation.Horizontal:
            return True
        panes = [self.widget(i) for i in range(self.count())
                 if not self.widget(i).isHidden()]
        floor = (sum(_least(w).width() for w in panes)
                 + self.handleWidth() * (len(panes) - 1))
        return self.width() >= floor

    @staticmethod
    def _other(orientation: Qt.Orientation) -> Qt.Orientation:
        return (Qt.Orientation.Vertical
                if orientation == Qt.Orientation.Horizontal
                else Qt.Orientation.Horizontal)

    def _flip(self, target: Qt.Orientation) -> None:
        """Turn to *target*, carrying each orientation's pane sizes."""
        if self.orientation() == target:
            return
        self._flipping = True
        try:
            current = self.sizes()
            self._saved_sizes[self.orientation()] = current
            super().setOrientation(target)
            sizes = self._saved_sizes.get(target) or current
            # setSizes spreads a different total by the sizes' weights,
            # so the other axis' sizes carry over as proportions.
            if len(sizes) == self.count() and sum(sizes) > 0:
                self.setSizes(sizes)
        finally:
            self._flipping = False
        self.restacked.emit(self.is_restacked())

    def resizeEvent(self, event: QResizeEvent) -> None:  # noqa: N802
        super().resizeEvent(event)
        self._check_restack()

    def showEvent(self, event: QShowEvent) -> None:  # noqa: N802
        super().showEvent(event)
        # Also here, not only on reparenting: the splitter's own parent
        # may stay put while its panel is set into a scroll area.
        self._watch_viewport()
        self._check_restack()

    def createHandle(self) -> QSplitterHandle:
        """Every grip paints the themed groove."""
        return WeaveSplitterHandle(self.orientation(), self)
