# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Splitter
========

``WeaveSplitter`` has no look of its own: its handles are stock
``QSplitterHandle``s, so the style draws them -- Lace's grip, a rounded
pill centred in the gutter, faint at rest and accent on hover or drag,
in a gutter as wide as Lace's ``PM_SplitterWidth``.  Its length is
Lace's ``splitter_length``.  A theme switch reaches it like any widget.

Splitters are on ``_NO_STYLESHEET_TYPES`` in ``palette_bridge``.  A
QSplitter propagates its palette to its handles, and a sheet on the
splitter would hand them a style-derived palette instead -- the grip
would stop following the theme.  The gutter is still transparent, from
the two attributes the filter sets.

What this class adds is behaviour, not paint: restacking.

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

A restack never turns the panes side by side where their preferred
widths (size hints) do not fit across the splitter.  Width is the axis
nothing should overflow: a pane scrolls down, not sideways, and a node
grows taller by default.  Stacking is never refused -- it only asks for
height.

The preferred widths, not the minimums: a node is born at its
content's minimum height, so a stacked splitter in a node is "cramped"
from the start, and a floor at the minimum widths would turn it side by
side at a width where every pane is squeezed to its least.  With the
hints, a short node turns side by side once it is dragged wide enough
for the panes to stand there at ease -- reducing height and moving
towards width.  It turns back once the splitter is
``RESTACK_HYSTERESIS`` px narrower than that width again, or tall
enough along its own orientation.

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
    QByteArray, QDataStream, QEvent, QObject, QSize, Qt, Signal,
)
from PySide6.QtGui import QResizeEvent, QShowEvent
from shiboken6 import isValid
from PySide6.QtWidgets import QSplitter, QWidget, QWidgetItem

from weave.widgets._ancestry import enclosing_scroll_area

__all__ = ["WeaveSplitter"]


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
    """A ``QSplitter`` that can restack; its grip is the style's (Lace's).

    Everything else is stock ``QSplitter`` behaviour (opaque resize,
    collapsible panes, stretch factors, ``setSizes``).
    """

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
        # The width the panes needed side by side when a stacked
        # splitter turned that way, held for the way back.
        self._held_across: int | None = None
        self.set_restack(restack)

    # ── restacking ───────────────────────────────────────────────────

    def set_restack(self, restack: bool | int) -> None:
        """``True``: restack when the panes are cramped; a number: below
        that many px; ``False``: never (returning now if restacked)."""
        self._restack = restack
        self._held_threshold = None
        self._held_across = None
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
        self._held_across = None
        self._check_restack()

    def is_bounded_only(self) -> bool:
        return self._bounded_only

    def preferred_orientation(self) -> Qt.Orientation:
        """The orientation the splitter returns to when there is room."""
        return self._preferred

    def is_restacked(self) -> bool:
        """Whether cramping has turned the splitter from its own way."""
        return self.orientation() != self._preferred

    def preferred_sizes(self) -> list[int]:
        """Pane sizes along the preferred orientation, restacked or not."""
        if self.is_restacked():
            saved = self._saved_sizes.get(self._preferred)
            if saved and len(saved) == self.count():
                return list(saved)
        return self.sizes()

    def setOrientation(self, orientation: Qt.Orientation) -> None:  # noqa: N802
        """Set the preferred orientation; restacking decides from there."""
        self._preferred = orientation
        self._held_threshold = None
        self._held_across = None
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
        self._held_across = None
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
                self._held_across = None
                self._flip(self._preferred)
            return
        threshold = self.restack_threshold()
        if threshold is None:
            return
        extent = self._shown_extent(area)
        if not self.is_restacked() and extent < threshold:
            other = self._other(self._preferred)
            across = self._needed_across(other)
            if across is not None and self.width() < across:
                return
            self._held_threshold = threshold
            self._held_across = across
            self._flip(other)
        elif self.is_restacked() and (
                extent >= threshold + self.RESTACK_HYSTERESIS
                or (self._held_across is not None
                    and self.width() < self._held_across
                    - self.RESTACK_HYSTERESIS)):
            self._held_threshold = None
            self._held_across = None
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

    def _needed_across(self, target: Qt.Orientation) -> int | None:
        """The width the panes want side by side, turning to *target*.

        ``None`` for stacked: only side by side can overflow the width;
        stacked only asks for height.
        """
        if target != Qt.Orientation.Horizontal:
            return None
        panes = [self.widget(i) for i in range(self.count())
                 if not self.widget(i).isHidden()]
        return (sum(max(w.sizeHint().width(), _least(w).width())
                    for w in panes)
                + self.handleWidth() * (len(panes) - 1))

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
