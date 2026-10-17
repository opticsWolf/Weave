# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

A node whose evaluations run as ``weave_core`` jobs (R5c, Qt-free).

``DataFlowCore`` keeps a node's results in ``_cached_values`` and runs
``compute()`` itself. For a node with an :class:`EngineLink`:

* **results live in the engine** -- ``_cached_values`` is a view on the
  engine node's cache (:class:`EngineCache`), so a second front end, a
  file writer or the undo history reads the same values the canvas shows;
* **each compute is an engine job** -- ``prepare`` takes the node's kernel
  and an evaluation-fence token (attributed to the node, released when the
  job is finished or abandoned, so it cannot leak), ``Job.run`` calls the
  node's own ``compute`` on whatever thread runs the job, and the job is
  handed back.

What stays in Python for now: *inputs* (the canvas still pulls upstream and
reads its widgets on the GUI thread; the job runs on exactly those inputs),
dirty marking and scheduling. ``docs/RUST_UNTANGLE_PLAN.md`` (R5c) lists
what moves next.
"""
from __future__ import annotations

import traceback
import weakref
from collections.abc import MutableMapping
from typing import Any, Callable, Dict, Iterator, Optional, Tuple

from weave.engine.dataflow import CacheEntry

__all__ = ["CanvasKernel", "EngineCache", "EngineLink", "JobHold"]


class CanvasKernel:
    """The engine kernel of a canvas node: its own ``compute``.

    The host puts the inputs it gathered in :attr:`pending` before the job
    runs (they never cross into Rust, so every value reaches ``compute``
    as the very object the host gathered). The outcome is kept here, not
    handed to the engine: the host applies it through its own path.
    """

    __slots__ = ("_node", "pending", "result", "error")

    def __init__(self, node: Any) -> None:
        self._node = weakref.ref(node)
        self.pending: Optional[Dict[str, Any]] = None
        self.result: Any = None
        self.error: Optional[Tuple[BaseException, str]] = None

    def compute(self, inputs: Any, ctx: Any) -> None:
        node = self._node()
        args, self.pending = self.pending, None
        self.result, self.error = None, None
        if node is None:
            self.error = (RuntimeError("the node is gone"), "")
            return None
        try:
            self.result = node.compute(args if args is not None else dict(inputs))
        except Exception as exc:  # noqa: BLE001 - handed back to the host
            self.error = (exc, traceback.format_exc())
        return None

    def get_state(self) -> Any:
        return None

    def set_state(self, state: Any) -> None:
        pass


class JobHold:
    """One evaluation of a linked node: an engine job and its fence token.

    :meth:`run` computes (any thread); :meth:`release` gives the job back
    (the node stops computing, the token is released). Releasing is
    idempotent and safe after the node left the engine.
    """

    __slots__ = ("_link", "_job", "__weakref__")

    def __init__(self, link: "EngineLink", job: Any) -> None:
        self._link = link
        self._job = job

    @property
    def held(self) -> bool:
        return self._job is not None

    def run(self, _inputs: Any = None) -> Any:
        """Run ``compute`` and return its result, or raise its exception."""
        job = self._job
        if job is None:
            raise RuntimeError("the job was released before it ran")
        job.run()
        kernel = self._link.kernel
        error, kernel.error = kernel.error, None
        result, kernel.result = kernel.result, None
        if error is not None:
            raise error[0]
        return result

    def release(self) -> bool:
        job, self._job = self._job, None
        if job is None:
            return False
        link = self._link
        try:
            link.engine.abandon(job)
        finally:
            link.on_release()
        return True

    def __enter__(self) -> "JobHold":
        return self

    def __exit__(self, *exc: Any) -> None:
        self.release()

    def __del__(self) -> None:
        # Safety net: a hold dropped without release (a worker whose
        # callbacks never ran) still gives the job back, so the node is not
        # left "computing" in the engine. The fence token itself is
        # released by Rust in any case when the job object goes. No signal
        # here: this may run on any thread, during collection.
        job, self._job = self._job, None
        if job is not None:
            try:
                self._link.engine.abandon(job)
            except Exception:  # noqa: BLE001 - never raise from __del__
                pass


class EngineCache(MutableMapping):
    """A linked node's ``_cached_values``: ``{port: CacheEntry}`` on the
    engine node's cache. Timestamps and source states are kept beside it."""

    __slots__ = ("_link",)

    def __init__(self, link: "EngineLink") -> None:
        self._link = link

    def _entries(self):
        link = self._link
        return link.engine.cache_entries(link.id)

    def _entry(self, port: str, value: Any, valid: bool) -> CacheEntry:
        timestamp, source = self._link.meta.get(port, (0.0, None))
        return CacheEntry(value=value, is_valid=valid, timestamp=timestamp, source_state=source)

    def __getitem__(self, port: str) -> CacheEntry:
        for name, value, valid in self._entries():
            if name == port:
                return self._entry(name, value, valid)
        raise KeyError(port)

    def get(self, port: str, default: Any = None) -> Any:
        try:
            return self[port]
        except KeyError:
            return default

    def __contains__(self, port: object) -> bool:
        return any(name == port for name, _v, _ok in self._entries())

    def __iter__(self) -> Iterator[str]:
        return iter([name for name, _v, _ok in self._entries()])

    def __len__(self) -> int:
        return len(self._entries())

    def items(self):
        return [(n, self._entry(n, v, ok)) for n, v, ok in self._entries()]

    def values(self):
        return [self._entry(n, v, ok) for n, v, ok in self._entries()]

    def __setitem__(self, port: str, entry: Any) -> None:
        link = self._link
        value, valid, meta = _unpack(entry)
        link.engine.set_cache_entry(link.id, port, value, valid)
        link.meta[port] = meta

    def __delitem__(self, port: str) -> None:
        link = self._link
        if not link.engine.remove_cache_entry(link.id, port):
            raise KeyError(port)
        link.meta.pop(port, None)

    def clear(self) -> None:
        link = self._link
        link.engine.replace_cache(link.id, [])
        link.meta.clear()

    def invalidate(self) -> None:
        """Every entry invalid, values kept (a failed compute)."""
        link = self._link
        for name, _value, _valid in self._entries():
            link.engine.set_cache_valid(link.id, name, False)

    def __repr__(self) -> str:
        return f"EngineCache({dict(self.items())!r})"


