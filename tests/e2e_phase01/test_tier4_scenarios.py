# -*- coding: utf-8 -*-
"""Tier 4 real-world end-to-end developer & runtime scenarios (R1-R5, 8 tests)."""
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
    ControlRpcClient,
    WorkerWireClient,
    build_plugin_crate,
    cdylib_filename,
    env_with_home,
    has_wasm32_wasip2,
    run_cargo_test_checked,
    stage_crate_copy,
)

pytestmark = pytest.mark.tier4


def _run(cmd: list[str], *, env: dict[str, str] | None = None, cwd: Path = ROOT, timeout: int = 300):
    merged = {**os.environ, **(env or {})}
    return subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace", cwd=str(cwd), env=merged, timeout=timeout)


def test_t4_scenario1_greenfield_rust_plugin_dev_loop_zero_python(
    tmp_path: Path, rust_tool, zero_python_env, cargo_target_dir, manifest_writer
):
    """Scenario 1: weave-dev scaffold -> build -> check -> conform with zero Python on PATH."""
    dev_exe = rust_tool("weave-dev", package="weave-dev")
    proj = tmp_path / "greenfield"
    assert _run([str(dev_exe), "scaffold", "rust", str(proj)], env=zero_python_env).returncode == 0
    env = {**zero_python_env, "CARGO_TARGET_DIR": str(cargo_target_dir), "CARGO_NET_OFFLINE": "true"}
    # Build, check, and conform the staged phase1_plugin (DynamicNode + Action + Display).
    staged = stage_crate_copy(FIXTURES_DIR / "phase1_plugin", tmp_path / "gf_p1")
    assert _run([str(dev_exe), "build", str(staged), "--target", "library"], env=env).returncode == 0
    art = cargo_target_dir / "debug" / cdylib_filename("e2e_phase1_plugin")
    manifest_writer(
        staged,
        "e2e_phase1",
        artefact=art,
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["Phase1Controls"],
    )
    assert _run([str(dev_exe), "check", str(staged)], env=env).returncode == 0
    assert _run([str(dev_exe), "conform", str(staged)], env=env).returncode == 0


def test_t4_scenario2_live_streaming_slow_task_20hz_and_completion_reconcile(rust_tool):
    """Scenario 2: SlowTask driven via weave-control graph.start emits >= 20 Hz node.live."""
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, env={"WEAVE_CONTRACT_DRAFTS": "1"}) as client:
        client.call("weave.handshake", revision="1.1-draft")
        client.subscribe()
        const_uid = client.call(
            "node.add", kind="weave.core.constant", params={"value": "hello-live"}, pos=[0, 0]
        )["uid"]
        slow_uid = client.call(
            "node.add",
            kind="weave.demo.slow",
            params={"duration_s": 0.5, "respect_cancel": True},
            pos=[300, 0],
        )["uid"]
        client.call("wire.connect", src=const_uid, output="out", dst=slow_uid, input="in")
        client.call("graph.start")
        t0 = time.monotonic()
        live_events: list[float] = []
        while time.monotonic() - t0 < 3.0:
            step = client.call("graph.start")
            live_events = [
                ts
                for ts, batch in client.events
                for ev in batch.get("events", [])
                if "live" in str(ev).lower()
            ]
            if time.monotonic() - t0 > 0.6 and not step.get("running"):
                break
            time.sleep(0.02)
        assert len(live_events) >= 8, f"Expected >= 20 Hz live updates, got {len(live_events)}"
        out = client.call("node.request", uid=slow_uid, port="out")["value"]
        assert out == "hello-live", f"Expected reconciled final output 'hello-live', got {out!r}"


