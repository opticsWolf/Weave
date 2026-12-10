# -*- coding: utf-8 -*-
"""
Weave: a modular framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The spec package's one failure type: what a host catches when a
declaration contradicts itself.

Both halves of the spec raise it -- a definition at class creation
(:class:`~weave_node.spec.definition.NodeDef`, which checks its static
declaration once) and a dynamic shape at every reconcile
(:class:`~weave_node.spec.structure.StructureTracker`, which checks what
``structure()`` returned).  Hosts catch one class, so it lives here:
neither half has to import the other to raise it, and the two modules stay
acyclic (:mod:`weave_node.spec.definition` imports
:mod:`weave_node.spec.structure`, never the reverse).

``weave_node.spec.definition.SpecError`` and ``weave_node.SpecError`` are
the same class, re-exported, so nothing that already imports it changes.
"""

__all__ = ["SpecError"]


class SpecError(TypeError):
    """A node definition that contradicts itself."""
