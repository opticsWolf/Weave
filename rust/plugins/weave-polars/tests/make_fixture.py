# -*- coding: utf-8 -*-
"""Write ``fixture.xlsx`` and what V6 reads from it (``fixture.json``).

The workbook is written by xlsxwriter, as Excel would save it; the
expectations are polars' ``read_excel(engine="calamine")``, which V6's
Excel Reader calls. ``tests/parity.rs`` holds the native reader to them.

Run with Weave's development environment::

    python rust/plugins/weave-polars/tests/make_fixture.py
"""
from __future__ import annotations

import datetime as dt
import json
import os

import polars as pl
import xlsxwriter

HERE = os.path.dirname(os.path.abspath(__file__))
BOOK = os.path.join(HERE, "fixture.xlsx")


def write() -> None:
    wb = xlsxwriter.Workbook(BOOK)
    stamp = wb.add_format({"num_format": "yyyy-mm-dd hh:mm:ss"})
    day = wb.add_format({"num_format": "yyyy-mm-dd"})
    ws = wb.add_worksheet("Data")
    rows = [
        ["n", "x", "name", "flag", "mixed", "", "n", "when", "blank", "day", "", "whole"],
        [1, 1.5, "a", True, 1, 7, 10, dt.datetime(2024, 1, 2, 3, 4, 5), None, dt.datetime(2024, 5, 6), None, 2.0],
        [2, None, "b", False, "two", 8, 11, dt.datetime(2024, 2, 3, 0, 0, 0, 250000), None, dt.datetime(2024, 5, 7), None, None],
        [None, None, None, None, None, None, None, None, None, None, None, None],
        [3, 2.25, None, True, 3.5, 9, 12, None, None, None, None, -4.0],
    ]
    for r, row in enumerate(rows):
        for c, v in enumerate(row):
            if v is None:
                continue
            if isinstance(v, dt.datetime):
                ws.write_datetime(r, c, v, day if c == 9 else stamp)
            else:
                ws.write(r, c, v)
    ws2 = wb.add_worksheet("Second")
    ws2.write(0, 0, "only")
    ws2.write(1, 0, 42)
    ws2.write(2, 0, 1234567)
    wb.close()


def frame(df: pl.DataFrame) -> dict:
    return {
        "columns": df.columns,
        "dtypes": [str(d) for d in df.dtypes],
        "cells": [[None if df.item(r, c) is None else str(df.item(r, c)) for c in range(df.width)]
                  for r in range(df.height)],
    }


def main() -> None:
    write()
    cases = []
    for sheet, header in (("", True), ("Data", False), ("Second", True)):
        kw = {"sheet_name": sheet} if sheet else {"sheet_id": 1}
        df = pl.read_excel(BOOK, engine="calamine", has_header=header, **kw)
        cases.append({"sheet": sheet, "has_header": header, **frame(df)})
    with open(os.path.join(HERE, "fixture.json"), "w", encoding="utf-8", newline="\n") as fh:
        json.dump(cases, fh, indent=1, ensure_ascii=False)
        fh.write("\n")


if __name__ == "__main__":
    main()