def _unpack(entry: Any) -> Tuple[Any, bool, Tuple[float, Any]]:
    if isinstance(entry, CacheEntry):
        return entry.value, bool(entry.is_valid), (entry.timestamp, entry.source_state)
    return entry, True, (0.0, None)


class EngineLink:
    """A canvas node's place in an engine: its id, kernel and cache view."""

    __slots__ = ("engine", "id", "uid", "kernel", "meta", "cache", "_on_release", "__weakref__")

    def __init__(self, engine: Any, node_id: int, uid: str, kernel: CanvasKernel,
                 on_release: Optional[Callable[[], None]] = None) -> None:
        self.engine = engine
        self.id = node_id
        self.uid = uid
        self.kernel = kernel
        self.meta: Dict[str, Tuple[float, Any]] = {}
        self.cache = EngineCache(self)
        self._on_release = on_release

    def on_release(self) -> None:
        if self._on_release is not None:
            self._on_release()

    # ── evaluation ──────────────────────────────────────────────────

    def begin(self, inputs: Dict[str, Any], label: str = "evaluate") -> JobHold:
        """Take the node's kernel and a fence token for one compute on
        *inputs* (gathered by the host)."""
        kernel = self.kernel
        kernel.pending = dict(inputs)
        kernel.result, kernel.error = None, None
        job = self.engine.prepare_with(self.id, {}, label)
        if job is None:
            kernel.pending = None
            raise RuntimeError("engine: the node is already computing")
        return JobHold(self, job)

    def run(self, inputs: Dict[str, Any], label: str = "evaluate") -> Any:
        """One compute as an engine job, start to finish, on this thread."""
        hold = self.begin(inputs, label)
        try:
            return hold.run()
        finally:
            hold.release()

    # ── cache ───────────────────────────────────────────────────────

    def store_cache(self, values: Any) -> None:
        """Replace the cache (``node._cached_values = new_cache``)."""
        entries = []
        self.meta.clear()
        for port, entry in dict(values or {}).items():
            value, valid, meta = _unpack(entry)
            entries.append((port, value, valid))
            self.meta[port] = meta
        self.engine.replace_cache(self.id, entries)

    def snapshot(self) -> Dict[str, CacheEntry]:
        """The cache as a plain dict (the node leaves the engine)."""
        return dict(self.cache.items())
