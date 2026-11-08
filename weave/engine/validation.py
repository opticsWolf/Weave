# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The caller's side of out-of-process validation
(``docs/HOT_RELOAD_PLAN.md`` §3.10, Phase 6).

``weave.tools.validate_suite`` is the child; this is the parent.  It
runs the child under a timeout and turns whatever comes back — a report,
a crash, a hang — into the same :class:`SuiteReport` every other load
verb returns.  That uniformity is the point: a caller writes one branch,
whether the suite failed to import, took the interpreter down with it,
or never finished.

A crashed or hung child is *information*, not an error to propagate:
"this code segfaults Qt on import" is exactly what the machine path
exists to find out without finding it out the hard way.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
from typing import Optional

from weave.engine.suite_loader import SuiteReport
from weave.logger import get_logger

log = get_logger("SuiteValidation")

__all__ = ["DEFAULT_TIMEOUT_S", "validate_suite"]

#: Long enough for a cold interpreter plus a Qt import on a slow machine,
#: short enough that a hang is noticed rather than waited out.
DEFAULT_TIMEOUT_S = 60.0


def validate_suite(name: str, *,
                   timeout_s: float = DEFAULT_TIMEOUT_S,
                   python: Optional[str] = None,
                   env: Optional[dict] = None) -> SuiteReport:
    """Import the suite *name* in a fresh interpreter and report.

    Never raises for anything the candidate code does.  The session that
    called this is still running afterwards, which is the whole reason
    the import happened somewhere else.
    """
    argv = [python or sys.executable, "-m", "weave.tools.validate_suite",
            name, "--json"]
    child_env = dict(os.environ if env is None else env)
    # The child renders nothing; a validation run must never open a
    # window, least of all on someone's CI machine.
    child_env.setdefault("QT_QPA_PLATFORM", "offscreen")

    try:
        completed = subprocess.run(
            argv, capture_output=True, text=True,
            timeout=timeout_s, env=child_env,
            cwd=os.getcwd(),
        )
    except subprocess.TimeoutExpired:
        log.warning("Validating '%s' timed out after %ss", name, timeout_s)
        return SuiteReport(
            name=name,
            note=f"validation timed out after {timeout_s:g}s",
            failures={name: "the import did not finish"},
        )
    except OSError as exc:
        log.error("Could not start the validator: %r", exc)
        return SuiteReport(name=name,
                           note=f"the validator could not be started: {exc}",
                           failures={name: repr(exc)})

    if completed.stderr:
        log.debug("validate_suite(%s) stderr: %s", name,
                  completed.stderr.strip())

    try:
        return SuiteReport.from_dict(json.loads(completed.stdout))
    except (json.JSONDecodeError, TypeError, ValueError):
        # No parseable report: the child died before it could write one.
        # A negative return code is a signal on POSIX and an exception
        # code on Windows — either way, importing this suite takes the
        # interpreter down, and saying so plainly is the finding.
        detail = (completed.stderr or completed.stdout or "").strip()
        log.warning("Validating '%s' produced no report (exit %s)",
                    name, completed.returncode)
        return SuiteReport(
            name=name,
            note=(f"the validator exited with {completed.returncode} without "
                  f"reporting — importing this suite crashes the interpreter"),
            failures={name: f"exit {completed.returncode}"},
            tracebacks={name: detail} if detail else {},
        )
