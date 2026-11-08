# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Node version resolution — the compatibility ladder, with no Qt.

One function, ``resolve_node``, answers the only question a loader ever
asks about a saved node record: *can this class restore this state, and
if not, what is the honest fallback?*  Its five outcomes (§3.2 of
``docs/HOT_RELOAD_PLAN.md``) are exhaustive and every one of them yields
a real graph item, so **a load never silently drops a node or an edge**.

Three callers share it: the canvas serializer on load, hot reload for
each live instance (Phase 3), and the ghost-rehydration pass (Phase 2).
Keeping it free of Qt and of the canvas is what makes all three testable
headlessly.

Usage::

    from weave.engine.migration import resolve_node, build_supersedes_index

    index = build_supersedes_index(registry_map)
    res = resolve_node("MyNode", 3, 2, state, registry_map,
                       supersedes_index=index)
    if res.outcome is Outcome.MISSING:
        ...            # GhostNode
    node = res.target_cls()
    node.restore_state(res.state)
"""

from __future__ import annotations

from dataclasses import dataclass, field
from enum import Enum
from typing import Any, Callable, Dict, List, Mapping, Optional, Sequence, Tuple

from weave.logger import get_logger

log = get_logger(__name__)

__all__ = [
    "DEFAULT_NODE_VERSION",
    "DEFAULT_STATE_API",
    "Outcome",
    "Resolution",
    "LoadReport",
    "build_supersedes_index",
    "rename_saved_ports",
    "resolve_node",
    "suggest_degraded_state",
]

#: Values assumed for a node class (or a saved record) that declares
#: nothing.  Every pre-versioning file and every un-annotated node class
#: reads as version 1 / state_api 1, which is what makes the whole
#: feature additive: an old file loads EXACT against an old class.
DEFAULT_NODE_VERSION = 1
DEFAULT_STATE_API = 1


class Outcome(str, Enum):
    """How a saved node record resolved against the running code.

    Ordered by decreasing fidelity.  ``str`` mixin so an outcome can go
    straight into a JSON report without a converter.
    """

    EXACT = "exact"            # class found, state_api equal, version equal
    COMPATIBLE = "compatible"  # state_api equal, version differs
    MIGRATED = "migrated"      # state_api differs, migrate_state supplied state
    DEGRADED = "degraded"      # state_api differs, migration impossible
    MISSING = "missing"        # class unknown — GhostNode territory

    @property
    def is_clean(self) -> bool:
        """True when the node restored with no loss and no user decision."""
        return self in (Outcome.EXACT, Outcome.COMPATIBLE)


@dataclass(frozen=True)
class Resolution:
    """The verdict for one saved node record.

    Attributes:
        outcome:         Which rung of the ladder (§3.2).
        target_cls:      Class to instantiate, or ``None`` for MISSING.
        state:           State to hand to ``restore_state`` — migrated
                         where migration happened, otherwise the original.
        original_state:  The saved state, verbatim and never rewritten, so
                         DEGRADED and MISSING nodes can re-save losslessly.
        note:            One human-readable sentence for the load summary.
        cls_name:        Class name as recorded in the file.
        suite:           Module path recorded in the file, if any — what
                         turns "class unknown" into "install X".
        from_version:    ``node_version`` recorded in the file.
        from_state_api:  ``node_state_api`` recorded in the file.
    """

    outcome: Outcome
    target_cls: Optional[type]
    state: Dict[str, Any]
    original_state: Dict[str, Any]
    note: str
    cls_name: str
    suite: Optional[str] = None
    from_version: int = DEFAULT_NODE_VERSION
    from_state_api: int = DEFAULT_STATE_API

    @property
    def renamed_from(self) -> Optional[str]:
        """The old class name, when this resolved through ``node_supersedes``."""
        if self.target_cls is None:
            return None
        return self.cls_name if self.target_cls.__name__ != self.cls_name else None


@dataclass
class LoadReport:
    """Everything a load wants to tell the user, in *one* summary.

    A per-node log line is invisible in a 200-node graph; a report that
    counts outcomes and names only the ones needing attention is not.
    """

    resolutions: List[Resolution] = field(default_factory=list)
    dropped_connections: List[str] = field(default_factory=list)
    #: Node groups that could not be restored as saved: dropped (their
    #: members stay, ungrouped) or restored without missing members.
    group_notes: List[str] = field(default_factory=list)
    #: What the engine document made of a ``weave-document-1`` session
    #: (``weave.canvas.document_session``): its nodes, placeholders and
    #: wires it could not make. ``None`` for any other load.
    document: Optional[Dict[str, Any]] = None

    def add(self, res: Resolution) -> None:
        self.resolutions.append(res)

    @property
    def counts(self) -> Dict[str, int]:
        out: Dict[str, int] = {}
        for r in self.resolutions:
            out[r.outcome.value] = out.get(r.outcome.value, 0) + 1
        return out

    @property
    def needs_attention(self) -> List[Resolution]:
        """MIGRATED, DEGRADED and MISSING — the ones a user must see."""
        return [r for r in self.resolutions if not r.outcome.is_clean]

    @property
    def is_clean(self) -> bool:
        return (not self.needs_attention and not self.dropped_connections
                and not self.group_notes)

    def summary_lines(self) -> List[str]:
        """Report lines, most severe first.  Empty when nothing happened."""
        if self.is_clean:
            return []
        lines: List[str] = []
        for outcome in (Outcome.MISSING, Outcome.DEGRADED, Outcome.MIGRATED):
            group = [r for r in self.resolutions if r.outcome is outcome]
            if not group:
                continue
            lines.append(f"{outcome.value.upper()} ({len(group)}):")
            lines.extend(f"  • {r.note}" for r in group)
        if self.dropped_connections:
            lines.append(f"CONNECTIONS DROPPED ({len(self.dropped_connections)}):")
            lines.extend(f"  • {c}" for c in self.dropped_connections)
        if self.group_notes:
            lines.append(f"GROUPS ({len(self.group_notes)}):")
            lines.extend(f"  • {g}" for g in self.group_notes)
        return lines

    def to_dict(self) -> Dict[str, Any]:
        """JSON-serialisable form, for the Phase 6 programmatic surface."""
        return {
            "counts": self.counts,
            "clean": self.is_clean,
            "attention": [
                {
                    "outcome": r.outcome.value,
                    "class": r.cls_name,
                    "suite": r.suite,
                    "note": r.note,
                }
                for r in self.needs_attention
            ],
            "dropped_connections": list(self.dropped_connections),
            "group_notes": list(self.group_notes),
        }


# ---------------------------------------------------------------------------
# Registry access
# ---------------------------------------------------------------------------

def _lookup(registry: Any, cls_name: str) -> Optional[type]:
    """Fetch a class by name from a mapping or a ``NodeRegistry``.

    Accepting both keeps ``resolve_node`` usable from the serializer
    (which holds a plain ``{name: cls}`` map) and from headless tests
    without either growing a dependency on the other.
    """
    if registry is None or not cls_name:
        return None
    if isinstance(registry, Mapping):
        return registry.get(cls_name)
    getter = getattr(registry, "get_node_class", None)
    if callable(getter):
        return getter(cls_name)
    getter = getattr(registry, "get", None)
    if callable(getter):
        return getter(cls_name)
    return None


def _iter_classes(registry: Any) -> Sequence[type]:
    if registry is None:
        return ()
    if isinstance(registry, Mapping):
        return list(registry.values())
    getter = getattr(registry, "get_all_nodes", None)
    if callable(getter):
        return list(getter())
    return ()


def build_supersedes_index(registry: Any) -> Dict[str, type]:
    """Map every superseded (old) class name to the class that adopts it.

    A real ``NodeRegistry`` maintains this incrementally in
    ``register`` (§3.4), so ask it rather than rescanning every class;
    the scan below stays as the headless path, for the plain mappings the
    tests and the subprocess validator pass in.
    """
    maintained = getattr(registry, "get_supersedes_index", None)
    if callable(maintained):
        try:
            return maintained()
        except Exception:  # noqa: BLE001 — fall back to the scan
            log.exception("Registry supersedes index unavailable; rescanning")

    index: Dict[str, type] = {}
    for cls in _iter_classes(registry):
        for old in getattr(cls, "node_supersedes", ()) or ():
            previous = index.get(old)
            if previous is not None and previous is not cls:
                log.warning(
                    "Two classes claim to supersede '%s': %s and %s. Keeping %s.",
                    old, previous.__name__, cls.__name__, previous.__name__,
                )
                continue
            index[old] = cls
    return index


# ---------------------------------------------------------------------------
# Renamed ports
# ---------------------------------------------------------------------------

def rename_saved_ports(
    ports: Optional[Sequence[Any]],
    renames: Mapping[str, str],
) -> List[Any]:
    """A saved port list with *renames* applied, for ``migrate_state``.

    A restored node rebuilds its ports from the saved list, so a port the
    class renamed or merged comes back under its old name unless the list
    is rewritten.  Each renamed entry takes its successor's name; when
    several old ports merge into one, the first keeps its place and the
    rest are dropped.  The wires are the loader's half: it resolves them
    through the class's ``node_renamed_ports``.
    """
    out: List[Any] = []
    seen: set = set()
    for port in ports or ():
        if isinstance(port, Mapping):
            name = renames.get(port.get("name"), port.get("name"))
            if name in seen:
                continue
            seen.add(name)
            port = {**port, "name": name}
        out.append(port)
    return out


# ---------------------------------------------------------------------------
# Degraded placement
# ---------------------------------------------------------------------------

def _default_can_cast(source: str, target: str) -> bool:
    """Datatype castability via ``PortRegistry``, if Qt is importable.

    ``PortRegistry`` pulls in QtGui, so the import is deliberately lazy
    and failure-tolerant: headless callers get the conservative answer
    (identity only) rather than an ImportError.
    """
    if source == target:
        return True
    try:
        from weave.node.port_registry import PortRegistry
    except Exception:
        return False
    try:
        ok, _ = PortRegistry.get_converter(
            PortRegistry.get(source), PortRegistry.get(target)
        )
        return bool(ok)
    except Exception:
        return False


def suggest_degraded_state(
    state: Mapping[str, Any],
    can_cast: Optional[Callable[[str, str], bool]] = None,
) -> str:
    """``"PASSTHROUGH"`` or ``"DISABLED"`` for a node that cannot restore.

    Passthrough is only honest when the saved port list makes it
    plausible — at least one input whose datatype can reach at least one
    output.  On an unrelated-typed node, passthrough would inject garbage
    downstream, so DISABLED is the correct answer, not the timid one.
    """
    cast = can_cast or _default_can_cast
    inputs = [p for p in state.get("inputs", []) if isinstance(p, Mapping)]
    outputs = [p for p in state.get("outputs", []) if isinstance(p, Mapping)]
    if not inputs or not outputs:
        return "DISABLED"
    for i in inputs:
        for o in outputs:
            try:
                if cast(str(i.get("datatype", "")), str(o.get("datatype", ""))):
                    return "PASSTHROUGH"
            except Exception:
                continue
    return "DISABLED"


# ---------------------------------------------------------------------------
# The ladder
# ---------------------------------------------------------------------------

def _class_versions(cls: type) -> Tuple[int, int]:
    try:
        version = int(getattr(cls, "node_version", DEFAULT_NODE_VERSION))
    except (TypeError, ValueError):
        version = DEFAULT_NODE_VERSION
    try:
        state_api = int(getattr(cls, "node_state_api", DEFAULT_STATE_API))
    except (TypeError, ValueError):
        state_api = DEFAULT_STATE_API
    return version, state_api


def resolve_node(
    cls_name: str,
    version: Optional[int],
    state_api: Optional[int],
    state: Optional[Dict[str, Any]],
    registry: Any,
    *,
    supersedes_index: Optional[Mapping[str, type]] = None,
    suite: Optional[str] = None,
) -> Resolution:
    """Resolve one saved node record against the running code.

    Pure: no Qt, no canvas, no side effects beyond calling the class's own
    ``migrate_state``.  Never raises on account of the file's contents —
    a malformed record resolves to DEGRADED or MISSING with a note, which
    is the whole point of having a ladder instead of an exception.

    Args:
        cls_name:  Class name recorded in the file.
        version:   ``node_version`` from the file (``None`` → 1).
        state_api: ``node_state_api`` from the file (``None`` → 1).
        state:     The saved state dict.
        registry:  ``{name: cls}`` mapping or a ``NodeRegistry``.
        supersedes_index: Prebuilt old-name → class map; built on demand
            when omitted (fine for one lookup, wasteful per node).
        suite:     Module path recorded in the file, carried into the
            report so a missing class can name its plugin.

    Returns:
        A :class:`Resolution`; ``target_cls`` is ``None`` only for MISSING.
    """
    original = dict(state or {})
    from_version = DEFAULT_NODE_VERSION if version is None else int(version)
    from_api = DEFAULT_STATE_API if state_api is None else int(state_api)

    def _res(outcome: Outcome, cls: Optional[type], st: Dict[str, Any],
             note: str) -> Resolution:
        return Resolution(
            outcome=outcome, target_cls=cls, state=st, original_state=original,
            note=note, cls_name=cls_name, suite=suite,
            from_version=from_version, from_state_api=from_api,
        )

    cls = _lookup(registry, cls_name)
    renamed = ""
    if cls is None:
        index = (supersedes_index if supersedes_index is not None
                 else build_supersedes_index(registry))
        cls = index.get(cls_name)
        if cls is not None:
            renamed = f" (renamed: '{cls_name}' → '{cls.__name__}')"

    if cls is None:
        where = f", from suite '{suite}'" if suite else ""
        return _res(
            Outcome.MISSING, None, original,
            f"'{cls_name}' is not installed{where} — kept as a ghost with its "
            f"data and connections intact",
        )

    cls_version, cls_api = _class_versions(cls)

    if from_api == cls_api:
        if from_version == cls_version and not renamed:
            return _res(Outcome.EXACT, cls, original, f"'{cls_name}' restored")
        return _res(
            Outcome.COMPATIBLE, cls, original,
            f"'{cls_name}' saved by v{from_version}, running v{cls_version}"
            f"{renamed} — state unchanged",
        )

    migrate = getattr(cls, "migrate_state", None)
    if not callable(migrate):
        return _res(
            Outcome.DEGRADED, cls, original,
            f"'{cls_name}' state format changed (api {from_api} → {cls_api}) "
            f"and the class defines no migrate_state{renamed} — data kept, "
            f"node inactive",
        )

    try:
        migrated = migrate(dict(original), from_version)
    except Exception as exc:               # a plugin's migration is not trusted
        log.warning("migrate_state failed for %s: %s", cls_name, exc)
        return _res(
            Outcome.DEGRADED, cls, original,
            f"'{cls_name}' migration raised {type(exc).__name__}: {exc} "
            f"— data kept verbatim, node inactive",
        )

    if migrated is None:
        return _res(
            Outcome.DEGRADED, cls, original,
            f"'{cls_name}' cannot migrate state from api {from_api} to "
            f"{cls_api}{renamed} — data kept verbatim, node inactive",
        )

    if not isinstance(migrated, dict):
        log.warning(
            "migrate_state on %s returned %s, expected dict or None",
            cls_name, type(migrated).__name__,
        )
        return _res(
            Outcome.DEGRADED, cls, original,
            f"'{cls_name}' migration returned "
            f"{type(migrated).__name__}, not a state dict — data kept verbatim, "
            f"node inactive",
        )

    return _res(
        Outcome.MIGRATED, cls, migrated,
        f"'{cls_name}' migrated from v{from_version} (api {from_api}) to "
        f"v{cls_version} (api {cls_api}){renamed}",
    )
