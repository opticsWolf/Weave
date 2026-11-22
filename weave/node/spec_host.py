# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Canvas host: generate a ``QGraphicsObject`` node class from a
:class:`~weave.spec.NodeDef`.

The generated class is an ordinary canvas node — it subclasses the base
the definition's :class:`~weave.spec.Execution` names, carries the
definition's metadata ClassVars, and has the definition's *name and
module*, so the registry, the serializer, hot reload and saved graphs
see the same identity a hand-written class of that name would have.

Everything a hand-written V6 node spells out by hand is done here once:
port creation, the WidgetCore form (via
:mod:`weave.widgetcore.spec_render`), mounting and proxy patching,
declarative visibility, the worker→GUI ``status_updated`` hop, button
wiring, and the cleanup sequence.  The definition supplies only logic.
"""
from __future__ import annotations

import weakref
from typing import Any, ClassVar, Dict, List, Optional, Tuple, Type

import shiboken6
from PySide6.QtCore import Qt, Signal, Slot
from PySide6.QtWidgets import QFormLayout

from weave.logger import get_logger
from weave.node.base import ActiveNode, ManualNode
from weave.node.multiprocess import MultiprocessingManualNode, MultiprocessingNode
from weave.node.threaded import ThreadedManualNode, ThreadedNode
from weave.node.port_utils import ConnectionFactory, PortUtils
from weave.spec.definition import Execution, NodeDef
from weave.spec.fields import Action, Control, histories_from_state, history_keeps
from weave.spec.structure import Layout, RowKey, StructureTracker
from weave.widgetcore.adapter import generic_set
from weave.widgetcore.spec_render import (bind_control, create_row_widget,
                                          insert_row, render_controls,
                                          row_caption, to_widget_value,
                                          update_widget)

log = get_logger("SpecHost")

__all__ = ["canvas_class", "SpecActiveNode", "SpecManualNode",
           "SpecThreadedNode", "SpecThreadedManualNode", "SpecProcessNode",
           "SpecProcessManualNode"]


class _QtComputeContext:
    """:class:`~weave.spec.ComputeContext` for a canvas node.

    Safe from the worker thread: ``display`` goes through a Qt signal,
    which is queued onto the GUI thread when emitted from a worker.
    """

    __slots__ = ("_node",)

    def __init__(self, node: Any) -> None:
        self._node = node

    def display(self, name: str, value: Any) -> None:
        try:
            self._node.spec_display.emit(name, value)
        except RuntimeError:
            pass  # node's C++ side already deleted (teardown mid-run)

    def is_cancelled(self) -> bool:
        check = getattr(self._node, "is_compute_cancelled", None)
        return bool(check()) if check is not None else False

    def stream(self, port: str, value: Any, throttle_ms: Optional[int] = None) -> None:
        self._node.emit_stream(port, value, throttle_ms=throttle_ms)

    def progress(self, percent: int) -> None:
        report = getattr(self._node, "report_progress", None)
        if report is not None:
            report(int(percent))


class _QtNodeUI:
    """:class:`~weave.spec.NodeUI` for a canvas node (main thread only)."""

    __slots__ = ("_node",)

    def __init__(self, node: Any) -> None:
        self._node = node

    def execute(self) -> None:
        node = self._node
        if type(node).node_definition.execution.is_manual:
            node.execute()
        else:
            node.set_dirty("ui_execute")

    def display(self, name: str, value: Any) -> None:
        self._node._apply_display(name, value)

    def get(self, name: str) -> Any:
        return self._node._widget_core.get_port_value(name)

    def set(self, name: str, value: Any) -> None:
        self._node._widget_core.apply_port_value(name, value)

    def set_enabled(self, name: str, enabled: bool) -> None:
        widget = self._node._widget_core.get_widget(name)
        if widget is not None:
            widget.setEnabled(bool(enabled))

    def set_label(self, name: str, text: str) -> None:
        widget = self._node._widget_core.get_widget(name)
        if widget is None:
            return
        if hasattr(widget, "set_label"):
            widget.set_label(text)
        else:
            widget.setText(str(text))

    def set_busy(self, busy: bool) -> None:
        node = self._node
        method = "_start_computing_pulse" if busy else "_stop_computing_pulse"
        fn = getattr(node, method, None)
        if fn is not None:
            fn()

    def cached(self, port: str) -> Any:
        return self._node._get_cached_value(port)

    def pulse(self, port: str, payload: Any = None) -> None:
        self._node.pulse(port, payload)


class _SpecHostMixin:
    """Behaviour shared by every generated canvas class.

    Sits in front of the execution base in the MRO, so ``super()`` here
    is ``ActiveNode`` / ``ThreadedNode`` / … .
    """

    node_definition: ClassVar[Type[NodeDef]]
    # Declared on each concrete base below (a Signal must live on a QObject class).
    spec_display: Any

    def __init__(self, title: Optional[str] = None, **kwargs: Any) -> None:
        defn = type(self).node_definition
        super().__init__(title=title or defn.default_title(), **kwargs)

        self.logic: NodeDef = defn()
        self._structure = StructureTracker(defn, self.logic)
        if self._structure.dynamic:
            self._structure.propose(self._structure.initial_values(), force=True)
        layout = self._structure.layout
        # Session-only memory of what a shape change took away, so a
        # shape that comes back (count 4→2→4, or an undo) gets its wires
        # and values back too.  See _apply_layout.
        self._parked_wires: Dict[Tuple[bool, str], List[Tuple[Any, str]]] = {}
        self._parked_values: Dict[str, Any] = {}
        self._restoring_structure = False

        for port in layout.inputs:
            self.add_input(port.name, datatype=port.datatype, desc=port.description)
        for port in layout.outputs:
            self.add_output(port.name, datatype=port.datatype, desc=port.description)

        self._widget_core, self._rows = render_controls(layout, self, self._invoke_action)
        self._visibility_triggers = set(layout.visibility_rules())
        self._row_controls: Dict[str, Control] = dict(layout.controls)
        self.set_content_widget(self._widget_core)
        self._widget_core.patch_proxy()
        self._widget_core.refresh_widget_palettes()

        self._ctx = _QtComputeContext(self)
        self.ui = _QtNodeUI(self)
        self.spec_display.connect(self._apply_display, Qt.ConnectionType.AutoConnection)

        self.on_ui_change()  # initial structural sync

    @property
    def layout(self) -> Layout:
        """The node's current shape (static declaration + dynamic part)."""
        return self._structure.layout

    @property
    def facts(self) -> Dict[str, Any]:
        return dict(self._structure.facts)

    # ── definition plumbing ─────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        return self.logic.compute(inputs, self._ctx)

    @Slot(str, object)
    def _apply_display(self, name: str, value: Any) -> None:
        """GUI-thread end of ``ctx.display()``: a cosmetic push (§8)."""
        wc = self._widget_core
        if wc is None or not wc.has_binding(name):
            return          # e.g. a dynamic readout removed while a run was in flight
        control = self.layout.control(name)
        try:
            if getattr(control, "kind", None) == "permission_tree":
                # A permission tree's display is its scope (the folders,
                # a ceiling), never its value.
                widget = wc.get_widget(name)
                if widget is not None:
                    widget.set_scope(value)
                return
            wc.push_display(name, to_widget_value(control, value))
        except RuntimeError:
            pass

    def _invoke_action(self, name: str) -> None:
        control = self.layout.control(name)
        if not isinstance(control, Action):
            return
        try:
            getattr(self.logic, control.on_click)(self.ui)
        except Exception:
            log.exception("%s: action %r failed", type(self).__name__, name)

    def on_ui_change(self) -> None:
        wc = self._widget_core
        if self._structure.dynamic and not self._restoring_structure:
            self._reshape()
        if wc is not None:
            wc.resume_content_notify(True)
        super().on_ui_change()

    def on_port_connection_changed(self, port) -> None:
        super().on_port_connection_changed(port)
        # Unplugging a wire that fed a structure key hands the shape back
        # to the control of that name (if any) immediately.
        if (self._structure.dynamic and not self._restoring_structure
                and not port.is_output and port.name in self._structure.keys
                and not port.connected_traces):
            self._structure.gathered.pop(port.name, None)
            self._reshape()

    def on_upstream_stream(self, port_name: str, value: Any) -> None:
        if type(self.logic).on_stream is NodeDef.on_stream:
            super().on_upstream_stream(port_name, value)
            return
        try:
            self.logic.on_stream(port_name, value, self.ui)
        except Exception:
            log.debug("%s: on_stream(%r) failed", type(self).__name__, port_name, exc_info=True)

    def _after_gather(self, gathered: Dict[str, Any]) -> None:
        super()._after_gather(gathered)
        self._structure.record_gather(gathered)

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()  # MUST be first (§11)
        if self._structure.dynamic:
            self._reshape()
        self.logic.on_finished(self.ui)

    # ── dynamic structure ───────────────────────────────────────────

    def _is_connected(self, name: str) -> bool:
        port = self.find_port(name, is_output=False)
        return bool(port is not None and port.connected_traces)

    def _reshape(self) -> None:
        """Re-derive facts from current values; apply the shape if it moved."""
        wc = self._widget_core
        if wc is None:
            return
        values = self._structure.effective_values(wc.get_port_value, self._is_connected)
        try:
            layout = self._structure.propose(values)
        except Exception:
            log.exception("%s: structure() failed; keeping the current shape",
                          type(self).__name__)
            return
        if layout is not None:
            self._apply_layout(layout)

    def _apply_layout(self, layout: Layout) -> None:
        """Make the live node match *layout*: rows, bindings, visibility, ports.

        Everything that survives by name is kept as is — its widget, its
        value, its wires.  What disappears is *parked* (unless restoring):
        a removed value control's value and a removed port's wires come
        back if a later shape brings that name back.
        """
        wc = self._widget_core
        wc.suppress_content_notify()
        try:
            self._apply_rows(layout)
            self._apply_visibility(layout)
            self._apply_ports(layout, is_output=False)
            self._apply_ports(layout, is_output=True)
        finally:
            wc.resume_content_notify(True)
        wc.refresh_widget_palettes()
        notify = getattr(wc, "notify_structure_changed", None)
        if callable(notify):
            notify()

    def _remove_row(self, index: int) -> None:
        wc = self._widget_core
        form: QFormLayout = wc.layout()
        key, widget = self._rows.pop(index)
        if key[0] == "control":
            name = key[1]
            if not self._restoring_structure and wc.has_binding(name):
                binding = wc.get_binding(name)
                if binding is not None and binding.policy.persist:
                    self._parked_values[name] = wc.get_port_value(name)
            hook = getattr(widget, "cleanup", None)
            if callable(hook):
                try:
                    hook()
                except RuntimeError:
                    pass
            wc.unregister_widget(name)
        form.removeRow(index)

    def _insert_row(self, index: int, key: RowKey, item: Any, layout: Layout) -> None:
        wc = self._widget_core
        widget = create_row_widget(item)
        insert_row(wc.layout(), index, item, widget)
        self._rows.insert(index, (key, widget))
        if isinstance(item, Control):
            if not self._restoring_structure and item.name in self._parked_values:
                # Before registering: the widget then *arrives* with its
                # value, so everything that reads it on ``widget_registered``
                # — the undo manager's baseline, a panel's new mirror — sees
                # the restored value, and no write is recorded or evaluated.
                generic_set(widget, self._parked_values.pop(item.name),
                            block_signals=True)
            bind_control(wc, item, layout.role_of(item), widget, self._invoke_action)

    def _apply_rows(self, layout: Layout) -> None:
        old_layout_controls = self._row_controls
        desired = layout.rows()
        desired_keys = {key for key, _ in desired}

        # 1. Drop rows that no longer exist (back to front keeps indices valid).
        for index in range(len(self._rows) - 1, -1, -1):
            if self._rows[index][0] not in desired_keys:
                self._remove_row(index)

        # 2. Walk the desired order: keep, update in place, or insert.
        wc = self._widget_core
        for index, (key, item) in enumerate(desired):
            current = self._rows[index][0] if index < len(self._rows) else None
            if current != key:
                # Present further down (a reorder) → rebuild it here.
                for j in range(index + 1, len(self._rows)):
                    if self._rows[j][0] == key:
                        self._remove_row(j)
                        break
                self._insert_row(index, key, item, layout)
                continue
            if not isinstance(item, Control):
                continue
            old = old_layout_controls.get(item.name)
            widget = self._rows[index][1]
            binding = wc.get_binding(item.name)
            role_changed = (binding is not None
                            and binding.role.name != layout.role_of(item))
            if old is not None and old != item:
                if not update_widget(widget, old, item):
                    self._remove_row(index)
                    self._insert_row(index, key, item, layout)
                    continue
                label = wc.layout().labelForField(widget)
                caption = row_caption(item)
                if label is not None and caption is not None:
                    label.setText(caption)
            if role_changed:
                wc.unregister_widget(item.name)
                bind_control(wc, item, layout.role_of(item), widget, self._invoke_action)
        self._row_controls = dict(layout.controls)

    def _apply_visibility(self, layout: Layout) -> None:
        wc = self._widget_core
        rules = layout.visibility_rules()
        for trigger in self._visibility_triggers - set(rules):
            wc.unbind_visibility(trigger)
        for trigger, mapping in rules.items():
            wc.bind_visibility(trigger_port=trigger, mapping=mapping)
        self._visibility_triggers = set(rules)

    def _apply_ports(self, layout: Layout, is_output: bool) -> None:
        desired = layout.outputs if is_output else layout.inputs
        wanted = {spec.name: spec for spec in desired}
        live = list(self.outputs if is_output else self.inputs)

        stale = [p for p in live if p.name not in wanted]
        if stale:
            if not self._restoring_structure:
                for port in stale:
                    self._park_wires(port)
            self.remove_ports(stale, is_output=is_output)

        for spec in desired:
            port = self.find_port(spec.name, is_output=is_output)
            if port is None:
                port = (self.add_output if is_output else self.add_input)(
                    spec.name, spec.datatype, spec.description)
                self._unpark_wires(port)
            elif port.set_datatype(spec.datatype):
                self._drop_incompatible_wires(port)
                self._unpark_wires(port)      # a wire parked by an earlier retype

    # ── wire parking ────────────────────────────────────────────────

    def _park_wires(self, port: Any) -> None:
        peers: List[Tuple[Any, str]] = []
        for trace in list(port.connected_traces):
            peer_port = trace.target if port.is_output else trace.source
            if peer_port is None or peer_port.node is None:
                continue
            peers.append((weakref.ref(peer_port.node), peer_port.name))
        if peers:
            self._parked_wires[(port.is_output, port.name)] = peers
            log.info("%s: shape change removed port %r and %d connection(s); "
                     "they return if the port does", type(self).__name__,
                     port.name, len(peers))

    def _unpark_wires(self, port: Any) -> None:
        peers = self._parked_wires.pop((port.is_output, port.name), None)
        scene = self.scene()
        if not peers or scene is None:
            return
        still_parked: List[Tuple[Any, str]] = []
        for ref, peer_name in peers:
            peer = ref()
            if peer is None or not shiboken6.isValid(peer) or peer.scene() is not scene:
                continue            # the other node is gone: forget the wire
            peer_port = peer.find_port(peer_name, is_output=not port.is_output)
            if peer_port is None:
                continue
            src, dst = (port, peer_port) if port.is_output else (peer_port, port)
            if dst.connected_traces:
                continue            # the input was rewired meanwhile: leave it
            if not PortUtils.are_compatible(src, dst, check_existing=False):
                still_parked.append((ref, peer_name))   # maybe a later type fits
                continue
            ConnectionFactory.create(scene, src, dst, validate=False, trigger_compute=True)
        if still_parked:
            self._parked_wires[(port.is_output, port.name)] = still_parked

    def _drop_incompatible_wires(self, port: Any) -> None:
        """After a retype, cut (and park) wires the new type cannot carry."""
        for trace in list(port.connected_traces):
            src, dst = trace.source, trace.target
            if src is None or dst is None:
                continue
            if PortUtils.are_compatible(src, dst, check_existing=False):
                continue
            peer = dst if port.is_output else src
            self._parked_wires.setdefault((port.is_output, port.name), []).append(
                (weakref.ref(peer.node), peer.name))
            ConnectionFactory.remove(trace, trigger_compute=True)

    # ── persistence ─────────────────────────────────────────────────

    def get_state(self) -> Dict[str, Any]:
        state = super().get_state()
        if self._structure.dynamic:
            state["structure"] = {"facts": dict(self._structure.facts)}
        extra = self.logic.get_state()
        if extra:
            state["logic_state"] = extra
        histories = {}
        for name in history_keeps(self.layout.controls):
            widget = self._widget_core.get_widget(name)
            recent = widget.history() if hasattr(widget, "history") else []
            if recent:
                histories[name] = recent
        if histories:
            state["path_history"] = histories
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        if not self._structure.dynamic:
            super().restore_state(state)
        else:
            self._restoring_structure = True
            try:
                layout = self._structure.restore(self._structure.saved_facts(state))
                # Shape first, so every saved control has a binding to land in…
                self._apply_layout(layout)
                super().restore_state(state)
                # …then reconcile the ports Node.restore_state rebuilt from the
                # file's port list (an older file may list a different set).
                self._apply_layout(layout)
            finally:
                self._restoring_structure = False
        if "logic_state" in state:
            self.logic.set_state(state["logic_state"])
        for name, recent in histories_from_state(state, history_keeps(self.layout.controls)).items():
            widget = self._widget_core.get_widget(name)
            if hasattr(widget, "set_history"):
                widget.set_history(recent)

    # ── teardown ────────────────────────────────────────────────────

    def cleanup(self) -> None:
        self._parked_wires.clear()
        self._parked_values.clear()
        execution = type(self).node_definition.execution
        if execution.is_threaded or execution.is_process:
            self.cancel_compute()
        try:
            self.logic.cleanup()
        except Exception:
            log.exception("%s: definition cleanup failed", type(self).__name__)
        try:
            self.spec_display.disconnect(self._apply_display)
        except (RuntimeError, TypeError):
            pass
        wc = self._widget_core
        if wc is not None:
            for binding in wc.bindings().values():
                hook = getattr(binding.widget, "cleanup", None)
                if callable(hook):
                    try:
                        hook()
                    except RuntimeError:
                        pass
        super().cleanup()  # MUST be last (§14)


