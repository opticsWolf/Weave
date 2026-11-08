# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Out-of-process suite validation (``docs/HOT_RELOAD_PLAN.md`` §3.10,
Phase 6).

    python -m weave.tools.validate_suite <name> [--json]

The uncomfortable fact §3.6 states but cannot act on: a dry-run import
still *executes* the candidate's top-level code in this process.  For a
human reloading their own plugin that is fine.  For machine-authored
code it is not — top-level code can segfault Qt, hang, spawn threads or
hold handles, and a "validation" step that can kill the session is not
validation.

So the machine path validates here, in a fresh interpreter.  One
interpreter start buys crash isolation, and the same entry point serves
the pre-relaunch check (§3.11) and the CI job (§5.4).  The in-process
dry run stays for the human path.

The report goes to **stdout as JSON** and nothing else does: the log
goes to stderr, so a caller can parse stdout without filtering.  The
exit code is 0 for a suite that validated and 1 for one that did not,
so a shell can use it without parsing anything at all.
"""

from __future__ import annotations

import argparse
import os
import sys


def _headless_qt() -> None:
    """Give the probe a QApplication, offscreen.

    A node is a ``QGraphicsItem``, so the dry run's construct-once gate
    is skipped entirely without one — which would make validation
    quieter than the thing it is validating.  Offscreen because this
    process must never open a window.
    """
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    try:
        from PySide6.QtWidgets import QApplication
    except Exception:                   # noqa: BLE001 — a Qt-less install
        return
    if QApplication.instance() is None:
        QApplication([])


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(
        prog="python -m weave.tools.validate_suite",
        description="Import a node suite in isolation and report on it.")
    parser.add_argument("name", help="suite name, as Weave lists it")
    parser.add_argument("--json", action="store_true",
                        help="accepted for explicitness; JSON on stdout is "
                             "the only output form")
    parser.add_argument("--no-construct", action="store_true",
                        help="skip constructing each class once")
    args = parser.parse_args(argv)

    if not args.no_construct:
        _headless_qt()

    # Imported late: argument errors should not pay for importing Weave.
    from weave.engine.suite_loader import load_suite
    from weave.registry.core import NodeRegistry

    # A throwaway registry, because nothing in this process is going to
    # use the classes — the point is only whether they can exist.
    report = load_suite(args.name, NodeRegistry())

    sys.stdout.write(report.to_json())
    sys.stdout.write("\n")
    return 0 if report.ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
