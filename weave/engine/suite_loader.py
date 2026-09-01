# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Hot **load** of node suites (``docs/HOT_RELOAD_PLAN.md`` §3.6, Phase 2).

Loading a suite while the application runs is import with a safety net.
Three rules shape everything here:

* **The unit is a suite, never a file.**  A suite's ``nodes/`` modules
  import its ``functions/`` and ``widgets/``, and a partial load leaves
  mixed generations.
* **Dry run first.**  The suite is imported with ``@register_node``
  redirected into a throwaway registry.  Only if *every* module imports
  do the resulting classes reach the session's registry, so a syntax
  error in the third file cannot leave two node types registered and one
  missing.  A failed dry run also purges the suite's half-imported
  modules from ``sys.modules``, so the retry after the fix is a real
  import rather than a cached corpse.
* **User suites are loaded explicitly, never through ``sys.path``.**  A
  path entry would make every file in a user-writable directory
  ambiently importable and able to shadow a stdlib or ``weave`` module
  by accident; it would also hand every future ``import`` in the process
  authority over a directory an agent can write to.  Each user suite is
  loaded by ``spec_from_file_location`` under the reserved
  ``weave_user_plugins.<name>`` prefix and registered under that name
  and nothing else.

Qt-free on purpose: the same loader serves the Plugin Manager panel, the
headless tests, and (Phase 6) the subprocess validator.
"""

from __future__ import annotations

import importlib
import importlib.util
import os
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Dict, List, Optional, Tuple

from weave._discovery import import_node_tree
from weave.logger import get_logger
from weave.registry import NODE_REGISTRY, NodeRegistry, using_registry

log = get_logger("SuiteLoader")

#: Where the shipped suites live.
BUILTIN_PACKAGE = "weave.plugins"

#: Reserved prefix for user suites.  Nothing else may claim it.
USER_PACKAGE_PREFIX = "weave_user_plugins"

#: Overridable so tests (and a portable install) do not touch ``$HOME``.
USER_DIR_ENV = "WEAVE_USER_PLUGIN_DIR"

# ---------------------------------------------------------------------------
# Discovery
# ---------------------------------------------------------------------------

@dataclass(frozen=True)
class SuiteInfo:
    """A suite that could be loaded, and whether it already is."""

    name: str
    module: str
    path: Path
    origin: str          # "builtin" | "user"
    loaded: bool

    @property
    def label(self) -> str:
        return f"{self.name} ({self.origin})"


def user_plugin_dir() -> Path:
    """``~/.weave/plugins``, or ``$WEAVE_USER_PLUGIN_DIR`` if set."""
    override = os.environ.get(USER_DIR_ENV)
    if override:
        return Path(override)
    return Path.home() / ".weave" / "plugins"


def _is_package_dir(path: Path) -> bool:
    return path.is_dir() and (path / "__init__.py").is_file()


def _builtin_root() -> Optional[Path]:
    try:
        package = importlib.import_module(BUILTIN_PACKAGE)
    except Exception as exc:  # noqa: BLE001 — discovery must not raise
        log.error("Cannot import %s: %r", BUILTIN_PACKAGE, exc)
        return None
    paths = list(getattr(package, "__path__", []))
    return Path(paths[0]) if paths else None


def discover_suites() -> List[SuiteInfo]:
    """Every loadable suite, shipped and user, sorted by name.

    Discovery reads the filesystem and imports nothing: a suite that
    raises on import must still be *listed*, because being listed is how
    a user finds out it is broken.
    """
    found: Dict[str, SuiteInfo] = {}

    root = _builtin_root()
    if root is not None:
        for child in sorted(root.iterdir()):
            if not _is_package_dir(child) or child.name.startswith("_"):
                continue
            module = f"{BUILTIN_PACKAGE}.{child.name}"
            found[child.name] = SuiteInfo(
                name=child.name, module=module, path=child,
                origin="builtin", loaded=module in sys.modules,
            )

    user_root = user_plugin_dir()
    if user_root.is_dir():
        for child in sorted(user_root.iterdir()):
            if not _is_package_dir(child) or child.name.startswith("_"):
                continue
            if child.name in found:
                # A user suite may not impersonate a shipped one: the
                # name is what a saved file records.
                log.warning(
                    "User suite '%s' shadows a shipped suite of the same "
                    "name and is ignored.", child.name)
                continue
            module = f"{USER_PACKAGE_PREFIX}.{child.name}"
            found[child.name] = SuiteInfo(
                name=child.name, module=module, path=child,
                origin="user", loaded=module in sys.modules,
            )

    return sorted(found.values(), key=lambda s: s.name)


def find_suite(name: str) -> Optional[SuiteInfo]:
    """The suite called *name*, or ``None``."""
    return next((s for s in discover_suites() if s.name == name), None)


# ---------------------------------------------------------------------------
# The report
# ---------------------------------------------------------------------------

@dataclass
class SuiteReport:
    """What a load verb returns.

    Phase 6 grows this into the return value of *every* load verb, for
    the machine-facing surface (§3.10); it already carries what a caller
    needs to decide, rather than a bool the caller has to interpret.
    """

    name: str
    ok: bool = False
    committed: bool = False
    classes: Tuple[str, ...] = ()
    failures: Dict[str, str] = field(default_factory=dict)
    note: str = ""
    rehydrated: Tuple[str, ...] = ()

    def summary_lines(self) -> List[str]:
        lines: List[str] = []
        if self.ok and self.committed:
            lines.append(f"Loaded '{self.name}': "
                         f"{len(self.classes)} node type"
                         f"{'' if len(self.classes) == 1 else 's'}")
        elif self.ok:
            lines.append(f"'{self.name}': {self.note or 'nothing to do'}")
        else:
            lines.append(f"Could not load '{self.name}': "
                         f"{self.note or 'import failed'}")
        for module, error in sorted(self.failures.items()):
            lines.append(f"  {module}: {error}")
        if self.rehydrated:
            lines.append(f"Rehydrated {len(self.rehydrated)} placeholder"
                         f"{'' if len(self.rehydrated) == 1 else 's'}: "
                         + ", ".join(sorted(set(self.rehydrated))))
        return lines


# ---------------------------------------------------------------------------
# Import mechanics
# ---------------------------------------------------------------------------

def _ensure_user_namespace() -> object:
    """Create the reserved ``weave_user_plugins`` parent package.

    It has an empty ``__path__``: user suites are attached to it one by
    one, so it can never be used to import an arbitrary file by name.
    """
    package = sys.modules.get(USER_PACKAGE_PREFIX)
    if package is not None:
        return package

    spec = importlib.machinery.ModuleSpec(
        USER_PACKAGE_PREFIX, None, is_package=True)
    package = importlib.util.module_from_spec(spec)
    package.__path__ = []          # type: ignore[attr-defined]
    package.__doc__ = ("Reserved namespace for user node suites loaded "
                       "explicitly by weave.engine.suite_loader.")
    sys.modules[USER_PACKAGE_PREFIX] = package
    return package


def _import_suite_package(info: SuiteInfo) -> None:
    """Import the suite's top-level package (only)."""
    if info.origin == "builtin":
        importlib.import_module(info.module)
        return

    parent = _ensure_user_namespace()
    spec = importlib.util.spec_from_file_location(
        info.module, info.path / "__init__.py",
        submodule_search_locations=[str(info.path)],
    )
    if spec is None or spec.loader is None:
        raise ImportError(f"no import spec for {info.path}")

    module = importlib.util.module_from_spec(spec)
    sys.modules[info.module] = module
    try:
        spec.loader.exec_module(module)
    except BaseException:
        sys.modules.pop(info.module, None)
        raise
    setattr(parent, info.name, module)


