# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

StyleManager single-key get() cache contract (P4.3 step 2).

get() now reads the same converted dict get_all() caches (instead of
re-running the recursive colour conversion per call). These lock the
behaviour that made that safe:

* get() returns the same converted value as get_all(),
* it reflects update()s (the cache invalidates), and
* PortRegistry.resolve_color hands back an owned copy (the palette is now
  shared from the cache, so a caller mutating the result must not corrupt it).
"""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def _app():
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


def test_get_matches_get_all():
    _app()
    from PySide6.QtGui import QColor
    from weave.themes.styles import StyleManager, StyleCategory

    sm = StyleManager.instance()
    via_get = sm.get(StyleCategory.NODE, "header_bg")
    via_all = sm.get_all(StyleCategory.NODE).get("header_bg")
    assert isinstance(via_get, QColor), type(via_get)
    assert isinstance(via_all, QColor)
    assert via_get.name() == via_all.name()


def test_get_reflects_update():
    _app()
    from PySide6.QtGui import QColor
    from weave.themes.styles import StyleManager, StyleCategory

    sm = StyleManager.instance()
    sm.get(StyleCategory.NODE, "header_bg")           # prime the cache
    sm.update(StyleCategory.NODE, header_bg=QColor(1, 2, 3))
    after = sm.get(StyleCategory.NODE, "header_bg")
    assert isinstance(after, QColor)
    assert (after.red(), after.green(), after.blue()) == (1, 2, 3), after.name()


def test_resolve_color_is_owned_copy():
    _app()
    from weave.node.port_registry import PortRegistry

    c1 = PortRegistry.resolve_color(0)
    c1.setAlpha(7)                                    # mutate the result
    c2 = PortRegistry.resolve_color(0)
    assert c2.alpha() != 7, "resolve_color must return a fresh, owned QColor"


def test_a_theme_switch_survives_a_dead_subscriber():
    """A dead subscriber must not take apply_theme down with it.

    Two things conspired here.  The liveness guard was
    ``isinstance(subscriber, QObject)`` plus a probe call, but the
    registry also holds QGraphicsItems — NodePort is one, and is not a
    QObject — so the check skipped exactly the subscribers most likely
    to outlive their C++ half.  The notification then raised, and the
    handler meant to contain it interpolated the subscriber into a log
    message: ``__repr__`` on a deleted wrapper raises too, so the
    RuntimeError escaped from inside the except block.

    Reachable from the UI: delete nodes, then switch theme.
    """
    app = _app()
    import gc
    from PySide6.QtWidgets import QGraphicsScene, QGraphicsRectItem
    from weave.themes.styles import StyleManager, StyleCategory

    try:
        from shiboken6 import delete as _cpp_delete, isValid as _cpp_valid
    except ImportError:
        import pytest
        pytest.skip("shiboken6 unavailable")

    class Subscriber(QGraphicsRectItem):
        """A QGraphicsItem, so deliberately not a QObject."""

        def on_style_changed(self, category, changes):
            self.update()          # raises once the C++ half is gone

    manager = StyleManager.instance()
    previous = manager.current_theme
    scene = QGraphicsScene()
    item = Subscriber()
    scene.addItem(item)
    manager.register(item, StyleCategory.TRACE)

    _cpp_delete(item)              # kill C++; registration survives
    gc.collect()
    assert not _cpp_valid(item), "the test did not actually kill the item"

    # A definitely-different theme: apply_theme no-ops when the target
    # is already current, which would make this test vacuous.
    target = next(t for t in manager.available_themes if t != previous)

    try:
        assert manager.apply_theme(target) is True
        app.processEvents()
    finally:
        manager.unregister(item, StyleCategory.TRACE)
        manager.apply_theme(previous)


def test_a_plain_python_subscriber_is_still_notified():
    """The liveness gate must not filter non-Qt subscribers.

    ``register`` is typed ``Any``, and shiboken's ``isValid`` answers
    True for a plain object — this pins that, so swapping the gate for
    something stricter cannot silently stop notifying them.
    """
    app = _app()
    from weave.themes.styles import StyleManager, StyleCategory

    seen = []

    class Plain:
        def on_style_changed(self, category, changes):
            seen.append(category)

    manager = StyleManager.instance()
    previous = manager.current_theme
    subscriber = Plain()
    manager.register(subscriber, StyleCategory.TRACE)
    # A theme that is definitely not the current one, or the switch may
    # be a no-op and notify nobody.
    target = next(t for t in manager.available_themes if t != previous)
    try:
        manager.apply_theme(target)
        app.processEvents()
        assert seen, "a plain Python subscriber was never notified"
    finally:
        manager.unregister(subscriber, StyleCategory.TRACE)
        manager.apply_theme(previous)


if __name__ == "__main__":
    try:
        test_get_matches_get_all()
        test_get_reflects_update()
        test_resolve_color_is_owned_copy()
    except AssertionError as e:
        print(f"FAIL: {e}", file=sys.stderr)
        sys.exit(1)
    print("OK: styles get() cache tests passed")
