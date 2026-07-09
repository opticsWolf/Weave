# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

proxykeyeventfilter.py
----------------------
Reusable key-event filter for text-editing widgets (``QLineEdit``,
``QTextEdit``, editable ``QComboBox`` line-edits, etc.) that are
embedded inside a ``QGraphicsProxyWidget``.

Primary vs. defence-in-depth
-----------------------------
The **primary** fix for keys like Backspace / Delete being intercepted
by the canvas lives in :class:`~weave.canvas.canvas_states.IdleState`:
its ``keyPressEvent()`` checks whether a ``QGraphicsProxyWidget``
currently holds focus and, if so, returns ``False`` so that Qt's
normal event routing delivers the key to the embedded widget.

This module provides a **defence-in-depth** layer.  If a future code
path or third-party integration bypasses the state-machine guard, the
event filter on the widget itself will still ``accept()`` editing keys
so the ``QGraphicsProxyWidget`` does not propagate them to the scene.

Installing the filter is inexpensive and strongly recommended for any
editable widget embedded in the node graph.

Root cause
----------
When a ``QLineEdit`` or ``QTextEdit`` lives inside a
``QGraphicsProxyWidget``, key events are delivered to the
``QGraphicsScene`` **first** (via ``Canvas.keyPressEvent``).  If the
scene's state machine consumes them (e.g. Delete → delete nodes), the
proxy never sees the event.  The state-machine focus guard prevents
this.

As a second layer, ``ProxyKeyEventFilter`` marks editing keys as
*accepted* on the widget side so the proxy will not forward them
upward even if the scene-level guard is absent.

Exported names
--------------
``ProxyKeyEventFilter``
    The event filter class.  Install it on any focusable text widget::

        from weave.custom_widgets.proxy_widgets.proxykeyeventfilter import ProxyKeyEventFilter

        ef = ProxyKeyEventFilter(parent=my_line_edit)
        my_line_edit.installEventFilter(ef)

``install_key_event_filter``
    Convenience function that creates and installs the filter in one
    call and returns the filter instance (so the caller can store a
    reference if needed)::

        from weave.custom_widgets.proxy_widgets.proxykeyeventfilter import install_key_event_filter

        self._kf = install_key_event_filter(my_line_edit)

``CONSUMED_KEYS``
    The ``frozenset`` of ``Qt.Key`` values that the filter intercepts.
    Provided for introspection / testing; not normally needed by
    client code.

Usage
-----
::

    from PySide6.QtWidgets import QLineEdit, QTextEdit
    from weave.custom_widgets.proxy_widgets.proxykeyeventfilter import install_key_event_filter

    # Single-line input
    le = QLineEdit()
    kf = install_key_event_filter(le)

    # Multi-line input
    te = QTextEdit()
    kf2 = install_key_event_filter(te)

    # Editable combo-box
    from weave.custom_widgets.proxy_widgets.proxycombobox import ProxyComboBox
    cb = ProxyComboBox()
    cb.setEditable(True)
    kf3 = install_key_event_filter(cb.lineEdit())
"""

from __future__ import annotations

from typing import Optional

from PySide6.QtCore import QEvent, QObject, Qt
from PySide6.QtWidgets import QWidget


# ══════════════════════════════════════════════════════════════════════════════
# Key set
# ══════════════════════════════════════════════════════════════════════════════

#: Keys that must be consumed by the text widget and never leak to the scene.
CONSUMED_KEYS: frozenset = frozenset({
    Qt.Key.Key_Backspace,
    Qt.Key.Key_Delete,
    Qt.Key.Key_Left,
    Qt.Key.Key_Right,
    Qt.Key.Key_Up,
    Qt.Key.Key_Down,
    Qt.Key.Key_Home,
    Qt.Key.Key_End,
    Qt.Key.Key_Return,
    Qt.Key.Key_Enter,
    Qt.Key.Key_Tab,
    Qt.Key.Key_Backtab,
    Qt.Key.Key_Escape,
})


# ══════════════════════════════════════════════════════════════════════════════
# Event filter
# ══════════════════════════════════════════════════════════════════════════════

class ProxyKeyEventFilter(QObject):
    """
    Event filter that prevents editing keys from leaking through a
    ``QGraphicsProxyWidget`` to the scene's shortcut handler.

    Install on any text-input widget (``QLineEdit``, ``QTextEdit``,
    or the internal ``lineEdit()`` of an editable ``QComboBox``)::

        ef = ProxyKeyEventFilter(parent=widget)
        widget.installEventFilter(ef)

    The filter intercepts ``KeyPress`` and ``KeyRelease`` events whose
    key code is in :data:`CONSUMED_KEYS`.  It calls
    ``event.accept()`` so the proxy marks the event as handled, then
    returns ``False`` so the event is still delivered to the widget
    for normal processing.

    All other events pass through untouched.

    Parameters
    ----------
    parent : QObject, optional
        Typically the widget being filtered; ensures the filter's
        lifetime is tied to the widget.
    """

    def eventFilter(self, obj: QObject, event: QEvent) -> bool:  # noqa: N802
        if event.type() in (QEvent.Type.KeyPress, QEvent.Type.KeyRelease):
            if event.key() in CONSUMED_KEYS:
                # Mark the event as accepted so QGraphicsProxyWidget will
                # NOT propagate it to the scene / view.  Return False so
                # the target widget still receives and processes the key.
                event.accept()
                return False
        return super().eventFilter(obj, event)


# ══════════════════════════════════════════════════════════════════════════════
# Convenience installer
# ══════════════════════════════════════════════════════════════════════════════

def install_key_event_filter(
    widget: QWidget,
    parent: Optional[QObject] = None,
) -> ProxyKeyEventFilter:
    """
    Create a :class:`ProxyKeyEventFilter`, install it on *widget*, and
    return it.

    Parameters
    ----------
    widget : QWidget
        The text-input widget to protect (``QLineEdit``, ``QTextEdit``,
        or the ``lineEdit()`` of an editable ``QComboBox``).
    parent : QObject, optional
        Explicit parent for the filter.  Defaults to *widget* itself,
        which ties the filter's lifetime to the widget.

    Returns
    -------
    ProxyKeyEventFilter
        The installed filter instance.  Store a reference on ``self``
        to prevent premature garbage collection::

            self._kf = install_key_event_filter(my_line_edit)
    """
    ef = ProxyKeyEventFilter(parent=parent or widget)
    widget.installEventFilter(ef)
    return ef