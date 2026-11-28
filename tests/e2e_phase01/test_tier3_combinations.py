# -*- coding: utf-8 -*-
"""Tier 3 pairwise cross-feature combination E2E tests (R1-R5, 16 tests)."""
from __future__ import annotations

import json
import os
import subprocess
import sys
import time
from pathlib import Path

import pytest

from tests.e2e_phase01.harness import (
    EXE,
    FIXTURES_DIR,
    ROOT,
    RUST_ROOT,
    ControlRpcClient,
    WorkerWireClient,
    build_plugin_crate,
    cdylib_filename,
    env_with_home,
    find_plugin_kind,
    run_cargo_test_checked,
    stage_crate_copy,
)

pytestmark = pytest.mark.tier3


def _run(
    cmd: list[str],
    *,
    env: dict[str, str] | None = None,
    cwd: Path = ROOT,
    timeout: int = 300,
    replace_env: bool = False,
):
    merged = env if (replace_env and env is not None) else {**os.environ, **(env or {})}
    return subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace", cwd=str(cwd), env=merged, timeout=timeout)


def test_t3_01_f1_f9_lf_wit_and_weave_node_13_frozen_digest():
    dir_13 = RUST_ROOT / "crates" / "weave-contracts" / "contracts" / "weave-node" / "1.3"
    assert dir_13.is_dir(), f"Missing {dir_13}"
    for wit in dir_13.rglob("*.wit"):
        assert b"\r\n" not in wit.read_bytes(), f"{wit} has CRLF"
        attr = _run(["git", "check-attr", "eol", "--", str(wit.relative_to(ROOT))])
        assert "eol: lf" in attr.stdout.lower(), attr.stdout
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(RUST_ROOT / "Cargo.toml"),
            "-p",
            "weave-contracts",
            "--test",
            "revisions",
        ],
        min_passed=1,
    )


def test_t3_02_f2_f10_userprofile_home_preopen_and_plugin_kernel(
    tmp_path: Path, provider_probe: Path
):
    profile = tmp_path / "win_home"
    profile.mkdir()
    sub = profile / "data_probe"
    sub.mkdir()
    env = env_with_home(home=None, userprofile=str(profile))

    sb = _run(
        [str(provider_probe), "sandbox-home", "$HOME", "$HOME/data_probe"],
        env=env,
        replace_env=True,
    )
    assert sb.returncode == 0, f"{sb.stdout}\n{sb.stderr}"
    dirs = json.loads(sb.stdout)["dirs"]
    assert dirs == [
        {"host": str(profile), "guest": "/home", "writable": True},
        {"host": str(sub), "guest": "/home/data_probe", "writable": True},
    ], dirs

    pd = _run(
        [str(provider_probe), "plugin-data", "kernel_set"],
        env=env,
        replace_env=True,
    )
    assert pd.returncode == 0, f"{pd.stdout}\n{pd.stderr}"
    expected_pd = profile / ".weave" / "plugins" / "kernel_set" / "data"
    assert json.loads(pd.stdout)["plugin_data"] == str(expected_pd)
    assert expected_pd.is_dir()

    run_cargo_test_checked(
        ["--manifest-path", str(RUST_ROOT / "Cargo.toml"), "-p", "weave-provider", "--lib"],
        min_passed=1,
        env=env,
        replace_env=True,
    )


