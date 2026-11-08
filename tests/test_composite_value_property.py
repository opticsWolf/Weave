# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The USER property must dispatch on the instance, not on the base class.

``CompositeValueWidget`` declared its Qt property as ``fget=get_value,
fset=set_value``, which captures *that class's* function objects when
the class body runs. A subclass overriding ``set_value`` therefore never
saw a write that arrived through the property -- and that is the path
``WidgetCore.push_display`` takes, through ``generic_set``'s
USER-property branch.

Both table widgets overrode ``set_value`` for the same stated reason:
the base class dedups by ``current == value``, which is meaningless for
an ndarray or a DataFrame. Neither was getting it. Nothing was visibly
broken -- the comparison raised and the write went ahead anyway -- so
the defect was two widgets documenting behaviour they did not have,
plus a polars warning on every display push.

Fixing the dispatch would have left both widgets carrying a copy of
the base ``set_value`` that finally ran, so the dedup moved behind
:meth:`_values_equal` and both overrides collapsed to one line. The
question *"is this the same value?"* was the only part that differed;
signal-blocking and the single emit now have one home.

The property is what the mirror engine auto-synthesises against, so
this is also what keeps a dock clone's writes going through the same
accessor the primary uses.

Written against the Python descriptor and against ``generic_set``,
which are the two paths in use. ``QObject.setProperty`` is deliberately
not asserted here: it refuses anything Qt can convert to a native type
(a ``str`` becomes a QString, a ``dict`` a QVariantMap, neither of
which it will store in a property declared ``object``) and succeeds
only for values with no Qt equivalent. That predates this fix, and
nothing in Weave writes the property that way.
"""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import pytest  # noqa: E402


@pytest.fixture(scope="module", autouse=True)
def qt_app():
    from PySide6.QtWidgets import QApplication

    app = QApplication.instance() or QApplication([])
    yield app


def _overriding_widget():
    """A CompositeValueWidget subclass that overrides both accessors."""
    from weave.widgets.composite_value import CompositeValueWidget

    class Overriding(CompositeValueWidget):
        def __init__(self):
            super().__init__()
            self._stored = None
            self.writes = []
            self.reads = 0

        def _read(self):
            return self._stored

        def _write(self, value):
            self._stored = value

        def set_value(self, value):
            self.writes.append(value)
            self._write(value)

        def get_value(self):
            self.reads += 1
            return self._read()

    return Overriding()


def test_a_write_through_the_property_reaches_the_override():
    widget = _overriding_widget()

    widget.value = "written"

    assert widget.writes == ["written"], (
        "fset must resolve set_value on the instance, not capture the "
        "base class function")
    assert widget._stored == "written"


def test_a_read_through_the_property_reaches_the_override():
    widget = _overriding_widget()
    widget._stored = "stored"

    assert widget.property("value") == "stored"
    assert widget.reads == 1, "fget must dispatch on the instance too"


def test_the_path_push_display_takes_reaches_the_override():
    """generic_set's USER-property branch is the one that mattered."""
    from weave.widgetcore.adapter import generic_set

    widget = _overriding_widget()
    generic_set(widget, "pushed", block_signals=True)

    assert widget.writes == ["pushed"]


def test_a_subclass_that_does_not_override_still_gets_the_base_behaviour():
    """The fix must not cost the dedup that everything else relies on."""
    from weave.widgets.composite_value import CompositeValueWidget

    class Plain(CompositeValueWidget):
        def __init__(self):
            super().__init__()
            self._stored = None
            self.emitted = []

        def _read(self):
            return self._stored

        def _write(self, value):
            self._stored = value

    widget = Plain()
    widget.value_changed.connect(widget.emitted.append)

    widget.value = "a"
    widget.value = "a"

    assert widget._stored == "a"
    assert widget.emitted == ["a"], "an unchanged value must not re-emit"


def test_the_table_widgets_actually_skip_the_dedup_now():
    """The reason the opt-out exists, pinned on the real widget.

    ``current == value`` on two DataFrames is not a bool, and evaluating
    it emitted a polars UserWarning on every push. ``_values_equal``
    does not ask the question at all.
    """
    import warnings

    pl = pytest.importorskip("polars")
    from weave.widgetcore.adapter import generic_set
    from weave.plugins.polars.widgets.polars_table import PolarsTableWidget

    widget = PolarsTableWidget()

    with warnings.catch_warnings():
        warnings.simplefilter("error")
        generic_set(widget, pl.DataFrame({"a": [1, 2]}), block_signals=True)
        generic_set(widget, pl.DataFrame({"a": [1, 2]}), block_signals=True)
        generic_set(widget, None, block_signals=True)

    assert widget.model.df is None, "None must still clear the view"


def test_neither_table_widget_reimplements_set_value():
    """One programmatic-write path, not three.

    Both widgets used to carry a near-verbatim copy of the base
    ``set_value`` with the dedup removed -- dead while the property
    bypassed them, and a second definition of signal-blocking and
    emit-once the moment it did not.
    """
    pytest.importorskip("polars")
    pytest.importorskip("numpy")
    from weave.plugins.numpy.widgets.numpy_table import NumpyTableWidget
    from weave.widgets.composite_value import CompositeValueWidget
    from weave.plugins.polars.widgets.polars_table import PolarsTableWidget

    for cls in (PolarsTableWidget, NumpyTableWidget):
        assert "set_value" not in vars(cls), (
            f"{cls.__name__} should opt out via _values_equal, not copy "
            f"the write path")
        assert cls._values_equal is not CompositeValueWidget._values_equal, (
            f"{cls.__name__} must still opt out of the dedup")
        assert cls._values_equal(None, None, "anything") is False, (
            "a widget that never dedups must say so for every value")
