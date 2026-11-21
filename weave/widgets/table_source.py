# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

table_source.py — what a table display reads, a window at a time.
=================================================================

A ``Display(format="table")`` takes either

* rows: a list of rows, or ``{"columns": [...], "rows": [...]}`` (a node
  that builds a small table by hand), or
* the data itself: an array (NumPy, or anything with
  ``__array_interface__`` / ``__array__``, such as the engine's own
  array), bare or as the ``"rows"`` of such a dict, or a Polars
  DataFrame, shown with its own column names.

The data is never turned into rows of text. A view asks a
:class:`TableSource` for its size and headers, then for the cells it is
about to draw (:meth:`TableSource.cell`, :meth:`TableSource.window`), so
showing a table costs the visible cells, not the whole array. An array is
laid out as the NumPy Table View always laid it out: a scalar is one
cell, a 1-D array one column, and an N-D array keeps its first dimension
as rows and flattens the rest into columns.

No Qt here: the Qt view (:mod:`weave.widgets.table_display`), the
headless host and the tests read the same source.
"""
from __future__ import annotations

from typing import Any, List, Sequence, Tuple

__all__ = ["TableSource", "RowsSource", "ArraySource", "FrameSource", "table_source",
           "table_parts", "is_array", "is_frame", "shown", "format_cell", "frame_cell"]


def table_parts(value: Any, columns: Sequence[str]) -> Tuple[List[str], List[List[Any]]]:
    """``(columns, rows)`` of a table value: bare rows under *columns*, or
    a ``{"columns", "rows"}`` dict whose columns win."""
    if isinstance(value, dict):
        cols = [str(c) for c in (value.get("columns") or columns)]
        rows = value.get("rows") or []
    else:
        cols, rows = [str(c) for c in columns], value or []
    rows = [list(r) if isinstance(r, (list, tuple)) else [r] for r in rows]
    return cols, rows


def is_array(value: Any) -> bool:
    """Whether *value* is array data (not a list of rows)."""
    if value is None or isinstance(value, (list, tuple, dict, str, bytes)):
        return False
    return hasattr(value, "__array_interface__") or hasattr(value, "__array__")


def shown(value: Any) -> str:
    """A hand-built row's cell as text: ``str``, booleans as ``true`` /
    ``false``, nothing as an empty cell (what the editable table shows)."""
    if value is None:
        return ""
    if isinstance(value, bool):
        return "true" if value else "false"
    return str(value)


def format_cell(value: Any) -> str:
    """An array element as text, as the NumPy Table View showed it: real
    floats to six significant digits, everything else as ``str``."""
    import numpy as np
    if isinstance(value, (float, np.floating)):
        return f"{value:.6g}"
    return str(value)


class TableSource:
    """A table's size, headers and cells, read on demand."""

    rows: int = 0
    cols: int = 0

    def columns(self) -> List[str]:
        raise NotImplementedError

    def cell(self, row: int, col: int) -> str:
        raise NotImplementedError

    def window(self, row: int, n_rows: int, col: int, n_cols: int) -> List[List[str]]:
        """The cells of rows ``row .. row+n_rows`` and columns ``col ..
        col+n_cols`` (clipped to the table), as text."""
        r1, c1 = min(self.rows, row + n_rows), min(self.cols, col + n_cols)
        return [[self.cell(r, c) for c in range(max(0, col), c1)] for r in range(max(0, row), r1)]


class RowsSource(TableSource):
    """Rows a node built by hand (padded to the widest row)."""

    def __init__(self, cols: List[str], rows: List[List[Any]]) -> None:
        self._rows = rows
        self.rows = len(rows)
        self.cols = max([len(cols)] + [len(r) for r in rows])
        self._columns = cols + [""] * (self.cols - len(cols))

    def columns(self) -> List[str]:
        return list(self._columns)

    def cell(self, row: int, col: int) -> str:
        r = self._rows[row]
        return shown(r[col]) if col < len(r) else ""