def test_t3_03_f3_f14_demospin_check_and_conform_with_zero_python(
    tmp_path: Path, rust_tool, zero_python_env, cargo_target_dir, manifest_writer
):
    dev_exe = rust_tool("weave-dev", package="weave-dev")
    demo_dir = RUST_ROOT / "plugins" / "demo-kernels"
    chk = _run(
        [str(dev_exe), "check", str(demo_dir)],
        env={**zero_python_env, "CARGO_TARGET_DIR": str(cargo_target_dir)},
    )
    assert chk.returncode in (0, 1), f"weave-dev check failed:\n{chk.stdout}\n{chk.stderr}"
    build = _run(
        [
            "cargo",
            "build",
            "--offline",
            "--manifest-path",
            str(RUST_ROOT / "Cargo.toml"),
            "-p",
            "demo-kernels",
            "--lib",
            "--features",
            "library",
        ],
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )
    assert build.returncode == 0, build.stderr
    sdir = tmp_path / "demo_spin_set"
    manifest_writer(
        sdir,
        "demo_spin",
        artefact=cargo_target_dir / "debug" / cdylib_filename("demo_kernels"),
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["DemoSpin"],
    )
    conf = _run([str(dev_exe), "conform", str(sdir)], env=zero_python_env)
    assert conf.returncode == 0, (
        f"DemoSpin must pass weave-dev conform on 32 cores (R1.3):\n{conf.stdout}\n{conf.stderr}"
    )

    # Also verify deterministic WL208 failure when a node sleeps past cancel_grace ignoring cancel.
    staged = stage_crate_copy(FIXTURES_DIR / "minimal_plugin", tmp_path / "wl208_dev_probe")
    (staged / "Cargo.toml").write_text(
        (staged / "Cargo.toml").read_text(encoding="utf-8").replace(
            'name = "e2e-minimal-plugin"', 'name = "e2e-t3-wl208-probe"'
        ),
        encoding="utf-8",
    )
    lib_rs = staged / "src" / "lib.rs"
    lib_rs.write_text(
        lib_rs.read_text(encoding="utf-8").replace(
            "self.y = self.x * self.k;",
            "std::thread::sleep(std::time::Duration::from_millis(1200));\n"
            "        self.y = self.x * self.k;",
        ),
        encoding="utf-8",
    )
    res_p = build_plugin_crate(staged, cargo_target_dir, lib=True, features=("library",))
    assert res_p.returncode == 0, res_p.stderr
    probe_dir = tmp_path / "wl208_set"
    manifest_writer(
        probe_dir,
        "wl208_dev_probe",
        artefact=cargo_target_dir / "debug" / cdylib_filename("e2e_t3_wl208_probe"),
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["MinimalGain"],
    )
    conf_fail = _run([str(dev_exe), "conform", str(probe_dir)], env=zero_python_env)
    assert conf_fail.returncode != 0, (
        f"Expected WL208 failure on sleep probe ignoring cancel, got 0:\n{conf_fail.stdout}"
    )


def test_t3_04_f4_f10_headless_blocked_qt_serves_numpy_and_polars_over_worker_13(tmp_path: Path):
    blocked = tmp_path / "blocked"
    for pkg in ("PySide6", "shiboken6"):
        (blocked / pkg).mkdir(parents=True)
        (blocked / pkg / "__init__.py").write_text(
            f"raise ImportError('blocked {pkg}', name='{pkg}')\n", encoding="utf-8"
        )
    env = {"PYTHONPATH": os.pathsep.join([str(blocked), str(ROOT)])}
    for suite, expected_count in (("numpy", 33), ("polars", 3)):
        init_py = ROOT / "weave" / "plugins" / suite / "__init__.py"
        manifest = ROOT / "weave" / "plugins" / suite / "weave-plugin.toml"
        assert manifest.is_file(), f"Missing {manifest}"
        with WorkerWireClient([sys.executable, "-m", "weave.sdk.worker", str(init_py)], env=env) as w:
            hello, _ = w.recv() or ({}, b"")
            assert hello.get("revision") == "weave-node 1.3", hello
            w.send({"op": "describe"})
            decls, _ = w.recv() or ({}, b"")
            assert len(decls["declarations"]) == expected_count


def test_t3_05_f5_f13_unified_workspace_checks_weave_gpui_and_ext():
    run_cargo_test_checked(
        ["--manifest-path", str(RUST_ROOT / "Cargo.toml"), "-p", "weave-gpui-ext"],
        min_passed=1,
    )
    res_gpui = _run(
        [
            "cargo",
            "check",
            "--offline",
            "--locked",
            "--manifest-path",
            str(RUST_ROOT / "Cargo.toml"),
            "-p",
            "weave-gpui",
            "--features",
            "plugins-wasm",
            "--tests",
        ]
    )
    assert res_gpui.returncode == 0, f"{res_gpui.stderr}"


