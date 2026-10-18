# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: LGPL-3.0-only

Mixin for managing widget mirrors with flicker reduction.

On a canvas on the engine (``WEAVE_RUST_CANVAS=1 WEAVE_RUST_UNDO=1``) the
panel's mirrors are one surface of ``weave_core::bindings`` (R5e,
``weave.canvas.rust_bindings``): edits are admitted by the core, presses
are forwarded through it, and what the mirrors show arrives as the core's
events. Elsewhere the panel follows the node's ``WidgetCore`` directly.
"""
from __future__ import annotations

import logging
import weakref
from typing import Any, Dict, Optional, TYPE_CHECKING, Tuple

from PySide6.QtCore import QObject, Qt, Slot, QTimer
from PySide6.QtWidgets import QWidget, QFormLayout, QLabel, QFrame, QVBoxLayout

if TYPE_CHECKING:
    from weave.widgetcore.port_models import WidgetBinding
    from weave.panel.mirror_contracts import MirrorContract

# Graceful degradation for Model/View sync features
try:
    from weave.panel.mirror_contracts import (
        wire_shared_model,
        wire_selection_sync,
        wire_view_state_sync,
    )
except ImportError:
    wire_shared_model = None
    wire_selection_sync = None
    wire_view_state_sync = None

from weave.widgetcore.adapter import generic_get, generic_set
from weave.panel.mirror_contracts import (
    MirrorContract,
    disconnect_pairs,
    resolve_mirror_contract,
    wire_action_proxy,
    wire_display_properties,
    wire_view_setup,
)

log = logging.getLogger("NodePanel")



class MirrorManagerMixin:
    """
    Mixin responsible for creating mirror widgets and managing their lifecycle.
    Includes atomic UI update logic to prevent layout flicker during batch changes.
    """

    def __init__(self, *args: Any, **kwargs: Any) -> None:
        super().__init__(*args, **kwargs)
        self._mirrors: Dict[str, QWidget] = {}
        self._mirror_labels: Dict[str, QLabel] = {}
        self._mirror_connections: Dict[str, list[Tuple[QObject, Any]]] = {}
        self._custom_contracts: Dict[type, MirrorContract] = {}
        # Reconcile state (see weave/panel/mirror_reconcile.py).
        self._mirror_extras: Dict[int, Tuple[Any, Any]] = {}
        self._mirror_dropped: Dict[int, Any] = {}
        self._reconcile_pending = False
        # The bindings surface the mirrors render (R5e), or None.
        self._surface: Any = None

    def _park_placeholder(self) -> None:
        """Take the placeholder out of the body, keeping it owned by the panel.

        It used to be parked on nothing (``setParent(None)``), which makes
        it a top-level widget owned by Python alone -- free to be deleted
        before the panel (at shutdown, the panel's attributes go first),
        after which the next teardown raised on a dead QLabel.
        """
        self._placeholder.hide()
        self._placeholder.setParent(self)

    def _debounce_updates(self) -> None:
        """
        Suppress UI repaints until the end of the current event loop cycle.

        Prevents layout thrashing and visual flicker when multiple widgets
        are registered, unregistered, or updated in rapid succession.
        """
        if not hasattr(self, "setUpdatesEnabled"):
            return
        if self.updatesEnabled():
            self.setUpdatesEnabled(False)
            # self as context: Qt drops the call if the panel dies first.
            QTimer.singleShot(0, self, lambda: self.setUpdatesEnabled(True))

    # --------------------------------------------------------------------- #
    #  Mirror builders
    # --------------------------------------------------------------------- #
    def _build_mirrors(self) -> None:
        """Build the panel's mirrors for the bound node, in the node's order.

        Walks the source ``WidgetCore`` layout — form, grid or box, nested
        layouts, splitters, group boxes and plain containers — through
        :class:`~weave.panel.mirror_reconcile.MirrorReconciler`.  The same
        pass, scheduled after a node changes shape, moves the existing
        mirrors instead of rebuilding them.
        """
        self._reconcile_pending = False
        self._open_surface()
        self._run_mirror_reconcile()

    # --------------------------------------------------------------------- #
    #  The bindings surface (R5e)
    # --------------------------------------------------------------------- #
    def _open_surface(self) -> None:
        """Open the mirrors' surface on the bound node, when its canvas
        runs on the engine. ``None`` keeps the direct path."""
        self._close_surface()
        node = self._node
        if node is None or getattr(self, "_group_view", None) is not None:
            return
        from weave.canvas.rust_bindings import for_node
        bindings = for_node(node)
        if bindings is not None:
            self._surface = bindings.open(node, self._on_surface_event)

    def _close_surface(self) -> None:
        surface, self._surface = getattr(self, "_surface", None), None
        if surface is not None:
            surface.close()

    def _on_surface_event(self, ev: Dict[str, Any]) -> None:
        """Render one event of the core for this panel's surface."""
        kind = ev["type"]
        if kind in ("value", "display"):
            mirror = self._mirrors.get(ev["name"])
            if mirror is not None:
                self._set_mirror_value(mirror, ev["value"])
        elif kind == "stream":
            mirror = self._mirrors.get(ev["port"])
            if mirror is not None:
                self._set_mirror_value(mirror, ev["value"])
        elif kind == "ui":
            self._apply_ui(ev["name"], ev["visible"], ev["enabled"])
        elif kind == "rebuild":
            # Drop at once the mirrors whose control went (they must not
            # write to it); place and order the rest in one coalesced pass.
            wc = getattr(self._node, "_widget_core", None)
            bound = wc.bindings() if wc is not None else {}
            for port in [p for p in self._mirrors if p not in bound]:
                self._drop_bound_mirror(port)
            self._schedule_mirror_reconcile()
        elif kind == "closed":
            self._surface = None

    def _apply_ui(self, port_name: str, visible: bool, enabled: bool) -> None:
        """A control's flags as the core holds them, on its mirror and caption."""
        from weave.panel.mirror_reconcile import _set_visible
        mirror = self._mirrors.get(port_name)
        label = self._mirror_labels.get(port_name)
        if mirror is None and label is None:
            return
        self._debounce_updates()
        for widget in (mirror, label):
            if widget is not None:
                _set_visible(widget, visible)
        if mirror is not None:
            mirror.setEnabled(enabled)

    def _write_from_mirror(self, port_name: str, mirror: QWidget, value: Any) -> None:
        """A user edit in a mirror, onto the node.

        Through the surface: the core admits it (or the mirror goes back to
        the node's value), the node's widget takes it -- recorded by the
        undo manager as a widget edit -- and the core shows it on every
        other surface. Without one: straight onto the node's widget.
        """
        wc = getattr(self._node, "_widget_core", None)
        if wc is None:
            return
        surface = getattr(self, "_surface", None)
        if surface is not None and not surface.admit(port_name):
            try:
                self._set_mirror_value(mirror, wc.get_port_value(port_name))
            except Exception:  # noqa: BLE001
                pass
            return
        wc.apply_port_value(port_name, value, user_edit=True)
        if surface is not None:
            surface.wrote(port_name, value)

    def _forward_action(self, port_name: str, source: QWidget,
                        contract: MirrorContract, args: Tuple[Any, ...]) -> None:
        """A press in a mirror: through the surface, or -- if it has gone
        since the button was wired -- straight onto the node's widget."""
        surface = getattr(self, "_surface", None)
        if surface is not None:
            surface.invoke(port_name, args)
            return
        from weave.panel.mirror_contracts import action_invoker_for
        invoker = action_invoker_for(contract)
        if invoker is not None:
            try:
                invoker(source, args)
            except Exception as e:  # noqa: BLE001 - as wire_action_proxy
                log.error(f"Action proxy invocation failed on source {type(source).__name__}: {e}")

    def _schedule_mirror_reconcile(self, *_args: Any) -> None:
        """Re-sync the mirrors with the node at the end of this event-loop turn.

        Coalesces bursts — a reshape registers and unregisters many widgets
        — into one pass, run before anything is painted.
        """
        if self._reconcile_pending or self._node is None:
            return
        self._reconcile_pending = True
        # self as context: Qt drops the call if the panel dies first.
        QTimer.singleShot(0, self, self._flush_mirror_reconcile)

    def _flush_mirror_reconcile(self) -> None:
        if not self._reconcile_pending:
            return
        self._reconcile_pending = False
        if self._node is not None:
            self._run_mirror_reconcile()

    def _run_mirror_reconcile(self) -> None:
        """One reconcile pass, with the panel's painting suspended."""
        from weave.panel.mirror_reconcile import MirrorReconciler
        if getattr(self, "_group_view", None) is not None:
            return          # a group's body is its members' panels
        suspend = hasattr(self, "setUpdatesEnabled") and self.updatesEnabled()
        if suspend:
            self.setUpdatesEnabled(False)
        try:
            MirrorReconciler(self).run()
        finally:
            if suspend:
                self.setUpdatesEnabled(True)

    def _drop_bound_mirror(self, port_name: str) -> None:
        """Disconnect and delete one bound mirror and its caption."""
        mirror = self._mirrors.pop(port_name, None)
        if mirror is not None:
            self._disconnect_mirror_signal(port_name, mirror)
        for widget in (mirror, self._mirror_labels.pop(port_name, None)):
            if widget is None:
                continue
            try:
                widget.hide()
                widget.setParent(None)
                widget.deleteLater()
            except RuntimeError:
                pass

    def _clone_decorative_widget(self, sw: QWidget) -> Optional[QWidget]:
        """
        Clone a decorative widget using MirrorContract or native fallbacks.
        """
        contract = resolve_mirror_contract(sw)
        if contract is not None and hasattr(contract, 'clone') and callable(contract.clone):
            try:
                clone = contract.clone(sw, None)
                if clone is not None:
                    return clone
            except Exception as exc:
                log.warning(f"Failed to clone decorative widget {type(sw).__name__}: {exc}")

        # Native fallbacks
        if isinstance(sw, QLabel):
            clone = QLabel(sw.text())
            clone.setAlignment(sw.alignment())
            clone.setWordWrap(sw.wordWrap())
            return clone
        elif isinstance(sw, QFrame) and sw.frameShape() in (QFrame.Shape.HLine, QFrame.Shape.VLine):
            sep = QFrame()
            sep.setFrameShape(sw.frameShape())
            sep.setFrameShadow(sw.frameShadow())
            return sep

        # Dropped.  A leaf is decoration nobody misses; a container takes
        # its subtree with it -- a tab widget or a scroll area, say -- so
        # that is worth a warning.  (The reconciler asks once per widget.)
        children = sw.findChildren(QWidget)
        if children:
            wc = getattr(self._node, "_widget_core", None)
            bindings = wc.bindings() if wc is not None else {}
            bound = sorted(pn for pn, b in bindings.items()
                           if sw.isAncestorOf(b.widget))
            log.warning(
                f"No mirror for {type(sw).__name__} on "
                f"'{self._node_log_title()}'; its {len(children)} child "
                f"widget(s) are left out of the panel"
                + (f"; bound port(s) {', '.join(bound)} are shown at its end."
                   if bound else ".")
            )
        return None

    def _node_log_title(self) -> str:
        """The bound node's title for log lines (NodeBindingMixin's, if any)."""
        node = self._node
        if node is None:
            return "?"
        title = getattr(self, "_node_title", None)
        return title(node) if title is not None else type(node).__name__

    def _tear_down_mirrors(self) -> None:
        """Remove all mirror widgets, layout, and disconnect signals safely."""
        self._debounce_updates()
        self._close_surface()

        for port_name in list(self._mirror_connections):
            mirror = self._mirrors.get(port_name)
            if mirror is not None:
                self._disconnect_mirror_signal(port_name, mirror)

        # Extract placeholder before destruction
        if hasattr(self, '_placeholder'):
            self._park_placeholder()

        # Safe obliteration of old layout and all C++ children
        old_layout = self._body.layout()
        if old_layout is not None:
            dummy = QWidget()
            dummy.setLayout(old_layout)
            dummy.deleteLater()

        for _src, clone in self._mirror_extras.values():
            try:
                clone.setParent(None)
                clone.deleteLater()
            except RuntimeError:
                pass
        self._mirrors.clear()
        self._mirror_labels.clear()
        self._mirror_connections.clear()
        self._mirror_extras.clear()
        self._mirror_dropped.clear()
        self._reconcile_pending = False

        # Re-establish placeholder baseline
        layout = QVBoxLayout(self._body)
        layout.setContentsMargins(0, 0, 0, 0)
        if hasattr(self, '_placeholder'):
            layout.addWidget(self._placeholder)
            self._placeholder.show()

    def _create_mirror(self, binding: "WidgetBinding") -> Optional[QWidget]:
        """
        Instantiate a mirror widget for the given binding based on contracts.
        """
        original = binding.widget
        orig_type = type(original)

        # 1. Panel-local custom contract
        contract = self._custom_contracts.get(orig_type)

        # 2. Global resolution
        if contract is None:
            contract = resolve_mirror_contract(original)

        if contract is None:
            # A binding is structural: skipping one leaves the panel
            # without a control the node has, so say so (as a failed
            # clone does below) instead of logging at debug.
            log.warning(
                f"No mirror contract for widget type {orig_type.__name__} "
                f"(port '{binding.port_name}' on "
                f"'{self._node_log_title()}'); it is left out of the panel."
            )
            return None

        try:
            mirror = contract.clone(original, binding)
            mirror._weave_contract = contract  # Stash contract for later use
            return mirror
        except Exception as exc:
            log.warning(
                f"Mirror clone failed for {orig_type.__name__} "
                f"(port '{binding.port_name}'): {exc}"
            )
            return None

    def _connect_mirror_signal(
        self, port_name: str, mirror: QWidget, binding: "WidgetBinding"
    ) -> None:
        """
        Wire up value sync, actions, display properties, and advanced model/view features.
        """
        contract = getattr(mirror, "_weave_contract", None)
        if contract is None:
            return

        original = binding.widget
        connections = []
        # The slots hold the panel weakly: a mirror's connections must not
        # keep a closed panel alive.
        panel_ref = weakref.ref(self)

        # 1. Value sync (Mirror -> Node)
        if contract.value_signal:
            sig = getattr(mirror, contract.value_signal, None)
            if sig is not None:
                wc = getattr(self._node, "_widget_core", None)
                if wc is not None:
                    read_fn = contract.read_value or generic_get

                    def _on_mirror_edited(*_args, _pn=port_name, _m=mirror, _read=read_fn,
                                          _panel=panel_ref):
                        panel = _panel()
                        if panel is not None:
                            panel._write_from_mirror(_pn, _m, _read(_m))

                    sig.connect(_on_mirror_edited)
                    connections.append((sig, _on_mirror_edited))

        # 2. Action proxy (Mirror -> Node), through the surface when there
        #    is one: the core refuses a disabled button and forwards the rest.
        if wire_action_proxy is not None:
            forward = None
            if getattr(self, "_surface", None) is not None:
                def forward(args, _pn=port_name, _src=original, _c=contract, _panel=panel_ref):
                    panel = _panel()
                    if panel is not None:
                        panel._forward_action(_pn, _src, _c, args)
            action_pairs = wire_action_proxy(contract, original, mirror, forward=forward)
            for sig, slot in action_pairs:
                connections.append((sig, slot))

        # 3. Display properties (Node -> Mirror)
        if wire_display_properties is not None:
            display_pairs = wire_display_properties(contract, original, mirror)
            for sig, slot in display_pairs:
                connections.append((sig, slot))

        # 4. Model / View Sync features
        if getattr(contract, "shared_model", False) and wire_shared_model is not None:
            wire_shared_model(contract, original, mirror)
            # Edit triggers, delegates and header layout: after the model,
            # whose arrival resets the mirror's header sections.
            wire_view_setup(original, mirror)

        if getattr(contract, "sync_selection", False) and wire_selection_sync is not None:
            # Already (signal, slot) pairs — stored as-is.  They were once
            # re-wrapped as (signal, (signal, slot)), which teardown could
            # not disconnect, so every closed mirror left its forwarders
            # firing into a dead selection model.
            connections.extend(wire_selection_sync(contract, original, mirror))

        if getattr(contract, "view_state_sync", ()) and wire_view_state_sync is not None:
            view_forwarders = wire_view_state_sync(contract, original, mirror)
            for f in view_forwarders:
                connections.append(f)

        # 5. Context Menu Integration
        mirror.setContextMenuPolicy(Qt.ContextMenuPolicy.CustomContextMenu)

        def _on_context_menu(pos, _m=mirror, _b=binding):
            try:
                from weave.widgetcore.menus import build_for
                canvas = None
                if self._node is not None and hasattr(self._node, "scene"):
                    canvas = self._node.scene()
                menu = build_for(_m, _b, canvas)
                if menu is not None:
                    menu.exec(_m.mapToGlobal(pos))
            except ImportError:
                pass

        mirror.customContextMenuRequested.connect(_on_context_menu)
        connections.append((mirror.customContextMenuRequested, _on_context_menu))

        # Store connections for safe teardown
        self._mirror_connections[port_name] = connections

    def _disconnect_mirror_signal(self, port_name: str, mirror: QWidget) -> None:
        """Disconnect all bound signals for a specific mirror port."""
        disconnect_pairs(self._mirror_connections.pop(port_name, []))

    # --------------------------------------------------------------------- #
    #  Dynamic widget support
    # --------------------------------------------------------------------- #
    @Slot(str)
    def _on_widget_registered(self, port_name: str) -> None:
        """WidgetCore registered a widget — place its mirror where the node has it.

        Placement is left to a coalesced reconcile pass: when the signal
        fires the widget may not be in its final layout row yet, and a
        reshape registers several widgets (and adds captions, headings and
        separators that emit nothing) in one go.
        """
        self._schedule_mirror_reconcile()

    @Slot(str)
    def _on_widget_unregistered(self, port_name: str) -> None:
        """WidgetCore unregistered a widget — drop its mirror now, re-sync later.

        Dropping at once stops the mirror writing to a port that no longer
        exists; decorations that went with it go in the scheduled pass.
        """
        self._drop_bound_mirror(port_name)
        self._schedule_mirror_reconcile()

    @Slot()
    def _on_structure_changed(self) -> None:
        """The node rearranged its rows — re-sync order and decorations."""
        self._schedule_mirror_reconcile()

    @Slot(str, bool)
    def _on_widget_visibility_changed(self, port_name: str, visible: bool) -> None:
        """Sync visibility for a specific mirror row atomically."""
        self._debounce_updates()
        mirror = self._mirrors.get(port_name)
        if mirror is not None:
            mirror.setVisible(visible)

        label = self._mirror_labels.get(port_name)
        if label is not None:
            label.setVisible(visible)

    @Slot(str)
    def _on_node_value_changed(self, port_name: str) -> None:
        """A value changed inside the node — update the mirror."""
        mirror = self._mirrors.get(port_name)
        if mirror is None:
            return

        wc = getattr(self._node, "_widget_core", None)
        if wc is None:
            return

        value = wc.get_port_value(port_name)
        self._set_mirror_value(mirror, value)

    @Slot(str, object)
    def _on_node_streamed(self, port_name: str, value: Any) -> None:
        """A streaming preview flowed through the node — update mirror."""
        mirror = self._mirrors.get(port_name)
        if mirror is not None:
            self._set_mirror_value(mirror, value)

    @Slot(str, object)
    def _on_widget_display_pushed(self, port_name: str, value: Any) -> None:
        """A cosmetic display update occurred bypassing eval — update mirror."""
        mirror = self._mirrors.get(port_name)
        if mirror is not None:
            self._set_mirror_value(mirror, value)

    def _set_mirror_value(self, mirror: QWidget, value: Any) -> None:
        """
        Write *value* into *mirror* with signals blocked to prevent feedback loops.
        """
        contract = getattr(mirror, "_weave_contract", None)
        read_fn = (contract.read_value if contract else None) or generic_get
        write_fn = (contract.write_value if contract else None) or generic_set

        # Dedup: don't echo a value the mirror already holds.
        try:
            if read_fn(mirror) == value:
                return
        except Exception:
            pass

        was_blocked = mirror.signalsBlocked()
        mirror.blockSignals(True)
        try:
            write_fn(mirror, value)
        except Exception as exc:
            log.debug(f"Failed to set mirror value: {exc}")
        finally:
            mirror.blockSignals(was_blocked)

    @Slot(str, bool)
    def _on_port_enabled_changed(self, port_name: str, enabled: bool) -> None:
        """A widget inside the node was enabled/disabled — sync mirror state."""
        mirror = self._mirrors.get(port_name)
        if mirror is not None:
            mirror.setEnabled(enabled)

    def _discover_label_text(self, widget: QWidget) -> Optional[str]:
        """
        Look up the label for *widget* from the source QFormLayout.
        """
        wc = getattr(self._node, "_widget_core", None)
        if wc is None:
            return None

        layout = wc.layout()
        if not isinstance(layout, QFormLayout):
            return None

        lbl_w = layout.labelForField(widget)
        if lbl_w is None:
            return None

        if isinstance(lbl_w, QLabel):
            return lbl_w.text()

        text_fn = getattr(lbl_w, "text", None)
        return text_fn() if callable(text_fn) else None
