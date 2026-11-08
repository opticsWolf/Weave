# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Excel in and out of polars, Qt-free
-----------------------------------
**Reading** is polars' own ``read_excel`` on its default engine,
fastexcel (calamine, Rust): xlsx, xlsm, xls, xlsb and ods, straight into
Arrow.

**Writing** defaults to rustpy-xlsxwriter, a Rust binding of
rust_xlsxwriter (MIT): about ten times polars' ``write_excel``, which
drives the pure-Python xlsxwriter cell by cell (200k rows x 4 columns:
0.5 s against 4.8 s, identical on read-back). ``write_excel`` stays the
fallback when rustpy-xlsxwriter is not installed, and is still there to
ask for by name.

Excel has no duration, list, struct or binary cell, and rustpy-xlsxwriter
refuses such columns rather than guess. :func:`excel_ready` turns them
into text first -- a duration as polars prints it (``1d 3ms``), a nested value as
JSON, bytes as hex -- so both writers save the same frame the same way.
"""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path
from typing import Any, Dict, List, Mapping, Optional, Union

import polars as pl

#: Writer choices; ``auto`` is rustpy-xlsxwriter when installed.
WRITERS = ("auto", "rustpy-xlsxwriter", "xlsxwriter")
#: What ``read_excel`` reads; ``write_excel`` writes xlsx only.
READ_SUFFIXES = frozenset({".xlsx", ".xlsm", ".xls", ".xlsb", ".ods"})
#: Excel's sheet-name ceiling and the characters it refuses.
_SHEET_MAX = 31
_SHEET_BAD = set('[]:*?/\\')

Frames = Union[pl.DataFrame, Mapping[str, pl.DataFrame]]


def writer_available(name: str) -> bool:
    """Whether *name* (a :data:`WRITERS` entry other than ``auto``) imports."""
    module = {"rustpy-xlsxwriter": "rustpy_xlsxwriter",
              "xlsxwriter": "xlsxwriter"}.get(name)
    return bool(module) and importlib.util.find_spec(module) is not None


def resolve_writer(choice: str) -> str:
    """The writer *choice* means here; raises when it is not installed."""
    if choice in ("", "auto"):
        for name in WRITERS[1:]:
            if writer_available(name):
                return name
        raise RuntimeError(
            "No Excel writer installed: pip install rustpy-xlsxwriter "
            "(or weave[polars]).")
    if choice not in WRITERS:
        raise ValueError(f"Unknown Excel writer {choice!r}; one of {WRITERS}.")
    if not writer_available(choice):
        raise RuntimeError(f"{choice} is not installed: pip install {choice}.")
    return choice


def sheet_name_problem(name: str) -> Optional[str]:
    """Why Excel would refuse *name* as a sheet name, or ``None``."""
    if not name.strip():
        return "a sheet name cannot be empty"
    if len(name) > _SHEET_MAX:
        return f"a sheet name is at most {_SHEET_MAX} characters"
    bad = sorted(set(name) & _SHEET_BAD)
    if bad:
        return f"a sheet name cannot contain {' '.join(bad)}"
    if name.startswith("'") or name.endswith("'"):
        return "a sheet name cannot start or end with an apostrophe"
    return None


def _as_text(series: pl.Series) -> pl.Series:
    """A nested or binary column as text, one JSON (or hex) value per cell."""
    if series.dtype == pl.Binary:
        return series.bin.encode("hex")
    values = [None if v is None else json.dumps(v, default=str, ensure_ascii=False)
              for v in series.to_list()]
    return pl.Series(series.name, values, dtype=pl.String)


def excel_ready(df: pl.DataFrame) -> pl.DataFrame:
    """*df* with the columns Excel has no cell type for turned into text."""
    swaps: List[pl.Series] = []
    for name, dtype in df.schema.items():
        if dtype == pl.Duration:
            swaps.append(df[name].dt.to_string("polars"))
        elif dtype.is_nested() or dtype == pl.Binary or dtype == pl.Object:
            swaps.append(_as_text(df[name]))
    return df.with_columns(swaps) if swaps else df


def _sheets(frames: Frames) -> Dict[str, pl.DataFrame]:
    if isinstance(frames, pl.DataFrame):
        frames = {"Sheet1": frames}
    sheets = dict(frames)
    if not sheets:
        raise ValueError("Nothing to write: no sheets.")
    for name, df in sheets.items():
        problem = sheet_name_problem(name)
        if problem:
            raise ValueError(f"Sheet {name!r}: {problem}.")
        if not isinstance(df, pl.DataFrame):
            raise TypeError(f"Sheet {name!r}: expected a polars DataFrame, "
                            f"got {type(df).__name__}.")
    return sheets


def write_excel(frames: Frames, path: Union[str, Path], *,
                writer: str = "auto", autofit: bool = False) -> str:
    """Write one frame, or ``{sheet name: frame}``, to an xlsx at *path*.

    Returns the writer that wrote it. The file is written next to *path*
    and moved into place, so a failed write leaves an old file whole.
    """
    target = Path(path).expanduser()
    if target.suffix.lower() != ".xlsx":
        raise ValueError(f"{target.name}: Excel files are written as .xlsx.")
    sheets = {name: excel_ready(df) for name, df in _sheets(frames).items()}
    used = resolve_writer(writer)
    target.parent.mkdir(parents=True, exist_ok=True)
    partial = target.with_name(f".{target.stem}.partial.xlsx")
    try:
        if used == "rustpy-xlsxwriter":
            from rustpy_xlsxwriter import FastExcel

            book = FastExcel(str(partial), autofit=autofit)
            for name, df in sheets.items():
                book.sheet(name, df)
            book.save()
        else:
            import xlsxwriter

            with xlsxwriter.Workbook(str(partial)) as wb:
                for name, df in sheets.items():
                    df.write_excel(wb, worksheet=name, autofit=autofit)
        partial.replace(target)
    finally:
        partial.unlink(missing_ok=True)
    return used


def sheet_names(path: Union[str, Path]) -> List[str]:
    """The workbook's sheet names, in order."""
    import fastexcel

    return list(fastexcel.read_excel(str(Path(path).expanduser())).sheet_names)


def read_excel(path: Union[str, Path], sheet: str = "", *,
               has_header: bool = True) -> pl.DataFrame:
    """One sheet of a workbook as a DataFrame; the first when *sheet* is empty."""
    source = Path(path).expanduser()
    if source.suffix.lower() not in READ_SUFFIXES:
        raise ValueError(
            f"{source.name}: expected {', '.join(sorted(READ_SUFFIXES))}.")
    kwargs: Dict[str, Any] = {"has_header": has_header}
    if sheet:
        kwargs["sheet_name"] = sheet
    else:
        kwargs["sheet_id"] = 1
    return pl.read_excel(source, engine="calamine", **kwargs)