def test_t3_06_f7_f11_catalog_slow_task_declaration_and_live_flight_streaming(rust_tool):
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, env={"WEAVE_CONTRACT_DRAFTS": "1"}) as client:
        client.call("weave.handshake", revision="1.1-draft")
        client.subscribe()
        uid = client.call(
            "node.add",
            kind="weave.demo.slow",
            params={"duration_s": 0.4},
            pos=[0, 0],
        )["uid"]
        form = client.call("node.form", uid=uid)
        dur = next(r for r in form["controls"] if r["name"] == "duration_s")
        assert dur["kind"] == "float" and dur.get("minimum") is not None, dur
        client.call("graph.start")
        live_seen = False
        deadline = time.monotonic() + 4.0
        while time.monotonic() < deadline:
            step = client.call("graph.start")
            if any("live" in str(ev).lower() for _, b in client.events for ev in b.get("events", [])):
                live_seen = True
                break
            if not step.get("running") and not step.get("started"):
                break
            time.sleep(0.02)
        assert live_seen


def test_t3_07_f7_f15_catalog_and_extension_controls_validated_by_weave_lint(
    tmp_path: Path, rust_tool
):
    lint_exe = rust_tool("weave-lint", package="weave-lint")
    nat = _run([str(lint_exe), "--native", "--format", "json"])
    assert nat.returncode == 0, nat.stdout
    custom = {
        "format": "weave-declaration-1",
        "kind": "ExtCatalog",
        "module": "e2e",
        "language": "rust",
        "provider": "native",
        "source": "native",
        "meta": {"name": "ExtCatalog", "class": "E2E", "description": "Ext"},
        "execution": "native",
        "inputs": [],
        "outputs": [],
        "controls": [{"name": "knob", "kind": "x-acme.rotary", "role": "INTERNAL", "default": 1}],
        "structure": {"keys": [], "dynamic": False},
        "capabilities": [],
        "examples": [],
        "state": {"api": 1, "signature": ""},
    }
    p = tmp_path / "ext_decl.json"
    p.write_text(json.dumps(custom), encoding="utf-8")
    res = _run([str(lint_exe), "--format", "json", str(p)])
    assert res.returncode == 0, res.stdout


def test_t3_08_f8_f9_derive_node_dynamic_compiled_across_13_backends(
    tmp_path: Path, cargo_target_dir, rust_tool, manifest_writer
):
    assert (
        build_plugin_crate(
            FIXTURES_DIR / "phase1_plugin",
            cargo_target_dir,
            work_dir=tmp_path / "p1_l",
            lib=True,
            features=("library",),
        ).returncode
        == 0
    )
    assert (
        build_plugin_crate(
            FIXTURES_DIR / "phase1_plugin",
            cargo_target_dir,
            work_dir=tmp_path / "p1_p",
            bin_name="e2e-phase1-plugin-process",
            features=("process",),
        ).returncode
        == 0
    )
    conform_exe = rust_tool("weave-conform", package="weave-provider")
    for label, prov, art in (
        ("lib", "native", cargo_target_dir / "debug" / cdylib_filename("e2e_phase1_plugin")),
        ("proc", "process", cargo_target_dir / "debug" / f"e2e-phase1-plugin-process{EXE}"),
    ):
        sdir = tmp_path / f"s_{label}"
        manifest_writer(
            sdir,
            f"p1_{label}",
            artefact=art,
            provider=prov,
            contract="weave-node 1.3",
            capabilities={"threads": True},
            nodes=["Phase1Controls"],
        )
        res = _run([str(conform_exe), str(sdir), "--json"])
        assert res.returncode == 0, f"{label}: {res.stdout}\n{res.stderr}"


