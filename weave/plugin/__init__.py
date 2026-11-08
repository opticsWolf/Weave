# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Plugin sets from ``weave-plugin.toml`` (manifest P2).

A plugin set is a directory with a ``weave-plugin.toml`` at its root; Silk
and Veil are each one. :class:`PluginHost` loads the sets it finds in six
steps, run by ``weave_rs.PluginHost`` (the Rust host, ``weave-plugin``):

1. resolve -- manifests read, Weave ranges and requirements checked,
   sets ordered;
2. verify -- contract revisions, providers, artefact digests, and after
   step 4 the declaration lint (``weave-lint`` tier 1 and the set's state
   manifest): an error refuses the set, a warning loads it with a badge;
3. grant -- capabilities new since the project's last answer are asked
   (``ask``), and the answer is kept in ``<project>/.weave/grants.json``;
4. instantiate -- each component starts: a ``python`` component is
   imported here (:class:`PythonProvider`), a ``native`` one is looked up
   among the kernel crates compiled into ``weave_rs`` or opened as a native
   library, and ``wasm`` and ``process`` components start in ``weave_rs``
   (a WASM component sandboxed by its set's grants);
5. register -- the kinds are claimed in the set's namespace (a kind
   another set owns refuses the set) and reach ``NODE_REGISTRY``;
6. reconcile -- ghost nodes of the new kinds in open documents are bound
   (``on_reconcile``).

A ``process`` component whose artefact is a ``.py`` file is a Python
node file run in a worker process (P5, :mod:`weave.sdk.worker`); its
reload restarts the worker on the file as it is then.

A kind from a WASM, library or process component gets a node class
(:mod:`weave.plugin.component_kinds`): a ``NodeDef`` from its declaration
whose compute runs the plugin kernel, so a canvas places it like any node.

WASM, library and process components reload in place (P4,
:meth:`PluginHost.reload`): the new build is staged and linted, and every
node of its kinds in an attached document or canvas gets the new kernel,
its saved state migrated; a failure keeps the running build.

A set that fails at any step is refused whole: its classes never reach
the registry, its modules are forgotten, and no document changes.

Python components import as ``weave.plugins.<package>`` -- the name the
suite loader and every saved graph already use -- into a scratch registry
first, so a set that imports and then fails a later step leaves nothing
behind.
"""
from __future__ import annotations

import importlib
import json
import os
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable, Dict, Iterable, List, Optional, Sequence

from weave.logger import get_logger

log = get_logger(__name__)

__all__ = ["PluginHost", "PluginWatcher", "PythonProvider", "LoadReport", "default_roots", "first_party_roots",
           "remembered_roots", "remember_root", "forget_root",
           "host_kinds",
           "grant_all", "grant_none", "reconcile_targets", "MANIFEST"]

MANIFEST = "weave-plugin.toml"

Asker = Callable[[Dict[str, Any], List[str]], bool]


def grant_all(_set: Dict[str, Any], _lines: List[str]) -> bool:
    """An asker that says yes (tests, a CLI run with ``--yes``)."""
    return True


def grant_none(_set: Dict[str, Any], _lines: List[str]) -> bool:
    """An asker that says no: only what the project granted before loads."""
    return False


def default_roots() -> List[Path]:
    """Where sets are looked for: ``$WEAVE_PLUGIN_PATH`` (``os.pathsep``
    separated), the user plugin directory, the folders Weave remembers
    (:func:`remember_root`), and Weave's own ``weave/plugins``."""
    roots: List[Path] = []
    for part in os.environ.get("WEAVE_PLUGIN_PATH", "").split(os.pathsep):
        if part:
            roots.append(Path(part))
    try:
        from weave.engine.suite_loader import user_plugin_dir
        roots.append(user_plugin_dir())
    except Exception:  # noqa: BLE001 - discovery must not raise
        pass
    for root in remembered_roots():
        if root not in roots:
            roots.append(root)
    import weave.plugins
    roots.extend(Path(p) for p in list(weave.plugins.__path__)[:1])
    return roots


