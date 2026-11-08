# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Weave's one settings store
==========================

Everything Weave persists between sessions -- the active theme, workspace
preferences, the dock layout, the recent-files list -- goes through
:func:`app_settings`, so there is exactly one place that decides *where*.

That place matters for tests: the test suite points it at a throwaway INI
file (``tests/conftest.py``), so a run neither overwrites the user's real
settings nor starts from whatever theme they last picked -- which made the
suite's starting state depend on the machine.
"""

from __future__ import annotations

from typing import Optional

from PySide6.QtCore import QSettings

ORG = "opticsWolf"
APP = "Weave"

#: When set, the store is this INI file instead of the platform's native
#: one (the registry on Windows). Set by the test suite; ``None`` in use.
_ini_path: Optional[str] = None


def app_settings() -> QSettings:
    """A handle on Weave's settings store."""
    if _ini_path is not None:
        return QSettings(_ini_path, QSettings.Format.IniFormat)
    return QSettings(ORG, APP)
