# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

binding_policy — Per-binding integration policy.
================================================

A :class:`BindingPolicy` describes how a single ``(node, widget)`` pair
behaves at the framework level — persistence, eval triggering,
debouncing, streaming acceptance.  It is **orthogonal** to
:class:`MirrorContract`, which describes a widget *class*'s I/O
semantics:

* ``MirrorContract``  → "how do I read, write, and clone this widget?"
                         Co-located with the widget class.  Universal
                         across every node that uses it.
* ``BindingPolicy``   → "how does this particular node integrate this
                         particular widget?"  Owned by ``register_widget``.
                         Varies per node-binding.

Together they replace the legacy ``getter`` / ``setter`` /
``change_signal_name`` overloads on ``register_widget``.

Resolution
----------
``WidgetCore.register_widget`` resolves the binding's policy as:

1. Explicit ``policy=`` argument (highest precedence).
2. Caller-supplied ``role=`` argument — ``DISPLAY`` → :data:`TRANSIENT`,
   everything else (including ``INTERNAL``) → :data:`DEFAULT`.
   An explicit role identifies the widget as graph state (or a display
   surface), so the contract's fallback policy never overrides it.

   ``INTERNAL`` widgets are node-local config that *must* persist and
   *must* trigger evaluation when edited (think: a mode-selector
   ``QComboBox`` whose value is read by ``compute()``).  Mapping them
   to :data:`TRANSIENT` would silently drop both behaviours.
3. Contract-driven — if no role was passed and the widget's
   :class:`MirrorContract` declares a ``default_policy``, that policy
   applies.  The built-in ``QPushButton`` / ``QToolButton`` contracts
   declare :data:`ACTION` (no eval triggering, no persistence): their
   "value" is a presentation label rather than dataflow state.
   (``action_signal`` plays no part in policy resolution — it only
   describes how dock mirrors forward clicks back to the source.)
4. Role-based fallback on the contract-defaulted role —
   ``DISPLAY`` → :data:`TRANSIENT`, everything else → :data:`DEFAULT`.

Presets
-------
:data:`DEFAULT`
    Persisted, restored, eval-triggering on both user and programmatic
    writes, no debounce, accepts streamed previews from upstream.
:data:`TRANSIENT`
    Computed values that don't need to outlive the session — display
    widgets, derived state.  Skipped by ``get_state`` / ``set_state``
    and never triggers ``on_ui_change``.  Still accepts streams so a
    downstream display can show live previews from an upstream worker.
:data:`PASSIVE`
    Persisted but never triggers evaluation.  Use when widget edits
    should be saved but shouldn't cascade through the graph.
:data:`STREAM_ONLY`
    Display-style widget that only reflects upstream streams.  Not
    persisted, not eval-triggering, but accepts stream pushes.
:data:`ACTION`
    Action-style widget — a button or command surface whose "value"
    is a presentation label (e.g. ``"Start"`` / ``"Pause"``), not
    graph state.  A label change must NEVER propagate as a UI edit:
    on a ``ThreadedManualNode`` that would cancel the in-flight
    worker.  Also non-persistent because labels are recomputed from
    node state on load.  Auto-applied when the widget's
    :class:`MirrorContract` declares ``default_policy=ACTION`` and
    ``register_widget`` receives neither ``policy=`` nor ``role=``
    (a caller-supplied data role forces :data:`DEFAULT` instead).

Use :func:`debounced` for typing-storm-prone widgets:

.. code-block:: python

    self._widget_core.register_widget(
        "markdown", self._editor,
        role=PortRole.OUTPUT,
        policy=debounced(300),
    )
"""

from __future__ import annotations

from dataclasses import dataclass

__all__ = [
    "BindingPolicy",
    "DEFAULT",
    "TRANSIENT",
    "PASSIVE",
    "STREAM_ONLY",
    "ACTION",
    "debounced",
]


@dataclass(frozen=True)
class BindingPolicy:
    """Per-binding policy for node-side integration.

    Attributes
    ----------
    persist : bool
        When True, the binding's value is included in
        :meth:`WidgetCore.get_state` (graph save).
    restore : bool
        When True, the binding's value is honored by
        :meth:`WidgetCore.set_state` (graph load / undo).
    triggers_eval : bool
        When True, programmatic writes (``apply_port_value``, undo,
        deserialization, mirror panel sync) call ``node.on_ui_change()``.
    user_triggers_eval : bool
        When True, user-initiated edits (the widget's change signal)
        call ``node.on_ui_change()``.
    debounce_ms : int
        Coalesce eval triggers over this many milliseconds before
        firing.  ``0`` (default) is synchronous.
    accepts_stream : bool
        When True, the binding accepts streamed preview values pushed
        by upstream ``ThreadedNode.emit_stream`` calls.  Stream values
        bypass the dataflow cache and never trigger evaluation — they
        only update the widget surface.
    """
    persist: bool = True
    restore: bool = True
    triggers_eval: bool = True
    user_triggers_eval: bool = True
    debounce_ms: int = 0
    accepts_stream: bool = True


# ── Preset policies ──────────────────────────────────────────────────

DEFAULT: BindingPolicy = BindingPolicy()

TRANSIENT: BindingPolicy = BindingPolicy(
    persist=False,
    restore=False,
    triggers_eval=False,
    user_triggers_eval=False,
    accepts_stream=True,
)

PASSIVE: BindingPolicy = BindingPolicy(
    triggers_eval=False,
    user_triggers_eval=False,
)

STREAM_ONLY: BindingPolicy = BindingPolicy(
    persist=False,
    restore=False,
    triggers_eval=False,
    user_triggers_eval=False,
    accepts_stream=True,
)

# Action widgets (buttons): the "value" is a presentation label, not
# graph state.  Label changes ("Start" → "Pause") must NEVER trigger
# evaluation — doing so cancels in-flight workers on
# ThreadedManualNode and creates feedback storms.  Not persistent
# because labels are recomputed from node state on load.
#
# Auto-selected by WidgetCore.register_widget when the widget's
# MirrorContract declares ``default_policy=ACTION`` and the caller
# passes neither ``policy=`` nor ``role=`` — an explicit data role
# (INTERNAL, BIDIRECTIONAL, INPUT, OUTPUT) forces DEFAULT instead.
ACTION: BindingPolicy = BindingPolicy(
    persist=False,
    restore=False,
    triggers_eval=False,
    user_triggers_eval=False,
    accepts_stream=False,
)


def debounced(ms: int) -> BindingPolicy:
    """Return a default policy with the given debounce window.

    Parameters
    ----------
    ms : int
        Debounce window in milliseconds.  Edits within this window
        are coalesced into a single ``on_ui_change`` call after the
        last edit settles.
    """
    return BindingPolicy(debounce_ms=int(ms))
