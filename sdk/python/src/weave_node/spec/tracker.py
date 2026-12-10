# -*- coding: utf-8 -*-
"""
Weave: a modular framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Host-side dynamic structure driver (:class:`StructureTracker`).

Kept separate from :mod:`weave_node.spec.structure` so the dependency graph
stays strictly acyclic: ``errors`` <- ``structure`` <- ``definition`` <-
``tracker``.
"""
from __future__ import annotations

from typing import TYPE_CHECKING, Any, Dict, Optional, Tuple, Type

from weave_node.spec.errors import SpecError
from weave_node.spec.fields import ValueControl
from weave_node.spec.structure import Layout, Structure, normalize_facts

if TYPE_CHECKING:
    from weave_node.spec.definition import NodeDef

__all__ = ["StructureTracker"]


class StructureTracker:
    """The host-independent half of a dynamic node: facts in, Layout out.

    Both hosts own one.  They feed it effective values (see
    :meth:`effective_values`) whenever something the shape depends on may
    have changed, and apply the :class:`Layout` it returns when the facts
    moved.  Keeping this here means the canvas and the headless world
    cannot disagree about *when* a node changes shape or *into what*.
    """

    def __init__(self, defn: Type["NodeDef"], logic: "NodeDef") -> None:
        self.definition = defn
        self.logic = logic
        self.keys: Tuple[str, ...] = tuple(defn.structure_keys)
        self.facts: Dict[str, Any] = {}
        self.layout: Layout = Layout(defn)
        #: Upstream values of the structure keys from the last input
        #: gather (main thread), for keys fed by a connected input.
        self.gathered: Dict[str, Any] = {}

    @property
    def dynamic(self) -> bool:
        return bool(self.keys)

    def initial_values(self) -> Dict[str, Any]:
        """Key values of a fresh node: control defaults, ``None`` for bare inputs."""
        values: Dict[str, Any] = {}
        for key in self.keys:
            control = self.definition.control(key)
            values[key] = control.initial() if isinstance(control, ValueControl) else None
        return values

    def effective_values(self, control_value: Any, is_connected: Any) -> Optional[Dict[str, Any]]:
        """What each structure key currently is — or ``None`` if not yet known.

        *control_value(name)* reads a control; *is_connected(name)* says
        whether the input of that name has an upstream wire.

        * a control whose input is unconnected (or that has no input)
          contributes the control's value;
        * a connected input contributes its last gathered upstream value,
          falling back to its control's value until one has been seen;
        * an input with **no** control and no gathered value yet makes the
          whole answer unknown (``None``): a node loaded from disk must
          keep its saved shape until real data arrives, not collapse to
          the "nothing connected" shape on the first UI event.
        """
        values: Dict[str, Any] = {}
        for key in self.keys:
            has_control = key in self.layout.controls
            if has_control and not is_connected(key):
                values[key] = control_value(key)
            elif key in self.gathered:
                values[key] = self.gathered[key]
            elif has_control:
                values[key] = control_value(key)
            else:
                return None
        return values

    def record_gather(self, gathered: Dict[str, Any]) -> None:
        """Remember the key values an input gather produced."""
        for key in self.keys:
            if key in gathered:
                self.gathered[key] = gathered[key]

    def facts_for(self, values: Dict[str, Any]) -> Dict[str, Any]:
        return normalize_facts(self.logic.facts(values))

    def build(self, facts: Dict[str, Any]) -> Layout:
        """The Layout for *facts*, validated.  Raises on a contradictory shape."""
        structure = self.logic.structure(facts) if self.dynamic else Structure()
        if not isinstance(structure, Structure):
            raise SpecError(f"{self.definition.__name__}.structure() returned "
                            f"{type(structure).__name__}, expected Structure")
        layout = Layout(self.definition, structure)
        problems = layout.problems()
        if problems:
            raise SpecError(f"{self.definition.__name__}.structure({facts!r}): "
                            + "; ".join(problems))
        return layout

    def propose(self, values: Optional[Dict[str, Any]], force: bool = False) -> Optional[Layout]:
        """A new Layout if *values* change the facts (or *force*), else ``None``.

        ``None`` values (see :meth:`effective_values`) never reshape.
        Commits the new facts only once the layout built successfully, so
        a ``structure()`` that raises leaves the node as it was.
        """
        if not self.dynamic or values is None:
            return None
        facts = self.facts_for(values)
        if facts == self.facts and not force:
            return None
        layout = self.build(facts)
        self.facts = facts
        self.layout = layout
        return layout

    def saved_facts(self, state: Dict[str, Any]) -> Dict[str, Any]:
        """Facts to rebuild a saved node with — see NodeDef.legacy_facts."""
        saved = (state.get("structure") or {}).get("facts")
        if saved is not None:
            return normalize_facts(saved)
        legacy = self.logic.legacy_facts(state)
        if legacy is not None:
            return normalize_facts(legacy)
        values = self.initial_values()
        widget_data = state.get("widget_data") or {}
        for key in self.keys:
            if key in widget_data:
                values[key] = widget_data[key]
        return self.facts_for(values)

    def restore(self, facts: Dict[str, Any]) -> Layout:
        """Adopt saved *facts* outright (no comparison) and return their Layout."""
        layout = self.build(facts)
        self.facts = facts
        self.layout = layout
        return layout
