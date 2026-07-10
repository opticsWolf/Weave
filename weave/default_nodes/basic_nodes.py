# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

basic_nodes.py
------------------
Primitive source and generator nodes. 
Aligned with V6 declarative UI contracts and threaded execution,
optimized for minimal UI footprint by removing status feedback.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Signal
from PySide6.QtWidgets import (
    QComboBox,
    QDoubleSpinBox,
    QFormLayout,
    QLineEdit,
    QSpinBox,
    QTextEdit,
)

from weave.node.basenode import VerticalSizePolicy
from weave.node.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import debounced

from weave.logger import get_logger

log = get_logger("PrimitiveNodes")


# ══════════════════════════════════════════════════════════════════════════════
# IntInputNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class IntInputNode(ThreadedNode):
    """Source node that emits an integer via an editable QSpinBox."""

    value_changed = Signal(int)

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Output"
    node_name:            ClassVar[Optional[str]]       = "Integer Value"
    node_description:     ClassVar[Optional[str]]       = "Integer value source"
    node_tags:            ClassVar[Optional[List[str]]] = ["int", "integer", "number", "output", "primitive"]
    node_icon:            ClassVar[Optional[str]]       = "number-123"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    def __init__(
        self,
        title: str = "Integer Value",
        initial_value: int = 1,
        minimum: int = -2_147_483_648,
        maximum: int = 2_147_483_647,
        step: int = 1,
        **kwargs: Any,
    ) -> None:
        super().__init__(title=title, **kwargs)

        self.add_output("value", datatype="int")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        spin = QSpinBox()
        spin.setRange(int(minimum), int(maximum))
        spin.setSingleStep(int(step))
        spin.setValue(int(initial_value))
        spin.setMinimumWidth(100)
        form.addRow("Value:", spin)

        # Changed to INTERNAL and a distinct key to prevent graph port collision
        self._widget_core.register_widget(
            "internal_value", spin,
            role=PortRole.INTERNAL, datatype="int", default=int(initial_value),
            add_to_layout=False
        )

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        return {"value": int(inputs.get("internal_value", 0))}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        val = self._get_cached_value("value")
        if val is not None:
            self.value_changed.emit(val)


# ══════════════════════════════════════════════════════════════════════════════
# FloatInputNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class FloatInputNode(ThreadedNode):
    """Source node that emits a float via an editable QDoubleSpinBox."""

    value_changed = Signal(float)

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Output"
    node_name:            ClassVar[Optional[str]]       = "Float Value"
    node_description:     ClassVar[Optional[str]]       = "Floating-point value source"
    node_tags:            ClassVar[Optional[List[str]]] = ["float", "number", "output", "primitive"]
    node_icon:            ClassVar[Optional[str]]       = "decimal"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    def __init__(
        self,
        title: str = "Float Value",
        initial_value: float = 1.0,
        minimum: float = -1e9,
        maximum: float = 1e9,
        step: float = 0.1,
        decimals: int = 4,
        **kwargs: Any,
    ) -> None:
        super().__init__(title=title, **kwargs)

        self.add_output("value", datatype="float")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        spin = QDoubleSpinBox()
        spin.setRange(float(minimum), float(maximum))
        spin.setSingleStep(float(step))
        spin.setDecimals(int(decimals))
        spin.setValue(float(initial_value))
        spin.setMinimumWidth(110)
        form.addRow("Value:", spin)

        # Changed to INTERNAL and a distinct key
        self._widget_core.register_widget(
            "internal_value", spin,
            role=PortRole.INTERNAL, datatype="float", default=float(initial_value),
            add_to_layout=False
        )

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        return {"value": float(inputs.get("internal_value", 0.0))}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        val = self._get_cached_value("value")
        if val is not None:
            self.value_changed.emit(val)


# ══════════════════════════════════════════════════════════════════════════════
# StringInputNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class StringInputNode(ThreadedNode):
    """Source node that emits a string via an editable single-line QLineEdit."""

    text_changed = Signal(str)

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Output"
    node_name:            ClassVar[Optional[str]]       = "String Value"
    node_description:     ClassVar[Optional[str]]       = "Single-line string source"
    node_tags:            ClassVar[Optional[List[str]]] = ["string", "text", "output", "primitive"]
    node_icon:            ClassVar[Optional[str]]       = "abc"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    def __init__(
        self,
        title: str = "String Value",
        initial_text: str = "",
        placeholder: str = "Enter text…",
        max_length: int = 0,
        **kwargs: Any,
    ) -> None:
        super().__init__(title=title, **kwargs)

        self.add_output("text", datatype="string")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        line_edit = QLineEdit()
        line_edit.setText(str(initial_text))
        line_edit.setPlaceholderText(str(placeholder))
        line_edit.setMinimumWidth(130)
        if int(max_length) > 0:
            line_edit.setMaxLength(int(max_length))
        form.addRow("Text:", line_edit)

        # Changed to INTERNAL and a distinct key
        self._widget_core.register_widget(
            "internal_text", line_edit,
            role=PortRole.INTERNAL, datatype="string", default=str(initial_text),
            policy=debounced(300),
            add_to_layout=False
        )

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        return {"text": str(inputs.get("internal_text", ""))}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        val = self._get_cached_value("text")
        if val is not None:
            self.text_changed.emit(val)


