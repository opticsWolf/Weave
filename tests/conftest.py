# -*- coding: utf-8 -*-
"""Shared test scaffolding.

The only thing here is a quiescence barrier.  Weave's nodes are
Python-owned ``QGraphicsObject``s parked in a scene, so a node can be
freed by the Python collector at whatever allocation happens to trip the
generational threshold -- including one *inside* a Qt call on another
node.  Freeing a wrapper whose C++ half already went away raises out of
that call, and an exception raised while the collector is running is a
fatal error, not a test failure.  The crash then lands in whichever test
was unlucky, which is why the site used to wander with collection order.

Collecting between tests, with the event loop drained first, moves every
such free to a point where no Qt call is on the stack.
"""

from __future__ import annotations

import gc

import pytest


@pytest.fixture(autouse=True)
def _drain_qt_between_tests():
    yield
    try:
        from PySide6.QtWidgets import QApplication
    except Exception:                      # a run without Qt installed
        gc.collect()
        return
    app = QApplication.instance()
    if app is not None:
        app.processEvents()
    gc.collect()
    if app is not None:
        app.processEvents()
