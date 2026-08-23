# -*- coding: utf-8 -*-
"""StyleManager single-key get() cache contract (P4.3 step 2).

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


if __name__ == "__main__":
    try:
        test_get_matches_get_all()
        test_get_reflects_update()
        test_resolve_color_is_owned_copy()
    except AssertionError as e:
        print(f"FAIL: {e}", file=sys.stderr)
        sys.exit(1)
    print("OK: styles get() cache tests passed")