# ══════════════════════════════════════════════════════════════════════════════
# TextBoxInputNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class TextBoxInputNode(ThreadedNode):
    """Source node with an editable multi-line QTextEdit."""

    text_changed = Signal(str)

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Output"
    node_name:            ClassVar[Optional[str]]       = "Text Box"
    node_description:     ClassVar[Optional[str]]       = "Multi-line text editor source"
    node_tags:            ClassVar[Optional[List[str]]] = ["text", "multiline", "editor", "output", "primitive"]
    node_icon:            ClassVar[Optional[str]]       = "article"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.GROW_ONLY

    def __init__(
        self,
        title: str = "Text Box",
        initial_text: str = "",
        min_width: int = 180,
        min_height: int = 90,
        **kwargs: Any,
    ) -> None:
        super().__init__(title=title, **kwargs)

        self.add_output("text", datatype="string")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        editor = QTextEdit()
        editor.setPlainText(str(initial_text))
        editor.setMinimumSize(int(min_width), int(min_height))
        editor.setAcceptRichText(False)
        form.addRow(editor)

        # Changed to INTERNAL and a distinct key
        self._widget_core.register_widget(
            "internal_text", editor,
            role=PortRole.INTERNAL, datatype="string", default=str(initial_text),
            policy=debounced(300),
            add_to_layout=False
        )

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        return {"text": str(inputs.get("internal_text", ""))}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        val = self._get_cached_value("text")
        if val is not None:
            self.text_changed.emit(val)


# ══════════════════════════════════════════════════════════════════════════════
# BoolInputNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class BoolInputNode(ThreadedNode):
    """Source node that emits a boolean via a QComboBox (True/False)."""

    value_changed = Signal(bool)

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Output"
    node_name:            ClassVar[Optional[str]]       = "Boolean Value"
    node_description:     ClassVar[Optional[str]]       = "Boolean value source (True/False)"
    node_tags:            ClassVar[Optional[List[str]]] = ["bool", "boolean", "output", "primitive"]
    node_icon:            ClassVar[Optional[str]]       = "number-10"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    def __init__(
        self,
        title: str = "Boolean Value",
        initial_value: bool = False,
        **kwargs: Any,
    ) -> None:
        super().__init__(title=title, **kwargs)

        self.add_output("value", datatype="bool")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        combo = QComboBox()
        combo.addItem("True", userData=True)
        combo.addItem("False", userData=False)
        combo.setCurrentIndex(0 if initial_value else 1)
        combo.setMinimumWidth(100)
        form.addRow("State:", combo)

        # Changed to INTERNAL and a distinct key
        self._widget_core.register_widget(
            "internal_value", combo,
            role=PortRole.INTERNAL, datatype="bool", default=initial_value,
            add_to_layout=False
        )

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        return {"value": bool(inputs.get("internal_value", False))}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        val = self._get_cached_value("value")
        if val is not None:
            self.value_changed.emit(val)


# ══════════════════════════════════════════════════════════════════════════════
# TextListNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class TextListNode(ThreadedNode):
    """Source node emitting list[str] built from a multi-line QTextEdit."""

    list_changed = Signal(list)

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Generator"
    node_name:            ClassVar[Optional[str]]       = "Text List"
    node_description:     ClassVar[Optional[str]]       = "Builds a list from newline-separated editor text"
    node_tags:            ClassVar[Optional[List[str]]] = ["list", "generator", "text", "input", "primitive"]
    node_icon:            ClassVar[Optional[str]]       = "list-letters"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.GROW_ONLY

    def __init__(
        self,
        title: str = "Text List",
        initial_text: str = "",
        min_width: int = 160,
        min_height: int = 90,
        **kwargs: Any,
    ) -> None:
        super().__init__(title=title, **kwargs)

        self.add_output("list", datatype="list")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        editor = QTextEdit()
        editor.setPlainText(str(initial_text))
        editor.setMinimumSize(int(min_width), int(min_height))
        editor.setAcceptRichText(False)
        editor.setPlaceholderText("One item per line…")
        form.addRow(editor)

        # This node was originally correct! Acting as the perfect reference.
        self._widget_core.register_widget(
            "raw_text", editor,
            role=PortRole.INTERNAL, datatype="string", default=str(initial_text),
            policy=debounced(300),
            add_to_layout=False
        )

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

    @staticmethod
    def _parse_lines(raw: str) -> List[str]:
        return [line.strip() for line in raw.splitlines() if line.strip()]

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        raw_text = str(inputs.get("raw_text", ""))
        return {"list": self._parse_lines(raw_text)}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        val = self._get_cached_value("list")
        if val is not None:
            self.list_changed.emit(val)