class ArraySource(TableSource):
    """An array, laid out as rows and columns without copying it."""

    def __init__(self, data: Any, declared: Sequence[str] = ()) -> None:
        import numpy as np
        arr = data if isinstance(data, np.ndarray) else np.asarray(data)
        self.array = arr
        if arr.ndim == 0:
            self.rows, self.cols = 1, 1
        elif arr.ndim == 1:
            self.rows, self.cols = arr.shape[0], 1
        else:
            self.rows = arr.shape[0]
            self.cols = int(np.prod(arr.shape[1:], dtype=np.int64))
        self._declared = [str(c) for c in declared]

    @property
    def shape(self) -> Tuple[int, ...]:
        return tuple(self.array.shape)

    @property
    def dtype(self) -> Any:
        return self.array.dtype

    def columns(self) -> List[str]:
        return [self.column(c) for c in range(self.cols)]

    def column(self, col: int) -> str:
        """One header: the declared name, else the column's index."""
        d = self._declared
        return d[col] if col < len(d) else str(col)

    def _item(self, row: int, col: int) -> Any:
        import numpy as np
        a = self.array
        if a.ndim == 0:
            return a[()]
        if a.ndim == 1:
            return a[row]
        if a.ndim == 2:
            return a[row, col]
        return a[(row,) + tuple(int(i) for i in np.unravel_index(col, a.shape[1:]))]

    def cell(self, row: int, col: int) -> str:
        return format_cell(self._item(row, col))

    def window(self, row: int, n_rows: int, col: int, n_cols: int) -> List[List[str]]:
        a = self.array
        r0, c0 = max(0, row), max(0, col)
        r1, c1 = min(self.rows, row + n_rows), min(self.cols, col + n_cols)
        if r1 <= r0 or c1 <= c0:
            return []
        if a.ndim == 0:
            block = a.reshape(1, 1)
        elif a.ndim == 1:
            block = a[r0:r1].reshape(-1, 1)
        else:
            # Only the rows asked for are flattened (a copy of at most those
            # rows when the array is not contiguous), then cut to columns.
            block = a[r0:r1].reshape(r1 - r0, -1)[:, c0:c1]
            return [[format_cell(v) for v in r] for r in block]
        return [[format_cell(v) for v in r] for r in block[:, c0:c1]]


def is_frame(value: Any) -> bool:
    """Whether *value* is a Polars DataFrame (checked without importing
    polars). A frame also has ``__array__``, so this is asked first."""
    return (type(value).__module__.split(".")[0] == "polars"
            and all(hasattr(value, a) for a in ("height", "width", "columns", "slice")))


def frame_cell(value: Any) -> str:
    """A frame's cell as text, as the Polars Table showed it: ``str``,
    nothing as ``null``."""
    return "null" if value is None else str(value)


class FrameSource(TableSource):
    """A Polars DataFrame: its own columns and names, read a window at a
    time (``slice`` + ``select``), never converted whole."""

    def __init__(self, frame: Any) -> None:
        self.frame = frame
        self.rows, self.cols = int(frame.height), int(frame.width)

    def columns(self) -> List[str]:
        return [str(c) for c in self.frame.columns]

    def cell(self, row: int, col: int) -> str:
        return frame_cell(self.frame.item(row, col))

    def window(self, row: int, n_rows: int, col: int, n_cols: int) -> List[List[str]]:
        r0, c0 = max(0, row), max(0, col)
        r1, c1 = min(self.rows, row + n_rows), min(self.cols, col + n_cols)
        if r1 <= r0 or c1 <= c0:
            return []
        block = self.frame.slice(r0, r1 - r0).select(self.frame.columns[c0:c1])
        return [[frame_cell(v) for v in r] for r in block.rows()]


def table_source(value: Any, columns: Sequence[str] = ()) -> TableSource:
    """The source a table display reads for *value* (see the module)."""
    if is_frame(value):
        return FrameSource(value)
    if is_array(value):
        return ArraySource(value, columns)
    if isinstance(value, dict) and is_array(value.get("rows")):
        return ArraySource(value["rows"], value.get("columns") or columns)
    cols, rows = table_parts(value, columns)
    return RowsSource(cols, rows)
