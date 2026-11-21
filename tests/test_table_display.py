# -*- coding: utf-8 -*-
"""The table display: a source read a window at a time, and its virtual
Qt view (``weave.widgets.table_source``, ``weave.widgets.table_display``)."""
from __future__ import annotations

import os
import time

import numpy as np
import pytest

from weave.widgets.table_source import ArraySource, RowsSource, table_source


@pytest.fixture(scope="module")
def qapp():
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


def test_rows_keep_the_editable_tables_text():
    s = table_source({"columns": ["a"], "rows": [[1, 2.123456789], [None, True]]})
    assert isinstance(s, RowsSource)
    assert (s.rows, s.cols, s.columns()) == (2, 2, ["a", ""])
    assert s.window(0, 9, 0, 9) == [["1", "2.123456789"], ["", "true"]]
    assert table_source([[1], [2, 3]], ["x", "y"]).window(0, 9, 0, 9) == [["1", ""], ["2", "3"]]
    assert table_source([], ["x"]).window(0, 9, 0, 9) == []


def test_an_array_is_laid_out_rows_by_flattened_columns():
    a = np.arange(24).reshape(2, 3, 4)
    s = table_source(a)
    assert isinstance(s, ArraySource) and (s.rows, s.cols) == (2, 12)
    assert s.window(0, 2, 0, 12) == [[str(v) for v in row] for row in a.reshape(2, -1)]
    assert [s.cell(1, c) for c in range(12)] == [str(v) for v in a[1].ravel()]


def test_a_non_contiguous_array_reads_the_same_cells():
    a = np.arange(60, dtype=float).reshape(3, 4, 5).transpose(2, 0, 1)   # (5, 3, 4), strided
    assert not a.flags.c_contiguous
    s = table_source(a)
    flat = np.ascontiguousarray(a).reshape(5, -1)
    assert s.window(1, 3, 2, 7) == [[f"{v:.6g}" for v in row] for row in flat[1:4, 2:9]]
    assert s.cell(4, 11) == f"{flat[4, 11]:.6g}"


def test_windows_clip_to_the_table():
    s = table_source(np.arange(6).reshape(2, 3))
    assert s.window(1, 10, 2, 10) == [["5"]]
    assert s.window(5, 10, 0, 10) == []
    assert table_source(np.float32(0.5)).window(0, 1, 0, 1) == [["0.5"]]


def test_named_columns_and_array_rows_in_a_dict():
    a = np.array([[1.0, 2.0], [3.0, 4.0]])
    s = table_source({"columns": ["x", "y"], "rows": a})
    assert isinstance(s, ArraySource) and s.columns() == ["x", "y"]
    assert table_source(a, ["only"]).columns() == ["only", "1"]


def test_elements_format_like_the_numpy_table():
    s = table_source(np.array([[True, False]]))
    assert s.window(0, 1, 0, 2) == [["True", "False"]]
    assert table_source(np.array([1 / 3, 1e-9])).window(0, 2, 0, 1) == [["0.333333"], ["1e-09"]]
    assert table_source(np.array([1 + 2j])).window(0, 1, 0, 1) == [["(1+2j)"]]
    assert table_source(np.array(["a", "b"])).window(0, 2, 0, 1) == [["a"], ["b"]]


def test_a_polars_frame_keeps_its_columns_and_is_read_by_window():
    pl = pytest.importorskip("polars")
    from weave.widgets.table_source import FrameSource

    df = pl.DataFrame({"a": range(1_000_000), "b": [None, "x"] * 500_000, "c": 1.5})
    s = table_source(df)
    assert isinstance(s, FrameSource), "a frame has __array__ but is not sent through NumPy"
    assert (s.rows, s.cols) == (1_000_000, 3)
    assert s.columns() == ["a", "b", "c"]
    assert s.window(999_998, 10, 1, 10) == [["null", "1.5"], ["x", "1.5"]]
    assert s.cell(0, 1) == "null" and s.cell(3, 0) == "3"
    assert s.window(5, 0, 0, 3) == [] and s.window(0, 2, 3, 1) == []


# ── the Qt view ─────────────────────────────────────────────────────────────

def test_the_view_holds_the_array_and_builds_no_items(qapp):
    from PySide6.QtCore import Qt
    from weave.widgets.table_display import TableDisplayWidget

    a = np.random.default_rng(0).random((2_000_000, 8))
    w = TableDisplayWidget()
    t0 = time.perf_counter()
    w.set_value(a)
    assert time.perf_counter() - t0 < 0.5, "showing an array does not walk its cells"
    assert w.get_value() is a, "the value is kept as given, not copied"
    m = w.model
    assert (m.rowCount(), m.columnCount()) == (2_000_000, 8)
    assert m.data(m.index(1_999_999, 7)) == f"{a[-1, -1]:.6g}"
    assert m.headerData(3, Qt.Orientation.Horizontal) == "3"
    assert not (m.flags(m.index(0, 0)) & Qt.ItemFlag.ItemIsEditable)


def test_the_view_takes_rows_and_a_new_value(qapp):
    from PySide6.QtCore import Qt
    from weave.widgets.table_display import TableDisplayWidget

    w = TableDisplayWidget(columns=["a", "b"])
    w.set_value([[1, "x"]])
    assert w.columns() == ["a", "b"] and w.model.data(w.model.index(0, 1)) == "x"
    w.set_value({"columns": ["n"], "rows": np.arange(3)})
    assert w.columns() == ["n"] and w.model.rowCount() == 3
    assert w.model.headerData(0, Qt.Orientation.Horizontal) == "n"
    assert not w.editable()


@pytest.mark.parametrize("value", [np.zeros((3, 3)), {"rows": np.zeros(2)}])
def test_an_array_display_is_redrawn_without_comparing_cells(qapp, value):
    from weave.widgets.table_display import TableDisplayWidget

    w = TableDisplayWidget()
    w.set_value(value)
    assert w._values_equal(value, value)
    assert not w._values_equal(value, np.zeros((3, 3)))
