# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

mirror_contracts — Spec-based widget mirroring for NodePanel.
=============================================================
This module provides a contract-driven architecture for synchronizing
source and mirror Qt widgets. It supports scalar value binding, model/view
sharing, selection synchronization, view state proxying, and action signal forwarding.
Contracts are resolved via class attributes, custom registries, built-in mappings,
or auto-synthesis from Qt USER properties.
Resolution order: `__mirror__` class attr → custom registry → built-in types → USER property.
"""
from __future__ import annotations

import logging
import warnings
from dataclasses import dataclass, field, replace
from typing import Any, Callable, Dict, List, Optional, Tuple, TYPE_CHECKING, Union

from PySide6.QtCore import QMetaProperty, QItemSelectionModel, QModelIndex
from PySide6.QtWidgets import (
    QWidget,
    QSpinBox, QDoubleSpinBox,
    QLineEdit, QTextEdit, QPlainTextEdit, QTextBrowser,
    QComboBox, QCheckBox, QRadioButton, QSlider, QDial, QScrollBar,
    QLabel, QPushButton, QToolButton, QProgressBar,
    QTableView, QTreeView, QTableWidget, QTreeWidget, QListView, QListWidget
)

# Safe at runtime: weave.widgetcore's __init__ is lazy and binding_policy
# has no Qt / panel dependencies, so no import cycle is possible here.
from weave.widgetcore.binding_policy import ACTION, BindingPolicy

if TYPE_CHECKING:
    from weave.widgetcore.port_models import WidgetBinding

log = logging.getLogger("MirrorContract")

__all__ = [
    "MirrorContract",
    "register_mirror_contract",
    "unregister_mirror_contract",
    "resolve_mirror_contract",
    "wire_action_proxy",
    "wire_display_properties",
    "wire_shared_model",
    "wire_selection_sync",
    "disconnect_pairs",
    "wire_view_state_sync",
    "user_property",
    "read_user_property",
    "write_user_property",
    "USER_PROP_SENTINEL",
]

# ──────────────────────────────────────────────────────────────────────────────
# MirrorContract — the unified mirror contract
# ──────────────────────────────────────────────────────────────────────────────
@dataclass(frozen=True)
class MirrorContract:
    """Defines how a widget participates in source ↔ mirror synchronization.
    Specifies cloning strategies, value read/write operations, signal mappings,
    model/view sharing, selection sync, view state proxying, and action forwarding.
    Attributes:
    clone: Factory callable for instantiating a mirror widget from a source.
    read_value / write_value: Optional callables for custom value extraction/pushing.
    value_signal: Qt signal name emitted on primary value changes (e.g., "valueChanged").
    shared_model: If True, source and mirror share the same QAbstractItemModel.
    sync_selection: If True, enables bidirectional selection state synchronization.
    view_state_sync: Tuple of state names to mirror (e.g., scrollbars, expansion).
    action_signal: Qt signal name for user-triggered actions (e.g., "clicked").
    action_invoker: Optional callable to handle action invocations.
    display_properties: Sequence of (property_name, signal_name) tuples for visual sync.
    default_role / default_datatype: Fallback semantic role and type hints.
    default_policy: Fallback BindingPolicy applied when register_widget is called
        without an explicit ``role`` or ``policy`` (e.g. ACTION for buttons).
        A caller-supplied role or policy always wins over this.
    suppress_on_write: If True, blocks Qt signals during programmatic writes to prevent loops.
    """
    clone: Callable[[QWidget, Optional["WidgetBinding"]], QWidget]
    # --- Scalar Value Sync ---
    read_value: Optional[Callable[[QWidget], Any]] = None
    write_value: Optional[Callable[[QWidget, Any], None]] = None
    value_signal: Optional[str] = None
    # --- Model/View Sync ---
    shared_model: bool = False
    sync_selection: bool = False
    view_state_sync: Tuple[str, ...] = field(default_factory=tuple)
    # --- Action Proxy ---
    action_signal: Optional[str] = None
    action_invoker: Optional[Callable[[QWidget, Tuple[Any, ...]], None]] = None
    # --- Display & Auto-Wiring ---
    display_properties: Tuple[Tuple[str, str], ...] = field(default_factory=tuple)
    default_role: Optional[str] = None
    default_datatype: Optional[str] = None
    # --- Binding Policy ---
    default_policy: Optional[BindingPolicy] = None
    suppress_on_write: bool = True

# ──────────────────────────────────────────────────────────────────────────────
# USER property helpers
# ──────────────────────────────────────────────────────────────────────────────
USER_PROP_SENTINEL = object()

def user_property(widget: QWidget) -> Optional[QMetaProperty]:
    """Retrieve the Qt USER meta-property associated with a widget."""
    try:
        meta = widget.metaObject()
        if meta is None:
            return None
        prop = meta.userProperty()
    except Exception as e:
        log.debug(f"metaObject().userProperty() failed on {type(widget).__name__}: {e}")
        return None
    return prop if prop.isValid() else None

def read_user_property(widget: QWidget) -> Any:
    """Safely read the current value of a widget's Qt USER property."""
    prop = user_property(widget)
    if prop is None or not prop.isReadable():
        return USER_PROP_SENTINEL
    try:
        return prop.read(widget)
    except Exception as e:
        log.debug(f"USER property read failed on {type(widget).__name__}: {e}")
        return USER_PROP_SENTINEL

