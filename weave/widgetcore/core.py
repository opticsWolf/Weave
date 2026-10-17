# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.

Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

WidgetCore — central UI state manager for Weave nodes.
Strict three-layer model:
Widget I/O semantics live on the widget class via
:class:`MirrorContract` (resolved by `widgetcore_adapter`).
Per-binding integration is governed by :class:`BindingPolicy`
passed at `register_widget` time.  Defaults are role-derived.
Node integration flows through `set_node` plus the standard
`on_ui_change` / `set_dirty` / fence machinery on
:class:`BaseControlNode`.
Eval-trigger dispatch is centralised here — nodes do not connect
to `value_changed` / `port_value_written` themselves.  Per-binding
debounce timers are owned by WidgetCore.
"""
from __future__ import annotations
from contextlib import contextmanager
from typing import Any, Callable, Dict, List, Optional, TYPE_CHECKING, Union
from PySide6.QtCore import Signal, QObject, QEvent, QTimer, QPointF
from PySide6.QtWidgets import QWidget, QVBoxLayout, QLayout, QFormLayout
from weave.contracts import EvalFenceHost
from weave.logger import get_logger
from weave.themes.styles import StyleManager, StyleCategory
from weave.panel.mirror_contracts import resolve_mirror_contract
from weave.widgets.label_collapse import labelled_widths
from weave.widgetcore.interaction_contracts import InteractionPolicy
from weave.widgetcore.port_models import PortRole, WidgetBinding, PortDefinition
from weave.widgetcore.binding_policy import BindingPolicy, DEFAULT, TRANSIENT
from weave.widgetcore.adapter import (
    generic_get, generic_set,
    connect_change_signal, disconnect_change_signal,
)
from weave.widgetcore.proxy_mixin import ProxyMixin
from weave.widgetcore.theme_mixin import ThemeMixin

if TYPE_CHECKING:
    from weave.node.core import Node
    from weave.panel.mirror_contracts import MirrorContract

log = get_logger("WidgetCore")
__all__ = ["WidgetCore"]

# Roles whose persisted value is recomputed on load — never restored from disk.
_TRANSIENT_ROLES = (PortRole.DISPLAY,)

def _role_policy(role: PortRole) -> BindingPolicy:
    """Map a concrete role to its policy: DISPLAY → TRANSIENT, else DEFAULT."""
    return TRANSIENT if role in _TRANSIENT_ROLES else DEFAULT


def _resolve_default_policy(
    caller_role: Optional[PortRole],
    role: PortRole,
    contract: Optional["MirrorContract"] = None,
) -> BindingPolicy:
    """Resolve the default :class:`BindingPolicy` for a binding.
    Resolution order (explicit ``policy=`` is handled by the caller):

    1. Caller-supplied role wins: DISPLAY → :data:`TRANSIENT`, everything
       else → :data:`DEFAULT`.  An explicit role identifies the widget as
       graph state (or a display surface), so the contract's fallback
       policy must not override it.
    2. Contract's ``default_policy`` (e.g. :data:`ACTION` on button
       contracts).  Buttons and other action widgets must never propagate
       label changes as graph edits — doing so cancels in-flight workers
       on :class:`ThreadedManualNode` and creates feedback storms.
    3. Contract-defaulted role: DISPLAY → :data:`TRANSIENT`,
       everything else → :data:`DEFAULT`.
    """
    if caller_role is not None:
        return _role_policy(caller_role)
    default_policy = getattr(contract, "default_policy", None) if contract else None
    if default_policy is not None:
        return default_policy
    return _role_policy(role)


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
    widget_display_pushed(str, object)
        Emitted when a cosmetic visual update bypasses graph evaluation
        (push_display). Notifies mirror managers to sync the UI clone.
    """

    value_changed = Signal(str)
    port_value_written = Signal(str, object)
    port_enabled_changed = Signal(str, bool)
    widget_registered = Signal(str)
    widget_unregistered = Signal(str)
    widget_visibility_changed = Signal(str, bool)
    widget_display_pushed = Signal(str, object)
    # The layout's rows were rearranged (added, removed, moved), captions,
    # headings and separators included; see notify_structure_changed().
    structure_changed = Signal()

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

        # Deferred proxy patching (self as context: dropped if the core
        # dies before the event loop turns, e.g. a node built and freed)
        QTimer.singleShot(0, self, self._deferred_proxy_setup)

        # Content-change coalescing
        self._layout_notify_enabled: bool = False
        self._content_change_pending: bool = False
        self._content_notify_depth: int = 0  # Safe nesting for suppress/resume
        # Size-hint firewall cache: (minimum size, labelled widths).
        self._last_size_hint: Optional[tuple] = None

        # Declarative UI rules
        self._visibility_bindings: Dict[str, Dict[Any, List[str]]] = {}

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
    # Widget  Registration  & Lifecycle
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
        interaction_policy: Optional[InteractionPolicy] = None,
        add_to_layout: bool = True,
        coalesce_undo: Union[bool, Callable[[Any, Any], bool]] = False,
    ) -> None:
        """Register *widget* as the UI element for *port_name*.

        *coalesce_undo* folds a run of consecutive changes to this port
        into a single undo entry; a callable ``(before, after) -> bool``
        says which changes continue the run (see :class:`WidgetBinding`).
        """
        if port_name in self._bindings:
            log.debug(f"register_widget: '{port_name}' already registered — returning (idempotent)")
            return

        # ── Contract auto-resolution ────────────────────────────────
        spec = resolve_mirror_contract(widget)

        def _coerce_role(r: Optional[Union[str, PortRole]]) -> Optional[PortRole]:
            if isinstance(r, str):
                try:
                    return PortRole[r.upper()]
                except KeyError as e:
                    raise ValueError(f"Invalid role '{r}'") from e
            return r

        # An explicit caller role is a statement of intent — it wins over the
        # contract's default_policy during policy resolution below.
        caller_role = _coerce_role(role)
        role = caller_role
        if role is None:
            role = _coerce_role(spec.default_role) if (spec and spec.default_role) else PortRole.OUTPUT
        if datatype is None:
            datatype = spec.default_datatype if (spec and spec.default_datatype) else "any"

        # ── Policy resolution ───────────────────────────────────────
        if policy is None:
            policy = _resolve_default_policy(caller_role, role, contract=spec)

        binding = WidgetBinding(
            port_name=port_name,
            widget=widget,
            role=role,
            datatype=datatype,
            default=default,
            description=description,
            policy=policy,
            coalesce_undo=coalesce_undo,
        )

        self._bindings[port_name] = binding
        self._widget_to_port[id(widget)] = port_name

        # Attach interaction policy for the router to discover
        if interaction_policy is not None:
            widget._interaction_policy = interaction_policy

            # Auto-register with the canvas router if the node is already attached
            if self._node_ref is not None:
                scene = getattr(self._node_ref, "scene", lambda: None)()
                router = getattr(scene, "interaction_router", None) if scene else None
                if router:
                    router.register_policy(type(widget), interaction_policy)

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
        """Remove a widget binding. Cleans up visibility rules automatically."""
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

        # Remove from visibility mappings to prevent stale references
        for mapping in self._visibility_bindings.values():
            for deps in mapping.values():
                if port_name in deps:
                    deps.remove(port_name)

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
        """Apply a value programmatically."""
        binding = self._bindings.get(port_name)
        if not binding:
            log.debug(f"apply_port_value: '{port_name}' not bound — skipped")
            return False

        node = self.node
        # Optional capability: nodes that hold the eval fence during a widget
        # write (BaseControlNode). Checked once via the structural protocol so
        # the increment and both decrements agree — and the token stays counted
        # on the node's _fence_token for the undo manager's leak audit.
        holds_fence = isinstance(node, EvalFenceHost)
        if holds_fence:
            node._increment_eval_fence()

        was_blocked = binding.widget.signalsBlocked()
        try:
            self._suppress_depth += 1
            generic_set(binding.widget, value, block_signals=None)
        except (RuntimeError, AttributeError) as e:
            log.warning(f"Failed to apply value for port '{port_name}': {e}")
            if holds_fence:
                node._decrement_eval_fence()
            return False
        finally:
            binding.widget.blockSignals(was_blocked)
            self._suppress_depth -= 1

        proxy = self._find_proxy()
        if proxy is not None:
            proxy.update()

        def _emit():
            try:
                if user_edit:
                    self.value_changed.emit(port_name)
                else:
                    self.port_value_written.emit(port_name, value)
            finally:
                if holds_fence:
                    node._decrement_eval_fence()

        QTimer.singleShot(0, _emit)
        return True

    # ══════════════════════════════════════════════════════════════════
    # Source-side display push — visual update without graph side-effects
    # ══════════════════════════════════════════════════════════════════

    def push_display(self, port_name: str, value: Any) -> bool:
        """Update a registered widget for *display purposes only*.

        Bypasses the eval fence, dataflow cache, and downstream propagation.
        Signals widget_display_pushed so mirror panels can sync.
        """
        binding = self._bindings.get(port_name)
        if binding is None:
            log.debug(f"push_display: '{port_name}' not bound — skipped")
            return False

        try:
            self._suppress_depth += 1
            generic_set(binding.widget, value, block_signals=True)
        except (RuntimeError, AttributeError) as e:
            log.warning(f"push_display: failed for '{port_name}': {e}")
            return False
        finally:
            self._suppress_depth -= 1

        proxy = self._find_proxy()
        if proxy is not None:
            proxy.update()

        # Emit signal so the MirrorManagerMixin can update clone UI despite blockSignals(True)
        self.widget_display_pushed.emit(port_name, value)
        return True

    # ══════════════════════════════════════════════════════════════════
    # Streaming side-channel — preview-only widget updates
    # ══════════════════════════════════════════════════════════════════

    def apply_stream(self, port_name: str, value: Any) -> bool:
        """Update a widget with a streaming preview from upstream."""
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
    # Declarative UI Rules
    # ══════════════════════════════════════════════════════════════════

    def bind_visibility(self, trigger_port: str, mapping: Dict[Any, List[str]]) -> None:
        """Bind the visibility of dependent ports to the value of a trigger port."""
        if trigger_port not in self._bindings:
            raise KeyError(f"bind_visibility: trigger_port '{trigger_port}' is not registered.")

        self._visibility_bindings[trigger_port] = mapping
        self._apply_visibility_rules(trigger_port)

    def unbind_visibility(self, trigger_port: str, show: bool = True) -> None:
        """Drop the rule bound to *trigger_port*.

        With *show* (the default) every port the rule governed is made
        visible again, so a control is never left hidden by a rule that
        no longer exists.
        """
        mapping = self._visibility_bindings.pop(trigger_port, None)
        if not mapping or not show:
            return
        governed = {name for deps in mapping.values() for name in deps}
        for port_name in governed:
            if port_name in self._bindings:
                self._set_widget_visible(port_name, True)

    def notify_structure_changed(self) -> None:
        """Tell mirrors (panels) that rows were added, removed or moved.

        ``widget_registered`` / ``widget_unregistered`` already cover bound
        widgets; call this after a change that also touches unbound rows —
        captions, headings, separators, containers — or reorders rows, so
        a panel showing this core re-syncs its order and decorations.
        """
        self.structure_changed.emit()

    def _apply_visibility_rules(self, trigger_port: str) -> None:
        if trigger_port not in self._visibility_bindings:
            return

        mapping = self._visibility_bindings[trigger_port]
        current_value = self.get_port_value(trigger_port)

        to_show = set(mapping.get(current_value, []))
        to_hide = set()
        for val, deps in mapping.items():
            if val != current_value:
                to_hide.update(deps)

        to_hide -= to_show

        if not to_show and not to_hide:
            return  # No visibility change needed

        self.suppress_content_notify()
        try:
            for port_name in to_show:
                self._set_widget_visible(port_name, True)
            for port_name in to_hide:
                self._set_widget_visible(port_name, False)
        finally:
            self.resume_content_notify(True)

        # The synchronous flush above can race the layout: the proxy-root's
        # size hint refreshes one event-loop tick after setVisible(), so the
        # node may have re-fitted against the stale hint. Re-arm the
        # LayoutRequest firewall and flush once more next tick so auto_resize
        # runs against the settled hint (no-op if the first pass was right).
        self._last_size_hint = None
        QTimer.singleShot(0, self._flush_content_change)

    def _set_widget_visible(self, port_name: str, visible: bool) -> None:
        """Toggle visibility of a widget and its QFormLayout label (if any)."""
        w = self.get_widget(port_name)
        if not w:
            return

        w.setVisible(visible)

        layout = self.layout()
        if isinstance(layout, QFormLayout):
            # labelForField returns a QLabel directly, not a QLayoutItem
            label_widget = layout.labelForField(w)
            if label_widget:
                label_widget.setVisible(visible)

        # Emit explicitly to handle the case where the parent is hidden
        # (e.g., node minimized) and Qt suppresses the Show/Hide event.
        self.widget_visibility_changed.emit(port_name, visible)

    # ══════════════════════════════════════════════════════════════════
    # Policy-driven eval dispatch (auto-connected in __init__)
    # ══════════════════════════════════════════════════════════════════

    def _dispatch_user_edit(self, port_name: str) -> None:
        """Slot for ``value_changed`` — user-initiated edit."""
        self._apply_visibility_rules(port_name)
        binding = self._bindings.get(port_name)
        if binding is None or self._node_ref is None:
            return
        if not binding.policy.user_triggers_eval:
            return
        self._schedule_eval(binding)

    def _dispatch_programmatic_write(self, port_name: str, _value: Any) -> None:
        """Slot for ``port_value_written`` — programmatic write."""
        self._apply_visibility_rules(port_name)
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
        """Enable / disable a registered widget."""
        binding = self._bindings.get(port_name)
        if binding is not None:
            binding.widget.setEnabled(enabled)

    def set_all_enabled(self, enabled: bool) -> None:
        """Enable / disable every registered widget at once."""
        for binding in self._bindings.values():
            binding.widget.setEnabled(enabled)

    # ══════════════════════════════════════════════════════════════════
    # Serialisation — honours per-binding persistence policy
    # ══════════════════════════════════════════════════════════════════

    def get_state(self) -> Dict[str, Any]:
        """Persist values for bindings whose policy allows it."""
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
        """Restore values via :meth:`apply_port_value`."""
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

    def binding_for_widget(self, widget: QWidget) -> Optional[WidgetBinding]:
        """Resolve *widget* (or any of its ancestors) to its WidgetBinding.

        Walks ``widget.parentWidget()`` until it hits one in
        ``_widget_to_port``.  Returns ``None`` if no ancestor is
        registered.

        Necessary because the leaf widget under the cursor is rarely
        the registered widget itself — e.g. clicking the editing area
        of a QSpinBox returns its internal QLineEdit child, not the
        spinbox.  Used by the per-widget context-menu router so the
        menu lookup matches the user's mental model (spinbox-menu, not
        lineedit-menu).
        """
        cursor = widget
        while cursor is not None:
            port_name = self._widget_to_port.get(id(cursor))
            if port_name is not None:
                return self._bindings.get(port_name)
            cursor = cursor.parentWidget()
        return None

    def get_binding_at(self, scene_pos: QPointF) -> Optional[WidgetBinding]:
        """Resolve a scene position directly to its registered WidgetBinding."""
        if not hasattr(self, "widget_at"):
            return None

        hit = self.widget_at(scene_pos)
        if hit is None:
            return None

        leaf_widget, _local = hit
        return self.binding_for_widget(leaf_widget)

    # ══════════════════════════════════════════════════════════════════
    # Content-change coalescing
    # ══════════════════════════════════════════════════════════════════

    def event(self, ev: QEvent) -> bool:
        if (
            ev.type() == QEvent.Type.LayoutRequest
            and self._layout_notify_enabled
            and not self._content_change_pending
        ):
            # Firewall: Only propagate layout requests if the required
            # size actually changed. Blocks PyQtGraph pan jitter.  A
            # collapsing button's minimum is its icon, so a longer label
            # shows only in its labelled width: that counts too.
            current_hint = (self.minimumSizeHint(), labelled_widths(self))
            if self._last_size_hint != current_hint:
                self._last_size_hint = current_hint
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
        self._content_notify_depth += 1
        self._layout_notify_enabled = False
        self._content_change_pending = False

    def resume_content_notify(self, notify: bool = True) -> None:
        if self._content_notify_depth > 0:
            self._content_notify_depth -= 1
        if self._content_notify_depth == 0:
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
                # Ignore parent-propagated visibility changes (e.g., node minimize).
                # isVisibleTo() returns True if the widget explicitly wants to be
                # visible, regardless of whether its parent is currently hidden.
                parent = obj.parentWidget()
                is_explicitly_visible = obj.isVisibleTo(parent) if parent else obj.isVisible()

                self.widget_visibility_changed.emit(
                    port_name, is_explicitly_visible
                )
        elif et == QEvent.Type.EnabledChange:
            port_name = self._widget_to_port.get(id(obj))
            if port_name is not None:
                try:
                    self.port_enabled_changed.emit(port_name, obj.isEnabled())
                except RuntimeError:
                    pass
        return self._proxy_event_filter(obj, event)

    # ══════════════════════════════════════════════════════════════════
    # Cleanup
    # ══════════════════════════════════════════════════════════════════

    def cleanup(self) -> None:
        """Disconnect signals, stop timers, null refs, purge caches."""
        self._layout_notify_enabled = False
        self._content_change_pending = False
        self._content_notify_depth = 0

        try:
            StyleManager.instance().unregister(self)
        except Exception:
            pass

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
