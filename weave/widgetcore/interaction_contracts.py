# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only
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

    Claims **all three** buttons as native so every pyqtgraph mouse gesture
    works directly inside the node: LMB drag pans, RMB drag scales/zooms, MMB
    drags, wheel zooms.  Node dragging is suppressed while a plot gesture is
    active (a drag that starts on the plot can't also move the node).

    RMB is intentionally native so pyqtgraph's **right-drag zoom** works — but
    the *right-click menu* is handled specially so the user's custom widget
    menu still appears:

    * pyqtgraph's own menu stays disabled (``setMenuEnabled(False)`` on the
      widget), so a plain RMB click does nothing inside pyqtgraph.
    * pyqtgraph distinguishes an RMB *click* from an RMB *drag* itself and
      emits ``scene().sigMouseClicked`` only for the click.  The plot widget
      listens for that and raises weave's widget menu — so a **drag zooms with
      no menu**, a **click shows the menu**.
    * The widget sets ``handles_own_context_menu = True`` so weave's
      scene-level ``contextMenuEvent`` skips it (otherwise the OS-generated
      context-menu event would fire a second menu, including on a zoom drag).

    See :class:`weave.library.pyqt_theme_plot.ThemeAwarePlotWidget` and node
    guidelines §12.3 for the pattern.
    """
    def __init__(self):
        super().__init__(InteractionPolicy(
            native_buttons={
                Qt.MouseButton.LeftButton,
                Qt.MouseButton.MiddleButton,
                Qt.MouseButton.RightButton,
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