_REMEMBERED_KEY = "plugins/remembered_roots"


def _stored_roots() -> List[str]:
    try:
        from weave.app_settings import app_settings
        value = app_settings().value(_REMEMBERED_KEY, [])
    except Exception:  # noqa: BLE001 - discovery must not raise
        return []
    if isinstance(value, str):  # QSettings hands back a one-item list as a str
        value = [value]
    return [str(v) for v in (value or ()) if v]


def _store_roots(paths: List[str]) -> None:
    from weave.app_settings import app_settings
    settings = app_settings()
    settings.setValue(_REMEMBERED_KEY, paths)
    settings.sync()


def remembered_roots() -> List[Path]:
    """Plugin folders Weave was asked to remember (a ToolBox promoting its
    node-dev kinds somewhere other than the user plugin directory). The
    ones that still exist; a folder that went away is skipped, not
    forgotten, so a drive that is not mounted today comes back tomorrow."""
    return [Path(p) for p in _stored_roots() if Path(p).is_dir()]


def remember_root(path: os.PathLike) -> bool:
    """Load the sets under *path* with every session from now on. False
    when it was already remembered or is the user plugin directory."""
    resolved = str(Path(path).expanduser().resolve())
    try:
        from weave.engine.suite_loader import user_plugin_dir
        if Path(resolved) == Path(user_plugin_dir()).expanduser().resolve():
            return False
    except Exception:  # noqa: BLE001
        pass
    stored = _stored_roots()
    if resolved in stored:
        return False
    _store_roots(stored + [resolved])
    return True


def forget_root(path: os.PathLike) -> bool:
    """Stop loading *path* at startup. False when it was not remembered."""
    resolved = str(Path(path).expanduser().resolve())
    stored = _stored_roots()
    if resolved not in stored:
        return False
    _store_roots([p for p in stored if p != resolved])
    return True


def first_party_roots() -> List[Path]:
    """Folders whose sets may name the publisher ``weave`` (D1): Weave's
    own ``weave/plugins`` and ``$WEAVE_FIRST_PARTY_ROOTS`` (``os.pathsep``
    separated; the Silk and Veil checkouts). Until sets are signed, where a
    set lives is what makes it first-party; a set elsewhere that names
    ``weave`` is refused (``WL323``)."""
    import weave.plugins
    roots = [Path(p) for p in list(weave.plugins.__path__)[:1]]
    for part in os.environ.get("WEAVE_FIRST_PARTY_ROOTS", "").split(os.pathsep):
        if part:
            roots.append(Path(part))
    return roots


def host_kinds() -> List[str]:
    """The kinds Weave itself provides (namespace ``weave``): the classes
    ``weave.*`` registered outside ``weave.plugins``, and the native catalog."""
    from weave.registry import NODE_REGISTRY
    out = {cls.__name__ for cls in NODE_REGISTRY.get_all_nodes()
           if cls.__module__.startswith("weave.") and not cls.__module__.startswith("weave.plugins.")}
    try:
        import weave_rs
        out |= {d["kind"] for d in json.loads(weave_rs.native_declarations())}
        # A plugin's compiled-in kernels are its set's, not the host's.
        for classes in getattr(weave_rs, "native_crates_classes", dict)().values():
            out -= set(classes)
    except ImportError:
        pass
    return sorted(out)


def _engine_of(target: Any) -> Any:
    """The ``weave_rs.Engine`` behind a document or canvas, if it has one."""
    try:
        import weave_rs
    except ImportError:
        return None
    for owner in (target, getattr(target, "canvas_engine", None)):
        engine = getattr(owner, "engine", None) if owner is not None else None
        if isinstance(engine, weave_rs.Engine):
            return engine
    return None


def _package_dir(set_dir: Path, module: str) -> Path:
    top = module.split(".")[0]
    return set_dir if set_dir.name == top else set_dir / top


@dataclass
class _Held:
    """What a started Python component holds until register or discard."""
    module: str
    classes: List[type]
    modules_before: frozenset
    added_path: Optional[str]
    preloaded: bool
    registered: bool = False


