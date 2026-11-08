# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

CompositeValueWidget — base class for custom value-bearing widgets.
===================================================================

A composite widget exposing **one logical value** rarely needs to
hand-roll a USER property, signal blocking, equality checks, and the
boilerplate that surrounds them.  This base class provides them all in
exchange for three subclass methods:

* :meth:`_read` — return the current value.
* :meth:`_write` — push a value into the inner widgets.
* :meth:`_internal_signal_sources` — list inner widgets whose signals
  should be blocked while ``_write`` runs (default ``[]``).

The class also emits :attr:`value_changed` automatically — subclasses
should call :meth:`_notify_value_changed` whenever an inner widget
fires its native change signal.

A USER ``Property`` (``value``) is declared on the base class; the
mirror engine's auto-synthesis path picks it up without any
:class:`MirrorContract` declaration on the subclass.  If the subclass
takes constructor arguments that need to survive cloning into a panel,
declare a :class:`MirrorContract` with just a ``clone`` factory; value
sync flows automatically through the inherited property.

Example
-------
.. code-block:: python

    class PathPickerWidget(CompositeValueWidget):
        def __init__(self, parent=None, mode="file", filters=None):
            super().__init__(parent)
            self._mode = mode
            self._filters = filters or []
            self.line_edit = QLineEdit()
            self.btn_browse = QPushButton("...")
            ...
            self.line_edit.textChanged.connect(self._notify_value_changed)

        def _read(self):
            return self.line_edit.text()

        def _write(self, value):
            self.line_edit.setText(str(value) if value is not None else "")

        def _internal_signal_sources(self):
            return [self.line_edit]

        # Constructor-state cloning only — value sync is automatic.
        __mirror__ = MirrorContract(
            clone=lambda src, _b: PathPickerWidget(
                mode=src._mode, filters=list(src._filters),
            ),
        )
"""

from __future__ import annotations

from typing import Any, List, Optional

from PySide6.QtCore import Signal, Property, QObject
from PySide6.QtWidgets import QWidget

__all__ = ["CompositeValueWidget"]


class CompositeValueWidget(QWidget):
    """Base class for custom widgets exposing a single logical value.

    Subclasses implement :meth:`_read`, :meth:`_write`, and optionally
    :meth:`_internal_signal_sources`.  In return they get:

    * A USER ``Property`` (``value``) for the mirror engine.
    * A canonical :attr:`value_changed` signal.
    * Automatic dedup (no emit if the value didn't actually change).
    * Automatic signal-blocking on programmatic writes.

    Subclasses must call :meth:`_notify_value_changed` from their inner
    widget's native change signal so user edits propagate.  During
    programmatic writes via :meth:`set_value`, inner-widget signals are
    blocked to prevent feedback loops.
    """

    value_changed = Signal(object)

    def __init__(self, parent: Optional[QWidget] = None) -> None:
        super().__init__(parent)
        self._suppress_change_emission: bool = False

    # ── Subclass contract ──────────────────────────────────────────

    def _read(self) -> Any:
        """Return the widget's current logical value.  Override."""
        raise NotImplementedError

    def _write(self, value: Any) -> None:
        """Push ``value`` into the inner widgets.  Override."""
        raise NotImplementedError

    def _internal_signal_sources(self) -> List[QObject]:
        """Return inner widgets whose signals should be blocked during ``_write``.

        Default: empty list.  Override if the widget contains inner
        widgets whose change signals would otherwise re-trigger
        :meth:`_notify_value_changed` during programmatic writes.
        """
        return []

    def _values_equal(self, current: Any, value: Any) -> bool:
        """Whether :meth:`set_value` may skip the write.  Override.

        The default is ``==``, guarded so that a value whose equality is
        not a ``bool`` -- an ndarray, a DataFrame -- cannot crash a
        write or answer with something that is not a yes/no.

        Override it with ``return False`` for a value that has no
        meaningful scalar equality, rather than overriding
        :meth:`set_value` itself: the question *"is this the same
        value?"* is the only part of a programmatic write that differs
        between widgets, and copying the rest is how two widgets end up
        with their own subtly different idea of signal-blocking.
        """
        if current is value:
            return True
        try:
            eq = (current == value)
        except Exception:
            # Incompatible array shapes raise rather than answer.
            return False
        if isinstance(eq, bool):
            return eq
        if hasattr(eq, "all"):
            try:
                return bool(eq.all())
            except Exception:
                # polars answers `.all()` with another frame.
                return False
        return False

    # ── Public API ─────────────────────────────────────────────────

    def get_value(self) -> Any:
        """Return the current logical value."""
        return self._read()

    def set_value(self, value: Any) -> None:
        """Programmatic write.  Dedup, block inner signals, then write.

        Emits :attr:`value_changed` exactly once if the value actually
        changed.  Recursive ``set_value`` calls (e.g. from a subclass's
        own logic) are protected against by ``_suppress_change_emission``.
        """
        try:
            current = self._read()
        except Exception:
            current = None

        if self._values_equal(current, value):
            return

        sources = self._internal_signal_sources()
        for src in sources:
            try:
                src.blockSignals(True)
            except RuntimeError:
                pass

        self._suppress_change_emission = True
        try:
            self._write(value)
        finally:
            self._suppress_change_emission = False
            for src in sources:
                try:
                    src.blockSignals(False)
                except RuntimeError:
                    pass

        # Re-read after write — _write may normalize / coerce.
        try:
            new_value = self._read()
        except Exception:
            new_value = value
        self.value_changed.emit(new_value)

    def _notify_value_changed(self, *_args: Any) -> None:
        """Subclasses connect their inner widget's change signal here.

        Honors the suppression flag set by :meth:`set_value` so
        programmatic writes don't emit twice.
        """
        if self._suppress_change_emission:
            return
        try:
            value = self._read()
        except Exception:
            return
        self.value_changed.emit(value)

    # ── Qt meta-object integration ─────────────────────────────────
    #
    # USER property — the mirror engine's auto-synthesis path picks
    # this up without any per-subclass declaration.
    #
    # The accessors are looked up on ``self``, not bound here. Passing
    # ``fget=get_value`` captures *this class's* function object at
    # class-definition time, so a subclass that overrides ``set_value``
    # never sees a write that arrives through the property -- and that
    # is the path ``WidgetCore.push_display`` takes, via
    # ``adapter.generic_set``'s USER-property branch. Both table widgets
    # override ``set_value`` precisely to skip the scalar-equality dedup
    # on a value it cannot compare (an ndarray, a DataFrame), and both
    # were silently not getting it.

    value = Property(
        object,
        fget=lambda self: self.get_value(),
        fset=lambda self, value: self.set_value(value),
        notify=value_changed,
        user=True,
    )
