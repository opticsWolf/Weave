# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: Apache-2.0

Mixin for managing widget mirrors with flicker reduction.
"""
from __future__ import annotations

import logging
from typing import Any, Dict, Optional, TYPE_CHECKING

from PySide6.QtCore import QObject, QMetaObject, Qt, Signal, Slot, QTimer
from PySide6.QtWidgets import QWidget, QFormLayout, QLabel, QFrame

if TYPE_CHECKING:
    from weave.node.node_core import Node
    from weave.widgetcore.widgetcore_port_models import WidgetBinding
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

from weave.widgetcore.widgetcore_adapter import generic_get, generic_set
from weave.panel.mirror_contracts import (
    MirrorContract,
    resolve_mirror_contract,
    wire_action_proxy,
    wire_display_properties,
)

log = logging.getLogger("NodePanel")

# Sentinel used to distinguish "caller did not pass label_text" from
# "caller explicitly passed None".
_UNSET = object()


class MirrorManagerMixin:
    """
    Mixin responsible for creating mirror widgets and managing their lifecycle.
    Includes atomic UI update logic to prevent layout flicker during batch changes.
    """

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
            QTimer.singleShot(0, lambda: self.setUpdatesEnabled(True) if hasattr(self, "setUpdatesEnabled") else None)

    def _build_mirrors(self) -> None:
        """
        Create mirror widgets by walking the source form row-by-row.
        
        Iterates through the Node's WidgetCore layout, identifies bindings,
        and constructs corresponding mirror widgets in the panel's form.
        Handles both standard field rows and custom decorative/spanning widgets.
        """
        self._debounce_updates()
        
        wc = getattr(self._node, "_widget_core", None)
        if wc is None:
            return

        if hasattr(self, '_placeholder'):
            self._placeholder.hide()
            self._placeholder.setParent(None)

        src_layout = wc.layout()
        
        # Fallback for non-FormLayouts
        if not isinstance(src_layout, QFormLayout):
            for port_name, binding in wc.bindings().items():
                self._add_mirror_for_binding(port_name, binding)
            return

        bindings = wc.bindings()
        widget_to_port = {id(b.widget): pn for pn, b in bindings.items()}

        for row in range(src_layout.rowCount()):
            span_item = src_layout.itemAt(row, QFormLayout.ItemRole.SpanningRole)
            lbl_item = src_layout.itemAt(row, QFormLayout.ItemRole.LabelRole)
            fld_item = src_layout.itemAt(row, QFormLayout.ItemRole.FieldRole)

            # --- Spanning row handling ---
            if span_item is not None:
                sw = span_item.widget()
                if sw is None:
                    continue
                
                port_name = widget_to_port.get(id(sw))
                if port_name is not None:
                    binding = bindings.get(port_name)
                    if binding is not None:
                        self._add_mirror_for_binding(port_name, binding)
                    continue

                # Clone custom decorative elements using MirrorContract
                contract = resolve_mirror_contract(sw)
                if contract is not None and hasattr(contract, 'clone') and callable(contract.clone):
                    try:
                        clone = contract.clone(sw, None) 
                        if clone is not None:
                            self._form.addRow(clone)
                        continue
                    except Exception as exc:
                        log.warning(f"Failed to clone decorative widget {type(sw).__name__}: {exc}")

                # Fallback: Clone native decorative elements
                if isinstance(sw, QLabel):
                    clone = QLabel(sw.text())
                    clone.setAlignment(sw.alignment())
                    clone.setWordWrap(sw.wordWrap())
                    self._form.addRow(clone)
                elif isinstance(sw, QFrame) and sw.frameShape() in (QFrame.Shape.HLine, QFrame.Shape.VLine):
                    sep = QFrame()
                    sep.setFrameShape(sw.frameShape())
                    sep.setFrameShadow(sw.frameShadow())
                    self._form.addRow(sep)
                continue

            # --- Label + Field row handling ---
            fld_w = fld_item.widget() if fld_item is not None else None
            if fld_w is None:
                continue
            
            port_name = widget_to_port.get(id(fld_w))
            if port_name is None:
                continue
                
            binding = bindings.get(port_name)
            if binding is None:
                continue

            # Discover label text
            label_text = None
            if lbl_item is not None:
                lbl_w = lbl_item.widget()
                if isinstance(lbl_w, QLabel):
                    label_text = lbl_w.text()

            self._add_mirror_for_binding(port_name, binding, label_text=label_text)

    def _add_mirror_for_binding(
        self,
        port_name: str,
        binding: "WidgetBinding",
        label_text: Any = _UNSET,
    ) -> None:
        """
        Create a single mirror widget, add it to the form, and wire signals.
        
        Args:
            port_name: Unique identifier for the bound port.
            binding: Source WidgetBinding containing metadata and references.
            label_text: Optional explicit label text. Falls back to source discovery.
        """
        mirror = self._create_mirror(binding)
        if mirror is None:
            return

        self._mirrors[port_name] = mirror
        mirror.setEnabled(binding.widget.isEnabled())

        # Sync initial value
        wc = getattr(self._node, "_widget_core", None)
        if wc is not None:
            value = wc.get_port_value(port_name)
            if value is not None:
                self._set_mirror_value(mirror, value)

        # Resolve label text
        if label_text is _UNSET:
            label_text = self._discover_label_text(binding.widget)

        if label_text is not None:
            label = QLabel(label_text)
            self._mirror_labels[port_name] = label
            self._form.addRow(label, mirror)
        else:
            self._form.addRow(mirror)

        # Sync initial visibility
        visible = binding.widget.isVisible()
        if not visible:
            mirror.hide()
            label_w = self._mirror_labels.get(port_name)
            if label_w is not None:
                label_w.hide()

        # Connect signals
        self._connect_mirror_signal(port_name, mirror, binding)

    def _tear_down_mirrors(self) -> None:
        """Remove all mirror widgets and disconnect their signals safely."""
        self._debounce_updates()
        
        for port_name in list(self._mirror_connections):
            mirror = self._mirrors.get(port_name)
            if mirror is not None:
                self._disconnect_mirror_signal(port_name, mirror)

        self._mirror_connections.clear()

        # Cleanup widgets
        for mirror in self._mirrors.values():
            try:
                mirror.setParent(None)
                mirror.deleteLater()
            except RuntimeError:
                pass
        
        for label in self._mirror_labels.values():
            try:
                label.setParent(None)
                label.deleteLater()
            except RuntimeError:
                pass
        
        self._mirrors.clear()
        self._mirror_labels.clear()

        # Clear form layout items (except placeholder if it exists)
        while self._form.count():
            item = self._form.takeAt(0)
            w = item.widget()
            if w is not None and hasattr(self, '_placeholder') and w is not self._placeholder:
                w.setParent(None)
                w.deleteLater()

    def _create_mirror(self, binding: "WidgetBinding") -> Optional[QWidget]:
        """
        Instantiate a mirror widget for the given binding based on contracts.
        
        Args:
            binding: WidgetBinding describing the source widget and port.
            
        Returns:
            A cloned QWidget mirror, or None if no contract is found.
        """
        original = binding.widget
        orig_type = type(original)
        
        # 1. Panel-local custom contract
        contract = self._custom_contracts.get(orig_type)
        
        # 2. Global resolution
        if contract is None:
            contract = resolve_mirror_contract(original)

        if contract is None:
            log.debug(
                f"No mirror contract for widget type {orig_type.__name__} "
                f"(port '{binding.port_name}'). Skipping."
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
        
        Args:
            port_name: Unique identifier for the bound port.
            mirror: The generated mirror widget instance.
            binding: The source WidgetBinding containing metadata and references.
        """
        contract = getattr(mirror, "_weave_contract", None)
        if contract is None:
            return

        original = binding.widget
        connections = []

        # 1. Value sync (Mirror -> Node)
        if contract.value_signal:
            sig = getattr(mirror, contract.value_signal, None)
            if sig is not None:
                wc = getattr(self._node, "_widget_core", None)
                if wc is not None:
                    read_fn = contract.read_value or generic_get

                    def _on_mirror_edited(*_args, _pn=port_name, _m=mirror, _wc=wc, _read=read_fn):
                        value = _read(_m)
                        # Auto-dispatch handles downstream propagation via port_value_written.
                        _wc.apply_port_value(_pn, value, user_edit=True)

                    sig.connect(_on_mirror_edited)
                    connections.append((sig, _on_mirror_edited))

        # 2. Action proxy (Mirror -> Node)
        action_pairs = wire_action_proxy(contract, original, mirror)
        for sig, slot in action_pairs:
            connections.append((sig, slot))

        # 3. Display properties (Node -> Mirror)
        display_pairs = wire_display_properties(contract, original, mirror)
        for sig, slot in display_pairs:
            connections.append((sig, slot))

        # 4. Model / View Sync features
        if getattr(contract, "shared_model", False) and wire_shared_model is not None:
            wire_shared_model(contract, original, mirror)
            
        if getattr(contract, "sync_selection", False) and wire_selection_sync is not None:
            sel_forwarders = wire_selection_sync(contract, original, mirror)
            if sel_forwarders and len(sel_forwarders) >= 2:
                src_sel = getattr(original, "selectionModel", lambda: None)()
                mir_sel = getattr(mirror, "selectionModel", lambda: None)()
                if src_sel and mir_sel:
                    connections.append((src_sel.selectionChanged, sel_forwarders[0]))
                    connections.append((mir_sel.selectionChanged, sel_forwarders[1]))

        if getattr(contract, "view_state_sync", ()) and wire_view_state_sync is not None:
            view_forwarders = wire_view_state_sync(contract, original, mirror)
            for f in view_forwarders:
                connections.append(f)

        self._mirror_connections[port_name] = connections

    def _disconnect_mirror_signal(self, port_name: str, mirror: QWidget) -> None:
        """Disconnect all bound signals for a specific mirror port."""
        connections = self._mirror_connections.pop(port_name, [])
        for item in connections:
            if isinstance(item, tuple) and len(item) == 2:
                sig, slot = item
                try:
                    sig.disconnect(slot)
                except (RuntimeError, TypeError):
                    pass

    @Slot(str)
    def _on_widget_registered(self, port_name: str) -> None:
        """WidgetCore registered a new widget — add a mirror for it atomically."""
        self._debounce_updates()
        if port_name in self._mirrors:
            return
        
        wc = getattr(self._node, "_widget_core", None)
        if wc is None:
            return
            
        binding = wc.get_binding(port_name)
        if binding is None:
            return

        if hasattr(self, '_placeholder') and self._placeholder.parent() is self._body:
            self._placeholder.hide()
            self._placeholder.setParent(None)

        self._add_mirror_for_binding(port_name, binding)

    @Slot(str)
    def _on_widget_unregistered(self, port_name: str) -> None:
        """WidgetCore unregistered a widget — remove its mirror atomically."""
        self._debounce_updates()
        mirror = self._mirrors.pop(port_name, None)
        if mirror is None:
            return

        self._disconnect_mirror_signal(port_name, mirror)
        label = self._mirror_labels.pop(port_name, None)

        # Remove row from form
        for row in range(self._form.rowCount()):
            field_item = self._form.itemAt(row, QFormLayout.ItemRole.FieldRole)
            if field_item is not None and field_item.widget() is mirror:
                self._form.removeRow(row)
                break
        
        # Cleanup widgets
        try:
            mirror.setParent(None)
            mirror.deleteLater()
        except RuntimeError:
            pass
            
        if label is not None:
            try:
                label.setParent(None)
                label.deleteLater()
            except RuntimeError:
                pass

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
        """A cosmetic display update occurred bypassing eval — update mirror.
        
        Bridges the gap where WidgetCore.push_display() uses blockSignals(True) 
        to prevent graph-side effects. Ensures dock panels receive cosmetic 
        updates without triggering undo fences or downstream evaluation.
        """
        mirror = self._mirrors.get(port_name)
        if mirror is not None:
            self._set_mirror_value(mirror, value)

    def _set_mirror_value(self, mirror: QWidget, value: Any) -> None:
        """
        Write *value* into *mirror* with signals blocked to prevent feedback loops.
        
        Args:
            mirror: The target mirror widget.
            value: The new value to apply.
        """
        contract = getattr(mirror, "_weave_contract", None)
        read_fn  = (contract.read_value  if contract else None) or generic_get
        write_fn = (contract.write_value if contract else None) or generic_set
    
        # Dedup: don't echo a value the mirror already holds.
        try:
            if read_fn(mirror) == value:
                return
        except Exception:
            pass  # Read failure is not a write blocker.
    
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
        
        Args:
            widget: The field widget to find the label for.
            
        Returns:
            The label text string, or None if not found.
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
