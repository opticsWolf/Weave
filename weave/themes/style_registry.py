# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

------------------------------------------------------------------------------
RUNTIME STYLE-CATEGORY REGISTRATION
------------------------------------------------------------------------------

Lets external/custom widgets register their own ``@dataclass`` style schemas
with the :class:`StyleManager` at runtime. Python's ``Enum`` is not extensible
after creation, so this module provides a parallel :class:`CustomStyleCategory`
type that is fully interchangeable with built-in :class:`StyleCategory`
members in every public ``StyleManager`` API (it is hashable, equality-
comparable, has a ``name`` attribute, and works as a dict key).

Public API
----------
:func:`register_style_category`
    Register a new schema + defaults + optional per-theme overrides.

:func:`unregister_style_category`
    Tear down a previously registered category (useful for tests / hot reload).

:func:`get_fallback_schema`
    Return a fresh copy of the always-available fallback for a category —
    used by widgets when a theme omits the category entirely.

:class:`GenericWidgetStyleSchema`
    Pre-built generic schema for ad-hoc widgets that don't want to define
    their own dataclass. Covers surface, accent, state, typography, layout.

The "fallback story"
--------------------
1. Every registered category supplies *universal defaults* — these are
   stored in :data:`weave.themes.core_theme.BASE_DEFAULTS` and used whenever
   a theme does NOT override the category. Widgets always get working values.
2. A pre-baked fallback schema instance is kept in the registry and is
   returned by :func:`get_fallback_schema`. Widgets can use this as a
   last-resort source of values if a lookup ever fails (e.g. during
   teardown when the StyleManager is being reset).
3. :class:`GenericWidgetStyleSchema` is a sane, reusable schema for widgets
   that don't justify defining their own dataclass.
