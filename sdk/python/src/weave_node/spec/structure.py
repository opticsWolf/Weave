# -*- coding: utf-8 -*-
"""
Weave: a modular framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Dynamic structure: ports and controls as a *function of state*.

A static definition's shape is its class attributes.  A dynamic one also
implements::

    structure_keys = ("count",)                 # what the shape depends on

    def facts(self, values):                    # optional: reduce to JSON
        return {"count": int(values["count"])}

    def structure(self, facts) -> Structure:    # the variable part
        n = facts["count"]
        return Structure(outputs=[Output(f"v_{i}", "float") for i in range(n)])

Hosts own everything else.  They work out the facts (from control values,
or from upstream values gathered on the main thread), call ``structure``,
splice the result into the static declaration as a :class:`Layout`, and
make the live node match it — adding, removing or retyping ports and
controls, keeping whatever survives by name.  Facts are saved with the
node so a load rebuilds the same shape *before* values are restored.

Nothing here touches Qt; :class:`Layout` is what both hosts diff against.
"""
from __future__ import annotations

import json
from dataclasses import dataclass
from typing import (TYPE_CHECKING, Any, Dict, Iterable, List, Optional,
                    Sequence, Set, Tuple, Type, Union)

from weave_node.spec.fields import (Action, Choice, Control, Dynamic, Input,
                               LayoutItem, Output, Role, ValueControl)

if TYPE_CHECKING:
    from weave_node.spec.definition import NodeDef

__all__ = ["Structure", "Layout", "RowKey", "normalize_facts", "FactsError"]

Item = Union[Control, LayoutItem]
#: Identity of one form row across rebuilds — see :meth:`Layout.rows`.
RowKey = Tuple[str, ...]


class FactsError(ValueError):
    """``facts()`` returned something that cannot be saved with the graph."""


def normalize_facts(facts: Any) -> Dict[str, Any]:
    """Facts as plain JSON data (tuples → lists, numpy scalars refused).

    Facts are saved with the node and compared for equality on every
    reconcile, so they must survive a JSON round trip unchanged.  Doing
    the round trip here makes ``(5, 4)`` and ``[5, 4]`` the same fact.
    """
    if facts is None:
        return {}
    if not isinstance(facts, dict):
        raise FactsError(f"facts() must return a dict, got {type(facts).__name__}")
    try:
        return json.loads(json.dumps(facts))
    except (TypeError, ValueError) as exc:
        raise FactsError(
            f"facts() must return JSON-able data (convert numpy values with "
            f"int()/float()/list()): {exc}") from exc


@dataclass(frozen=True)
class Structure:
    """The variable part of a node's shape, returned by ``structure()``."""
    inputs: Tuple[Input, ...] = ()
    outputs: Tuple[Output, ...] = ()
    controls: Tuple[Item, ...] = ()

    def __post_init__(self) -> None:
        for attr in ("inputs", "outputs", "controls"):
            object.__setattr__(self, attr, tuple(getattr(self, attr)))


