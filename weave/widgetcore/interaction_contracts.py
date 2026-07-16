# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0
"""

import enum
from dataclasses import dataclass, field
from typing import Dict, Set, Type, Optional
from PySide6.QtCore import Qt
from PySide6.QtWidgets import (
    QWidget, QLineEdit, QTextEdit, QPlainTextEdit, QTextBrowser,
    QAbstractSpinBox, QComboBox, QAbstractButton, QAbstractSlider,
    QAbstractItemView, QLabel, QProgressBar
)

# --- Policy Vocabulary ---

class Action(enum.Enum):
    CANVAS_PAN = "canvas_pan"
    CANVAS_ZOOM = "canvas_zoom"
    NATIVE_PASS = "native_pass"

class PolicyTier(enum.Enum):
    NATIVE_PASS_THROUGH = 1   # Widget gets event, canvas blocked
    WIDGET_DRAG = 2           # Widget claimed drag, canvas waits
    CANVAS_FALLBACK = 3       # Standard canvas gestures
    MODIFIER_GATED = 4        # Modifiers switch target

@dataclass
class InteractionPolicy:
    native_buttons: Set[Qt.MouseButton] = field(default_factory=set)
    canvas_buttons: Set[Qt.MouseButton] = field(default_factory=set)
    modifier_map: Dict[Qt.KeyboardModifier, Action] = field(default_factory=dict)
    captures_keyboard: bool = False
    needs_focus: bool = False
    suppresses_node_drag: bool = False
    widget_type: Optional[Type[QWidget]] = None


# --- Contracts ---

class WidgetInteractionContract:
    def __init__(self, policy: InteractionPolicy):
        self.policy = policy

class PassiveWidgetContract(WidgetInteractionContract):
    """
    Contract for purely visual widgets (Labels, Progress Bars).
    Explicitly ignores mouse interactions so node dragging falls through.
    """
    def __init__(self):
        super().__init__(InteractionPolicy(
            native_buttons=set(),
            captures_keyboard=False,
            needs_focus=False,
            suppresses_node_drag=False,  # Allow node dragging!
        ))

class TextEditContract(WidgetInteractionContract):
    """Contract for QLineEdit, QTextEdit, QPlainTextEdit, QTextBrowser."""
    def __init__(self):
        super().__init__(InteractionPolicy(
            native_buttons={Qt.MouseButton.LeftButton, Qt.MouseButton.RightButton},
            captures_keyboard=True,
            needs_focus=True,
            suppresses_node_drag=True,
        ))

class SpinBoxContract(WidgetInteractionContract):
    """Contract for QSpinBox, QDoubleSpinBox."""
    def __init__(self):
        super().__init__(InteractionPolicy(
            native_buttons={Qt.MouseButton.LeftButton},
            captures_keyboard=True,
            needs_focus=True,
            suppresses_node_drag=True,
        ))

class ButtonContract(WidgetInteractionContract):
    """Contract for QPushButton, QCheckBox, QRadioButton, QToolButton."""
    def __init__(self):
        super().__init__(InteractionPolicy(
            native_buttons={Qt.MouseButton.LeftButton},
            captures_keyboard=False,  # Don't block canvas shortcuts globally
            needs_focus=False,        # Clicking shouldn't steal heavy focus
            suppresses_node_drag=True,
        ))

class SliderContract(WidgetInteractionContract):
    """Contract for QSlider, QDial, QScrollBar."""
    def __init__(self):
        super().__init__(InteractionPolicy(
            native_buttons={Qt.MouseButton.LeftButton, Qt.MouseButton.MiddleButton},
            captures_keyboard=True,   # Arrow keys to slide
            needs_focus=True,
            suppresses_node_drag=True,
        ))

class ComboBoxContract(WidgetInteractionContract):
    """Contract for QComboBox."""
    def __init__(self):
        super().__init__(InteractionPolicy(
            native_buttons={Qt.MouseButton.LeftButton},
            captures_keyboard=True,   # Typing to search
            needs_focus=True,
            suppresses_node_drag=True,
        ))

class ItemViewContract(WidgetInteractionContract):
    """Contract for QTableView, QTreeView, QTableWidget, QListWidget."""
    def __init__(self):
        super().__init__(InteractionPolicy(
            native_buttons={
                Qt.MouseButton.LeftButton,
                Qt.MouseButton.RightButton,
                Qt.MouseButton.MiddleButton
            },
            captures_keyboard=True,   # Editing cells, navigating rows
            needs_focus=True,
            suppresses_node_drag=True,
        ))


# ---- Third-party Exclusion Contracts ----

class PlotWidgetContract(WidgetInteractionContract):
    """
    Contract for pyqtgraph's PlotWidget.

    Claims LMB + MMB as native so the plot pans/interacts directly, and
    suppresses canvas node dragging while a plot gesture is active (so a drag
    that starts on the plot can't also move the node).

    RMB is deliberately **not** claimed: right-click routes to weave's
    scene-level widget context-menu pipeline
    (``Canvas.contextMenuEvent`` → ``get_binding_at`` → ``build_widget_menu``)
    so custom widget menus keep working over plots.  pg's own context menu is
    disabled on the widget (``setMenuEnabled(False)``); pg's RMB drag-zoom is
    given up in exchange (wheel zoom + LMB/MMB pan remain).
    """
    def __init__(self):
        super().__init__(InteractionPolicy(
            native_buttons={
                Qt.MouseButton.LeftButton,
                Qt.MouseButton.MiddleButton,
            },
            captures_keyboard=False,
            needs_focus=False,
            suppresses_node_drag=True,
        ))


# --- Global Registry ---

class ContractRegistry:
    """Global registry for widget interaction contracts."""
    _contracts: Dict[Type[QWidget], WidgetInteractionContract] = {}

    @classmethod
    def register(cls, widget_type: Type[QWidget], contract: WidgetInteractionContract):
        contract.policy.widget_type = widget_type
        cls._contracts[widget_type] = contract

    @classmethod
    def get_contract(cls, widget_type: Type[QWidget]) -> Optional[WidgetInteractionContract]:
        # Direct hit
        if widget_type in cls._contracts:
            return cls._contracts[widget_type]

        # Walk inheritance tree (e.g., QCheckBox matches QAbstractButton)
        for registered_type, contract in cls._contracts.items():
            if issubclass(widget_type, registered_type):
                return contract
        return None


# ==============================================================================
# Bootstrap Core Framework Widgets
# ==============================================================================

# Passive Widgets
ContractRegistry.register(QLabel, PassiveWidgetContract())
ContractRegistry.register(QProgressBar, PassiveWidgetContract())

# Text Inputs
ContractRegistry.register(QLineEdit, TextEditContract())
ContractRegistry.register(QTextEdit, TextEditContract())
ContractRegistry.register(QPlainTextEdit, TextEditContract())
ContractRegistry.register(QTextBrowser, TextEditContract())

# Spinboxes (covers QSpinBox, QDoubleSpinBox)
ContractRegistry.register(QAbstractSpinBox, SpinBoxContract())

# Buttons (covers QPushButton, QCheckBox, QRadioButton, QToolButton)
ContractRegistry.register(QAbstractButton, ButtonContract())

# Sliders (covers QSlider, QDial)
ContractRegistry.register(QAbstractSlider, SliderContract())

# Dropdowns
ContractRegistry.register(QComboBox, ComboBoxContract())

# Item Views (covers QTableView, QTreeView, QTableWidget, QListWidget, QTreeWidget)
ContractRegistry.register(QAbstractItemView, ItemViewContract())


# ==============================================================================
# Bootstrap Third-Party Widgets
# ==============================================================================
try:
    from pyqtgraph import PlotWidget
    ContractRegistry.register(PlotWidget, PlotWidgetContract())
except ImportError:
    pass
