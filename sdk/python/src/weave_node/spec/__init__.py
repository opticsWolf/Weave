# -*- coding: utf-8 -*-
"""
Weave: a modular framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Declarative node definitions — node logic without Qt, without Weave.

A node written against this package declares its ports and controls as
data and implements ``compute(self, inputs, ctx)``; it imports nothing
from Qt and nothing from a host.  A host reads the declaration
(``weave-declaration-2``) and runs the definition: ``weave_node.worker``
serves it as a child process, a canvas renders its controls, and a
headless document runs it — all of them from the same declaration::

    from weave_node import node, Float, Display

    @node(outputs={"y": "float"}, category="Math", description="Multiply x by k")
    def Scale(x: float, k: float = Float("k", "Factor", default=2.0)) -> float:
        return x * k

The class form declares the same thing explicitly::

    from weave_node.spec import (NodeDef, Execution, Input, Output,
                            Float, Display, Separator)

    class ScaleNode(NodeDef):
        node_class = "Basic"
        node_subclass = "Math"
        node_name = "Scale"
        node_description = "Multiply a float by a factor"

        execution = Execution.ACTIVE
        inputs = (Input("x", "float"), Input("k", "float"))
        outputs = (Output("y", "float"),)
        controls = (Float("k", "Factor", default=2.0), Separator(), Display("status"))

        def compute(self, inputs, ctx):
            y = (inputs["x"] or 0.0) * inputs["k"]
            ctx.display("status", f"y = {y:g}")
            return {"y": y}

Ports and controls that depend on state (a count, a mode, the shape of
incoming data) are declared with ``structure_keys`` + ``structure()``;
see :mod:`weave_node.spec.structure`. :func:`weave_node.spec.declaration.declare`
gives a definition's declaration and
:func:`weave_node.spec.declaration.lint` lints declarations.
"""
from weave_node.spec.definition import (ComputeContext, Execution, NodeDef,
                                   SpecError, VerticalSizePolicy)
from weave_node.spec.fields import (Action, Bool, Choice, Control, Display,
                               Dynamic, Float, Heading, Input, Int, LayoutItem,
                               Code, Markdown, Output, Path, PermissionTree, Progress, Role,
                               Separator, Table, Text, TextList, Tree, ValueControl)
from weave_node.spec.declaration import declare, lint
from weave_node.spec.structure import Layout, Structure

__all__ = [
    "NodeDef", "Execution", "SpecError", "ComputeContext", "VerticalSizePolicy",
    "Input", "Output",
    "Control", "ValueControl",
    "Float", "Int", "Bool", "Choice", "Text", "Path", "Markdown", "Code", "Tree", "Table", "TextList",
    "PermissionTree", "Display", "Progress", "Action",
    "LayoutItem", "Separator", "Heading", "Dynamic",
    "Structure", "Layout",
    "Role",
    "declare", "lint",
]
