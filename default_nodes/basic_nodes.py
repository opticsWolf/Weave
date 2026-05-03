# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

basic_nodes.py
------------------
Fundamental source and generator nodes for the primitive types used
throughout the Weave node graph.

Provided nodes
--------------
``IntInputNode``        QSpinBox source emitting an int.
``FloatInputNode``      QDoubleSpinBox source emitting a float.
``StringInputNode``     QLineEdit source emitting a string (debounced).
``TextBoxInputNode``    QTextEdit source emitting a string (debounced).
``RangeListNode``       Three QSpinBoxes generating a list via range().
``TextListNode``        QTextEdit generating a list[str] split on newlines.

Design notes
------------
* All nodes follow the ActiveNode + WidgetCore convention.
* Contract-First Architecture:
    - No manual signal wiring (R7.1).
    - Widget I/O resolved by MirrorContract / built-in adapters (R6.1).
    - debounced(300) BindingPolicy for keystroke-driven inputs (R6.3).
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List

from PySide6.QtCore import Signal
from PySide6.QtWidgets import (
    QDoubleSpinBox,
    QFormLayout,
    QLineEdit,
    QSpinBox,
    QTextEdit,
)

from weave.basenode import ActiveNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole, debounced

from weave.logger import get_logger

log = get_logger("PrimitiveNodes")


