# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Library and child-process plugin components from Python (manifest P4).

``weave.plugin.PluginHost`` starts a set's ``native`` library and
``process`` components in ``weave_rs`` (``weave_provider::Components``);
their kinds are then kinds every ``RustDocument`` makes, a session of
them reopens with ghosts that bind on load, a reload swaps their open
nodes in place without an undo step, and a changed artefact is what
:meth:`PluginHost.changed` reports. The components are the SDK's
``demo-kernels`` crate, built here with cargo. The thread budget is
checked from Python too: a worker process holds a thread while it
computes, and Qt's pool is capped to the budget.
"""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
import textwrap
import threading
import time
from pathlib import Path

import pytest

weave_rs = pytest.importorskip("weave_rs")
if not hasattr(weave_rs, "plugin_providers"):
    pytest.skip("weave_rs without the P4 providers", allow_module_level=True)

ROOT = Path(__file__).resolve().parent.parent
RUST = ROOT / "rust"
GUESTS = RUST / "target" / "p4-guests"
# The demo-kernels cdylib under its platform name.
DEMO_LIB = {"win32": "demo_kernels.dll", "darwin": "libdemo_kernels.dylib"}.get(sys.platform, "libdemo_kernels.so")
KINDS = ["DemoCounter", "DemoFail", "DemoGain", "DemoSpin"]


def _cargo(*args: str) -> None:
    cargo = shutil.which("cargo")
    if cargo is None:
        pytest.skip("no cargo to build demo-kernels")
    out = subprocess.run([cargo, "build", "--manifest-path", str(RUST / "plugins/demo-kernels/Cargo.toml"),
                          "-p", "demo-kernels", *args], capture_output=True, text=True, timeout=1800,
                         env={**os.environ, "CARGO_TARGET_DIR": str(GUESTS)})
    assert out.returncode == 0, out.stderr[-3000:]


@pytest.fixture(scope="module")
def library() -> Path:
    _cargo("--lib", "--features", "library")
    return GUESTS / "debug" / DEMO_LIB


@pytest.fixture(scope="module")
def process() -> Path:
    _cargo("--features", "process", "--bin", "demo-kernels-process")
    return GUESTS / "debug" / ("demo-kernels-process" + (".exe" if sys.platform == "win32" else ""))


def _write_set(root: Path, set_id: str, provider: str, artefact: Path) -> Path:
    d = root / set_id
    (d / "bin").mkdir(parents=True)
    shutil.copy2(artefact, d / "bin" / artefact.name)
    nodes = ", ".join(f'"{k}"' for k in KINDS)
    (d / "weave-plugin.toml").write_text(textwrap.dedent(f'''\
        [plugin]
        id = "{set_id}"
        version = "0.1.0"
        weave = ">=0.1, <0.2"

        [capabilities]
        threads = true

        [[component]]
        id = "{set_id}.kernels"
        provider = "{provider}"
        path = "bin/{artefact.name}"
        contract = "weave-node 1.1"
        nodes = [{nodes}]
        '''))
    return d


def _host():
    from weave.plugin import PluginHost, grant_all
    return PluginHost(ask=grant_all)


def test_this_weave_starts_every_provider():
    assert set(weave_rs.plugin_providers()) >= {"python", "native", "process"}


@pytest.mark.parametrize("provider", ["native", "process"])
def test_a_component_set_loads_and_its_kinds_are_document_kinds(tmp_path, library, process, provider):
    from weave.engine.rust_document import RustDocument
    artefact = library if provider == "native" else process
    _write_set(tmp_path / "sets", f"demo_{provider}", provider, artefact)
    host = _host()
    doc = host.attach(RustDocument())
    report = host.load([tmp_path / "sets"])
    line = report.get(f"demo_{provider}")
    assert line["outcome"] == "loaded", report.summary_lines()
    assert sorted(line["kinds"]) == KINDS
    assert host.owner("DemoGain") == f"local/demo_{provider}"
    src = doc.add("weave.core.constant")
    doc.set_param(src, "value", [1.0, 2.0, 4.0])
    gain = doc.add("DemoGain", (200.0, 0.0))
    doc.set_param(gain, "k", 2.5)
    doc.connect(src, "out", gain, "signal")
    assert list(doc.request(gain, "out")) == [2.5, 5.0, 10.0]
    kinds = dict(weave_rs.plugin_kinds())
    assert "DemoGain" in kinds and '"provider"' in kinds["DemoGain"]


def test_a_session_of_plugin_kinds_reopens_with_ghosts_that_bind_on_load(tmp_path, library):
    from weave.engine.rust_document import RustDocument
    # Made where the set is installed (another process).
    sets = tmp_path / "sets"
    _write_set(sets, "demo_lib", "native", library)
    make = textwrap.dedent(f'''
        import sys
        from weave.plugin import PluginHost, grant_all
        from weave.engine.rust_document import RustDocument
        host = PluginHost(ask=grant_all)
        assert host.load([{str(sets)!r}]).loaded == ["local/demo_lib"]
        doc = RustDocument()
        g = doc.add("DemoGain", (10.0, 20.0))
        doc.set_param(g, "k", 4.0)
        sys.stdout.write(doc.save({{}}))
        ''')
    made = subprocess.run([sys.executable, "-c", make], cwd=ROOT, capture_output=True, text=True, timeout=300)
    assert made.returncode == 0, made.stderr[-3000:]
    session = made.stdout

    doc = RustDocument()
    loaded = doc.load(session)
    assert [n["placeholder"] for n in loaded["nodes"]] == [True]
    assert doc.save(loaded["sections"]) == session, "a ghost saves back unchanged"
    host = _host()
    host.attach(doc)
    line = host.load([sets]).get("demo_lib")
    assert line["outcome"] == "loaded" and line["reconciled"] == 1
    assert doc.placeholders() == []
    assert doc.save(loaded["sections"]) == session, "and it saves as it was made"


def test_a_reload_swaps_open_nodes_in_place_and_is_not_an_undo_step(tmp_path, library):
    from weave.engine.rust_document import RustDocument
    sets = tmp_path / "sets"
    set_dir = _write_set(sets, "demo_rl", "native", library)
    host = _host()
    doc = host.attach(RustDocument())
    assert host.load([sets]).loaded == ["local/demo_rl"]
    src = doc.add("weave.core.constant")
    doc.set_param(src, "value", [1.0, 3.0])
    gain = doc.add("DemoGain")
    doc.connect(src, "out", gain, "signal")
    doc.set_param(gain, "k", 3.0)
    assert list(doc.request(gain, "out")) == [3.0, 9.0]
    assert host.changed() == []
    generation, revision = doc._doc.generation, doc._doc.revision

    # A new build: the same code with a different digest (a shared library
    # loads with bytes after its end), copied over the running one.
    artefact = set_dir / "bin" / library.name
    new = tmp_path / "new.so"
    new.write_bytes(artefact.read_bytes() + b"\0weave-reload-test")
    os.replace(new, artefact)
    assert host.changed() == [("local/demo_rl", "demo_rl.kernels")]
    reports = host.reload_changed()
    assert [r["outcome"] for r in reports] == ["loaded"], reports
    assert reports[0]["swapped"] == 1
    assert host.changed() == []
    assert list(doc.request(gain, "out")) == [3.0, 9.0], "the node kept its params and wires"
    # Not an undo step, not a change of content.
    assert (doc._doc.generation, doc._doc.revision) == (generation, revision)
    # Undo takes the edits back and redo makes the node again, on the new
    # build.
    while doc.undo():
        pass
    assert doc.placeholders() == [] and not doc._doc.can_undo
    while doc.redo():
        pass
    assert list(doc.request(gain, "out")) == [3.0, 9.0]

    # A broken build is refused, and the running one stays.
    artefact.write_bytes(b"not a library")
    report = host.reload("demo_rl", "demo_rl.kernels")
    assert report["outcome"] == "refused" and report["findings"], report
    doc.set_param(gain, "k", 5.0)
    assert reports[0]["millis"] < 2000
    assert list(doc.request(gain, "out")) == [5.0, 15.0]


def test_a_worker_process_holds_a_thread_of_the_budget():
    from weave.engine import budget
    from weave.engine.process_pool import run_in_process
    seen = []
    done = threading.Event()

    def watch():
        while not done.is_set():
            seen.append(budget.snapshot()["reserved"])
            time.sleep(0.002)

    t = threading.Thread(target=watch)
    t.start()
    try:
        assert run_in_process(_sleep_and_return, {"x": 7}) == 7
    finally:
        done.set()
        t.join()
    assert max(seen) >= 1, "reserved while the worker computed"
    assert budget.snapshot()["reserved"] == 0


def _sleep_and_return(inputs):
    time.sleep(0.3)
    return inputs["x"]


def test_qt_s_pool_is_capped_to_the_budget():
    pytest.importorskip("PySide6.QtCore")
    from PySide6.QtCore import QThreadPool
    from weave.engine import budget
    pool = QThreadPool.globalInstance()
    before = pool.maxThreadCount()
    try:
        pool.setMaxThreadCount(budget.total() * 3)
        assert budget.cap_qt_pool() == budget.total()
    finally:
        pool.setMaxThreadCount(before)