def write_user_property(widget: QWidget, value: Any) -> bool:
    """Safely write a value to a widget's Qt USER property."""
    prop = user_property(widget)
    if prop is None or not prop.isWritable():
        return False

    try:
        if prop.write(widget, value):
            return True
    except Exception as e:
        log.debug(f"USER property prop.write raised on {type(widget).__name__}: {e}")

    try:
        prop_name = prop.name()
        if isinstance(prop_name, (bytes, bytearray)):
            prop_name = bytes(prop_name).decode("utf-8")
        descriptor = getattr(type(widget), prop_name, None)
        if descriptor is not None and getattr(descriptor, "fset", None) is not None:
            descriptor.fset(widget, value)
            return True
    except Exception as e:
        log.debug(f"USER property descriptor fset failed on {type(widget).__name__}: {e}")

    return False

def _user_property_notify_name(widget: QWidget) -> Optional[str]:
    """Extract the notify signal name associated with a widget's Qt USER property."""
    prop = user_property(widget)
    if prop is None or not prop.hasNotifySignal():
        return None
    try:
        return bytes(prop.notifySignal().name()).decode("utf-8") or None
    except Exception as e:
        log.debug(f"USER property notifySignal() failed on {type(widget).__name__}: {e}")
        return None

# ──────────────────────────────────────────────────────────────────────────────
# Built-in clone factories for stock Qt widgets
# ──────────────────────────────────────────────────────────────────────────────
def _clone_spinbox(src: QSpinBox, _b: Any) -> QSpinBox:
    w = QSpinBox()
    w.setRange(src.minimum(), src.maximum())
    w.setSingleStep(src.singleStep())
    w.setPrefix(src.prefix())
    w.setSuffix(src.suffix())
    w.setWrapping(src.wrapping())
    w.setValue(src.value())
    return w

def _clone_double_spinbox(src: QDoubleSpinBox, _b: Any) -> QDoubleSpinBox:
    w = QDoubleSpinBox()
    w.setRange(src.minimum(), src.maximum())
    w.setSingleStep(src.singleStep())
    w.setDecimals(src.decimals())
    w.setPrefix(src.prefix())
    w.setSuffix(src.suffix())
    w.setWrapping(src.wrapping())
    w.setValue(src.value())
    return w

def _clone_combobox(src: QComboBox, _b: Any) -> QComboBox:
    w = QComboBox()
    w.setEditable(src.isEditable())
    for i in range(src.count()):
        data = src.itemData(i)
        if data is not None:
            w.addItem(src.itemText(i), data)
        else:
            w.addItem(src.itemText(i))
    w.setCurrentIndex(src.currentIndex())
    return w

