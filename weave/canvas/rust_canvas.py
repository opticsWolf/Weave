# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

The canvas on the Rust engine (R5c, ``WEAVE_RUST_CANVAS=1``).

Each canvas gets a ``weave_rs.Engine``. Every eligible node added to the
canvas gets an engine node and an :class:`~weave.engine.engine_link.
EngineLink`:

* its results live in the engine (``_cached_values`` is a view on the
  engine cache);
* each compute -- synchronous or on a ``ThreadedNode`` worker -- is an
  engine job, whose evaluation-fence token is part of the canvas fence
  (``EvaluationContext.attach_engine``): attributed to the node, scoped by
  the undo history like any other hold, and impossible to leak.

Inputs, dirty marking and scheduling stay in Python in this step.

Not linked (they keep the Python path; mixed graphs work, since every
read goes through ``request_data``): multiprocess nodes, and any class
that overrides ``evaluate`` or ``request_data`` itself.
"""
from __future__ import annotations

import os
import weakref
from typing import Any, Dict, Optional

from weave.engine.engine_link import CanvasKernel, EngineLink
from weave.logger import get_logger

try:  # the compiled extension (rust/crates/weave-py)
    import weave_rs
except ImportError:  # pragma: no cover - exercised when not built
    weave_rs = None

log = get_logger("RustCanvas")

__all__ = ["CanvasEngine", "available", "rust_canvas_requested"]


def available() -> bool:
    return weave_rs is not None and hasattr(weave_rs.Engine, "prepare_with")


def rust_canvas_requested() -> bool:
    """``WEAVE_RUST_CANVAS=1``: canvas evaluations run as engine jobs."""
    return os.environ.get("WEAVE_RUST_CANVAS", "0") == "1"


def eligible(node: Any) -> bool:
    """Whether *node* evaluates through the engine."""
    from weave.engine.dataflow import DataFlowCore
    from weave.node.base import BaseControlNode
    from weave.node.multiprocess import _MultiprocessingMixin
    from weave.node.threaded import ThreadedNode
    if not isinstance(node, BaseControlNode) or isinstance(node, _MultiprocessingMixin):
        return False
    cls = type(node)
    if cls.evaluate not in (DataFlowCore.evaluate, ThreadedNode.evaluate):
        return False
    if cls.request_data is not DataFlowCore.request_data:
        return False
    return True


class CanvasEngine:
    """A canvas's engine: links nodes as they join and unlinks them as
    they leave (an undoable delete keeps the node, and its cache, alive)."""

    def __init__(self, canvas: Any) -> None:
        if not available():
            raise ImportError("weave_rs with Engine.prepare_with is not built")
        from weave.evalcontext import ensure_eval_context
        self.canvas = canvas
        self.engine = weave_rs.Engine()
        self._nodes: Dict[str, "weakref.ref[Any]"] = {}
        self._ctx = ensure_eval_context(canvas)
        self._ctx.attach_engine(self.engine, self.node_of)
        if hasattr(canvas, "node_added"):
            canvas.node_added.connect(self.attach)
        if hasattr(canvas, "node_removed"):
            canvas.node_removed.connect(self.detach)

    def node_of(self, uid: str) -> Optional[Any]:
        ref = self._nodes.get(uid)
        return ref() if ref is not None else None

    @property
    def linked(self) -> int:
        return sum(1 for ref in self._nodes.values() if ref() is not None)

    def attach(self, node: Any) -> bool:
        """Link *node* (if eligible and not linked yet)."""
        if getattr(node, "_engine_link", None) is not None or not eligible(node):
            return False
        try:
            title = node._get_title_text()
        except Exception:  # noqa: BLE001 - a title is cosmetic
            title = type(node).__name__
        kernel = CanvasKernel(node)
        node_id = self.engine.add_python_node(kernel, type(node).__name__, [], [], [], title=title)
        uid = node.get_uuid_string() or self.engine.uid(node_id)
        self.engine.set_uid(node_id, uid)
        link = EngineLink(self.engine, node_id, uid, kernel, on_release=self._ctx.engine_released)
        cache = node.__dict__.get("_df_cache") or {}
        link.store_cache(cache)
        node._engine_link = link
        self._nodes[uid] = weakref.ref(node)
        return True

    def detach(self, node: Any) -> bool:
        """Unlink *node*: its cache comes back into Python with it."""
        link = getattr(node, "_engine_link", None)
        if link is None or link.engine is not self.engine:
            return False
        node._df_cache = link.snapshot()
        node._engine_link = None
        self._nodes.pop(link.uid, None)
        try:
            self.engine.remove_node(link.id)
        except Exception as exc:  # noqa: BLE001
            log.warning("engine: removing %s failed: %s", link.uid, exc)
        return True
