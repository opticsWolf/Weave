# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

Submodule discovery for node plugin packages.

Node packages (``weave.default_nodes``, ``weave.custom_nodes``, …) rely
on the side effect of importing their modules: each module's
``@register_node`` decorators populate the global ``NODE_REGISTRY``.
``import_submodules`` imports every module in such a package and —
unlike the old silent-swallow discovery loop — reports every failure
loudly via the logger *and* ``warnings.warn`` so a broken node file
never silently vanishes from the application.
"""

from __future__ import annotations

import importlib
import pkgutil
import sys
import warnings
from typing import Dict, List

from weave.logger import get_logger

log = get_logger("Discovery")


def import_submodules(package_name: str) -> Dict[str, BaseException]:
    """Import every direct submodule of *package_name*.

    Subpackages are skipped (import them explicitly if you want their
    nodes registered — e.g. ``import weave.plugins.numpy_nodes``).

    Args:
        package_name: Fully qualified package name (pass ``__name__``
            from the package's ``__init__``).

    Returns:
        Mapping of module name → exception for every module that failed
        to import.  An empty dict means everything loaded.
    """
    package = sys.modules[package_name]
    failures: Dict[str, BaseException] = {}

    modules: List[str] = sorted(
        info.name
        for info in pkgutil.iter_modules(package.__path__)
        if not info.ispkg and info.name != "__init__"
    )

    for mod_name in modules:
        try:
            importlib.import_module(f".{mod_name}", package=package_name)
        except BaseException as exc:  # noqa: BLE001 — plugin isolation boundary
            failures[mod_name] = exc
            msg = f"Failed to import node module '{package_name}.{mod_name}': {exc!r}"
            log.error(msg)
            warnings.warn(msg, ImportWarning, stacklevel=2)

    return failures
