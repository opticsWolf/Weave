# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

multi_output.py
---------------
Multi-output generators: *count* value controls, each feeding an output
port of the same index.  The count comes from the Count control, or from
upstream when the ``count`` input is wired.

Declarative dynamic nodes (``docs/DECLARATIVE_NODES.md``): no Qt
imports, and no port bookkeeping — ``structure()`` says what exists for a
given count and the host adds, removes and restores the rest.
"""
from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (Choice, ComputeContext, Control, Dynamic, Execution,
                        Float, Input, Int, NodeDef, Output, Separator,
                        Structure, Text)


class _MultiOutputBase(NodeDef):
    """Shared shape and logic; leaves set the value type.

    Port and control names (``float_0`` / ``internal_float_0`` …) are the
    ones the hand-written nodes used, so saved graphs keep loading.
    """

    #: Name stem: ports are ``<stem>_<i>``, controls ``internal_<stem>_<i>``.
    STEM: ClassVar[str] = "float"
    #: Caption stem: rows read ``<LABEL> <i>``.
    LABEL: ClassVar[str] = "Float"
    DATATYPE: ClassVar[str] = "float"
    MAX_OUTPUTS: ClassVar[int] = 32
    INITIAL_COUNT: ClassVar[int] = 2

    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.ACTIVE
    inputs = (Input("count", "int"),)
    controls = (
        Int("count", "Count", default=2, minimum=1, maximum=32),
        Separator(),
        Dynamic(),
    )
    structure_keys = ("count",)

    # ── shape ───────────────────────────────────────────────────────

    @classmethod
    def clamp(cls, count: Any) -> int:
        try:
            n = int(count)
        except (TypeError, ValueError):
            n = cls.INITIAL_COUNT
        return max(1, min(cls.MAX_OUTPUTS, n))

    def facts(self, values: Dict[str, Any]) -> Dict[str, Any]:
        return {"count": self.clamp(values.get("count"))}

    def structure(self, facts: Dict[str, Any]) -> Structure:
        n = facts["count"]
        return Structure(
            outputs=[Output(f"{self.STEM}_{i}", self.DATATYPE) for i in range(n)],
            controls=[self.value_control(f"internal_{self.STEM}_{i}",
                                         f"{self.LABEL} {i}", i) for i in range(n)],
        )

    def value_control(self, name: str, label: str, index: int) -> Control:
        raise NotImplementedError

    def convert(self, value: Any) -> Any:
        return value

    def default_value(self) -> Any:
        raise NotImplementedError

    # ── run ─────────────────────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        n = self.clamp(inputs.get("count"))
        return {
            f"{self.STEM}_{i}": self.convert(
                inputs.get(f"internal_{self.STEM}_{i}", self.default_value()))
            for i in range(n)
        }


@register_node
class MultiFloatOutputNode(_MultiOutputBase):
    """Dynamic float outputs."""
    STEM, LABEL, DATATYPE = "float", "Float", "float"

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "MultiOutput"
    node_name:         ClassVar[Optional[str]]       = "Multi Float"
    node_description:  ClassVar[Optional[str]]       = "Generates dynamic float output ports"
    node_tags:         ClassVar[Optional[List[str]]] = ["dynamic", "float", "multi", "generator"]
    node_icon:         ClassVar[Optional[str]]       = "decimal"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def value_control(self, name: str, label: str, index: int) -> Control:
        return Float(name, label, default=1.0, minimum=-1e9, maximum=1e9, decimals=4)

    def default_value(self) -> Any:
        return 1.0

    def convert(self, value: Any) -> Any:
        return float(value)


@register_node
class MultiIntOutputNode(_MultiOutputBase):
    """Dynamic integer outputs."""
    STEM, LABEL, DATATYPE = "int", "Int", "int"

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "MultiOutput"
    node_name:         ClassVar[Optional[str]]       = "Multi Int"
    node_description:  ClassVar[Optional[str]]       = "Generates dynamic integer output ports"
    node_tags:         ClassVar[Optional[List[str]]] = ["dynamic", "int", "multi", "generator"]
    node_icon:         ClassVar[Optional[str]]       = "number-123"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def value_control(self, name: str, label: str, index: int) -> Control:
        return Int(name, label, default=1, minimum=-1_000_000_000, maximum=1_000_000_000)

    def default_value(self) -> Any:
        return 1

    def convert(self, value: Any) -> Any:
        return int(value)


@register_node
class MultiTextOutputNode(_MultiOutputBase):
    """Dynamic string outputs (debounced while typing)."""
    STEM, LABEL, DATATYPE = "text", "Text", "str"

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "MultiOutput"
    node_name:         ClassVar[Optional[str]]       = "Multi Text"
    node_description:  ClassVar[Optional[str]]       = "Generates dynamic string output ports"
    node_tags:         ClassVar[Optional[List[str]]] = ["dynamic", "string", "multi", "generator"]
    node_icon:         ClassVar[Optional[str]]       = "abc"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def value_control(self, name: str, label: str, index: int) -> Control:
        return Text(name, label, placeholder=f"Text {index}")

    def default_value(self) -> Any:
        return ""

    def convert(self, value: Any) -> Any:
        return str(value)


@register_node
class MultiBoolOutputNode(_MultiOutputBase):
    """Dynamic boolean outputs."""
    STEM, LABEL, DATATYPE = "bool", "Bool", "bool"

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "MultiOutput"
    node_name:         ClassVar[Optional[str]]       = "Multi Bool"
    node_description:  ClassVar[Optional[str]]       = "Generates dynamic boolean output ports"
    node_tags:         ClassVar[Optional[List[str]]] = ["dynamic", "bool", "multi", "generator"]
    node_icon:         ClassVar[Optional[str]]       = "number-10"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def value_control(self, name: str, label: str, index: int) -> Control:
        return Choice(name, label, options=[("True", True), ("False", False)], default=False)

    def default_value(self) -> Any:
        return False

    def convert(self, value: Any) -> Any:
        return bool(value)