def _clone_checkbox(src: QCheckBox, _b: Any) -> QCheckBox:
    w = QCheckBox(src.text())
    w.setTristate(src.isTristate())
    w.setChecked(src.isChecked())
    return w

def _clone_radiobutton(src: QRadioButton, _b: Any) -> QRadioButton:
    w = QRadioButton(src.text())
    w.setChecked(src.isChecked())
    return w

def _clone_slider(src: QSlider, _b: Any) -> QSlider:
    w = QSlider(src.orientation())
    w.setRange(src.minimum(), src.maximum())
    w.setSingleStep(src.singleStep())
    w.setPageStep(src.pageStep())
    w.setTickPosition(src.tickPosition())
    w.setTickInterval(src.tickInterval())
    w.setValue(src.value())
    return w

def _clone_dial(src: QDial, _b: Any) -> QDial:
    w = QDial()
    w.setRange(src.minimum(), src.maximum())
    w.setSingleStep(src.singleStep())
    w.setPageStep(src.pageStep())
    w.setWrapping(src.wrapping())
    w.setNotchesVisible(src.notchesVisible())
    w.setValue(src.value())
    return w

def _clone_scrollbar(src: QScrollBar, _b: Any) -> QScrollBar:
    w = QScrollBar(src.orientation())
    w.setRange(src.minimum(), src.maximum())
    w.setSingleStep(src.singleStep())
    w.setPageStep(src.pageStep())
    w.setValue(src.value())
    return w

def _clone_lineedit(src: QLineEdit, _b: Any) -> QLineEdit:
    w = QLineEdit(src.text())
    w.setPlaceholderText(src.placeholderText())
    w.setMaxLength(src.maxLength())
    w.setReadOnly(src.isReadOnly())
    return w

def _clone_textedit(src: QTextEdit, _b: Any) -> QTextEdit:
    w = QTextEdit()
    w.setPlainText(src.toPlainText())
    w.setReadOnly(src.isReadOnly())
    return w

def _clone_plaintextedit(src: QPlainTextEdit, _b: Any) -> QPlainTextEdit:
    w = QPlainTextEdit()
    w.setPlainText(src.toPlainText())
    w.setReadOnly(src.isReadOnly())
    return w

def _clone_textbrowser(src: QTextBrowser, _b: Any) -> QTextBrowser:
    w = QTextBrowser()
    w.setHtml(src.toHtml())
    w.setOpenExternalLinks(src.openExternalLinks())
    return w

def _clone_label(src: QLabel, _b: Any) -> QLabel:
    w = QLabel(src.text())
    w.setWordWrap(src.wordWrap())
    w.setAlignment(src.alignment())
    return w

def _clone_pushbutton(src: QPushButton, _b: Any) -> QPushButton:
    w = QPushButton(src.text())
    w.setCheckable(src.isCheckable())
    w.setChecked(src.isChecked())
    return w

def _clone_toolbutton(src: QToolButton, _b: Any) -> QToolButton:
    w = QToolButton()
    w.setText(src.text())
    w.setCheckable(src.isCheckable())
    w.setChecked(src.isChecked())
    return w

def _clone_progressbar(src: QProgressBar, _b: Any) -> QProgressBar:
    w = QProgressBar()
    w.setRange(src.minimum(), src.maximum())
    w.setOrientation(src.orientation())
    w.setFormat(src.format())
    w.setTextVisible(src.isTextVisible())
    w.setInvertedAppearance(src.invertedAppearance())
    w.setValue(src.value())

    # Calculate half height safely (handles un-rendered widgets and fixed heights)
    source_h = src.height()
    w.setFixedHeight(max(1, source_h))
    return w

