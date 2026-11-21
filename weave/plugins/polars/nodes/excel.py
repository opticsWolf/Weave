# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Polars Excel nodes
------------------
* **Excel Reader** reads one sheet of a workbook into a ``DataFrame``
  (fastexcel / calamine) whenever the file or the sheet changes, and
  lists the workbook's sheets.
* **Excel Writer** saves a ``DataFrame`` as an xlsx on Save -- never on
  its own, since a graph re-evaluating should not rewrite a file under
  someone who has it open. rustpy-xlsxwriter writes it unless another
  writer is chosen; see ``functions/excel_io.py``.

Declarative nodes (``docs/DECLARATIVE_NODES.md``): this module imports
no Qt. Both evaluate off the UI thread. Each file field keeps the last
twelve paths it was given (``Path(history=12)``), saved with the node.
A failed run shows ``Failed: <why>`` in Info and still fails the node.
"""

from __future__ import annotations

from pathlib import Path as FsPath
from typing import Any, ClassVar, Dict, List, Optional

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (Action, Bool, Choice, ComputeContext, Display,
                        Execution, Input, NodeDef, NodeUI, Output, Path, Text)

from ..functions import excel_io

#: The engine's registered polars port type (case-insensitive).
DATAFRAME_PORT: str = "dataframe"

#: How many recent paths each file field remembers.
PATH_HISTORY: int = 12

_READ_FILTERS = ("Workbooks (*.xlsx *.xlsm *.xls *.xlsb *.ods)", "All Files (*)")
_WRITE_FILTERS = ("Excel Workbook (*.xlsx)",)


def _text(inputs: Dict[str, Any], key: str) -> str:
    value = inputs.get(key)
    return "" if value is None else str(value).strip()


def _status(**kwargs: Any) -> Display:
    return Display("status", "Info", **kwargs)


@register_node
class PolarsExcelReaderNode(NodeDef):
    """One sheet of a workbook as a DataFrame."""

    node_class: ClassVar[str] = "Polars"
    node_subclass: ClassVar[str] = "IO"
    node_name: ClassVar[Optional[str]] = "Excel Reader"
    node_description: ClassVar[Optional[str]] = (
        "Reads one sheet of an xlsx, xlsm, xls, xlsb or ods workbook into a "
        "DataFrame (fastexcel), and lists the workbook's sheets.")
    node_tags: ClassVar[Optional[List[str]]] = [
        "polars", "dataframe", "excel", "xlsx", "ods", "read", "import", "io",
    ]
    node_icon: ClassVar[Optional[str]] = "file-import"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT
    node_state_api = 1
    node_version = 1

    execution = Execution.THREADED
    inputs = (Input("path", "filepath"), Input("sheet", "string"))
    outputs = (Output("table", DATAFRAME_PORT), Output("sheets", "list"))
    controls = (
        Path("path", "File", mode="file", filters=_READ_FILTERS,
             history=PATH_HISTORY, description="The workbook to read."),
        Text("sheet", "Sheet", placeholder="first sheet", debounce_ms=600,
             description="The sheet to read, by name. Empty: the first sheet. "
                         "The workbook's sheets are on the sheets output and in Info."),
        Bool("has_header", default=True, text="First row is the header"),
        _status(default="Pick a workbook."),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        if ctx.is_cancelled():
            return {}
        try:
            return self._read(inputs, ctx)
        except Exception as exc:
            ctx.display("status", f"Failed: {exc}")
            raise

    def _read(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        source = _text(inputs, "path")
        if not source:
            ctx.display("status", "Pick a workbook.")
            return {"table": None, "sheets": None}
        path = FsPath(source).expanduser()
        if not path.is_file():
            raise RuntimeError(f"No file at {source}.")
        sheets = excel_io.sheet_names(path)
        sheet = _text(inputs, "sheet")
        if sheet and sheet not in sheets:
            raise RuntimeError(
                f"{path.name} has no sheet {sheet!r}; it has "
                f"{', '.join(sheets) or 'none'}.")
        has_header = inputs.get("has_header")
        df = excel_io.read_excel(
            path, sheet, has_header=True if has_header is None else bool(has_header))
        shown = sheet or (sheets[0] if sheets else "")
        ctx.display("status", (
            f"{path.name} [{shown}]: {df.height:,} rows x {df.width} columns. "
            f"Sheets: {', '.join(sheets)}."))
        return {"table": df, "sheets": sheets}


@register_node
class PolarsExcelWriterNode(NodeDef):
    """A DataFrame saved as an xlsx, on Save."""

    node_class: ClassVar[str] = "Polars"
    node_subclass: ClassVar[str] = "IO"
    node_name: ClassVar[Optional[str]] = "Excel Writer"
    node_description: ClassVar[Optional[str]] = (
        "Saves a DataFrame as an xlsx workbook on Save -- rustpy-xlsxwriter "
        "(Rust) by default, polars' xlsxwriter path as the fallback.")
    node_tags: ClassVar[Optional[List[str]]] = [
        "polars", "dataframe", "excel", "xlsx", "write", "save", "export", "io",
    ]
    node_icon: ClassVar[Optional[str]] = "file-export"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT
    node_state_api = 1
    node_version = 1

    execution = Execution.THREADED_MANUAL
    inputs = (Input("table", DATAFRAME_PORT), Input("target", "filepath"),
              Input("sheet", "string"))
    outputs = (Output("path", "filepath"),)
    controls = (
        Path("target", "File", mode="save_file", filters=_WRITE_FILTERS,
             history=PATH_HISTORY, description="Where the workbook is saved (.xlsx)."),
        Text("sheet", "Sheet", default="Sheet1", debounce_ms=600,
             description="The sheet's name (31 characters, no []:*?/\\)."),
        Choice("writer", "Writer", options=tuple(excel_io.WRITERS), default="auto",
               description="auto: rustpy-xlsxwriter (Rust, about ten times faster) "
                           "when installed, else xlsxwriter through polars' write_excel."),
        Bool("autofit", text="Fit column widths",
             description="Size columns to their contents; slower on big frames."),
        Action("btn_save", "Save", on_click="save"),
        _status(default="Wire a DataFrame, pick a file, press Save."),
    )

    def save(self, ui: NodeUI) -> None:
        ui.execute()

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        if ctx.is_cancelled():
            return {}
        try:
            return self._write(inputs, ctx)
        except Exception as exc:
            ctx.display("status", f"Failed: {exc}")
            raise

    def _write(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        import polars as pl

        df = inputs.get("table")
        if df is None:
            raise RuntimeError("Nothing to save: wire a DataFrame into table.")
        if not isinstance(df, pl.DataFrame):
            raise RuntimeError(f"table is a {type(df).__name__}, not a DataFrame.")
        target = _text(inputs, "target")
        if not target:
            raise RuntimeError("Pick where to save the workbook.")
        path = FsPath(target).expanduser()
        if not path.suffix:
            path = path.with_suffix(".xlsx")
        sheet = _text(inputs, "sheet") or "Sheet1"
        used = excel_io.write_excel(
            {sheet: df}, path, writer=_text(inputs, "writer") or "auto",
            autofit=bool(inputs.get("autofit")))
        ctx.display("status", (
            f"Saved {df.height:,} rows x {df.width} columns to {path.name} "
            f"[{sheet}] with {used}."))
        return {"path": str(path)}
