# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

WidgetCore — central UI state manager for Weave nodes.
======================================================

Strict three-layer model:

* **Widget I/O semantics** live on the widget class via
  :class:`MirrorContract` (resolved by ``widgetcore_adapter``).
* **Per-binding integration** is governed by :class:`BindingPolicy`
  passed at ``register_widget`` time.  Defaults are role-derived.
* **Node integration** flows through ``set_node`` plus the standard
  ``on_ui_change`` / ``set_dirty`` / fence machinery on
  :class:`BaseControlNode`.

Eval-trigger dispatch is centralised here — nodes do **not** connect
to ``value_changed`` / ``port_value_written`` themselves.  Per-binding
debounce timers are owned by WidgetCore.
"""
from __future__ import annotations

from contextlib import contextmanager
from typing import Any, Dict, List, Optional, TYPE_CHECKING, Union

from PySide6.QtCore import Qt, Signal, QObject, QEvent, QTimer
from PySide6.QtWidgets import QWidget, QVBoxLayout, QLayout, QCheckBox, QRadioButton

from weave.logger import get_logger
from weave.stylemanager import StyleManager, StyleCategory
from weave.panel.mirror_contracts import resolve_mirror_contract

from .widgetcore_port_models import PortRole, WidgetBinding, PortDefinition
from .binding_policy import BindingPolicy, DEFAULT, TRANSIENT
from .widgetcore_adapter import (
    generic_get, generic_set,
    connect_change_signal, disconnect_change_signal,
)
from .widgetcore_proxy_mixin import ProxyMixin
from .widgetcore_theme_mixin import ThemeMixin

if TYPE_CHECKING:
    from weave.node.node_core import Node

log = get_logger("WidgetCore")

__all__ = ["WidgetCore"]


# Roles whose persisted value is recomputed on load — never restored from disk.
_TRANSIENT_ROLES = (PortRole.DISPLAY,)


def _default_policy_for_role(role: PortRole) -> BindingPolicy:
    """Resolve the default :class:`BindingPolicy` for a port role."""
    if role in _TRANSIENT_ROLES:
        return TRANSIENT
    return DEFAULT


class WidgetCore(QWidget, ProxyMixin, ThemeMixin):
    """Central widget container placed inside a node's body.

    Signals
    -------
    value_changed(str)
        User edited the registered widget.  Argument is *port_name*.
    port_value_written(str, object)
        Emitted (deferred to next tick) on every programmatic write via
        :meth:`apply_port_value`.
    port_enabled_changed(str, bool)
        Auto-disable on connect/disconnect.
    widget_registered(str) / widget_unregistered(str)
        Dynamic widget add/remove.  Dock panels listen.
    widget_visibility_changed(str, bool)
        Direct ``Show`` / ``Hide`` events on registered widgets.
        Parent-propagated visibility changes (e.g. node body collapsed
        on canvas) are intentionally ignored.
    """

    value_changed = Signal(str)
    port_value_written = Signal(str, object)
    port_enabled_changed = Signal(str, bool)
    widget_registered = Signal(str)
    widget_unregistered = Signal(str)
    widget_visibility_changed = Signal(str, bool)

    def __init__(
        self,
        layout: Optional[QLayout] = None,
        parent: Optional[QWidget] = None,
    ) -> None:
        super().__init__(parent)

        # Registry
        self._bindings: Dict[str, WidgetBinding] = {}
        self._widget_to_port: Dict[int, str] = {}
        self._suppress_depth: int = 0
        self._node_ref: Optional["Node"] = None

        # Layout
        if layout is None:
            layout = QVBoxLayout()
            layout.setContentsMargins(4, 4, 4, 4)
            layout.setSpacing(4)
        self.setLayout(layout)

        self.setAutoFillBackground(False)

        # StyleManager subscription
        sm = StyleManager.instance()
        sm.register(self, StyleCategory.NODE)
        self._apply_container_background()

        # Deferred proxy patching
        QTimer.singleShot(0, self._deferred_proxy_setup)

        # Content-change coalescing
        self._layout_notify_enabled: bool = False
        self._content_change_pending: bool = False

        # ── Policy-driven eval dispatch ──────────────────────────────
        # Auto-connect: nodes never wire these themselves.
        self.value_changed.connect(self._dispatch_user_edit)
        self.port_value_written.connect(self._dispatch_programmatic_write)

    def _deferred_proxy_setup(self) -> None:
        if self._patch_parent_proxy():
            self._apply_full_proxy_theme()
            self._layout_notify_enabled = True

    @contextmanager
    def suppress_signals(self):
        """Suppress ``value_changed`` emissions for the duration of the block."""
        self._suppress_depth += 1
        try:
            yield
        finally:
            self._suppress_depth -= 1

    # ══════════════════════════════════════════════════════════════════
    # Widget Registration & Lifecycle
    # ══════════════════════════════════════════════════════════════════

    def register_widget(
        self,
        port_name: str,
        widget: QWidget,
        *,
        role: Optional[Union[str, PortRole]] = None,
        datatype: Optional[str] = None,
        default: Any = None,
        description: str = "",
        policy: Optional[BindingPolicy] = None,
        add_to_layout: bool = True,
    ) -> None:
        """Register *widget* as the UI element for *port_name*.

        Parameters
        ----------
        port_name : str
            Unique within this core.
        widget : QWidget
            The Qt widget.  I/O is delegated to its
            :class:`MirrorContract` (or built-in adapter fallback).
        role, datatype, default, description :
            Standard port attributes.  ``role`` and ``datatype`` fall
            back to the widget's :class:`MirrorContract` defaults if
            ``None``.
        policy : BindingPolicy, optional
            Per-binding integration policy.  ``None`` resolves to
            :data:`TRANSIENT` for ``DISPLAY`` and :data:`DEFAULT`
            otherwise — including ``INTERNAL``, which must persist
            and trigger evaluation so node-local config widgets reach
            ``compute()``.
        add_to_layout : bool
            If True (default), widget is appended to this core's layout.

        Raises
        ------
        ValueError
            When ``role`` is an invalid string.
        """
        if port_name in self._bindings:
            log.debug(f"register_widget: '{port_name}' already registered — returning (idempotent)")
            return

        # ── Contract auto-resolution ────────────────────────────────
        spec = resolve_mirror_contract(widget)

        if role is None:
            role = spec.default_role if (spec and spec.default_role) else PortRole.OUTPUT
        if datatype is None:
            datatype = spec.default_datatype if (spec and spec.default_datatype) else "any"

        if isinstance(role, str):
            try:
                role = PortRole[role.upper()]
            except KeyError as e:
                raise ValueError(f"Invalid role '{role}'") from e

        # ── Policy resolution ───────────────────────────────────────
        if policy is None:
            policy = _default_policy_for_role(role)

        binding = WidgetBinding(
            port_name=port_name,
            widget=widget,
            role=role,
            datatype=datatype,
            default=default,
            description=description,
            policy=policy,
        )

        self._bindings[port_name] = binding
        self._widget_to_port[id(widget)] = port_name

        if not isinstance(widget, (QCheckBox, QRadioButton)):
            widget.setAutoFillBackground(True)

        if add_to_layout and self.layout() is not None:
            self.layout().addWidget(widget)

        # Wire change signal → value_changed.
        pn = port_name

        def _on_change(*_args, _pn=pn):
            if not self._suppress_depth:
                self.value_changed.emit(_pn)

        connect_change_signal(binding, _on_change)
        widget.installEventFilter(self)

        self.widget_registered.emit(port_name)

    def unregister_widget(self, port_name: str) -> Optional[QWidget]:
        """Remove a widget binding.  Returns the widget or ``None``.

        The widget is **not** removed from the layout — caller is
        responsible (e.g. ``form.removeRow(widget)``).  Emits
        ``widget_unregistered(port_name)`` so dock panels can tear down
        their mirror.
        """
        binding = self._bindings.pop(port_name, None)
        if binding is None:
            return None

        # Stop debounce timer if any.
        if binding._debounce_timer is not None:
            binding._debounce_timer.stop()
            binding._debounce_timer.deleteLater()
            binding._debounce_timer = None

        self._widget_to_port.pop(id(binding.widget), None)
        disconnect_change_signal(binding)

        try:
            binding.widget.removeEventFilter(self)
        except RuntimeError:
            pass

        self.widget_unregistered.emit(port_name)
        return binding.widget

    # ══════════════════════════════════════════════════════════════════
    # Port Definitions
    # ══════════════════════════════════════════════════════════════════

    def get_port_definitions(self) -> List[PortDefinition]:
        """Return port definitions for graph wiring (excludes DISPLAY / INTERNAL)."""
        defs: List[PortDefinition] = []
        for binding in self._bindings.values():
            if binding.role in (PortRole.DISPLAY, PortRole.INTERNAL):
                continue
            defs.append(PortDefinition(
                name=binding.port_name,
                datatype=binding.datatype,
                role=binding.role,
                default=binding.default,
                description=binding.description,
            ))
        return defs

    # ══════════════════════════════════════════════════════════════════
    # Value Access
    # ══════════════════════════════════════════════════════════════════

    def get_port_value(self, port_name: str) -> Any:
        """Read the current value via the contract / adapter chain."""
        binding = self._bindings.get(port_name)
        if binding is None:
            return None

        try:
            val = generic_get(binding.widget, binding.default)
            return val if val is not None else binding.default
        except (RuntimeError, AttributeError) as e:
            log.warning(f"Failed to get value for port '{port_name}': {e}")
            return binding.default

    def apply_port_value(self, port_name: str, value: Any, *, 
                         user_edit: bool = False,) -> bool:
        """Apply a value programmatically.

            Parameters
            ----------
            user_edit : bool
            When True, emit ``value_changed`` instead of ``port_value_written``
            after the write settles.  Use when forwarding a user-initiated
            edit from a different widget (e.g. a panel mirror) to the source
            widget — the edit is semantically a user action, just routed
            through the canonical write path because the panel doesn't own
            the source widget.  Defaults to False (state-restoration semantics:
            undo, deserialization, dock-panel state sync).
        """
        binding = self._bindings.get(port_name)
        if not binding:
            log.debug(f"apply_port_value: '{port_name}' not bound — skipped")
            return False
    
        node = self.node
        if node is not None and hasattr(node, '_increment_eval_fence'):
            node._increment_eval_fence()
    
        was_blocked = binding.widget.signalsBlocked()
        try:
            self._suppress_depth += 1
            generic_set(binding.widget, value, block_signals=None)
        except (RuntimeError, AttributeError) as e:
            log.warning(f"Failed to apply value for port '{port_name}': {e}")
            if node is not None and hasattr(node, '_decrement_eval_fence'):
                node._decrement_eval_fence()
            return False
        finally:
            binding.widget.blockSignals(was_blocked)
            self._suppress_depth -= 1
    
        proxy = self._find_proxy()
        if proxy is not None:
            proxy.update()
    
        def _emit():
            print(f"[apply_port_value emit] port={port_name} user_edit={user_edit}")  # or user_edit=user_edit
            try:
                if user_edit:
                    self.value_changed.emit(port_name)
                else:
                    self.port_value_written.emit(port_name, value)
            finally:
                if node is not None and hasattr(node, '_decrement_eval_fence'):
                    node._decrement_eval_fence()
    
        QTimer.singleShot(0, _emit)
        return True

    # #Claude test:
    # def apply_port_value(self, port_name, value, *, user_edit=False):
    #     binding = self._bindings.get(port_name)
    #     if not binding:
    #         return False
    
    #     node = self.node
    #     if node is not None and hasattr(node, '_increment_eval_fence'):
    #         node._increment_eval_fence()
    
    #     try:
    #         self._suppress_depth += 1
    #         generic_set(binding.widget, value, block_signals=None)
    #     except (RuntimeError, AttributeError) as e:
    #         log.warning(f"Failed to apply value for port '{port_name}': {e}")
    #         if node is not None and hasattr(node, '_decrement_eval_fence'):
    #             node._decrement_eval_fence()
    #         return False
    #     finally:
    #         self._suppress_depth -= 1
    
    #     # Read back what the widget normalized the value to and update
    #     # the cache directly — generic_set ran with signals blocked so
    #     # the native-change pathway that normally maintains the cache
    #     # didn't fire. Read-back (rather than trusting `value`) handles
    #     # widgets that clamp/coerce: e.g. QSpinBox range-clipping.
    #     try:
    #         actual = generic_get(binding.widget)
    #         self._cached_values[port_name] = actual   # <-- adjust to your cache attr
    #     except Exception as e:
    #         log.debug(f"apply_port_value: cache update failed for '{port_name}': {e}")
    #         actual = value
    
    #     proxy = self._find_proxy()
    #     if proxy is not None:
    #         proxy.update()
    
    #     def _emit():
    #         try:
    #             if user_edit:
    #                 self.value_changed.emit(port_name)
    #             else:
    #                 self.port_value_written.emit(port_name, actual)
    #         finally:
    #             if node is not None and hasattr(node, '_decrement_eval_fence'):
    #                 node._decrement_eval_fence()
    
    #     QTimer.singleShot(0, _emit)
    #     return True

    # def set_port_value(self, port_name: str, value: Any) -> None:
    #     """Legacy alias; redirects to :meth:`apply_port_value`."""
    #     self.apply_port_value(port_name, value)

    # ══════════════════════════════════════════════════════════════════
    # Streaming side-channel — preview-only widget updates
    # ══════════════════════════════════════════════════════════════════

    def apply_stream(self, port_name: str, value: Any) -> bool:
        """Update a widget with a streaming preview from upstream.

        Bypasses the dataflow cache, the eval fence, and
        ``port_value_written``.  Honors :attr:`BindingPolicy.accepts_stream`.
        Called by :meth:`BaseControlNode.on_upstream_stream`; subclasses
        rarely call it directly.
        """
        binding = self._bindings.get(port_name)
        if binding is None or not binding.policy.accepts_stream:
            return False
        try:
            generic_set(binding.widget, value)
            return True
        except Exception as e:
            log.warning(f"apply_stream: failed for '{port_name}': {e}")
            return False

    # ══════════════════════════════════════════════════════════════════
    # Policy-driven eval dispatch (auto-connected in __init__)
    # ══════════════════════════════════════════════════════════════════

    def _dispatch_user_edit(self, port_name: str) -> None:
        """Slot for ``value_changed`` — user-initiated edit."""
        binding = self._bindings.get(port_name)
        if binding is None or self._node_ref is None:
            return
        if not binding.policy.user_triggers_eval:
            return
        self._schedule_eval(binding)

    def _dispatch_programmatic_write(self, port_name: str, _value: Any) -> None:
        """Slot for ``port_value_written`` — programmatic write."""
        binding = self._bindings.get(port_name)
        if binding is None or self._node_ref is None:
            return
        if not binding.policy.triggers_eval:
            return
        self._schedule_eval(binding)

    def _schedule_eval(self, binding: WidgetBinding) -> None:
        """Fire (or debounce) a single ``on_ui_change`` for this binding."""
        if binding.policy.debounce_ms > 0:
            timer = binding._debounce_timer
            if timer is None:
                timer = QTimer(self)
                timer.setSingleShot(True)
                pn = binding.port_name
                timer.timeout.connect(lambda _pn=pn: self._fire_ui_change(_pn))
                binding._debounce_timer = timer
            timer.start(binding.policy.debounce_ms)
        else:
            self._fire_ui_change(binding.port_name)

    def _fire_ui_change(self, port_name: str) -> None:
        """Drive ``node.on_ui_change()``.  Tolerant of dead nodes."""
        node = self._node_ref
        if node is None:
            return
        handler = getattr(node, 'on_ui_change', None)
        if handler is None:
            return
        try:
            handler()
        except RuntimeError:
            # Node may have been deleted; let cleanup handle the rest.
            pass

    # ══════════════════════════════════════════════════════════════════
    # Auto-disable
    # ══════════════════════════════════════════════════════════════════

    def set_port_enabled(self, port_name: str, enabled: bool) -> None:
        binding = self._bindings.get(port_name)
        if binding is not None:
            binding.widget.setEnabled(enabled)
            self.port_enabled_changed.emit(port_name, enabled)

    def set_all_enabled(self, enabled: bool) -> None:
        for port_name, binding in self._bindings.items():
            binding.widget.setEnabled(enabled)
            self.port_enabled_changed.emit(port_name, enabled)

    # ══════════════════════════════════════════════════════════════════
    # Serialisation — honors per-binding persistence policy
    # ══════════════════════════════════════════════════════════════════

    def get_state(self) -> Dict[str, Any]:
        """Persist values for bindings whose policy allows it.

        ``DISPLAY``-role bindings (default policy ``TRANSIENT``) are
        skipped — their values are recomputed on load.
        """
        state: Dict[str, Any] = {}
        for name, binding in self._bindings.items():
            if not binding.policy.persist:
                continue
            try:
                val = self.get_port_value(name)
                if val is None or isinstance(val, (int, float, str, bool, list, dict)):
                    state[name] = val
                else:
                    state[name] = str(val)
            except Exception as e:
                log.warning(f"Failed to serialize widget state for '{name}': {e}")
                state[name] = binding.default
        return state

    def set_state(self, data: Dict[str, Any]) -> None:
        """Restore values via :meth:`apply_port_value`.

        Honors :attr:`BindingPolicy.restore`.  Routing through
        ``apply_port_value`` guarantees ``port_value_written`` fires and
        the eval fence is held, so downstream signals stay coherent.
        """
        for name, value in data.items():
            binding = self._bindings.get(name)
            if binding is None or not binding.policy.restore:
                continue
            self.apply_port_value(name, value)

    # ══════════════════════════════════════════════════════════════════
    # Node back-reference
    # ══════════════════════════════════════════════════════════════════

    def set_node(self, node: "Node") -> None:
        """Store a back-reference to the owning node."""
        self._node_ref = node

    @property
    def node(self) -> Optional["Node"]:
        return self._node_ref

    # ══════════════════════════════════════════════════════════════════
    # Binding access
    # ══════════════════════════════════════════════════════════════════

    def bindings(self) -> Dict[str, WidgetBinding]:
        """Return a *copy* of the internal bindings dict."""
        return dict(self._bindings)

    def has_binding(self, port_name: str) -> bool:
        return port_name in self._bindings

    def get_binding(self, port_name: str) -> Optional[WidgetBinding]:
        return self._bindings.get(port_name)

    def get_widget(self, port_name: str) -> Optional[QWidget]:
        binding = self._bindings.get(port_name)
        return binding.widget if binding is not None else None

    # ══════════════════════════════════════════════════════════════════
    # Content-change coalescing
    # ══════════════════════════════════════════════════════════════════

    def event(self, ev: QEvent) -> bool:
        if (
            ev.type() == QEvent.Type.LayoutRequest
            and self._layout_notify_enabled
            and not self._content_change_pending
        ):
            node = self._node_ref
            if node is not None and hasattr(node, "notify_content_changed"):
                self._content_change_pending = True
                QTimer.singleShot(0, self._flush_content_change)
        return super().event(ev)

    def _flush_content_change(self) -> None:
        self._content_change_pending = False
        if not self._layout_notify_enabled:
            return
        node = self._node_ref
        if node is not None and hasattr(node, "notify_content_changed"):
            try:
                node.notify_content_changed()
            except RuntimeError:
                pass

    def suppress_content_notify(self) -> None:
        self._layout_notify_enabled = False
        self._content_change_pending = False

    def resume_content_notify(self, notify: bool = True) -> None:
        self._layout_notify_enabled = True
        self._content_change_pending = False
        if notify:
            self._flush_content_change()

    # ══════════════════════════════════════════════════════════════════
    # Event filter — proxy + visibility tracking
    # ══════════════════════════════════════════════════════════════════

    def eventFilter(self, obj: QObject, event: QEvent) -> bool:
        et = event.type()
        if et == QEvent.Type.Show or et == QEvent.Type.Hide:
            port_name = self._widget_to_port.get(id(obj))
            if port_name is not None:
                self.widget_visibility_changed.emit(
                    port_name, et == QEvent.Type.Show,
                )
        return self._proxy_event_filter(obj, event)

    # ══════════════════════════════════════════════════════════════════
    # Cleanup
    # ══════════════════════════════════════════════════════════════════

    def cleanup(self) -> None:
        """Disconnect signals, stop timers, null refs, purge caches."""
        self._layout_notify_enabled = False
        self._content_change_pending = False

        try:
            StyleManager.instance().unregister(self)
        except Exception:
            pass

        # Disconnect our own auto-wired dispatch slots.
        try:
            self.value_changed.disconnect(self._dispatch_user_edit)
        except (RuntimeError, TypeError):
            pass
        try:
            self.port_value_written.disconnect(self._dispatch_programmatic_write)
        except (RuntimeError, TypeError):
            pass

        for binding in list(self._bindings.values()):
            if binding._debounce_timer is not None:
                try:
                    binding._debounce_timer.stop()
                    binding._debounce_timer.deleteLater()
                except RuntimeError:
                    pass
                binding._debounce_timer = None
            disconnect_change_signal(binding)
            try:
                binding.widget.removeEventFilter(self)
            except Exception as e:
                log.warning(f"Failed to remove event filter: {e}")

        self._bindings.clear()
        self._widget_to_port.clear()
        self._node_ref = None
        log.debug("WidgetCore cleanup: purged all bindings.")