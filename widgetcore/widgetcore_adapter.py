# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

WidgetAdapter: PySide6 Type Firewall.
Ensures strict type casting before passing data to C++ Qt methods.

Custom-widget integration
-------------------------
For composite/custom widgets that are not standard Qt primitives
(e.g. ``PathPickerWidget``), declare a Qt ``Property`` with
``user=True``::

    class PathPickerWidget(QWidget):
        path_changed = Signal(str)
        def get_path(self) -> str: ...
        def set_path(self, p: str) -> None: ...

        path_value = Property(
            str,
            fget=get_path, fset=set_path,
            notify=path_changed, user=True,
        )

The ``generic_get`` / ``generic_set`` helpers below will automatically
read and write that property via Qt's meta-object system, so mirror
panels can sync the widget without per-instance getter/setter hooks.
"""

from __future__ import annotations

from typing import Any, Dict, Optional, Tuple, Type, List, Callable

from PySide6.QtCore import QMetaProperty
from PySide6.QtWidgets import (
    QWidget,
    QAbstractSpinBox, QSpinBox, QDoubleSpinBox,
    QLineEdit, QTextEdit, QPlainTextEdit,
    QComboBox, QCheckBox, QAbstractSlider, QSlider,
    QLabel,
)

from weave.logger import get_logger
from weave.panel.mirror_factories import get_custom_signal_name as _get_custom_signal_name

from .widgetcore_port_models import WidgetBinding

log = get_logger("WidgetAdapter")


# ══════════════════════════════════════════════════════════════════════════════
# I/O Registry — maps widget types to (getter_method, setter_method) names
# ══════════════════════════════════════════════════════════════════════════════

# Rule 1 & 4: Order matters — first match wins.
# QAbstractSlider covers QSlider, QScrollBar, and QDial.
# QAbstractSpinBox is used as a fallback, but specific types handle specialized casting.
_IO_REGISTRY: List[Tuple[Tuple[Type[QWidget], ...], str, str]] = [
    ((QDoubleSpinBox,), 'value', 'setValue'),
    ((QSpinBox, QAbstractSlider, QSlider), 'value', 'setValue'),
    ((QLineEdit, QLabel), 'text', 'setText'),
    ((QTextEdit, QPlainTextEdit), 'toPlainText', 'setPlainText'),
    ((QComboBox,), 'currentText', 'setCurrentText'),
    ((QCheckBox,), 'isChecked', 'setChecked'),
    ((QAbstractSpinBox,), 'value', 'setValue'),
]


# ══════════════════════════════════════════════════════════════════════════════
# Meta-object USER property helpers
# ══════════════════════════════════════════════════════════════════════════════
#
# Qt's meta-object system marks exactly one property per class as the "user"
# property — by convention, the widget's primary editable value. We use this
# as a generic fallback so any custom QWidget subclass that exposes::
#
#     foo = Property(T, fget=..., fset=..., notify=..., user=True)
#
# becomes mirror-syncable with zero per-widget registration in this module.

_SENTINEL = object()


def _user_property(widget: QWidget) -> Optional[QMetaProperty]:
    """Return the widget's USER QMetaProperty, or ``None`` if absent/invalid.

    All exceptions are swallowed and logged at debug level — this helper is
    used inside the hot path of value reads/writes and must never raise.
    """
    try:
        meta_obj = widget.metaObject()
        if meta_obj is None:
            return None
        prop = meta_obj.userProperty()
    except Exception as e:
        log.debug(f"metaObject().userProperty() failed on {type(widget).__name__}: {e}")
        return None
    return prop if prop.isValid() else None


def _read_user_property(widget: QWidget) -> Any:
    """Read the USER property of *widget*.

    Returns ``_SENTINEL`` when no readable USER property exists, so the
    caller can distinguish "no property" from "property legitimately
    returned ``None``".
    """
    prop = _user_property(widget)
    if prop is None or not prop.isReadable():
        return _SENTINEL
    try:
        return prop.read(widget)
    except Exception as e:
        log.debug(f"USER property read failed on {type(widget).__name__}: {e}")
        return _SENTINEL


def _write_user_property(widget: QWidget, value: Any) -> bool:
    """Write *value* to the USER property of *widget*.

    Returns ``True`` on success, ``False`` if no writable USER property
    exists or the write failed.
    """
    prop = _user_property(widget)
    if prop is None or not prop.isWritable():
        return False
    try:
        return bool(prop.write(widget, value))
    except Exception as e:
        log.debug(f"USER property write failed on {type(widget).__name__}: {e}")
        return False


# ══════════════════════════════════════════════════════════════════════════════
# Generic value I/O
# ══════════════════════════════════════════════════════════════════════════════

def generic_get(widget: QWidget, default: Any = None) -> Any:
    """Read a value from a standard Qt widget with fallback support.

    Resolution order:
        1. ``QComboBox`` — userData if present, else current text.
        2. ``_IO_REGISTRY`` linear scan (standard Qt primitives).
        3. Meta-object USER property (custom composite widgets).
        4. Duck-typed ``value()`` method.
        5. ``default``.
    """
    if isinstance(widget, QComboBox):
        data = widget.currentData()
        return data if data is not None else widget.currentText()

    for types, getter, _ in _IO_REGISTRY:
        if isinstance(widget, types):
            func = getattr(widget, getter, None)
            return func() if func else default

    # Fallback for custom composite widgets that expose a USER property
    # (e.g. PathPickerWidget.path_value).
    user_val = _read_user_property(widget)
    if user_val is not _SENTINEL:
        return user_val

    if hasattr(widget, "value") and callable(widget.value):
        return widget.value()
    return default


def generic_set(
    widget: QWidget,
    value: Any,
    block_signals: bool = True,
) -> None:
    """
    Rule 3 & 4: Type Firewall for PySide6 C++ boundary safety.
    Explicitly casts loosely-typed values to C++ primitives to prevent crashes.

    Resolution order:
        1. Explicit type-cast branches for known Qt primitives.
        2. Meta-object USER property (custom composite widgets).
        3. Duck-typed ``setValue()`` method.
    """
    was_blocked = widget.signalsBlocked()
    if block_signals:
        widget.blockSignals(True)

    try:
        # Rule 0: Zero-tolerance for uncast floats to Int-based widgets
        if isinstance(widget, (QSpinBox, QAbstractSlider, QSlider)):
            # Double-cast (float then int) handles string versions of floats like "1.0"
            widget.setValue(int(float(value)) if value is not None else 0)

        elif isinstance(widget, QDoubleSpinBox):
            widget.setValue(float(value) if value is not None else 0.0)

        elif isinstance(widget, QComboBox):
            if isinstance(value, int):
                widget.setCurrentIndex(value)
            else:
                # ── Look for hidden userData first ──
                idx = widget.findData(value)

                # Fallback: If no userData matched, try exact Display Text
                if idx < 0:
                    idx = widget.findText(str(value))

                if idx >= 0:
                    widget.setCurrentIndex(idx)
                elif widget.isEditable():
                    widget.setEditText(str(value))

        elif isinstance(widget, QCheckBox):
            if isinstance(value, str):
                widget.setChecked(value.lower() in ('true', '1', 'yes', 'on'))
            else:
                widget.setChecked(bool(value))

        elif isinstance(widget, (QLineEdit, QLabel)):
            widget.setText(str(value) if value is not None else "")

        elif isinstance(widget, (QTextEdit, QPlainTextEdit)):
            widget.setPlainText(str(value) if value is not None else "")

        else:
            # Fallback chain for custom widgets:
            # 1. USER property — Qt-canonical "primary value" hook.
            # 2. setValue() duck-test — last-ditch compatibility.
            #
            # USER property is tried first because it carries explicit
            # semantics (the developer marked it `user=True` precisely so
            # generic systems would route reads/writes through it),
            # whereas a stray setValue() method may belong to something
            # unrelated to the widget's primary value.
            if _write_user_property(widget, value):
                pass  # Success
            elif hasattr(widget, "setValue") and callable(widget.setValue):
                widget.setValue(value)
            else:
                log.debug(
                    f"generic_set: no I/O path for {type(widget).__name__} "
                    f"— consider declaring a Property(..., user=True) on it."
                )

    except Exception as e:
        log.error(f"PySide6 Type Cast Error on {type(widget).__name__}: {e}")
    finally:
        if block_signals:
            widget.blockSignals(was_blocked)


# ══════════════════════════════════════════════════════════════════════════════
# Signal auto-detection
# ══════════════════════════════════════════════════════════════════════════════

# Standardized signal mappings.
# QCheckBox uses 'toggled' to provide the boolean state directly to the callback.
_SIGNAL_MAP: Dict[Type[QWidget], str] = {
    QDoubleSpinBox: "valueChanged",
    QSpinBox:       "valueChanged",
    QAbstractSpinBox: "editingFinished",  # Fallback for complex spinboxes
    QComboBox:      "currentTextChanged",
    QCheckBox:      "toggled",
    QSlider:        "valueChanged",
    QAbstractSlider: "valueChanged",
    QLineEdit:      "textChanged",
    QTextEdit:      "textChanged",
    QPlainTextEdit: "textChanged",
}


def _user_property_notify_signal(widget: QWidget) -> Optional[str]:
    """Return the notify-signal name of *widget*'s USER property, or None.

    This lets a custom widget that declares
    ``Property(..., notify=some_signal, user=True)`` participate in the
    standard signal-detection flow without being explicitly registered
    via ``register_mirror_factory(signal_name=...)``.
    """
    prop = _user_property(widget)
    if prop is None or not prop.hasNotifySignal():
        return None
    try:
        notify = prop.notifySignal()
        # QMetaMethod.name() returns a QByteArray in PySide6.
        name = bytes(notify.name()).decode("utf-8")
        return name or None
    except Exception as e:
        log.debug(f"USER property notifySignal() failed on {type(widget).__name__}: {e}")
        return None


def resolve_signal_name(widget: QWidget, explicit: Optional[str] = None) -> Optional[str]:
    """Return the change-signal name for *widget*.

    Resolution order:
        1. ``explicit`` argument (caller override).
        2. Built-in ``_SIGNAL_MAP`` for standard Qt widgets.
        3. Globally registered custom signal (via ``register_mirror_factory``).
        4. Notify signal of the widget's USER property, if any.
    """
    if explicit is not None:
        return explicit

    # Linear scan is safe for the small number of standard types;
    # MRO order is respected by checking specific types before base types.
    for cls, name in _SIGNAL_MAP.items():
        if isinstance(widget, cls):
            return name

    custom = _get_custom_signal_name(type(widget))
    if custom is not None:
        return custom

    return _user_property_notify_signal(widget)


def connect_change_signal(
    binding: WidgetBinding,
    callback: Callable,
) -> None:
    """Rule 7: Connect and track signal for explicit lifecycle management."""
    sig_name = resolve_signal_name(binding.widget, binding.change_signal_name)
    if sig_name is None:
        return

    try:
        sig = getattr(binding.widget, sig_name)
        if not callable(sig):
            return

        binding._connected_signal = sig_name
        binding._slot_ref = callback
        sig.connect(callback)
    except Exception as e:
        log.warning(f"Failed to connect signal for widget '{binding.port_name}': {e}")


def disconnect_change_signal(binding: WidgetBinding) -> None:
    """Rule 7: Aggressively sever connection to allow GC reclamation."""
    if binding._connected_signal is None:
        return
    try:
        sig = getattr(binding.widget, binding._connected_signal)
        if binding._slot_ref is not None:
            try:
                sig.disconnect(binding._slot_ref)
            except (RuntimeError, TypeError):
                # Handle cases where C++ object or connection is already gone
                pass
    except Exception as e:
        log.warning(f"Failed to disconnect signal for widget '{binding.port_name}': {e}")

    binding._connected_signal = None
    binding._slot_ref = None