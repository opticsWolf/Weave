# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Qt renderer for declarative controls: builds a node's form from its
**control schema** (``weave.spec.declaration``, manifest P1 / plan R7).

Every widget is made from a schema row -- a plain dict of kind, name,
label, role, default, range, options, visibility -- never from the
definition's dataclasses, so the form a definition gets is exactly the
form its exported declaration describes, and a renderer in another front
end (GPUI, a web view) builds the same form from the same rows. The
functions here take a schema row or a control (which is turned into its
row first).

The result is a populated :class:`WidgetCore` whose bindings are exactly
what a hand-written node of the same shape registers: one binding per
named control, under the control's name, with the role the definition
derives (``INTERNAL`` / ``BIDIRECTIONAL`` / ``DISPLAY``; buttons take
their contract's ``ACTION``). Rows go into a ``QFormLayout`` with
``addRow(label, widget)`` so the dock mirror engine clones captions and
decorative rows the way it always has.

This is the *only* module that knows which Qt widget stands for which
control kind. A different front end replaces this file, not the nodes.
"""
from __future__ import annotations

from typing import TYPE_CHECKING, Any, Callable, Dict, List, Optional, Tuple, Union

from PySide6.QtWidgets import (QCheckBox, QComboBox, QDoubleSpinBox,
                               QFormLayout, QLabel, QLineEdit, QProgressBar,
                               QSpinBox, QTextEdit, QWidget)

from weave.logger import get_logger
from weave.spec.declaration import control_schema
from weave.spec.fields import Control, LayoutItem, Role
from weave.widgetcore.binding_policy import debounced
from weave.widgetcore.core import WidgetCore
from weave.widgetcore.port_models import PortRole
from weave.widgets.markdown_widget import MarkdownWidget
from weave.widgets.path_history_picker import PathHistoryPicker
from weave.widgets.path_picker import PathPickerWidget
from weave.widgets.permission_tree import PermissionFileTreeWidget
from weave.widgets.separator_line import SeparatorLine
from weave.widgets.sync_button import SyncButton
from weave.widgets.table_display import TableDisplayWidget
from weave.widgets.table_value import TableValueWidget
from weave.widgets.text_list import TextListWidget
from weave.widgets.tree_choice import TreeChoiceWidget

if TYPE_CHECKING:
    from weave.library.code.widgets.code_widget import CodeWidget
    from weave.spec.structure import Layout, RowKey

log = get_logger("SpecRender")

def _code_widget() -> type:
    """``CodeWidget``, imported on first use: it lives in ``weave.library``,
    whose node modules import this one, so importing it here at load time
    is circular."""
    from weave.library.code.widgets.code_widget import CodeWidget
    return CodeWidget


class _KindWidgets(Dict[str, type]):
    """A dict whose ``None`` entries are filled on first lookup."""
    _LAZY = {"code": _code_widget}

    def __getitem__(self, kind: str) -> type:
        klass = super().__getitem__(kind)
        if klass is None:
            klass = self._LAZY[kind]()
            self[kind] = klass
        return klass

    def get(self, kind: str, default: Any = None) -> Any:  # type: ignore[override]
        return self[kind] if kind in self else default

Item = Union[Control, LayoutItem]

#: A control-schema row (``weave.spec.declaration.control_schema``).
Schema = Dict[str, Any]

__all__ = ["render_controls", "render_schema", "to_widget_value", "PROGRESS_STEPS",
           "WIDGET_FOR_KIND", "create_row_widget", "insert_row", "bind_control",
           "update_widget", "row_caption", "schema_of", "visibility_rules"]

#: Resolution of a :class:`Progress` bar (UI-only; values stay 0.0–1.0).
PROGRESS_STEPS = 1000

#: Control kind → Qt widget class.  ``weave_lint`` mirrors this table to
#: compute state signatures without importing Qt — keep them in step.
#: ``code`` resolves on first lookup (see :func:`_code_widget`).
WIDGET_FOR_KIND: Dict[str, type] = _KindWidgets({
    "float": QDoubleSpinBox,
    "int": QSpinBox,
    "bool": QCheckBox,
    "choice": QComboBox,
    "text": QLineEdit,
    "path": PathPickerWidget,
    "markdown": MarkdownWidget,
    "code": None,  # type: ignore[dict-item]
    "tree": TreeChoiceWidget,
    "table": TableValueWidget,
    "list": TextListWidget,
    "permission_tree": PermissionFileTreeWidget,
    "display": QLabel,
    "progress": QProgressBar,
    "action": SyncButton,
})

_ROLE = {
    Role.INTERNAL: PortRole.INTERNAL,
    Role.BIDIRECTIONAL: PortRole.BIDIRECTIONAL,
    Role.DISPLAY: PortRole.DISPLAY,
}


# ───────────────────────────── schema rows ────────────────────────────────

def schema_of(item: Union[Item, Schema], role: Optional[str] = None) -> Schema:
    """*item*'s control-schema row (a row is returned as it is)."""
    if isinstance(item, dict):
        return item
    return control_schema(item, role)


# ───────────────────────────── widget factories ───────────────────────────

def _float(s: Schema) -> QDoubleSpinBox:
    w = QDoubleSpinBox()
    w.setDecimals(s.get("decimals", 3))
    w.setRange(s.get("minimum", -1e9), s.get("maximum", 1e9))
    w.setSingleStep(s.get("step", 1.0))
    if s.get("suffix"):
        w.setSuffix(s["suffix"])
    w.setValue(s.get("default") or 0.0)
    return w


def _int(s: Schema) -> QSpinBox:
    w = QSpinBox()
    w.setRange(int(s.get("minimum", -2_147_483_647)), int(s.get("maximum", 2_147_483_647)))
    w.setSingleStep(int(s.get("step", 1)))
    if s.get("suffix"):
        w.setSuffix(s["suffix"])
    w.setValue(int(s.get("default") or 0))
    return w


def _bool(s: Schema) -> QCheckBox:
    w = QCheckBox(s.get("text", ""))
    w.setChecked(bool(s.get("default")))
    return w


def _choice(s: Schema) -> QComboBox:
    w = QComboBox()
    options = s.get("options", [])
    pairs = s.get("option_pairs") or [True] * len(options)
    for option, pair in zip(options, pairs, strict=True):
        if not pair:
            # No userData: the combo then reads back its text, exactly as
            # a hand-written ``addItems([...])`` combo does.
            w.addItem(option["label"])
        else:
            w.addItem(str(option["label"]), option["value"])
    values = [o["value"] for o in options]
    initial = s.get("default")
    if initial in values:
        w.setCurrentIndex(values.index(initial))
    return w


def _text(s: Schema) -> Union[QLineEdit, QTextEdit]:
    if s.get("multiline"):
        box = QTextEdit()
        box.setAcceptRichText(False)
        box.setPlainText(s.get("default") or "")
        if s.get("placeholder"):
            box.setPlaceholderText(s["placeholder"])
        return box
    w = QLineEdit()
    w.setText(s.get("default") or "")
    if s.get("placeholder"):
        w.setPlaceholderText(s["placeholder"])
    return w


def _path(s: Schema) -> Union[PathPickerWidget, PathHistoryPicker]:
    mode, filters = s.get("mode", "file"), list(s.get("filters") or [])
    keep = int(s.get("history") or 0)
    # A history: the field is an editable dropdown of the recent paths,
    # which the node saves as ``path_history`` (see ``spec_host``).
    w = (PathHistoryPicker(mode=mode, filters=filters, keep=keep) if keep
         else PathPickerWidget(mode=mode, filters=filters))
    w.set_path(s.get("default") or "")
    if s.get("placeholder"):
        w.line_edit.setPlaceholderText(s["placeholder"])
    return w


def _markdown(s: Schema) -> MarkdownWidget:
    w = MarkdownWidget(mode="editor")
    w.set_markdown(s.get("default") or "")
    return w


def _code(s: Schema) -> "CodeWidget":
    w = _code_widget()(mode="editor", language=s.get("language") or "python")
    w.set_code(s.get("default") or "")
    return w


def _tree(s: Schema) -> TreeChoiceWidget:
    w = TreeChoiceWidget(options=s.get("options") or [], checkable=bool(s.get("checkable")))
    w.set_value(s.get("default"))
    return w


def _table(s: Schema) -> TableValueWidget:
    w = TableValueWidget(columns=s.get("columns") or [], editable=s.get("editable", True))
    w.set_value(s.get("default") or [])
    return w


def _list(s: Schema) -> TextListWidget:
    w = TextListWidget(placeholder=s.get("placeholder") or "", editable=s.get("editable", True),
                       mode=s.get("mode") or "")
    w.set_value(s.get("default") or [])
    return w


def _permission_tree(s: Schema) -> PermissionFileTreeWidget:
    # The folders come later, from the node's display of this control.
    w = PermissionFileTreeWidget()
    w.set_value(s.get("default") or [])
    return w


def _plot_widget() -> type:
    """``ThemeAwarePlotWidget``, imported on first use: it brings in
    pyqtgraph, which only a plot needs."""
    from weave.widgets.theme_plot import ThemeAwarePlotWidget
    return ThemeAwarePlotWidget


def _display(s: Schema) -> QWidget:
    if s.get("format") == "plot":
        # Line series to read: `{"x", "ys"}` or one bare series.
        w = _plot_widget()()
        w.setMinimumSize(200, 150)
        w.set_value(s.get("default"))
        return w
    if s.get("format") == "table":
        # Data to read: never greyed out. A virtual view: rows or an array,
        # drawn a visible window at a time.
        w = TableDisplayWidget(columns=s.get("columns") or [])
        w.set_value(s.get("default") or [])
        return w
    if s.get("format") in ("code", "diff"):
        # A source listing or a diff: read-only, selectable, never greyed.
        mode = "diff" if s["format"] == "diff" else "display"
        w = _code_widget()(mode=mode, language=s.get("language") or "python")
        w.set_value(str(s.get("default") or ""))
        return w
    if s.get("format") == "markdown":
        # Rendered text to read and select: never greyed out, so `muted`
        # does not apply.
        w = MarkdownWidget(mode="display")
        w.set_value(str(s.get("default") or ""))
        return w
    w = QLabel(str(s.get("default", "")))
    w.setWordWrap(True)
    w.setMinimumWidth(160)
    if s.get("muted", True):
        w.setEnabled(False)
    return w


def _progress(s: Schema) -> QProgressBar:
    w = QProgressBar()
    w.setRange(0, PROGRESS_STEPS)
    w.setValue(to_widget_value(s, s.get("default", 0.0)))
    w.setTextVisible(False)
    w.setFixedHeight(8)
    return w


def _action(s: Schema) -> SyncButton:
    w = SyncButton(initial_text=s.get("label") or s["name"])
    w.setMinimumWidth(90)
    w.setEnabled(s.get("enabled", True))
    return w


_FACTORIES: Dict[str, Callable[[Schema], QWidget]] = {
    "float": _float, "int": _int, "bool": _bool, "choice": _choice, "text": _text,
    "path": _path, "markdown": _markdown, "code": _code, "tree": _tree, "table": _table, "list": _list,
    "permission_tree": _permission_tree, "display": _display, "progress": _progress,
    "action": _action,
}


# ───────────────────────────── value adaptation ───────────────────────────

def to_widget_value(control: Union[Control, Schema, None], value: Any) -> Any:
    """Map a definition-level value onto what the widget stores.

    Only a progress readout differs: definitions speak 0.0–1.0, the bar
    counts integer steps.
    """
    kind = control.get("kind") if isinstance(control, dict) else getattr(control, "kind", None)
    if kind == "progress":
        try:
            fraction = min(1.0, max(0.0, float(value)))
        except (TypeError, ValueError):
            fraction = 0.0
        return int(round(fraction * PROGRESS_STEPS))
    return value


# ───────────────────────────── in-place updates ───────────────────────────

def update_widget(widget: QWidget, old: Union[Item, Schema], new: Union[Item, Schema]) -> bool:
    """Bring *widget* (built for *old*) in line with *new*, same kind.

    Returns ``False`` when the change cannot be applied in place (the
    caller then rebuilds the row).  The widget's *value* is left alone —
    Qt clamps it into a new range, exactly as a hand-written node that
    calls ``setRange`` gets.
    """
    old, new = schema_of(old), schema_of(new)
    if old.get("kind") != new.get("kind"):
        return False
    kind = new["kind"]
    if new.get("description") != old.get("description"):
        widget.setToolTip(new.get("description") or "")
    if kind in ("float", "int"):
        if kind == "float" and new.get("decimals") != old.get("decimals"):
            widget.setDecimals(new["decimals"])          # type: ignore[attr-defined]
        if (new.get("minimum"), new.get("maximum")) != (old.get("minimum"), old.get("maximum")):
            widget.setRange(new["minimum"], new["maximum"])  # type: ignore[attr-defined]
        if new.get("step") != old.get("step"):
            widget.setSingleStep(new["step"])            # type: ignore[attr-defined]
        if new.get("suffix") != old.get("suffix"):
            widget.setSuffix(new.get("suffix") or "")    # type: ignore[attr-defined]
        return True
    if kind == "choice":
        if (new.get("options"), new.get("option_pairs")) != (old.get("options"), old.get("option_pairs")):
            return False                                 # rebuild: keeps it simple
        return True
    if kind == "text":
        if bool(new.get("multiline")) != bool(old.get("multiline")):
            return False                                 # a line edit or a text box
        if new.get("placeholder") != old.get("placeholder"):
            widget.setPlaceholderText(new.get("placeholder") or "")  # type: ignore[attr-defined]
        return True
    if kind == "path":
        keys = ("mode", "filters", "history")
        if any(new.get(k) != old.get(k) for k in keys):
            return False                                 # the dialog and the dropdown are fixed at build
        if new.get("placeholder") != old.get("placeholder"):
            widget.line_edit.setPlaceholderText(new.get("placeholder") or "")  # type: ignore[attr-defined]
        return True
    if kind == "display" and new.get("format", "plain") != old.get("format", "plain"):
        return False                                     # a label, a Markdown or code view
    if kind == "code" or (kind == "display" and new.get("format") in ("code", "diff")):
        if new.get("language") != old.get("language"):
            widget.set_language(new.get("language") or "python")  # type: ignore[attr-defined]
        return True
    if kind in ("tree", "table") or (kind == "display" and new.get("format") == "table"):
        keys = ("options", "checkable", "columns", "editable")
        return all(new.get(k) == old.get(k) for k in keys)   # else rebuild: items are built once
    if kind == "list":
        if new.get("placeholder") != old.get("placeholder"):
            widget.entry.setPlaceholderText(new.get("placeholder") or "")  # type: ignore[attr-defined]
        return (new.get("editable", True), new.get("mode") or "") == \
            (old.get("editable", True), old.get("mode") or "")       # buttons are built once
    if kind == "action":
        if new.get("label") != old.get("label"):
            widget.set_label(new.get("label") or new["name"])  # type: ignore[attr-defined]
        return True
    return True


# ───────────────────────────── rows ───────────────────────────────────────

def create_row_widget(item: Union[Item, Schema]) -> QWidget:
    """The widget for one row (a control or a layout item, or its row)."""
    s = schema_of(item)
    kind = s.get("kind")
    if kind == "separator":
        return SeparatorLine()
    if kind == "heading":
        return QLabel(f"<b>{s.get('text', '')}</b>")
    factory = _FACTORIES.get(kind)
    if factory is None or s.get("name") is None:
        raise TypeError(f"no Qt renderer for control kind {kind!r}")
    widget = factory(s)
    if s.get("description"):
        widget.setToolTip(s["description"])
    return widget


def row_caption(item: Union[Item, Schema]) -> Optional[str]:
    """Form caption for *item*, or ``None`` for a full-width row.

    Buttons carry their text inside; every other labelled control gets a
    caption the dock mirror engine can lift.
    """
    s = schema_of(item)
    if s.get("name") is not None and s.get("label") and s.get("kind") != "action":
        return f"{s['label']}:"
    return None


def insert_row(form: QFormLayout, index: int, item: Union[Item, Schema], widget: QWidget) -> None:
    caption = row_caption(item)
    if caption is None:
        form.insertRow(index, widget)
    else:
        form.insertRow(index, caption, widget)


def bind_control(wc: WidgetCore, control: Union[Control, Schema], role: Optional[str],
                 widget: QWidget, on_action: Callable[[str], None]) -> None:
    """Register *widget* as *control*'s binding with its role (*role*, or
    the row's own)."""
    s = schema_of(control, role)
    role = role or s.get("role") or Role.INTERNAL
    name = s["name"]
    if role == Role.ACTION:
        # No role/policy: SyncButton's contract supplies INTERNAL +
        # ACTION, so a relabel is never read as a graph edit.
        wc.register_widget(name, widget, description=s.get("description") or "",
                           add_to_layout=False)
        widget.clicked.connect(  # type: ignore[attr-defined]
            lambda _checked=False, _name=name: on_action(_name))
        return
    policy = None
    if s.get("debounce_ms", 0) > 0:
        policy = debounced(s["debounce_ms"])
    default = s.get("default") if s.get("persisted") else to_widget_value(s, s.get("default"))
    wc.register_widget(
        name, widget,
        role=_ROLE[role], datatype=s.get("datatype", "any"), default=default,
        description=s.get("description") or "", policy=policy,
        add_to_layout=False,
    )
    _wire_to_node(wc, name, widget)


def _wire_to_node(wc: WidgetCore, name: str, widget: QWidget) -> None:
    """Hook a widget that needs its node up to it.

    A widget that raises its own context menu (``handles_own_context_menu``
    with a ``context_menu_requested(global_pos)`` signal -- a plot, where
    a right *drag* zooms) gets the weave widget menu on that signal.  A
    widget with ``attach_node(node)`` is handed the node (a plot tints
    its zoom box in the header colour).
    """
    node = wc.node
    if node is None:
        return
    if getattr(widget, "handles_own_context_menu", False) and hasattr(widget, "context_menu_requested"):
        widget.context_menu_requested.connect(  # type: ignore[attr-defined]
            lambda pos, _wc=wc, _name=name, _w=widget: show_widget_menu(_wc, _name, _w, pos))
    attach = getattr(widget, "attach_node", None)
    if callable(attach):
        attach(node)


def show_widget_menu(wc: WidgetCore, name: str, widget: QWidget, global_pos: Any) -> None:
    """Open the weave widget menu for control *name* at *global_pos*: the
    same menu the canvas builds for a right-click on a widget."""
    node = wc.node
    canvas = node.scene() if node is not None else None
    binding = wc.get_binding(name)
    if canvas is None or binding is None:
        return
    try:
        from weave.widgetcore.menus import build_for
        menu = build_for(widget, binding, canvas)
    except Exception as exc:
        log.warning("Failed to build the %s menu: %s", name, exc)
        return
    if menu is not None:
        menu.exec(global_pos)


def visibility_rules(rows: List[Schema]) -> Dict[str, Dict[Any, List[str]]]:
    """The rows' ``show_when`` as ``{trigger: {value: [names]}}``: what
    ``WidgetCore.bind_visibility`` takes."""
    rules: Dict[str, Dict[Any, List[str]]] = {}
    for s in rows:
        show = s.get("show_when")
        if not show or s.get("name") is None:
            continue
        mapping = rules.setdefault(show["control"], {})
        for value in show["values"]:
            mapping.setdefault(value, []).append(s["name"])
    return rules


# ───────────────────────────── whole body ─────────────────────────────────

def render_schema(rows: List[Schema], node: Any, on_action: Callable[[str], None],
                  keys: Optional[List["RowKey"]] = None
                  ) -> Tuple[WidgetCore, List[Tuple["RowKey", QWidget]]]:
    """Build a node body from control-schema rows alone and bind it to *node*.

    Returns the WidgetCore and the ``(row key, widget)`` list whose index
    is the form row. *keys* are the rows' identities across rebuilds
    (``Layout.rows``); without them a control is keyed by its name and a
    layout row by its position.

    *on_action(name)* is called on the main thread when the button of the
    action *name* is clicked (the dock mirror's clicks are proxied back to
    the same button by the mirror engine).
    """
    form = QFormLayout()
    form.setContentsMargins(5, 5, 5, 5)
    form.setSpacing(4)
    wc = WidgetCore(layout=form)
    wc.set_node(node)

    out: List[Tuple["RowKey", QWidget]] = []
    for index, s in enumerate(rows):
        widget = create_row_widget(s)
        insert_row(form, len(out), s, widget)
        if s.get("name") is not None:
            bind_control(wc, s, s.get("role"), widget, on_action)
        if keys is not None:
            key = keys[index]
        elif s.get("name") is not None:
            key = ("control", s["name"])
        else:
            key = ("row", str(index))
        out.append((key, widget))

    for trigger, mapping in visibility_rules(rows).items():
        wc.bind_visibility(trigger_port=trigger, mapping=mapping)

    return wc, out


def render_controls(layout: "Layout", node: Any,
                    on_action: Callable[[str], None]
                    ) -> Tuple[WidgetCore, List[Tuple["RowKey", QWidget]]]:
    """Build the node body for *layout* -- from its control schema
    (:func:`weave.spec.declaration.form_schema`) -- and bind it to *node*.

    Returns the WidgetCore and the ``(row key, widget)`` list whose index
    is the form row — the host keeps it to insert and remove single rows
    when a dynamic node changes shape.
    """
    from weave.spec.declaration import form_schema
    keys = [key for key, _item in layout.rows()]
    return render_schema(form_schema(layout), node, on_action, keys)
