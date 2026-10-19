# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

The thread budget, from Python (manifest P4, "Execution and threading").

One budget -- the core count, unless ``WEAVE_THREADS`` or a project's
setting (:func:`set_total`) says otherwise -- is shared by everything
that computes:

* the engine's pool, where compiled-in kernels run (``weave_rs``);
* library and child-process plugin kernels, which hold their allowance
  while they compute;
* Python's worker processes: the pool is sized to the budget
  (:func:`process_count`), and each computation holds one thread while it
  runs (:func:`reserve`);
* Qt's global thread pool, capped to the budget (:func:`cap_qt_pool`).

Without ``weave_rs`` the budget is the core count and reservations are
free, as before.
"""
from __future__ import annotations

import contextlib
import os
from typing import Any, Dict, Iterator, Optional

try:
    import weave_rs as _rs
    if not hasattr(_rs, "reserve_threads"):
        _rs = None
except ImportError:  # pragma: no cover - a pure-Python install
    _rs = None

__all__ = ["total", "set_total", "snapshot", "reserve", "process_count", "cap_qt_pool"]


def _cores() -> int:
    env = os.environ.get("WEAVE_THREADS", "")
    if env.isdigit() and int(env) > 0:
        return int(env)
    return os.cpu_count() or 1


def total() -> int:
    """The budget, in threads."""
    return _rs.thread_budget() if _rs is not None else _cores()


def set_total(threads: int) -> None:
    """Set the budget (a project's setting), before evaluating anything:
    the engine's pool and the process pool are sized when first used."""
    if _rs is not None:
        _rs.set_thread_budget(max(1, int(threads)))
    else:
        os.environ["WEAVE_THREADS"] = str(max(1, int(threads)))
    cap_qt_pool()


def snapshot() -> Dict[str, int]:
    """``{"total", "reserved", "holders", "available"}``."""
    if _rs is not None:
        return dict(_rs.thread_budget_snapshot())
    n = _cores()
    return {"total": n, "reserved": 0, "holders": 0, "available": n}


@contextlib.contextmanager
def reserve(threads: int = 1) -> Iterator[Optional[Any]]:
    """Hold *threads* from the budget for the ``with`` block, waiting
    (without the GIL) until they fit. A request never waits while nothing
    else is reserved, so one large request still runs."""
    if _rs is None:
        yield None
        return
    held = _rs.reserve_threads(int(threads))
    try:
        yield held
    finally:
        held.release()


def process_count() -> int:
    """How many worker processes the process pool starts: the budget."""
    return max(1, total())


def cap_qt_pool() -> Optional[int]:
    """Cap Qt's global thread pool to the budget (``None`` without Qt
    loaded; Qt is never imported here)."""
    import sys
    qtcore = sys.modules.get("PySide6.QtCore")
    if qtcore is None:
        return None
    pool = qtcore.QThreadPool.globalInstance()
    cap = max(1, total())
    if pool.maxThreadCount() > cap:
        pool.setMaxThreadCount(cap)
    return pool.maxThreadCount()
