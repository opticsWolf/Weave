# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Collapsing button labels
========================

A labelled icon button would rather lose its label than make a pane
scroll sideways or hold a node wide.  :class:`LabelCollapse` gives a
button that choice: squeezed below its labelled width, it paints its
icon alone and names itself in a tooltip; given the room back, the
label returns.  ``text()`` still reads the label and the mirrored value
is still the label -- collapse is a matter of paint and size only.

A row collapses together
------------------------
Buttons side by side in one horizontal box layout decide as a row: if
the row's labelled width does not fit the room the row was given, every
collapsible button in it drops its label and asks for its icon-only
width, and the room they free goes to the rest of the row.  A row that
is one pixel short loses all its labels, not the one label the layout
happened to take the pixel from.

The decision compares the room against the row's *labelled* width,
which does not depend on the decision, so it cannot flicker: the labels
come back exactly when they fit again.

A button that is not in a horizontal box (a grid cell, a lone widget)
decides alone: narrower than its labelled width, it paints icon-only --
which beats a clipped word.

Minimum and natural width
-------------------------
A collapsible button's minimum is its icon-only width, everywhere: a
pane, a node, a dialog can all squeeze it.  What a *node* is born at is
its content's labelled minimum -- :func:`labelled_minimum_size` measures
that -- so a new node shows its labels, and the user can drag it down to
the icons.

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

from typing import ClassVar, Iterable, List, Optional, Tuple

import shiboken6
from PySide6.QtCore import Property, QEvent, QObject, QSize, QTimer, Signal
from PySide6.QtWidgets import (
    QAbstractButton, QBoxLayout, QLayout, QSizePolicy, QToolTip, QWidget,
)

from weave.widgets.layout_items import item_layout, item_widget, layout_items

__all__ = ["LabelCollapse", "labelled_minimum_size", "labelled_widths"]

#: Depth of :func:`labelled_minimum_size` measurements in progress; while
#: non-zero, collapsible buttons report their labelled minimum.
_LABELLED = 0

_HORIZONTAL = (QBoxLayout.Direction.LeftToRight,
               QBoxLayout.Direction.RightToLeft)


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
        self._row_collapsed = False
        self._row_check_pending = False
        self._watched: Optional[QWidget] = None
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
        self._update_row()

    collapsible = Property(bool, is_collapsible, set_collapsible,
                           notify=collapsible_changed)

    def is_collapsed(self) -> bool:
        """Whether the button is showing its icon alone for want of room."""
        return self._may_collapse() and (
            self._row_collapsed
            or self.width() < self._labelled_hint().width())

    # ── hooks ────────────────────────────────────────────────────────

    def _icon_only_size(self) -> QSize:
        raise NotImplementedError

    def _label_collapses(self) -> bool:
        raise NotImplementedError

    # ── sizes ────────────────────────────────────────────────────────

    def _may_collapse(self) -> bool:
        return self._collapsible and self._label_collapses()

    def _labelled_hint(self) -> QSize:
        """The Qt class's own size hint: the button with its label."""
        return super(LabelCollapse, self).sizeHint()

    def sizeHint(self) -> QSize:  # noqa: N802
        hint = super().sizeHint()
        if self._row_collapsed and not _LABELLED and self._may_collapse():
            hint.setWidth(self._icon_only_size().width())
        return hint

    def minimumSizeHint(self) -> QSize:  # noqa: N802
        hint = super().minimumSizeHint()
        if not _LABELLED and self._may_collapse():
            hint.setWidth(min(hint.width(), self._icon_only_size().width()))
        return hint

    # ── the row ──────────────────────────────────────────────────────

    def _row(self) -> Optional[QBoxLayout]:
        """The horizontal box layout holding this button, if any."""
        parent = self.parentWidget()
        top = parent.layout() if parent is not None else None
        row = _holding_layout(top, self) if top is not None else None
        if isinstance(row, QBoxLayout) and row.direction() in _HORIZONTAL:
            return row
        return None

    def _update_row(self) -> None:
        """Re-decide whether this button's row has room for its labels.

        The decision is the row's, so it is made once and handed to every
        collapsing button in the row -- a row half-way through a relayout
        never shows some labels and not others.
        """
        row = self._row()
        if row is None:
            self._set_row_collapsed(False)
            return
        room = row.geometry()
        if not room.isValid():
            # Invalidated, relayout pending: the LayoutRequest that places
            # the row again decides.  Deciding now would read "no room
            # recorded" as "room enough".
            return
        collapsed = _row_labelled_width(row) > room.width()
        for member in _row_members(row):
            member._set_row_collapsed(collapsed and member._may_collapse())

    def _set_row_collapsed(self, collapsed: bool) -> None:
        if collapsed != self._row_collapsed:
            self._row_collapsed = collapsed
            self.updateGeometry()
            self.update()

    def _schedule_row_check(self) -> None:
        """Decide once the parent's layout has placed the row.

        A parent's event filters see its Resize and LayoutRequest before
        its layout does, so the row geometry is not current yet; the
        check runs on the next pass of the event loop instead.
        """
        if not self._row_check_pending:
            self._row_check_pending = True
            QTimer.singleShot(0, self, self._run_row_check)

    def _run_row_check(self) -> None:
        self._row_check_pending = False
        self._update_row()

    def _watch_parent(self) -> None:
        """Follow the parent's resizes and relayouts: they move the row."""
        parent = self.parentWidget()
        if parent is self._watched:
            return
        old = self._watched
        if old is not None and shiboken6.isValid(old):
            old.removeEventFilter(self)
        self._watched = parent
        if parent is not None:
            parent.installEventFilter(self)

    # ── Qt ───────────────────────────────────────────────────────────

    def event(self, event: QEvent) -> bool:
        kind = event.type()
        if kind in (QEvent.Type.Show, QEvent.Type.ParentChange):
            self._watch_parent()
            self._update_row()
        elif kind == QEvent.Type.Resize:
            # The row's layout is placing its items: its geometry is the
            # new one already, so the row can decide in this pass.
            self._update_row()
        elif (kind == QEvent.Type.ToolTip and not self.toolTip()
                and self.is_collapsed()):
            # The label is the name; with it gone, the tooltip says it.
            QToolTip.showText(event.globalPos(), self.label(), self)
            return True
        return super().event(event)

    def eventFilter(self, obj: QObject, event: QEvent) -> bool:  # noqa: N802
        # getattr: the parent keeps sending its events while PySide tears
        # our wrapper down, after the attributes are gone.
        if obj is getattr(self, "_watched", None) and event.type() in (
                QEvent.Type.Resize, QEvent.Type.LayoutRequest):
            self._schedule_row_check()
        return super().eventFilter(obj, event)

    def _apply_collapse_policy(self) -> None:
        policy = self.sizePolicy()
        base = self._base_hpolicy
        if self._collapsible:
            base = QSizePolicy.Policy(
                base.value | QSizePolicy.PolicyFlag.ShrinkFlag.value)
        policy.setHorizontalPolicy(base)
        self.setSizePolicy(policy)


