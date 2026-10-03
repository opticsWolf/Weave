# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Swapping live nodes onto reloaded classes
(``docs/HOT_RELOAD_PLAN.md`` §3.5, Phase 3).

:func:`weave.engine.suite_loader.reload_suite` replaces a suite's
classes in the registry.  That fixes the menu and every node created
from then on, and does nothing at all for the nodes already on the
canvas: each one is an instance of the *old* class object, which the
reload did not touch and cannot touch.  This module is the other half —
it takes each of those instances apart and rebuilds it from the new
class, keeping its identity, its position, its widget values and its
wires.

The whole thing is one undoable command, so a reload that turns out to
be wrong is one Ctrl+Z away from the session the user had before it.
"""

from __future__ import annotations

from contextlib import nullcontext
from dataclasses import dataclass, field
from typing import Any, Dict, List, Tuple

from weave.engine.migration import Outcome, build_supersedes_index, resolve_node
from weave.engine.suite_loader import SuiteReport, find_suite, reload_suite
from weave.logger import get_logger

log = get_logger("HotReload")

#: How long to wait for running workers to stop before giving up on the
#: reload.  Long enough for a compute at a cancellation checkpoint, short
#: enough that a wedged node does not look like a hang.
QUIESCE_TIMEOUT_MS = 2000

#: Poll interval while waiting.  The event loop has to run for a worker's
#: finished signal to land, so this pumps rather than sleeps.
_QUIESCE_STEP_MS = 20


# ---------------------------------------------------------------------------
# What one node's swap needs
# ---------------------------------------------------------------------------

@dataclass
class NodeSwap:
    """One live node, before and after.

    Both classes are held by reference on purpose: the outgoing class is
    the only way back, and its module is otherwise unreachable once
    ``sys.modules`` has moved on.  That reference lives exactly as long
    as the undo command does.
    """

    uid: str
    cls_name: str
    old_cls: type
    new_cls: type
    old_state: Dict[str, Any]
    new_state: Dict[str, Any]
    pos: Tuple[float, float]
    #: The ports each class *declares* — what a fresh instance is born
    #: with, as opposed to what the saved state happens to hold.  See
    #: :func:`_reconcile_ports` for why the difference matters.
    old_ports: Dict[str, Any] = field(default_factory=dict)
    new_ports: Dict[str, Any] = field(default_factory=dict)
    note: str = ""


@dataclass
class SwapOutcome:
    """What the swap itself managed to do."""

    swapped: List[str] = field(default_factory=list)
    dropped_connections: List[str] = field(default_factory=list)
    failed: Dict[str, str] = field(default_factory=dict)


# ---------------------------------------------------------------------------
# Quiescence
# ---------------------------------------------------------------------------

def _is_computing(node: Any) -> bool:
    from weave.engine.enums import NodeState

    try:
        return getattr(node, "state", None) == NodeState.COMPUTING
    except RuntimeError:            # the C++ half is already gone
        return False


def quiesce(nodes: List[Any], timeout_ms: int = QUIESCE_TIMEOUT_MS) -> List[Any]:
    """Ask every computing node in *nodes* to stop; return the refusals.

    Cancellation is cooperative — a ``compute()`` that never reaches a
    checkpoint cannot be stopped, and must not be swapped out from under
    a running worker either.  So this asks, waits, and then reports who
    said no.  The caller aborts the reload; forcing it would mean
    deleting a QObject a live thread still holds.

    Args:
        nodes: Candidate nodes, computing or not.
        timeout_ms: How long to wait in total.

    Returns:
        The nodes still computing when the wait ran out.
    """
    busy = [node for node in nodes if _is_computing(node)]
    if not busy:
        return []

    for node in busy:
        canceller = getattr(node, "cancel_compute", None)
        if callable(canceller):
            try:
                canceller()
            except Exception:  # noqa: BLE001 — a node that will not cancel
                log.debug("cancel_compute() failed on %s",
                          type(node).__name__, exc_info=True)

    try:
        from PySide6.QtCore import QDeadlineTimer, QEventLoop
        from PySide6.QtWidgets import QApplication
    except Exception:  # noqa: BLE001 — headless: nothing pumps, nothing runs
        return [node for node in busy if _is_computing(node)]

    app = QApplication.instance()
    if app is None:
        return [node for node in busy if _is_computing(node)]

    deadline = QDeadlineTimer(timeout_ms)
    while not deadline.hasExpired():
        busy = [node for node in busy if _is_computing(node)]
        if not busy:
            return []
        app.processEvents(QEventLoop.ProcessEventsFlag.AllEvents,
                          _QUIESCE_STEP_MS)
    return [node for node in busy if _is_computing(node)]


# ---------------------------------------------------------------------------
# The command
# ---------------------------------------------------------------------------

def _node_index(canvas) -> Dict[str, Any]:
    from weave.canvas.undo_commands import build_node_index

    return build_node_index(canvas)


def _port(node, name: str, is_output: bool):
    ports = getattr(node, "outputs" if is_output else "inputs", [])
    return next((p for p in ports if p.name == name), None)


def declared_ports(cls: type) -> Dict[str, Any]:
    """The ports a fresh instance of *cls* is born with.

    ``restore_state`` rebuilds the port list from the saved state, which
    is right for loading a file and wrong for a reload: the whole point
    of editing a node is that its ports may have changed, and the state
    only knows the old ones.  Knowing what each class *declares* is what
    lets the swap tell a port the author removed (drop it) from a port
    the user added by hand (keep it).

    Constructing one throwaway instance is the only way to ask — ports
    are added in ``__init__``, not described anywhere declarative.

    Returns:
        ``{"inputs": {name: spec}, "outputs": {name: spec}}``; empty if
        the class cannot be constructed here (no ``QApplication``).
    """
    from weave.engine.suite_loader import _release

    probe = None
    try:
        probe = cls()
        state = probe.get_state() if hasattr(probe, "get_state") else {}
    except Exception:  # noqa: BLE001 — a class that will not build tells us
        log.debug("Could not read declared ports of %s", cls.__name__,
                  exc_info=True)
        return {"inputs": {}, "outputs": {}}
    finally:
        _release(probe)

    return {side: {spec["name"]: spec for spec in state.get(side, [])
                   if isinstance(spec, dict) and "name" in spec}
            for side in ("inputs", "outputs")}


def _reconcile_ports(node, gaining: Dict[str, Any],
                     losing: Dict[str, Any]) -> None:
    """Make *node*'s ports the ones its class declares now.

    Called after ``restore_state`` has put the *saved* ports back.  Two
    corrections, and only two:

    * a port the incoming class declares and the state never had is
      added — otherwise the edit that introduced it would not show;
    * a port the outgoing class declared and the incoming one does not
      is removed — otherwise the edit that deleted it would not take.

    Anything else the state carried is left alone, which is how a port
    the *user* added by hand survives a reload.
    """
    for side, is_output in (("inputs", False), ("outputs", True)):
        for name in gaining.get(side, {}):
            if _port(node, name, is_output) is not None:
                continue
            spec = gaining[side][name]
            adder = node.add_output if is_output else node.add_input
            try:
                adder(name, spec.get("datatype", "flow"),
                      spec.get("description", ""))
            except Exception:  # noqa: BLE001 — one port, not the swap
                log.exception("Could not add port '%s' to %s",
                              name, type(node).__name__)

        for name in losing.get(side, {}):
            if name in gaining.get(side, {}):
                continue
            if _port(node, name, is_output) is None:
                continue
            try:
                node.remove_port(name, is_output)
            except Exception:  # noqa: BLE001 — one port, not the swap
                log.exception("Could not remove port '%s' from %s",
                              name, type(node).__name__)


def _apply_swaps(canvas,
                 swaps: List[NodeSwap],
                 connections: List[Tuple[str, str, str, str]],
                 *, forward: bool) -> SwapOutcome:
    """Rebuild every node in *swaps* from its other class.

    Symmetric by construction: ``forward`` picks which end of each swap
    is the target, so redo and undo are the same walk in opposite
    directions and there is only one sequence to get right.

    The order is the one §3.5 sets out — detach, remove, build, force
    the identity *before* restoring state, re-add through the canvas so
    ``node_removed``/``node_added`` reach the panels, then reattach each
    connection re-validated against the new port set.  A wire whose port
    no longer exists is dropped by name, never in silence.
    """
    from weave.canvas.undo_commands import _post_scene_geometry_refresh
    from weave.node.port_utils import ConnectionFactory

    outcome = SwapOutcome()
    if not swaps:
        return outcome

    batch = nullcontext()
    try:
        from weave.evalcontext import ensure_eval_context
        batch = ensure_eval_context(canvas).restore_batch()
    except Exception as exc:  # noqa: BLE001 — a plain scene has no context
        log.debug("No evaluation context for the swap: %r", exc)

    with batch:
        # A group holds its members' widgets: dissolve the groups over
        # the nodes about to be rebuilt, and rebuild them after.
        from weave.group.persist import dissolve_touching, regroup
        group_specs = dissolve_touching(canvas, (s.uid for s in swaps))

        index = _node_index(canvas)

        for swap in swaps:
            target_cls = swap.new_cls if forward else swap.old_cls
            state = swap.new_state if forward else swap.old_state
            existing = index.get(swap.uid)
            if existing is None:
                # The node left the canvas between capture and apply, or
                # an undo is replaying over a graph that has moved on.
                # Not an error: there is nothing to swap.
                continue

            try:
                if hasattr(canvas, "remove_node"):
                    canvas.remove_node(existing)
                else:
                    canvas.removeItem(existing)

                node = target_cls()
                node.unique_id = swap.uid
                if hasattr(node, "_eval_pending"):
                    node._eval_pending = True
                if hasattr(node, "restore_state"):
                    node.restore_state(state)
                _reconcile_ports(
                    node,
                    gaining=swap.new_ports if forward else swap.old_ports,
                    losing=swap.old_ports if forward else swap.new_ports,
                )

                if hasattr(canvas, "add_node"):
                    canvas.add_node(node, swap.pos)
                else:
                    canvas.addItem(node)
                    node.setPos(*swap.pos)

                _post_scene_geometry_refresh(node)
                if hasattr(node, "_eval_pending"):
                    node._eval_pending = False

                index[swap.uid] = node
                outcome.swapped.append(swap.cls_name)
            except Exception as exc:  # noqa: BLE001 — one node, not the batch
                log.exception("Swap failed for %s (%s)",
                              swap.cls_name, swap.uid[:8])
                outcome.failed[swap.cls_name] = repr(exc)

        for src_uid, src_name, dst_uid, dst_name in connections:
            src_node = index.get(src_uid)
            dst_node = index.get(dst_uid)
            if src_node is None or dst_node is None:
                continue
            src_port = _port(src_node, src_name, is_output=True)
            dst_port = _port(dst_node, dst_name, is_output=False)
            label = (f"{type(src_node).__name__}.{src_name} → "
                     f"{type(dst_node).__name__}.{dst_name}")
            if src_port is None or dst_port is None:
                outcome.dropped_connections.append(
                    f"{label} (port no longer exists)")
                continue
            try:
                ConnectionFactory.create(canvas, src_port, dst_port,
                                         validate=True, trigger_compute=True)
            except Exception as exc:  # noqa: BLE001 — report, do not abort
                outcome.dropped_connections.append(f"{label} ({exc})")

        regroup(canvas, group_specs)

    if hasattr(canvas, "update"):
        canvas.update()
    return outcome


def _make_command(suite: str,
                  swaps: List[NodeSwap],
                  connections: List[Tuple[str, str, str, str]]):
    """A one-command history entry for the whole reload."""
    from weave.canvas.undo_commands import UndoCommand

    class ReloadSwapCommand(UndoCommand):
        """The live-instance half of a suite reload, as one undo step.

        Undo puts the previous *classes* back on the canvas, not the
        previous registry: the menu keeps offering the reloaded code,
        because that is what the user asked for and what the file on
        disk says.  What comes back is the session — every node running
        the code it was running, with its state and its wires.
        """

        def __init__(self) -> None:
            super().__init__()
            self._suite = suite
            self._swaps = swaps
            self._connections = connections

        def redo(self, canvas) -> None:
            _apply_swaps(canvas, self._swaps, self._connections, forward=True)

        def undo(self, canvas) -> None:
            _apply_swaps(canvas, self._swaps, self._connections, forward=False)

        def get_affected_node_uuids(self):
            return {swap.uid for swap in self._swaps}

        @property
        def description(self) -> str:
            return f"Reload '{self._suite}'"

    return ReloadSwapCommand()


# ---------------------------------------------------------------------------
# The verb
# ---------------------------------------------------------------------------

def interaction_in_flight(canvas) -> str:
    """Why the canvas is not safe to rebuild right now, or ``""``.

    Deleting the node under a half-finished gesture — a drag, a
    connection being pulled from a port — leaves the gesture holding a
    port that no longer exists (§3.8).  A file watcher fires at whatever
    moment the editor happens to save, so this is checked on every
    reload rather than only on the ones a person asked for.
    """
    router = getattr(canvas, "interaction_router", None)
    if router is not None:
        try:
            if router.owns_mouse_gesture():
                return "a widget interaction is in flight"
        except Exception:  # noqa: BLE001 — never block a reload on this
            log.debug("Could not ask the interaction router", exc_info=True)

    state = getattr(canvas, "_current_state", None)
    if state is not None and type(state).__name__ != "DefaultInteractionState":
        return f"a {type(state).__name__} gesture is in flight"
    return ""


def _live_instances(canvas, module_prefix: str) -> List[Any]:
    """Nodes on *canvas* whose class was defined by the suite."""
    from weave.engine.suite_loader import belongs_to_suite

    found = []
    for item in canvas.items():
        if not hasattr(item, "get_state") or not hasattr(item, "unique_id"):
            continue
        if belongs_to_suite(getattr(type(item), "__module__", ""), module_prefix):
            found.append(item)
    return found


def _capture(canvas, nodes: List[Any]):
    """Snapshot the nodes and every wire that touches them."""
    from weave.canvas.undo_commands import (capture_node_connections,
                                            capture_node_snapshot)

    snapshots = []
    connections: List[Tuple[str, str, str, str]] = []
    seen = set()
    for node in nodes:
        uid, cls_name, state, pos = capture_node_snapshot(node)
        snapshots.append((uid, cls_name, type(node), state, pos))
        for conn in capture_node_connections(canvas, node):
            if conn not in seen:
                seen.add(conn)
                connections.append(conn)
    return snapshots, connections


def assert_main_thread(what: str = "this call") -> None:
    """Raise unless we are on the thread that owns the scene (§3.10).

    The swap touches a ``QGraphicsScene``, and Qt's graphics classes
    have thread affinity.  A call from a worker thread does not fail
    where it is made — it corrupts the scene and surfaces somewhere
    else entirely, usually in a paint event with no connection to the
    plugin that caused it.  Weave's obligation is to make the seam
    loud: callers on other threads must marshal (Silk does this through
    its ``MainThreadCall``), and this is what tells them so.
    """
    try:
        from PySide6.QtCore import QThread
        from PySide6.QtWidgets import QApplication
    except Exception:                   # noqa: BLE001 — headless: no scene
        return
    app = QApplication.instance()
    if app is None:
        return
    if QThread.currentThread() is not app.thread():
        raise RuntimeError(
            f"{what} must run on the main thread: it touches the "
            f"QGraphicsScene, and a wrong-thread call corrupts it rather "
            f"than failing here. Marshal the call instead.")


def reload_suite_into_session(name: str,
                              canvas=None,
                              registry=None,
                              undo_manager=None,
                              capability=None) -> SuiteReport:
    """Reload the suite *name* and bring the running canvas with it.

    The order matters and is the reason this is one function rather
    than two the caller composes:

    1. Find the suite's live nodes and quiesce them.  A node that will
       not stop computing aborts the reload before anything changes.
    2. Snapshot them **while the old classes are still current** —
       ``get_state()`` is the old class's, and after the reload there is
       nothing left to ask.
    3. Reload the registry.  A failed import returns here, with the
       session untouched and still running the previous code.
    4. Swap each instance onto its new class, recording the whole thing
       as one undo step.
    5. Rehydrate placeholders, since a reload can add a class that some
       ghost has been waiting for.

    Args:
        name: Suite name as :func:`discover_suites` reports it.
        canvas: The live scene, or ``None`` for a registry-only reload.
        registry: Registry to update; the session registry by default.
        undo_manager: Where to record the swap.  Omitted, the swap still
            happens — it is just not undoable.
        capability: The §3.10 handle, or None for the host itself.

    Returns:
        A :class:`SuiteReport` carrying both halves: what the registry
        did, and what happened to the nodes.
    """
    assert_main_thread(f"reload_suite_into_session('{name}')")

    if registry is None:
        from weave.registry import NODE_REGISTRY
        registry = NODE_REGISTRY

    info = find_suite(name)
    if canvas is None or info is None:
        return reload_suite(name, registry, capability)

    from weave.engine.capability import allows
    if not allows(capability, name):
        # Refused before anything is disturbed: quiescing a canvas the
        # caller was never allowed to touch is still touching it.
        return SuiteReport(name=name, _reload=True,
                           note=capability.refusal(name))

    busy = interaction_in_flight(canvas)
    if busy:
        log.info("Reload of '%s' deferred: %s", name, busy)
        return SuiteReport(name=name, _reload=True,
                           note=f"{busy}, nothing was changed")

    live = _live_instances(canvas, info.module)

    refused = quiesce(live)
    if refused:
        names = ", ".join(sorted({type(node).__name__ for node in refused}))
        log.warning("Reload of '%s' refused: still computing: %s", name, names)
        return SuiteReport(
            name=name, _reload=True,
            note=f"still computing, nothing was changed: {names}",
        )

    snapshots, connections = _capture(canvas, live)

    report = reload_suite(name, registry, capability)
    if not (report.ok and report.committed):
        return report

    supersedes = build_supersedes_index(registry)
    swaps: List[NodeSwap] = []
    # One probe per class, not per node: constructing a node is not free.
    port_specs: Dict[type, Dict[str, Any]] = {}
    for uid, cls_name, old_cls, state, pos in snapshots:
        resolution = resolve_node(cls_name, getattr(old_cls, "node_version", 1),
                                  getattr(old_cls, "node_state_api", 1), state,
                                  registry, supersedes_index=supersedes,
                                  suite=info.module)
        if resolution.outcome is Outcome.MISSING or resolution.target_cls is None:
            # The reloaded suite no longer declares this class.  The
            # instance stays exactly as it is: it still runs, and it
            # becomes a ghost the next time the file is loaded, which is
            # the honest outcome rather than a node deleted behind the
            # user's back.
            log.info("Reload of '%s' left %s alone: %s",
                     name, cls_name, resolution.note)
            continue
        new_cls = resolution.target_cls
        if old_cls not in port_specs:
            port_specs[old_cls] = declared_ports(old_cls)
        if new_cls not in port_specs:
            port_specs[new_cls] = declared_ports(new_cls)
        swaps.append(NodeSwap(
            uid=uid, cls_name=cls_name, old_cls=old_cls,
            new_cls=new_cls, old_state=state,
            new_state=resolution.state, pos=pos,
            old_ports=port_specs[old_cls], new_ports=port_specs[new_cls],
            note=resolution.note,
        ))

    outcome = _apply_swaps(canvas, swaps, connections, forward=True)

    if swaps and undo_manager is not None:
        try:
            undo_manager.push(_make_command(name, swaps, connections))
        except Exception:  # noqa: BLE001 — a lost undo step, not a lost swap
            log.exception("Could not record the reload for undo")

    from weave.canvas.rehydrate import rehydrate_placeholders

    rehydrated = rehydrate_placeholders(canvas, registry).revived

    report.swapped = len(outcome.swapped)
    report.dropped_connections = tuple(outcome.dropped_connections)
    report.rehydrated = tuple(rehydrated)
    if outcome.failed:
        report.failures = {**report.failures, **outcome.failed}
    for line in report.summary_lines():
        log.info(line)
    return report