def _clone_tableview(src: Union[QTableView, QTableWidget], _b: Any) -> QTableView:
    """Clones a QTableView. Works seamlessly as a mirror for QTableWidget too."""
    w = QTableView()
    w.setSelectionBehavior(src.selectionBehavior())
    w.setSelectionMode(src.selectionMode())
    w.setSortingEnabled(src.isSortingEnabled())
    w.setAlternatingRowColors(src.alternatingRowColors())
    return w

def _clone_treeview(src: Union[QTreeView, QTreeWidget], _b: Any) -> QTreeView:
    """Clones a QTreeView. Works seamlessly as a mirror for QTreeWidget too."""
    w = QTreeView()
    w.setSelectionBehavior(src.selectionBehavior())
    w.setSelectionMode(src.selectionMode())
    w.setSortingEnabled(src.isSortingEnabled())
    w.setAnimated(src.isAnimated())
    w.setHeaderHidden(src.isHeaderHidden())
    return w

def _clone_listview(src: Union[QListView, QListWidget], _b: Any) -> QListView:
    """Clones a QListView. Works seamlessly as a mirror for QListWidget too."""
    w = QListView()
    w.setSelectionBehavior(src.selectionBehavior())
    w.setSelectionMode(src.selectionMode())
    w.setAlternatingRowColors(src.alternatingRowColors())
    return w


# Populated with intelligent auto-wiring defaults
_BUILTIN_CONTRACTS: List[Tuple[type, MirrorContract]] = [
    # Complex Views
    (QTableWidget,   MirrorContract(clone=_clone_tableview, shared_model=True, sync_selection=True,
                                   view_state_sync=("horizontalScrollBar", "verticalScrollBar", "headerDataChanged"), default_datatype="dataframe")),
    (QTableView,     MirrorContract(clone=_clone_tableview, shared_model=True, sync_selection=True,
                                   view_state_sync=("horizontalScrollBar", "verticalScrollBar", "headerDataChanged"), default_datatype="dataframe")),
    (QTreeWidget,    MirrorContract(clone=_clone_treeview,  shared_model=True, sync_selection=True,
                                   view_state_sync=("expanded", "collapsed", "horizontalScrollBar", "verticalScrollBar"), default_datatype="dict_list")),
    (QTreeView,      MirrorContract(clone=_clone_treeview,  shared_model=True, sync_selection=True,
                                   view_state_sync=("expanded", "collapsed", "horizontalScrollBar", "verticalScrollBar"), default_datatype="dict_list")),
    (QListWidget,    MirrorContract(clone=_clone_listview,  shared_model=True, sync_selection=True,
                                   view_state_sync=("horizontalScrollBar", "verticalScrollBar"), default_datatype="list")),
    (QListView,      MirrorContract(clone=_clone_listview,  shared_model=True, sync_selection=True,
                                   view_state_sync=("horizontalScrollBar", "verticalScrollBar"), default_datatype="list")),

    # Scalars
    (QDoubleSpinBox, MirrorContract(clone=_clone_double_spinbox, value_signal="valueChanged", default_datatype="float")),
    (QSpinBox,       MirrorContract(clone=_clone_spinbox,        value_signal="valueChanged", default_datatype="int")),
    (QComboBox,      MirrorContract(clone=_clone_combobox,       value_signal="currentTextChanged", default_datatype="str")),
    (QRadioButton,   MirrorContract(clone=_clone_radiobutton,    value_signal="toggled", default_datatype="bool")),
    (QCheckBox,      MirrorContract(clone=_clone_checkbox,       value_signal="toggled", default_datatype="bool")),
    (QScrollBar,     MirrorContract(clone=_clone_scrollbar,      value_signal="valueChanged", default_datatype="int")),
    (QDial,          MirrorContract(clone=_clone_dial,           value_signal="valueChanged", default_datatype="int")),
    (QSlider,        MirrorContract(clone=_clone_slider,         value_signal="valueChanged", default_datatype="int")),
    (QTextBrowser,   MirrorContract(clone=_clone_textbrowser,    value_signal="textChanged", default_datatype="str")),
    (QLineEdit,      MirrorContract(clone=_clone_lineedit,       value_signal="textChanged", default_datatype="str")),
    (QTextEdit,      MirrorContract(clone=_clone_textedit,       value_signal="textChanged", default_datatype="str")),
    (QPlainTextEdit, MirrorContract(clone=_clone_plaintextedit,  value_signal="textChanged", default_datatype="str")),
    (QLabel,         MirrorContract(clone=_clone_label,          default_role="display")),
    (QToolButton,    MirrorContract(clone=_clone_toolbutton,     action_signal="clicked", default_role="internal", default_datatype="str", default_policy=ACTION)),
    (QPushButton,    MirrorContract(clone=_clone_pushbutton,     action_signal="clicked", default_role="internal", default_datatype="str", default_policy=ACTION)),
    (QProgressBar,   MirrorContract(clone=_clone_progressbar,    value_signal="valueChanged", default_role="display", default_datatype="int")),
]