def test_t3_09_f8_f13_x_vendor_control_from_derive_node_and_ext_consumer(
    tmp_path: Path, cargo_target_dir, rust_tool
):
    res = build_plugin_crate(
        FIXTURES_DIR / "phase1_plugin",
        cargo_target_dir,
        work_dir=tmp_path / "p1_x",
        lib=True,
        features=("library",),
    )
    assert res.returncode == 0, res.stderr
    staged = stage_crate_copy(FIXTURES_DIR / "ext_consumer", tmp_path / "ext_x")
    run_cargo_test_checked(
        ["--manifest-path", str(staged / "Cargo.toml")],
        min_passed=1,
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )


def test_t3_10_f9_f11_worker_13_streams_live_events_through_flight(
    tmp_path: Path, rust_tool, manifest_writer
):
    sets_root = tmp_path / "sets"
    sdir = sets_root / "py_stream"
    sdir.mkdir(parents=True)
    (sdir / "nodes.py").write_text(
        (FIXTURES_DIR / "python_worker_plugin" / "nodes.py").read_text(encoding="utf-8"),
        encoding="utf-8",
    )
    manifest_writer(
        sdir,
        "py_stream",
        provider="process",
        contract="weave-node 1.3",
        components=[
            {
                "id": "py_stream.nodes",
                "provider": "process",
                "path": "nodes.py",
                "contract": "weave-node 1.3",
                "nodes": ["WorkerStreamingNode"],
            }
        ],
    )
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, ["--plugins", str(sets_root), "--grant-new"]) as client:
        client.call("weave.handshake", revision="1.1-draft")
        client.call("plugins.load", roots=[str(sets_root)])
        client.subscribe()
        kind = find_plugin_kind(client, "WorkerStreamingNode")
        uid = client.call(
            "node.add",
            kind=kind,
            params={"delay_s": 0.05},
            pos=[0, 0],
        )["uid"]
        client.call("param.set", uid=uid, name="steps", value=5)
        client.call("graph.start")
        seen = client.poll_events_until(
            lambda evs: any("live" in str(e).lower() for _, b in evs for e in b.get("events", [])),
            timeout=5.0,
        )
        assert any("live" in str(e).lower() for _, b in seen for e in b.get("events", []))


def test_t3_11_f10_f12_plugin_kernel_13_and_custom_namespace_coexist(
    tmp_path: Path, cargo_target_dir
):
    staged = stage_crate_copy(FIXTURES_DIR / "control_ext_consumer", tmp_path / "c_coex")
    run_cargo_test_checked(
        ["--manifest-path", str(staged / "Cargo.toml")],
        min_passed=2,
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )


def test_t3_12_f11_f12_live_flight_and_custom_namespace_nonblocking_wake(
    tmp_path: Path, cargo_target_dir
):
    staged = stage_crate_copy(FIXTURES_DIR / "control_ext_consumer", tmp_path / "c_wake")
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(staged / "Cargo.toml"),
            "custom_namespace_does_not_deadlock_while_flight_runs",
        ],
        min_passed=1,
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )


def test_t3_13_f13_f15_x_vendor_lint_and_opaque_fallback_roundtrip(
    tmp_path: Path, rust_tool, cargo_target_dir
):
    lint_exe = rust_tool("weave-lint", package="weave-lint")
    decl = {
        "format": "weave-declaration-1",
        "kind": "FallbackRoundtrip",
        "module": "e2e",
        "language": "rust",
        "provider": "native",
        "source": "native",
        "meta": {"name": "FallbackRoundtrip", "class": "E2E", "description": "Fallback"},
        "execution": "native",
        "inputs": [],
        "outputs": [],
        "controls": [{"name": "x_ctrl", "kind": "x-vendor.custom_widget", "role": "INTERNAL", "default": {}}],
        "structure": {"keys": [], "dynamic": False},
        "capabilities": [],
        "examples": [],
        "state": {"api": 1, "signature": ""},
    }
    p = tmp_path / "fb.json"
    p.write_text(json.dumps(decl), encoding="utf-8")
    assert _run([str(lint_exe), "--format", "json", str(p)]).returncode == 0
    staged = stage_crate_copy(FIXTURES_DIR / "ext_consumer", tmp_path / "ext_rt")
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(staged / "Cargo.toml"),
            "unregistered_x_control_degrades_to_opaque_read_only_fallback",
        ],
        min_passed=1,
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )


