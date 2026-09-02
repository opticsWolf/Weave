# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Reload capabilities (``docs/HOT_RELOAD_PLAN.md`` §3.10, Phase 6).

**Reload is a capability, not ambient authority.**  A suite must not be
able to reload another suite by importing the registry: without a
handle, "hot reload" quietly becomes "any plugin can replace any other
plugin's classes at runtime", and a machine-authored plugin makes that
outcome ordinary rather than exotic.

So the authority is a *value* the host hands out, scoped to named
suites, and the load verbs enforce it when they are given one:

* A suite receives a handle for **itself**, and for suites under the
  user plugin dir when the host says so.
* Never for core (§0) and never for another vendor's shipped plugin —
  ``for_suite`` refuses to name a builtin other than the holder itself,
  because a builtin is code the user did not choose to make replaceable.
* ``HOST`` is the unscoped handle.  It exists so the human path — the
  Plugin Manager, where a person clicked — has something to pass, and
  it is deliberately awkward to obtain from plugin code.

The enforcement point is issuance, not the check: the check is trivial
and the whole design rests on a plugin never being handed a handle
wider than itself.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import FrozenSet, Iterable, Optional

from weave.logger import get_logger

log = get_logger("Capability")

__all__ = ["SuiteCapability", "HOST", "for_suite", "for_suites", "allows"]


@dataclass(frozen=True)
class SuiteCapability:
    """Permission to load or reload a named set of suites."""

    #: The suites this handle names.  Empty with ``unscoped`` set means
    #: every suite; empty without it means none, which is a valid and
    #: useful thing to hand a caller that should be able to *look*.
    suites: FrozenSet[str] = field(default_factory=frozenset)
    unscoped: bool = False
    #: Who it was issued to, for the log line when it refuses.
    holder: str = "unknown"

    def allows(self, name: str) -> bool:
        return self.unscoped or name in self.suites

    def refusal(self, name: str) -> str:
        """The sentence a report carries when this handle says no."""
        return (f"'{self.holder}' has no capability to load '{name}' "
                f"(it holds: {', '.join(sorted(self.suites)) or 'nothing'})")

    def __repr__(self) -> str:      # keeps a log line readable
        scope = "unscoped" if self.unscoped else ",".join(sorted(self.suites))
        return f"SuiteCapability({self.holder} -> {scope or 'nothing'})"


#: The host's own handle.  Everything a human clicks runs under this.
HOST = SuiteCapability(unscoped=True, holder="host")


def for_suite(name: str, *, holder: Optional[str] = None) -> SuiteCapability:
    """A handle naming exactly one suite — the ordinary plugin case."""
    return SuiteCapability(frozenset({name}), holder=holder or name)


def for_suites(names: Iterable[str], *,
               holder: str = "plugin") -> SuiteCapability:
    """A handle naming several suites.

    Builtin suites are dropped unless the holder *is* that suite: a
    shipped plugin is code the user did not choose to make replaceable
    by someone else's plugin.
    """
    from weave.engine.suite_loader import find_suite

    granted = set()
    for name in names:
        info = find_suite(name)
        if info is not None and info.origin == "builtin" and name != holder:
            log.warning("Refusing to grant '%s' authority over the builtin "
                        "suite '%s'", holder, name)
            continue
        granted.add(name)
    return SuiteCapability(frozenset(granted), holder=holder)


def allows(capability: Optional[SuiteCapability], name: str) -> bool:
    """Whether *capability* permits acting on the suite *name*.

    ``None`` means the caller is the host itself — an in-process call
    that never crossed a plugin boundary.  Passing a handle is how a
    caller says "check me"; a plugin surface always passes one.
    """
    return capability is None or capability.allows(name)
