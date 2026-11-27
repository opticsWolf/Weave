# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

What ``@register_node`` puts in the registry for a :class:`NodeDef`.

The registry's consumers (canvas menus, the serializer, hot reload)
instantiate what they find there as canvas nodes, so with Qt available a
definition is registered as its generated canvas class.  Without Qt
there is no canvas to serve and the definition itself is registered, so
headless tools can still enumerate what a suite provides.

The decorated module name always stays bound to the *definition*: a
definition module never hands out a Qt object by accident.
"""
from __future__ import annotations

import os
from typing import Any, Type

from weave.spec.definition import NodeDef

__all__ = ["materialize", "canvas_class"]


def _qt_missing(exc: ImportError) -> bool:
    name = getattr(exc, "name", None) or ""
    return (
        name in ("PySide6", "shiboken6")
        or name.startswith(("PySide6.", "shiboken6."))
    )


def headless() -> bool:
    """``WEAVE_HEADLESS=1``: a process with no canvas (a control server,
    a batch run) registers definitions as they are and never imports Qt
    for them."""
    return os.environ.get("WEAVE_HEADLESS", "0") == "1"


def materialize(defn: Type[NodeDef]) -> Any:
    """The class to register for *defn*: its canvas class, or itself
    without Qt (or with ``WEAVE_HEADLESS=1``)."""
    if headless():
        return defn
    try:
        from weave.node.spec_host import canvas_class as _canvas_class
    except ImportError as exc:
        if _qt_missing(exc):
            return defn
        raise
    return _canvas_class(defn)


def canvas_class(defn: Type[NodeDef]) -> Any:
    """The generated canvas (``QGraphicsObject``) class for *defn*.

    For code that builds canvas nodes directly (tests, scripts).  Raises
    ``ImportError`` without PySide6.
    """
    from weave.node.spec_host import canvas_class as _canvas_class
    return _canvas_class(defn)
