# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Access modes for paths: the rules a ``PermissionTree`` control holds and
the ``file_permissions`` structure the file nodes emit. No Qt.

Every path has one of three modes, in ascending order::

    blocked      invisible to consumers (no rule means blocked)
    read         read-only access
    read_write   full access

A rule covers its path's whole subtree and the longest (most specific)
matching rule wins, so a per-file rule -- an explicit ``blocked`` too --
beats its folder's, and files made after the choice inherit it. A
*ceiling* (a downselect: the upstream grant) caps every path at the mode
it grants; there a path with no rule of its own keeps its ceiling.

``weave-view``'s ``permissions`` module is the same logic in Rust (for
GPUI); keep the two in step.
"""
from __future__ import annotations

from pathlib import Path, PurePosixPath
from typing import Any, Dict, Iterable, List, Optional

#: Access modes in ascending order; absent from a mode map = blocked.
MODE_ORDER: List[str] = ["blocked", "read", "read_write"]

MODE_LEGEND = "☐ blocked    ◧ read    ☑ read + write"

Modes = Dict[str, str]


def next_mode(mode: str) -> str:
    """Cycle blocked → read → read_write → blocked."""
    try:
        index = MODE_ORDER.index(mode)
    except ValueError:
        index = 0
    return MODE_ORDER[(index + 1) % len(MODE_ORDER)]


def _index(mode: str) -> int:
    return MODE_ORDER.index(mode) if mode in MODE_ORDER else 0


def covers(rule_key: str, path_str: str) -> bool:
    """True if the rule at *rule_key* applies to *path_str* (self or ancestor)."""
    if rule_key == path_str:
        return True
    try:
        Path(path_str).relative_to(Path(rule_key))
        return True
    except ValueError:
        return False


def resolve_mode_or_none(modes: Modes, path_str: str) -> Optional[str]:
    """Longest-matching rule's mode for *path_str*, or ``None`` if uncovered."""
    best_mode, best_len = None, -1
    for key, mode in modes.items():
        if covers(key, path_str):
            klen = len(Path(key).parts)
            if klen > best_len:
                best_mode, best_len = mode, klen
    return best_mode


def resolve_mode(modes: Modes, path_str: str) -> str:
    """Effective mode for *path_str* via the longest matching rule."""
    m = resolve_mode_or_none(modes, path_str)
    return m if m is not None else "blocked"


def inherited_mode(modes: Modes, path_str: str) -> str:
    """Mode *path_str* inherits from ancestors alone (ignoring an exact rule)."""
    return resolve_mode({k: m for k, m in modes.items() if k != path_str}, path_str)


def min_mode(a: str, b: str) -> str:
    """The lower of two access modes (blocked < read < read_write)."""
    return MODE_ORDER[min(_index(a), _index(b))]


# ── a tree's rules, with an optional ceiling ──────────────────────────────

def ceiling_for(ceiling: Optional[Modes], path_str: str) -> str:
    """Max grantable mode for *path_str* (``read_write`` with no ceiling)."""
    return "read_write" if ceiling is None else resolve_mode(ceiling, path_str)


def effective_mode(modes: Modes, ceiling: Optional[Modes], path_str: str) -> str:
    """The mode a tree shows for *path_str*. Without a ceiling: the rules,
    default blocked. With one: the rule, defaulting to the ceiling (keep
    the grant), never above it."""
    if ceiling is None:
        return resolve_mode(modes, path_str)
    ceil = ceiling_for(ceiling, path_str)
    decided = resolve_mode_or_none(modes, path_str)
    return ceil if decided is None else min_mode(decided, ceil)


def cycle_mode(modes: Modes, ceiling: Optional[Modes], path_str: str) -> str:
    """The mode a click gives *path_str*: blocked → … → its ceiling → blocked."""
    limit = _index(ceiling_for(ceiling, path_str))
    if limit == 0:
        return "blocked"          # ceiling blocked: pinned
    cur = _index(effective_mode(modes, ceiling, path_str))
    return MODE_ORDER[(cur + 1) % (limit + 1)]


def apply_mode(modes: Modes, ceiling: Optional[Modes], path_str: str, mode: str) -> Modes:
    """*modes* with *path_str* set to *mode* (capped at its ceiling). A rule
    that only repeats what the path resolves to anyway is dropped, so the
    rules stay folder grants plus real overrides."""
    out = dict(modes)
    mode = min_mode(mode, ceiling_for(ceiling, path_str))
    others = {k: m for k, m in out.items() if k != path_str}
    if mode == effective_mode(others, ceiling, path_str):
        out.pop(path_str, None)
    else:
        out[path_str] = mode
    return out


