# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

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
import json
import os
import sys
import traceback
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any, Dict, List, Optional, Tuple

from weave._discovery import import_node_tree
from weave.logger import get_logger
from weave.registry import NODE_REGISTRY, NodeRegistry, using_registry

if TYPE_CHECKING:                       # a value, not a dependency
    from weave.engine.capability import SuiteCapability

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

    def to_dict(self) -> Dict[str, Any]:
        """JSON-serialisable form, for the machine surface (§3.10)."""
        return {"name": self.name, "module": self.module,
                "path": str(self.path), "origin": self.origin,
                "loaded": self.loaded}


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
        try:
            children = sorted(root.iterdir())
        except OSError as exc:
            log.warning("Cannot scan builtin suite directory '%s': %s", root, exc)
            children = []
        for child in children:
            try:
                is_pkg = _is_package_dir(child)
            except OSError:
                continue
            if not is_pkg or child.name.startswith("_"):
                continue
            module = f"{BUILTIN_PACKAGE}.{child.name}"
            found[child.name] = SuiteInfo(
                name=child.name, module=module, path=child,
                origin="builtin", loaded=module in sys.modules,
            )

    user_root = user_plugin_dir()
    try:
        user_children = sorted(user_root.iterdir()) if user_root.is_dir() else []
    except OSError as exc:
        log.warning("Cannot scan user plugin directory '%s': %s", user_root, exc)
        user_children = []
    for child in user_children:
        try:
            is_pkg = _is_package_dir(child)
        except OSError:
            continue
        if not is_pkg or child.name.startswith("_"):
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


def list_suites() -> List[Dict[str, Any]]:
    """Every discoverable suite, JSON-serialisable (§3.10).

    The machine-facing form of :func:`discover_suites`: the same scan,
    the same "imports nothing" guarantee, in a shape a tool can print.
    """
    return [info.to_dict() for info in discover_suites()]


# ---------------------------------------------------------------------------
# The report
# ---------------------------------------------------------------------------

@dataclass
class SuiteReport:
    """What every load verb returns (§3.10).

    Carries what a caller needs to decide rather than a bool the caller
    has to interpret, and serialises to JSON so the same value serves
    the Plugin Manager, a tool and the subprocess validator.  A caller
    that has to scrape the log has no error handling — §1.4 is the
    standing proof that log-only failure reporting is how defects
    survive for years.
    """

    name: str
    ok: bool = False
    committed: bool = False
    classes: Tuple[str, ...] = ()
    failures: Dict[str, str] = field(default_factory=dict)
    note: str = ""
    rehydrated: Tuple[str, ...] = ()
    #: Reload only.  Names of classes that already existed and were
    #: replaced, that are new since the previous load, and that the
    #: suite no longer declares.
    replaced: Tuple[str, ...] = ()
    added: Tuple[str, ...] = ()
    removed: Tuple[str, ...] = ()
    #: Reload only: live instances swapped onto the new classes, and the
    #: connections that the new port sets could not accept, by name.
    swapped: int = 0
    dropped_connections: Tuple[str, ...] = ()
    #: Per-module traceback text for whatever is in ``failures``.  A
    #: caller that has to scrape the log has no error handling — and for
    #: a generator, the traceback *is* the feedback (§3.10).
    tracebacks: Dict[str, str] = field(default_factory=dict)
    _reload: bool = False

    def summary_lines(self) -> List[str]:
        lines: List[str] = []
        if self.ok and self.committed and self.is_reload:
            lines.append(f"Reloaded '{self.name}': "
                         f"{len(self.replaced)} replaced, "
                         f"{len(self.added)} new, "
                         f"{len(self.removed)} gone")
            if self.swapped:
                lines.append(f"  swapped {self.swapped} live node"
                             f"{'' if self.swapped == 1 else 's'}")
            for dropped in self.dropped_connections:
                lines.append(f"  dropped connection: {dropped}")
            for module, error in sorted(self.failures.items()):
                lines.append(f"  {module}: {error}")
            return lines
        if self.ok and self.committed:
            lines.append(f"Loaded '{self.name}': "
                         f"{len(self.classes)} node type"
                         f"{'' if len(self.classes) == 1 else 's'}")
        elif self.ok:
            lines.append(f"'{self.name}': {self.note or 'nothing to do'}")
        else:
            verb = "reload" if self.is_reload else "load"
            lines.append(f"Could not {verb} '{self.name}': "
                         f"{self.note or 'import failed'}")
        for module, error in sorted(self.failures.items()):
            lines.append(f"  {module}: {error}")
        if self.rehydrated:
            lines.append(f"Rehydrated {len(self.rehydrated)} placeholder"
                         f"{'' if len(self.rehydrated) == 1 else 's'}: "
                         + ", ".join(sorted(set(self.rehydrated))))
        return lines

    def to_dict(self) -> Dict[str, Any]:
        """JSON-serialisable form of the whole report.

        The panel renders a report; a tool serialises one.  ``is_reload``
        is written out as a plain key so a consumer never has to know
        that the flag is private.
        """
        data = asdict(self)
        data.pop("_reload", None)
        data["is_reload"] = self.is_reload
        return data

    def to_json(self, indent: Optional[int] = 2) -> str:
        return json.dumps(self.to_dict(), indent=indent)

    @classmethod
    def from_dict(cls, data: Dict[str, Any]) -> "SuiteReport":
        """Rebuild a report — the subprocess validator's return path."""
        known = {f for f in cls.__dataclass_fields__ if f != "_reload"}
        fields = {k: v for k, v in data.items() if k in known}
        for key in ("classes", "rehydrated", "replaced", "added", "removed",
                    "dropped_connections"):
            if key in fields and fields[key] is not None:
                fields[key] = tuple(fields[key])
        report = cls(**fields)
        report._reload = bool(data.get("is_reload", False))
        return report

    @property
    def is_reload(self) -> bool:
        """Whether this report came from :func:`reload_suite`.

        A reload that changed nothing still has something to say, so the
        flag is carried explicitly rather than inferred from empty
        tuples.
        """
        return self._reload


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


