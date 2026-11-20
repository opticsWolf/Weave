# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Walking a ``QLayout``'s items without leaving PySide wrappers behind.

``QLayout.itemAt`` hands back a wrapper for the C++ ``QLayoutItem`` and
records it as a child of the layout's wrapper, so it lives as long as
the layout's wrapper does.  When the cyclic garbage collector then frees
a widget tree (a node, a probe instance), it clears the layout's wrapper
first: shiboken detaches its children and gives their ownership back to
Python.  The item's wrapper dies owning an item the layout still holds,
deletes it, and the layout deletes it again when its widget goes --
heap corruption (``0xC0000374``) under "Garbage-collecting".

A widget item or spacer is not a ``QObject``: nothing tells its wrapper
when Qt deletes it, unlike a widget or a layout.  So these helpers
invalidate each item wrapper as soon as the caller is done with it.
Invalidated, it can never delete the C++ item; a later ``itemAt`` makes
a fresh wrapper.  The widget and sub-layout wrappers reached through an
item are untouched.

Any code that walks a layout should use these instead of a bare
``itemAt`` loop.  ``takeAt`` is safe as it is: the item leaves the
layout, so Python owning it is right.
"""

from __future__ import annotations

from typing import Iterator, Optional

import shiboken6
from PySide6.QtCore import QObject
from PySide6.QtWidgets import QLayout, QLayoutItem, QWidget

__all__ = ["release_item", "layout_items", "item_widget", "item_layout"]


def release_item(item: Optional[QLayoutItem]) -> None:
    """Invalidate a layout item's wrapper once it is no longer needed.

    A sub-layout comes back as its own ``QLayout`` wrapper, which Qt
    keeps in step with the C++ object; that one is left alone.
    """
    if item is None or isinstance(item, QObject):
        return
    if shiboken6.isValid(item):
        shiboken6.invalidate(item)


def layout_items(layout: QLayout) -> Iterator[QLayoutItem]:
    """Yield *layout*'s items in order, each released once the loop
    body moves on (or the loop ends).  Do not keep an item past its
    iteration, and do not add or remove items while iterating."""
    for i in range(layout.count()):
        item = layout.itemAt(i)
        if item is None:
            continue
        try:
            yield item
        finally:
            release_item(item)


def item_widget(layout: QLayout, index: int) -> Optional[QWidget]:
    """The widget at *index* in *layout*, or ``None``."""
    item = layout.itemAt(index)
    if item is None:
        return None
    try:
        return item.widget()
    finally:
        release_item(item)


def item_layout(layout: QLayout, index: int) -> Optional[QLayout]:
    """The sub-layout at *index* in *layout*, or ``None``."""
    item = layout.itemAt(index)
    if item is None:
        return None
    try:
        return item.layout()
    finally:
        release_item(item)
