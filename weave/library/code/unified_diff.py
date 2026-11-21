# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

unified_diff.py
---------------
:func:`make_unified_diff`, a Qt-free wrapper around ``difflib``: the
Code Diff node computes with it, and ``CodeWidget`` re-exports it.
"""

from __future__ import annotations

import difflib

__all__ = ["make_unified_diff"]


def make_unified_diff(
    old: str,
    new: str,
    *,
    fromfile: str = "a",
    tofile:   str = "b",
    n:        int = 3,
    fromfiledate: str = "",
    tofiledate:   str = "",
) -> str:
    """Return a unified-diff string suitable for ``CodeViewer.set_diff_text``.

    Wraps :func:`difflib.unified_diff`. Newlines are normalised so each
    diff line is a single block in the viewer (i.e. the source ``\\n``
    terminators are stripped before joining).
    """
    old_lines = old.splitlines()
    new_lines = new.splitlines()
    diff_iter = difflib.unified_diff(
        old_lines, new_lines,
        fromfile=fromfile, tofile=tofile,
        fromfiledate=fromfiledate, tofiledate=tofiledate,
        n=n, lineterm="",
    )
    return "\n".join(diff_iter)
