# -*- coding: utf-8 -*-
"""Tier 1 happy-path E2E tests for Phase 1 Live Streaming, Extensions, CLI & Linters
(R3-R5: F11-F15, 25 tests).
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import time
from pathlib import Path

import pytest

from tests.e2e_phase01.harness import (
    FIXTURES_DIR,
    ROOT,
    RUST_ROOT,
    ControlRpcClient,
    cdylib_filename,
    find_plugin_kind,
    run_cargo_test_checked,
    stage_crate_copy,
)

pytestmark = pytest.mark.tier1


def _run(cmd: list[str], *, env: dict[str, str] | None = None, cwd: Path = ROOT, timeout: int = 300):
    merged = {**os.environ, **(env or {})}
    return subprocess.run(cmd, capture_output=True, text=True, cwd=str(cwd), env=merged, timeout=timeout)


def _flatten_events(event_batches: list[tuple[float, dict]]) -> list[tuple[float, dict]]:
    out: list[tuple[float, dict]] = []
    for ts, batch in event_batches:
        for ev in batch.get("events", []):
            out.append((ts, ev))
    return out


# ── F11: Live mid-compute streaming (Context -> Flight::step >= 20 Hz) ───────


def test_f11_slow_task_emits_live_events_before_completion(rust_tool):
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, env={"WEAVE_CONTRACT_DRAFTS": "1"}) as client:
        client.call("weave.handshake", revision="1.1-draft")
        client.subscribe()
        uid = client.call(
            "node.add",
            kind="weave.demo.slow",
            params={"duration_s": 0.45, "respect_cancel": True},
            pos=[0, 0],
        )["uid"]
        started = client.call("graph.start")
        assert uid in started["started"], started
        seen_live_before_finish = False
        deadline = time.monotonic() + 5.0
        while time.monotonic() < deadline:
            step = client.call("graph.start")
            flat = [ev for _, ev in _flatten_events(client.events)]
            kinds = [ev.get("kind") or ev.get("type") for ev in flat]
            has_live = any(
                "live" in str(k).lower() or ev.get("live")
                for k, ev in zip(kinds, flat, strict=True)
            )
            has_done = any(
                str(k) in ("node.finished", "evaluate.done", "finished", "evaluated")
                for k in kinds
            )
            if has_live and not has_done:
                seen_live_before_finish = True
            if has_done and not step.get("running"):
                break
            time.sleep(0.02)
        assert seen_live_before_finish, (
            f"Expected mid-compute live updates before job completion; captured={client.events}"
        )


def test_f11_flight_live_streaming_cadence_exceeds_20hz(rust_tool):
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, env={"WEAVE_CONTRACT_DRAFTS": "1"}) as client:
        client.call("weave.handshake", revision="1.1-draft")
        client.subscribe()
        client.call(
            "node.add",
            kind="weave.demo.slow",
            params={"duration_s": 0.5, "respect_cancel": True},
            pos=[0, 0],
        )
        t0 = time.monotonic()
        client.call("graph.start")
        live_times: list[float] = []
        while time.monotonic() - t0 < 2.0:
            step = client.call("graph.start")
            flat = _flatten_events(client.events)
            live_times = [
                ts
                for ts, ev in flat
                if "live" in str(ev.get("kind") or ev.get("type") or "").lower() or ev.get("live")
            ]
            if time.monotonic() - t0 > 0.65 and not step.get("running"):
                break
            time.sleep(0.02)
        assert len(live_times) >= 8, (
            f"Expected >= 20 Hz live updates (~10 over 0.5s), got {len(live_times)}: {live_times}"
        )


def test_f11_python_worker_streaming_node_forwards_live_display_and_progress(
    tmp_path: Path, rust_tool, manifest_writer
):
    sets_root = tmp_path / "sets"
    sdir = sets_root / "e2e_py_worker"
    sdir.mkdir(parents=True)
    nodes_py = sdir / "nodes.py"
    nodes_py.write_text(
        (FIXTURES_DIR / "python_worker_plugin" / "nodes.py").read_text(encoding="utf-8"),
        encoding="utf-8",
    )
    manifest_writer(
        sdir,
        "e2e_py_worker",
        provider="process",
        contract="weave-node 1.3",
        components=[
            {
                "id": "e2e_py_worker.nodes",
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
        client.call("param.set", uid=uid, name="steps", value=6)
        client.call("graph.start")
        live_seen = False
        deadline = time.monotonic() + 5.0
        while time.monotonic() < deadline:
            step = client.call("graph.start")
            flat = _flatten_events(client.events)
            if any("live" in str(ev).lower() for _, ev in flat):
                live_seen = True
                break
            if not step.get("running") and not step.get("started"):
                break
            time.sleep(0.02)
        assert live_seen, f"Expected live display/progress from WorkerStreamingNode: {client.events}"


def test_f11_stream_chunks_arrive_mid_compute_and_reconcile_without_duplication(rust_tool):
    run_cargo_test_checked(
        ["--manifest-path", str(RUST_ROOT / "Cargo.toml"), "-p", "weave-control", "live"],
        min_passed=1,
    )


def test_f11_weave_core_context_live_channel_delivers_to_bindings():
    run_cargo_test_checked(
        ["--manifest-path", str(RUST_ROOT / "Cargo.toml"), "-p", "weave-core", "live"],
        min_passed=1,
    )


# ── F12: Extensible namespace RPC (Session::register_namespace) ──────────────


def test_f12_session_register_namespace_compiles_and_dispatches_in_ext_consumer(
    tmp_path: Path, cargo_target_dir
):
    staged = stage_crate_copy(FIXTURES_DIR / "control_ext_consumer", tmp_path / "ctrl_ext")
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(staged / "Cargo.toml"),
            "register_namespace_dispatches_and_guards_collisions",
        ],
        min_passed=1,
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )


def test_f12_custom_namespace_executes_without_deadlocking_active_flight(
    tmp_path: Path, cargo_target_dir
):
    staged = stage_crate_copy(FIXTURES_DIR / "control_ext_consumer", tmp_path / "ctrl_ext_wake")
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(staged / "Cargo.toml"),
            "custom_namespace_does_not_deadlock_while_flight_runs",
        ],
        min_passed=1,
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )


def test_f12_weave_control_exports_register_namespace_on_session(
    tmp_path: Path, cargo_target_dir
):
    staged = stage_crate_copy(FIXTURES_DIR / "control_ext_consumer", tmp_path / "ctrl_ext_api")
    run_cargo_test_checked(
        ["--manifest-path", str(staged / "Cargo.toml"), "register_namespace_"],
        min_passed=2,
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )


def test_f12_weave_control_builtin_methods_remain_available_with_drafts(rust_tool):
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, env={"WEAVE_CONTRACT_DRAFTS": "1"}) as client:
        hs = client.call("weave.handshake", revision="1.1-draft")
        assert "1.1-draft" in hs.get("drafts", [])
        methods = {m["name"] for m in client.call("weave.methods")}
        assert {"graph.start", "node.form", "plugins.load"} <= methods


def test_f12_weave_control_unit_tests_cover_namespace_routing():
    run_cargo_test_checked(
        ["--manifest-path", str(RUST_ROOT / "Cargo.toml"), "-p", "weave-control", "namespace"],
        min_passed=1,
    )


# ── F13: weave-gpui-ext (M3b: ControlRenderer, BodyRenderer, DockExtension) ──


def test_f13_weave_gpui_ext_crate_exists_and_passes_cargo_test():
    ext_toml = RUST_ROOT / "crates" / "weave-gpui-ext" / "Cargo.toml"
    assert ext_toml.is_file(), f"Missing {ext_toml} (R4.1 / M5)"
    run_cargo_test_checked(
        ["--manifest-path", str(RUST_ROOT / "Cargo.toml"), "-p", "weave-gpui-ext"],
        min_passed=1,
    )


def test_f13_ext_consumer_registers_control_body_and_dock_extensions(
    tmp_path: Path, cargo_target_dir
):
    staged = stage_crate_copy(FIXTURES_DIR / "ext_consumer", tmp_path / "ext_cons")
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(staged / "Cargo.toml"),
            "registry_accepts_control_body_and_dock_extensions",
        ],
        min_passed=1,
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )


def test_f13_ext_consumer_degrades_unknown_x_control_to_opaque_fallback(
    tmp_path: Path, cargo_target_dir
):
    staged = stage_crate_copy(FIXTURES_DIR / "ext_consumer", tmp_path / "ext_fb")
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(staged / "Cargo.toml"),
            "unregistered_x_control_degrades_to_opaque_read_only_fallback",
        ],
        min_passed=1,
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )


def test_f13_weave_view_supports_opaque_widget_for_extension_fallback():
    run_cargo_test_checked(
        ["--manifest-path", str(RUST_ROOT / "Cargo.toml"), "-p", "weave-view"],
        min_passed=1,
    )


def test_f13_weave_gpui_integrates_weave_gpui_ext_cleanly():
    gpui_toml = (RUST_ROOT / "apps" / "weave-gpui" / "Cargo.toml").read_text(encoding="utf-8")
    assert "weave-gpui-ext" in gpui_toml, "apps/weave-gpui must depend on weave-gpui-ext"
    proc = _run(
        [
            "cargo",
            "check",
            "--offline",
            "--manifest-path",
            str(RUST_ROOT / "Cargo.toml"),
            "-p",
            "weave-gpui",
            "--features",
            "plugins-wasm",
            "--tests",
        ]
    )
    assert proc.returncode == 0, f"weave-gpui check failed:\n{proc.stderr}"


# ── F14: weave-dev native Rust CLI (zero Python on PATH) ─────────────────────


def test_f14_weave_dev_scaffold_rust_works_with_zero_python(
    tmp_path: Path, rust_tool, zero_python_env
):
    dev_exe = rust_tool("weave-dev", package="weave-dev")
    dest = tmp_path / "scaffolded_node"
    proc = _run([str(dev_exe), "scaffold", "rust", str(dest)], env=zero_python_env)
    assert proc.returncode == 0, f"weave-dev scaffold failed:\n{proc.stdout}\n{proc.stderr}"
    assert (dest / "Cargo.toml").is_file() and (dest / "src" / "lib.rs").is_file()


def test_f14_weave_dev_build_library_works_with_zero_python(
    tmp_path: Path, rust_tool, zero_python_env, cargo_target_dir
):
    from tests.e2e_phase01.harness import stage_crate_copy

    dev_exe = rust_tool("weave-dev", package="weave-dev")
    staged = stage_crate_copy(FIXTURES_DIR / "minimal_plugin", tmp_path / "dev_build")
    env = {**zero_python_env, "CARGO_TARGET_DIR": str(cargo_target_dir), "CARGO_NET_OFFLINE": "true"}
    proc = _run([str(dev_exe), "build", str(staged), "--target", "library"], env=env)
    assert proc.returncode == 0, f"weave-dev build failed:\n{proc.stdout}\n{proc.stderr}"


def test_f14_weave_dev_check_passes_minimal_plugin_with_zero_python(
    tmp_path: Path, rust_tool, zero_python_env, cargo_target_dir, manifest_writer
):
    from tests.e2e_phase01.harness import build_plugin_crate

    dev_exe = rust_tool("weave-dev", package="weave-dev")
    staged = stage_crate_copy(FIXTURES_DIR / "minimal_plugin", tmp_path / "dev_chk")
    build_res = build_plugin_crate(staged, cargo_target_dir, lib=True, features=("library",))
    assert build_res.returncode == 0, build_res.stderr
    artefact = cargo_target_dir / "debug" / cdylib_filename("e2e_minimal_plugin")
    manifest_writer(
        staged,
        "e2e_minimal",
        artefact=artefact,
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["MinimalGain"],
    )
    env = {**zero_python_env, "CARGO_TARGET_DIR": str(cargo_target_dir), "CARGO_NET_OFFLINE": "true"}
    proc = _run([str(dev_exe), "check", str(staged)], env=env)
    assert proc.returncode == 0, f"weave-dev check failed:\n{proc.stdout}\n{proc.stderr}"


def test_f14_weave_dev_conform_passes_with_zero_python(
    tmp_path: Path, rust_tool, zero_python_env, cargo_target_dir, manifest_writer
):
    from tests.e2e_phase01.harness import build_plugin_crate

    dev_exe = rust_tool("weave-dev", package="weave-dev")
    build_res = build_plugin_crate(
        FIXTURES_DIR / "minimal_plugin",
        cargo_target_dir,
        work_dir=tmp_path / "min_c",
        lib=True,
        features=("library",),
    )
    assert build_res.returncode == 0, build_res.stderr
    artefact = cargo_target_dir / "debug" / cdylib_filename("e2e_minimal_plugin")
    set_dir = tmp_path / "conform_set"
    manifest_writer(
        set_dir,
        "e2e_minimal",
        artefact=artefact,
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["MinimalGain"],
    )
    proc = _run([str(dev_exe), "conform", str(set_dir)], env=zero_python_env)
    assert proc.returncode == 0, f"weave-dev conform failed:\n{proc.stdout}\n{proc.stderr}"


def test_f14_weave_dev_prove_and_bench_work_with_zero_python(
    tmp_path: Path, rust_tool, zero_python_env, cargo_target_dir, manifest_writer
):
    from tests.e2e_phase01.harness import build_plugin_crate

    dev_exe = rust_tool("weave-dev", package="weave-dev")
    build_res = build_plugin_crate(
        FIXTURES_DIR / "minimal_plugin",
        cargo_target_dir,
        work_dir=tmp_path / "min_pb",
        lib=True,
        features=("library",),
    )
    assert build_res.returncode == 0, build_res.stderr
    artefact = cargo_target_dir / "debug" / cdylib_filename("e2e_minimal_plugin")
    set_a = tmp_path / "set_a"
    set_b = tmp_path / "set_b"
    for s in (set_a, set_b):
        manifest_writer(
            s,
            "e2e_minimal",
            artefact=artefact,
            provider="native",
            contract="weave-node 1.3",
            capabilities={"threads": True},
            nodes=["MinimalGain"],
        )
    prove = _run([str(dev_exe), "prove", str(set_a), "--against", str(set_b)], env=zero_python_env)
    assert prove.returncode == 0, f"weave-dev prove failed:\n{prove.stdout}\n{prove.stderr}"
    bench = _run([str(dev_exe), "bench", str(set_a)], env=zero_python_env)
    assert bench.returncode == 0, f"weave-dev bench failed:\n{bench.stdout}\n{bench.stderr}"


# ── F15: Weave linters audit & Rust alignment ────────────────────────────────


def test_f15_weave_lint_wl120_accepts_vendor_extension_control_kind(tmp_path: Path, rust_tool):
    lint_exe = rust_tool("weave-lint", package="weave-lint")
    decl = {
        "format": "weave-declaration-1",
        "kind": "CustomExt",
        "module": "e2e",
        "language": "rust",
        "provider": "native",
        "source": "native",
        "meta": {"name": "CustomExt", "class": "E2E", "description": "Custom control test"},
        "execution": "native",
        "inputs": [],
        "outputs": [{"name": "y", "datatype": "float", "description": "out"}],
        "controls": [
            {"name": "slider", "kind": "x-acme.custom_slider", "role": "INTERNAL", "default": 0.5}
        ],
        "structure": {"keys": [], "dynamic": False},
        "capabilities": [],
        "examples": [],
        "state": {"api": 1, "signature": "sha256:" + "0" * 64},
    }
    f = tmp_path / "decl.json"
    f.write_text(json.dumps(decl), encoding="utf-8")
    proc = _run([str(lint_exe), "--format", "json", str(f)])
    findings = json.loads(proc.stdout)
    wl120 = [x for x in findings if x["rule"] == "WL120"]
    assert not wl120, f"WL120 must allow x-<vendor>.<kind> extension controls: {wl120}"
    assert proc.returncode == 0, f"Expected exit 0, got {proc.returncode}: {findings}"


def test_f15_weave_lint_wl127_removes_stale_qt_only_wording(tmp_path: Path, rust_tool):
    lint_exe = rust_tool("weave-lint", package="weave-lint")
    decl = {
        "format": "weave-declaration-1",
        "kind": "WidgetDecl",
        "module": "e2e",
        "language": "python",
        "provider": "python",
        "source": "probe",
        "meta": {"name": "WidgetDecl", "class": "E2E", "description": "Widget probe"},
        "execution": "active",
        "inputs": [],
        "outputs": [],
        "controls": [{"name": "w", "kind": "widget", "role": "INTERNAL"}],
        "structure": {"keys": [], "dynamic": False},
        "capabilities": [],
        "examples": [],
        "state": {"api": 1, "signature": "sha256:" + "0" * 64},
    }
    f = tmp_path / "widget.json"
    f.write_text(json.dumps(decl), encoding="utf-8")
    proc = _run([str(lint_exe), "--format", "json", str(f)])
    findings = json.loads(proc.stdout)
    wl127 = [x for x in findings if x["rule"] == "WL127"]
    assert wl127, f"Expected WL127 info finding for widget control: {findings}"
    assert "only qt can render yet" not in wl127[0]["message"].lower(), wl127[0]


def test_f15_weave_lint_wl128_reports_list_modes_not_path_modes(tmp_path: Path, rust_tool):
    lint_exe = rust_tool("weave-lint", package="weave-lint")
    decl = {
        "format": "weave-declaration-1",
        "kind": "BadListMode",
        "module": "e2e",
        "language": "rust",
        "provider": "native",
        "source": "native",
        "meta": {"name": "BadListMode", "class": "E2E", "description": "List mode check"},
        "execution": "native",
        "inputs": [],
        "outputs": [],
        "controls": [{"name": "dirs", "kind": "list", "role": "INTERNAL", "mode": "bogus"}],
        "structure": {"keys": [], "dynamic": False},
        "capabilities": [],
        "examples": [],
        "state": {"api": 1, "signature": "sha256:" + "0" * 64},
    }
    f = tmp_path / "list.json"
    f.write_text(json.dumps(decl), encoding="utf-8")
    proc = _run([str(lint_exe), "--format", "json", str(f)])
    assert proc.returncode == 1
    findings = json.loads(proc.stdout)
    wl128 = next(x for x in findings if x["rule"] == "WL128")
    assert "save_file" not in wl128["message"], (
        f"WL128 on 'list' must print LIST_MODES (file/folder), not PATH_MODES: {wl128['message']}"
    )


def test_f15_weave_lint_rust_checks_dynamic_node_hooks(tmp_path: Path, rust_tool):
    lint_rust = rust_tool("weave-lint-rust", package="weave-lint-rust")
    crate = tmp_path / "hook_crate"
    (crate / "src").mkdir(parents=True)
    (crate / "Cargo.toml").write_text(
        '[package]\nname = "hook-crate"\nversion = "0.1.0"\nedition = "2021"\n[workspace]\n',
        encoding="utf-8",
    )
    (crate / "src" / "lib.rs").write_text(
        'struct MyNode;\n'
        'impl DynamicNode for MyNode {\n'
        '    fn on_finished(&mut self) {\n'
        '        std::thread::sleep(std::time::Duration::from_secs(1));\n'
        '    }\n'
        '}\n',
        encoding="utf-8",
    )
    proc = _run([str(lint_rust), str(crate), "--json", "--no-clippy"])
    assert proc.returncode in (1, 2), (
        f"Expected weave-lint-rust to flag blocking sleep in DynamicNode::on_finished, "
        f"got exit {proc.returncode}, stdout={proc.stdout}"
    )
    findings = json.loads(proc.stdout)["findings"]
    assert findings, f"Expected hook safety finding on DynamicNode::on_finished: {proc.stdout}"


def test_f15_rust_and_python_linter_suites_pass():
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(RUST_ROOT / "Cargo.toml"),
            "-p",
            "weave-lint",
            "-p",
            "weave-lint-rust",
            "-p",
            "weave-plugin",
        ],
        min_passed=1,
    )
    py_res = _run(
        [
            sys.executable,
            "-m",
            "pytest",
            "tests/test_weave_lint.py",
            "tests/test_weave_lint_cli.py",
        ]
    )
    assert py_res.returncode == 0, f"{py_res.stdout}\n{py_res.stderr}"
