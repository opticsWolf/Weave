# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: LGPL-3.0-only

Mixin for managing widget mirrors with flicker reduction.
"""
from __future__ import annotations

import logging
from typing import Any, Dict, Optional, TYPE_CHECKING, Tuple

from PySide6.QtCore import QObject, Qt, Slot, QTimer
from PySide6.QtWidgets import QWidget, QFormLayout, QLabel, QFrame, QGridLayout, QVBoxLayout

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

    def __init__(self, *args: Any, **kwargs: Any) -> None:
        super().__init__(*args, **kwargs)
        self._mirrors: Dict[str, QWidget] = {}
        self._mirror_labels: Dict[str, QLabel] = {}
        self._mirror_connections: Dict[str, list[Tuple[QObject, Any]]] = {}
        self._custom_contracts: Dict[type, MirrorContract] = {}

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
        """
        Create mirror widgets by walking the source layout.
        Supports QFormLayout, QGridLayout, and generic fallback.
        """
        self._debounce_updates()

        wc = getattr(self._node, "_widget_core", None)
        if wc is None:
            return

        # Safely extract placeholder before nuking layout
        if hasattr(self, '_placeholder') and self._placeholder.parent() is self._body:
            self._park_placeholder()

        # Nuke existing layout using dummy reparenting
        old_layout = self._body.layout()
        if old_layout is not None:
            dummy = QWidget()
            dummy.setLayout(old_layout)
            dummy.deleteLater() # Flushes all C++ items safely

        src_layout = wc.layout()

        # Instantiate appropriate layout for this node
        if isinstance(src_layout, QGridLayout):
            layout = QGridLayout(self._body)
            layout.setContentsMargins(8, 8, 8, 8)
            layout.setSpacing(6)
            self._build_grid_mirrors(src_layout)
        elif isinstance(src_layout, QFormLayout):
            layout = QFormLayout(self._body)
            layout.setContentsMargins(8, 8, 8, 8)
            layout.setSpacing(6)
            self._build_form_mirrors(src_layout)
        else:
            # Fallback: flat list of bindings in a FormLayout
            layout = QFormLayout(self._body)
            layout.setContentsMargins(8, 8, 8, 8)
            layout.setSpacing(6)
            for port_name, binding in wc.bindings().items():
                self._add_mirror_for_binding(port_name, binding)

    def _build_grid_mirrors(self, src_layout: QGridLayout) -> None:
        """
        Walk a QGridLayout item-by-item and reconstruct it in the panel.
        Preserves row/column positions and spans.
        """
        dst_layout = self._body.layout()
        assert isinstance(dst_layout, QGridLayout)

        wc = getattr(self._node, "_widget_core", None)
        if wc is None:
            return

        bindings = wc.bindings()
        widget_to_port = {id(b.widget): pn for pn, b in bindings.items()}

        # Iterate over item count instead of rows/cols to avoid duplicate span processing
        for i in range(src_layout.count()):
            item = src_layout.itemAt(i)
            if item is None or item.widget() is None:
                continue

            sw = item.widget()
            row, col, row_span, col_span = src_layout.getItemPosition(i)

            port_name = widget_to_port.get(id(sw))
            if port_name is not None:
                binding = bindings.get(port_name)
                if binding is not None:
                    self._add_mirror_for_binding(
                        port_name, binding,
                        grid_row=row, grid_col=col,
                        row_span=row_span, col_span=col_span
                    )
                continue

            # --- Decorative / unregistered widget cloning ---
            clone = self._clone_decorative_widget(sw)
            if clone is not None:
                dst_layout.addWidget(clone, row, col, row_span, col_span)

    def _build_form_mirrors(self, src_layout: QFormLayout) -> None:
        """
        Original QFormLayout walk. Preserves label/field pairs and
        spanning decorative elements.
        """
        dst_layout = self._body.layout()
        assert isinstance(dst_layout, QFormLayout)

        wc = getattr(self._node, "_widget_core", None)
        if wc is None:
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

                clone = self._clone_decorative_widget(sw)
                if clone is not None:
                    dst_layout.addRow(clone)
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

            label_text = None
            if lbl_item is not None:
                lbl_w = lbl_item.widget()
                if isinstance(lbl_w, QLabel):
                    label_text = lbl_w.text()

            self._add_mirror_for_binding(port_name, binding, label_text=label_text)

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
        # its whole subtree with it -- a QSplitter, say, and any bound
        # widgets inside it -- so that is worth a warning.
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
                + (f", including bound port(s) {', '.join(bound)}."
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

    # --------------------------------------------------------------------- #
    #  Binding addition (layout-agnostic)
    # --------------------------------------------------------------------- #
    def _add_mirror_for_binding(
        self,
        port_name: str,
        binding: "WidgetBinding",
        label_text: Any = _UNSET,
        grid_row: Optional[int] = None,
        grid_col: Optional[int] = None,
        row_span: int = 1,
        col_span: int = 1,
    ) -> None:
        """
        Create a single mirror widget, add it to the form or grid, and wire signals.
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

        layout = self._body.layout()

        if isinstance(layout, QGridLayout):
            # Grid mode: add directly at the specified cell
            layout.addWidget(mirror, grid_row or 0, grid_col or 0, row_span, col_span)
        else:
            # Form mode: resolve label text and add as row
            if label_text is _UNSET:
                label_text = self._discover_label_text(binding.widget)

            if label_text is not None:
                label = QLabel(label_text)
                self._mirror_labels[port_name] = label
                layout.addRow(label, mirror)
            else:
                layout.addRow(mirror)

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
        """Remove all mirror widgets, layout, and disconnect signals safely."""
        self._debounce_updates()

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

        self._mirrors.clear()
        self._mirror_labels.clear()
        self._mirror_connections.clear()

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

        # 1. Value sync (Mirror -> Node)
        if contract.value_signal:
            sig = getattr(mirror, contract.value_signal, None)
            if sig is not None:
                wc = getattr(self._node, "_widget_core", None)
                if wc is not None:
                    read_fn = contract.read_value or generic_get

                    def _on_mirror_edited(*_args, _pn=port_name, _m=mirror, _wc=wc, _read=read_fn):
                        value = _read(_m)
                        _wc.apply_port_value(_pn, value, user_edit=True)

                    sig.connect(_on_mirror_edited)
                    connections.append((sig, _on_mirror_edited))

        # 2. Action proxy (Mirror -> Node)
        if wire_action_proxy is not None:
            action_pairs = wire_action_proxy(contract, original, mirror)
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
            self._park_placeholder()

        # Discover grid position if the source uses QGridLayout
        src_layout = wc.layout()
        grid_pos = None
        if isinstance(src_layout, QGridLayout):
            w = binding.widget
            idx = src_layout.indexOf(w)
            if idx >= 0:
                grid_pos = src_layout.getItemPosition(idx)

        if grid_pos is not None:
            row, col, rspan, cspan = grid_pos
            self._add_mirror_for_binding(
                port_name, binding,
                grid_row=row, grid_col=col,
                row_span=rspan, col_span=cspan
            )
        else:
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

        layout = self._body.layout()
        if isinstance(layout, QGridLayout):
            if label is not None:
                layout.removeWidget(label)
            layout.removeWidget(mirror)
        elif isinstance(layout, QFormLayout):
            for row in range(layout.rowCount()):
                field_item = layout.itemAt(row, QFormLayout.ItemRole.FieldRole)
                if field_item is not None and field_item.widget() is mirror:
                    layout.removeRow(row)
                    break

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