def _purge(module_prefix: str, before: frozenset) -> None:
    """Forget the suite's modules imported since *before*.

    Scoped to the suite's own prefix: a plugin that pulled in numpy on
    its way to failing must not have numpy torn out from under the rest
    of the session.
    """
    for name in sorted(set(sys.modules) - before, reverse=True):
        if name == module_prefix or name.startswith(module_prefix + "."):
            sys.modules.pop(name, None)


def _construct_once(registry: NodeRegistry) -> Dict[str, str]:
    """Instantiate each declared class once; return the ones that raised.

    A class that imports but cannot be constructed is a node the user
    would only discover by clicking it, so the dry run finds it first.
    Skipped without a ``QApplication`` — a node is a ``QGraphicsItem``
    and there is nothing to construct it into — which is why this is a
    gate on the interactive session, not on the headless path.

    Each probe is released as soon as it has proved it can be built.
    Holding them would outlive the very thing this loader exists to
    change: a module can be unloaded or (Phase 3) replaced, and an
    instance of a class whose module is gone is a crash waiting for the
    next garbage collection.
    """
    try:
        from PySide6.QtWidgets import QApplication
    except Exception:  # noqa: BLE001 — headless is a supported way to run
        return {}
    if QApplication.instance() is None:
        return {}

    failures: Dict[str, str] = {}
    for cls in registry.get_all_nodes():
        probe = None
        try:
            probe = cls()
        except Exception as exc:  # noqa: BLE001 — plugin isolation boundary
            failures[cls.__name__] = repr(exc)
        finally:
            _release(probe)
    return failures


