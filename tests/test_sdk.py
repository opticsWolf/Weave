# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The Python node SDK (manifest P5): ``weave.sdk``.

* ``@node`` makes a declarative node of a function;
* the same node file runs in process (a ``python`` component) and in a
  worker (a ``process`` component whose artefact is the ``.py`` file,
  served by ``weave.sdk.worker``), with the same results;
* a worker reload restarts it on the file as it is now;
* tier 3 (``weave.sdk.lint``) reports Qt in compute, hidden global state,
  blocking hooks, unseeded randomness and prints, and Ruff's findings;
* ``weave.sdk.component`` builds a pure-Python node file into a WASM
  component with componentize-py (when it is installed).
"""
from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import textwrap
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent

NODES = textwrap.dedent('''\
    """SDK test nodes."""
    import os
    import numpy as np
    from weave.sdk import node, Float, Int, NodeDef, Output, Text


    @node(outputs={"y": "float"}, category=("Test", "SDK"), description="x times k",
          examples=[{"inputs": {"x": 2.0}, "params": {"k": 3.0}, "outputs": {"y": 6.0}}])
    def SdkGain(x: float, k: float = Float("k", "Factor", default=2.0)) -> float:
        return (x or 0.0) * k


    @node(outputs={"out": "ndarray"}, category="Test", description="a ramp")
    def SdkRamp(n=Int("n", default=4), ctx=None):
        ctx.progress(50)
        return np.arange(n, dtype=np.float64) * 0.5


    @node(outputs={"y": "float"}, category="Test", description="fails on purpose")
    def SdkFail(x: float) -> float:
        raise ValueError("no good")


    @node(outputs={"pid": "int"}, category="Test", description="the process it runs in")
    def SdkPid(crash: bool = False) -> int:
        if crash:
            os._exit(3)
        return os.getpid()


    class SdkKeep(NodeDef):
        """Counts its computes on self: a live instance counts on."""
        resident = True
        node_class = "Test"
        node_name = "Keep"
        node_description = "counts the computes of its instance"
        outputs = (Output("calls", "int"), Output("pid", "int"))
        controls = (Int("tick", "Tick"), Text("mark", "Cleanup marker"))

        def __init__(self):
            self.calls = 0
            self.mark = ""

        def compute(self, inputs, ctx):
            self.calls += 1
            self.mark = inputs.get("mark") or ""
            return {"calls": self.calls, "pid": os.getpid()}

        def cleanup(self):
            if self.mark:
                with open(self.mark, "w") as f:
                    f.write(str(self.calls))


    class SdkFresh(SdkKeep):
        """The same, built anew for every compute."""
        resident = False
        node_name = "Fresh"
    ''')

KINDS = ["SdkFail", "SdkFresh", "SdkGain", "SdkKeep", "SdkPid", "SdkRamp"]


def _write_set(root: Path, set_id: str, provider: str) -> Path:
    d = root / set_id
    pkg = d / f"{set_id}_nodes"
    pkg.mkdir(parents=True)
    (pkg / "__init__.py").write_text("")
    (pkg / "nodes.py").write_text(NODES)
    entry = (f'module = "{set_id}_nodes"' if provider == "python" else f'path = "{set_id}_nodes/nodes.py"')
    nodes = ", ".join(f'"{k}"' for k in KINDS)
    (d / "weave-plugin.toml").write_text(textwrap.dedent(f'''\
        [plugin]
        id = "{set_id}"
        version = "0.1.0"
        weave = ">=0.1, <0.2"

        [[component]]
        id = "{set_id}.kernels"
        provider = "{provider}"
        {entry}
        contract = "weave-node {'1.0' if provider == 'python' else '1.1'}"
        nodes = [{nodes}]
        '''))
    return d


# ── the decorator ────────────────────────────────────────────────────────

def test_a_function_becomes_a_declared_node(tmp_path):
    (tmp_path / "nodes.py").write_text(NODES)
    from weave.sdk import declarations, definitions, load
    module = load(tmp_path / "nodes.py", "weave_sdk_test_nodes")
    assert [d.__name__ for d in definitions(module)] == ["SdkGain", "SdkRamp", "SdkFail", "SdkPid", "SdkKeep",
                                                         "SdkFresh"]
    decls = {d["kind"]: d for d in declarations(module)}
    # "resident" is written only when set (as weave-core writes it).
    assert decls["SdkKeep"]["resident"] is True and "resident" not in decls["SdkFresh"]
    gain = decls["SdkGain"]
    assert [p["name"] for p in gain["inputs"]] == ["x", "k"]
    assert [p["datatype"] for p in gain["outputs"]] == ["float"]
    (k,) = gain["controls"]
    assert (k["name"], k["role"], k["default"]) == ("k", "BIDIRECTIONAL", 2.0)
    assert gain["meta"]["class"] == "Test" and gain["meta"]["subclass"] == "SDK"
    assert gain["examples"] == [{"inputs": {"x": 2.0}, "params": {"k": 3.0}, "outputs": {"y": 6.0}}]
    ramp = decls["SdkRamp"]
    assert ramp["inputs"] == [] and ramp["controls"][0]["role"] == "INTERNAL", "a control alone, no port"
    defn = definitions(module)[0]
    assert defn().compute({"x": 4.0, "k": 2.5}, None) == {"y": 10.0}


def test_a_default_that_makes_no_control_is_refused():
    from weave.sdk import SpecError, node
    with pytest.raises(SpecError, match="makes no control"):
        @node(outputs="y")
        def Bad(x: float, k=object()):  # noqa: B008
            return x


def test_the_cli_declares_and_checks_without_qt(tmp_path):
    (tmp_path / "nodes.py").write_text(NODES)
    blocked = tmp_path / "blocked" / "PySide6"
    blocked.mkdir(parents=True)
    (blocked / "__init__.py").write_text("raise ImportError('no Qt here', name='PySide6')\n")
    env = dict(os.environ, PYTHONPATH=os.pathsep.join([str(blocked.parent), str(ROOT)]))
    out = subprocess.run([sys.executable, "-m", "weave.sdk", "declare", str(tmp_path / "nodes.py")],
                         capture_output=True, text=True, env=env, cwd=tmp_path, timeout=120)
    assert out.returncode == 0, out.stderr[-2000:]
    assert sorted(d["kind"] for d in json.loads(out.stdout)) == KINDS
    check = subprocess.run([sys.executable, "-m", "weave.sdk", "check", str(tmp_path / "nodes.py"), "--json"],
                           capture_output=True, text=True, env=env, cwd=tmp_path, timeout=120)
    found = json.loads(check.stdout)["findings"]
    assert not [f for f in found if f["severity"] == "error"], found
    assert check.returncode in (0, 1)


# ── in process and in a worker ───────────────────────────────────────────

RUN = textwrap.dedent('''
    import json, os, sys
    from weave.plugin import PluginHost, grant_all
    from weave.engine.rust_document import RustDocument
    host = PluginHost(ask=grant_all)
    doc = host.attach(RustDocument())
    report = host.load([sys.argv[1]])
    assert report.loaded, report.summary_lines()
    c = doc.add("weave.core.constant"); doc.set_param(c, "value", 2.0)
    g = doc.add("SdkGain"); doc.set_param(g, "k", 3.0); doc.connect(c, "out", g, "x")
    r = doc.add("SdkRamp"); doc.set_param(r, "n", 1000)
    f = doc.add("SdkFail"); doc.connect(c, "out", f, "x")
    p = doc.add("SdkPid")
    ramp = doc.request(r, "out")
    doc.request(f, "y")
    err = doc.engine.last_error(doc.node_id(f))
    print(json.dumps({"gain": doc.request(g, "y"), "ramp": [float(ramp.sum()), list(ramp.shape)],
                      "fail": err[0] if err else "", "pid": doc.request(p, "pid"), "me": os.getpid()}))
    ''')


@pytest.mark.parametrize("provider", ["python", "process"])
def test_one_sdk_node_file_runs_in_process_and_in_a_worker(tmp_path, provider):
    _write_set(tmp_path / "sets", f"sdk_{provider}", provider)
    out = subprocess.run([sys.executable, "-c", RUN, str(tmp_path / "sets")], capture_output=True, text=True,
                         cwd=ROOT, timeout=300, env=dict(os.environ, QT_QPA_PLATFORM="offscreen"))
    assert out.returncode == 0, out.stderr[-3000:]
    got = json.loads(out.stdout.strip().splitlines()[-1])
    assert got["gain"] == 6.0
    assert got["ramp"] == [sum(i * 0.5 for i in range(1000)), [1000]], "an array through shared memory"
    assert "no good" in got["fail"]
    in_worker = got["pid"] != got["me"]
    assert in_worker == (provider == "process")


def _error(doc, uid):
    err = doc.engine.last_error(doc.node_id(uid))
    return err[0] if err else ""


def _worker_host(tmp_path):
    import weave_rs
    if not hasattr(weave_rs, "set_process_python"):
        pytest.skip("weave_rs without Python workers")
    from weave.engine.rust_document import RustDocument
    from weave.plugin import PluginHost, grant_all
    set_dir = _write_set(tmp_path / "sets", "sdk_w", "process")
    host = PluginHost(ask=grant_all)
    doc = host.attach(RustDocument())
    assert host.load([tmp_path / "sets"]).loaded == ["local/sdk_w"]
    return host, doc, set_dir


def test_a_worker_that_dies_fails_its_compute_and_the_next_one_starts_anew(tmp_path):
    host, doc, _ = _worker_host(tmp_path)
    p = doc.add("SdkPid")
    first = doc.request(p, "pid")
    doc.set_param(p, "crash", True)
    doc.request(p, "pid")
    assert "exited" in _error(doc, p), _error(doc, p)
    doc.set_param(p, "crash", False)
    assert doc.request(p, "pid") not in (first, None), "a new process"


def test_a_resident_node_keeps_its_instance_in_a_worker_of_its_own(tmp_path):
    import time
    host, doc, _ = _worker_host(tmp_path)
    mark = tmp_path / "cleaned"
    a = doc.add("SdkKeep")
    doc.set_param(a, "mark", str(mark))
    assert doc.request(a, "calls") == 1
    pid = doc.request(a, "pid")
    doc.set_param(a, "tick", 1)
    assert doc.request(a, "calls") == 2, "the same instance computed again"
    assert doc.request(a, "pid") == pid, "in the same process"
    b = doc.add("SdkKeep")
    assert doc.request(b, "calls") == 1, "another node has an instance of its own"
    assert doc.request(b, "pid") not in (pid, os.getpid()), "in a process of its own"
    fresh = doc.add("SdkFresh")
    assert doc.request(fresh, "calls") == 1
    doc.set_param(fresh, "tick", 1)
    assert doc.request(fresh, "calls") == 1, "a node that is not resident is built anew"
    # Deleting the node releases its instance: cleanup runs in the worker.
    doc.remove(a)
    deadline = time.monotonic() + 10
    while not mark.exists() and time.monotonic() < deadline:
        time.sleep(0.05)
    assert mark.read_text() == "2"
    assert doc.request(b, "calls") == 1


def test_a_worker_reload_restarts_it_on_the_file_as_it_is_now(tmp_path):
    host, doc, set_dir = _worker_host(tmp_path)
    src = doc.add("weave.core.constant")
    doc.set_param(src, "value", 2.0)
    g = doc.add("SdkGain")
    doc.set_param(g, "k", 3.0)
    doc.connect(src, "out", g, "x")
    assert doc.request(g, "y") == 6.0
    nodes = set_dir / "sdk_w_nodes" / "nodes.py"
    nodes.write_text(NODES.replace("return (x or 0.0) * k", "return (x or 0.0) + k"))
    assert host.changed() == [("local/sdk_w", "sdk_w.kernels")]
    (report,) = host.reload_changed()
    assert report["outcome"] == "loaded" and report["swapped"] == 1, report
    doc.set_param(g, "k", 4.0)
    assert doc.request(g, "y") == 6.0, "2 + 4 on the new file"
    # A file that no longer imports is refused; the running workers stay.
    nodes.write_text("raise SyntaxError('broken')\n")
    refused = host.reload("sdk_w", "sdk_w.kernels")
    assert refused["outcome"] == "refused", refused
    doc.set_param(g, "k", 5.0)
    assert doc.request(g, "y") == 7.0


# ── tier 3 ───────────────────────────────────────────────────────────────

BAD = textwrap.dedent('''\
    import random
    import time
    from PySide6.QtWidgets import QWidget
    from weave.sdk import NodeDef, Action, node

    CACHE = {}
    SEEN = []


    @node(outputs="y")
    def Leaky(x: float) -> float:
        global COUNT
        CACHE[x] = x
        SEEN.append(x)
        print("x is", x)
        return x + random.random()


    class Busy(NodeDef):
        node_name = "Busy"
        controls = (Action("go", "Go", on_click="on_go"),)

        def compute(self, inputs, ctx):
            from PySide6.QtGui import QColor
            return {}

        def on_go(self, ui):
            time.sleep(2)
    ''')


def test_tier_3_reports_each_rule_where_it_is_broken():
    from weave.sdk.lint import RULES, lint_source
    found = lint_source(BAD, "bad.py", plugin="p")
    rules = sorted({f["rule"] for f in found})
    assert rules == ["WL521", "WL522", "WL523", "WL524", "WL525", "WL526"], found
    by = {(f["rule"], f["kind"]) for f in found}
    assert ("WL521", "Busy") in by and ("WL524", "Busy") in by and ("WL525", "Leaky") in by
    assert sum(1 for f in found if f["rule"] == "WL523") == 3, "global, a write and a mutation"
    assert all(f["location"].startswith("bad.py:") and f["plugin"] == "p" for f in found)
    assert {r[0] for r in RULES} >= set(rules)
    assert lint_source(NODES, "ok.py") == [], "the SDK test nodes are clean"
    assert lint_source("def (:\n", "broken.py")[0]["rule"] == "WL520"


def test_ruff_findings_join_tier_3(tmp_path):
    from weave.sdk.lint import lint_file, ruff_findings
    path = tmp_path / "nodes.py"
    path.write_text("import os\nfrom weave.sdk import node\n\n\n@node(outputs='y')\ndef N(x: float):\n    return x + y\n")
    found = ruff_findings(path)
    if found is None:
        pytest.skip("ruff is not installed")
    rules = {f["rule"]: f for f in found}
    assert rules["ruff:F401"]["severity"] == "warning"
    assert rules["ruff:F821"]["severity"] == "error"
    assert {f["rule"] for f in lint_file(path)} >= {"ruff:F401", "ruff:F821"}
    out = subprocess.run([sys.executable, "-m", "weave.sdk.lint", str(path)], capture_output=True, text=True,
                         cwd=ROOT, timeout=120)
    assert out.returncode == 2 and "F821" in out.stdout


# ── componentize-py (the trial) ──────────────────────────────────────────

PURE = textwrap.dedent('''\
    from weave.sdk import node, Float


    @node(outputs={"y": "float"}, category="Test", description="x times k")
    def PyGain(x: float, k: float = Float("k", "Factor", default=2.0)) -> float:
        return (x or 0.0) * k


    @node(outputs={"total": "float"}, category="Test", description="the sum of an array")
    def PySum(values: list = None) -> float:
        return float(sum(values or []))
    ''')


@pytest.mark.skipif(shutil.which("componentize-py") is None, reason="componentize-py is not installed")
def test_a_pure_python_node_file_builds_into_a_component_that_loads(tmp_path):
    import numpy as np
    import weave_rs
    if "wasm" not in weave_rs.plugin_providers():
        pytest.skip("weave_rs without the WASM provider")
    from weave.engine.rust_document import RustDocument
    from weave.plugin import PluginHost, grant_all
    from weave.sdk.component import build
    (tmp_path / "pure.py").write_text(PURE)
    set_dir = tmp_path / "sets" / "pyc"
    (set_dir / "bin").mkdir(parents=True)
    done = build(tmp_path / "pure.py", set_dir / "bin" / "pure.wasm")
    assert done["bytes"] > 1_000_000, "CPython is inside"
    (set_dir / "weave-plugin.toml").write_text(textwrap.dedent('''\
        [plugin]
        id = "pyc"
        version = "0.1.0"
        weave = ">=0.1, <0.2"

        [[component]]
        id = "pyc.kernels"
        provider = "wasm"
        path = "bin/pure.wasm"
        contract = "weave-node 1.1"
        nodes = ["PyGain", "PySum"]
        '''))
    host = PluginHost(ask=grant_all)
    doc = host.attach(RustDocument())
    assert host.load([tmp_path / "sets"]).loaded == ["local/pyc"]
    c = doc.add("weave.core.constant")
    doc.set_param(c, "value", 2.5)
    g = doc.add("PyGain")
    doc.set_param(g, "k", 3.0)
    doc.connect(c, "out", g, "x")
    assert doc.request(g, "y") == 7.5
    a = doc.add("weave.core.constant")
    doc.set_param(a, "value", np.array([1.0, 2.0, 3.5]))
    s = doc.add("PySum")
    doc.connect(a, "out", s, "values")
    assert doc.request(s, "total") == 6.5, "an array reaches the component as a list"
