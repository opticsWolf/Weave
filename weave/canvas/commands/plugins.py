# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

PluginCommandsMixin
-------------------
Opening the Plugin Manager, and loading a suite by name
(``docs/HOT_RELOAD_PLAN.md`` §3.6, Phase 2).

``cmd_load_suite`` is the headless-friendly half — it takes a name and
returns a ``SuiteReport`` — so a caller that already knows which suite it
wants (a script, a test, and in Phase 6 an agent) does not have to go
through a dialog to get one loaded.
"""

from typing import Any, Optional

from weave.canvas.commands.base import CommandsBase, log


class PluginCommandsMixin(CommandsBase):
    """Hot load: the Plugin Manager and the load verb behind it."""

    _plugin_manager: Optional[Any] = None

    def cmd_manage_plugins(self) -> Any:
        """Open the Plugin Manager, or raise it if it is already open."""
        from weave.canvas.plugin_manager import PluginManagerDialog

        existing = self._plugin_manager
        if existing is not None:
            try:
                existing.refresh()
                existing.show()
                existing.raise_()
                return existing
            except RuntimeError:
                # The C++ side is gone (the user closed it); fall through
                # and build a new one.
                self._plugin_manager = None

        dialog = PluginManagerDialog(canvas=self._canvas,
                                     parent=self._get_parent_widget())
        dialog.destroyed.connect(lambda *_: setattr(self, "_plugin_manager", None))
        self._plugin_manager = dialog
        dialog.show()
        return dialog

    def cmd_load_suite(self, name: str) -> Any:
        """Load the node suite *name* and rehydrate anything waiting on it.

        Returns the ``SuiteReport``; nothing is registered unless the
        whole suite imported (§3.6).
        """
        from weave.canvas.plugin_manager import load_suite_into_session

        report = load_suite_into_session(name, self._canvas)
        for line in report.summary_lines():
            log.info(line)
        return report