def _construct_once(registry: NodeRegistry) -> Tuple[Dict[str, str],
                                                    Dict[str, str]]:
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
        return {}, {}
    if QApplication.instance() is None:
        return {}, {}

    failures: Dict[str, str] = {}
    tracebacks: Dict[str, str] = {}
    for cls in registry.get_all_nodes():
        probe = None
        try:
            probe = cls()
        except Exception as exc:  # noqa: BLE001 — plugin isolation boundary
            failures[cls.__name__] = repr(exc)
            tracebacks[cls.__name__] = _traceback_text(exc)
        finally:
            _release(probe)
    return failures, tracebacks


def _release(probe: Optional[object]) -> None:
    """Tear a dry-run probe down: ``cleanup()``, then delete it now.

    The node is a QGraphicsObject that nothing owns here, so Python
    owns it; but a node always sits in reference cycles (signals bound
    to its own methods, widgets pointing back at it), so its last
    reference only goes in a later garbage collection.  That collection
    clears the wrappers of the whole tree in no particular order, then
    lets Qt delete the C++ tree under them -- a splitter in a node body
    died in a pure virtual call that way.

    ``shiboken6.delete`` destroys it at once, while every wrapper is
    still whole, and invalidates the wrapper so nothing deletes it
    again.  (Not ``deleteLater()``: that schedules a second delete of an
    object Python still owns.)
    """
    if probe is None:
        return
    handler = getattr(probe, "cleanup", None)
    if callable(handler):
        try:
            handler()
        except Exception:  # noqa: BLE001 — a probe, not a live node
            log.debug("Dry-run probe cleanup() failed", exc_info=True)
    delete_now(probe)


def delete_now(obj: object) -> None:
    """Destroy a PySide object's C++ side now (see :func:`_release`)."""
    try:
        import shiboken6
        if shiboken6.isValid(obj):
            shiboken6.delete(obj)
    except Exception:  # noqa: BLE001 — not a PySide object, or gone already
        log.debug("Deleting a probe failed", exc_info=True)


# ---------------------------------------------------------------------------
# Reload mechanics
# ---------------------------------------------------------------------------