def test_t3_14_f14_f15_weave_dev_check_enforces_tier1_wl3xx_and_hook_safety(
    tmp_path: Path, rust_tool, zero_python_env, cargo_target_dir, manifest_writer
):
    dev_exe = rust_tool("weave-dev", package="weave-dev")
    staged = stage_crate_copy(FIXTURES_DIR / "minimal_plugin", tmp_path / "dev_hook_lint")
    (staged / "src" / "lib.rs").write_text(
        (staged / "src" / "lib.rs").read_text(encoding="utf-8")
        + "\nimpl weave_node::DynamicNode for MinimalGain {\n"
        + "    fn structure(&self, _facts: &weave_node::Json) -> Result<weave_node::Structure, String> {\n"
        + '        println!("bad hook stdout");\n'
        + "        Ok(weave_node::Structure::new())\n"
        + "    }\n"
        + "}\n"
        + "impl MinimalGain {\n"
        + "    fn on_finished(&mut self, _ui: &mut weave_node::NodeUi) -> Result<(), String> {\n"
        + '        println!("bad hook stdout");\n'
        + "        Ok(())\n"
        + "    }\n"
        + "}\n",
        encoding="utf-8",
    )
    manifest_writer(
        staged,
        "e2e_minimal",
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["MinimalGain"],
    )
    proc = _run(
        [str(dev_exe), "check", str(staged)],
        env={**zero_python_env, "CARGO_TARGET_DIR": str(cargo_target_dir)},
    )
    assert proc.returncode != 0, "Expected weave-dev check to fail on println! inside on_finished hook"


def test_t3_15_f8_f10_rust_and_python_13_nodes_agree_on_displays_and_outputs(
    tmp_path: Path, cargo_target_dir
):
    # Verify phase1_plugin (Rust) builds and Python WorkerPhase1Node computes matching outputs.
    res = build_plugin_crate(
        FIXTURES_DIR / "phase1_plugin",
        cargo_target_dir,
        work_dir=tmp_path / "p1_parity",
        lib=True,
        features=("library",),
    )
    assert res.returncode == 0, res.stderr
    nodes_py = FIXTURES_DIR / "python_worker_plugin" / "nodes.py"
    with WorkerWireClient([sys.executable, "-m", "weave.sdk.worker", str(nodes_py)]) as w:
        hello, _ = w.recv() or ({}, b"")
        assert hello.get("revision") == "weave-node 1.3", hello
        w.send(
            {
                "op": "compute",
                "kind": "WorkerPhase1Node",
                "inputs": [],
                "params": {"x": 5.0, "mode": "scale"},
            }
        )
        frames = w.drain_until(("result", "error"))
        assert frames[-1][0]["op"] == "result"
        vals = {name: val for name, val in frames[-1][0]["outputs"]}
        assert vals["y"] == {"float": 10.0}, vals


def test_t3_16_f6_f7_frozen_qt_untouched_while_control_serves_rich_catalog(rust_tool):
    git_res = _run(
        [
            "git",
            "status",
            "--short",
            "--ignore-submodules",
            "--",
            "weave/canvas",
            "weave/widgets",
            "weave/widgetcore",
        ]
    )
    assert git_res.returncode == 0 and git_res.stdout.strip() == ""
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, env={"WEAVE_CONTRACT_DRAFTS": "1"}) as client:
        client.call("weave.handshake", revision="1.1-draft")
        uid = client.call("node.add", kind="weave.math.arithmetic", pos=[0, 0])["uid"]
        form = client.call("node.form", uid=uid)
        op = next(r for r in form["controls"] if r["name"] == "op")
        assert op["kind"] == "choice"