# ══════════════════════════════════════════════════════════════════════════════
# IntInputNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class IntInputNode(ActiveNode):
    """Source node that emits an integer via an editable QSpinBox."""

    value_changed = Signal(int)

    node_class:       ClassVar[str]       = "Basic"
    node_subclass:    ClassVar[str]       = "Input"
    node_name:        ClassVar[str]       = "Integer Value"
    node_description: ClassVar[str]       = "Integer value source"
    node_tags:        ClassVar[List[str]] = ["int", "integer", "number", "input", "primitive"]
    node_icon:        ClassVar[str]       = "number-123"

    def __init__(
        self,
        title: str = "Integer Value",
        initial_value: int = 0,
        minimum: int = -2_147_483_648,
        maximum: int = 2_147_483_647,
        step: int = 1,
        **kwargs: Any,
    ) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Ports
        self.add_output("value", datatype="int")

        # 2. WidgetCore
        self._widget_core = WidgetCore()
        self._widget_core.set_node(self)

        # 3. Widget + registration
        spin = QSpinBox()
        spin.setRange(int(minimum), int(maximum))
        spin.setSingleStep(int(step))
        spin.setValue(int(initial_value))
        spin.setMinimumWidth(100)

        self._widget_core.register_widget(
            "value", spin,
            role=PortRole.OUTPUT, datatype="int", default=0,
        )

        # 4. Mount & patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        self._cached_values["value"] = int(initial_value)

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        try:
            return {"value": int(self._widget_core.get_port_value("value"))}
        except Exception as exc:
            log.error(f"Exception in IntInputNode.compute: {exc}")
            return {"value": 0}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        val = self._get_cached_value("value")
        if val is not None:
            self.value_changed.emit(val)

    def cleanup(self) -> None:
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# FloatInputNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class FloatInputNode(ActiveNode):
    """Source node that emits a float via an editable QDoubleSpinBox."""

    value_changed = Signal(float)

    node_class:       ClassVar[str]       = "Basic"
    node_subclass:    ClassVar[str]       = "Input"
    node_name:        ClassVar[str]       = "Float Value"
    node_description: ClassVar[str]       = "Floating-point value source"
    node_tags:        ClassVar[List[str]] = ["float", "number", "input", "primitive"]
    node_icon:        ClassVar[str]       = "decimal"

    def __init__(
        self,
        title: str = "Float Value",
        initial_value: float = 0.0,
        minimum: float = -1e9,
        maximum: float = 1e9,
        step: float = 0.1,
        decimals: int = 4,
        **kwargs: Any,
    ) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Ports
        self.add_output("value", datatype="float")

        # 2. WidgetCore
        self._widget_core = WidgetCore()
        self._widget_core.set_node(self)

        # 3. Widget + registration
        spin = QDoubleSpinBox()
        spin.setRange(float(minimum), float(maximum))
        spin.setSingleStep(float(step))
        spin.setDecimals(int(decimals))
        spin.setValue(float(initial_value))
        spin.setMinimumWidth(110)

        self._widget_core.register_widget(
            "value", spin,
            role=PortRole.OUTPUT, datatype="float", default=0.0,
        )

        # 4. Mount & patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        self._cached_values["value"] = float(initial_value)

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        try:
            return {"value": float(self._widget_core.get_port_value("value"))}
        except Exception as exc:
            log.error(f"Exception in FloatInputNode.compute: {exc}")
            return {"value": 0.0}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        val = self._get_cached_value("value")
        if val is not None:
            self.value_changed.emit(val)

    def cleanup(self) -> None:
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# StringInputNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class StringInputNode(ActiveNode):
    """Source node that emits a string via an editable single-line QLineEdit."""

    text_changed = Signal(str)

    node_class:       ClassVar[str]       = "Basic"
    node_subclass:    ClassVar[str]       = "Input"
    node_name:        ClassVar[str]       = "String Value"
    node_description: ClassVar[str]       = "Single-line string source"
    node_tags:        ClassVar[List[str]] = ["string", "text", "input", "primitive"]
    node_icon:        ClassVar[str]       = "abc"

    def __init__(
        self,
        title: str = "String Value",
        initial_text: str = "",
        placeholder: str = "Enter text…",
        max_length: int = 0,
        **kwargs: Any,
    ) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Ports
        self.add_output("text", datatype="str")

        # 2. WidgetCore
        self._widget_core = WidgetCore()
        self._widget_core.set_node(self)

        # 3. Widget + registration
        line_edit = QLineEdit()
        line_edit.setText(str(initial_text))
        line_edit.setPlaceholderText(str(placeholder))
        line_edit.setMinimumWidth(130)
        if int(max_length) > 0:
            line_edit.setMaxLength(int(max_length))

        self._widget_core.register_widget(
            "text", line_edit,
            role=PortRole.OUTPUT, datatype="str", default="",
            policy=debounced(300),  # Prevents evaluation storms during typing
        )

        # 4. Mount & patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        self._cached_values["text"] = str(initial_text)

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        try:
            return {"text": str(self._widget_core.get_port_value("text"))}
        except Exception as exc:
            log.error(f"Exception in StringInputNode.compute: {exc}")
            return {"text": ""}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        val = self._get_cached_value("text")
        if val is not None:
            self.text_changed.emit(val)

    def cleanup(self) -> None:
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# TextBoxInputNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class TextBoxInputNode(ActiveNode):
    """Source node with an editable multi-line QTextEdit."""

    text_changed = Signal(str)

    node_class:       ClassVar[str]       = "Basic"
    node_subclass:    ClassVar[str]       = "Input"
    node_name:        ClassVar[str]       = "Text Box"
    node_description: ClassVar[str]       = "Multi-line text editor source"
    node_tags:        ClassVar[List[str]] = ["text", "multiline", "editor", "input", "primitive"]
    node_icon:        ClassVar[str]       = "article"

    def __init__(
        self,
        title: str = "Text Box",
        initial_text: str = "",
        min_width: int = 180,
        min_height: int = 90,
        **kwargs: Any,
    ) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Ports
        self.add_output("text", datatype="string")

        # 2. WidgetCore
        self._widget_core = WidgetCore()
        self._widget_core.set_node(self)

        # 3. Widget + registration
        self._editor = QTextEdit()
        self._editor.setPlainText(str(initial_text))
        self._editor.setMinimumSize(int(min_width), int(min_height))
        self._editor.setAcceptRichText(False)

        self._widget_core.register_widget(
            "text", self._editor,
            role=PortRole.OUTPUT, datatype="str", default="",
            policy=debounced(300),  # Prevents evaluation storms during typing
        )

        # 4. Mount & patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        self._cached_values["text"] = str(initial_text)

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        try:
            return {"text": str(self._widget_core.get_port_value("text"))}
        except Exception as exc:
            log.error(f"Exception in TextBoxInputNode.compute: {exc}")
            return {"text": ""}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        val = self._get_cached_value("text")
        if val is not None:
            self.text_changed.emit(val)

    def cleanup(self) -> None:
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# RangeListNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class RangeListNode(ActiveNode):
    """List generator node using Python's built-in range()."""

    list_changed = Signal(list)

    node_class:       ClassVar[str]       = "Basic"
    node_subclass:    ClassVar[str]       = "Generator"
    node_name:        ClassVar[str]       = "Range List"
    node_description: ClassVar[str]       = "Creates numerical lists"
    node_tags:        ClassVar[List[str]] = ["list", "range", "generator"]
    node_icon:        ClassVar[str]       = "list-numbers"

    def __init__(self, title: str = "Range List", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Ports
        self.add_output("list", datatype="list")

        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Widgets + registration
        spin_start = QSpinBox(); spin_start.setRange(-9999, 9999); spin_start.setValue(0)
        spin_stop  = QSpinBox(); spin_stop.setRange(-9999, 9999); spin_stop.setValue(10)
        spin_step  = QSpinBox(); spin_step.setRange(1, 9999);     spin_step.setValue(1)

        form.addRow("Start:", spin_start)
        form.addRow("Stop:",  spin_stop)
        form.addRow("Step:",  spin_step)

        self._widget_core.register_widget(
            "start", spin_start,
            role=PortRole.INTERNAL, datatype="int", default=0,
            add_to_layout=False,
        )
        self._widget_core.register_widget(
            "stop", spin_stop,
            role=PortRole.INTERNAL, datatype="int", default=10,
            add_to_layout=False,
        )
        self._widget_core.register_widget(
            "step", spin_step,
            role=PortRole.INTERNAL, datatype="int", default=1,
            add_to_layout=False,
        )

        # 4. Mount & patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        try:
            start = int(self._widget_core.get_port_value("start") or 0)
            stop  = int(self._widget_core.get_port_value("stop")  or 10)
            step  = int(self._widget_core.get_port_value("step")  or 1)
            if step == 0:
                step = 1
            return {"list": list(range(start, stop, step))}
        except Exception as e:
            log.error(f"Exception in RangeListNode.compute: {e}")
            return {"list": []}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        val = self._get_cached_value("list")
        if val is not None:
            self.list_changed.emit(val)

    def cleanup(self) -> None:
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# TextListNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class TextListNode(ActiveNode):
    """Source node emitting list[str] built from a multi-line QTextEdit.

    Each non-empty line becomes one element.
    """

    list_changed = Signal(list)

    node_class:       ClassVar[str]       = "Basic"
    node_subclass:    ClassVar[str]       = "Generator"
    node_name:        ClassVar[str]       = "Text List"
    node_description: ClassVar[str]       = "Builds a list from newline-separated editor text"
    node_tags:        ClassVar[List[str]] = ["list", "generator", "text", "input", "primitive"]
    node_icon:        ClassVar[str]       = "list-letters"

    def __init__(
        self,
        title: str = "Text List",
        initial_text: str = "",
        min_width: int = 160,
        min_height: int = 90,
        **kwargs: Any,
    ) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Ports
        self.add_output("list", datatype="list")

        # 2. WidgetCore
        self._widget_core = WidgetCore()
        self._widget_core.set_node(self)

        # 3. Widget + registration
        self._editor = QTextEdit()
        self._editor.setPlainText(str(initial_text))
        self._editor.setMinimumSize(int(min_width), int(min_height))
        self._editor.setAcceptRichText(False)
        self._editor.setPlaceholderText("One item per line…")

        self._widget_core.register_widget(
            "text", self._editor,
            role=PortRole.INTERNAL, datatype="str", default="",
            policy=debounced(300),  # Prevents evaluation storms during typing
        )

        # 4. Mount & patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        self._cached_values["list"] = self._parse_lines(str(initial_text))

    @staticmethod
    def _parse_lines(raw: str) -> List[str]:
        """Split *raw* on newlines, strip each line, drop empties."""
        return [line.strip() for line in raw.splitlines() if line.strip()]

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        try:
            raw_text = str(self._widget_core.get_port_value("text"))
            return {"list": self._parse_lines(raw_text)}
        except Exception as exc:
            log.error(f"Exception in TextListNode.compute: {exc}")
            return {"list": []}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        val = self._get_cached_value("list")
        if val is not None:
            self.list_changed.emit(val)

    def cleanup(self) -> None:
        super().cleanup()
