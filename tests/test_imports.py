# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Import smoke test: every module in the ``weave`` package must import.

Run directly (``python tests/test_imports.py``) or via pytest.  A module
may only fail to import if the failure is a ``ModuleNotFoundError`` for
one of the declared OPTIONAL_DEPENDENCIES — anything else (typo'd
import path, syntax error, missing first-party module) fails the test.
"""

from __future__ import annotations

import importlib
import os
import pkgutil
import sys
import traceback

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

# Third-party packages that are genuinely optional: a weave module may
# be skipped if (and only if) importing it raises ModuleNotFoundError
# for one of these.
OPTIONAL_DEPENDENCIES = {
    "pyqtgraph",   # library.pyqt_theme_plot
    "llama_cpp",   # plugins.silk.nodes.gguf_loader / functions.model_pool
    "mcp",         # plugins.silk.functions.mcp_toolset
}


def iter_weave_modules():
    import weave

    yield "weave"
    for info in pkgutil.walk_packages(weave.__path__, prefix="weave."):
        yield info.name


def check_all() -> list:
    """Import every weave module; return a list of (module, error) hard failures."""
    hard_failures = []
    skipped = []

    for name in sorted(set(iter_weave_modules())):
        # An entry point (weave.control.__main__) sets WEAVE_HEADLESS as it
        # imports; left set, every module after it, and every later test,
        # registers its declarative nodes without their canvas classes.
        environ = dict(os.environ)
        try:
            importlib.import_module(name)
        except ModuleNotFoundError as exc:
            if exc.name in OPTIONAL_DEPENDENCIES:
                skipped.append((name, exc.name))
            else:
                hard_failures.append((name, traceback.format_exc()))
        except Exception:
            hard_failures.append((name, traceback.format_exc()))
        finally:
            os.environ.clear()
            os.environ.update(environ)

    for name, dep in skipped:
        print(f"SKIP {name} (optional dependency '{dep}' not installed)")
    return hard_failures


def test_all_weave_modules_import():
    failures = check_all()
    assert not failures, "\n\n".join(f"{name}:\n{tb}" for name, tb in failures)


if __name__ == "__main__":
    failing = check_all()
    if failing:
        for name, tb in failing:
            print(f"\nFAIL {name}\n{tb}", file=sys.stderr)
        sys.exit(1)
    print("OK: all weave modules import cleanly")