class PythonProvider:
    """Starts ``python`` components: imports the package into a scratch
    registry, declares its classes, and on register hands them to the
    real one.

    *on_reconcile(set_id, kinds) -> int* binds open documents' ghost nodes
    of the new kinds (step 6); without it nothing is rebound.
    """

    def __init__(self, registry=None, on_reconcile: Optional[Callable[[str, List[str]], int]] = None):
        from weave.registry import NODE_REGISTRY
        self.registry = registry if registry is not None else NODE_REGISTRY
        self.on_reconcile = on_reconcile
        self._held: Dict[str, _Held] = {}
        #: Open documents and canvases whose ghosts step 6 binds.
        self.attached: List[Any] = []

    # -- the four calls weave_rs.PluginHost makes ------------------------

    def instantiate(self, set_: Dict[str, Any], component: Dict[str, Any]) -> str:
        from weave._discovery import import_node_tree
        from weave.node.port_registry import PortRegistry
        from weave.registry import NodeRegistry, using_registry
        from weave.spec.declaration import declare_class
        import weave.plugins

        set_dir = Path(set_["dir"])
        pkg = _package_dir(set_dir, component["module"])
        if not (pkg / "__init__.py").is_file():
            raise ImportError(f"no package {component['module']!r} at {pkg}")
        name = f"weave.plugins.{pkg.name}"
        before = frozenset(sys.modules)
        types_before = set(PortRegistry._by_name)
        added = None
        if name in sys.modules:
            # Imported before the host ran (an app that imports its suites):
            # its classes are registered already.
            classes = [c for c in self.registry.get_all_nodes() if _belongs(c.__module__, name)]
            held = _Held(name, classes, before, None, preloaded=True, registered=True)
        else:
            parent = str(pkg.parent)
            if parent not in weave.plugins.__path__:
                weave.plugins.__path__.append(parent)
                added = parent
            scratch = NodeRegistry()
            importlib.invalidate_caches()
            try:
                with using_registry(scratch):
                    importlib.import_module(name)
                    raised = import_node_tree(name)
            except BaseException as exc:  # noqa: BLE001 - plugin isolation boundary
                self._forget(name, before, added)
                raise ImportError(f"{name}: {exc!r}") from exc
            if raised:
                self._forget(name, before, added)
                first = next(iter(raised.items()))
                raise ImportError(f"{len(raised)} module(s) did not import; {first[0]}: {first[1]!r}")
            # A set's import can pull in Weave's own modules on the way
            # (Silk imports weave.library): their classes are Weave's, not
            # the set's, and go to the real registry as their import would.
            own, others = [], []
            for cls in scratch.get_all_nodes():
                (own if _belongs(cls.__module__, name) else others).append(cls)
            for cls in others:
                if self.registry.get_node_class(cls.__name__) is None:
                    self.registry.register(cls)
            held = _Held(name, own, before, added, preloaded=False)
        if any(_needs_probe(c) for c in held.classes):
            _ensure_qapp()
        decls = []
        for cls in sorted(held.classes, key=lambda c: c.__name__):
            try:
                decl = dict(declare_class(cls))
            except Exception as exc:  # noqa: BLE001 - reported as the step's failure
                if not held.preloaded:
                    self._forget(name, before, added)
                raise RuntimeError(f"{cls.__name__} does not declare itself: {exc!r}") from exc
            decl["provider"] = "python"
            decls.append(decl)
        self._held[component["id"]] = held
        types = sorted(set(PortRegistry._by_name) - types_before)
        return json.dumps({"declarations": decls, "types": types}, default=str)

    def register(self, set_: Dict[str, Any], component: Dict[str, Any], kinds: List[str]) -> None:
        held = self._held[component["id"]]
        if held.registered:
            return
        for cls in held.classes:
            self.registry.register(cls)
        held.registered = True

    def discard(self, set_: Dict[str, Any], component: Dict[str, Any]) -> None:
        held = self._held.pop(component["id"], None)
        if held is None or held.preloaded:
            return
        if held.registered:
            for cls in held.classes:
                if self.registry.get_node_class(cls.__name__) is cls:
                    self.registry.unregister(cls)
        self._forget(held.module, held.modules_before, held.added_path)

    def reconcile(self, set_: Dict[str, Any], kinds: List[str]) -> int:
        bound = reconcile_targets(self.attached, kinds, self.registry)
        if self.on_reconcile is not None:
            bound += int(self.on_reconcile(set_["id"], list(kinds)) or 0)
        return bound

    # -- helpers ---------------------------------------------------------

    @staticmethod
    def _forget(name: str, before: frozenset, added_path: Optional[str]) -> None:
        import weave.plugins
        for mod in sorted(set(sys.modules) - before, reverse=True):
            if _belongs(mod, name):
                sys.modules.pop(mod, None)
        if added_path is not None and added_path in weave.plugins.__path__:
            weave.plugins.__path__.remove(added_path)

    def classes(self, component_id: str) -> List[type]:
        held = self._held.get(component_id)
        return list(held.classes) if held else []