def _suite_module_names(module_prefix: str) -> List[str]:
    """Every entry of ``sys.modules`` belonging to *module_prefix*."""
    return [name for name in sys.modules
            if name == module_prefix or name.startswith(module_prefix + ".")]


def _traceback_text(exc: BaseException) -> str:
    """The traceback of *exc* as text, or its repr if it has none."""
    try:
        return "".join(traceback.format_exception(exc)).strip()
    except Exception:  # noqa: BLE001 — reporting must never be the failure
        return repr(exc)


def _dry_run(info: SuiteInfo) -> Tuple[NodeRegistry, Dict[str, str],
                                       Dict[str, str]]:
    """Import the suite into a throwaway registry.

    The gate both verbs share: classes reach the session only after
    every module of the suite imported and every declared class
    constructed once.  Returns the scratch registry, one short reason
    per failing module, and the full traceback text for each — the
    short form is what a person reads, the long form is what a
    generator needs to fix its own output (§3.10).
    """
    scratch = NodeRegistry()
    failures: Dict[str, str] = {}
    tracebacks: Dict[str, str] = {}
    importlib.invalidate_caches()
    try:
        with using_registry(scratch):
            _import_suite_package(info)
            raised = import_node_tree(info.module)
            failures = {module: repr(exc) for module, exc in raised.items()}
            tracebacks = {module: _traceback_text(exc)
                          for module, exc in raised.items()}
            if not failures:
                failures, tracebacks = _construct_once(scratch)
    except BaseException as exc:  # noqa: BLE001 — plugin isolation boundary
        failures = {info.module: repr(exc)}
        tracebacks = {info.module: _traceback_text(exc)}
    return scratch, failures, tracebacks


def _forget_mirror_contracts(module_prefix: str) -> None:
    """Drop custom mirror contracts registered by the outgoing suite.

    Contracts are keyed by widget *type*.  A reloaded widget class is a
    new object, so the old entry can never match again — it would only
    keep the dead class, and its module, alive.  The `__mirror__` class
    attribute needs none of this: it travels with the class.
    """
    try:
        from weave.panel.mirror_contracts import (_CUSTOM_CONTRACTS,
                                                  unregister_mirror_contract)
    except Exception:  # noqa: BLE001 — headless, or no panel layer
        return
    stale = [widget_type for widget_type in list(_CUSTOM_CONTRACTS)
             if belongs_to_suite(getattr(widget_type, "__module__", ""), module_prefix)]
    for widget_type in stale:
        unregister_mirror_contract(widget_type)
    if stale:
        log.debug("Dropped %d stale mirror contract(s) from '%s'",
                  len(stale), module_prefix)


def belongs_to_suite(module_name: str, prefix: str) -> bool:
    """Whether *module_name* is the suite package *prefix* or inside it.

    A plain ``startswith`` would claim ``weave.plugins.silkscreen`` for
    ``weave.plugins.silk``.
    """
    return module_name == prefix or module_name.startswith(prefix + ".")


# ---------------------------------------------------------------------------
# The verb
# ---------------------------------------------------------------------------