class SpecActiveNode(_SpecHostMixin, ActiveNode):  # noqa: WV101, WV103 — abstract; see canvas_class()
    """Canvas base for ``Execution.ACTIVE`` definitions."""
    spec_display = Signal(str, object)


class SpecManualNode(_SpecHostMixin, ManualNode):  # noqa: WV101, WV103
    """Canvas base for ``Execution.MANUAL`` definitions."""
    spec_display = Signal(str, object)


class SpecThreadedNode(_SpecHostMixin, ThreadedNode):  # noqa: WV101, WV103
    """Canvas base for ``Execution.THREADED`` definitions."""
    spec_display = Signal(str, object)


class SpecThreadedManualNode(_SpecHostMixin, ThreadedManualNode):  # noqa: WV101, WV103
    """Canvas base for ``Execution.THREADED_MANUAL`` definitions."""
    spec_display = Signal(str, object)


class _SpecProcessMixin:
    """A process definition on the canvas (``Execution.PROCESS*``, C2): the
    multiprocess node machinery ships ``compute`` -- the definition's, on a
    fresh instance in the worker (``process_pool.definition_compute``,
    set per class by :func:`canvas_class`) -- and the worker's ``ctx``
    calls come back as preview frames: displays here, progress and
    streamed outputs as the multiprocess node shows them."""

    def _on_intermediate_result(self, results: object) -> None:
        if isinstance(results, dict) and "_display" in results:
            if getattr(self, "_is_computing", False) and isinstance(results["_display"], dict):
                for name, value in results["_display"].items():
                    self._apply_display(name, value)
            results = {k: v for k, v in results.items() if k != "_display"}
            if not results:
                return
        super()._on_intermediate_result(results)