def _definition_of(cls: Any) -> Any:
    """The ``NodeDef`` behind a registered class (itself when it is one)."""
    defn = getattr(cls, "node_definition", None)
    if defn is not None:
        return defn
    from weave.spec.definition import NodeDef
    return cls if isinstance(cls, type) and issubclass(cls, NodeDef) else None


def reconcile_targets(targets: Iterable[Any], kinds: Iterable[str], registry=None) -> int:
    """Step 6 for open documents and canvases: bind their ghosts of *kinds*.

    * a ``RustDocument`` (a headless Weave) registers the kinds'
      definitions and binds its placeholders in place
      (``Document::reconcile``);
    * a canvas rebuilds its ghosts through the serializer
      (``weave.canvas.rehydrate``), as a hot load does.

    Returns how many nodes were bound. A target that fails is logged and
    keeps its ghosts: they still save back as they came.
    """
    if registry is None:
        from weave.registry import NODE_REGISTRY
        registry = NODE_REGISTRY
    kinds = list(kinds)
    definitions = [d for d in (_definition_of(registry.get_node_class(k)) for k in kinds) if d is not None]
    bound = 0
    for target in targets:
        try:
            if hasattr(target, "reconcile") and hasattr(target, "placeholders"):
                bound += len(target.reconcile(definitions)["bound"])
            else:
                from weave.canvas.rehydrate import rehydrate_placeholders
                bound += rehydrate_placeholders(target, registry).count
        except Exception:  # noqa: BLE001 - a target's failure keeps its ghosts
            log.exception("plugins: reconciling %r failed; its ghosts stay", target)
    return bound


def _needs_probe(cls: type) -> bool:
    """A hand-written node class: its declaration is read from an instance."""
    if getattr(cls, "node_definition", None) is not None:
        return False
    from weave.spec.definition import NodeDef
    return not (isinstance(cls, type) and issubclass(cls, NodeDef))


def _ensure_qapp() -> None:
    """Probing a hand-written node builds its widgets, which needs a
    ``QApplication``; a headless host gets an offscreen one."""
    from PySide6.QtWidgets import QApplication
    if QApplication.instance() is None:
        os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
        _ensure_qapp.app = QApplication([])  # type: ignore[attr-defined]


def _belongs(module: str, prefix: str) -> bool:
    return module == prefix or module.startswith(prefix + ".")


