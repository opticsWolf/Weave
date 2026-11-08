# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Tests for the model/view forwarders in :mod:`weave.panel.mirror_contracts`.

``wire_selection_sync`` and ``wire_view_state_sync`` connect Python
closures to one view's signals that act on the other view.  Every test
here is about what happens when those closures outlive something:

* **Teardown.** The panel used to store the selection forwarders as
  ``(signal, (signal, slot))``, which ``disconnect`` rejects with a
  ``TypeError`` that teardown swallowed -- so every closed mirror left
  its forwarders connected.
* **Death outside teardown.** Forwarders snapshotted the mirror's
  selection model; once the mirror died, every click in the node raised
  ``RuntimeError: Internal C++ object (QItemSelectionModel) already
  deleted`` -- the traceback in Veil's upstream report.

Slot exceptions never propagate out of a Qt emit; PySide routes them to
``sys.excepthook``, so that is what the tests watch.
"""

from __future__ import annotations

import logging
import sys
from types import SimpleNamespace

import pytest
from PySide6.QtCore import SIGNAL, QItemSelectionModel
from PySide6.QtGui import QStandardItemModel
from PySide6.QtWidgets import QTableView, QWidget

from weave.panel.mirror_contracts import disconnect_pairs, resolve_mirror_contract
from weave.panel.mirror_manager_mixin import MirrorManagerMixin

shiboken6 = pytest.importorskip("shiboken6")

SELECTION_CHANGED = SIGNAL("selectionChanged(QItemSelection,QItemSelection)")
VALUE_CHANGED = SIGNAL("valueChanged(int)")
ROWS = QItemSelectionModel.ClearAndSelect | QItemSelectionModel.Rows


@pytest.fixture(scope="module")
def qapp():
    from PySide6.QtWidgets import QApplication
    yield QApplication.instance() or QApplication([])


@pytest.fixture
def slot_errors(monkeypatch):
    """Exceptions raised inside Qt slots during the test."""
    caught: list[BaseException] = []
    monkeypatch.setattr(sys, "excepthook",
                        lambda _t, exc, _tb: caught.append(exc))
    return caught


class _Host(MirrorManagerMixin, QWidget):
    """The mixin with nothing else: no node, so no value sync."""

    _node = None


def _mirrored_table(qapp):
    """A source table, a panel host, and a wired mirror of the table.

    Also returns the receiver counts on the source's selection model and
    horizontal scroll bar *before* wiring, so a test can check that
    every forwarder has really gone.
    """
    source = QTableView()
    source.setModel(QStandardItemModel(6, 3))
    sel_base = source.selectionModel().receivers(SELECTION_CHANGED)
    bar_base = source.horizontalScrollBar().receivers(VALUE_CHANGED)

    host = _Host()
    binding = SimpleNamespace(widget=source, port_name="table")
    contract = resolve_mirror_contract(source)
    mirror = contract.clone(source, binding)
    mirror._weave_contract = contract
    host._connect_mirror_signal("table", mirror, binding)
    return source, host, mirror, sel_base, bar_base


def _select_row(view, row):
    view.selectionModel().select(view.model().index(row, 0), ROWS)


def _rows(view):
    return [i.row() for i in view.selectionModel().selectedRows()]


# ======================================================================
# Baseline
# ======================================================================

def test_selection_follows_in_both_directions(qapp, slot_errors):
    source, _host, mirror, *_ = _mirrored_table(qapp)

    _select_row(source, 1)
    assert _rows(mirror) == [1]
    _select_row(mirror, 4)
    assert _rows(source) == [4]
    assert slot_errors == []


def test_the_receiver_still_hears_its_own_selection_change(qapp,
                                                          slot_errors):
    """Delivered, not muted: a guard breaks the echo, not blockSignals.

    Blocking the receiver's signals left its view unrepainted and any
    widget-level follower (detail panes, row counters) stale until the
    next local click.
    """
    source, _host, mirror, *_ = _mirrored_table(qapp)
    heard = []
    mirror.selectionModel().selectionChanged.connect(
        lambda *_: heard.append(1))

    _select_row(source, 2)

    assert heard, "the mirror's selectionChanged never fired"


@pytest.mark.parametrize("direction", ["source_to_mirror",
                                       "mirror_to_source"])
def test_the_current_index_travels_with_the_selection(qapp, slot_errors,
                                                      direction):
    """``select()`` never moves current; row actions anchor on it."""
    source, _host, mirror, *_ = _mirrored_table(qapp)
    origin, target = ((source, mirror) if direction == "source_to_mirror"
                      else (mirror, source))

    _select_row(origin, 3)

    assert target.selectionModel().currentIndex().row() == 3


def test_a_sync_does_not_write_back_into_its_origin(qapp, slot_errors):
    """The guard, observed directly.

    Counting signals cannot see an echo: writing an identical selection
    back is a no-op Qt does not emit.  But the write happens, and where
    the two sides represent one selection differently it ping-pongs.
    So watch the origin's ``select`` itself.
    """
    source, _host, _mirror, *_ = _mirrored_table(qapp)
    sel = source.selectionModel()
    writes = []
    real_select = sel.select
    sel.select = lambda *a: (writes.append(a), real_select(*a))[1]

    real_select(source.model().index(1, 0), ROWS)

    assert writes == [], "the mirror's forwarder wrote back into the source"


# ======================================================================
# Teardown
# ======================================================================

def test_teardown_disconnects_the_selection_forwarders(qapp, slot_errors):
    """The bookkeeping bug: teardown ran, and the forwarders stayed."""
    source, host, mirror, sel_base, _ = _mirrored_table(qapp)

    host._disconnect_mirror_signal("table", mirror)

    assert source.selectionModel().receivers(SELECTION_CHANGED) == sel_base
    _select_row(source, 2)
    assert _rows(mirror) == [], "the mirror still follows after teardown"


def test_teardown_then_mirror_death_is_silent(qapp, slot_errors):
    """The user-visible form: close a mirror, then click in the node."""
    source, host, mirror, *_ = _mirrored_table(qapp)

    host._disconnect_mirror_signal("table", mirror)
    shiboken6.delete(mirror)
    _select_row(source, 3)

    assert slot_errors == []


# ======================================================================
# Death outside teardown
# ======================================================================

def test_a_mirror_dying_without_teardown_takes_its_forwarders(qapp,
                                                              slot_errors):
    """``destroyed`` removes them; the next click has nothing to call."""
    source, _host, mirror, sel_base, bar_base = _mirrored_table(qapp)

    shiboken6.delete(mirror)

    assert source.selectionModel().receivers(SELECTION_CHANGED) == sel_base
    assert source.horizontalScrollBar().receivers(VALUE_CHANGED) == bar_base
    _select_row(source, 3)
    assert slot_errors == []


def test_selection_into_a_dead_mirror_is_a_no_op(qapp, slot_errors):
    """The liveness guard alone, with the ``destroyed`` hookup cut.

    Covers what the hookup cannot: a forwarder already in flight, or a
    selection model that died while its view lives on.
    """
    source, _host, mirror, *_ = _mirrored_table(qapp)
    mirror.destroyed.disconnect()        # sever the self-unwiring

    shiboken6.delete(mirror)
    _select_row(source, 3)

    assert slot_errors == []


def test_scrolling_into_a_dead_mirror_is_a_no_op(qapp, slot_errors):
    """The view-state sibling had the same snapshot flaw."""
    source, _host, mirror, *_ = _mirrored_table(qapp)
    mirror.destroyed.disconnect()

    shiboken6.delete(mirror)
    bar = source.horizontalScrollBar()
    bar.setRange(0, 100)
    bar.setValue(40)

    assert slot_errors == []


def test_the_source_dying_first_is_silent_too(qapp, slot_errors):
    """The reverse direction: a stale mirror clicked after its node went."""
    source, _host, mirror, *_ = _mirrored_table(qapp)
    source.destroyed.disconnect()

    shiboken6.delete(source)
    _select_row(mirror, 2)

    assert slot_errors == []


# ======================================================================
# disconnect_pairs
# ======================================================================

def test_a_malformed_connection_entry_is_reported(qapp, caplog):
    """The exact shape that hid the teardown bug must not be silent."""
    source = QTableView()
    source.setModel(QStandardItemModel(1, 1))
    sig = source.selectionModel().selectionChanged

    def slot(*_args):
        pass

    with caplog.at_level(logging.WARNING, logger="MirrorContract"):
        disconnect_pairs([(sig, (sig, slot))])

    assert any("Malformed mirror connection" in r.message
               for r in caplog.records)


def test_expected_teardown_failures_stay_quiet(qapp, caplog, recwarn):
    """Never-connected and dead-sender pairs are normal at teardown."""
    live = QTableView()
    live.setModel(QStandardItemModel(1, 1))
    live_sig = live.selectionModel().selectionChanged
    dead = QTableView()
    dead.setModel(QStandardItemModel(1, 1))
    dead_sig = dead.selectionModel().selectionChanged
    shiboken6.delete(dead)

    def slot(*_args):
        pass

    with caplog.at_level(logging.WARNING, logger="MirrorContract"):
        disconnect_pairs([(live_sig, slot), (dead_sig, slot)])

    assert caplog.records == []
    assert [w for w in recwarn if issubclass(w.category, RuntimeWarning)] == []


# ======================================================================
# Separate models: indexes cross by position
# ======================================================================

def _spec(**kw):
    from weave.panel.mirror_contracts import MirrorContract
    return MirrorContract(clone=None, **kw)


def _table(rows=40):
    view = QTableView()
    view.setModel(QStandardItemModel(rows, 2))
    view.resize(240, 160)
    view.show()
    return view


def _tree():
    from PySide6.QtGui import QStandardItem
    from PySide6.QtWidgets import QTreeView
    model = QStandardItemModel()
    for p in range(3):
        parent = QStandardItem(f"p{p}")
        for c in range(3):
            parent.appendRow(QStandardItem(f"p{p}c{c}"))
        model.appendRow(parent)
    view = QTreeView()
    view.setModel(model)
    return view


def test_selection_lands_in_the_receivers_own_model(qapp, slot_errors):
    """Each end keeps indexes of its own model, never the other's."""
    from weave.panel.mirror_contracts import wire_selection_sync
    a, b = _table(), _table()
    assert wire_selection_sync(_spec(sync_selection=True), a, b)
    for origin, target, row in ((a, b, 3), (b, a, 7)):
        _select_row(origin, row)
        picked = target.selectionModel().selectedIndexes()
        current = target.selectionModel().currentIndex()
        assert {i.row() for i in picked} == {row}
        assert all(i.model() is target.model() for i in picked)
        assert current.row() == row and current.model() is target.model()
    assert slot_errors == []