def click(modes: Modes, ceiling: Optional[Modes], path_str: str) -> Modes:
    """*modes* after a click on *path_str*'s box."""
    return apply_mode(modes, ceiling, path_str, cycle_mode(modes, ceiling, path_str))


def set_subtree(modes: Modes, ceiling: Optional[Modes], path_str: str, mode: str) -> Modes:
    """*modes* with *path_str* and everything below it at *mode*: the rules
    under it go, and one rule on it (capped at its ceiling) is left, so
    files made there later follow it too."""
    path_str = posix(path_str)
    kept = {p: m for p, m in modes.items() if not is_under(p, path_str)}
    return apply_mode(kept, ceiling, path_str, mode)


def set_all(modes: Modes, ceiling: Optional[Modes], roots: Iterable[str], mode: str) -> Modes:
    """*modes* with every root's whole tree at *mode* (see :func:`set_subtree`)."""
    for root in roots:
        modes = set_subtree(modes, ceiling, root, mode)
    return modes


def menu_entries(roots: Iterable[str], ceiling: Optional[Modes],
                 row: Optional[str] = None) -> List[tuple]:
    """A tree's set entries as ``(label, path, mode, enabled)``: with a
    selected *row*, its level (it and below); then every root (*path*
    ``None``). An entry is greyed when the ceiling allows its mode at none
    of the paths it sets; blocking always is. Same as ``weave-view``'s
    ``field_menu::access_entries``."""
    roots = [posix(r) for r in roots]

    def allowed(paths, mode):
        return any(_index(ceiling_for(ceiling, p)) >= _index(mode) for p in paths)

    out = []
    if row:
        row = posix(row)
        name = row.rstrip("/").rsplit("/", 1)[-1] or row
        out += [
            (f"Set “{name}” and Below to Read", row, "read", allowed([row], "read")),
            (f"Set “{name}” and Below to Read + Write", row, "read_write",
             allowed([row], "read_write")),
            (f"Block “{name}” and Below", row, "blocked", True),
        ]
    out += [
        ("Set All to Read", None, "read", bool(roots) and allowed(roots, "read")),
        ("Set All to Read + Write", None, "read_write", bool(roots) and allowed(roots, "read_write")),
        ("Block All", None, "blocked", bool(roots)),
    ]
    return out


# ── values ────────────────────────────────────────────────────────────────

def posix(path: Any) -> str:
    """*path* with forward slashes (what the rules key on)."""
    return Path(str(path)).as_posix()


def modes_of(entries: Any) -> Modes:
    """A rule list (``[{"path", "mode"}, ...]``) as ``{path: mode}``."""
    out: Modes = {}
    for e in entries or ():
        if isinstance(e, dict) and e.get("path"):
            mode = e.get("mode", "read")
            if mode in MODE_ORDER:
                out[posix(e["path"])] = mode
    return out


def entries_of(modes: Modes) -> List[Dict[str, str]]:
    """``{path: mode}`` as a rule list, sorted by path."""
    return [{"path": p, "mode": m} for p, m in sorted(modes.items())]


def is_under(path: str, root: str) -> bool:
    """Whether *path* is *root* or inside it (both as written, no disk)."""
    p, r = PurePosixPath(posix(path)), PurePosixPath(posix(root))
    return p == r or r in p.parents


def prune(modes: Modes, roots: Iterable[str]) -> Modes:
    """The rules under one of *roots* (the others are stale)."""
    roots = [posix(r) for r in roots]
    return {p: m for p, m in modes.items() if any(is_under(p, r) for r in roots)}


def scope(roots: Iterable[Any], ceiling: Any = None) -> Dict[str, Any]:
    """What a node displays on its ``PermissionTree``: the folders to show
    and, for a downselect, the upstream rules as the ceiling."""
    return {"roots": [posix(r) for r in roots if str(r).strip()],
            "ceiling": None if ceiling is None else entries_of(modes_of(ceiling))}


def downselect(ceiling: Any, decisions: Any) -> Modes:
    """The rules a downselect emits: the upstream *ceiling* overlaid with
    the tree's *decisions*, each capped at what its path was granted."""
    cap = modes_of(ceiling)
    merged = dict(cap)
    for path, mode in modes_of(decisions).items():
        merged[path] = min_mode(mode, resolve_mode(cap, path))
    return merged