@dataclass
class LoadReport:
    """What one :meth:`PluginHost.load` did (``weave_rs`` writes it)."""
    data: Dict[str, Any] = field(default_factory=dict)

    @property
    def loaded(self) -> List[str]:
        return list(self.data.get("loaded", []))

    @property
    def refused(self) -> List[str]:
        return list(self.data.get("refused", []))

    @property
    def sets(self) -> List[Dict[str, Any]]:
        return list(self.data.get("sets", []))

    def get(self, set_id: str) -> Optional[Dict[str, Any]]:
        """The line of *set_id*: its full id (``publisher/id``), or a short
        id only one line has."""
        exact = next((s for s in self.sets if s["id"] == set_id), None)
        if exact is not None or "/" in set_id:
            return exact
        short = [s for s in self.sets if s["id"].split("/")[-1] == set_id]
        return short[0] if len(short) == 1 else None

    def findings(self, severity: Optional[str] = None) -> List[Dict[str, Any]]:
        out = [f for s in self.sets for f in s["findings"]]
        return [f for f in out if severity is None or f["severity"] == severity]

    def summary_lines(self) -> List[str]:
        lines = []
        for s in self.sets:
            version = f" {s['version']}" if s.get("version") else ""
            lines.append(f"{s['id']}{version}: {s['outcome']} ({len(s['kinds'])} kinds)")
            for f in s["findings"]:
                lines.append(f"  {f['severity']} {f['rule']} {f['location']}: {f['message']}")
        if self.data.get("grants_error"):
            lines.append(f"grants not saved: {self.data['grants_error']}")
        return lines

    def to_json(self, indent: Optional[int] = 2) -> str:
        return json.dumps(self.data, indent=indent)