# ──────────────────────────────────────────────────────────────────────────────
# Global registry & Resolution
# ──────────────────────────────────────────────────────────────────────────────
_CUSTOM_CONTRACTS: Dict[type, MirrorContract] = {}

def register_mirror_contract(widget_type: type, spec: MirrorContract, *, force: bool = False) -> None:
    """Register a custom mirror contract for a specific widget type."""
    existing = _CUSTOM_CONTRACTS.get(widget_type)
    if existing is not None and not force:
        if existing is spec:
            return
        raise RuntimeError(f"Contract for '{widget_type.__name__}' is already registered.")
    _CUSTOM_CONTRACTS[widget_type] = spec

def unregister_mirror_contract(widget_type: type) -> None:
    """Remove a custom mirror contract from the global registry."""
    _CUSTOM_CONTRACTS.pop(widget_type, None)

def _synthesise_from_user_property(widget: QWidget) -> Optional[MirrorContract]:
    """Attempt to auto-generate a MirrorContract from a widget's Qt USER property."""
    prop = user_property(widget)
    if prop is None or not prop.isReadable() or not prop.isWritable():
        return None

    cls = type(widget)
    notify = _user_property_notify_name(widget)

    def _default_clone(src: QWidget, _b: Any) -> QWidget:
        return cls()

    return MirrorContract(clone=_default_clone, value_signal=notify)

def resolve_mirror_contract(widget: QWidget) -> Optional[MirrorContract]:
    """Resolve the appropriate MirrorContract for a widget using priority-based lookup."""
    cls = type(widget)

    spec = cls.__dict__.get("__mirror__")
    if spec is None:
        for base in cls.__mro__[1:]:
            spec = base.__dict__.get("__mirror__")
            if spec is not None:
                break

    if isinstance(spec, MirrorContract):
        if spec.value_signal is None:
            notify = _user_property_notify_name(widget)
            if notify:
                spec = replace(spec, value_signal=notify)
        return spec

    spec = _CUSTOM_CONTRACTS.get(cls)
    if spec is not None:
        return spec

    for typ, builtin_contract in _BUILTIN_CONTRACTS:
        if isinstance(widget, typ):
            return builtin_contract

    return _synthesise_from_user_property(widget)

# ──────────────────────────────────────────────────────────────────────────────
# Wiring Logic (Actions, Display, Models, Selection, View States)
# ──────────────────────────────────────────────────────────────────────────────
def wire_action_proxy(
    spec: MirrorContract,
    source_widget: QWidget,
    mirror_widget: QWidget
) -> List[Tuple[Any, Callable]]:
    """Wires action signals from the MIRROR widget to invoke the SOURCE widget."""
    if not spec.action_signal:
        return []

    forwarders: List[Tuple[Any, Callable]] = []
    try:
        mirror_signal = getattr(mirror_widget, spec.action_signal)

        invoker = spec.action_invoker
        if invoker is None:
            def _default_invoker(src: QWidget, args: Tuple[Any, ...]) -> None:
                if hasattr(src, "click") and callable(src.click):
                    src.click()
                elif hasattr(src, "trigger") and callable(src.trigger):
                    src.trigger()
                else:
                    src_sig = getattr(src, spec.action_signal, None)
                    if src_sig is not None:
                        src_sig.emit(*args)
            invoker = _default_invoker

        def _on_action(*args, _invoker=invoker, _src=source_widget) -> None:
            try:
                _invoker(_src, args)
            except Exception as e:
                log.error(f"Action proxy invocation failed on source {type(_src).__name__}: {e}")

        mirror_signal.connect(_on_action)
        forwarders.append((mirror_signal, _on_action))
    except AttributeError:
        log.warning(f"Action signal '{spec.action_signal}' not found on mirror {type(mirror_widget).__name__}")

    return forwarders