# ── helpers ──────────────────────────────────────────────────────────

def _holding_layout(layout: QLayout, widget: QWidget) -> Optional[QLayout]:
    """The layout in *layout*'s tree that holds *widget* directly."""
    if layout.indexOf(widget) >= 0:
        return layout
    for i in range(layout.count()):
        sub = item_layout(layout, i)
        if sub is not None:
            found = _holding_layout(sub, widget)
            if found is not None:
                return found
    return None


def _row_labelled_width(row: QBoxLayout) -> int:
    """*row*'s minimum width with every collapsible button labelled.

    The row's own minimum (margins, spacing, the other items at their
    minimums) plus what each collapsible button's label adds on top of
    its icon-only minimum.
    """
    width = row.minimumSize().width()
    for item in layout_items(row):
        button = item.widget()
        if (isinstance(button, LabelCollapse) and not item.isEmpty()
                and button._may_collapse()):
            width += max(0, button._labelled_hint().width()
                         - item.minimumSize().width())
    return width


def _row_members(row: QBoxLayout) -> List[LabelCollapse]:
    members = []
    for i in range(row.count()):
        widget = item_widget(row, i)
        if isinstance(widget, LabelCollapse):
            members.append(widget)
    return members


def _collapsing_buttons(root: QWidget) -> List[LabelCollapse]:
    return [b for b in root.findChildren(QAbstractButton)
            if isinstance(b, LabelCollapse) and b._may_collapse()]


def _invalidate_tree(layout: QLayout) -> None:
    layout.invalidate()
    for i in range(layout.count()):
        sub = item_layout(layout, i)
        if sub is not None:
            _invalidate_tree(sub)


def _refresh(widgets: Iterable[QWidget]) -> None:
    """Drop the cached sizes the layouts hold for *widgets*."""
    for widget in widgets:
        widget.updateGeometry()
        layout = widget.layout()
        if layout is not None:
            _invalidate_tree(layout)


def labelled_minimum_size(root: QWidget) -> QSize:
    """*root*'s minimum size were no collapsible button to drop its label.

    What a node is born at: wide enough for every label, although the
    user may squeeze it down to the icons.  Layouts cache their items'
    minimums, so the buttons -- and every widget between them and
    *root* -- are refreshed before the measurement and again after it.
    """
    buttons = _collapsing_buttons(root)
    if not buttons:
        return root.minimumSizeHint()
    chain = {}
    for button in buttons:
        widget = button
        while widget is not None:
            chain[id(widget)] = widget
            if widget is root:
                break
            widget = widget.parentWidget()
    global _LABELLED
    _LABELLED += 1
    try:
        _refresh(chain.values())
        return root.minimumSizeHint()
    finally:
        _LABELLED -= 1
        _refresh(chain.values())


def labelled_widths(root: QWidget) -> Tuple[int, ...]:
    """The labelled widths of *root*'s collapsible buttons.

    A cheap fingerprint: when a label changes, this changes, even though
    the icon-only minimum does not.
    """
    return tuple(b._labelled_hint().width() for b in _collapsing_buttons(root))
