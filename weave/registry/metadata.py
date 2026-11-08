# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Display-metadata resolution for node classes.

Pure attribute-resolution helpers (name / description / tags / icon
stems) plus the two thin delegations to ``NodeIconProvider``.  No
registry state — every function takes the node class to inspect.
"""

from __future__ import annotations

from typing import TYPE_CHECKING, Any, List, Optional, Set

from weave.logger import get_logger

if TYPE_CHECKING:
    from weave.registry.core import NodeCls

log = get_logger("Registry")

# Node-class names whose icon lookup raised. A permanently broken icon
# (missing SVG, bad tint) would otherwise re-run the failing work on
# every menu open; we try once, log once, then short-circuit. Cleared by
# clear_icon_cache() on theme change (a new theme might fix the tint).
_icon_failures: Set[str] = set()


def get_display_name(node_cls: "NodeCls") -> str:
    """
    Resolve the best human-readable display name for a node class.

    Priority:
        1. ``node_name``  (ClassVar from BaseControlNode)
        2. ``NODE_NAME``  (legacy uppercase convention)
        3. ``__name__``   (fallback to Python class name)
    """
    name = (
        getattr(node_cls, 'node_name', None)
        or getattr(node_cls, 'NODE_NAME', None)
        or getattr(node_cls, '__name__', None)
    )
    return str(name) if name is not None else 'Unknown Node'


def get_description(node_cls: "NodeCls") -> Optional[str]:
    """
    Resolve the description for a node class.

    Priority:
        1. ``node_description``  (ClassVar from BaseControlNode)
        2. ``NODE_DESCRIPTION``  (legacy uppercase convention)
        3. ``__doc__``           (class docstring, stripped)
    """
    desc = (
        getattr(node_cls, 'node_description', None)
        or getattr(node_cls, 'NODE_DESCRIPTION', None)
        or getattr(node_cls, '__doc__', None)
    )
    return desc.strip() if isinstance(desc, str) else None


def get_tags(node_cls: "NodeCls") -> List[str]:
    """
    Resolve the tag list for a node class.

    Priority:
        1. ``node_tags``   (ClassVar from BaseControlNode)
        2. ``NODE_TAGS``   (legacy uppercase convention)
    """
    tags = getattr(node_cls, 'node_tags', None) or getattr(node_cls, 'NODE_TAGS', None)
    if tags is None:
        return []
    if isinstance(tags, (list, tuple)):
        return [str(t) for t in tags]
    return [str(tags)]


def get_icon_stem(node_cls: "NodeCls") -> Optional[str]:
    """
    Return the icon stem (file name without extension) for a node class.

    This is the value of ``node_icon`` — e.g. ``"blur"`` — which
    ``NodeIconProvider`` combines with ``node_icon_path`` to locate the
    SVG file on disk.
    """
    return getattr(node_cls, 'node_icon', None)


def get_class_icon_stem(node_cls: "NodeCls") -> Optional[str]:
    """
    Return the class-level icon stem for a node class.

    Used by ``NodeIconProvider.for_menu_class()`` to set the icon on
    category-level menu entries.  The stem is looked up in the same
    directory as ``node_icon_path``.
    """
    return getattr(node_cls, 'node_class_icon', None)


def get_subclass_icon_stem(node_cls: "NodeCls") -> Optional[str]:
    """
    Return the subclass-level icon stem for a node class.

    Used by ``NodeIconProvider.for_menu_subclass()`` to set the icon
    on subcategory-level menu entries.
    """
    return getattr(node_cls, 'node_subclass_icon', None)


def get_icon_dir(node_cls: "NodeCls") -> Optional[str]:
    """
    Return the icon directory path for a node class.

    This is the value of ``node_icon_path`` and is used as the base
    directory for all three icon stems (``node_icon``,
    ``node_class_icon``, ``node_subclass_icon``).  May be an absolute
    path or a path relative to the node module's location.
    """
    return getattr(node_cls, 'node_icon_path', None)


def get_icon(node_cls: "NodeCls") -> Optional[Any]:
    """
    Return a theme-aware ``QIcon`` for a node class.

    Delegates to the process-wide ``NodeIconProvider`` singleton so
    the icon is correctly tinted to the active theme's menu-text
    colour.  Returns ``None`` if the node has no icon or the provider
    is not yet initialised.
    """
    name = getattr(node_cls, '__name__', repr(node_cls))
    if name in _icon_failures:
        return None
    try:
        from weave.node.icons import get_node_icon_provider
        return get_node_icon_provider().for_menu(node_cls)
    except Exception as e:
        _icon_failures.add(name)
        log.debug("icon load failed for %s (further attempts silenced "
                  "until theme change): %s", name, e)
        return None


def clear_icon_cache() -> None:
    """
    Flush the tinted-icon cache in the active ``NodeIconProvider``.

    The SVG source cache is unaffected — SVG files are never re-read
    from disk.  Delegates to ``NodeIconProvider`` so the call is safe
    to make before the provider is initialised (it becomes a no-op).
    """
    _icon_failures.clear()  # a new theme may fix a previously-failing tint
    try:
        from weave.node.icons import get_node_icon_provider
        provider = get_node_icon_provider()
        provider._menu_cache.clear()
        provider._header_cache.clear()
    except Exception:
        pass