class PluginHost:
    """Loads plugin sets from their manifests.

    *project* is the folder whose ``.weave/grants.json`` keeps the
    capability answers (``None``: in memory, asked every run). *ask* is
    called with the set (its manifest, plus ``asked``: what is new) and
    lines describing it, and returns whether to grant; the default grants
    nothing new. *providers* are the providers this Weave runs (default:
    every one this ``weave_rs`` starts). The project is also what a WASM
    component granted ``fs = ["$PROJECT"]`` sees, as ``/project``.
    """

    def __init__(self, *, project: Optional[os.PathLike] = None, ask: Optional[Asker] = None,
                 providers: Optional[Sequence[str]] = None, registry=None,
                 on_reconcile: Optional[Callable[[str, List[str]], int]] = None,
                 drafts: Optional[bool] = None, lint_types: bool = True,
                 first_party: Optional[Iterable[os.PathLike]] = None):
        import weave_rs
        from weave.__about__ import __version__
        from weave.spec.declaration import known_port_types

        self.project = Path(project) if project is not None else None
        grants = str(self.project / ".weave" / "grants.json") if self.project is not None else None
        self.ask: Asker = ask or grant_none
        self.provider = PythonProvider(registry, on_reconcile)
        if providers is None:
            providers = getattr(weave_rs, "plugin_providers", lambda: ["python", "native"])()
        extra = {"project": str(self.project)} if self.project is not None and hasattr(weave_rs, "plugin_providers") else {}
        #: Where sets may name the publisher ``weave`` (:func:`first_party_roots`).
        self.first_party = [Path(r) for r in (first_party_roots() if first_party is None else first_party)]
        if hasattr(weave_rs.PluginHost, "resolve_set"):
            extra["first_party"] = [str(r) for r in self.first_party]
        self._host = weave_rs.PluginHost(
            __version__, list(providers), grants, drafts,
            known_port_types() if lint_types else None, host_kinds(), **extra)
        # Python workers (a process component that is a .py file, P5) run
        # on this interpreter and import this Weave.
        if hasattr(weave_rs, "set_process_python"):
            weave_rs.set_process_python(sys.executable, [p for p in sys.path if p])

    def load(self, roots: Optional[Iterable[os.PathLike]] = None) -> LoadReport:
        """Load every set under *roots* (default :func:`default_roots`) that
        is not loaded yet."""
        roots = [str(r) for r in (default_roots() if roots is None else roots)]
        report = LoadReport(self._host.load(roots, self.provider, self.ask))
        for line in report.summary_lines():
            log.info("plugins: %s", line)
        if report.loaded:
            self._register_component_kinds(report.loaded)
        return report

    def _component_kinds(self, set_ids: Iterable[str]) -> List[str]:
        """The kinds the WASM, library and process components of *set_ids* provide."""
        wanted = set(set_ids)
        out: List[str] = []
        for s in self.state().get("sets", []):
            if s["id"] not in wanted:
                continue
            for c in s.get("components", []):
                if c.get("provider") != "python":
                    out.extend(k.split(":")[-1] for k in c.get("kinds", []))
        return out

    def _register_component_kinds(self, set_ids: Iterable[str]) -> None:
        """Give component kinds classes (``weave.plugin.component_kinds``),
        so a canvas can place them, and bind a canvas's ghosts of them."""
        import weakref
        from weave.plugin.component_kinds import register_component_kinds, release_component_kinds
        if not hasattr(self, "_kinds_finalizer"):
            # The classes this host holds go with it.
            self._kinds_finalizer = weakref.finalize(self, release_component_kinds, id(self), None,
                                                     self.provider.registry)
        kinds = register_component_kinds(self._component_kinds(set_ids), self.provider.registry, owner=id(self))
        if kinds:
            canvases = [t for t in self.provider.attached if not hasattr(t, "placeholders")]
            if canvases:
                reconcile_targets(canvases, kinds, self.provider.registry)

    def unload(self, set_id: str) -> List[str]:
        """Forget the loaded set *set_id* (``plugins.unload``): its kinds
        leave the namespace, the palette and ``weave_rs``, so no new node of
        them is made. Open nodes keep the build they run; when a set that
        provides their kind loads (*set_id* again, rebuilt or grown, or the
        set a kind was promoted to) they move to its build in place, state
        carried over. A document saved meanwhile reopens them as ghosts.
        Returns the kinds released (bare names).

        A ``python`` component's classes stay where its provider put them;
        only WASM, library and process components stop serving."""
        from weave.plugin.component_kinds import release_component_kinds
        set_id = self.resolve_set(set_id) or set_id
        kinds = self._component_kinds([set_id])
        release_component_kinds(id(self), kinds, self.provider.registry)
        released = list(self._host.unload(set_id)) if hasattr(self._host, "unload") else kinds
        return sorted({k.split(":")[-1] for k in released})

    def open_nodes(self, kinds: Iterable[str]) -> int:
        """How many open nodes of *kinds* the attached documents and canvases hold."""
        if not hasattr(self._host, "open_nodes"):
            return 0
        return int(self._host.open_nodes([k.split(":")[-1] for k in kinds]))

    def resolve_set(self, set_id: str) -> Optional[str]:
        """The full id (``publisher/id``) of the loaded set *set_id* names:
        a full id, or a short one that names one loaded set (``weave/<id>``
        first). ``None`` when it names none; ``ValueError`` (``WL325``) when
        it names several."""
        if not hasattr(self._host, "resolve_set"):
            return set_id if set_id in self.loaded else None
        try:
            return self._host.resolve_set(set_id)
        except ValueError as exc:
            if "WL325" in str(exc):
                raise
            return None

    def plan(self, roots: Optional[Iterable[os.PathLike]] = None) -> Dict[str, Any]:
        """What would load, in what order, without starting anything."""
        roots = [str(r) for r in (default_roots() if roots is None else roots)]
        return self._host.plan(roots)

    def state(self) -> Dict[str, Any]:
        return self._host.state()

    @property
    def loaded(self) -> List[str]:
        return self._host.loaded

    def owner(self, kind: str) -> Optional[str]:
        """The set that owns *kind* (``Kind`` or ``set:Kind``); ``weave``
        for Weave's own."""
        return self._host.owner(kind)

    def qualified(self, kind: str) -> Optional[str]:
        return self._host.qualified(kind)

    def attach(self, target: Any) -> Any:
        """Have loads bind *target*'s ghosts (step 6), and reloads swap its
        nodes: an open ``RustDocument`` or canvas. Returns *target*."""
        if target not in self.provider.attached:
            self.provider.attached.append(target)
            engine = _engine_of(target)
            if engine is not None and hasattr(self._host, "attach_engine"):
                self._host.attach_engine(engine)
        return target

    def detach(self, target: Any) -> None:
        if target in self.provider.attached:
            self.provider.attached.remove(target)

    def reload(self, set_id: str, component: str) -> Dict[str, Any]:
        """Reload *component* of *set_id* from its artefact as it is now
        (P4): ``{"outcome": "loaded" | "refused", "kinds", "added",
        "swapped", "findings", "millis"}``. A refused reload leaves the
        running build and every node as they were. Not an undo step."""
        report = self._host.reload(set_id, component)
        for f in report["findings"]:
            log.info("plugins: reload %s %s: %s %s %s", set_id, component, f["severity"], f["rule"], f["message"])
        return report

    def changed(self) -> List[tuple]:
        """``[(set, component)]`` whose artefact changed on disk since it
        started: what :meth:`reload_changed` reloads."""
        return [tuple(c) for c in self._host.changed()] if hasattr(self._host, "changed") else []

    def reload_changed(self) -> List[Dict[str, Any]]:
        """Reload every component whose artefact changed (a watcher calls
        this on a timer; a file still being written is looked at again next
        time)."""
        return [self.reload(s, c) for s, c in self.changed()]

    def revoke(self, set_id: str) -> None:
        """Forget every capability granted to *set_id*, and its pinned
        builds; it is asked again."""
        self._host.revoke(set_id)

    def pin(self, set_id: str, component: str, sha256: str) -> Dict[str, Any]:
        """Keep a person's "always approve this build" (D3) for the loaded
        set *set_id*'s WASM *component*: its artefact on disk must have the
        SHA-256 *sha256*, and the pin, kept in the project's grants, is void
        for any other digest. ``ValueError`` for native or Python code, which
        runs with Weave's authority and is asked about every time. The pin
        grants no capability; the asker that asked the person honours it.
        Returns ``{set, component, sha256, at, new}``."""
        return dict(self._host.pin(set_id, component, sha256))

    def unpin(self, set_id: str, component: Optional[str] = None, sha256: Optional[str] = None) -> int:
        """Take back *set_id*'s pinned builds (of *component*, of the build
        *sha256*, or all). How many went."""
        return int(self._host.unpin(set_id, component, sha256))

    def pins(self, set_id: Optional[str] = None) -> List[Dict[str, Any]]:
        """The pinned builds, of *set_id* or of all: ``[{set, component,
        sha256, at}]``."""
        return [dict(p) for p in self._host.pins(set_id)]

    def pinned(self, set_id: str, component: str, sha256: str) -> bool:
        """Whether the build *sha256* of *set_id*'s *component* is pinned."""
        return any(p["component"] == component and p["sha256"] == sha256 for p in self.pins(set_id))