class Layout:
    """A node's complete current shape: static declarations + one Structure.

    Immutable once built; hosts build a new one per reconcile and compare.
    """

    def __init__(self, defn: Type["NodeDef"], structure: Optional[Structure] = None) -> None:
        structure = structure or Structure()
        self.definition = defn
        self.structure = structure
        self.inputs: Tuple[Input, ...] = tuple(defn.inputs) + structure.inputs
        self.outputs: Tuple[Output, ...] = tuple(defn.outputs) + structure.outputs

        items: List[Item] = []
        #: Static layout items, by position in ``items`` → declaration index.
        self._static_index: Dict[int, int] = {}
        placed = False
        for decl_index, item in enumerate(defn.controls):
            if isinstance(item, Dynamic):
                items.extend(structure.controls)
                placed = True
            else:
                if not isinstance(item, Control):
                    self._static_index[len(items)] = decl_index
                items.append(item)
        if not placed:
            items.extend(structure.controls)
        self.items: Tuple[Item, ...] = tuple(items)

        self.controls: Dict[str, Control] = {
            c.name: c for c in self.items if isinstance(c, Control)}
        self.dynamic_names: Set[str] = (
            {p.name for p in structure.inputs}
            | {p.name for p in structure.outputs}
            | {c.name for c in structure.controls if isinstance(c, Control)})

    # ── queries ─────────────────────────────────────────────────────

    def input_names(self) -> List[str]:
        return [p.name for p in self.inputs]

    def output_names(self) -> List[str]:
        return [p.name for p in self.outputs]

    def control(self, name: str) -> Optional[Control]:
        return self.controls.get(name)

    def role_of(self, control: Control) -> str:
        """Binding role, derived from the *current* inputs (see NodeDef.role_of)."""
        if isinstance(control, Action):
            return Role.ACTION
        if not isinstance(control, ValueControl):
            return Role.DISPLAY
        if control.name in self.input_names():
            return Role.BIDIRECTIONAL
        return Role.INTERNAL

    def visibility_rules(self) -> Dict[str, Dict[Any, List[str]]]:
        """``show_when`` declarations as ``{trigger: {value: [names]}}``."""
        rules: Dict[str, Dict[Any, List[str]]] = {}
        for c in self.controls.values():
            if c.show_trigger is None:
                continue
            mapping = rules.setdefault(c.show_trigger, {})
            for value in c.show_values():
                mapping.setdefault(value, []).append(c.name)
        return rules

    def rows(self) -> List[Tuple[RowKey, Item]]:
        """One ``(key, item)`` per rendered form row, in order.

        A control's key is its name.  Layout items have no name: a static
        one is keyed by its position in the class's ``controls`` (it never
        changes), a dynamic one by its kind, text and the control it
        precedes — the slicer's per-dimension separator is
        ``("separator", "", "mode_2", "0")`` and survives a rebuild exactly
        when dimension 2 does.
        """
        out: List[Tuple[RowKey, Item]] = []
        pending: List[Item] = []
        seen: Dict[RowKey, int] = {}

        def flush(anchor: str) -> None:
            for item in pending:
                base = (item.kind, getattr(item, "text", ""), anchor)
                n = seen.get(base, 0)
                seen[base] = n + 1
                out.append((base + (str(n),), item))
            pending.clear()

        for position, item in enumerate(self.items):
            if isinstance(item, Dynamic):
                continue
            if isinstance(item, Control):
                flush(item.name)
                out.append((("control", item.name), item))
            elif position in self._static_index:
                flush("<static>")
                out.append((("static", str(self._static_index[position])), item))
            else:
                pending.append(item)
        flush("<end>")
        return out

    # ── validation ──────────────────────────────────────────────────

    def problems(self) -> List[str]:
        """Contradictions in this shape (empty = valid)."""
        return check_shape(self.definition, self.inputs, self.outputs, self.items)


def _dupes(names: Iterable[str]) -> List[str]:
    seen: Set[str] = set()
    out: List[str] = []
    for n in names:
        if n in seen and n not in out:
            out.append(n)
        seen.add(n)
    return out


def check_shape(defn: Type["NodeDef"], inputs: Sequence[Any], outputs: Sequence[Any],
                items: Sequence[Any]) -> List[str]:
    """Shared by class-creation validation and every runtime reconcile."""
    problems: List[str] = []
    for label, seq, kind in (("inputs", inputs, Input), ("outputs", outputs, Output)):
        for item in seq:
            if not isinstance(item, kind):
                problems.append(f"{label} holds {item!r}, expected {kind.__name__}")
    for item in items:
        if not isinstance(item, (Control, LayoutItem)):
            problems.append(f"controls holds {item!r}, expected a control or layout item")
    if problems:
        return problems

    in_names = [p.name for p in inputs]
    out_names = [p.name for p in outputs]
    controls = [c for c in items if isinstance(c, Control)]
    for label, names in (("input", in_names), ("output", out_names),
                         ("control", [c.name for c in controls])):
        for n in _dupes(names):
            problems.append(f"duplicate {label} name {n!r}")

    by_name = {c.name: c for c in controls}
    for c in controls:
        if c.name in out_names:
            problems.append(f"control {c.name!r} shares its name with an output")
        if not isinstance(c, ValueControl) and c.name in in_names:
            problems.append(
                f"{type(c).__name__} {c.name!r} shares its name with an input — "
                f"only value controls can back an input port")
        if isinstance(c, Choice):
            values = c.values()
            if not values:
                problems.append(f"Choice {c.name!r} has no options")
            elif c.default is not None and c.default not in values:
                problems.append(f"Choice {c.name!r} default {c.default!r} is not an option")
        if isinstance(c, Action):
            if not c.on_click:
                problems.append(f"Action {c.name!r} needs on_click='<method name>'")
            elif not callable(getattr(defn, c.on_click, None)):
                problems.append(f"Action {c.name!r}: on_click method "
                                f"{c.on_click!r} is not defined")
        if c.show_when is not None:
            if not (isinstance(c.show_when, tuple) and len(c.show_when) == 2):
                problems.append(f"{c.name!r}: show_when must be (trigger, value(s))")
                continue
            trigger = by_name.get(c.show_trigger or "")
            if not isinstance(trigger, ValueControl):
                problems.append(f"{c.name!r}: show_when trigger {c.show_trigger!r} "
                                f"is not a value control")
            elif isinstance(trigger, Choice):
                bad = [v for v in c.show_values() if v not in trigger.values()]
                if bad:
                    problems.append(f"{c.name!r}: show_when values {bad!r} are not "
                                    f"options of {trigger.name!r}")
    return problems


# ───────────────────────────── host-side driver ───────────────────────────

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
        from weave_node.spec.definition import SpecError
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
