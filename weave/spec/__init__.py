# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Declarative node definitions — node logic without Qt.

A node written against this package declares its ports and controls as
data and implements ``compute(self, inputs, ctx)``; it imports nothing
from PySide6.  The same definition runs on the canvas (rendered by
``weave.node.spec_host``) and headless (``weave.spec.headless``)::

    from weave.registry import register_node
    from weave.spec import (NodeDef, Execution, Input, Output,
                            Choice, Float, Display, Separator)

    @register_node
    class ScaleNode(NodeDef):
        node_class = "Basic"
        node_subclass = "Math"
        node_name = "Scale"
        node_description = "Multiply a float by a factor"
        node_tags = ["math", "scale"]
        node_icon = "math-symbols"

        execution = Execution.ACTIVE
        inputs = (Input("x", "float"), Input("factor", "float"))
        outputs = (Output("y", "float"),)
        controls = (
            Float("factor", "Factor", default=2.0),
            Separator(),
            Display("status"),
        )

        def compute(self, inputs, ctx):
            y = (inputs["x"] or 0.0) * inputs["factor"]
            ctx.display("status", f"y = {y:g}")
            return {"y": y}

Ports and controls that depend on state (a count, a mode, the shape of
incoming data) are declared with ``structure_keys`` + ``structure()``;
see :mod:`weave.spec.structure`.

See ``docs/DECLARATIVE_NODES.md``.
"""
from weave.spec.definition import (ComputeContext, Execution, NodeDef,
                                   NodeUI, SpecError)
from weave.spec.fields import (Action, Bool, Choice, Control, Display,
                               Dynamic, Float, Heading, Input, Int, LayoutItem,
                               Code, Markdown, Output, Path, PermissionTree, Progress, Role,
                               Separator, Table, Text, TextList, Tree, ValueControl)
from weave.spec.structure import Layout, Structure

__all__ = [
    "NodeDef", "Execution", "SpecError", "ComputeContext", "NodeUI",
    "Input", "Output",
    "Control", "ValueControl",
    "Float", "Int", "Bool", "Choice", "Text", "Path", "Markdown", "Code", "Tree", "Table", "TextList",
    "PermissionTree", "Display", "Progress", "Action",
    "LayoutItem", "Separator", "Heading", "Dynamic",
    "Structure", "Layout",
    "Role",
]