class PluginWatcher:
    """Reloads the components whose artefact changed on disk (P9).

    Call :meth:`tick` regularly on the thread that owns the open documents
    (a canvas's timer, a headless server's loop); every *interval* seconds
    it calls :meth:`PluginHost.reload_changed`. *on_reload(reports)* hears
    of each reload that ran, refused ones included (a build still being
    written is looked at again next time).
    """

    def __init__(self, host: PluginHost, interval: float = 1.0,
                 on_reload: Optional[Callable[[List[Dict[str, Any]]], None]] = None,
                 clock: Callable[[], float] = None) -> None:
        import time
        self.host = host
        self.interval = float(interval)
        self.on_reload = on_reload
        self._clock = clock or time.monotonic
        self._last = self._clock()
        #: Every report so far, oldest first.
        self.reports: List[Dict[str, Any]] = []

    def tick(self) -> List[Dict[str, Any]]:
        now = self._clock()
        if now - self._last < self.interval:
            return []
        self._last = now
        reports = self.host.reload_changed()
        if reports:
            self.reports.extend(reports)
            for r in reports:
                log.info("plugins: reloaded %s %s: %s", r.get("set"), r.get("component"), r.get("outcome"))
            if self.on_reload is not None:
                self.on_reload(reports)
        return reports
