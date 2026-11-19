# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Plugin sets through the control API (``weave-control 1.1-draft``).

``plugins.load``, ``plugins.list``, ``plugins.reload`` and ``plugins.unload`` reach a
:class:`weave.plugin.PluginHost` lent to the server; ``document.reconcile``
binds ghosts; ``node.form`` gives a node's control rows with its values.
The API never grants a capability. ``plugins.pin`` keeps a person's
"always approve this build" for a WASM build by its SHA-256, in the
project's grants (D3). The draft is served only with drafts on. The
components are the SDK's ``demo-kernels`` crate, built with cargo.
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

weave_rs = pytest.importorskip("weave_rs")
if "plugins.load" not in {m["name"] for m in weave_rs.ControlServer.methods(True)}:
    pytest.skip("weave_rs without weave-control 1.1-draft", allow_module_level=True)

from weave.control import ControlClient, ControlError, LocalControl, headless_document  # noqa: E402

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


@pytest.fixture(scope="module")
def component() -> Path:
    """demo-kernels as a WASM component (D3), or a skip without the target."""
    cargo = shutil.which("cargo")
    if cargo is None:
        pytest.skip("no cargo to build demo-kernels")
    out = subprocess.run([cargo, "build", "--manifest-path", str(RUST / "plugins/demo-kernels/Cargo.toml"),
                          "-p", "demo-kernels", "--lib", "--release", "--target", "wasm32-wasip2"],
                         capture_output=True, text=True, timeout=1800, env={**os.environ, "CARGO_TARGET_DIR": str(GUESTS)})
    if out.returncode != 0:
        pytest.skip("no wasm32-wasip2 target: " + out.stderr[-300:])
    return GUESTS / "wasm32-wasip2" / "release" / "demo_kernels.wasm"


