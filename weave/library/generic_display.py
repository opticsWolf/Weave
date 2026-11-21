# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

generic_display.py
------------------
A display sink that shows any value as type-aware text.

Declarative node (``docs/DECLARATIVE_NODES.md``): no Qt imports.  The
text is a read-only listing; streamed previews show as they arrive.
"""

from __future__ import annotations

import math
from typing import Any, ClassVar, Dict, List, Optional

from weave.engine.enums import VerticalSizePolicy
from weave.logger import get_logger
from weave.registry import register_node
from weave.spec import ComputeContext, Display, Execution, Input, NodeDef, NodeUI

log = get_logger("DisplayNode")

_WAITING = "Waiting for data…"


# ══════════════════════════════════════════════════════════════════════════════
# ValueConverter  —  standalone, import-safe type renderer
# (Pure Python, worker-thread safe — no Qt access.)
# ══════════════════════════════════════════════════════════════════════════════

class ValueConverter:
    """Converts arbitrary Python values into a human-readable string."""

    MAX_STR_LEN: int       = 4_096
    MAX_BYTES_PREVIEW: int = 64
    MAX_REPR_LEN: int      = 512
    SIG_FIGS: int          = 6
    DIVIDER: str           = "─" * 17

    @classmethod
    def convert(cls, value: Any) -> str:
        try:
            return cls._dispatch(value, depth=0)
        except Exception as exc:
            return f"<converter error: {exc}>"

    @classmethod
    def _dispatch(cls, value: Any, depth: int) -> str:
        if value is None: return "None"
        if isinstance(value, bool): return "True" if value else "False"
        if isinstance(value, int): return f"{value:,}"
        if isinstance(value, float): return cls._fmt_float(value)
        if isinstance(value, complex): return cls._fmt_complex(value.real, value.imag)
        if isinstance(value, str):
            if len(value) > cls.MAX_STR_LEN:
                return value[:cls.MAX_STR_LEN] + f"\n… ({len(value):,} chars total)"
            return value
        if isinstance(value, (bytes, bytearray)): return cls._fmt_bytes(value)

        np = cls._np()
        if np is not None and isinstance(value, np.ndarray): return cls._fmt_ndarray(value, np)
        if isinstance(value, (list, tuple)): return cls._fmt_sequence(value, depth)
        if isinstance(value, (set, frozenset)): return cls._fmt_set(value, depth)
        if isinstance(value, dict): return cls._fmt_dict(value, depth)

        return cls._fmt_generic(value)

    @classmethod
    def _fmt_float(cls, v: float) -> str:
        if math.isnan(v): return "nan"
        if math.isinf(v): return "inf" if v > 0 else "-inf"
        if v == 0.0: return "0.0"
        magnitude = abs(v)
        if 1e-4 <= magnitude < 1e7:
            digits = max(0, cls.SIG_FIGS - 1 - int(math.floor(math.log10(magnitude))))
            return f"{v:.{digits}f}"
        return f"{v:.{cls.SIG_FIGS - 1}e}"

    @classmethod
    def _fmt_complex(cls, re: float, im: float) -> str:
        re_s = cls._fmt_float(re); im_s = cls._fmt_float(abs(im))
        sign = "+" if im >= 0 or math.isnan(im) else "-"
        if re == 0.0 and not math.isnan(re): return f"{'-' if im < 0 else ''}{im_s}j"
        if im == 0.0: return f"({re_s}+0.0j)"
        return f"({re_s}{sign}{im_s}j)"

    @classmethod
    def _fmt_bytes(cls, v: bytes | bytearray) -> str:
        n = len(v); preview = v[:cls.MAX_BYTES_PREVIEW]
        hex_str = " ".join(f"{b:02x}" for b in preview)
        suffix = " …" if n > cls.MAX_BYTES_PREVIEW else ""
        return f"{type(v).__name__}  ({n:,} B)\n{cls.DIVIDER}\n  {hex_str}{suffix}"

    @classmethod
    def _fmt_sequence(cls, v: list | tuple, depth: int) -> str:
        type_name = type(v).__name__; n = len(v)
        if n == 0: return f"{type_name}  [empty]"
        elem_type = cls._common_type_label(v)
        header = f"{type_name}  [{n:,} item{'s' if n != 1 else ''}, {elem_type}]"
        if depth > 1: return header
        lines = [header, cls.DIVIDER]
        for i, item in enumerate(v):
            rendered = cls._dispatch(item, depth + 1)
            sub = rendered.replace("\n", "\n    ") if "\n" in rendered else rendered
            lines.append(f"  [{i}]\n    {sub}" if "\n" in rendered else f"  [{i}]  {rendered}")
        return "\n".join(lines)

    @classmethod
    def _fmt_set(cls, v: set | frozenset, depth: int) -> str:
        type_name = type(v).__name__; n = len(v); items = list(v)
        if n == 0: return f"{type_name}  {{empty}}"
        elem_type = cls._common_type_label(items)
        header = f"{type_name}  {{{n:,} item{'s' if n != 1 else ''}, {elem_type}}}"
        if depth > 1: return header
        lines = [header, cls.DIVIDER]
        for item in items:
            rendered = cls._dispatch(item, depth + 1)
            sub = rendered.replace("\n", "\n    ") if "\n" in rendered else rendered
            lines.append(f"  \n    {sub}" if "\n" in rendered else f"  {rendered}")
        return "\n".join(lines)

    @classmethod
    def _fmt_dict(cls, v: dict, depth: int) -> str:
        n = len(v)
        if n == 0: return "dict  {empty}"
        header = f"dict  {{{n:,} key{'s' if n != 1 else ''}}}"
        if depth > 1: return header
        lines = [header, cls.DIVIDER]
        for k, val in v.items():
            key_str = repr(k); val_str = cls._dispatch(val, depth + 1)
            sub = val_str.replace("\n", "\n      ") if "\n" in val_str else val_str
            lines.append(
                f"  {key_str}  →\n      {sub}"
                if "\n" in val_str
                else f"  {key_str}  →  {val_str}"
            )
        return "\n".join(lines)

    @classmethod
    def _fmt_scalar(cls, x: Any) -> str:
        try:
            import numpy as np
            if np.issubdtype(type(x), np.complexfloating):
                return cls._fmt_complex(float(x.real), float(x.imag))
            if np.issubdtype(type(x), np.floating): return cls._fmt_float(float(x))
            if np.issubdtype(type(x), np.integer):  return f"{int(x):,}"
            if np.issubdtype(type(x), np.bool_):    return "True" if x else "False"
        except Exception:
            pass
        return str(x)

    @classmethod
    def _fmt_ndarray(cls, v: Any, np: Any) -> str:
        ndim = v.ndim; shape = v.shape; shape_str = "×".join(str(d) for d in shape)
        is_complex = np.issubdtype(v.dtype, np.complexfloating)
        lines = [f"ndarray  shape=({shape_str})  dtype={v.dtype}", cls.DIVIDER]
        if v.size == 0:
            lines.append("  [empty]")
            return "\n".join(lines)
        if not is_complex:
            try:
                lines.append(f"  min={cls._fmt_scalar(np.nanmin(v))}  max={cls._fmt_scalar(np.nanmax(v))}")
            except (TypeError, ValueError):
                pass
        if ndim <= 1:
            lines.append(f"  [{' '.join(cls._fmt_scalar(x) for x in v.flat)}]")
        elif ndim == 2:
            rows, cols = shape
            cells = [[cls._fmt_scalar(v[r, c]) for c in range(cols)] for r in range(rows)]
            col_widths = [max(len(cells[r][c]) for r in range(rows)) for c in range(cols)]
            row_label_w = len(str(rows - 1))
            for r, row_cells in enumerate(cells):
                padded = "  ".join(cell.rjust(col_widths[c]) for c, cell in enumerate(row_cells))
                lines.append(f"  row {r:{row_label_w}d}:  [{padded}]")
        else:
            import itertools
            ranges = [range(d) for d in shape]
            for idx in itertools.product(*ranges):
                lines.append(f"  [{', '.join(str(i) for i in idx)}]  {cls._fmt_scalar(v[idx])}")
        return "\n".join(lines)

    @classmethod
    def _fmt_generic(cls, v: Any) -> str:
        qname = type(v).__qualname__
        s = str(v)
        r = repr(v)
        display_val = s if s and s != r else r
        if len(display_val) > cls.MAX_REPR_LEN:
            display_val = display_val[:cls.MAX_REPR_LEN] + " …"
        return f"{qname}\n{cls.DIVIDER}\n  {display_val}"

    @staticmethod
    def _common_type_label(items: list) -> str:
        if not items: return "empty"
        types = {type(x).__name__ for x in items}
        return next(iter(types)) if len(types) == 1 else "mixed"

    @staticmethod
    def _np() -> Any:
        import sys
        return sys.modules.get("numpy")


# ══════════════════════════════════════════════════════════════════════════════
# GenericDisplayNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class GenericDisplayNode(NodeDef):
    """Display sink: renders any incoming value as read-only text."""

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Display"
    node_name:            ClassVar[Optional[str]]       = "Generic Display"
    node_description:     ClassVar[Optional[str]]       = (
        "Displays any value with type-aware formatting; conversion runs off-thread"
    )
    node_tags:            ClassVar[List[str]]           = [
        "display", "output", "observer", "any", "smart", "threaded",
    ]
    node_icon:            ClassVar[Optional[str]]       = "device-desktop-analytics"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    #: Put a ``[type]  size`` line above the text (a subclass may set it).
    show_type_header: ClassVar[bool] = False

    execution = Execution.THREADED
    inputs = (Input("data", "any"),)
    controls = (
        # A listing, not a label: monospace (arrays line up in columns),
        # selectable and scrolling.  "text" has no highlighting.
        Display("display", None, default=_WAITING, format="code", language="text"),
    )

    # ── Helpers (pure Python, worker-thread safe) ─────────────────────

    @staticmethod
    def _fmt_bytes(n: int) -> str:
        for unit in ("B", "KB", "MB", "GB"):
            if n < 1024:
                return f"{n:.0f} {unit}" if unit == "B" else f"{n:.1f} {unit}"
            n //= 1024
        return f"{n:.1f} TB"

    @staticmethod
    def _size_hint(value: Any) -> str:
        import sys
        try:
            np = sys.modules.get("numpy")
            if np is not None and isinstance(value, np.ndarray):
                return GenericDisplayNode._fmt_bytes(value.nbytes)
            if isinstance(value, (list, tuple, set, frozenset, dict)):
                return f"{len(value):,} item{'s' if len(value) != 1 else ''}"
            if isinstance(value, (bytes, bytearray)):
                return GenericDisplayNode._fmt_bytes(len(value))
            if isinstance(value, str):
                return f"{len(value):,} char{'s' if len(value) != 1 else ''}"
            return GenericDisplayNode._fmt_bytes(sys.getsizeof(value))
        except Exception:
            return ""

    def _build_display_text(self, value: Any) -> str:
        body = ValueConverter.convert(value)
        if not self.show_type_header:
            return body
        type_name = type(value).__qualname__
        size_str  = self._size_hint(value)
        sep       = "  " if size_str else ""
        header    = f"[{type_name}]{sep}{size_str}"
        divider   = "─" * max(len(header), 17)
        return f"{header}\n{divider}\n{body}"

    # ── Computation (worker thread) ───────────────────────────────────

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        if ctx.is_cancelled():
            return {}
        try:
            text = self._build_display_text(inputs.get("data"))
        except Exception as exc:
            log.error(f"Exception in GenericDisplayNode.compute: {exc}")
            text = f"<error: {exc}>"
        ctx.display("display", text)
        return {}

    # ── Streaming preview (main thread) ───────────────────────────────

    def on_stream(self, port: str, value: Any, ui: NodeUI) -> None:
        """Show an upstream node's streamed preview as it arrives."""
        if port == "data":
            ui.display("display", self._build_display_text(value))
