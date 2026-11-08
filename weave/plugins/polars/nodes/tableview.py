# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Polars table view node
----------------------
Basic spreadsheet-style view node for Polars DataFrames — built on
the same structure as the numpy plugin's ``NumpyTableViewNode``. Uses
the engine's own ``DataFrame`` port type (type id 81, polars-backed),
which is registered in ``weave.node.port_registry`` behind an optional
import, exactly as numpy's ``NdArray`` is.

**The wire does the converting.** ``_gather_inputs`` applies the cast
table before ``compute`` runs, so a ``Dict``, ``List``, ``JSON`` or
``NdArray`` upstream arrives here already a ``DataFrame`` and a
payload polars refuses becomes a ``PortCastError`` naming the wire --
``Dict -> DataFrame: ShapeError: height of column 'b' (1) does not
match ...`` -- rather than an empty table that says nothing about why.
This node therefore converts nothing itself; see
``docs/PORT_CASTING_AUDIT.md``.

``PolarsTableWidget`` still normalizes what it is handed, which is
what covers the two cases the cast cannot: a session running with
``WEAVE_PORT_CASTS=0``, and direct callers of the widget outside any
node.

Adheres to Weave Framework Custom Node V2 Rules and V6 Contracts
(evaluates off the UI thread; the result is pumped to the widget on
the main thread through ``push_display``).
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtWidgets import QFormLayout

from weave.node.base import VerticalSizePolicy
from weave.node.threaded import ThreadedNode
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import TRANSIENT

from ..widgets.polars_table import PolarsTableWidget

#: The engine's registered polars port type (case-insensitive).
DATAFRAME_PORT: str = "dataframe"


@register_node
class PolarsTableViewNode(ThreadedNode):
    """
    Renders an incoming DataFrame into a scrollable 2D spreadsheet.
    Evaluates completely off the UI thread per V2 strict UI isolation
    guidelines.
    """

    node_class:        ClassVar[str]           = "Polars"
    node_subclass:     ClassVar[str]           = "Display"
    node_name:         ClassVar[Optional[str]] = "Polars Table"
    node_description:  ClassVar[Optional[str]] = (
        "Basic spreadsheet-style view of a Polars DataFrame — lazy "
        "cells, no upfront materialization. A Dict, List, JSON or "
        "NdArray upstream is converted by the wire."
    )
    node_tags:         ClassVar[Optional[List[str]]] = [
        "display", "table", "view", "polars", "dataframe", "data",
        "grid",
    ]
    # No node_icon_path: "table" resolves against the base class's
    # resources/node_icons, which is where table.svg actually lives.
    node_icon:         ClassVar[Optional[str]] = "table"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = \
        VerticalSizePolicy.GROW_ONLY

    def __init__(self, title: str = "Polars Table", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Ports
        self.add_input("table", datatype=DATAFRAME_PORT)

        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Create Custom Widget & Mount it in the Form
        self._table_widget = PolarsTableWidget()
        form.addRow(self._table_widget)

        # Register the widget strictly as a DISPLAY mechanism — the
        # binding name matches the compute result key (numpy node's
        # structure).
        self._widget_core.register_widget(
            "table_data", self._table_widget,
            role=PortRole.DISPLAY,
            datatype=DATAFRAME_PORT,
            default=None,
            add_to_layout=False,
            policy=TRANSIENT,
        )

        # 4. Mount Node Logic
        self.set_content_widget(self._widget_core)

        # 5. Patch render proxy
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        if hasattr(self._widget_core, "refresh_widget_palettes"):
            self._widget_core.refresh_widget_palettes()
        self.on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """
        Background threaded pass-through (R9.3 applies: DO NOT touch
        QTableView here).

        Deliberately empty of conversion. This used to build the frame
        itself and answer a payload polars refused with ``None``, i.e.
        an empty table -- but the cast runs at the gather site, ahead
        of ``compute``, so that branch could not be reached from a
        wire and the two disagreed about what a bad frame means. The
        cast's answer is the better one: it names the wire and the
        reason instead of showing nothing.

        What still arrives unconverted is a session with
        ``WEAVE_PORT_CASTS=0``, and ``PolarsTableWidget`` normalizes
        that on the way in.
        """
        if self.is_compute_cancelled():
            return {"table_data": None}
        return {"table_data": inputs.get("table")}

    def on_evaluate_finished(self) -> None:
        """
        Main thread sync (R9.6 applies). Data processed by the
        background thread is safely pumped to the widget here.
        """
        super().on_evaluate_finished()

        # Read the evaluated data from the node cache
        data = self._get_cached_value("table_data")

        # Safely push the frame to the widget entirely on the main UI
        # thread. V6 Fix: Use push_display for DISPLAY roles to bypass
        # the evaluation fence.
        #
        # Unconditionally, including None: the widget reads that as
        # "clear". Skipping the push would leave the last frame on
        # screen after the input was disconnected or the upstream went
        # empty -- a stale table is worse than no table, because it
        # still looks like an answer.
        self._widget_core.push_display("table_data", data)

    def cleanup(self) -> None:
        """Teardown hooks per V2 §15."""
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()
