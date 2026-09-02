# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

PluginCommandsMixin
-------------------
Opening the Plugin Manager, and loading or reloading a suite by name
(``docs/HOT_RELOAD_PLAN.md`` §3.6, Phases 2 and 3).

``cmd_load_suite`` is the headless-friendly half — it takes a name and
returns a ``SuiteReport`` — so a caller that already knows which suite it
wants (a script, a test, an agent) does not have to go through a dialog
to get one loaded.  Phase 6 adds the two verbs that do not fit the
dialog at all: ``cmd_validate_suite``, which imports a candidate in a
separate interpreter so bad code cannot take this one down, and
``cmd_restart_weave``, the remedy for the changes reload deliberately
cannot make.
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

    def cmd_reload_suite(self, name: str) -> Any:
        """Reload the node suite *name*, bringing the canvas with it.

        Every live node of the suite is swapped onto the new class with
        its position, widget values and connections kept, as one undo
        step.  A failed import changes nothing — the session keeps
        running the code it was running (§3.5).

        Returns the ``SuiteReport``.
        """
        from weave.canvas.hot_reload import reload_suite_into_session

        report = reload_suite_into_session(name, self._canvas,
                                           undo_manager=self._undo_manager)
        for line in report.summary_lines():
            log.info(line)
        return report

    def cmd_validate_suite(self, name: str) -> Any:
        """Import the suite *name* in a **separate** interpreter.

        The machine path (§3.10): a dry run still executes the
        candidate's top-level code in this process, and top-level code
        can segfault Qt, hang or hold handles.  A validation step that
        can kill the session is not validation, so this one cannot.

        Returns the same ``SuiteReport`` every other verb returns.
        """
        from weave.engine.validation import validate_suite

        report = validate_suite(name)
        for line in report.summary_lines():
            log.info(line)
        return report

    def cmd_restart_weave(self, reason: str = "a core change") -> Any:
        """Restart Weave and come back to this session (§3.11).

        Reload deliberately cannot touch ``weave/`` itself, so this is
        the remedy for a core change — and it asks first, because a
        human always triggers a relaunch.  Unsaved edits travel inside
        the handoff and the dirty marker travels with them: a restart
        preserves "you have unsaved changes", it does not resolve it on
        the user's behalf.

        Returns the ``RelaunchOutcome``.  A replacement that fails to
        start leaves this session alive, with the reason.
        """
        from PySide6.QtWidgets import QMessageBox

        from weave.canvas.relaunch import RelaunchOutcome, relaunch_session

        box = QMessageBox(self._get_parent_widget())
        box.setIcon(QMessageBox.Icon.Question)
        box.setWindowTitle("Restart Weave?")
        box.setText(f"Weave will restart to apply {reason}.")
        box.setInformativeText(
            "The graph comes back exactly as it is now, unsaved changes "
            "included.  Nothing is written to your file.")
        box.setStandardButtons(QMessageBox.StandardButton.Ok
                               | QMessageBox.StandardButton.Cancel)
        box.setDefaultButton(QMessageBox.StandardButton.Ok)
        if box.exec() != QMessageBox.StandardButton.Ok:
            return RelaunchOutcome(reason=reason, note="cancelled")

        outcome = relaunch_session(self._canvas, reason,
                                   autosave=getattr(self, "_autosave", None))
        for line in outcome.summary_lines():
            log.info(line)
        if not outcome.ok:
            warning = QMessageBox(self._get_parent_widget())
            warning.setIcon(QMessageBox.Icon.Warning)
            warning.setWindowTitle("Weave did not restart")
            warning.setText(
                f"The replacement did not start: {outcome.note}.\n\n"
                f"This session is still running and your work is safe.  "
                f"Save it and start Weave again.")
            warning.setDetailedText("\n".join(outcome.summary_lines()))
            warning.exec()
        return outcome