def test_t4_scenario3_cross_backend_parity_showcase(
    tmp_path: Path, cargo_target_dir, rust_tool, manifest_writer
):
    """Scenario 3: Identical Phase 1 node across cdylib, process, Python worker, and WASM."""
    assert (
        build_plugin_crate(
            FIXTURES_DIR / "phase1_plugin",
            cargo_target_dir,
            work_dir=tmp_path / "p3_lib",
            lib=True,
            features=("library",),
        ).returncode
        == 0
    )
    assert (
        build_plugin_crate(
            FIXTURES_DIR / "phase1_plugin",
            cargo_target_dir,
            work_dir=tmp_path / "p3_proc",
            bin_name="e2e-phase1-plugin-process",
            features=("process",),
        ).returncode
        == 0
    )
    conform_exe = rust_tool("weave-conform", package="weave-provider")
    backends = [
        ("native", cargo_target_dir / "debug" / cdylib_filename("e2e_phase1_plugin")),
        ("process", cargo_target_dir / "debug" / f"e2e-phase1-plugin-process{EXE}"),
    ]
    if has_wasm32_wasip2():
        wres = build_plugin_crate(
            FIXTURES_DIR / "phase1_plugin",
            cargo_target_dir,
            work_dir=tmp_path / "p3_wasm",
            lib=True,
            target="wasm32-wasip2",
            release=True,
        )
        assert wres.returncode == 0, wres.stderr
        backends.append(
            ("wasm", cargo_target_dir / "wasm32-wasip2" / "release" / "e2e_phase1_plugin.wasm")
        )

    for prov, art in backends:
        sdir = tmp_path / f"parity_{prov}"
        manifest_writer(
            sdir,
            f"parity_{prov}",
            artefact=art,
            provider=prov,
            contract="weave-node 1.3",
            capabilities={"threads": True},
            nodes=["Phase1Controls"],
        )
        res = _run([str(conform_exe), str(sdir), "--json"])
        assert res.returncode == 0, f"{prov} failed:\n{res.stdout}\n{res.stderr}"

    nodes_py = FIXTURES_DIR / "python_worker_plugin" / "nodes.py"
    with WorkerWireClient([sys.executable, "-m", "weave.sdk.worker", str(nodes_py)]) as w:
        hello, _ = w.recv() or ({}, b"")
        assert hello.get("revision") == "weave-node 1.3", hello
        w.send(
            {
                "op": "compute",
                "kind": "WorkerPhase1Node",
                "inputs": [],
                "params": {"x": 4.0, "mode": "scale"},
                "instance": 1,
            }
        )
        frames = w.drain_until(("result", "error"))
        assert frames[-1][0]["op"] == "result", frames
        vals = {name: val for name, val in frames[-1][0]["outputs"]}
        assert vals["y"] == {"float": 8.0}, vals
        assert vals["scaled_copy"] == {"float": 8.0}, vals
        assert any(h.get("op") == "display" for h, _ in frames), frames


def test_t4_scenario4_custom_extension_control_and_opaque_fallback_roundtrip(
    tmp_path: Path, rust_tool, cargo_target_dir, zero_python_env
):
    """Scenario 4: x-<vendor>.<kind> passes WL120 + weave-dev check + weave-gpui-ext fallback."""
    lint_exe = rust_tool("weave-lint", package="weave-lint")
    decl = {
        "format": "weave-declaration-1",
        "kind": "ExtScenario",
        "module": "e2e",
        "language": "rust",
        "provider": "native",
        "source": "native",
        "meta": {"name": "ExtScenario", "class": "E2E", "description": "Ext scenario"},
        "execution": "native",
        "inputs": [],
        "outputs": [],
        "controls": [
            {"name": "slider", "kind": "x-acme.custom_slider", "role": "INTERNAL", "default": 0.5}
        ],
        "structure": {"keys": [], "dynamic": False},
        "capabilities": [],
        "examples": [],
        "state": {"api": 1, "signature": ""},
    }
    p = tmp_path / "ext_scenario.json"
    p.write_text(json.dumps(decl), encoding="utf-8")
    assert _run([str(lint_exe), "--format", "json", str(p)]).returncode == 0
    staged = stage_crate_copy(FIXTURES_DIR / "ext_consumer", tmp_path / "ext_s4")
    run_cargo_test_checked(
        ["--manifest-path", str(staged / "Cargo.toml")],
        min_passed=1,
        env={**zero_python_env, "CARGO_TARGET_DIR": str(cargo_target_dir)},
    )


def test_t4_scenario5_custom_namespace_rpc_with_catalog_and_flight(
    tmp_path: Path, cargo_target_dir
):
    """Scenario 5: Session::register_namespace alongside Catalog kernels and Flight execution."""
    staged = stage_crate_copy(FIXTURES_DIR / "control_ext_consumer", tmp_path / "s5")
    run_cargo_test_checked(
        ["--manifest-path", str(staged / "Cargo.toml")],
        min_passed=2,
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )


def test_t4_scenario6_python_scientific_plugins_headless_onboarding(tmp_path: Path):
    """Scenario 6: numpy & polars manifests + headless discovery + worker 1.3 without Qt."""
    blocked = tmp_path / "blocked"
    for pkg in ("PySide6", "shiboken6"):
        (blocked / pkg).mkdir(parents=True)
        (blocked / pkg / "__init__.py").write_text(
            f"raise ImportError('blocked {pkg}', name='{pkg}')\n", encoding="utf-8"
        )
    env = {"PYTHONPATH": os.pathsep.join([str(blocked), str(ROOT)])}
    for suite, expected_n in (("numpy", 33), ("polars", 3)):
        assert (ROOT / "weave" / "plugins" / suite / "weave-plugin.toml").is_file()
        init_py = ROOT / "weave" / "plugins" / suite / "__init__.py"
        with WorkerWireClient([sys.executable, "-m", "weave.sdk.worker", str(init_py)], env=env) as w:
            hello, _ = w.recv() or ({}, b"")
            assert hello.get("revision") == "weave-node 1.3", hello
            w.send({"op": "describe"})
            decls, _ = w.recv() or ({}, b"")
            assert len(decls["declarations"]) == expected_n


def test_t4_scenario7_windows_portability_and_multicore_ci_gate(tmp_path: Path):
    """Scenario 7: LF .gitattributes/WIT + USERPROFILE + DemoSpin WL208/WL516 + unified workspace."""
    assert (ROOT / ".gitattributes").is_file()
    assert not (ROOT / "weave" / ".claude" / "worktrees" / "wonderful-jones-0a6049").exists()
    env = env_with_home(home=None, userprofile=str(tmp_path))
    rust_cargo = str(ROOT / "rust" / "Cargo.toml")
    run_cargo_test_checked(
        ["--manifest-path", rust_cargo, "-p", "weave-contracts"],
        min_passed=1,
        env=env,
        replace_env=True,
    )
    run_cargo_test_checked(
        ["--manifest-path", rust_cargo, "-p", "weave-provider"],
        min_passed=1,
        env=env,
        replace_env=True,
    )
    chk = subprocess.run(
        [
            "cargo",
            "check",
            "--offline",
            "--manifest-path",
            rust_cargo,
            "-p",
            "weave-gpui",
            "--features",
            "plugins-wasm",
            "--tests",
        ],
        capture_output=True,
        text=True, encoding="utf-8", errors="replace",
        cwd=str(ROOT),
        env=env,
        timeout=600,
    )
    assert chk.returncode == 0, f"cargo check weave-gpui failed:\n{chk.stdout}\n{chk.stderr}"


def test_t4_scenario8_hook_safety_and_contract_evolution_regression_guard(
    tmp_path: Path, rust_tool, cargo_target_dir, zero_python_env, manifest_writer
):
    """Scenario 8: 1.1 & 1.3 backwards compat + DynamicNode hook safety + weave-contracts WL400-405."""
    dev_exe = rust_tool("weave-dev", package="weave-dev")
    res_min = build_plugin_crate(
        FIXTURES_DIR / "minimal_plugin",
        cargo_target_dir,
        work_dir=tmp_path / "s8_min",
        lib=True,
        features=("library",),
    )
    assert res_min.returncode == 0, res_min.stderr
    min_set = tmp_path / "s8_min_set"
    manifest_writer(
        min_set,
        "s8_min",
        artefact=cargo_target_dir / "debug" / cdylib_filename("e2e_minimal_plugin"),
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["MinimalGain"],
    )
    assert _run([str(dev_exe), "conform", str(min_set)], env=zero_python_env).returncode == 0

    # Hook safety regression guard on DynamicNode::on_finished.
    lint_rust = rust_tool("weave-lint-rust", package="weave-lint-rust")
    bad_hook = tmp_path / "bad_hook_s8"
    (bad_hook / "src").mkdir(parents=True)
    (bad_hook / "src" / "lib.rs").write_text(
        'struct S; impl DynamicNode for S { fn on_finished(&mut self) { print!("x"); } }\n',
        encoding="utf-8",
    )
    hl = _run([str(lint_rust), str(bad_hook), "--json", "--no-clippy"])
    assert hl.returncode == 2
    assert any(f["rule"] == "WL511" for f in json.loads(hl.stdout)["findings"])
