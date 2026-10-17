# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

WidgetAdapter: PySide6 type firewall and value-I/O dispatcher.
==============================================================

Strict contract-first resolution at the C++ Qt boundary:

1. **Spec override** — ``MirrorContract.read_value`` / ``write_value``
   if the widget's resolved spec defines them.
2. **Built-in I/O registry** — fast path for stock Qt primitives with
   explicit type casts that prevent C++ marshalling crashes.
3. **USER property** — generic fallback for any custom widget that
   declares ``Property(..., user=True)``.
4. **Duck-typed ``value()``** — last-ditch compatibility.

Signal auto-detection delegates to :func:`resolve_mirror_contract`, so
the spec system is the single source of truth for both mirror cloning
and change-signal discovery.  No per-binding overrides; if you need
different I/O behavior, declare a :class:`MirrorContract` on the widget
class.
"""

from __future__ import annotations

from typing import Any, Callable, List, Optional, Tuple, Type

from PySide6.QtWidgets import (
    QWidget,
    QAbstractSpinBox, QSpinBox, QDoubleSpinBox,
    QLineEdit, QTextEdit, QPlainTextEdit,
    QComboBox, QCheckBox, QAbstractSlider, QSlider,
    QLabel, QProgressBar
)

from weave.logger import get_logger
from weave.panel.mirror_contracts import (
    resolve_mirror_contract,
    read_user_property,
    write_user_property,
    USER_PROP_SENTINEL,
)

from .port_models import WidgetBinding

log = get_logger("WidgetAdapter")


# ══════════════════════════════════════════════════════════════════════
# I/O Registry — maps widget types to (getter_method, setter_method) names
# ══════════════════════════════════════════════════════════════════════
#
# Order matters — first match wins.  ``QAbstractSlider`` covers
# ``QSlider``, ``QScrollBar``, and ``QDial``.  ``QAbstractSpinBox`` is
# a fallback; specific subclasses get specialised casting in
# ``generic_set``.

_IO_REGISTRY: List[Tuple[Tuple[Type[QWidget], ...], str, str]] = [
    ((QDoubleSpinBox,),                       'value',       'setValue'),
    ((QSpinBox, QAbstractSlider, QSlider),    'value',       'setValue'),
    ((QLineEdit, QLabel),                     'text',        'setText'),
    ((QTextEdit, QPlainTextEdit),             'toPlainText', 'setPlainText'),
    ((QComboBox,),                            'currentText', 'setCurrentText'),
    ((QCheckBox,),                            'isChecked',   'setChecked'),
    ((QAbstractSpinBox,),                     'value',       'setValue'),
    ((QProgressBar,),                         'value',       'setValue'),
]


# ══════════════════════════════════════════════════════════════════════
# Generic value I/O
# ══════════════════════════════════════════════════════════════════════

def generic_get(widget: QWidget, default: Any = None) -> Any:
    """Read a value from a widget with layered fallbacks.

    Resolution order:
        1. ``MirrorContract.read_value`` if the resolved spec defines one.
        2. ``QComboBox`` userData → currentText special case.
        3. ``_IO_REGISTRY`` linear scan (standard Qt primitives).
        4. USER property (composite widgets).
        5. Duck-typed ``value()`` method.
        6. ``default``.
    """
    spec = resolve_mirror_contract(widget)
    if spec is not None and spec.read_value is not None:
        try:
            v = spec.read_value(widget)
            return v if v is not None else default
        except Exception as e:
            log.debug(f"spec.read_value failed on {type(widget).__name__}: {e}")

    if isinstance(widget, QComboBox):
        data = widget.currentData()
        return data if data is not None else widget.currentText()

    for types, getter, _ in _IO_REGISTRY:
        if isinstance(widget, types):
            func = getattr(widget, getter, None)
            return func() if func else default

    user_val = read_user_property(widget)
    if user_val is not USER_PROP_SENTINEL:
        return user_val

    if hasattr(widget, "value") and callable(widget.value):
        return widget.value()
    return default


def _same_value(data: Any, value: Any) -> bool:
    """Item data equal to *value*, without Python's ``True == 1`` conflation."""
    if isinstance(data, bool) or isinstance(value, bool):
        return type(data) is type(value) and data == value
    try:
        return bool(data == value)
    except Exception:
        return False


