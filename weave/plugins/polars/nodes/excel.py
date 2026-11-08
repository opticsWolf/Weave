# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Polars Excel nodes
------------------
* **Excel Reader** reads one sheet of a workbook into a ``DataFrame``
  (fastexcel / calamine) whenever the file or the sheet changes, and
  lists the workbook's sheets.
* **Excel Writer** saves a ``DataFrame`` as an xlsx on Save -- never on
  its own, since a graph re-evaluating should not rewrite a file under
  someone who has it open. rustpy-xlsxwriter writes it unless another
  writer is chosen; see ``functions/excel_io.py``.

Both evaluate off the UI thread; results reach the widgets through
``push_display`` on the main thread.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtWidgets import (
    QCheckBox, QComboBox, QFormLayout, QHBoxLayout, QLabel, QLineEdit,
)

from weave.node.base import VerticalSizePolicy
from weave.node.threaded import ThreadedManualNode, ThreadedNode
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import debounced
from weave.widgets.path_history_picker import PathHistoryPicker
from weave.widgets.sync_button import SyncButton

from ..functions import excel_io

#: The engine's registered polars port type (case-insensitive).
DATAFRAME_PORT: str = "dataframe"

_READ_FILTERS = ["Workbooks (*.xlsx *.xlsm *.xls *.xlsb *.ods)", "All Files (*)"]
_WRITE_FILTERS = ["Excel Workbook (*.xlsx)"]


def _form() -> QFormLayout:
    form = QFormLayout()
    form.setContentsMargins(5, 5, 5, 5)
    form.setSpacing(4)
    return form


def _text(inputs: Dict[str, Any], key: str) -> str:
    value = inputs.get(key)
    return "" if value is None else str(value).strip()


class _ExcelNode:
    """Status label, picker history and teardown shared by both nodes."""

    _widget_core: WidgetCore
    _picker: PathHistoryPicker
    _sync_status: str

    def _status_row(self, form: QFormLayout, hint: str) -> None:
        self._label_status = QLabel(hint)
        self._label_status.setWordWrap(True)
        form.addRow("Info:", self._label_status)
        self._widget_core.register_widget(
            "status", self._label_status, role=PortRole.DISPLAY,
            datatype="str", add_to_layout=False)
        self.compute_error.connect(  # type: ignore[attr-defined]
            lambda msg: self._push_status(f"Failed: {msg}"))

    def _push_status(self, text: str) -> None:
        try:
            self._widget_core.push_display("status", text)
        except RuntimeError:
            pass

    def get_state(self) -> Dict[str, Any]:
        state = super().get_state()  # type: ignore[misc]
        state["path_history"] = self._picker.history()
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        with self._widget_core.suppress_signals():
            super().restore_state(state)  # type: ignore[misc]
        self._picker.set_history([str(p) for p in state.get("path_history") or ()])

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()  # type: ignore[misc]
        if self._sync_status:
            self._push_status(self._sync_status)

    def cleanup(self) -> None:
        self.cancel_compute()  # type: ignore[attr-defined]
        super().cleanup()  # type: ignore[misc]


@register_node
class PolarsExcelReaderNode(_ExcelNode, ThreadedNode):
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

    def __init__(self, title: str = "Excel Reader", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)
        self._sync_status = ""
        self.add_output("table", datatype=DATAFRAME_PORT)
        self.add_output("sheets", datatype="list")

        form = _form()
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self._picker = PathHistoryPicker(mode="file", filters=_READ_FILTERS)
        self._picker.setToolTip("The workbook to read.")
        form.addRow("File:", self._picker)
        self._widget_core.register_widget(
            "path", self._picker, role=PortRole.INPUT,
            datatype="filepath", default="", add_to_layout=False)
        self.add_input("path", datatype="filepath")

        self._sheet = QLineEdit("")
        self._sheet.setPlaceholderText("first sheet")
        self._sheet.setToolTip(
            "The sheet to read, by name. Empty: the first sheet. The "
            "workbook's sheets are on the sheets output and in Info.")
        form.addRow("Sheet:", self._sheet)
        self._widget_core.register_widget(
            "sheet", self._sheet, role=PortRole.INPUT,
            datatype="string", default="", policy=debounced(600),
            add_to_layout=False)
        self.add_input("sheet", datatype="string")

        self._header = QCheckBox("First row is the header")
        self._header.setChecked(True)
        form.addRow("", self._header)
        self._widget_core.register_widget(
            "has_header", self._header, role=PortRole.INTERNAL,
            datatype="bool", default=True, add_to_layout=False)

        self._status_row(form, "Pick a workbook.")
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, "patch_proxy"):
            self._widget_core.patch_proxy()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        source = _text(inputs, "path")
        if not source:
            self._sync_status = "Pick a workbook."
            return {"table": None, "sheets": None}
        path = Path(source).expanduser()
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
        self._sync_status = (
            f"{path.name} [{shown}]: {df.height:,} rows x {df.width} columns. "
            f"Sheets: {', '.join(sheets)}.")
        return {"table": df, "sheets": sheets}


