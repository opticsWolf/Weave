# -*- coding: utf-8 -*-
"""
Weave: a modular framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

:class:`NodeDef` — a node's logic and declared interface, with no Qt.

A definition says *what* a node is (ports, controls, metadata) and *what
it does* (``compute``, plus optional main-thread hooks).  It never builds
a widget and never touches a scene.  A **host** brings it to life:

* the worker host (``weave_node.worker``) runs it as a child process for a
  host that has no Python of its own, controls held as plain values;
* any other front end -- a canvas, a headless document -- reads the same
  declaration and builds the controls it describes.

Every host hands the definition the same two narrow interfaces, so the
logic cannot tell which one it is running in:

* :class:`ComputeContext` — passed to ``compute()``; safe from any thread.
* :class:`NodeUI` — passed to main-thread hooks (button handlers,
  :meth:`NodeDef.on_finished`).

A definition is validated when its class is created: a typo in a
``show_when`` trigger or an ``on_click`` handler fails at import, loudly,
rather than as a dead control at runtime.
"""
from __future__ import annotations

from enum import Enum, IntEnum
from typing import (Any, ClassVar, Dict, Iterator, List, Optional, Protocol,
                    Tuple, Union, runtime_checkable)

from weave_node.spec.errors import SpecError
from weave_node.spec.fields import (Control, Dynamic, Input, LayoutItem, Output)
from weave_node.spec.structure import Layout, Structure, check_shape

# `SpecError` is the spec's one failure type, defined in `errors` because both
# this module and `structure` raise it; it is re-exported here (and named in
# `__all__`) so every import of it that already existed still works.
__all__ = [
    "Execution", "NodeDef", "SpecError", "VerticalSizePolicy",
    "ComputeContext", "NodeUI",
]

Item = Union[Control, LayoutItem]


class VerticalSizePolicy(IntEnum):
    """How a node's height follows its controls in a canvas.

    Declared here rather than taken from a front end: a definition must
    describe its whole interface with no dependency of its own.  The
    values are the ones every host reads (``GROW_ONLY = 0``, ``FIT = 1``).
    """
    GROW_ONLY = 0
    FIT = 1


class Execution(Enum):
    """When and where ``compute()`` runs.

    ===================  =============================  ==================
    member               runs                           triggered by
    ===================  =============================  ==================
    ``ACTIVE``           main thread, < 16 ms           upstream / edits
    ``MANUAL``           main thread                    ``ui.execute()``
    ``THREADED``         worker thread                  upstream / edits
    ``THREADED_MANUAL``  worker thread                  ``ui.execute()``
    ``PROCESS``          worker process                 upstream / edits
    ``PROCESS_MANUAL``   worker process                 ``ui.execute()``
    ===================  =============================  ==================

    A process node's ``compute`` runs on a fresh instance of the
    definition in a child process of its host: its inputs and
    outputs must pickle, and it keeps no state on ``self``
    between runs. Its ``ctx`` calls come back as previews; its buttons
    and ``on_finished`` run in the host's process, as for any node.
    """
    ACTIVE = "active"
    MANUAL = "manual"
    THREADED = "threaded"
    THREADED_MANUAL = "threaded_manual"
    PROCESS = "process"
    PROCESS_MANUAL = "process_manual"

    @property
    def is_manual(self) -> bool:
        return self in (Execution.MANUAL, Execution.THREADED_MANUAL, Execution.PROCESS_MANUAL)

    @property
    def is_threaded(self) -> bool:
        return self in (Execution.THREADED, Execution.THREADED_MANUAL)

    @property
    def is_process(self) -> bool:
        return self in (Execution.PROCESS, Execution.PROCESS_MANUAL)


# ───────────────────────────── host interfaces ────────────────────────────

@runtime_checkable
class ComputeContext(Protocol):
    """What ``compute()`` may do besides returning outputs.

    Every method is safe to call from a worker thread; hosts marshal
    anything visual onto the main thread themselves.
    """

    def display(self, name: str, value: Any) -> None:
        """Show *value* in the :class:`~weave_node.spec.fields.Display` /
        :class:`~weave_node.spec.fields.Progress` control *name*."""

    def is_cancelled(self) -> bool:
        """``True`` once the host wants this run abandoned — poll in loops."""

    def stream(self, port: str, value: Any, throttle_ms: Optional[int] = None) -> None:
        """Push a preview *value* downstream through output *port*
        without finishing the run."""

    def progress(self, percent: int) -> None:
        """Report coarse progress (0–100) to the host."""