def _resolve_property_reader(widget: QWidget, prop_name: str) -> Optional[Callable[[], Any]]:
    """Resolve a callable that reads *prop_name* from *widget*."""
    bool_name = f"is{prop_name[0].upper()}{prop_name[1:]}"
    bool_getter = getattr(widget, bool_name, None)
    if callable(bool_getter):
        return bool_getter

    bare = getattr(widget, prop_name, None)
    if callable(bare):
        return bare

    try:
        meta = widget.metaObject()
        if meta is not None and meta.indexOfProperty(prop_name) >= 0:
            return lambda _w=widget, _p=prop_name: _w.property(_p)
    except Exception:
        pass

    return None

def _resolve_property_writer(widget: QWidget, prop_name: str) -> Optional[Callable[[Any], None]]:
    """Resolve a callable that writes *prop_name* on *widget*."""
    setter_name = f"set{prop_name[0].upper()}{prop_name[1:]}"
    setter = getattr(widget, setter_name, None)
    if callable(setter):
        return setter

    try:
        meta = widget.metaObject()
        if meta is not None and meta.indexOfProperty(prop_name) >= 0:
            return lambda v, _w=widget, _p=prop_name: _w.setProperty(_p, v)
    except Exception:
        pass

    return None

def wire_display_properties(
    spec: MirrorContract,
    source_widget: QWidget,
    mirror_widget: QWidget,
) -> List[Tuple[Any, Callable]]:
    """Live-bind ancillary display properties source → mirror."""
    if not spec.display_properties:
        return []

    forwarders: List[Tuple[Any, Callable]] = []

    for prop_name, signal_name in spec.display_properties:
        reader = _resolve_property_reader(source_widget, prop_name)
        writer = _resolve_property_writer(mirror_widget, prop_name)

        if reader is None or writer is None:
            log.debug(
                f"wire_display_properties: skipping '{prop_name}' on "
                f"{type(source_widget).__name__} → {type(mirror_widget).__name__} "
                f"(reader={'ok' if reader else 'missing'}, "
                f"writer={'ok' if writer else 'missing'})"
            )
            continue

        def _push(*_args, _read=reader, _write=writer, _mir=mirror_widget, _prop=prop_name):
            try:
                value = _read()
            except Exception as exc:
                log.debug(f"display sync read failed for '{_prop}': {exc}")
                return
            was_blocked = _mir.signalsBlocked()
            _mir.blockSignals(True)
            try:
                _write(value)
            except Exception as exc:
                log.debug(f"display sync write failed for '{_prop}': {exc}")
            finally:
                _mir.blockSignals(was_blocked)

        _push()

        signal = getattr(source_widget, signal_name, None)
        if signal is None:
            log.debug(
                f"wire_display_properties: signal '{signal_name}' not found "
                f"on {type(source_widget).__name__} — '{prop_name}' will be "
                f"initial-only."
            )
            continue
        try:
            signal.connect(_push)
            forwarders.append((signal, _push))
        except Exception as exc:
            log.debug(
                f"wire_display_properties: connect failed for "
                f"'{signal_name}' on {type(source_widget).__name__}: {exc}"
            )

    return forwarders