@register_node
class PolarsExcelWriterNode(_ExcelNode, ThreadedManualNode):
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

    def __init__(self, title: str = "Excel Writer", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)
        self._sync_status = ""
        self.add_input("table", datatype=DATAFRAME_PORT)
        self.add_output("path", datatype="filepath")

        form = _form()
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self._picker = PathHistoryPicker(mode="save_file", filters=_WRITE_FILTERS)
        self._picker.setToolTip("Where the workbook is saved (.xlsx).")
        form.addRow("File:", self._picker)
        self._widget_core.register_widget(
            "target", self._picker, role=PortRole.INPUT,
            datatype="filepath", default="", add_to_layout=False)
        self.add_input("target", datatype="filepath")

        self._sheet = QLineEdit("Sheet1")
        self._sheet.setToolTip("The sheet's name (31 characters, no []:*?/\\).")
        form.addRow("Sheet:", self._sheet)
        self._widget_core.register_widget(
            "sheet", self._sheet, role=PortRole.INPUT,
            datatype="string", default="Sheet1", policy=debounced(600),
            add_to_layout=False)
        self.add_input("sheet", datatype="string")

        self._writer = QComboBox()
        self._writer.addItems(list(excel_io.WRITERS))
        self._writer.setToolTip(
            "auto: rustpy-xlsxwriter (Rust, about ten times faster) when "
            "installed, else xlsxwriter through polars' write_excel.")
        form.addRow("Writer:", self._writer)
        self._widget_core.register_widget(
            "writer", self._writer, role=PortRole.INTERNAL,
            datatype="string", default="auto", add_to_layout=False)

        self._autofit = QCheckBox("Fit column widths")
        self._autofit.setToolTip("Size columns to their contents; slower on big frames.")
        form.addRow("", self._autofit)
        self._widget_core.register_widget(
            "autofit", self._autofit, role=PortRole.INTERNAL,
            datatype="bool", default=False, add_to_layout=False)

        row = QHBoxLayout()
        self._btn_save = SyncButton(initial_text="Save", initial_icon="device-floppy")
        self._btn_save.clicked.connect(self.execute)
        row.addWidget(self._btn_save)
        row.addStretch(1)
        form.addRow("", row)
        self._widget_core.register_widget(
            "btn_save", self._btn_save, role=PortRole.INTERNAL, add_to_layout=False)

        self._status_row(form, "Wire a DataFrame, pick a file, press Save.")
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, "patch_proxy"):
            self._widget_core.patch_proxy()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        import polars as pl

        df = inputs.get("table")
        if df is None:
            raise RuntimeError("Nothing to save: wire a DataFrame into table.")
        if not isinstance(df, pl.DataFrame):
            raise RuntimeError(f"table is a {type(df).__name__}, not a DataFrame.")
        target = _text(inputs, "target")
        if not target:
            raise RuntimeError("Pick where to save the workbook.")
        path = Path(target).expanduser()
        if not path.suffix:
            path = path.with_suffix(".xlsx")
        sheet = _text(inputs, "sheet") or "Sheet1"
        used = excel_io.write_excel(
            {sheet: df}, path, writer=_text(inputs, "writer") or "auto",
            autofit=bool(inputs.get("autofit")))
        self._sync_status = (
            f"Saved {df.height:,} rows x {df.width} columns to {path.name} "
            f"[{sheet}] with {used}.")
        return {"path": str(path)}
