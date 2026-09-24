# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Keeps a node's child items owned by their parent item, not by Python.

A child ``QGraphicsItem`` must be owned on the C++ side: it dies inside
its parent's destructor, after the parent's Python override layer is
gone.  A child Python believes it owns is instead freed from its wrapper
-- and when that wrapper sits in a reference cycle, from inside the
garbage collector.  The child's destructor then notifies its parent
(``ItemChildRemovedChange``), which runs the parent's Python
``itemChange`` mid-collection, against objects the collector has half
cleared.  Downstream suites saw exactly that as an access violation
under "Garbage-collecting ... itemChange".

PySide 6 hands ownership back to Python in two quiet ways:

* **A parent passed to a ``QGraphicsObject`` / ``QGraphicsTextItem``
  constructor** is not recorded as the owner.  Attach with
  ``setParentItem`` after a parentless constructor instead.
* **``scene()`` returning ``None``.**  Shiboken treats an item's scene as
  its owner, so asking an item that is not in a scene yet -- every
  ``if self.scene():`` guard run during node construction -- re-parents
  it to nothing, i.e. to Python.  (``parentItem()`` re-parents it back,
  by the same heuristic -- so ownership flips with whichever ran last.)

:class:`ParentOwnedItem` covers the second case for every Python caller
and anchors ownership on attach.  ``setParentItem`` with the current
parent is a Qt no-op (no ``itemChange``), so re-anchoring is free.
"""

from __future__ import annotations

__all__ = ["ParentOwnedItem"]


class ParentOwnedItem:
    """Mixin for ``QGraphicsItem`` subclasses that live under a parent item.

    List it before the Qt base so its ``scene`` wins the MRO.
    """

    __slots__ = ()

    def scene(self):
        scene = super().scene()
        if scene is None:
            parent = self.parentItem()
            if parent is not None:
                # scene() just released us to Python; hand us back.
                self.setParentItem(parent)
        return scene