def _write_set(root: Path, set_id: str, artefact: Path, extra_caps: str = "", provider: str = "native") -> Path:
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
        {extra_caps}

        [[component]]
        id = "{set_id}.kernels"
        provider = "{provider}"
        path = "bin/{artefact.name}"
        contract = "weave-node 1.1"
        nodes = [{nodes}]
        '''))
    return d


def _local(ask=None, roots=None, drafts=True):
    from weave.plugin import PluginHost, grant_all
    host = PluginHost(ask=ask or grant_all)
    return LocalControl(headless_document(), plugins=host, plugin_roots=roots, drafts=drafts), host


def test_without_drafts_the_plugin_methods_are_not_served():
    control, _ = _local(drafts=False)
    with pytest.raises(ControlError) as e:
        control.call("plugins.load", roots=[])
    assert e.value.code == ControlError.METHOD_NOT_FOUND and "1.1-draft" in e.value.message
    assert control.call("weave.handshake")["drafts"] == []


def test_a_client_loads_a_set_places_its_kinds_and_reads_their_forms(tmp_path, library):
    sets = tmp_path / "sets"
    _write_set(sets, "demo_api", library)
    control, _ = _local()
    assert control.call("weave.handshake", revision="1.1-draft")["drafts"] == ["1.1-draft"]
    report = control.call("plugins.load", roots=[str(sets)])
    assert report["loaded"] == ["local/demo_api"], report
    listed = control.call("plugins.list")
    (s,) = listed["sets"]
    assert s["id"] == "local/demo_api" and sorted(k.split(":")[-1] for k in s["kinds"]) == KINDS
    (c,) = s["components"]
    assert (c["provider"], c["contract"], c["changed"]) == ("native", "weave-node 1.1", False)
    assert "native" in listed["providers"]

    kinds = {d["kind"] for d in control.call("graph.kinds")["kinds"]}
    assert set(KINDS) <= kinds
    src = control.call("node.add", kind="weave.core.constant", params={"value": [1.0, 2.0]})["uid"]
    gain = control.call("node.add", kind="DemoGain", params={"k": 3.0})["uid"]
    control.call("wire.connect", src=src, output="out", dst=gain, input="signal", check_types=False)
    out = control.call("node.request", uid=gain, port="out")
    assert out["value"]["data"] == [3.0, 6.0], out

    form = control.call("node.form", uid=gain)
    assert form["kind"] == "DemoGain" and any(r["name"] == "k" for r in form["controls"])
    assert form["values"]["k"] == 3.0 and form["enabled"]["k"] is True
    assert control.call("node.form", kind="DemoGain")["uid"] is None


def test_a_reload_through_the_api_swaps_the_build_and_is_not_an_undo_step(tmp_path, library):
    sets = tmp_path / "sets"
    set_dir = _write_set(sets, "demo_rl", library)
    control, _ = _local(roots=[str(sets)])
    assert control.call("plugins.load")["loaded"] == ["local/demo_rl"], "the server's roots"
    gain = control.call("node.add", kind="DemoGain", params={"k": 2.0})["uid"]
    depth = control.call("history.state")["undo_depth"]
    assert control.call("plugins.reload")["reports"] == [], "nothing changed"

    artefact = set_dir / "bin" / library.name
    new = tmp_path / "new.so"
    new.write_bytes(artefact.read_bytes() + b"\0weave-control-reload")
    os.replace(new, artefact)
    assert control.call("plugins.list")["sets"][0]["components"][0]["changed"] is True
    (report,) = control.call("plugins.reload")["reports"]
    assert (report["outcome"], report["swapped"]) == ("loaded", 1), report
    assert control.call("history.state")["undo_depth"] == depth
    assert control.call("node.describe", uid=gain)["kind"] == "DemoGain"

    artefact.write_bytes(b"not a library")
    (refused,) = control.call("plugins.reload", set="demo_rl", component="demo_rl.kernels")["reports"]
    assert refused["outcome"] == "refused" and refused["findings"]
    with pytest.raises(ControlError) as e:
        control.call("plugins.reload", set="demo_rl")
    assert e.value.code == ControlError.INVALID_PARAMS


def _rebound(control, uid):
    return [e for e in control.call("events.take")["events"] if e.get("kind") == "rebound" and e.get("uid") == uid]


def test_an_unloaded_set_takes_its_kinds_and_its_nodes_move_when_it_loads_again(tmp_path, library):
    sets = tmp_path / "sets"
    set_dir = _write_set(sets, "demo_ul", library)
    control, host = _local(roots=[str(sets)])
    assert control.call("plugins.load")["loaded"] == ["local/demo_ul"]
    src = control.call("node.add", kind="weave.core.constant", params={"value": [1.0]})["uid"]
    gain = control.call("node.add", kind="DemoGain", params={"k": 2.0})["uid"]
    control.call("wire.connect", src=src, output="out", dst=gain, input="signal", check_types=False)
    assert control.call("node.request", uid=gain, port="out")["value"]["data"] == [2.0]
    depth = control.call("history.state")["undo_depth"]

    out = control.call("plugins.unload", set="demo_ul")
    assert out == {"set": "local/demo_ul", "kinds": KINDS, "open": 1}, out
    assert control.call("plugins.list")["sets"] == []
    assert not set(KINDS) & {d["kind"] for d in control.call("graph.kinds")["kinds"]}
    with pytest.raises(ControlError):
        control.call("node.add", kind="DemoGain")
    control.call("param.set", uid=gain, name="k", value=5.0)
    assert control.call("node.request", uid=gain, port="out")["value"]["data"] == [5.0], "the open node runs on"
    with pytest.raises(ControlError) as e:
        control.call("plugins.unload", set="demo_ul")
    assert "no loaded plugin set" in e.value.message
    with pytest.raises(ControlError) as e:
        control.call("plugins.unload")
    assert e.value.code == ControlError.INVALID_PARAMS

    # A rebuilt set loads again and the open node moves to its build in place.
    artefact = set_dir / "bin" / library.name
    artefact.write_bytes(artefact.read_bytes() + b"\0weave-control-unload")
    control.call("events.take")
    assert control.call("plugins.load")["loaded"] == ["local/demo_ul"]
    assert _rebound(control, gain), "moved to the new build"
    assert control.call("node.request", uid=gain, port="out")["value"]["data"] == [5.0]
    assert control.call("node.add", kind="DemoGain")["uid"]
    assert control.call("history.state")["undo_depth"] == depth + 2, "the set and add are the only steps"


def test_a_kind_moves_to_the_set_it_was_promoted_to(tmp_path, library):
    scratch, promoted = tmp_path / "scratch", tmp_path / "promoted"
    _write_set(scratch, "scratch", library)
    _write_set(promoted, "acme_tools", library)
    control, _ = _local()
    assert control.call("plugins.load", roots=[str(scratch)])["loaded"] == ["local/scratch"]
    gain = control.call("node.add", kind="DemoGain", params={"k": 4.0})["uid"]
    clash = control.call("plugins.load", roots=[str(promoted)])
    assert clash["refused"] == ["local/acme_tools"], "one set owns a kind"
    control.call("plugins.unload", set="scratch")
    control.call("events.take")
    assert control.call("plugins.load", roots=[str(promoted)])["loaded"] == ["local/acme_tools"]
    assert _rebound(control, gain)
    (s,) = control.call("plugins.list")["sets"]
    assert s["id"] == "local/acme_tools" and "local/acme_tools:DemoGain" in s["kinds"]
    assert control.call("node.describe", uid=gain)["kind"] == "DemoGain"


def test_the_api_never_grants_a_capability(tmp_path, library):
    from weave.plugin import grant_none
    sets = tmp_path / "sets"
    _write_set(sets, "demo_net", library, 'net = ["example.org"]')
    control, _ = _local(ask=grant_none)
    report = control.call("plugins.load", roots=[str(sets)])
    assert report["refused"] == ["local/demo_net"], report
    (line,) = report["sets"]
    assert any(f["rule"] == "WL314" for f in line["findings"]), line["findings"]
    listed = control.call("plugins.list")
    assert listed["sets"] == [] and [r["id"] for r in listed["refused"]] == ["local/demo_net"]
    with pytest.raises(ControlError):
        control.call("node.add", kind="DemoGain")


def test_ghosts_bind_when_their_set_loads_and_reconcile_reports_the_rest(tmp_path, library):
    sets = tmp_path / "sets"
    _write_set(sets, "demo_gh", library)
    made = subprocess.run([sys.executable, "-c", textwrap.dedent(f'''
        import sys
        from weave.plugin import PluginHost, grant_all
        from weave.engine.rust_document import RustDocument
        host = PluginHost(ask=grant_all)
        assert host.load([{str(sets)!r}]).loaded == ["local/demo_gh"]
        doc = RustDocument()
        doc.add("DemoGain", (10.0, 20.0))
        sys.stdout.write(doc.save({{}}))
        ''')], cwd=ROOT, capture_output=True, text=True, timeout=300)
    assert made.returncode == 0, made.stderr[-3000:]
    control, _ = _local()
    loaded = control.call("session.load", text=made.stdout)
    (ghost,) = [n["uid"] for n in loaded["nodes"] if n["placeholder"]]
    assert control.call("document.reconcile") == {"bound": [], "missing": [ghost], "failed": []}
    line = control.call("plugins.load", roots=[str(sets)])["sets"][0]
    assert line["outcome"] == "loaded" and line["reconciled"] == 1
    assert control.call("document.reconcile")["missing"] == []
    assert control.call("node.describe", uid=ghost)["kind"] == "DemoGain"


def test_a_spawned_server_serves_the_draft_with_its_plugin_roots(tmp_path, library):
    sets = tmp_path / "sets"
    _write_set(sets, "demo_sp", library)
    env = dict(os.environ, PYTHONPATH=os.pathsep.join([str(ROOT), os.environ.get("PYTHONPATH", "")]))
    with ControlClient.spawn(plugins=[str(sets)], project=str(tmp_path / "proj"), grant_new=True, drafts=True,
                             env=env, cwd=str(ROOT)) as client:
        assert client.server_info["drafts"] == ["1.1-draft"]
        assert client.call("plugins.load")["loaded"] == ["local/demo_sp"]
        gain = client.call("node.add", kind="DemoGain")["uid"]
        assert client.call("node.form", uid=gain)["kind"] == "DemoGain"
    assert (tmp_path / "proj" / ".weave" / "grants.json").is_file(), "the answer is the project's"


def test_a_canvas_serves_the_draft(monkeypatch):
    pytest.importorskip("PySide6.QtWidgets", reason="Qt required")
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication
    QApplication.instance() or QApplication([])
    monkeypatch.setenv("WEAVE_RUST_UNDO", "1")
    monkeypatch.setenv("WEAVE_RUST_CANVAS", "1")
    from weave.canvas import rust_canvas
    if not rust_canvas.available():
        pytest.skip("weave_rs is not built")
    from weave.canvas.core import Canvas
    from weave.canvas.rust_control import serve_canvas
    from weave.plugin import PluginHost
    canvas = Canvas()
    control = serve_canvas(canvas, drafts=True, plugins=PluginHost())
    try:
        assert control.call("plugins.list")["sets"] == []
        assert control.call("document.reconcile") == {"bound": [], "missing": [], "failed": []}
    finally:
        control.close()
        canvas.undo_manager.clear()


def test_a_wasm_build_is_pinned_by_its_digest_and_native_code_never(tmp_path, library, component):
    """D3: "always approve this build", kept with the project's grants."""
    import hashlib
    from weave.plugin import PluginHost, grant_all
    wasm = _write_set(tmp_path / "w", "scratch_wasm", component, provider="wasm")
    native = _write_set(tmp_path / "n", "tools", library)
    host = PluginHost(ask=grant_all, project=tmp_path / "project")
    control = LocalControl(headless_document(), plugins=host, drafts=True)
    assert control.call("plugins.load", roots=[str(tmp_path / "w")])["loaded"] == ["local/scratch_wasm"]
    digest = hashlib.sha256((wasm / "bin" / component.name).read_bytes()).hexdigest()
    pin = control.call("plugins.pin", set="scratch_wasm", component="scratch_wasm.kernels", sha256=digest)
    assert pin["set"] == "local/scratch_wasm" and pin["new"] and pin["at"].endswith("Z")
    assert host.pinned("scratch_wasm", "scratch_wasm.kernels", digest)
    grants = json.loads((tmp_path / "project" / ".weave" / "grants.json").read_text())
    assert grants["sets"]["local/scratch_wasm"]["pins"][0]["sha256"] == digest
    with pytest.raises(ControlError, match="only the build approved"):
        control.call("plugins.pin", set="scratch_wasm", component="scratch_wasm.kernels", sha256="0" * 64)
    # Native code: asked about every time, never pinned.
    other = PluginHost(ask=grant_all)
    other_control = LocalControl(headless_document(), plugins=other, drafts=True)
    assert other_control.call("plugins.load", roots=[str(tmp_path / "n")])["loaded"] == ["local/tools"]
    lib_digest = hashlib.sha256((native / "bin" / library.name).read_bytes()).hexdigest()
    with pytest.raises(ControlError, match="only a WASM build"):
        other_control.call("plugins.pin", set="tools", component="tools.kernels", sha256=lib_digest)
    # Read back in a new host on the project; revocable.
    again = PluginHost(ask=grant_all, project=tmp_path / "project")
    assert [p["sha256"] for p in again.pins()] == [digest]
    assert again.unpin("scratch_wasm") == 1 and again.pins() == []
    assert PluginHost(ask=grant_all, project=tmp_path / "project").pins() == []
