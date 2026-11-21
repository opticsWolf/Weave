# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Polars table view node
----------------------
Basic spreadsheet-style view of a Polars DataFrame, the NumPy Table
View's counterpart. Declarative node (``docs/DECLARATIVE_NODES.md``): no
Qt imports. The frame itself is the ``Display(format="table")`` value; a
view reads only the cells it draws (:class:`weave.widgets.table_source.
FrameSource`), with the frame's own column names, so a large frame is
never materialized.

**The wire does the converting.** The cast table runs at the gather
site, ahead of ``compute``, so a ``Dict``, ``List``, ``JSON`` or
``NdArray`` upstream arrives here already a ``DataFrame``, and a payload
polars refuses becomes a ``PortCastError`` naming the wire -- ``Dict ->
DataFrame: ShapeError: height of column 'b' (1) does not match ...`` --
rather than an empty table that says nothing about why (see
``docs/PORT_CASTING_AUDIT.md``). Only a session running with
``WEAVE_PORT_CASTS=0`` hands this node something else; :func:`as_frame`
covers it, as the hand-written widget did.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

from weave.engine.enums import VerticalSizePolicy
from weave.logger import get_logger
from weave.registry import register_node
from weave.spec import ComputeContext, Display, Execution, Input, NodeDef

log = get_logger("PolarsTable")

#: The engine's registered polars port type (case-insensitive).
DATAFRAME_PORT: str = "dataframe"


def as_frame(value: Any) -> Any:
    """Anything shaped like a table → a DataFrame; junk → ``None``.

    A ``pl.DataFrame`` is kept as it is; 1-D/2-D arrays and row sequences
    convert natively. A bare string or bytes is refused: polars would read
    it as a column of characters, which is never a table.
    """
    if value is None or isinstance(value, (str, bytes)):
        return None
    import polars as pl
    if isinstance(value, pl.DataFrame):
        return value
    try:
        return pl.DataFrame(value)
    except Exception as exc:  # noqa: BLE001 -- junk clears, never wedges
        log.warning(f"polars table value refused: {exc}")
        return None


def shape_text(frame: Any) -> str:
    """The footer the Polars Table always showed under its frame."""
    return "empty" if frame is None else f"{frame.height} rows × {frame.width} cols"


@register_node
class PolarsTableViewNode(NodeDef):
    """Renders an incoming DataFrame as a scrollable 2-D table."""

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
    # "table" resolves against the base resources/node_icons.
    node_icon:         ClassVar[Optional[str]] = "table"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    execution = Execution.THREADED
    inputs = (Input("table", DATAFRAME_PORT),)
    controls = (
        Display("table_data", format="table", default=()),
        # The hand-written view's footer: the frame's size, or "empty".
        Display("shape", default="empty"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        if ctx.is_cancelled():
            return {}
        # Shown even when it is nothing: a frame left on screen after its
        # input went away still reads as an answer.
        frame = as_frame(inputs.get("table"))
        ctx.display("table_data", frame)
        ctx.display("shape", shape_text(frame))
        return {}