"""

from __future__ import annotations

import copy
from dataclasses import dataclass, field, fields, is_dataclass
from threading import RLock
from typing import (
    Any,
    Dict,
    Iterator,
    List,
    Optional,
    Type,
    Union,
)

from PySide6.QtGui import QFont

from weave.themes.core_theme import StyleCategory, BASE_DEFAULTS


# ============================================================================
# CUSTOM STYLE CATEGORY (enum-member-equivalent token)
# ============================================================================


class CustomStyleCategory:
    """
    A style category registered at runtime.

    Behaves identically to a :class:`StyleCategory` enum member when used
    as a dict key, in subscribe/register calls, and in equality checks.
    Immutable once created.
    """

    __slots__ = ("_name",)

    def __init__(self, name: str):
        if not isinstance(name, str) or not name:
            raise ValueError(
                f"CustomStyleCategory name must be a non-empty str, "
                f"got {name!r}"
            )
        object.__setattr__(self, "_name", name)

    # Read-only ``name`` mirrors Enum.name for code that already uses
    # ``category.name`` (e.g. theme persistence).
    @property
    def name(self) -> str:
        return self._name

    def __setattr__(self, key: str, value: Any) -> None:
        raise AttributeError(
            "CustomStyleCategory is immutable; create a new one instead."
        )

    def __hash__(self) -> int:
        # Namespaced so a CustomStyleCategory("CANVAS") never equals
        # StyleCategory.CANVAS — that case is already blocked at registration
        # but the hash invariant must hold even if someone bypasses the
        # registry.
        return hash(("__weave_custom_style_category__", self._name))

    def __eq__(self, other: Any) -> bool:
        if isinstance(other, CustomStyleCategory):
            return self._name == other._name
        return False

    def __ne__(self, other: Any) -> bool:
        return not self.__eq__(other)

    def __repr__(self) -> str:
        return f"<CustomStyleCategory.{self._name}>"

    def __str__(self) -> str:
        return f"CustomStyleCategory.{self._name}"


# Convenient type alias for any caller-facing category argument.
StyleCategoryLike = Union[StyleCategory, CustomStyleCategory]


# ============================================================================
# GENERIC WIDGET STYLE SCHEMA (built-in fallback for ad-hoc widgets)
# ============================================================================


@dataclass
class GenericWidgetStyleSchema:
    """
    Generic, reusable style schema for custom widgets that don't need
    their own bespoke schema.

    Covers the fields most Weave widgets reach for: surface colors, accent
    colors, selection, state (disabled / error / warning / success), typography,
    and layout primitives (border, radius, padding).

    Use the convenience helper :func:`register_generic_widget_category`
    to register an instance of this schema under a chosen name.
    """

    # ---- Surface ------------------------------------------------------------
    bg_color: List[int] = field(default_factory=lambda: [40, 42, 54, 255])
    fg_color: List[int] = field(default_factory=lambda: [248, 248, 242, 255])
    border_color: List[int] = field(default_factory=lambda: [68, 71, 90, 255])
    panel_color: List[int] = field(default_factory=lambda: [33, 35, 45, 255])

    # ---- Accent -------------------------------------------------------------
    accent_color: List[int] = field(default_factory=lambda: [97, 175, 239, 255])
    accent_hover_color: List[int] = field(default_factory=lambda: [124, 192, 245, 255])
    accent_active_color: List[int] = field(default_factory=lambda: [76, 154, 218, 255])

    # ---- Selection ----------------------------------------------------------
    selection_bg_color: List[int] = field(default_factory=lambda: [68, 71, 90, 255])
    selection_fg_color: List[int] = field(default_factory=lambda: [248, 248, 242, 255])

    # ---- State --------------------------------------------------------------
    disabled_bg_color: List[int] = field(default_factory=lambda: [50, 52, 64, 255])
    disabled_fg_color: List[int] = field(default_factory=lambda: [98, 114, 164, 255])
    error_color: List[int] = field(default_factory=lambda: [224, 108, 117, 255])
    warning_color: List[int] = field(default_factory=lambda: [229, 192, 123, 255])
    success_color: List[int] = field(default_factory=lambda: [152, 195, 121, 255])
    info_color: List[int] = field(default_factory=lambda: [97, 175, 239, 255])

    # ---- Typography ---------------------------------------------------------
    font_family: str = "Segoe UI, San Francisco, Helvetica, Arial, sans-serif"
    font_size: int = 10
    font_weight: Union[str, int, QFont.Weight] = "Normal"

    # ---- Layout -------------------------------------------------------------
    border_width: int = 1
    border_radius: int = 4
    padding: int = 6
    spacing: int = 4


# ============================================================================
# REGISTRY (internal state)
# ============================================================================


@dataclass
class _RegisteredEntry:
    """Bookkeeping for a single registered custom category."""

    category: CustomStyleCategory
    schema_cls: Type
    defaults: Dict[str, Any]
    fallback_schema: Any  # Pre-baked instance — never handed out directly
    theme_overrides: Dict[str, Dict[str, Any]]  # theme_name → field overrides


_lock = RLock()
_REGISTERED: Dict[str, _RegisteredEntry] = {}


# ============================================================================
# PUBLIC: REGISTRATION
# ============================================================================


def register_style_category(
    name: str,
    schema_cls: Type,
    defaults: Optional[Dict[str, Any]] = None,
    theme_overrides: Optional[Dict[str, Dict[str, Any]]] = None,
) -> CustomStyleCategory:
    """
    Register a new style category with the StyleManager.

    Parameters
    ----------
    name : str
        Unique identifier (case-insensitive). Must not collide with built-in
        :class:`StyleCategory` members or any previously registered custom
        category.
    schema_cls : Type
        A ``@dataclass`` class defining the fields for this category. Must
        be a dataclass — non-dataclass types raise :class:`TypeError`.
    defaults : Dict[str, Any], optional
        Initial values that override the schema's field defaults. These are
        the *universal fallback* — used whenever a theme doesn't override
        this category. Widgets always receive working values.
    theme_overrides : Dict[str, Dict[str, Any]], optional
        Per-theme overrides. Outer keys are theme names ("dark", "light",
        ...); inner dicts map field names to values. Themes that omit this
        category fall back to ``defaults``.

    Returns
    -------
    CustomStyleCategory
        Token to pass to ``StyleManager.get()``, ``.update()``, ``.register()``,
        ``.subscribe()``, etc. — fully interchangeable with built-in enum
        members.

    Raises
    ------
    TypeError
        If ``schema_cls`` is not a dataclass.
    ValueError
        If ``name`` is empty, collides with an existing category, or any
        field in ``defaults`` / ``theme_overrides`` is not on the schema.
    """
    if not is_dataclass(schema_cls):
        raise TypeError(
            f"schema_cls must be a @dataclass, got {schema_cls!r}"
        )

    if not isinstance(name, str):
        raise TypeError(f"name must be str, got {type(name).__name__}")

    name = name.strip()
    if not name:
        raise ValueError("name must be non-empty")

    # Collision check vs. built-in StyleCategory (case-insensitive)
    for member in StyleCategory:
        if member.name.lower() == name.lower():
            raise ValueError(
                f"'{name}' collides with built-in StyleCategory.{member.name}"
            )

    valid_fields = {f.name for f in fields(schema_cls)}
    defaults = dict(defaults or {})
    _validate_field_dict(defaults, valid_fields, schema_cls, "defaults")

    normalized_overrides: Dict[str, Dict[str, Any]] = {}
    if theme_overrides:
        for theme_name, override_dict in theme_overrides.items():
            if not isinstance(theme_name, str):
                raise TypeError(
                    f"theme_overrides keys must be str, got {theme_name!r}"
                )
            if not isinstance(override_dict, dict):
                raise TypeError(
                    f"theme_overrides['{theme_name}'] must be dict, "
                    f"got {type(override_dict).__name__}"
                )
            _validate_field_dict(
                override_dict, valid_fields, schema_cls,
                f"theme_overrides['{theme_name}']",
            )
            normalized_overrides[theme_name] = dict(override_dict)

    with _lock:
        # Collision check vs. previously registered customs (case-insensitive)
        for existing in _REGISTERED:
            if existing.lower() == name.lower():
                raise ValueError(
                    f"Style category '{name}' is already registered "
                    f"(as '{existing}'). Call unregister_style_category() "
                    f"first if you want to replace it."
                )

        # Build the always-available fallback schema instance
        fallback = schema_cls()
        for k, v in defaults.items():
            setattr(fallback, k, copy.deepcopy(v))

        category = CustomStyleCategory(name)
        entry = _RegisteredEntry(
            category=category,
            schema_cls=schema_cls,
            defaults=dict(defaults),
            fallback_schema=fallback,
            theme_overrides=normalized_overrides,
        )
        _REGISTERED[name] = entry

        # Wire into module-level dicts so that the existing schema-resolution
        # logic in stylemanager.py works uniformly for built-in and custom.
        from weave.themes import stylemanager as _sm
        _sm._SCHEMA_MAP[category] = schema_cls
        BASE_DEFAULTS[category] = dict(defaults)

        # Hot-install into the live singleton if it already exists.
        if _sm.StyleManager._instance is not None:
            _sm.StyleManager._instance._install_custom_category(category)

    return category


def unregister_style_category(
    category_or_name: Union[CustomStyleCategory, str],
) -> bool:
    """
    Remove a previously registered custom category.

    Returns ``True`` if the category was registered (and is now removed),
    ``False`` if it was not registered. Built-in :class:`StyleCategory`
    members cannot be unregistered.
    """
    if isinstance(category_or_name, CustomStyleCategory):
        name = category_or_name.name
    elif isinstance(category_or_name, StyleCategory):
        # Be explicit — built-ins are not unregisterable.
        return False
    else:
        name = str(category_or_name).strip()

    with _lock:
        entry = _REGISTERED.pop(name, None)
        if entry is None:
            return False

        category = entry.category

        from weave.themes import stylemanager as _sm
        _sm._SCHEMA_MAP.pop(category, None)
        BASE_DEFAULTS.pop(category, None)

        if _sm.StyleManager._instance is not None:
            _sm.StyleManager._instance._uninstall_custom_category(category)

    return True


# ============================================================================
# PUBLIC: INTROSPECTION
# ============================================================================


def is_registered(category_or_name: Union[StyleCategoryLike, str]) -> bool:
    """Return ``True`` if ``category_or_name`` is a registered custom
    category. Built-in :class:`StyleCategory` members always return False
    here (they are not custom). Use :func:`is_known` for the union test."""
    if isinstance(category_or_name, CustomStyleCategory):
        name = category_or_name.name
    elif isinstance(category_or_name, StyleCategory):
        return False
    else:
        name = str(category_or_name)
    return name in _REGISTERED


def is_known(category_or_name: Union[StyleCategoryLike, str]) -> bool:
    """Return ``True`` if ``category_or_name`` refers to either a built-in
    :class:`StyleCategory` member or a registered custom category."""
    if isinstance(category_or_name, StyleCategory):
        return True
    if isinstance(category_or_name, CustomStyleCategory):
        return category_or_name.name in _REGISTERED
    name = str(category_or_name)
    if name in _REGISTERED:
        return True
    return any(m.name == name for m in StyleCategory)


def get_registered() -> List[CustomStyleCategory]:
    """Return a snapshot list of all registered custom categories."""
    with _lock:
        return [e.category for e in _REGISTERED.values()]


def iter_all_categories() -> Iterator[StyleCategoryLike]:
    """Yield every active style category — built-in members first, then
    custom registrations in registration order. Used by the StyleManager
    patches to broadcast theme changes to *all* categories, not just built-ins."""
    for member in StyleCategory:
        yield member
    with _lock:
        for entry in _REGISTERED.values():
            yield entry.category


# ============================================================================
# PUBLIC: FALLBACK SCHEMA ACCESS
# ============================================================================


def get_fallback_schema(
    category_or_name: Union[StyleCategoryLike, str],
) -> Optional[Any]:
    """
    Return a *fresh deep copy* of the universal fallback schema for a
    custom category, or ``None`` if the category is not registered.

    Use this in custom widgets as a last-resort source of values if
    ``StyleManager.get_all(category)`` ever returns an empty dict (which
    can happen during teardown or if the category was unregistered).
    """
    if isinstance(category_or_name, CustomStyleCategory):
        name = category_or_name.name
    elif isinstance(category_or_name, StyleCategory):
        return None  # Built-ins use their own BASE_DEFAULTS path.
    else:
        name = str(category_or_name)

    entry = _REGISTERED.get(name)
    if entry is None:
        return None

    fresh = entry.schema_cls()
    for k, v in entry.defaults.items():
        setattr(fresh, k, copy.deepcopy(v))
    return fresh


# ============================================================================
# INTERNAL: USED BY STYLEMANAGER PATCHES
# ============================================================================


def _get_registered_entry(
    category: CustomStyleCategory,
) -> Optional[_RegisteredEntry]:
    """Internal: look up the bookkeeping entry for a custom category."""
    return _REGISTERED.get(category.name)


def _theme_overrides_for(theme_name: str) -> Dict[CustomStyleCategory, Dict[str, Any]]:
    """Internal: collect every custom category's overrides for ``theme_name``.

    Called by the patched :meth:`StyleManager.apply_theme` after the
    built-in :data:`THEMES` overrides have been applied, so custom widgets
    receive their per-theme tweaks too.
    """
    out: Dict[CustomStyleCategory, Dict[str, Any]] = {}
    with _lock:
        for entry in _REGISTERED.values():
            overrides = entry.theme_overrides.get(theme_name)
            if overrides:
                out[entry.category] = dict(overrides)
    return out


# ============================================================================
# INTERNAL: VALIDATION HELPERS
# ============================================================================


def _validate_field_dict(
    d: Dict[str, Any],
    valid: set,
    schema_cls: Type,
    label: str,
) -> None:
    bad = [k for k in d if k not in valid]
    if bad:
        raise ValueError(
            f"{label} contains unknown fields {bad} for "
            f"{schema_cls.__name__}. Valid fields: {sorted(valid)}"
        )


__all__ = [
    "CustomStyleCategory",
    "StyleCategoryLike",
    "GenericWidgetStyleSchema",
    "register_style_category",
    "unregister_style_category",
    "is_registered",
    "is_known",
    "get_registered",
    "iter_all_categories",
    "get_fallback_schema",
]
