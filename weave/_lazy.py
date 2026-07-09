# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

PEP 562 lazy re-export helper for package ``__init__`` modules.

Several weave packages participate in import cycles at module level
(e.g. ``canvas.canvas_menu`` ↔ ``widgetcore.widget_menus``).  Eagerly
importing submodules from a package ``__init__`` can therefore break
depending on *which* module happens to be imported first.  Lazy
exports keep ``from weave.canvas import Canvas`` working while
deferring the underlying submodule import until the name is actually
touched.
"""

from __future__ import annotations

import importlib
from typing import Any, Callable, Dict, List, Tuple


def lazy_exports(
    module_name: str,
    module_globals: Dict[str, Any],
    exports: Dict[str, str],
) -> Tuple[Callable[[str], Any], Callable[[], List[str]], List[str]]:
    """Build ``(__getattr__, __dir__, __all__)`` for a package __init__.

    Args:
        module_name: The package's ``__name__``.
        module_globals: The package's ``globals()`` (used to cache
            resolved names so ``__getattr__`` only fires once per name).
        exports: Mapping of public name → ``"module:attribute"``.

    Usage::

        __getattr__, __dir__, __all__ = lazy_exports(__name__, globals(), {
            "Canvas": "weave.canvas.canvas_core:Canvas",
        })
    """

    def __getattr__(name: str) -> Any:
        target = exports.get(name)
        if target is None:
            raise AttributeError(f"module {module_name!r} has no attribute {name!r}")
        submodule, _, attr = target.partition(":")
        value = getattr(importlib.import_module(submodule), attr)
        module_globals[name] = value
        return value

    def __dir__() -> List[str]:
        return sorted(set(module_globals) | set(exports))

    return __getattr__, __dir__, sorted(exports)