def load_suite(name: str,
               registry: Optional[NodeRegistry] = None,
               capability: Optional["SuiteCapability"] = None) -> SuiteReport:
    """Import the suite called *name* and register its nodes.

    All-or-nothing: the classes reach *registry* only after every module
    of the suite imported and every class constructed.

    *capability* is the §3.10 handle.  ``None`` means the caller is the
    host — an in-process call that never crossed a plugin boundary; a
    plugin-facing surface always passes one, and a handle that does not
    name this suite refuses here rather than importing anything.
    """
    from weave.engine.capability import allows

    target = registry if registry is not None else NODE_REGISTRY
    if not allows(capability, name):
        return SuiteReport(name=name, note=capability.refusal(name))
    info = find_suite(name)
    if info is None:
        return SuiteReport(name=name, note="no suite by that name was found")
    if info.loaded:
        # Re-importing is a no-op (sys.modules caches), so saying so is
        # more honest than reporting a load that did not happen.  Phase 3
        # is what makes a second load mean something.
        return SuiteReport(name=name, ok=True, committed=False,
                           note="already loaded — use Reload to pick up edits")

    before = frozenset(sys.modules)
    scratch, failures, tracebacks = _dry_run(info)

    if failures:
        _purge(info.module, before)
        log.error("Dry run of suite '%s' failed: %s", name, failures)
        return SuiteReport(name=name, failures=failures,
                           tracebacks=tracebacks,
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


def reload_suite(name: str,
                 registry: Optional[NodeRegistry] = None,
                 capability: Optional["SuiteCapability"] = None) -> SuiteReport:
    """Re-import the suite called *name*, replacing its classes in place.

    The unit of reload is the suite, never a single file: a suite's
    ``nodes/`` modules import its ``functions/`` and ``widgets/``, and
    reloading one module of the three leaves mixed generations behind.
    The suite's modules are dropped from ``sys.modules`` and imported
    afresh rather than passed to :func:`importlib.reload`, because a
    package reload does not re-scan the package — a *new* file would
    never appear.

    Failure is not partial.  The outgoing modules are held aside, and if
    anything raises on the way in they go back exactly as they were: the
    session keeps running the code it was running, which is the whole
    reason for the dry run.

    Registry-level only.  Live nodes on a canvas still hold instances of
    the old classes; swapping those is the Qt half, in
    ``weave.canvas.hot_reload``.

    Args:
        name: Suite name as :func:`discover_suites` reports it.
        registry: Registry to update; the session registry by default.
        capability: The §3.10 handle, or None for the host itself.

    Returns:
        A :class:`SuiteReport` naming what was replaced, added and
        removed.
    """
    from weave.engine.capability import allows

    target = registry if registry is not None else NODE_REGISTRY
    if not allows(capability, name):
        return SuiteReport(name=name, _reload=True,
                           note=capability.refusal(name))
    info = find_suite(name)
    if info is None:
        return SuiteReport(name=name, _reload=True,
                           note="no suite by that name was found")
    if not info.loaded:
        # Reloading something that was never loaded is a load, and
        # saying so beats silently doing one under a different name.
        return SuiteReport(name=name, _reload=True,
                           note="not loaded — use Load first")

    # Hold the outgoing modules aside rather than dropping them: this is
    # the undo for a failed import.
    stash = {module: sys.modules[module]
             for module in _suite_module_names(info.module)}
    for module in stash:
        del sys.modules[module]

    scratch, failures, tracebacks = _dry_run(info)

    if failures:
        _purge(info.module, frozenset())
        sys.modules.update(stash)
        log.error("Reload of suite '%s' failed; kept the running code: %s",
                  name, failures)
        return SuiteReport(name=name, _reload=True, failures=failures,
                           tracebacks=tracebacks,
                           note="the session still runs the previous code")

    # Committed from here: the new modules are in sys.modules and the
    # old ones are only reachable through the instances that still use
    # them (and through the undo command the Qt half records).
    _forget_mirror_contracts(info.module)

    incoming = {cls.__name__: cls for cls in scratch.get_all_nodes()}
    outgoing = {cls.__name__: cls for cls in target.get_all_nodes()
                if belongs_to_suite(getattr(cls, "__module__", ""), info.module)}

    replaced, added = [], []
    for cls_name, cls in incoming.items():
        previous = outgoing.get(cls_name)
        if previous is None:
            target.register(cls)
            added.append(cls_name)
        else:
            target.replace(previous, cls)
            replaced.append(cls_name)

    removed = sorted(set(outgoing) - set(incoming))
    for cls_name in removed:
        # A class the suite no longer declares must leave the menu, but
        # instances of it stay on the canvas: they become unresolvable
        # on the next save/load, which is exactly the ghost path.
        target.unregister(cls_name)

    log.info("Reloaded suite '%s': %d replaced, %d added, %d removed",
             name, len(replaced), len(added), len(removed))
    return SuiteReport(
        name=name, ok=True, committed=True, _reload=True,
        classes=tuple(sorted(incoming)),
        replaced=tuple(sorted(replaced)),
        added=tuple(sorted(added)),
        removed=tuple(removed),
    )