def wire_shared_model(
    spec: MirrorContract,
    source_widget: QWidget,
    mirror_widget: QWidget
) -> None:
    """Assigns the source's data model to the mirror if shared_model is True."""
    if not spec.shared_model:
        return

    if hasattr(source_widget, "model") and hasattr(mirror_widget, "setModel"):
        model = source_widget.model()
        if model is not None:
            mirror_widget.setModel(model)

# Graceful degradation for shiboken6, as in ``panel/node_binding_mixin``.
try:
    from shiboken6 import isValid as _cpp_is_valid
except ImportError:
    def _cpp_is_valid(obj) -> bool:
        return True


def disconnect_pairs(pairs: List[Tuple[Any, Callable]]) -> None:
    """Disconnect every ``(signal, slot)`` in *pairs*, tolerating the dead.

    A sender whose C++ half is gone raises ``RuntimeError``; a pair that
    is no longer connected only warns (PySide returns ``False``).  Both
    are expected at teardown and stay quiet.  ``TypeError`` is not: it
    means an entry that is not a ``(signal, slot)`` pair, a bookkeeping
    bug — exactly how selection forwarders once went undisconnected on
    every panel teardown without a trace.  So it is logged.
    """
    for sig, slot in pairs:
        try:
            with warnings.catch_warnings():
                warnings.simplefilter("ignore", RuntimeWarning)
                sig.disconnect(slot)
        except RuntimeError:
            pass
        except TypeError as exc:
            log.warning(f"Malformed mirror connection {slot!r}: {exc}")


def _unwire_on_destroy(forwarders: List[Tuple[Any, Callable]],
                       *ends: QWidget) -> None:
    """Tie *forwarders* to the lifetime of every widget in *ends*.

    The forwarders live on the *other* end's signals, so a widget that
    dies without panel teardown would otherwise leave them firing into
    a corpse on every event.  The ``destroyed`` hookups are appended to
    *forwarders* themselves, so normal teardown releases them too.
    """
    pairs = list(forwarders)

    def _unwire(*_args) -> None:
        disconnect_pairs(pairs)

    for end in ends:
        end.destroyed.connect(_unwire)
        forwarders.append((end.destroyed, _unwire))


def wire_selection_sync(
    spec: MirrorContract,
    source_widget: QWidget,
    mirror_widget: QWidget
) -> List[Tuple[Any, Callable]]:
    """Binds the selection models of two widgets to keep highlight states in sync.

    A shared reentrancy guard (not signal blocking) breaks the echo:
    the receiving side's ``selectionChanged`` must still fire, or its
    view never repaints the highlight and widget-level followers
    (detail panes, row counters) go stale until the next local click.

    The forwarders capture the *views* and resolve the selection models
    on every fire, never the models snapshotted at wire time: either end
    may die outside panel teardown, and a snapshotted model then raises
    on every click.  A dead end makes the forwarder a no-op, and its
    ``destroyed`` removes the forwarders outright.

    Known limit: the connections sit on the selection models current at
    wire time, so a view that later calls ``setModel`` (and so gets a
    new selection model) stops syncing until the mirror is rebuilt.
    """
    if not spec.sync_selection:
        return []

    if not hasattr(source_widget, "selectionModel") or not hasattr(mirror_widget, "selectionModel"):
        return []

    src_sel = source_widget.selectionModel()
    mir_sel = mirror_widget.selectionModel()

    if src_sel is None or mir_sel is None:
        return []

    guard = {"active": False}

    def _copy(from_view: QWidget, to_view: QWidget) -> None:
        if guard["active"]:
            return
        if not (_cpp_is_valid(from_view) and _cpp_is_valid(to_view)):
            return
        src = from_view.selectionModel()
        dst = to_view.selectionModel()
        if src is None or dst is None:
            return
        guard["active"] = True
        try:
            sel = src.selection()
            dst.select(sel, QItemSelectionModel.ClearAndSelect)
            # select() never moves current, but detail panes and
            # row actions anchor on it — carry it over (NoUpdate keeps
            # the just-synced selection untouched).
            indexes = sel.indexes()
            dst.setCurrentIndex(
                indexes[0] if indexes else QModelIndex(),
                QItemSelectionModel.NoUpdate)
        finally:
            guard["active"] = False

    def _src_to_mir(*_args):
        _copy(source_widget, mirror_widget)

    def _mir_to_src(*_args):
        _copy(mirror_widget, source_widget)

    src_sel.selectionChanged.connect(_src_to_mir)
    mir_sel.selectionChanged.connect(_mir_to_src)

    forwarders: List[Tuple[Any, Callable]] = [
        (src_sel.selectionChanged, _src_to_mir),
        (mir_sel.selectionChanged, _mir_to_src),
    ]
    _unwire_on_destroy(forwarders, source_widget, mirror_widget)
    return forwarders