def _combo_index_for(widget: QComboBox, value: Any) -> int:
    """The item a written *value* selects, or ``-1``.

    Mirrors :func:`generic_get`, which reads an item's userData when it
    has one and its text otherwise, so whatever was read (and saved) is
    written back to the same item:

    1. an item whose **userData** equals *value* — checked first, and
       type-strictly, because ``True`` is an ``int`` in Python: the old
       ``isinstance(value, int)`` branch sent ``True`` to index 1, which
       in a ``("True", True), ("False", False)`` combo is "False";
    2. a plain ``int`` (not ``bool``) in range, as an index — the legacy
       contract for text-only combos;
    3. an item whose **text** is ``str(value)``.
    """
    if value is not None:
        for i in range(widget.count()):
            data = widget.itemData(i)
            if data is not None and _same_value(data, value):
                return i
    if isinstance(value, int) and not isinstance(value, bool) \
            and 0 <= value < widget.count():
        return value
    return widget.findText(str(value))


def generic_set(
    widget: QWidget,
    value: Any,
    block_signals: Optional[bool] = None,
) -> None:
    """Write a value to a widget with strict C++ boundary type casting.

    Resolution order mirrors :func:`generic_get`:
        1. ``MirrorContract.write_value`` if the resolved spec defines one.
        2. Explicit type-cast branches for stock Qt primitives.
        3. USER property.
        4. Duck-typed ``setValue()``.
    """
    spec = resolve_mirror_contract(widget)
    if block_signals is None:
        block_signals = spec.suppress_on_write if spec is not None else True

    was_blocked = widget.signalsBlocked()
    if block_signals:
        widget.blockSignals(True)

    try:
        # 1. Spec override.
        if spec is not None and spec.write_value is not None:
            try:
                spec.write_value(widget, value)
                return
            except Exception as e:
                log.debug(
                    f"spec.write_value failed on {type(widget).__name__}: {e} "
                    f"— falling through to generic write."
                )

        # 2. Type-cast firewall for stock Qt primitives.  Order matters;
        #    specific subclasses precede their bases.
        if isinstance(widget, (QSpinBox, QAbstractSlider, QSlider)):
            widget.setValue(int(float(value)) if value is not None else 0)

        elif isinstance(widget, QDoubleSpinBox):
            widget.setValue(float(value) if value is not None else 0.0)

        elif isinstance(widget, QComboBox):
            idx = _combo_index_for(widget, value)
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
            # 3 & 4. USER property → duck-typed setValue().
            if write_user_property(widget, value):
                pass
            elif hasattr(widget, "setValue") and callable(widget.setValue):
                widget.setValue(value)
            else:
                log.debug(
                    f"generic_set: no I/O path for {type(widget).__name__} "
                    f"— consider declaring a Property(..., user=True) or a "
                    f"__mirror__ with write_value on the class."
                )

    except Exception as e:
        log.error(f"PySide6 type-cast error on {type(widget).__name__}: {e}")
    finally:
        if block_signals:
            widget.blockSignals(was_blocked)


# ══════════════════════════════════════════════════════════════════════
# Signal auto-detection — delegates to the spec resolver
# ══════════════════════════════════════════════════════════════════════

def resolve_signal_name(widget: QWidget) -> Optional[str]:
    """Return the change-signal name for *widget*.

    Looks up the resolved :class:`MirrorContract` and returns its
    ``value_signal``, which already covers stock Qt widgets, class-level
    ``__mirror__`` declarations, globally registered specs, and
    USER-property auto-synthesis.
    """
    spec = resolve_mirror_contract(widget)
    if spec is not None:
        return spec.value_signal
    return None


def connect_change_signal(
    binding: WidgetBinding,
    callback: Callable,
) -> None:
    """Connect the widget's change signal and track it for clean teardown."""
    sig_name = resolve_signal_name(binding.widget)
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
    """Sever connection to allow GC reclamation."""
    if binding._connected_signal is None:
        return
    try:
        sig = getattr(binding.widget, binding._connected_signal)
        if binding._slot_ref is not None:
            try:
                sig.disconnect(binding._slot_ref)
            except (RuntimeError, TypeError):
                pass
    except Exception as e:
        log.warning(f"Failed to disconnect signal for widget '{binding.port_name}': {e}")

    binding._connected_signal = None
    binding._slot_ref = None