@runtime_checkable
class NodeUI(Protocol):
    """What main-thread hooks may do to the node's presentation.

    Only ever called on the main (GUI) thread — never from ``compute()``.
    """

    def execute(self) -> None:
        """Run the node now (manual nodes); re-evaluate otherwise."""

    def display(self, name: str, value: Any) -> None:
        """Write a readout, as :meth:`ComputeContext.display`."""

    def get(self, name: str) -> Any:
        """Current value of control *name*."""

    def set(self, name: str, value: Any) -> None:
        """Set control *name* as a programmatic edit (undoable, re-evaluates)."""

    def set_enabled(self, name: str, enabled: bool) -> None:
        """Enable or grey out control *name*."""

    def set_label(self, name: str, text: str) -> None:
        """Change the text of :class:`~weave_node.spec.fields.Action` *name*."""

    def set_busy(self, busy: bool) -> None:
        """Show or stop the node's activity indicator."""

    def cached(self, port: str) -> Any:
        """The last computed value of output *port*."""

    def pulse(self, port: str, payload: Any = None) -> None:
        """Fire output *port*'s pulse (an ``exec`` wire) at the nodes wired
        to it: a manual node runs, any other node is marked dirty."""


# ───────────────────────────── the definition ─────────────────────────────

class NodeDef:
    """Base class of a declarative node.

    Subclass it, decorate with ``@node`` (``weave_node``), and declare:

    * the usual metadata ClassVars (``node_class``, ``node_subclass``,
      ``node_name``, ``node_description``, ``node_tags``, ``node_icon``,
      ``vertical_size_policy`` and, when needed, ``node_version`` /
      ``node_state_api`` / ``node_supersedes``);
    * ``execution`` — an :class:`Execution` member;
    * ``inputs`` / ``outputs`` / ``controls`` — tuples of declarations;
    * ``compute(self, inputs, ctx)`` — returns ``{output_name: value}``.

    One instance exists per node, so a definition may keep runtime state
    on ``self`` (see :meth:`get_state` for persisting it).

    **Dynamic shape.**  A node whose ports or controls depend on state
    names that state in ``structure_keys`` and implements
    :meth:`structure` (and optionally :meth:`facts`); see
    :mod:`weave_node.spec.structure`.
    """

    execution: ClassVar[Execution] = Execution.ACTIVE
    inputs: ClassVar[Tuple[Input, ...]] = ()
    outputs: ClassVar[Tuple[Output, ...]] = ()
    controls: ClassVar[Tuple[Item, ...]] = ()

    #: Controls and/or inputs whose value decides the node's shape.
    #: Empty for a static node.
    structure_keys: ClassVar[Tuple[str, ...]] = ()

    #: Title a fresh node gets; ``None`` falls back to ``node_name``.
    node_title: ClassVar[Optional[str]] = None

    #: A native kernel implementing :meth:`compute` (a Rust catalogue
    #: kind, e.g. ``"weave.math.arithmetic"``).  Used only by a Rust
    #: host, and only when the kernel's ports and controls match this
    #: declaration; every other host -- and a Rust host without the
    #: kernel -- runs :meth:`compute`.
    rust_kernel: ClassVar[Optional[str]] = None
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    #: Keep the instance alive between computes where the node runs in a
    #: Python worker (``weave_node.worker``, weave-node 1.2-draft): for a
    #: node that loads a model or opens a file once and reuses it.  Each
    #: such node then has a worker process of its own; :meth:`cleanup`
    #: runs when the node is deleted.  A worker otherwise builds a fresh
    #: instance per compute.  In-process hosts keep one instance per node
    #: anyway, so there it changes nothing.
    resident: ClassVar[bool] = False

    def __init_subclass__(cls, **kwargs: Any) -> None:
        super().__init_subclass__(**kwargs)
        # Normalise lists to tuples so definitions are immutable and the
        # validator / hosts can rely on one shape.
        for attr in ("inputs", "outputs", "controls", "structure_keys"):
            value = getattr(cls, attr)
            if not isinstance(value, tuple):
                setattr(cls, attr, tuple(value))
        problems = validate(cls)
        if problems:
            raise SpecError(f"{cls.__module__}.{cls.__qualname__}: "
                            + "; ".join(problems))

    # ── logic (override) ─────────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        """Turn *inputs* into ``{output_name: value}``.

        *inputs* holds every input port (upstream value, else the
        matching control's value, else ``None``) and every node-local
        value control.  Runs on a worker thread for threaded nodes: use
        *ctx*, never the UI.
        """
        raise NotImplementedError(f"{type(self).__name__}.compute()")

    def on_finished(self, ui: NodeUI) -> None:
        """Main-thread hook after a successful run.  Optional."""

    def on_stream(self, port: str, value: Any, ui: NodeUI) -> None:
        """Main-thread hook: an upstream node streamed a preview *value*
        (``ctx.stream``) into input *port*.  Optional.

        Previews are never truth: show them with ``ui.display``; the real
        value comes through :meth:`compute` when the upstream run ends.
        Left alone, the host writes the preview into the control of the
        port's name, if there is one.
        """

    def cleanup(self) -> None:
        """Release resources when the node is deleted (for a
        :attr:`resident` node in a worker, also when the worker stops).
        Optional."""

    def get_state(self) -> Dict[str, Any]:
        """Extra runtime state to save with the graph (JSON-able).

        Control values are saved by the host already — override only for
        state the definition keeps on ``self``.  Changing what this
        returns is a state-shape change: bump ``node_state_api``.
        """
        return {}

    def set_state(self, state: Dict[str, Any]) -> None:
        """Restore what :meth:`get_state` returned."""

    # ── dynamic shape (override for dynamic nodes) ────────────────────

    def facts(self, values: Dict[str, Any]) -> Dict[str, Any]:
        """Reduce the ``structure_keys`` values to what the shape needs.

        *values* holds each key's effective value: the upstream value for
        a connected input, else the control's value.  The result is saved
        with the node, so it must be small and JSON-able — the default
        passes the values through; override to reduce, e.g. an array to
        its shape.  Called on the main thread.
        """
        return {k: values.get(k) for k in self.structure_keys}

    def structure(self, facts: Dict[str, Any]) -> Structure:
        """The variable inputs, outputs and controls for *facts*.

        A pure function of *facts*: the host calls it whenever the facts
        change (and on load) and makes the node match the result.
        Static nodes leave it alone.
        """
        return Structure()

    def legacy_facts(self, state: Dict[str, Any]) -> Optional[Dict[str, Any]]:
        """Facts for a node saved before it was declarative, or ``None``.

        Called on load when the saved state has no ``structure`` entry —
        read whatever key the hand-written class used to save its shape.
        ``None`` derives facts from the saved control values.
        """
        return None

    @classmethod
    def is_dynamic(cls) -> bool:
        return bool(cls.structure_keys)

    # ── introspection (hosts, tools, tests) ──────────────────────────

    @classmethod
    def default_title(cls) -> str:
        return cls.node_title or getattr(cls, "node_name", None) or cls.__name__

    @classmethod
    def static_layout(cls) -> Layout:
        """The shape with no dynamic part (a static node's whole shape)."""
        return Layout(cls)

    @classmethod
    def iter_controls(cls) -> Iterator[Control]:
        """Every named static control, in declaration order."""
        for item in cls.controls:
            if isinstance(item, Control):
                yield item

    @classmethod
    def control(cls, name: str) -> Optional[Control]:
        return cls.static_layout().control(name)

    @classmethod
    def input_names(cls) -> List[str]:
        return [p.name for p in cls.inputs]

    @classmethod
    def role_of(cls, control: Control) -> str:
        """Binding role of *control* — derived, never declared.

        A value control named after an input is that input's fallback
        (``BIDIRECTIONAL``); any other value control is node-local
        configuration (``INTERNAL``).
        """
        return cls.static_layout().role_of(control)

    @classmethod
    def visibility_rules(cls) -> Dict[str, Dict[Any, List[str]]]:
        """``show_when`` declarations as ``{trigger: {value: [names]}}``.

        This is exactly the mapping ``WidgetCore.bind_visibility`` takes.
        """
        return cls.static_layout().visibility_rules()

    @classmethod
    def metadata(cls) -> Dict[str, Any]:
        """Metadata ClassVars declared by this definition (and its
        project-local bases), for hosts to copy onto generated classes."""
        meta: Dict[str, Any] = {}
        for klass in reversed(cls.__mro__):
            if klass is object or klass is NodeDef:
                continue
            for key, value in vars(klass).items():
                if key.startswith("node_") or key in ("vertical_size_policy",
                                                       "migrate_state"):
                    meta[key] = value
        meta.setdefault("vertical_size_policy", cls.vertical_size_policy)
        return meta


# ───────────────────────────── validation ─────────────────────────────────

def validate(defn: "type[NodeDef]") -> List[str]:
    """Contradictions in *defn*'s static declaration (empty = valid).

    The dynamic part is checked by the host each time it is built, with
    the same :func:`~weave_node.spec.structure.check_shape`.
    """
    problems = check_shape(defn, defn.inputs, defn.outputs, defn.controls)

    markers = [item for item in defn.controls if isinstance(item, Dynamic)]
    if len(markers) > 1:
        problems.append("more than one Dynamic() marker in controls")

    names = {p.name for p in defn.inputs} | {
        c.name for c in defn.controls if isinstance(c, Control)}
    for key in defn.structure_keys:
        if not isinstance(key, str) or key not in names:
            problems.append(f"structure key {key!r} is not a declared input or control")
    if defn.structure_keys and defn.structure is NodeDef.structure:
        problems.append("structure_keys is set but structure() is not implemented")
    if markers and not defn.structure_keys:
        problems.append("Dynamic() marker on a node with no structure_keys")

    if not isinstance(defn.execution, Execution):
        problems.append(f"execution must be an Execution member, got {defn.execution!r}")
    return problems