def _blocked_call(target: Any, method: str, *args: Any) -> None:
    """``target.method(*args)`` with *target*'s signals blocked.

    A no-op when *target*'s C++ half is gone, so a forwarder that
    outlives its target never raises.
    """
    if not _cpp_is_valid(target):
        return
    was = target.signalsBlocked()
    target.blockSignals(True)
    try:
        getattr(target, method)(*args)
    finally:
        target.blockSignals(was)


def wire_view_state_sync(
    spec: MirrorContract,
    source_widget: QWidget,
    mirror_widget: QWidget
) -> List[Tuple[Any, Callable]]:
    """Proxies specific view state methods (scrolling, expanding) across the widgets.

    Every target is checked for liveness on each fire, and the
    forwarders are removed when either widget is destroyed — the same
    lifetime rules as :func:`wire_selection_sync`.
    """
    if not spec.view_state_sync:
        return []

    forwarders: List[Tuple[Any, Callable]] = []

    for state in spec.view_state_sync:
        if state in ("expanded", "collapsed") and hasattr(source_widget, "expanded"):
            def _on_expanded(index, _mir=mirror_widget):
                _blocked_call(_mir, "expand", index)

            def _on_collapsed(index, _mir=mirror_widget):
                _blocked_call(_mir, "collapse", index)

            source_widget.expanded.connect(_on_expanded)
            source_widget.collapsed.connect(_on_collapsed)
            forwarders.extend([(source_widget.expanded, _on_expanded), (source_widget.collapsed, _on_collapsed)])

        elif state == "horizontalScrollBar" and hasattr(source_widget, "horizontalScrollBar"):
            src_bar = source_widget.horizontalScrollBar()
            mir_bar = mirror_widget.horizontalScrollBar()
            if src_bar and mir_bar:
                def _sync_h_scroll(val, _target=mir_bar):
                    _blocked_call(_target, "setValue", val)

                src_bar.valueChanged.connect(_sync_h_scroll)
                forwarders.append((src_bar.valueChanged, _sync_h_scroll))

        elif state == "verticalScrollBar" and hasattr(source_widget, "verticalScrollBar"):
            src_bar = source_widget.verticalScrollBar()
            mir_bar = mirror_widget.verticalScrollBar()
            if src_bar and mir_bar:
                def _sync_v_scroll(val, _target=mir_bar):
                    _blocked_call(_target, "setValue", val)

                src_bar.valueChanged.connect(_sync_v_scroll)
                forwarders.append((src_bar.valueChanged, _sync_v_scroll))

        elif state == "headerDataChanged" and hasattr(source_widget, "horizontalHeader"):
            src_header = source_widget.horizontalHeader()
            mir_header = mirror_widget.horizontalHeader()
            if src_header and mir_header:
                def _sync_section_resize(logicalIndex, oldSize, newSize, _target=mir_header):
                    _blocked_call(_target, "resizeSection", logicalIndex, newSize)

                src_header.sectionResized.connect(_sync_section_resize)
                forwarders.append((src_header.sectionResized, _sync_section_resize))

    if forwarders:
        _unwire_on_destroy(forwarders, source_widget, mirror_widget)
    return forwarders
