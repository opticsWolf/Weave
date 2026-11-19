# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Plugin kinds on the canvas, and the reload watcher (manifest P9).

A kind from a library, process or WASM component has no Python class; a
load gives it one (``weave.plugin.component_kinds``): a ``NodeDef`` from its
declaration whose compute runs ``weave_rs.PluginKernel``. The canvas places
it like any node; a watcher reloads a changed build and the node computes
on it next. The component is the SDK's ``demo-kernels``, built with cargo.
"""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
import textwrap
from pathlib import Path

import pytest

weave_rs = pytest.importorskip("weave_rs")
if not hasattr(weave_rs, "PluginKernel"):
    pytest.skip("weave_rs without plugin kernels for Python", allow_module_level=True)

ROOT = Path(__file__).resolve().parent.parent
RUST = ROOT / "rust"
GUESTS = RUST / "target" / "p4-guests"
# The demo-kernels cdylib under its platform name.
DEMO_LIB = {"win32": "demo_kernels.dll", "darwin": "libdemo_kernels.dylib"}.get(sys.platform, "libdemo_kernels.so")
KINDS = ["DemoCounter", "DemoFail", "DemoGain", "DemoSpin"]


@pytest.fixture(scope="module")
def library() -> Path:
    cargo = shutil.which("cargo")
    if cargo is None:
        pytest.skip("no cargo to build demo-kernels")
    out = subprocess.run([cargo, "build", "--manifest-path", str(RUST / "plugins/demo-kernels/Cargo.toml"),
                          "-p", "demo-kernels", "--lib", "--features", "library"], capture_output=True, text=True,
                         timeout=1800, env={**os.environ, "CARGO_TARGET_DIR": str(GUESTS)})
    assert out.returncode == 0, out.stderr[-3000:]
    return GUESTS / "debug" / DEMO_LIB


def _write_set(root: Path, set_id: str, artefact: Path) -> Path:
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
        provider = "native"
        path = "bin/{artefact.name}"
        contract = "weave-node 1.1"
        nodes = [{nodes}]
        '''))
    return d


@pytest.fixture
def loaded(tmp_path, library):
    from weave.plugin import PluginHost, grant_all
    set_dir = _write_set(tmp_path / "sets", "demo_cv", library)
    host = PluginHost(ask=grant_all)
    assert host.load([tmp_path / "sets"]).loaded == ["local/demo_cv"]
    yield host, set_dir
    host.unload("demo_cv")


def test_a_component_kind_gets_a_class_from_its_declaration(loaded):
    import numpy as np
    from weave.plugin.component_kinds import component_kind_names, definition_of_kind
    from weave.registry import NODE_REGISTRY
    assert set(KINDS) <= set(component_kind_names())
    assert NODE_REGISTRY.get_node_class("DemoGain") is not None, "placeable: the registry has it"
    defn = definition_of_kind("DemoGain")
    assert [p.name for p in defn.inputs] == ["signal"] and [p.name for p in defn.outputs] == ["out"]
    assert defn.control("k") is not None, "the declaration's control"
    out = defn().compute({"signal": np.array([1.0, 2.0]), "k": 3.0}, None)
    assert list(out["out"]) == [3.0, 6.0], "computed by the plugin kernel"
    # State round-trips through the node (DemoCounter keeps a total).
    counter = definition_of_kind("DemoCounter")()
    counter.compute({"x": 2.0}, None)
    assert counter.compute({"x": 3.0}, None)["total"] == 5.0
    again = definition_of_kind("DemoCounter")()
    again.set_state(counter.get_state())
    assert again.compute({"x": 1.0}, None)["total"] == 6.0


def test_unloading_a_set_takes_its_classes_away(tmp_path, library):
    from weave.plugin import PluginHost, grant_all
    from weave.registry import NODE_REGISTRY
    _write_set(tmp_path / "sets", "demo_gone", library)
    host = PluginHost(ask=grant_all)
    assert host.load([tmp_path / "sets"]).loaded == ["local/demo_gone"]
    assert NODE_REGISTRY.get_node_class("DemoGain") is not None
    host.unload("demo_gone")
    assert NODE_REGISTRY.get_node_class("DemoGain") is None


def _canvas():
    pytest.importorskip("PySide6.QtWidgets", reason="Qt required")
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication
    app = QApplication.instance() or QApplication([])
    from weave.canvas.core import Canvas
    return app, Canvas()


def _process(app, rounds=20):
    for _ in range(rounds):
        app.processEvents()


def test_the_canvas_places_a_plugin_kind_and_the_watcher_reloads_it(loaded):
    import numpy as np
    from weave.canvas.plugin_watch import watch_plugins
    from weave.node import BaseControlNode
    from weave.node.port_utils import ConnectionFactory
    from weave.registry import NODE_REGISTRY
    host, set_dir = loaded
    app, canvas = _canvas()

    class ArraySource(BaseControlNode):
        def __init__(self):
            super().__init__("Source")
            self.add_output("out", datatype="ndarray")

        def compute(self, inputs):
            return {"out": np.array([1.0, 2.0, 4.0])}

    src = ArraySource()
    gain = NODE_REGISTRY.get_node_class("DemoGain")()
    canvas.add_node(src, (0, 0))
    canvas.add_node(gain, (300, 0))
    assert ConnectionFactory.create(canvas, src.outputs[0], gain.inputs[0]) is not None
    _process(app)
    assert list(gain.request_data("out")) == [2.0, 4.0, 8.0], "k defaults to 2"

    watcher = watch_plugins(canvas, host, interval_ms=10)
    try:
        assert watcher.tick() == [], "nothing changed"
        artefact = set_dir / "bin" / DEMO_LIB
        new = set_dir / "bin" / "new.so"
        new.write_bytes(artefact.read_bytes() + b"\0weave-canvas-reload")
        os.replace(new, artefact)
        reports = watcher.tick()
        assert [r["outcome"] for r in reports] == ["loaded"], reports
        _process(app)
        assert list(gain.request_data("out")) == [2.0, 4.0, 8.0], "computed again, on the new build"
    finally:
        watcher.stop()
