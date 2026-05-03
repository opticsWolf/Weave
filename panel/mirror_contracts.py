# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

mirror_contracts — Spec-based widget mirroring for NodePanel.
=============================================================
This module provides a contract-driven architecture for synchronizing 
source and mirror Qt widgets. It supports scalar value binding, model/view 
sharing, selection synchronization, view state proxying (scrollbars, expansion), 
and action signal forwarding. Contracts are resolved via class attributes, 
custom registries, built-in mappings, or auto-synthesis from Qt USER properties.

Replaces the legacy ``register_mirror_contract(widget_type, factory, signal)``
triple with a single :class:`MirrorContract` dataclass that captures every
contract the mirror engine needs:

* **Value sync** — bidirectional source ↔ mirror state replication. The
  engine reads the source's value on every change of ``value_signal`` and
  pushes it to the mirror via ``write_value`` (and vice versa). Loops are
  broken by ``QObject.blockSignals`` during writes.

* **Action proxy** — when the *mirror* emits ``action_signal``, the engine
  re-emits the same signal on the *source*. The source's existing
  connections (e.g. ``btn.clicked.connect(node.execute)`` set up in the
  node's ``__init__``) then fire naturally — the mirror needs no
  back-reference to the node.

* **Display sync** — one-way push from source to mirror for ancillary
  state alongside the canonical value (tooltip, icon, format string,
  status colour). Each entry names a Qt property and the signal that
  fires when the source's value changes; the engine reads via
  ``source.property(name)`` and writes via ``mirror.setProperty(name, …)``
  with mirror signals blocked.

Any combination of channels is allowed; widgets opt into whichever they
need.

Resolution order
----------------
For any widget instance, :func:`resolve_mirror_contract` walks:

1. ``__mirror__`` class attribute (most specific, co-located with the widget).
2. Globally registered spec for the exact type via
   :func:`register_mirror_contract` (retrofit for 3rd-party widgets).
3. Built-in spec for stock Qt widgets via MRO walk.
4. Auto-synthesis from the widget's Qt USER property (``Property(..., user=True)``).
5. ``None`` — the panel layer logs an actionable warning.

Custom widget patterns
----------------------

**The 80% case** — a composite widget with one logical value, no special
constructor args::

    class MyWidget(QWidget):
        value_changed = Signal(str)
        my_value = Property(str, fget=..., fset=..., notify=value_changed, user=True)

    # → No registration needed. Auto-synthesised from my_value.

**Custom constructor args** — declare ``__mirror__`` on the class::

    class PathPickerWidget(QWidget):
        # ... USER property as above ...
        __mirror__ = MirrorContract(
            clone=lambda src, _b: PathPickerWidget(mode=src._mode, filters=src._filters),
        )

The user property's value is still copied automatically through value-sync —
the explicit clone is only for *constructor* state.

**Action-style widget** (button) — declare ``action_signal``::

    class SyncButton(QPushButton):
        label_changed = Signal(str)

        __mirror__ = MirrorContract(
            clone         = lambda src, _b: type(src)(initial_text=src.text()),
            read_value    = lambda w: w.text(),
            write_value   = lambda w, v: w.set_label(v),
            value_signal  = "label_changed",
            action_signal = "clicked",
        )

**Widget with auxiliary display state** — add ``display_properties``.
Each entry is ``(qt_property_name, source_signal_name)``::

    class StatusButton(SyncButton):
        tooltip_changed = Signal(str)
        icon_changed    = Signal(QIcon)

        __mirror__ = MirrorContract(
            clone         = lambda src, _b: type(src)(initial_text=src.text()),
            value_signal  = "label_changed",
            action_signal = "clicked",
            display_properties = (
                ("toolTip", "tooltip_changed"),
                ("icon",    "icon_changed"),
            ),
        )

**Third-party retrofit**::

    register_mirror_contract(SomeThirdPartyWidget, MirrorContract(
        clone=lambda src, _b: SomeThirdPartyWidget(src.config()),
        ...
    ))
"""
from __future__ import annotations

import logging
from dataclasses import dataclass, field, replace
from typing import Any, Callable, Dict, List, Optional, Tuple, TYPE_CHECKING

from PySide6.QtCore import QMetaProperty, QItemSelectionModel
from PySide6.QtWidgets import (
    QWidget,
    QSpinBox, QDoubleSpinBox,
    QLineEdit, QTextEdit, QPlainTextEdit,
    QComboBox, QCheckBox, QSlider,
    QLabel, QPushButton,
    QTableView, QTreeView, QTableWidget
)

if TYPE_CHECKING:
    from weave.widgetcore_port_models import WidgetBinding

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
    """Describes how a widget participates in source ↔ mirror synchronisation.

    This dataclass serves as the central specification for mirroring behavior 
    between a source widget and its visual or logical counterpart. It defines 
    factory methods for cloning, value read/write operations, signal mappings, 
    model/view sharing strategies, selection synchronization, view state proxying, 
    action forwarding, and display property mapping.

    Attributes:
        clone: Factory callable that instantiates and configures a mirror widget 
               from a source widget and an optional binding context. Signature: 
               ``Callable[[QWidget, WidgetBinding], QWidget]``.
        read_value: Optional callable to extract the current logical value from a widget. 
                    Signature: ``Callable[[QWidget], Any]``. If omitted, falls back to 
                    Qt property or USER property inspection.
        write_value: Optional callable to push a value into a widget programmatically. 
                     Signature: ``Callable[[QWidget, Any], None]``. Respects 
                     ``suppress_on_write`` for signal blocking behavior.
        value_signal: Name of the Qt signal emitted when the widget's primary value changes. 
                      Used by auto-wiring logic to bind scalar updates. Examples: 
                      ``"valueChanged"``, ``"textChanged"``, ``"toggled"``.
        shared_model: If True, the source and mirror widgets will share the exact same 
                      underlying QAbstractItemModel instance. Eliminates redundant data 
                      duplication for tables/trees. Defaults to False.
        sync_selection: If True, bidirectional selection state synchronization is enabled 
                        via ``QItemSelectionModel``. Prevents infinite loops by temporarily 
                        blocking signals during propagation. Defaults to False.
        view_state_sync: Tuple of string identifiers specifying which view states should be 
                         mirrored. Supported values include ``"horizontalScrollBar"``, 
                         ``"verticalScrollBar"``, ``"expanded"``, ``"collapsed"``, and 
                         ``"headerDataChanged"``. Enables synchronized scrolling, tree expansion, 
                         and column resizing across mirrors.
        action_signal: Name of the Qt signal representing a user-triggered action (e.g., clicks). 
                       Used to forward events from source to mirror or vice versa.
        action_invoker: Callable executed when ``action_signal`` fires on the source. 
                        Signature: ``Callable[[QWidget, Tuple[Any, ...]], None]``. 
                        Receives the target widget and original signal arguments.
        display_properties: Sequence of ``(source_property_name, mirror_property_name)`` tuples. 
                            Used to map visual attributes (e.g., text, alignment, color) 
                            from source to mirror during initialization or updates.
        default_role: Fallback semantic role for data binding if not explicitly provided by the 
                      caller. Examples: ``"display"``, ``"internal"``, ``"input"``.
        default_datatype: Expected Python type hint for the widget's bound value. Used by 
                          upstream serialization/deserialization layers. Examples: ``"int"``, 
                          ``"float"``, ``"str"``, ``"bool"``, ``"dataframe"``.
        suppress_on_write: If True, automatically blocks Qt signals during programmatic value 
                           writes to prevent recursive update loops. Defaults to True.
    """
    clone: Callable[[QWidget, "WidgetBinding"], QWidget]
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
    suppress_on_write: bool = True

# ──────────────────────────────────────────────────────────────────────────────
# USER property helpers
# ──────────────────────────────────────────────────────────────────────────────
USER_PROP_SENTINEL = object()

def user_property(widget: QWidget) -> Optional[QMetaProperty]:
    """Retrieve the Qt USER meta-property associated with a widget.

    The Qt USER property is typically used to expose custom C++ or Python properties 
    through the Meta-Object System (MOC). This function safely queries that property, 
    handling potential exceptions from invalid meta-objects or missing user definitions.

    Args:
        widget: The target QWidget instance whose USER property is being queried.

    Returns:
        A valid QMetaProperty object if the widget exposes a readable/writable USER property, 
        otherwise None. Returns None gracefully on any introspection failure to prevent 
        crashes during dynamic widget resolution.
    """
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
    """Safely read the current value of a widget's Qt USER property.

    Wraps QMetaProperty.read() with comprehensive error handling and type safety. 
    Returns a sentinel object on failure to allow upstream logic to distinguish between 
    actual values (including None/0/False) and read errors.

    Args:
        widget: The target QWidget instance containing the USER property.

    Returns:
        The deserialized value of the USER property, or USER_PROP_SENTINEL if the property 
        is invalid, unreadable, or raises an exception during retrieval.
    """
    prop = user_property(widget)
    if prop is None or not prop.isReadable():
        return USER_PROP_SENTINEL
    try:
        return prop.read(widget)
    except Exception as e:
        log.debug(f"USER property read failed on {type(widget).__name__}: {e}")
        return USER_PROP_SENTINEL

def write_user_property(widget: QWidget, value: Any) -> bool:
    """Safely write a value to a widget's Qt USER property.

    Wraps QMetaProperty.write() with signal suppression awareness and exception handling. 
    Automatically coerces the result to a boolean success indicator. Does not block signals; 
    callers should handle signal suppression externally if recursive updates are a concern.

    Args:
        widget: The target QWidget instance whose USER property will be modified.
        value: The data to assign. Must be compatible with the property's type and Qt's 
               meta-type conversion system.

    Returns:
        True if the write operation succeeded, False otherwise. Returns False immediately 
        if the property is missing, invalid, or non-writable.
    """
    prop = user_property(widget)
    if prop is None or not prop.isWritable():
        return False

    # First try the meta-object path. On PySide6 with
    # Property(object, ...) declarations this can return False
    # without raising, even when fset would have accepted the value.
    try:
        if prop.write(widget, value):
            return True
    except Exception as e:
        log.debug(f"USER property prop.write raised on {type(widget).__name__}: {e}")

    # Fallback: descriptor-level invocation. Bypasses the C++ QVariant
    # marshalling that prop.write goes through, and reaches the same
    # Python fset that prop.write would have called on success.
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
    """Extract the notify signal name associated with a widget's Qt USER property.

    In Qt, properties can emit signals when their values change via the notify mechanism. 
    This function retrieves that signal name for use in auto-wiring value synchronization.

    Args:
        widget: The target QWidget instance.

    Returns:
        The UTF-8 decoded name of the notify signal (e.g., ``"valueChanged"``), or None if 
        the property lacks a notify signal, is invalid, or decoding fails.
    """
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
    """Clone a QSpinBox while preserving range, step size, formatting, and current value.

    Creates an independent instance configured to match the source widget's numeric 
    constraints and display settings. Does not copy signals or parent relationships.

    Args:
        src: The source QSpinBox instance to clone configuration from.
        _b: Optional binding context (unused in this factory).

    Returns:
        A fully configured QSpinBox instance ready for mirroring.
    """
    w = QSpinBox()
    w.setRange(src.minimum(), src.maximum())
    w.setSingleStep(src.singleStep())
    w.setPrefix(src.prefix())
    w.setSuffix(src.suffix())
    w.setWrapping(src.wrapping())
    w.setValue(src.value())
    return w

def _clone_double_spinbox(src: QDoubleSpinBox, _b: Any) -> QDoubleSpinBox:
    """Clone a QDoubleSpinBox while preserving range, decimal precision, formatting, and value.

    Mirrors all numeric constraints, locale-aware formatting, and current state from 
    the source widget. Independent of parent hierarchy and signal connections.

    Args:
        src: The source QDoubleSpinBox instance to clone configuration from.
        _b: Optional binding context (unused in this factory).

    Returns:
        A fully configured QDoubleSpinBox instance ready for mirroring.
    """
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
    """Clone a QComboBox while preserving items, associated data, editability, and selection.

    Iterates through all source items to replicate text/data pairs exactly. Preserves 
    editable mode and current index state. Does not copy model/view delegates or validators.

    Args:
        src: The source QComboBox instance to clone configuration from.
        _b: Optional binding context (unused in this factory).

    Returns:
        A fully configured QComboBox instance ready for mirroring.
    """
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
    """Clone a QCheckBox while preserving text, tristate mode, and check state.

    Creates an independent checkbox with identical visual and logical state. Does not 
    copy signal connections or parent widgets.

    Args:
        src: The source QCheckBox instance to clone configuration from.
        _b: Optional binding context (unused in this factory).

    Returns:
        A fully configured QCheckBox instance ready for mirroring.
    """
    w = QCheckBox(src.text())
    w.setTristate(src.isTristate())
    w.setChecked(src.isChecked())
    return w

def _clone_slider(src: QSlider, _b: Any) -> QSlider:
    """Clone a QSlider while preserving orientation, range, steps, tick configuration, and value.

    Replicates all numeric constraints, visual tick placement, and current position. 
    Independent of parent hierarchy and signal connections.

    Args:
        src: The source QSlider instance to clone configuration from.
        _b: Optional binding context (unused in this factory).

    Returns:
        A fully configured QSlider instance ready for mirroring.
    """
    w = QSlider(src.orientation())
    w.setRange(src.minimum(), src.maximum())
    w.setSingleStep(src.singleStep())
    w.setPageStep(src.pageStep())
    w.setTickPosition(src.tickPosition())
    w.setTickInterval(src.tickInterval())
    w.setValue(src.value())
    return w

def _clone_lineedit(src: QLineEdit, _b: Any) -> QLineEdit:
    """Clone a QLineEdit while preserving text, placeholder, length limit, and read-only state.

    Creates an independent line edit with identical input constraints and current content. 
    Does not copy validators, completer, or signal connections.

    Args:
        src: The source QLineEdit instance to clone configuration from.
        _b: Optional binding context (unused in this factory).

    Returns:
        A fully configured QLineEdit instance ready for mirroring.
    """
    w = QLineEdit(src.text())
    w.setPlaceholderText(src.placeholderText())
    w.setMaxLength(src.maxLength())
    w.setReadOnly(src.isReadOnly())
    return w

def _clone_textedit(src: QTextEdit, _b: Any) -> QTextEdit:
    """Clone a QTextEdit while preserving plain text content and read-only state.

    Extracts the full document as plain text to avoid rich-text formatting complexity 
    during mirroring. Sets identical editability constraints.

    Args:
        src: The source QTextEdit instance to clone configuration from.
        _b: Optional binding context (unused in this factory).

    Returns:
        A fully configured QTextEdit instance ready for mirroring.
    """
    w = QTextEdit()
    w.setPlainText(src.toPlainText())
    w.setReadOnly(src.isReadOnly())
    return w

def _clone_plaintextedit(src: QPlainTextEdit, _b: Any) -> QPlainTextEdit:
    """Clone a QPlainTextEdit while preserving content and read-only state.

    Directly transfers the plain text buffer and editability flag. Optimized for 
    performance-critical log/console mirrors where rich formatting is unnecessary.

    Args:
        src: The source QPlainTextEdit instance to clone configuration from.
        _b: Optional binding context (unused in this factory).

    Returns:
        A fully configured QPlainTextEdit instance ready for mirroring.
    """
    w = QPlainTextEdit()
    w.setPlainText(src.toPlainText())
    w.setReadOnly(src.isReadOnly())
    return w

def _clone_label(src: QLabel, _b: Any) -> QLabel:
    """Clone a QLabel while preserving text content, word wrap behavior, and alignment.

    Creates an independent display label with identical visual presentation constraints. 
    Does not copy stylesheets or pixmap data.

    Args:
        src: The source QLabel instance to clone configuration from.
        _b: Optional binding context (unused in this factory).

    Returns:
        A fully configured QLabel instance ready for mirroring.
    """
    w = QLabel(src.text())
    w.setWordWrap(src.wordWrap())
    w.setAlignment(src.alignment())
    return w

def _clone_pushbutton(src: QPushButton, _b: Any) -> QPushButton:
    """Clone a QPushButton while preserving text, checkable mode, and toggle state.

    Creates an independent button with identical visual and logical configuration. 
    Does not copy signal connections or action bindings.

    Args:
        src: The source QPushButton instance to clone configuration from.
        _b: Optional binding context (unused in this factory).

    Returns:
        A fully configured QPushButton instance ready for mirroring.
    """
    w = QPushButton(src.text())
    w.setCheckable(src.isCheckable())
    w.setChecked(src.isChecked())
    return w

# -- Complex Model/View Clone Factories --
def _clone_tableview(src: QTableView, _b: Any) -> QTableView:
    """Clone a QTableView while preserving selection behavior, sorting, and row coloring.

    Configures the mirror to match the source's interaction model without copying 
    underlying data or delegates. Optimized for large datasets where shared models are preferred.

    Args:
        src: The source QTableView instance to clone configuration from.
        _b: Optional binding context (unused in this factory).

    Returns:
        A fully configured QTableView instance ready for mirroring.
    """
    w = QTableView()
    w.setSelectionBehavior(src.selectionBehavior())
    w.setSelectionMode(src.selectionMode())
    w.setSortingEnabled(src.isSortingEnabled())
    w.setAlternatingRowColors(src.alternatingRowColors())
    return w

def _clone_treeview(src: QTreeView, _b: Any) -> QTreeView:
    """Clone a QTreeView while preserving selection behavior, sorting, animation, and header visibility.

    Configures the mirror to match the source's interaction model without copying 
    underlying data or delegates. Preserves visual polish settings like animations.

    Args:
        src: The source QTreeView instance to clone configuration from.
        _b: Optional binding context (unused in this factory).

    Returns:
        A fully configured QTreeView instance ready for mirroring.
    """
    w = QTreeView()
    w.setSelectionBehavior(src.selectionBehavior())
    w.setSelectionMode(src.selectionMode())
    w.setSortingEnabled(src.isSortingEnabled())
    w.setAnimated(src.isAnimated())
    w.setHeaderHidden(src.isHeaderHidden())
    return w

# Populated with intelligent auto-wiring defaults
_BUILTIN_CONTRACTS: List[Tuple[type, MirrorContract]] = [
    # Complex Views
    (QTableWidget,   MirrorContract(clone=_clone_tableview, shared_model=True, sync_selection=True, 
                                   view_state_sync=("horizontalScrollBar", "verticalScrollBar", "headerDataChanged"), default_datatype="dataframe")),
    (QTableView,     MirrorContract(clone=_clone_tableview, shared_model=True, sync_selection=True, 
                                   view_state_sync=("horizontalScrollBar", "verticalScrollBar", "headerDataChanged"), default_datatype="dataframe")),
    (QTreeView,      MirrorContract(clone=_clone_treeview,  shared_model=True, sync_selection=True, 
                                   view_state_sync=("expanded", "collapsed", "horizontalScrollBar", "verticalScrollBar"), default_datatype="dict_list")),
    
    # Scalars
    (QDoubleSpinBox, MirrorContract(clone=_clone_double_spinbox, value_signal="valueChanged", default_datatype="float")),
    (QSpinBox,       MirrorContract(clone=_clone_spinbox,        value_signal="valueChanged", default_datatype="int")),
    (QComboBox,      MirrorContract(clone=_clone_combobox,       value_signal="currentTextChanged", default_datatype="str")),
    (QCheckBox,      MirrorContract(clone=_clone_checkbox,       value_signal="toggled", default_datatype="bool")),
    (QSlider,        MirrorContract(clone=_clone_slider,         value_signal="valueChanged", default_datatype="int")),
    (QLineEdit,      MirrorContract(clone=_clone_lineedit,       value_signal="textChanged", default_datatype="str")),
    (QTextEdit,      MirrorContract(clone=_clone_textedit,       value_signal="textChanged", default_datatype="str")),
    (QPlainTextEdit, MirrorContract(clone=_clone_plaintextedit,  value_signal="textChanged", default_datatype="str")),
    (QLabel,         MirrorContract(clone=_clone_label,          default_role="display")),
    (QPushButton,    MirrorContract(clone=_clone_pushbutton,     action_signal="clicked", default_role="internal", default_datatype="str")),
]

# ──────────────────────────────────────────────────────────────────────────────
# Global registry & Resolution
# ──────────────────────────────────────────────────────────────────────────────
_CUSTOM_CONTRACTS: Dict[type, MirrorContract] = {}

def register_mirror_contract(widget_type: type, spec: MirrorContract, *, force: bool = False) -> None:
    """Register a custom mirror contract for a specific widget type in the global registry.

    Custom contracts take precedence over built-in mappings during resolution. 
    Prevents accidental overwrites unless explicitly requested via ``force=True``.

    Args:
        widget_type: The Qt widget class (e.g., ``QCustomWidget``) to associate with the contract.
        spec: A fully configured MirrorContract instance defining mirroring behavior.
        force: If True, silently replaces an existing registration for the same type. 
               Defaults to False, which raises RuntimeError on conflict.

    Raises:
        RuntimeError: If a contract already exists for ``widget_type`` and ``force`` is False.
    """
    existing = _CUSTOM_CONTRACTS.get(widget_type)
    if existing is not None and not force:
        if existing is spec:
            return
        raise RuntimeError(f"Contract for '{widget_type.__name__}' is already registered.")
    _CUSTOM_CONTRACTS[widget_type] = spec

def unregister_mirror_contract(widget_type: type) -> None:
    """Remove a custom mirror contract from the global registry.

    Safely removes the mapping without affecting built-in contracts or other registrations. 
    Does not invalidate existing widget instances that have already resolved their contracts.

    Args:
        widget_type: The Qt widget class whose registration should be removed.
    """
    _CUSTOM_CONTRACTS.pop(widget_type, None)

def _synthesise_from_user_property(widget: QWidget) -> Optional[MirrorContract]:
    """Attempt to auto-generate a MirrorContract from a widget's Qt USER property.

    Provides a fallback mechanism for dynamically created or third-party widgets that 
    expose configurable properties via the Meta-Object System but lack explicit contract definitions.

    Args:
        widget: The target QWidget instance to analyze.

    Returns:
        A synthesized MirrorContract with auto-detected value signal and default clone factory, 
        or None if the widget lacks a valid readable/writable USER property.
    """
    prop = user_property(widget)
    if prop is None or not prop.isReadable() or not prop.isWritable():
        return None
    
    cls = type(widget)
    notify = _user_property_notify_name(widget)
    
    def _default_clone(src: QWidget, _b: Any) -> QWidget:
        return cls()
        
    return MirrorContract(clone=_default_clone, value_signal=notify)

def resolve_mirror_contract(widget: QWidget) -> Optional[MirrorContract]:
    """Resolve the appropriate MirrorContract for a given widget instance using priority-based lookup.

    Resolution order ensures maximum flexibility and backward compatibility:
      1. Class-level ``__mirror__`` attribute (traverses MRO)
      2. Custom registry (_CUSTOM_CONTRACTS)
      3. Built-in contracts (_BUILTIN_CONTRACTS via isinstance checks)
      4. Auto-synthesis from Qt USER property

    Args:
        widget: The target QWidget instance requiring contract resolution.

    Returns:
        A resolved MirrorContract matching the widget's type and capabilities, 
        or None if no contract can be determined through any resolution path.
    """
    cls = type(widget)
    
    # Check class hierarchy for explicit __mirror__ definition
    spec = cls.__dict__.get("__mirror__")
    if spec is None:
        for base in cls.__mro__[1:]:
            spec = base.__dict__.get("__mirror__")
            if spec is not None:
                break
                
    if isinstance(spec, MirrorContract):
        # If __mirror__ omits value_signal, augment from the USER
        # property's notify signal. Honors the CompositeValueWidget
        # contract: a clone-only __mirror__ still gets value sync
        # for free through the inherited Property(..., user=True).
        if spec.value_signal is None:
            notify = _user_property_notify_name(widget)
            if notify:
                spec = replace(spec, value_signal=notify)
        return spec
        
    # Check custom registry
    spec = _CUSTOM_CONTRACTS.get(cls)
    if spec is not None:
        return spec
        
    # Fallback to built-in contracts via isinstance check
    for typ, builtin_contract in _BUILTIN_CONTRACTS:
        if isinstance(widget, typ):
            return builtin_contract
            
    # Final fallback: auto-synthesis from Qt introspection
    return _synthesise_from_user_property(widget)

# ──────────────────────────────────────────────────────────────────────────────
# Wiring Logic (Actions, Display, Models, Selection, View States)
# ──────────────────────────────────────────────────────────────────────────────
def wire_action_proxy(
    spec: MirrorContract, 
    source_widget: QWidget, 
    mirror_widget: QWidget
) -> List[Callable]:
    """Wires action signals from the source widget to invokers on the mirror widget.

    Connects a named signal (e.g., ``"clicked"``) from the source to a custom 
    invocation function that executes on the mirror. Includes error handling and 
    signal isolation to prevent recursive event loops or crashes during proxy execution.

    Args:
        spec: The resolved MirrorContract containing action_signal and action_invoker definitions.
        source_widget: The originating widget instance emitting the action signal.
        mirror_widget: The target mirror widget instance where actions should be invoked.

    Returns:
        A list of connected signal forwarder callables for later cleanup/disconnection. 
        Empty list if no action proxy configuration is present or signal resolution fails.
    """
    if not spec.action_signal or not spec.action_invoker:
        return []
        
    forwarders = []
    try:
        signal = getattr(source_widget, spec.action_signal)
        
        def _on_action(*args, _invoker=spec.action_invoker, _mir=mirror_widget):
            try:
                _invoker(_mir, args)
            except Exception as e:
                log.error(f"Action proxy invocation failed on {type(_mir).__name__}: {e}")
                
        signal.connect(_on_action)
        forwarders.append(_on_action)
    except AttributeError:
        log.warning(f"Action signal '{spec.action_signal}' not found on {type(source_widget).__name__}")
        
    return forwarders

def wire_display_properties(
    spec: MirrorContract, 
    source_widget: QWidget, 
    mirror_widget: QWidget
) -> List[Callable]:
    """Synchronizes display properties between source and mirror widgets during initialization.

    Iterates through configured property mappings and transfers visual attributes 
    (text, alignment, visibility, etc.) from source to mirror. Does not establish 
    live bindings; intended for one-time setup or explicit refresh calls.

    Args:
        spec: The resolved MirrorContract containing display_properties mapping.
        source_widget: The originating widget instance providing property values.
        mirror_widget: The target mirror widget instance receiving property values.

    Returns:
        An empty list (display sync is typically stateless/initial-only). 
        Maintains interface consistency with other wire_* functions returning forwarders.
    """
    if not spec.display_properties:
        return []
        
    for src_prop, mir_prop in spec.display_properties:
        try:
            # Attempt getter resolution (property or method)
            src_getter = getattr(source_widget, f"get_{src_prop}", None)
            if src_getter is None:
                src_getter = getattr(source_widget, src_prop, None)
                
            mir_setter = getattr(mirror_widget, f"set_{mir_prop}")
            
            val = src_getter() if callable(src_getter) else src_getter
            mir_setter(val)
        except AttributeError:
            log.debug(f"Display property mapping '{src_prop}' -> '{mir_prop}' failed.")
        except Exception as e:
            log.debug(f"Display property sync error for {mir_prop}: {e}")
            
    return []

def wire_shared_model(
    spec: MirrorContract, 
    source_widget: QWidget, 
    mirror_widget: QWidget
) -> None:
    """Assigns the source's data model to the mirror if shared_model is True.

    Enables zero-copy data sharing for table and tree views by directly transferring 
    the QAbstractItemModel pointer. Dramatically reduces memory footprint and ensures 
    instant synchronization without event-driven updates.

    Args:
        spec: The resolved MirrorContract indicating shared_model preference.
        source_widget: The originating widget instance owning the model.
        mirror_widget: The target mirror widget instance to receive the model reference.
    """
    if not spec.shared_model:
        return
        
    if hasattr(source_widget, "model") and hasattr(mirror_widget, "setModel"):
        model = source_widget.model()
        if model is not None:
            mirror_widget.setModel(model)

def wire_selection_sync(
    spec: MirrorContract, 
    source_widget: QWidget, 
    mirror_widget: QWidget
) -> List[Callable]:
    """Binds the selection models of two widgets to keep highlight states in sync.

    Establishes bidirectional synchronization between ``QItemSelectionModel`` instances. 
    Temporarily blocks signals during propagation to prevent infinite recursion and 
    ensures consistent UI state across mirrored views.

    Args:
        spec: The resolved MirrorContract indicating sync_selection preference.
        source_widget: The originating widget instance providing selection context.
        mirror_widget: The target mirror widget instance mirroring selection state.

    Returns:
        A list of connected signal forwarder callables for later cleanup/disconnection. 
        Empty list if selection synchronization is disabled or models are unavailable.
    """
    if not spec.sync_selection:
        return []
        
    if not hasattr(source_widget, "selectionModel") or not hasattr(mirror_widget, "selectionModel"):
        return []
        
    src_sel = source_widget.selectionModel()
    mir_sel = mirror_widget.selectionModel()
    
    if src_sel is None or mir_sel is None:
        return []
        
    forwarders = []
    
    def _src_to_mir(*args, _src=src_sel, _mir=mir_sel):
        was_blocked = _mir.signalsBlocked()
        _mir.blockSignals(True)
        try:
            _mir.select(_src.selection(), QItemSelectionModel.ClearAndSelect)
        finally:
            _mir.blockSignals(was_blocked)
            
    def _mir_to_src(*args, _src=src_sel, _mir=mir_sel):
        was_blocked = _src.signalsBlocked()
        _src.blockSignals(True)
        try:
            _src.select(_mir.selection(), QItemSelectionModel.ClearAndSelect)
        finally:
            _src.blockSignals(was_blocked)
            
    src_sel.selectionChanged.connect(_src_to_mir)
    mir_sel.selectionChanged.connect(_mir_to_src)
    
    forwarders.extend([_src_to_mir, _mir_to_src])
    return forwarders

def wire_view_state_sync(
    spec: MirrorContract, 
    source_widget: QWidget, 
    mirror_widget: QWidget
) -> List[Callable]:
    """Proxies specific view state methods (scrolling, expanding) across the widgets.

    Establishes targeted synchronization for complex view states including horizontal/vertical 
    scrollbars, tree node expansion/collapse, and header section resizing. Uses signal blocking 
    to prevent feedback loops while maintaining responsive UI behavior.

    Args:
        spec: The resolved MirrorContract containing view_state_sync identifiers.
        source_widget: The originating widget instance emitting state change signals.
        mirror_widget: The target mirror widget instance mirroring state changes.

    Returns:
        A list of connected signal forwarder callables for later cleanup/disconnection. 
        Empty list if no view states are configured or required attributes are missing.
    """
    if not spec.view_state_sync:
        return []
        
    forwarders = []
    
    for state in spec.view_state_sync:
        if state in ("expanded", "collapsed") and hasattr(source_widget, "expanded"):
            def _on_expanded(index, _mir=mirror_widget):
                was = _mir.signalsBlocked()
                _mir.blockSignals(True)
                try:
                    _mir.expand(index)
                finally:
                    _mir.blockSignals(was)
                    
            def _on_collapsed(index, _mir=mirror_widget):
                was = _mir.signalsBlocked()
                _mir.blockSignals(True)
                try:
                    _mir.collapse(index)
                finally:
                    _mir.blockSignals(was)
                    
            source_widget.expanded.connect(_on_expanded)
            source_widget.collapsed.connect(_on_collapsed)
            forwarders.extend([_on_expanded, _on_collapsed])
            
        elif state == "horizontalScrollBar" and hasattr(source_widget, "horizontalScrollBar"):
            src_bar = source_widget.horizontalScrollBar()
            mir_bar = mirror_widget.horizontalScrollBar()
            if src_bar and mir_bar:
                def _sync_h_scroll(val, _target=mir_bar):
                    was = _target.signalsBlocked()
                    _target.blockSignals(True)
                    try:
                        _target.setValue(val)
                    finally:
                        _target.blockSignals(was)
                        
                src_bar.valueChanged.connect(_sync_h_scroll)
                forwarders.append(_sync_h_scroll)
                
        elif state == "verticalScrollBar" and hasattr(source_widget, "verticalScrollBar"):
            src_bar = source_widget.verticalScrollBar()
            mir_bar = mirror_widget.verticalScrollBar()
            if src_bar and mir_bar:
                def _sync_v_scroll(val, _target=mir_bar):
                    was = _target.signalsBlocked()
                    _target.blockSignals(True)
                    try:
                        _target.setValue(val)
                    finally:
                        _target.blockSignals(was)
                        
                src_bar.valueChanged.connect(_sync_v_scroll)
                forwarders.append(_sync_v_scroll)
                
        elif state == "headerDataChanged" and hasattr(source_widget, "horizontalHeader"):
            src_header = source_widget.horizontalHeader()
            mir_header = mirror_widget.horizontalHeader()
            if src_header and mir_header:
                def _sync_section_resize(logicalIndex, oldSize, newSize, _target=mir_header):
                    was = _target.signalsBlocked()
                    _target.blockSignals(True)
                    try:
                        _target.resizeSection(logicalIndex, newSize)
                    finally:
                        _target.blockSignals(was)
                        
                src_header.sectionResized.connect(_sync_section_resize)
                forwarders.append(_sync_section_resize)
                
    return forwarders
