#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

weave_lint.layout — sizing and layout checks shared by both domains.

A node or a pane gives up width gracefully: a labelled button collapses
to its icon, a port label and the title elide, a ``WeaveSplitter`` can
turn its panes on their side.  Each of these has a way to be written
that quietly opts out.  The checks here find those in the source; the
node domain (WVxxx) and the widget domain (WVWxxx) each register them
under their own codes, so the finding follows whichever linter a file
is run through.

Every check takes the parsed module and yields ``(lineno, col,
message)``.  Pure AST, like the rest of the package: the button label
maps are read from the widget modules' source, never imported.
"""
from __future__ import annotations

import ast
from functools import lru_cache
from pathlib import Path
from typing import Iterator, Optional

from .common import dotted_name, is_truthy_const, keyword_map, last_segment, str_const

Finding = tuple[int, int, str]

# ── collapsing buttons ───────────────────────────────────────────────────

_REPO = Path(__file__).resolve().parents[1]

#: Each collapsing button class, the module holding its label map, and
#: the position of ``initial_text`` / ``initial_icon`` in its signature
#: (``parent`` comes first).
_BUTTONS: dict[str, tuple[Path, int, int]] = {
    "SyncButton": (_REPO / "weave" / "widgets" / "sync_button.py", 1, 2),
    "SyncToolButton": (_REPO / "weave" / "library" / "sync_tool_button"
                       / "widgets" / "sync_tool_button.py", 1, 2),
}


@lru_cache(maxsize=None)
def iconed_labels(button: str) -> Optional[frozenset[str]]:
    """The labels *button* finds an icon for by itself, or ``None`` when
    its module is not where the linter expects it (linting outside a
    Weave checkout): the keys of the ``SEMANTIC_CATEGORIES`` groups."""
    entry = _BUTTONS.get(button)
    if entry is None or not entry[0].is_file():
        return None
    tree = ast.parse(entry[0].read_text(encoding="utf-8"))
    labels: set[str] = set()
    for node in ast.walk(tree):
        target = (node.target if isinstance(node, ast.AnnAssign)
                  else node.targets[0] if isinstance(node, ast.Assign)
                  else None)
        if not (isinstance(target, ast.Name)
                and target.id == "SEMANTIC_CATEGORIES"
                and isinstance(node.value, ast.Dict)):
            continue
        for group in node.value.values:
            if isinstance(group, ast.Dict):
                labels.update(k.value for k in group.keys
                              if isinstance(k, ast.Constant)
                              and isinstance(k.value, str))
    return frozenset(labels) or None


def _arg(call: ast.Call, name: str, pos: int) -> Optional[ast.AST]:
    kw = keyword_map(call)
    if name in kw:
        return kw[name]
    return call.args[pos] if len(call.args) > pos else None


def _is_false(expr: Optional[ast.AST]) -> bool:
    return isinstance(expr, ast.Constant) and expr.value is False


def _holder(tree: ast.Module, call: ast.Call) -> Optional[str]:
    """``self._btn`` / ``btn`` for a call assigned to one, else None."""
    for node in ast.walk(tree):
        if isinstance(node, (ast.Assign, ast.AnnAssign)) and node.value is call:
            targets = node.targets if isinstance(node, ast.Assign) else [node.target]
            for t in targets:
                name = dotted_name(t)
                if name:
                    return name
    return None


def _icon_set_later(tree: ast.Module, holder: str) -> bool:
    for node in ast.walk(tree):
        if (isinstance(node, ast.Call)
                and dotted_name(node.func) == f"{holder}.set_icon_name"):
            return True
    return False


def iconless_buttons(tree: ast.Module) -> Iterator[Finding]:
    """A labelled collapsing button with no icon never collapses.

    It stays at its label's width, so its row keeps that width and a
    node cannot be dragged narrower than it (§13.1).  Flagged: a
    ``SyncButton`` / ``SyncToolButton`` built with a literal label the
    button's own label map does not know, no ``initial_icon``, and no
    ``set_icon_name()`` on it later in the module.  A button that says
    ``collapsible=False``, ``show_icon=False`` or ``show_label=False``
    has chosen, and is left alone.
    """
    for node in ast.walk(tree):
        if not isinstance(node, ast.Call):
            continue
        cls = last_segment(dotted_name(node.func) or "")
        if cls not in _BUTTONS:
            continue
        known = iconed_labels(cls)
        if known is None:
            continue
        _path, text_pos, icon_pos = _BUTTONS[cls]
        label = str_const(_arg(node, "initial_text", text_pos))
        if not label or label in known:
            continue
        icon = _arg(node, "initial_icon", icon_pos)
        if icon is not None and not (isinstance(icon, ast.Constant)
                                     and icon.value is None):
            continue
        kw = keyword_map(node)
        if any(_is_false(kw.get(k))
               for k in ("collapsible", "show_icon", "show_label")):
            continue
        holder = _holder(tree, node)
        if holder and _icon_set_later(tree, holder):
            continue
        yield (node.lineno, node.col_offset,
               f"{cls}('{label}') has no icon, so its label never collapses: "
               f"it holds its row, and the node or pane around it, at the "
               f"label's width — pass initial_icon=, add '{label}' to "
               f"{cls}.SEMANTIC_CATEGORIES, or say collapsible=False")


# ── port labels ──────────────────────────────────────────────────────────

#: ``PortStyleSchema.label_min_chars``: the characters a squeezed node
#: keeps of a port label (its name comes first).
LABEL_MIN_CHARS = 6


def elided_prefix(name: str, keep: int = LABEL_MIN_CHARS) -> str:
    """What a port label shows at its shortest: the name's first *keep*
    characters (trailing space dropped) and an ellipsis."""
    return name[:keep].rstrip()


# ── splitters ────────────────────────────────────────────────────────────

def plain_splitters(tree: ast.Module) -> Iterator[Finding]:
    """A plain ``QSplitter`` where ``WeaveSplitter`` belongs.

    Its grip follows no theme (a stylesheet freezes it at Qt's grey,
    §14) and it cannot restack when its panes get cramped.  Subclassing
    ``QSplitter`` is not flagged: that is a splitter being written.
    """
    for node in ast.walk(tree):
        if (isinstance(node, ast.Call)
                and last_segment(dotted_name(node.func) or "") == "QSplitter"):
            yield (node.lineno, node.col_offset,
                   "plain QSplitter: its grip ignores the theme and it cannot "
                   "restack when cramped — use "
                   "weave.widgets.weave_splitter.WeaveSplitter")


def _vertical(expr: Optional[ast.AST]) -> bool:
    return (last_segment(dotted_name(expr) or "") == "Vertical"
            if expr is not None else False)


def unbounded_upright_restack(tree: ast.Module) -> Iterator[Finding]:
    """A stacked ``WeaveSplitter`` that restacks without ``bounded_only``.

    A node is born at its content's minimum, so every restacking
    splitter in it starts out cramped.  A side-by-side one stacks and
    the node grows taller -- the point.  A stacked one turns its panes
    side by side and the node wide and short.  ``bounded_only=True``
    restacks only where the space is set from outside (a pane's scroll
    area) and keeps the node upright.
    """
    for node in ast.walk(tree):
        if not (isinstance(node, ast.Call)
                and last_segment(dotted_name(node.func) or "") == "WeaveSplitter"):
            continue
        if not _vertical(_arg(node, "orientation", 0)):
            continue
        kw = keyword_map(node)          # restack / bounded_only: keyword-only
        if not is_truthy_const(kw.get("restack")):
            continue
        bounded = kw.get("bounded_only")
        if bounded is not None and not _is_false(bounded):
            continue
        yield (node.lineno, node.col_offset,
               "a stacked WeaveSplitter that restacks without "
               "bounded_only=True turns side by side in a node (born at its "
               "minimum, so always cramped) and makes the node wide and "
               "short — pass bounded_only=True unless it only ever lives in "
               "a pane")