def test_a_click_carries_the_new_current_row_not_the_old(qapp, slot_errors):
    """selectionChanged fires before currentChanged: the receiver must
    not take the origin's previous current row."""
    from weave.panel.mirror_contracts import wire_selection_sync
    a, b = _table(), _table()
    wire_selection_sync(_spec(sync_selection=True), a, b)
    a.selectRow(2)
    b.selectRow(5)          # a click: selection and current together
    assert a.selectionModel().currentIndex().row() == 5
    assert _rows(a) == [5] and _rows(b) == [5]


def test_tree_selection_and_expansion_follow_by_path(qapp, slot_errors):
    from weave.panel.mirror_contracts import (wire_selection_sync,
                                              wire_view_state_sync)
    a, b = _tree(), _tree()
    spec = _spec(sync_selection=True,
                 view_state_sync=("expanded", "collapsed"))
    wire_selection_sync(spec, a, b)
    wire_view_state_sync(spec, a, b)
    child = a.model().index(1, 0, a.model().index(2, 0))
    a.selectionModel().select(child, QItemSelectionModel.ClearAndSelect)
    picked = b.selectionModel().selectedIndexes()
    assert [i.data() for i in picked] == ["p2c1"]
    a.expand(a.model().index(1, 0))
    assert b.isExpanded(b.model().index(1, 0))
    b.collapse(b.model().index(1, 0))
    assert not a.isExpanded(a.model().index(1, 0))
    assert slot_errors == []


