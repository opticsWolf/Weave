# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Collapsing button labels
========================

A labelled icon button would rather lose its label than make a pane
scroll sideways.  :class:`LabelCollapse` gives a button that choice:
squeezed below its labelled width, it paints its icon alone and names
itself in a tooltip; given the room back, the label returns.  Nothing
else changes -- ``text()`` still reads the label, the size hint is
still the labelled size, so a layout hands the room back as soon as
there is some, and there is no state to flicker.

Where it collapses
------------------
Only inside a ``QScrollArea`` (a dock panel, a mirror pane) does the
button offer its icon-only width as its minimum -- that is what lets the
scroll area's content shrink with the pane instead of scrolling.  In a
node the minimum stays labelled: a node is born at its content's
minimum, and nodes grow to fit rather than squeeze, so their buttons
keep their labels.  A button that ends up narrower than its label
anyway (a fixed width, a squeezed layout) paints icon-only too, which
beats a clipped word.

A button without an icon never collapses: there would be nothing left
to show.

Switching it
------------
On by default.  Per button, per class, or everywhere::

    SyncButton(initial_text="Delete", collapsible=False)
    button.set_collapsible(False)          # also the Qt property
    SyncButton.COLLAPSE_LABEL = False      # new SyncButtons
    LabelCollapse.COLLAPSE_LABEL = False   # every collapsing button

``collapsible`` is a Qt property with a ``collapsible_changed`` notify
signal, so a mirror contract can list it among its display properties
and a pane follows the node's switch.
"""

from __future__ import annotations

from typing import ClassVar, Optional

from PySide6.QtCore import Property, QEvent, QSize, Signal
from PySide6.QtWidgets import QScrollArea, QSizePolicy, QToolTip

__all__ = ["LabelCollapse"]


class LabelCollapse:
    """Mixin for an icon button whose label gives way when squeezed.

    Mix in ahead of the Qt class (``class B(LabelCollapse, QPushButton)``),
    call :meth:`_init_label_collapse` from ``__init__``, and provide:

    * :meth:`_icon_only_size` -- the button's size with no label;
    * :meth:`_label_collapses` -- whether it has a label and an icon to
      fall back on right now;
    * a ``paintEvent`` that drops the label while :meth:`is_collapsed`.
    """

    #: Default for buttons built without an explicit ``collapsible``.
    COLLAPSE_LABEL: ClassVar[bool] = True

    collapsible_changed = Signal(bool)

    def _init_label_collapse(self, collapsible: Optional[bool]) -> None:
        self._collapsible = (type(self).COLLAPSE_LABEL if collapsible is None
                             else bool(collapsible))
        # The horizontal policy as the Qt class set it; collapsing adds
        # the shrink flag, or a layout would never go below the hint.
        self._base_hpolicy = self.sizePolicy().horizontalPolicy()
        self._in_scroll_area = False
        self._apply_collapse_policy()

    # ── switch ───────────────────────────────────────────────────────

    def is_collapsible(self) -> bool:
        """Whether the label may give way when the button is squeezed."""
        return self._collapsible

    def set_collapsible(self, collapsible: bool) -> None:
        collapsible = bool(collapsible)
        if collapsible == self._collapsible:
            return
        self._collapsible = collapsible
        self._apply_collapse_policy()
        self.updateGeometry()
        self.update()
        self.collapsible_changed.emit(collapsible)

    collapsible = Property(bool, is_collapsible, set_collapsible,
                           notify=collapsible_changed)

    def is_collapsed(self) -> bool:
        """Whether the button is showing its icon alone for want of room."""
        return (self._collapsible and self._label_collapses()
                and self.width() < self.sizeHint().width())

    # ── hooks ────────────────────────────────────────────────────────

    def _icon_only_size(self) -> QSize:
        raise NotImplementedError

    def _label_collapses(self) -> bool:
        raise NotImplementedError

    # ── Qt ───────────────────────────────────────────────────────────

    def minimumSizeHint(self) -> QSize:  # noqa: N802
        hint = super().minimumSizeHint()
        if (self._collapsible and self._in_scroll_area
                and self._label_collapses()):
            hint.setWidth(min(hint.width(), self._icon_only_size().width()))
        return hint

    def event(self, event: QEvent) -> bool:
        kind = event.type()
        if kind in (QEvent.Type.Show, QEvent.Type.ParentChange):
            self._track_scroll_area()
        elif (kind == QEvent.Type.ToolTip and not self.toolTip()
                and self.is_collapsed()):
            # The label is the name; with it gone, the tooltip says it.
            QToolTip.showText(event.globalPos(), self.label(), self)
            return True
        return super().event(event)

    def _track_scroll_area(self) -> None:
        """Re-offer the minimum when the button moves in or out of one.

        Checked on show as well as on reparenting: the button's own
        parent may stay put while its panel is set into a scroll area.
        """
        inside = False
        parent = self.parentWidget()
        while parent is not None:
            if isinstance(parent, QScrollArea):
                inside = True
                break
            parent = parent.parentWidget()
        if inside != self._in_scroll_area:
            self._in_scroll_area = inside
            self.updateGeometry()

    def _apply_collapse_policy(self) -> None:
        policy = self.sizePolicy()
        base = self._base_hpolicy
        if self._collapsible:
            base = QSizePolicy.Policy(
                base.value | QSizePolicy.PolicyFlag.ShrinkFlag.value)
        policy.setHorizontalPolicy(base)
        self.setSizePolicy(policy)