class SpecProcessNode(_SpecProcessMixin, _SpecHostMixin,  # noqa: WV101, WV103
                      MultiprocessingNode):
    """Canvas base for ``Execution.PROCESS`` definitions."""
    spec_display = Signal(str, object)


class SpecProcessManualNode(_SpecProcessMixin, _SpecHostMixin,  # noqa: WV101, WV103
                            MultiprocessingManualNode):
    """Canvas base for ``Execution.PROCESS_MANUAL`` definitions."""
    spec_display = Signal(str, object)


_BASES: Dict[Execution, type] = {
    Execution.ACTIVE: SpecActiveNode,
    Execution.MANUAL: SpecManualNode,
    Execution.THREADED: SpecThreadedNode,
    Execution.THREADED_MANUAL: SpecThreadedManualNode,
    Execution.PROCESS: SpecProcessNode,
    Execution.PROCESS_MANUAL: SpecProcessManualNode,
}

_CLASS_ATTR = "_weave_canvas_class"


def canvas_class(defn: Type[NodeDef]) -> type:
    """The canvas node class for *defn* — generated once, then cached on *defn*.

    Cached on the definition object itself (not by name), so a hot
    reload, which re-executes the module and creates a *new* definition
    class, gets a new canvas class too.
    """
    cached = defn.__dict__.get(_CLASS_ATTR)
    if cached is not None:
        return cached

    namespace: Dict[str, Any] = dict(defn.metadata())
    namespace.update({
        "node_definition": defn,
        "__module__": defn.__module__,
        "__qualname__": defn.__qualname__,
        "__doc__": defn.__doc__,
    })
    if defn.execution.is_process:
        # What the worker runs: picklable, by reference to the definition.
        from functools import partial
        from weave.engine.process_pool import definition_compute
        namespace["compute"] = staticmethod(partial(definition_compute, defn))
    cls = type(defn.__name__, (_BASES[defn.execution],), namespace)
    setattr(defn, _CLASS_ATTR, cls)
    return cls

