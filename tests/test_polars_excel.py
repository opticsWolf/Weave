# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Excel in and out of the polars suite.

The helpers are Qt-free and pinned first: both writers save the same
frame the same way (Excel-less dtypes as text), a failed write leaves
the old file whole, and the reader picks sheets by name. The nodes are
then driven through ``compute`` -- the part that runs off the UI thread.
"""

from __future__ import annotations

import datetime as dt
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import pytest  # noqa: E402

pl = pytest.importorskip("polars")
pytest.importorskip("fastexcel")

from weave.plugins.polars.functions import excel_io  # noqa: E402

WRITERS = [w for w in excel_io.WRITERS[1:] if excel_io.writer_available(w)]


@pytest.fixture(scope="module")
def qt_app():
    from PySide6.QtWidgets import QApplication

    app = QApplication.instance() or QApplication([])
    yield app


def _frame() -> pl.DataFrame:
    return pl.DataFrame({
        "id": [1, 2, 3],
        "x": [0.5, 1.5, 2.5],
        "name": ["a", "ü", "c"],
        "flag": [True, False, True],
        "day": [dt.date(2024, 1, 2), dt.date(2024, 1, 3), dt.date(2024, 1, 4)],
    })


def test_auto_prefers_rustpy():
    if excel_io.writer_available("rustpy-xlsxwriter"):
        assert excel_io.resolve_writer("auto") == "rustpy-xlsxwriter"
    with pytest.raises(ValueError):
        excel_io.resolve_writer("openpyxl")


@pytest.mark.parametrize("writer", WRITERS)
def test_round_trip(tmp_path, writer):
    df = _frame()
    path = tmp_path / "out.xlsx"
    assert excel_io.write_excel({"Data": df}, path, writer=writer) == writer
    assert excel_io.sheet_names(path) == ["Data"]
    assert excel_io.read_excel(path, "Data").equals(df)
    assert not list(tmp_path.glob(".*partial*")), "no partial file left behind"


@pytest.mark.parametrize("writer", WRITERS)
def test_excel_less_dtypes_become_text(tmp_path, writer):
    df = pl.DataFrame({
        "span": [dt.timedelta(seconds=5), dt.timedelta(days=1)],
        "items": [[1, 2], [3]],
        "point": [{"a": 1}, {"a": 2}],
        "raw": [b"\x01\xff", b"c"],
    })
    path = tmp_path / "nested.xlsx"
    excel_io.write_excel(df, path, writer=writer)
    back = excel_io.read_excel(path)
    assert back["items"].to_list() == ["[1, 2]", "[3]"]
    assert back["point"].to_list() == ['{"a": 1}', '{"a": 2}']
    assert back["raw"].to_list() == ["01ff", "63"]
    assert back["span"].to_list() == ["5s", "1d"]


def test_several_sheets_and_bad_names(tmp_path):
    path = tmp_path / "two.xlsx"
    excel_io.write_excel({"A": _frame(), "B": _frame().head(1)}, path)
    assert excel_io.sheet_names(path) == ["A", "B"]
    assert excel_io.read_excel(path, "B").height == 1
    for bad in ("", "a/b", "x" * 32, "'q"):
        with pytest.raises(ValueError):
            excel_io.write_excel({bad: _frame()}, tmp_path / "bad.xlsx")
    with pytest.raises(ValueError):
        excel_io.write_excel(_frame(), tmp_path / "out.csv")


def test_failed_write_keeps_the_old_file(tmp_path, monkeypatch):
    path = tmp_path / "keep.xlsx"
    excel_io.write_excel(_frame(), path)
    before = path.read_bytes()

    def boom(_df):
        raise RuntimeError("disk full")
    monkeypatch.setattr(excel_io, "excel_ready", boom)
    with pytest.raises(RuntimeError):
        excel_io.write_excel(_frame().head(1), path)
    assert path.read_bytes() == before


def test_reader_node(qt_app, tmp_path):
    from weave.plugins.polars.nodes.excel import PolarsExcelReaderNode

    path = tmp_path / "book.xlsx"
    excel_io.write_excel({"First": _frame(), "Second": _frame().head(2)}, path)
    node = PolarsExcelReaderNode()
    try:
        out = node.compute({"path": str(path), "sheet": "", "has_header": True})
        assert out["sheets"] == ["First", "Second"]
        assert out["table"].equals(_frame())
        out = node.compute({"path": str(path), "sheet": "Second", "has_header": True})
        assert out["table"].height == 2
        with pytest.raises(RuntimeError, match="no sheet 'Third'"):
            node.compute({"path": str(path), "sheet": "Third"})
        assert node.compute({"path": ""}) == {"table": None, "sheets": None}
    finally:
        node.cleanup()


def test_writer_node(qt_app, tmp_path):
    from weave.plugins.polars.nodes.excel import PolarsExcelWriterNode

    node = PolarsExcelWriterNode()
    try:
        out = node.compute({"table": _frame(), "target": str(tmp_path / "saved"),
                            "sheet": "Data", "writer": "auto", "autofit": False})
        assert out["path"].endswith("saved.xlsx")
        assert excel_io.read_excel(out["path"], "Data").equals(_frame())
        assert "rows x 5 columns" in node._sync_status
        with pytest.raises(RuntimeError, match="Nothing to save"):
            node.compute({"table": None, "target": str(tmp_path / "x.xlsx")})
    finally:
        node.cleanup()
