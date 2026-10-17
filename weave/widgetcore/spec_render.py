# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Qt renderer for declarative controls (:mod:`weave.spec.fields`).

Turns a definition's ``controls`` into a populated :class:`WidgetCore`
whose bindings are exactly what a hand-written node of the same shape
registers: one binding per named control, under the control's name, with
the role the definition derives (``INTERNAL`` / ``BIDIRECTIONAL`` /
``DISPLAY``; buttons take their contract's ``ACTION``).  Rows go into a
``QFormLayout`` with ``addRow(label, widget)`` so the dock mirror engine
clones captions and decorative rows the way it always has.

This is the *only* module that knows which Qt widget stands for which
control kind.  A different front end replaces this file, not the nodes.
"""
from __future__ import annotations

from typing import TYPE_CHECKING, Any, Callable, Dict, List, Optional, Tuple, Type, Union

from PySide6.QtWidgets import (QCheckBox, QComboBox, QDoubleSpinBox,
                               QFormLayout, QLabel, QLineEdit, QProgressBar,
                               QSpinBox, QWidget)

from weave.spec.fields import (Action, Bool, Choice, Control, Display, Float,
                               Heading, Int, LayoutItem, Progress, Role,
                               Separator, Text, ValueControl)
from weave.widgetcore.binding_policy import debounced
from weave.widgetcore.core import WidgetCore
from weave.widgetcore.port_models import PortRole
from weave.widgets.separator_line import SeparatorLine
from weave.widgets.sync_button import SyncButton

if TYPE_CHECKING:
    from weave.spec.structure import Layout, RowKey

Item = Union[Control, LayoutItem]

__all__ = ["render_controls", "to_widget_value", "PROGRESS_STEPS", "WIDGET_FOR_KIND",
           "create_row_widget", "insert_row", "bind_control", "update_widget",
           "row_caption"]

#: Resolution of a :class:`Progress` bar (UI-only; values stay 0.0–1.0).
PROGRESS_STEPS = 1000

#: Control kind → Qt widget class.  ``weave_lint`` mirrors this table to
#: compute state signatures without importing Qt — keep them in step.
WIDGET_FOR_KIND: Dict[str, type] = {
    "float": QDoubleSpinBox,
    "int": QSpinBox,
    "bool": QCheckBox,
    "choice": QComboBox,
    "text": QLineEdit,
    "display": QLabel,
    "progress": QProgressBar,
    "action": SyncButton,
}

_ROLE = {
    Role.INTERNAL: PortRole.INTERNAL,
    Role.BIDIRECTIONAL: PortRole.BIDIRECTIONAL,
    Role.DISPLAY: PortRole.DISPLAY,
}


# ───────────────────────────── widget factories ───────────────────────────

def _float(c: Float) -> QDoubleSpinBox:
    w = QDoubleSpinBox()
    w.setDecimals(c.decimals)
    w.setRange(c.minimum, c.maximum)
    w.setSingleStep(c.step)
    if c.suffix:
        w.setSuffix(c.suffix)
    w.setValue(c.default)
    return w


def _int(c: Int) -> QSpinBox:
    w = QSpinBox()
    w.setRange(c.minimum, c.maximum)
    w.setSingleStep(c.step)
    if c.suffix:
        w.setSuffix(c.suffix)
    w.setValue(c.default)
    return w


def _bool(c: Bool) -> QCheckBox:
    w = QCheckBox(c.text)
    w.setChecked(bool(c.default))
    return w


def _choice(c: Choice) -> QComboBox:
    w = QComboBox()
    for option in c.options:
        if isinstance(option, str):
            # No userData: the combo then reads back its text, exactly as
            # a hand-written ``addItems([...])`` combo does.
            w.addItem(option)
        else:
            w.addItem(str(option[0]), option[1])
    values = c.values()
    initial = c.initial()
    if initial in values:
        w.setCurrentIndex(values.index(initial))
    return w


def _text(c: Text) -> QLineEdit:
    w = QLineEdit()
    w.setText(c.default)
    if c.placeholder:
        w.setPlaceholderText(c.placeholder)
    return w


def _display(c: Display) -> QLabel:
    w = QLabel(str(c.default))
    w.setWordWrap(True)
    w.setMinimumWidth(160)
    if c.muted:
        w.setEnabled(False)
    return w


def _progress(c: Progress) -> QProgressBar:
    w = QProgressBar()
    w.setRange(0, PROGRESS_STEPS)
    w.setValue(to_widget_value(c, c.default))
    w.setTextVisible(False)
    w.setFixedHeight(8)
    return w


def _action(c: Action) -> SyncButton:
    w = SyncButton(initial_text=c.label or c.name)
    w.setMinimumWidth(90)
    w.setEnabled(c.enabled)
    return w


_FACTORIES: Dict[Type[Control], Callable[[Any], QWidget]] = {
    Float: _float, Int: _int, Bool: _bool, Choice: _choice, Text: _text,
    Display: _display, Progress: _progress, Action: _action,
}


def _factory_for(control: Control) -> Callable[[Any], QWidget]:
    for klass in type(control).__mro__:
        factory = _FACTORIES.get(klass)
        if factory is not None:
            return factory
    raise TypeError(f"no Qt renderer for control kind {type(control).__name__}")


# ───────────────────────────── value adaptation ───────────────────────────

def to_widget_value(control: Optional[Control], value: Any) -> Any:
    """Map a definition-level value onto what the widget stores.

    Only :class:`Progress` differs: definitions speak 0.0–1.0, the bar
    counts integer steps.
    """
    if isinstance(control, Progress):
        try:
            fraction = min(1.0, max(0.0, float(value)))
        except (TypeError, ValueError):
            fraction = 0.0
        return int(round(fraction * PROGRESS_STEPS))
    return value


# ───────────────────────────── in-place updates ───────────────────────────

def update_widget(widget: QWidget, old: Control, new: Control) -> bool:
    """Bring *widget* (built for *old*) in line with *new*, same kind.

    Returns ``False`` when the change cannot be applied in place (the
    caller then rebuilds the row).  The widget's *value* is left alone —
    Qt clamps it into a new range, exactly as a hand-written node that
    calls ``setRange`` gets.
    """
    if type(old) is not type(new):
        return False
    if new.description != old.description:
        widget.setToolTip(new.description)
    if isinstance(new, (Float, Int)):
        assert isinstance(old, (Float, Int))
        if isinstance(new, Float) and isinstance(old, Float) and new.decimals != old.decimals:
            widget.setDecimals(new.decimals)          # type: ignore[attr-defined]
        if (new.minimum, new.maximum) != (old.minimum, old.maximum):
            widget.setRange(new.minimum, new.maximum)  # type: ignore[attr-defined]
        if new.step != old.step:
            widget.setSingleStep(new.step)             # type: ignore[attr-defined]
        if new.suffix != old.suffix:
            widget.setSuffix(new.suffix)               # type: ignore[attr-defined]
        return True
    if isinstance(new, Choice):
        assert isinstance(old, Choice)
        if new.options != old.options:
            return False                               # rebuild: keeps it simple
        return True
    if isinstance(new, Text):
        assert isinstance(old, Text)
        if new.placeholder != old.placeholder:
            widget.setPlaceholderText(new.placeholder)  # type: ignore[attr-defined]
        return True
    if isinstance(new, Action):
        assert isinstance(old, Action)
        if new.label != old.label:
            widget.set_label(new.label or new.name)    # type: ignore[attr-defined]
        return True
    return True


# ───────────────────────────── rows ───────────────────────────────────────

def create_row_widget(item: Item) -> QWidget:
    """The widget for one row (a control or a layout item)."""
    if isinstance(item, Separator):
        return SeparatorLine()
    if isinstance(item, Heading):
        return QLabel(f"<b>{item.text}</b>")
    if not isinstance(item, Control):
        raise TypeError(f"nothing to render for {item!r}")
    widget = _factory_for(item)(item)
    if item.description:
        widget.setToolTip(item.description)
    return widget


def row_caption(item: Item) -> Optional[str]:
    """Form caption for *item*, or ``None`` for a full-width row.

    Buttons carry their text inside; every other labelled control gets a
    caption the dock mirror engine can lift.
    """
    if isinstance(item, Control) and item.label and not isinstance(item, Action):
        return f"{item.label}:"
    return None


def insert_row(form: QFormLayout, index: int, item: Item, widget: QWidget) -> None:
    caption = row_caption(item)
    if caption is None:
        form.insertRow(index, widget)
    else:
        form.insertRow(index, caption, widget)


def bind_control(wc: WidgetCore, control: Control, role: str, widget: QWidget,
                 on_action: Callable[[str], None]) -> None:
    """Register *widget* as *control*'s binding with its derived role."""
    if role == Role.ACTION:
        # No role/policy: SyncButton's contract supplies INTERNAL +
        # ACTION, so a relabel is never read as a graph edit.
        wc.register_widget(control.name, widget, description=control.description,
                           add_to_layout=False)
        widget.clicked.connect(  # type: ignore[attr-defined]
            lambda _checked=False, _name=control.name: on_action(_name))
        return
    policy = None
    if isinstance(control, ValueControl) and control.debounce_ms > 0:
        policy = debounced(control.debounce_ms)
    default = control.initial() if isinstance(control, ValueControl) \
        else to_widget_value(control, getattr(control, "default", None))
    wc.register_widget(
        control.name, widget,
        role=_ROLE[role], datatype=control.datatype, default=default,
        description=control.description, policy=policy,
        add_to_layout=False,
    )


# ───────────────────────────── whole body ─────────────────────────────────

def render_controls(layout: "Layout", node: Any,
                    on_action: Callable[[str], None]
                    ) -> Tuple[WidgetCore, List[Tuple["RowKey", QWidget]]]:
    """Build the node body for *layout* and bind it to *node*.

    Returns the WidgetCore and the ``(row key, widget)`` list whose index
    is the form row — the host keeps it to insert and remove single rows
    when a dynamic node changes shape.

    *on_action(name)* is called on the main thread when the button of
    :class:`Action` *name* is clicked (the dock mirror's clicks are
    proxied back to the same button by the mirror engine).
    """
    form = QFormLayout()
    form.setContentsMargins(5, 5, 5, 5)
    form.setSpacing(4)
    wc = WidgetCore(layout=form)
    wc.set_node(node)

    rows: List[Tuple["RowKey", QWidget]] = []
    for key, item in layout.rows():
        widget = create_row_widget(item)
        insert_row(form, len(rows), item, widget)
        if isinstance(item, Control):
            bind_control(wc, item, layout.role_of(item), widget, on_action)
        rows.append((key, widget))

    for trigger, mapping in layout.visibility_rules().items():
        wc.bind_visibility(trigger_port=trigger, mapping=mapping)

    return wc, rows