def _release(probe: Optional[object]) -> None:
    """Tear a dry-run probe down the way the canvas would.

    cleanup() only.  A node is a QGraphicsObject that nothing owns
    here, so PySide6 frees it when the last Python reference goes;
    calling deleteLater() as well schedules a second delete of an
    object Python still owns, which corrupts the heap and surfaces as a
    crash in an unrelated garbage collection much later.
    """
    if probe is None:
        return
    handler = getattr(probe, "cleanup", None)
    if callable(handler):
        try:
            handler()
        except Exception:  # noqa: BLE001 — a probe, not a live node
            log.debug("Dry-run probe cleanup() failed", exc_info=True)


# ---------------------------------------------------------------------------
# The verb
# ---------------------------------------------------------------------------

def load_suite(name: str,
               registry: Optional[NodeRegistry] = None) -> SuiteReport:
    """Import the suite called *name* and register its nodes.

    All-or-nothing: the classes reach *registry* only after every module
    of the suite imported and every class constructed.
    """
    target = registry if registry is not None else NODE_REGISTRY
    info = find_suite(name)
    if info is None:
        return SuiteReport(name=name, note="no suite by that name was found")
    if info.loaded:
        # Re-importing is a no-op (sys.modules caches), so saying so is
        # more honest than reporting a load that did not happen.  Phase 3
        # is what makes a second load mean something.
        return SuiteReport(name=name, ok=True, committed=False,
                           note="already loaded — reload arrives in Phase 3")

    scratch = NodeRegistry()
    before = frozenset(sys.modules)
    failures: Dict[str, str] = {}

    importlib.invalidate_caches()
    try:
        with using_registry(scratch):
            _import_suite_package(info)
            failures = {module: repr(exc)
                        for module, exc in import_node_tree(info.module).items()}
            if not failures:
                failures = _construct_once(scratch)
    except BaseException as exc:  # noqa: BLE001 — plugin isolation boundary
        failures = {info.module: repr(exc)}

    if failures:
        _purge(info.module, before)
        log.error("Dry run of suite '%s' failed: %s", name, failures)
        return SuiteReport(name=name, failures=failures,
                           note="nothing was registered")

    classes = scratch.get_all_nodes()
    if not classes:
        # Not an error — a suite may ship only helpers — but a user who
        # clicked Load deserves to know why no node appeared.
        return SuiteReport(name=name, ok=True, committed=True,
                           note="imported cleanly but declares no node types")

    for cls in classes:
        target.register(cls)

    log.info("Loaded suite '%s': %d node types", name, len(classes))
    return SuiteReport(
        name=name, ok=True, committed=True,
        classes=tuple(sorted(cls.__name__ for cls in classes)),
    )
