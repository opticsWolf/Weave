# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

Submodule discovery for node plugin packages.

Node packages (``weave.library``, ``weave.plugins.*``, …) rely on the
side effect of importing their modules: each module's ``@register_node``
decorators populate the global ``NODE_REGISTRY``.  ``import_submodules``
imports a package's direct modules; ``import_node_tree`` additionally
recurses into ``<feature>/nodes/`` subpackages.  Both — unlike the old
silent-swallow discovery loop — report every failure loudly via the
logger *and* ``warnings.warn`` so a broken node file never silently
vanishes from the application.
"""

from __future__ import annotations

import importlib
import pkgutil
import sys
import warnings
from typing import Dict, List

from weave.logger import get_logger

log = get_logger("Discovery")


def _record_failure(failures: Dict[str, BaseException], key: str,
                    module: str, exc: BaseException) -> None:
    """Store *exc* under *key* and report it loudly (log + warning) so a
    broken node module never silently vanishes from the application."""
    failures[key] = exc
    msg = f"Failed to import node module '{module}': {exc!r}"
    log.error(msg)
    warnings.warn(msg, ImportWarning, stacklevel=3)


def import_submodules(package_name: str) -> Dict[str, BaseException]:
    """Import every direct submodule of *package_name*.

    Subpackages are skipped (import them explicitly if you want their
    nodes registered — e.g. ``import weave.plugins.numpy_nodes``).  For a
    package that fans out into ``<feature>/nodes/`` subpackages use
    :func:`import_node_tree` instead.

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
            _record_failure(failures, mod_name,
                            f"{package_name}.{mod_name}", exc)

    return failures


def import_node_tree(package_name: str) -> Dict[str, BaseException]:
    """Recursively import the *node* modules reachable from *package_name*.

    Supports role-structured suites (``<feature>/nodes/…`` alongside
    ``widgets/`` and ``functions/``) without dragging non-node modules in.
    A module is imported when it is either:

    * a direct submodule of *package_name* — the flat small-feature case,
      e.g. ``library/paths.py``; or
    * located under a ``nodes`` subpackage at any depth — the structured
      case, e.g. ``library/imaging/nodes/blur.py``.

    ``widgets`` and ``functions`` subpackages, and feature-root helper
    modules, are intentionally **not** imported: widgets and pure compute
    helpers arrive transitively via the ``nodes`` modules that import
    them, so unused UI never loads.  Because ``importlib`` caches, a
    ``nodes/__init__`` that also self-discovers causes no double
    registration — but under this scanner such ``__init__`` files should
    stay empty and let the central scan do the work.

    Failures are collected (keyed by fully-qualified module name) and
    reported loudly, exactly like :func:`import_submodules`.
    """
    package = sys.modules[package_name]
    failures: Dict[str, BaseException] = {}

    def _walk(pkg_name: str, search_path, under_nodes: bool,
              is_root: bool) -> None:
        infos = sorted(pkgutil.iter_modules(search_path), key=lambda i: i.name)
        for info in infos:
            if info.name == "__init__":
                continue
            full = f"{pkg_name}.{info.name}"
            if info.ispkg:
                try:
                    subpkg = importlib.import_module(full)
                except BaseException as exc:  # noqa: BLE001 — isolation boundary
                    _record_failure(failures, full, full, exc)
                    continue
                _walk(full, subpkg.__path__,
                      under_nodes or info.name == "nodes", is_root=False)
            elif under_nodes or is_root:
                try:
                    importlib.import_module(full)
                except BaseException as exc:  # noqa: BLE001 — isolation boundary
                    _record_failure(failures, full, full, exc)

    _walk(package_name, package.__path__, under_nodes=False, is_root=True)
    return failures
