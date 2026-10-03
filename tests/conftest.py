# -*- coding: utf-8 -*-
"""Shared test scaffolding.

The only thing here is a teardown barrier.  Weave's nodes are
Python-owned ``QGraphicsObject``s parked in a scene, so a node can be
freed by the Python collector at whatever allocation happens to trip the
generational threshold -- including one *inside* a Qt call on another
node.  Freeing a wrapper whose C++ half already went away raises out of
that call, and an exception raised while the collector is running is a
fatal error, not a test failure.  The crash then lands in whichever test
was unlucky, which is why the site used to wander with collection order.

The barrier does two things, in this order:

1. **Destroys every scene the test left behind.**  A finished test's
   ``Canvas`` is garbage by definition, but it is garbage the collector
   is in no hurry to take: scene, undo manager, orchestrator, router and
   every detached node subtree form one large cycle, so the scenes pile
   up across a file until some later allocation frees the whole pile at
   once -- which is a much worse moment than any single one of them.
   Destroying the C++ half here, deliberately, means the wrappers
   collected later are already invalid, which shiboken handles, instead
   of each racing its own C++ object to the free.  Safe from an autouse
   fixture because autouse fixtures are set up first and therefore
   finalise *last*: every other function-scoped fixture has already had
   its say.
2. **Drains the event loop and collects**, so whatever remains is freed
   at a point where no Qt call is on the stack.

A scene still alive here is by definition one no test still needs.  If a
module ever wants a canvas that outlives a test, this is where that
decision has to be made explicit.
"""

from __future__ import annotations

import gc
import shutil
import sys
import tempfile
from pathlib import Path

import pytest

_SETTINGS_DIR: str = ""


def pytest_configure(config):
    """Point Weave's settings store at a throwaway INI file for the run.

    Every ``apply_theme`` persists the theme, and ``StyleManager`` boots
    from the persisted one. Against the real store a run overwrote the
    user's settings -- and started from whatever theme they (or the last
    run) left there, so tests that assume the boot theme passed or failed
    by machine. Set here, before any test module is imported, so even a
    singleton built at collection time reads the empty file.
    """
    global _SETTINGS_DIR
    try:
        import weave.app_settings as store
    except Exception:                      # a run without Qt installed
        return
    _SETTINGS_DIR = tempfile.mkdtemp(prefix="weave-test-settings-")
    store._ini_path = str(Path(_SETTINGS_DIR) / "weave.ini")


def pytest_unconfigure(config):
    if _SETTINGS_DIR:
        shutil.rmtree(_SETTINGS_DIR, ignore_errors=True)


def _destroy_leftover_scenes() -> int:
    """Destroy the C++ half of every ``Canvas`` and node still alive.

    Scenes first, then whatever nodes survived them: a node the test
    removed from its scene owns its own C++ half and is not reached by
    deleting the scene.

    Does nothing unless the canvas module is already imported, so the
    tests that assert Weave is usable without Qt keep working.
    """
    module = sys.modules.get("weave.canvas.core")
    if module is None:
        return 0
    try:
        import shiboken6
    except ImportError:                    # pragma: no cover - PySide has it
        return 0

    canvas_cls = getattr(module, "Canvas", None)
    node_cls = getattr(sys.modules.get("weave.node.core"), "Node", None)
    if canvas_cls is None:
        return 0

    wanted = tuple(c for c in (canvas_cls, node_cls) if c is not None)
    scenes, nodes = [], []
    # One walk: gc.get_objects() is the expensive part, and it runs
    # after every test in the suite.
    for obj in gc.get_objects():
        if isinstance(obj, wanted):
            (scenes if isinstance(obj, canvas_cls) else nodes).append(obj)

    destroyed = 0
    for obj in scenes + nodes:
        if shiboken6.isValid(obj):
            shiboken6.delete(obj)
            destroyed += 1
    return destroyed


@pytest.fixture(autouse=True)
def _fresh_shutdown_registry():
    """A registry per test, because running one is a one-way door.

    ``ShutdownRegistry.run`` is deliberately terminal: it marks itself
    as having run, and anything registering afterwards is released
    immediately, on the reasoning that a resource built during teardown
    still has to be let go of.  That is right for a process on its way
    out and wrong for a test session, where the test that exercises a
    relaunch would otherwise leave every later test's owners releasing
    themselves the moment they register -- a closed task ledger, for
    instance, refuses writes for the rest of the run.

    Does nothing until something imports the module, so the no-Qt and
    no-host tests are untouched.
    """
    module = sys.modules.get("weave.engine.shutdown")
    if module is None:
        yield
        return
    original = module._REGISTRY
    module._REGISTRY = module.ShutdownRegistry()
    try:
        yield
    finally:
        module._REGISTRY = original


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
    _destroy_leftover_scenes()
    if app is not None:
        app.processEvents()
    gc.collect()
    if app is not None:
        app.processEvents()


@pytest.fixture
def delete_dock():
    """Delete a dock's C++ half the way a test means to: ``delete_dock(dock)``.

    For a dock never placed in a dock area.  Its tab then has no parent,
    and Lace keeps a wrapper on the spacer beside a tab's icon; freeing
    the dock from C++ with an icon set corrupted the heap when the
    collector later took the tab (Lace: tab-icon-spacer-heap-corruption.md).
    The icon goes first, which takes the spacer with it.
    """
    import shiboken6
    from PySide6.QtGui import QIcon

    def delete(dock) -> None:
        if shiboken6.isValid(dock):
            dock.set_icon(QIcon())
            shiboken6.delete(dock)
    return delete