@pytest.mark.parametrize("origin_is_source", [True, False])
def test_scrolling_moves_the_other_views_content(qapp, slot_errors,
                                                 origin_is_source):
    """Both ways, and the content scrolls — not just the bar's marker
    (a write with the bar's signals blocked never reached the view)."""
    from PySide6.QtCore import QPoint
    from weave.panel.mirror_contracts import wire_view_state_sync
    a, b = _table(), _table()
    wire_view_state_sync(_spec(view_state_sync=("verticalScrollBar",)),
                         a, b)
    qapp.processEvents()
    origin, target = (a, b) if origin_is_source else (b, a)
    origin.verticalScrollBar().setValue(12)
    qapp.processEvents()
    assert target.verticalScrollBar().value() == 12
    assert target.indexAt(QPoint(4, 4)).row() == 12
    assert slot_errors == []


def test_column_widths_follow_and_lay_out(qapp, slot_errors):
    from weave.panel.mirror_contracts import wire_view_state_sync
    a, b = _table(), _table()
    wire_view_state_sync(_spec(view_state_sync=("headerDataChanged",)),
                         a, b)
    b.horizontalHeader().resizeSection(0, 150)
    qapp.processEvents()
    assert a.columnWidth(0) == 150
    assert a.columnViewportPosition(1) == 150
    assert slot_errors == []
