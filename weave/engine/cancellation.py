# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Cooperative cancellation for long-running compute() implementations.

Qt-free (``threading.Event``) so the same token — and the same
``is_compute_cancelled()`` polling pattern inside ``compute()`` —
works on canvas ``ThreadedNode`` workers and on headless engine nodes
alike.  Cancellation is cooperative: a compute that never polls the
token runs to completion regardless.
"""

from __future__ import annotations

import threading

__all__ = ["CancellationToken"]


class CancellationToken:
    """Thread-safe cooperative cancellation flag."""
    __slots__ = ("_event",)

    def __init__(self) -> None:
        self._event = threading.Event()

    def cancel(self) -> None:
        self._event.set()

    def is_cancelled(self) -> bool:
        return self._event.is_set()

    def reset(self) -> None:
        self._event.clear()

    def __bool__(self) -> bool:
        return self._event.is_set()
