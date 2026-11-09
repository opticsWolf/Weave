# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

DataFlowCore — the headless heart of the dataflow engine.

Dirty-flag propagation, lazy pull evaluation with cycle detection,
atomic cache swaps, DISABLED/PASSTHROUGH semantics, and compute-error
recording — with **no Qt dependency**.  The Qt layer's
``weave.node.base.NodeDataFlow`` is a thin subclass; headless graphs
use :class:`weave.engine.headless.HeadlessNode` on top of this same
class, so node semantics are identical in both worlds by construction.

Host-class contract: the mixin host must provide ``inputs`` and
``outputs`` sequences of :class:`weave.contracts.PortLike` objects.
Widget integration is optional — if the host sets ``_widget_core``
(a :class:`weave.contracts.WidgetCoreLike`), unconnected ports fall
back to widget values during input gathering; headless nodes simply
leave it ``None``.
"""

from __future__ import annotations

import time
import traceback
from dataclasses import dataclass
from typing import Any, Dict, List, Optional, Set

from weave.contracts import EvaluatableNode, StateAwareNode, WidgetCoreLike
from weave.engine.enums import DisabledBehavior, NodeState
from weave.logger import get_logger

log = get_logger("DataFlowCore")

__all__ = ["CacheEntry", "DisabledMarker", "DataFlowCore", "EXEC_TYPE", "is_exec_port"]

#: Datatype name of flow-control ports (``run``, ``done``, ``chat`` ...).
EXEC_TYPE = "exec"


def is_exec_port(port: Any) -> bool:
    """Whether *port* is an exec (flow-control) port.

    GUI ports name their type ``datatype``, headless ports ``data_type``.
    """
    kind = getattr(port, "datatype", None) or getattr(port, "data_type", None)
    return kind == EXEC_TYPE


@dataclass
class CacheEntry:
    """Represents a cached value with metadata."""
    value: Any
    is_valid: bool = True
    timestamp: float = 0.0
    source_state: Optional[NodeState] = None


def _mirrored(field: str) -> property:
    """A dataflow flag owned by the engine while the node is linked
    (``_engine_link``, R5c-6a): every read and write goes there. Off an
    engine canvas -- or on a foreign node, which the engine never pulls --
    it is kept on the node as ``_df_<field>``."""
    store = "_df_" + field

    def fget(self: Any) -> Any:
        link = self._engine_link
        if link is not None:
            return link.read(field)
        return getattr(self, store)

    def fset(self: Any, value: Any) -> None:
        link = self._engine_link
        if link is not None:
            link.mirror(field, value)
        else:
            self.__dict__[store] = value

    return property(fget, fset, doc=f"Owned by the engine while linked ({field}).")


@dataclass
class DisabledMarker:
    """Sentinel value indicating upstream node is disabled."""
    source_node: Any
    port_name: str

    def __bool__(self) -> bool:
        return False  # Evaluates to False in boolean context


class DataFlowCore:
    """Mixin to handle logic state, dirty-flag propagation, and lazy evaluation.

    Covers cycle detection in ``request_data()``, atomic cache swaps,
    passthrough forwarding, and reasoned state-change notifications.
    All dataflow entry points are single-threaded by contract; worker
    threads hand results back on the owner's thread (the Qt layer uses
    queued signals for this).

    The host class must provide ``inputs`` and ``outputs`` port lists;
    this mixin is not usable standalone.
    """

    # Contract with the host class (Node / HeadlessNode): port lists.
    # Annotations only — the host assigns the actual lists.
    inputs: List[Any]
    outputs: List[Any]

    #: Where this node's ``compute()`` runs, for the gather site: some
    #: cast results cannot go everywhere. A QPixmap may only be touched
    #: on the GUI thread and neither Qt image type pickles, so a cast
    #: that would hand one to a worker is refused rather than performed.
    #: Overridden by ThreadedNode and the multiprocess mixin.
    _compute_context: str = "main"

    #: Set when the node's evaluations run as engine jobs and its results
    #: live in the engine (``weave.engine.engine_link``, R5c): then
    #: ``_cached_values`` is a view on the engine cache and ``compute``
    #: runs inside a job. ``None``: the pure-Python path.
    _engine_link: Any = None

    #: The node's place in a canvas engine -- its ``EngineLink``, or an
    #: ``EngineNode`` for a node the engine holds only for its wires and
    #: dirty flag (R5c-5). Set whenever ``_engine_link`` is; ``None``
    #: off an engine canvas.
    _engine_state: Any = None

    @property
    def _cached_values(self) -> Dict[str, CacheEntry]:
        link = self._engine_link
        if link is not None:
            return link.cache
        return self._df_cache

    @_cached_values.setter
    def _cached_values(self, value: Dict[str, CacheEntry]) -> None:
        link = self._engine_link
        if link is not None:
            link.store_cache(value)
        else:
            self._df_cache = value

    # -- dataflow state, owned by the engine (R5c-3, R5c-5, R5c-6a) -------
    #
    # A linked node's engine node carries the flags that decide whether a
    # pull evaluates it, and they live there alone: writes go straight in
    # (no events, no propagation -- the canvas propagates) and reads come
    # back out. The per-port values a disabled node serves live in the
    # engine too, as the cache does.

    @property
    def _is_dirty(self) -> bool:
        """Owned by the engine while the node is on an engine canvas
        (R5c-5): its walk marks it, and every read and write goes there."""
        state = self._engine_state
        if state is not None:
            return state.engine.is_dirty(state.id)
        return self._df_dirty

    @_is_dirty.setter
    def _is_dirty(self, value: bool) -> None:
        state = self._engine_state
        if state is not None:
            state.engine.set_dirty_flag(state.id, bool(value))
        else:
            self._df_dirty = value

    _is_computing = _mirrored("computing")
    _manual_mode = _mirrored("manual")
    _state = _mirrored("state")
    _disabled_behavior = _mirrored("disabled_behavior")

    @property
    def _last_valid_values(self) -> Dict[str, Any]:
        link = self._engine_link
        return link.last_valid if link is not None else self._df_last_valid

    @_last_valid_values.setter
    def _last_valid_values(self, value: Dict[str, Any]) -> None:
        link = self._engine_link
        if link is not None:
            link.last_valid.replace(value)
        else:
            self._df_last_valid = value

    @property
    def _port_defaults(self) -> Dict[str, Any]:
        link = self._engine_link
        return link.port_defaults if link is not None else self._df_port_defaults

    @_port_defaults.setter
    def _port_defaults(self, value: Dict[str, Any]) -> None:
        link = self._engine_link
        if link is not None:
            link.port_defaults.replace(value)
        else:
            self._df_port_defaults = value

    def _invalidate_cached_entries(self) -> None:
        """Mark every cache entry invalid, keeping the values."""
        link = self._engine_link
        if link is not None:
            link.cache.invalidate()
            return
        for entry in self._df_cache.values():
            if isinstance(entry, CacheEntry):
                entry.is_valid = False

    def _run_compute(self, inputs: Dict[str, Any]) -> Any:
        """``compute(inputs)``, as an engine job when the node is linked."""
        link = self._engine_link
        if link is None:
            return self.compute(inputs)
        return link.run(inputs, "evaluate")

    def __init__(self) -> None:
        self._is_dirty: bool = True
        self._is_computing: bool = False
        self._cached_values: Dict[str, CacheEntry] = {}
        self._last_valid_values: Dict[str, Any] = {}  # snapshot served while DISABLED
        self._manual_mode: bool = False
        self._disabled_behavior: DisabledBehavior = DisabledBehavior.USE_NONE
        self._port_defaults: Dict[str, Any] = {}
        self._state: NodeState = NodeState.NORMAL
        # (exception, formatted traceback) of the last failed compute(),
        # cleared on the next successful evaluation.
        self.last_error: Optional[tuple] = None

    def _set_derived_state(self, state: NodeState) -> None:
        """Switch to/from a derived state (ERROR) without dataflow cascades.

        Derived states describe the outcome of a run, not a user choice —
        entering or leaving them must not re-schedule evaluations or
        notify downstream (the evaluate() failure path already handles
        downstream semantics).  Plain assignment here; the Qt layer
        (``BaseControlNode``) overrides this to run the visual pipeline.
        """
        self._state = state

    def set_port_default(self, port_name: str, default_value: Any) -> None:
        """Set a default value for an output port (used when disabled with USE_DEFAULT)."""
        self._port_defaults[port_name] = default_value

    def set_disabled_behavior(self, behavior: DisabledBehavior) -> None:
        """Configure what downstream nodes receive when this node is disabled."""
        self._disabled_behavior = behavior

    def set_dirty(self, reason: str = "value_change") -> None:
        """Marks this node and all downstream nodes as dirty.

        Args:
            reason: Why the node is being marked dirty (for debugging/logging).

        Optimization:
            Stops immediately if the node is already dirty (its downstream
            closure was dirtied when it became dirty).
        """
        if self._is_dirty:
            return

        self._is_dirty = True
        self._mark_downstream_dirty(reason)

    def _iter_downstream_nodes(self):
        """Yield each downstream node wired to our data outputs.

        Exec outputs are skipped: an exec wire carries a pulse, not a
        value, so the target does not depend on us and our dirtiness must
        not reach it — a finished run would otherwise cancel a running
        node wired from its ``done`` into that node's ``run``.
        """
        for port in self.outputs:
            if is_exec_port(port):
                continue
            for trace in port.connected_traces:
                target = trace.target
                if target is not None and target.node is not None:
                    yield target.node

    # One cascade driver at a time. The dirty cascade runs on the main
    # thread (Qt) or the caller's thread (headless scripts) — the flag
    # only guards re-entrancy within one cascade, not cross-thread use.
    _cascade_active: bool = False

    def _mark_downstream_dirty(self, reason: str = "upstream_change") -> None:
        """Mark the whole downstream closure dirty — iteratively.

        Each node's own ``set_dirty`` still runs (subclasses hook it for
        eval scheduling and restore guards), but the *walk* is driven by
        an explicit worklist here: nested ``set_dirty`` calls see
        ``_cascade_active`` and skip their own traversal.  A recursive
        walk overflows the interpreter stack on deep graphs (~500-node
        chains — found by the perf harness).

        A node is expanded only when this cascade transitioned it from
        clean to dirty, mirroring the old recursion's early-out: an
        already-dirty node's downstream was dirtied earlier, and a node
        that refuses the flag (e.g. while restoring) keeps its subtree
        untouched.
        """
        if DataFlowCore._cascade_active:
            return  # the outer driver's worklist will reach our downstream
        state = self._engine_state
        if state is not None and state.host is not None and state.host.walks:
            self._walk_in_engine(state, reason)
            return
        DataFlowCore._cascade_active = True
        try:
            # _iter_downstream_nodes yields Any (trace targets); the
            # isinstance gate narrows to the EvaluatableNode protocol.
            stack: List[Any] = [self]
            seen = {id(self)}
            while stack:
                node = stack.pop()
                for downstream in node._iter_downstream_nodes():
                    if id(downstream) in seen:
                        continue
                    seen.add(id(downstream))
                    if not isinstance(downstream, EvaluatableNode):
                        continue
                    was_dirty = getattr(downstream, '_is_dirty', False)
                    downstream.set_dirty(reason)
                    if not was_dirty and getattr(downstream, '_is_dirty', False):
                        stack.append(downstream)
        finally:
            DataFlowCore._cascade_active = False

    @staticmethod
    def _walk_in_engine(state: Any, reason: str) -> None:
        """The same walk, made by the engine (R5c-5).

        ``Engine.walk_dirty`` marks the closure and lists every node the
        walk above would reach, in the order it would reach them; each
        one's own ``set_dirty`` then runs -- the hooks that schedule,
        cancel or repaint -- and finds its flag already set. The one
        difference: every flag is set before the first hook runs, where
        the walk above sets them as it goes.
        """
        node_by_id = state.host.node_by_id
        DataFlowCore._cascade_active = True
        try:
            for eid, _turned in state.engine.walk_dirty(state.id):
                downstream = node_by_id(eid)
                if downstream is not None:
                    downstream.set_dirty(reason)
        finally:
            DataFlowCore._cascade_active = False

    def _notify_downstream_state_change(self, new_state: NodeState) -> None:
        """Notify downstream nodes that our state changed (more specific than dirty)."""
        for downstream in self._iter_downstream_nodes():
            if isinstance(downstream, StateAwareNode):
                downstream.on_upstream_state_change(self, new_state)

    def on_upstream_state_change(self, upstream_node: 'DataFlowCore', new_state: NodeState) -> None:
        """Hook called when an upstream node changes state. Override for custom behavior."""
        # Default: just mark dirty
        self.set_dirty(f"upstream_{new_state.name.lower()}")

    def request_data(self, port_name: str, visited: Optional[Set[int]] = None) -> Any:
        """Retrieves data for a specific port, evaluating upstream if necessary.

        Handles DISABLED and PASSTHROUGH states and guards against
        dependency cycles via the ``visited`` set.

        Args:
            port_name: The name of the output port to retrieve.
            visited: A set of node IDs to detect dependency cycles.

        Returns:
            The computed value, cached value, default, or None depending on state.
        """
        if visited is None:
            visited = set()

        node_id = id(self)

        # --- CYCLE DETECTION ---
        if node_id in visited:
            return self._get_cached_value(port_name)

        # --- DISABLED STATE HANDLING ---
        if self._state == NodeState.DISABLED:
            return self._get_disabled_value(port_name)

        # --- PASSTHROUGH STATE: Forward request upstream ---
        if self._state == NodeState.PASSTHROUGH:
            # For passthrough, we still need to pull fresh data from upstream
            if self._is_dirty and not self._is_computing:
                visited.add(node_id)
                self.evaluate(visited)
            return self._get_cached_value(port_name)

        # --- NORMAL STATE: Compute if dirty ---
        if self._is_dirty and not self._manual_mode and not self._is_computing:
            visited.add(node_id)
            self.evaluate(visited)

        return self._get_cached_value(port_name)

    def _get_cached_value(self, port_name: str) -> Any:
        """Safely retrieve a cached value."""
        entry = self._cached_values.get(port_name)
        if entry is not None:
            return entry.value if isinstance(entry, CacheEntry) else entry
        return None

    def _get_disabled_value(self, port_name: str) -> Any:
        """Get the appropriate value to return when node is disabled."""
        if self._disabled_behavior == DisabledBehavior.USE_LAST_VALID:
            return self._last_valid_values.get(port_name)

        elif self._disabled_behavior == DisabledBehavior.USE_NONE:
            return None

        elif self._disabled_behavior == DisabledBehavior.USE_DEFAULT:
            return self._port_defaults.get(port_name)

        elif self._disabled_behavior == DisabledBehavior.PROPAGATE_DISABLED:
            # Return a sentinel that downstream can detect
            return DisabledMarker(source_node=self, port_name=port_name)

        return None

    def _preserve_valid_values(self) -> None:
        """Snapshot current cache as 'last valid' before disabling."""
        for port_name, entry in self._cached_values.items():
            if isinstance(entry, CacheEntry):
                if entry.is_valid:
                    self._last_valid_values[port_name] = entry.value
            else:
                self._last_valid_values[port_name] = entry

    def evaluate(self, visited: Optional[Set[int]] = None) -> None:
        """Orchestrates upstream data gathering and local computation.

        ``_mark_downstream_dirty`` runs in ``finally`` so downstream
        nodes waiting at the barrier are always woken up, even when
        ``compute()`` raises — otherwise an exception in any upstream
        node permanently orphans the entire downstream chain.
        """
        # --- 1. STATE CHECK: DISABLED ---
        if self._state == NodeState.DISABLED:
            # Don't evaluate, don't clear dirty (will re-eval when enabled)
            return

        # --- 2. RECURSION GUARD ---
        if self._is_computing:
            return

        self._is_computing = True
        new_cache: Dict[str, CacheEntry] = {}
        _eval_succeeded = False

        try:
            link = self._engine_link
            if link is not None and link.gathers:
                # --- 3+4. GATHER AND EXECUTE AS AN ENGINE JOB (R5c-2) ---
                # The engine gathers by the same rules as _gather_inputs
                # (wires with casts, widget values backing unconnected
                # inputs, INTERNAL controls); the canvas still pulls its
                # upstream first.
                with link.begin_gathered(self, visited, "evaluate") as job:
                    if self._state == NodeState.PASSTHROUGH:
                        results = self._apply_passthrough(job.inputs())
                    else:
                        results = job.run()
            else:
                # --- 3. GATHER INPUTS ---
                input_params = self._gather_inputs(visited)

                # --- 4. EXECUTE BASED ON STATE ---
                if self._state == NodeState.PASSTHROUGH:
                    results = self._apply_passthrough(input_params)
                else:
                    results = self._run_compute(input_params)

            # --- 5. NORMALIZE RESULTS ---
            results = self._normalize_results(results)

            # A successful evaluation clears a previous ERROR state
            # (before the cache is built so entries record NORMAL).
            if self._state == NodeState.ERROR:
                self._set_derived_state(NodeState.NORMAL)

            # --- 6. BUILD NEW CACHE (atomic update) ---
            timestamp = time.time()
            for port_name, value in results.items():
                new_cache[port_name] = CacheEntry(
                    value=value,
                    is_valid=True,
                    timestamp=timestamp,
                    source_state=self._state
                )

            # Atomic swap
            self._cached_values = new_cache
            self._is_dirty = False
            _eval_succeeded = True

            # --- 7. UPDATE LAST VALID (for future disable) ---
            for port_name, entry in new_cache.items():
                self._last_valid_values[port_name] = entry.value

            self.last_error = None

            # --- 8. UI HOOK ---
            self.on_evaluate_finished()

        except Exception as e:
            tb = traceback.format_exc()
            self.last_error = (e, tb)
            log.error("compute() failed on %s: %s\n%s",
                      type(self).__name__, e, tb)
            # Mark cache entries as invalid but preserve values
            self._invalidate_cached_entries()
            self.on_compute_error(e)
            # Derived error state: cleared on the next successful
            # evaluation or by a user state change.
            self._set_derived_state(NodeState.ERROR)

        finally:
            self._is_computing = False
            # Wake downstream nodes regardless of success/failure.
            # On success: downstream re-evaluates with our fresh output.
            # On failure: downstream stops waiting at the barrier and
            # proceeds with whatever cached data is available, rather
            # than being stuck indefinitely.
            if _eval_succeeded:
                self._mark_downstream_dirty("upstream_evaluated")

    def _gather_inputs(self, visited: Optional[Set[int]] = None) -> Dict[str, Any]:
        """Gather input values for ``compute()``.

        Two passes:

        1. **Graph-port pass.** For each entry in ``self.inputs``:
           a. If connected, pull the upstream value via ``request_data()``.
           b. If unconnected **and** a matching WidgetCore INPUT or
              BIDIRECTIONAL binding exists, fall back to the widget's
              current value so node ``compute()`` methods don't need
              manual fallback logic.
           c. Otherwise the value is ``None``.

        2. **Node-local widget pass.** Any WidgetCore binding whose role
           is ``INTERNAL`` (node-local config that's persisted but not a
           graph port — e.g. a mode-selector ``QComboBox``) is read off
           the main thread and added to ``input_params`` under its
           ``port_name``.  This is the path that lets ``ThreadedNode``
           workers see config values without touching the GUI thread
           themselves.  Names already filled in pass 1 are not
           overwritten — upstream graph data wins over local widget
           state.

        DISPLAY and OUTPUT roles are intentionally excluded: DISPLAY is
        computed read-only output, OUTPUT belongs on the producer side
        of the dataflow and reaching it here would let nodes accidentally
        read their own (possibly stale) outputs back as inputs.

        Headless nodes have no ``_widget_core`` — both widget passes
        are then no-ops.
        """
        input_params: Dict[str, Any] = {}

        # Deferred to keep engine import cheap and cycle-free; the port
        # registry imports without Qt (its Qt-backed types register only
        # when PySide6 is present). sys.modules caches it after the first
        # gather, so the cost is one dict lookup per evaluation.
        from weave.node.port_registry import convert_for_port

        # Resolve WidgetCore once for both passes
        wc: Optional[WidgetCoreLike] = getattr(self, '_widget_core', None)

        # ── Pass 1: graph input ports ───────────────────────────────
        for port in self.inputs:
            val = None
            traces = port.connected_traces

            if traces:
                trace = traces[0]  # Single-source assumption
                src_port = trace.source

                if src_port is not None and isinstance(src_port.node, EvaluatableNode):
                    # Request data - upstream will handle its own state
                    val = src_port.node.request_data(src_port.name, visited)

                    # Handle DisabledMarker if upstream is propagating disabled state
                    if isinstance(val, DisabledMarker):
                        val = None
                    else:
                        # The cast table, applied to the value rather
                        # than only to the wire. On unless
                        # WEAVE_PORT_CASTS=0 -- see
                        # docs/PORT_CASTING_AUDIT.md and
                        # port_registry.set_port_casts_enabled.
                        #
                        # After the DisabledMarker branch, not before: a
                        # marker is a control signal, not data, and no
                        # converter should ever see one. ``None`` is
                        # skipped inside convert_for_port for the same
                        # kind of reason -- it is absence, which the
                        # widget-fallback branch below already reads it
                        # as.
                        val = convert_for_port(
                            val,
                            getattr(src_port, 'port_type', None),
                            getattr(port, 'port_type', None),
                            context=self._compute_context,
                        )

            # Fall back to WidgetCore for unconnected bidirectional ports
            if val is None and wc is not None:
                binding = wc.get_binding(port.name)
                if binding is not None:
                    role_name = getattr(binding.role, 'name', '')
                    if role_name in ('BIDIRECTIONAL', 'INPUT'):
                        try:
                            val = wc.get_port_value(port.name)
                        except Exception:
                            pass

            input_params[port.name] = val

        # ── Pass 2: node-local INTERNAL widgets ─────────────────────
        # Read on the main thread (callers are responsible for invoking
        # us there — ThreadedNode does so via _start_worker_evaluation).
        if wc is not None:
            try:
                bindings_view = wc.bindings()
            except Exception:
                bindings_view = {}
            for port_name, binding in bindings_view.items():
                if port_name in input_params:
                    continue  # Pass 1 already filled it; upstream wins
                role_name = getattr(binding.role, 'name', '')
                if role_name != 'INTERNAL':
                    continue
                try:
                    input_params[port_name] = wc.get_port_value(port_name)
                except Exception:
                    input_params[port_name] = getattr(binding, 'default', None)

        self._after_gather(input_params)
        return input_params

    def _after_gather(self, gathered: Dict[str, Any]) -> None:
        """Hook: the inputs one evaluation gathered, wherever they were
        gathered (here, or by the engine). Default: nothing."""

    def _normalize_results(self, results: Any) -> Dict[str, Any]:
        """Convert compute() return value to standard dict format."""
        outputs = self.outputs

        if isinstance(results, dict):
            return results

        if results is None:
            return {}

        # Safely handle Terminal Nodes (0 outputs) returning scalars
        if len(outputs) == 0:
            return {}

        # Scalar return for single-output node
        if len(outputs) == 1:
            return {outputs[0].name: results}

        raise ValueError(
            f"Node returned scalar but has {len(outputs)} outputs. Return a dict."
        )

    def _apply_passthrough(self, input_values: Dict[str, Any]) -> Dict[str, Any]:
        """Maps inputs to outputs for passthrough mode.

        Matching order: exact name match, then index-based (with type
        compatibility check), then first non-None input as fallback.
        """
        results = {}
        in_ports = self.inputs
        out_ports = self.outputs

        # Build lookup for faster access
        input_by_name = {p.name: input_values.get(p.name) for p in in_ports}

        for i, out_port in enumerate(out_ports):
            out_name = out_port.name
            out_type = getattr(out_port, 'data_type', None)
            val = None

            # Strategy 1: Exact name match
            if out_name in input_by_name:
                val = input_by_name[out_name]

            # Strategy 2: Index-based matching
            elif i < len(in_ports):
                in_port = in_ports[i]
                candidate = input_values.get(in_port.name)

                # Optional: Type compatibility check
                if out_type is not None:
                    in_type = getattr(in_port, 'data_type', None)
                    if self._types_compatible(in_type, out_type):
                        val = candidate
                else:
                    val = candidate

            # Strategy 3: First available input (fallback)
            if val is None and input_values:
                for in_val in input_values.values():
                    if in_val is not None:
                        val = in_val
                        break

            results[out_name] = val

        return results

    def _types_compatible(self, in_type: Any, out_type: Any) -> bool:
        """Check if input type can be passed through to output type."""
        if in_type is None or out_type is None:
            return True

        # Universal wildcard support for "any" datatype
        in_str = str(in_type).lower()
        out_str = str(out_type).lower()
        if in_str == "any" or out_str == "any":
            return True

        return in_type == out_type

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """User-definable logic. Override in subclasses."""
        return {}

    def on_evaluate_finished(self) -> None:
        """Hook called after a successful evaluation.  Default: no-op.

        ``BaseControlNode`` overrides this to emit ``data_updated``
        and repaint.
        """

    def on_compute_error(self, error: Exception) -> None:
        """Hook called when ``compute()`` raises.  Default: no-op.

        ``BaseControlNode`` overrides this to emit ``node_error``.
        The exception and formatted traceback are available on
        ``self.last_error``.
        """

    def trigger(self) -> None:
        """Forces evaluation manually (bypassing manual mode)."""
        self._is_dirty = True
        self.evaluate()

    def invalidate_cache(self, preserve_last_valid: bool = True) -> None:
        """Explicitly invalidate the cache.

        Args:
            preserve_last_valid: If True, current values become 'last valid'.
        """
        if preserve_last_valid:
            self._preserve_valid_values()

        self._invalidate_cached_entries()

        self._is_dirty = True
