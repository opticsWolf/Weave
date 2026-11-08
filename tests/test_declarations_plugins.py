# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Silk and Veil emit declarations that lint clean (manifest P1 gate).

Each plugin set is loaded in its own process (``python -m
weave.spec.declaration --suite <name> --lint``), its nodes declared --
hand-written ones probed -- and linted (``weave-lint`` tier 1); a set's
state manifest (``weave_lint/node_state_manifest.json``), if it has one, is
checked too: every class in it declares itself, and none changed what it
saves without a ``node_state_api`` bump.

The sets are found in ``$WEAVE_PLUGIN_SOURCES`` (a directory holding
``silk/`` and ``veil/`` checkouts) or under ``weave/plugins/`` (the
submodules); a set that is not there is skipped.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys

import pytest

pytest.importorskip("weave_rs")
pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def _source(suite: str):
    for base in (os.environ.get("WEAVE_PLUGIN_SOURCES"), os.path.join(ROOT, "weave", "plugins")):
        if base and os.path.isfile(os.path.join(base, suite, "__init__.py")):
            return base
    return None


# Silk: the 20 nodes of the pinned submodule.
@pytest.mark.parametrize("suite,expected", [("silk", 20), ("veil", 22)])
def test_a_plugin_set_emits_declarations_that_lint_clean(suite, expected):
    base = _source(suite)
    if base is None:
        pytest.skip(f"no {suite} checkout (set WEAVE_PLUGIN_SOURCES)")
    cmd = [sys.executable, "-m", "weave.spec.declaration", "--plugins", base, "--suite", suite, "--lint"]
    manifest = os.path.join(base, suite, "weave_lint", "node_state_manifest.json")
    if os.path.isfile(manifest):
        cmd += ["--manifest", manifest]
    out = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True, timeout=600,
                         env={**os.environ, "QT_QPA_PLATFORM": "offscreen"})
    assert out.stdout, out.stderr[-3000:]
    report = json.loads(out.stdout)
    assert not report["broken"], report["broken"]
    assert report["declarations"] >= expected, report["kinds"]
    loud = [f for f in report["findings"] if f["severity"] != "info"]
    assert not loud, "\n".join(f"{f['severity']} {f['rule']} {f['kind']} {f['location']}: {f['message']}"
                               for f in loud)
    assert out.returncode == 0
    if os.path.isfile(manifest):
        with open(manifest, encoding="utf-8") as fh:
            recorded = set(json.load(fh)["classes"])
        assert recorded <= set(report["kinds"]), "every class the manifest records declares itself"
