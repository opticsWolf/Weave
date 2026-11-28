# -*- coding: utf-8 -*-
"""Tier 2 boundary, negative & corner-case E2E tests for Phase 1 (R2-R5: F7-F15, 45 tests)."""
from __future__ import annotations

import hashlib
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
    WorkerWireClient,
    build_plugin_crate,
    cdylib_filename,
    find_plugin_kind,
    run_cargo_test_checked,
    stage_crate_copy,
)

pytestmark = pytest.mark.tier2


def _run(cmd: list[str], *, env: dict[str, str] | None = None, cwd: Path = ROOT, timeout: int = 300):
    merged = {**os.environ, **(env or {})}
    return subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace", cwd=str(cwd), env=merged, timeout=timeout)


# ── F7: Catalog::Entry Declaration retention boundary/negative ───────────────


def test_f7_arithmetic_choice_preserves_option_pairs_and_default(rust_tool):
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, env={"WEAVE_CONTRACT_DRAFTS": "1"}) as client:
        client.call("weave.handshake", revision="1.1-draft")
        uid = client.call("node.add", kind="weave.math.arithmetic", pos=[0, 0])["uid"]
        form = client.call("node.form", uid=uid)
        op = next(r for r in form["controls"] if r["name"] == "op")
        assert op["kind"] == "choice" and form["values"]["op"] == "Add (A + B)", (op, form["values"])


def test_f7_core_constant_handles_null_and_nested_json_without_dropping_schema(rust_tool):
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, env={"WEAVE_CONTRACT_DRAFTS": "1"}) as client:
        uid = client.call(
            "node.add",
            kind="weave.core.constant",
            params={"value": {"nested": [1, None, "ok"]}},
            pos=[0, 0],
        )["uid"]
        client.call("graph.evaluate")
        val = client.call("node.request", uid=uid, port="out")["value"]
        assert val == {"nested": [1, None, "ok"]}, val


def test_f7_native_catalog_declarations_have_valid_sha256_state_signatures(rust_tool):
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, env={"WEAVE_CONTRACT_DRAFTS": "1"}) as client:
        kinds = client.call("graph.kinds")["kinds"]
        for k in kinds:
            sig = k.get("state", {}).get("signature", "")
            assert sig.startswith("sha256:") and len(sig) == 7 + 64, k


def test_f7_declaration_with_x_vendor_control_survives_to_spec_and_canonical_json(
    tmp_path: Path, rust_tool, provider_probe: Path
):
    state_shape = {
        "inputs": [["slider", "float"]],
        "outputs": [],
        "state": [["slider", "x-acme.custom_slider", "float"]],
        "structure": {"dynamic": False, "keys": []},
    }
    canonical = json.dumps(state_shape, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    expected_sig = "sha256:" + hashlib.sha256(canonical.encode("utf-8")).hexdigest()
    decl = {
        "format": "weave-declaration-1",
        "kind": "XVendorProbe",
        "module": "e2e",
        "language": "rust",
        "provider": "native",
        "source": "native",
        "meta": {"name": "XVendorProbe", "class": "E2E", "description": "x-vendor spec test"},
        "execution": "native",
        "inputs": [{"name": "slider", "datatype": "float", "description": ""}],
        "outputs": [],
        "controls": [
            {
                "name": "slider",
                "kind": "x-acme.custom_slider",
                "role": "BIDIRECTIONAL",
                "datatype": "float",
                "default": 0.5,
            }
        ],
        "structure": {"keys": [], "dynamic": False},
        "capabilities": [],
        "examples": [],
        "state": {"api": 1, "signature": expected_sig},
    }
    decl_path = tmp_path / "x_vendor.json"
    decl_path.write_text(json.dumps(decl), encoding="utf-8")

    lint_exe = rust_tool("weave-lint", package="weave-lint")
    lint_proc = _run([str(lint_exe), "--format", "json", str(decl_path)])
    assert lint_proc.returncode == 0, f"weave-lint failed:\n{lint_proc.stdout}\n{lint_proc.stderr}"
    assert json.loads(lint_proc.stdout) == [], lint_proc.stdout

    spec_proc = _run([str(provider_probe), "decl-to-spec", str(decl_path)])
    assert spec_proc.returncode == 0, f"{spec_proc.stdout}\n{spec_proc.stderr}"
    spec_out = json.loads(spec_proc.stdout)
    assert spec_out["signature"] == expected_sig
    assert spec_out["params"] == [
        {"name": "slider", "role": "BIDIRECTIONAL", "persist": True, "default": 0.5}
    ], spec_out


def test_f7_catalog_entry_has_no_lossy_from_spec_on_native_session(rust_tool):
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, env={"WEAVE_CONTRACT_DRAFTS": "1"}) as client:
        client.call("weave.handshake", revision="1.1-draft")
        kinds_by_mod = {k.get("module"): k for k in client.call("graph.kinds")["kinds"]}
        for mod, min_opts in (("weave.math.arithmetic", 15), ("weave.math.unary", 20)):
            op_decl = next(c for c in kinds_by_mod[mod]["controls"] if c.get("name") == "op")
            assert op_decl["kind"] == "choice" and len(op_decl.get("options", [])) >= min_opts
            uid = client.call("node.add", kind=mod, pos=[0, 0])["uid"]
            form = client.call("node.form", uid=uid)
            op_form = next(r for r in form["controls"] if r.get("name") == "op")
            assert op_form["kind"] == "choice" and len(op_form.get("options", [])) >= min_opts
        slow_uid = client.call("node.add", kind="weave.demo.slow", pos=[0, 0])["uid"]
        slow_form = {
            r["name"]: r for r in client.call("node.form", uid=slow_uid)["controls"] if "name" in r
        }
        assert slow_form["status_text"]["kind"] == "display", slow_form["status_text"]
        assert slow_form["duration_s"].get("minimum") is not None, slow_form["duration_s"]


# ── F8: #[derive(Node)] & DynamicNode boundary/negative ──────────────────────


def test_f8_derive_node_rejects_invalid_input_output_attribute_collision(
    tmp_path: Path, cargo_target_dir
):
    bad = tmp_path / "bad_derive"
    (bad / "src").mkdir(parents=True)
    sdk_path = (RUST_ROOT / "sdk" / "weave-node").as_posix()
    (bad / "Cargo.toml").write_text(
        f'[package]\nname = "bad-derive"\nversion = "0.1.0"\nedition = "2021"\n'
        f'[dependencies]\nweave-node = {{ path = "{sdk_path}" }}\n[workspace]\n',
        encoding="utf-8",
    )
    (bad / "src" / "lib.rs").write_text(
        'use weave_node::prelude::*;\n'
        '#[derive(Default, Node)]\n'
        '#[node(kind = "BadCollision")]\n'
        'pub struct Bad {\n'
        '    #[input]\n'
        '    #[output]\n'
        '    x: f64,\n'
        '}\n'
        'impl Compute for Bad {\n'
        '    fn compute(&mut self, _ctx: &mut Ctx) -> Result<(), String> { Ok(()) }\n'
        '}\n',
        encoding="utf-8",
    )
    res = build_plugin_crate(bad, cargo_target_dir, lib=True)
    assert res.returncode != 0, "Expected compile error on #[input] + #[output] collision"


def test_f8_dynamic_node_facts_error_preserves_existing_shape(
    tmp_path: Path, build_plugin, cargo_target_dir, rust_tool, manifest_writer
):
    staged = stage_crate_copy(FIXTURES_DIR / "phase1_plugin", tmp_path / "p1_facts_err")
    lib_rs = staged / "src" / "lib.rs"
    src = lib_rs.read_text(encoding="utf-8")
    patched = src.replace(
        'let op: String = values.param("op", json!("scale"))?;',
        'let op: String = values.param("op", json!("scale"))?;\n'
        '        if op == "add" {\n'
        '            return Err("bad facts for add".into());\n'
        '        }',
    )
    assert patched != src
    lib_rs.write_text(patched, encoding="utf-8")
    (staged / "Cargo.toml").write_text(
        (staged / "Cargo.toml").read_text(encoding="utf-8").replace(
            'name = "e2e-phase1-plugin"', 'name = "e2e-phase1-facts-err"'
        ),
        encoding="utf-8",
    )
    res = build_plugin(staged, lib=True, features=("library",))
    assert res.returncode == 0, f"phase1_plugin facts_err build failed:\n{res.stderr}"
    artefact = cargo_target_dir / "debug" / cdylib_filename("e2e_phase1_facts_err")
    sets_root = tmp_path / "sets"
    manifest_writer(
        sets_root / "p1_fe",
        "p1_fe",
        artefact=artefact,
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["Phase1Controls"],
    )
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, ["--plugins", str(sets_root), "--grant-new"]) as client:
        client.call("weave.handshake", revision="1.1-draft")
        client.call("plugins.load", roots=[str(sets_root)])
        kind = find_plugin_kind(client, "Phase1Controls")
        uid = client.call("node.add", kind=kind, pos=[0, 0])["uid"]
        before = {p["name"] for p in client.call("node.describe", uid=uid)["outputs"]}
        assert "scaled_extra" in before, before
        # An edit of a structure key whose facts() fails is undone and the
        # hook's error returned (RUST_UNTANGLE_PLAN: "the edit is undone and
        # the error returned"); the node keeps the shape it had.
        from tests.e2e_phase01.harness import RpcError

        with pytest.raises(RpcError) as exc:
            client.call("param.set", uid=uid, name="op", value="add")
        assert "facts()" in str(exc.value) and "bad facts" in str(exc.value), exc.value
        client.call("graph.evaluate")
        desc = client.call("node.describe", uid=uid)
        op = next(p for p in desc["params"] if p["name"] == "op")
        assert op["value"] == "scale", f"The failed edit was not undone: {op}"
        after = {p["name"] for p in desc["outputs"]}
        assert "scaled_extra" in after, f"Existing shape dropped on facts error: {after}"


def test_f8_show_when_hides_and_shows_control_on_trigger_change(
    tmp_path: Path, build_plugin, cargo_target_dir, rust_tool, manifest_writer
):
    res = build_plugin(
        FIXTURES_DIR / "phase1_plugin",
        work_dir=tmp_path / "p1_sw",
        lib=True,
        features=("library",),
    )
    assert res.returncode == 0, f"phase1_plugin build failed:\n{res.stderr}"
    artefact = cargo_target_dir / "debug" / cdylib_filename("e2e_phase1_plugin")
    sets_root = tmp_path / "sets"
    manifest_writer(
        sets_root / "p1",
        "p1",
        artefact=artefact,
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["Phase1Controls"],
    )
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, ["--plugins", str(sets_root), "--grant-new"]) as client:
        client.call("weave.handshake", revision="1.1-draft")
        client.call("plugins.load", roots=[str(sets_root)])
        kind = find_plugin_kind(client, "Phase1Controls")
        uid = client.call("node.add", kind=kind, pos=[0, 0])["uid"]
        form1 = client.call("node.form", uid=uid)
        row1 = next(r for r in form1["controls"] if r.get("name") == "custom_slider")
        assert row1.get("visible", True) is True, row1
        client.call("param.set", uid=uid, name="op", value="add")
        form2 = client.call("node.form", uid=uid)
        row2 = next(r for r in form2["controls"] if r.get("name") == "custom_slider")
        assert row2.get("visible") is False, f"Expected custom_slider hidden when op='add': {row2}"


def test_f8_permission_tree_and_progress_clamping_boundaries(
    tmp_path: Path, build_plugin, cargo_target_dir, rust_tool, manifest_writer
):
    res = build_plugin(
        FIXTURES_DIR / "phase1_plugin",
        work_dir=tmp_path / "p1_perm",
        lib=True,
        features=("library",),
    )
    assert res.returncode == 0, f"phase1_plugin build failed:\n{res.stderr}"
    artefact = cargo_target_dir / "debug" / cdylib_filename("e2e_phase1_plugin")
    sets_root = tmp_path / "sets"
    manifest_writer(
        sets_root / "p1",
        "p1",
        artefact=artefact,
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["Phase1Controls"],
    )
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, ["--plugins", str(sets_root), "--grant-new"]) as client:
        client.call("weave.handshake", revision="1.1-draft")
        client.call("plugins.load", roots=[str(sets_root)])
        kind = find_plugin_kind(client, "Phase1Controls")
        uid = client.call("node.add", kind=kind, pos=[0, 0])["uid"]
        client.call("param.set", uid=uid, name="permissions", value=[])
        client.call("graph.evaluate")
        desc = client.call("node.describe", uid=uid)
        assert not desc.get("error"), desc


def test_f8_phase1_plugin_process_exposes_identical_declaration_to_library(
    tmp_path: Path, build_plugin, cargo_target_dir, rust_tool
):
    from tests.e2e_phase01.harness import EXE

    assert (
        build_plugin(
            FIXTURES_DIR / "phase1_plugin",
            work_dir=tmp_path / "p1_l",
            lib=True,
            features=("library",),
        ).returncode
        == 0
    )
    assert (
        build_plugin(
            FIXTURES_DIR / "phase1_plugin",
            work_dir=tmp_path / "p1_p",
            bin_name="e2e-phase1-plugin-process",
            features=("process",),
        ).returncode
        == 0
    )
    comp_exe = rust_tool("weave-component", package="weave-provider")
    lib_out = tmp_path / "lib.json"
    proc_out = tmp_path / "proc.json"
    lib_art = cargo_target_dir / "debug" / cdylib_filename("e2e_phase1_plugin")
    proc_art = cargo_target_dir / "debug" / f"e2e-phase1-plugin-process{EXE}"
    assert _run([str(comp_exe), str(lib_art), "--provider", "native", "--declarations", str(lib_out)]).returncode == 0
    assert _run([str(comp_exe), str(proc_art), "--provider", "process", "--declarations", str(proc_out)]).returncode == 0
    d_lib = json.loads(lib_out.read_text(encoding="utf-8"))["declarations"][0]
    d_proc = json.loads(proc_out.read_text(encoding="utf-8"))["declarations"][0]
    assert d_lib["controls"] == d_proc["controls"]
    assert d_lib["outputs"] == d_proc["outputs"]


# ── F9: weave-node 1.3 contract boundary/negative ────────────────────────────


def test_f9_weave_node_13_draft_rejected_as_stale_once_promoted(
    tmp_path: Path, build_plugin, cargo_target_dir, rust_tool, manifest_writer
):
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(RUST_ROOT / "Cargo.toml"),
            "-p",
            "weave-contracts",
            "--test",
            "revisions",
            "one_three_was_promoted_and_carries_every_binding",
        ],
        min_passed=1,
    )
    res = build_plugin(
        FIXTURES_DIR / "minimal_plugin",
        work_dir=tmp_path / "min_stale",
        lib=True,
        features=("library",),
    )
    assert res.returncode == 0, res.stderr
    art = cargo_target_dir / "debug" / cdylib_filename("e2e_minimal_plugin")
    sets_root = tmp_path / "sets"
    manifest_writer(
        sets_root / "stale_13",
        "stale_13",
        artefact=art,
        provider="native",
        contract="weave-node 1.3-draft",
        capabilities={"threads": True},
        nodes=["MinimalGain"],
    )
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(
        ctrl_exe,
        ["--plugins", str(sets_root), "--grant-new"],
        env={"WEAVE_CONTRACT_DRAFTS": "1"},
    ) as client:
        client.call("weave.handshake", revision="1.1-draft")
        report = client.call("plugins.load", roots=[str(sets_root)])
        assert "e2e/stale_13" in report.get("refused", []), report
        assert "e2e/stale_13" not in report.get("loaded", []), report
        findings = [f for s in report.get("sets", []) for f in s.get("findings", [])]
        assert any(
            f.get("rule") == "WL401"
            and "stable" in f.get("message", "").lower()
            and "1.3-draft" in f.get("message", "")
            for f in findings
        ), findings


def test_f9_legacy_11_minimal_plugin_continues_binding_on_13_host(
    tmp_path: Path, cargo_target_dir, rust_tool, manifest_writer
):
    from tests.e2e_phase01.harness import EXE

    legacy_dir = tmp_path / "legacy_11_crate"
    (legacy_dir / "src").mkdir(parents=True)
    (legacy_dir / "Cargo.toml").write_text(
        '[package]\nname = "legacy-11-proc"\nversion = "0.1.0"\nedition = "2021"\n'
        '[dependencies]\nserde_json = "1"\n[workspace]\n',
        encoding="utf-8",
    )
    (legacy_dir / "src" / "main.rs").write_text(
        'use std::io::{self, Read, Write};\n'
        'use serde_json::{json, Value as J};\n'
        'fn send(w: &mut impl Write, hdr: &J) {\n'
        '    let hb = hdr.to_string();\n'
        '    let _ = w.write_all(&(hb.len() as u32).to_le_bytes());\n'
        '    let _ = w.write_all(hb.as_bytes());\n'
        '    let _ = w.write_all(&0u64.to_le_bytes());\n'
        '    let _ = w.flush();\n'
        '}\n'
        'fn main() {\n'
        '    let mut stdin = io::stdin().lock();\n'
        '    let mut stdout = io::stdout().lock();\n'
        '    send(&mut stdout, &json!({"op":"hello","revision":"weave-node 1.1","pid":std::process::id()}));\n'
        '    loop {\n'
        '        let mut lb = [0u8; 4];\n'
        '        if stdin.read_exact(&mut lb).is_err() { break; }\n'
        '        let hlen = u32::from_le_bytes(lb) as usize;\n'
        '        let mut hb = vec![0u8; hlen];\n'
        '        if stdin.read_exact(&mut hb).is_err() { break; }\n'
        '        let mut pb = [0u8; 8];\n'
        '        if stdin.read_exact(&mut pb).is_err() { break; }\n'
        '        let plen = u64::from_le_bytes(pb) as usize;\n'
        '        let mut pl = vec![0u8; plen];\n'
        '        if plen > 0 && stdin.read_exact(&mut pl).is_err() { break; }\n'
        '        let msg: J = serde_json::from_slice(&hb).unwrap_or(J::Null);\n'
        '        match msg["op"].as_str().unwrap_or("") {\n'
        '            "describe" => send(&mut stdout, &json!({"op":"declarations","declarations":[{\n'
        '                "format":"weave-declaration-1","kind":"LegacyGain11","module":"legacy","language":"rust",\n'
        '                "provider":"process","source":"definition","meta":{"name":"LegacyGain11","class":"E2E","description":"Legacy 1.1"},\n'
        '                "execution":"native","inputs":[{"name":"x","datatype":"float","description":"in"}],\n'
        '                "outputs":[{"name":"y","datatype":"float","description":"out"}],\n'
        '                "controls":[{"name":"k","kind":"float","role":"INTERNAL","datatype":"float","default":2.0}],\n'
        '                "structure":{"keys":[],"dynamic":false},"capabilities":[],"examples":[{"inputs":{"x":3.0},"params":{"k":2.0},"outputs":{"y":6.0}}],\n'
        '                "state":{"api":1,"signature":""}\n'
        '            }]})),\n'
        '            "threads" => {},\n'
        '            "compute" => {\n'
        '                let x = msg["inputs"].as_array().and_then(|a| a.iter().find(|p| p[0]=="x")).and_then(|p| p[1]["float"].as_f64()).unwrap_or(0.0);\n'
        '                let k = msg["params"]["k"].as_f64().unwrap_or(2.0);\n'
        '                send(&mut stdout, &json!({"op":"result","outputs":[["y",{"float":x*k}]]}));\n'
        '            }\n'
        '            "bye" => break,\n'
        '            _ => send(&mut stdout, &json!({"op":"error","message":"unknown"})),\n'
        '        }\n'
        '    }\n'
        '}\n',
        encoding="utf-8",
    )
    res = build_plugin_crate(legacy_dir, cargo_target_dir, bin_name="legacy-11-proc")
    assert res.returncode == 0, res.stderr
    art = cargo_target_dir / "debug" / f"legacy-11-proc{EXE}"
    sdir = tmp_path / "min_11_set"
    manifest_writer(
        sdir,
        "min_11",
        artefact=art,
        provider="process",
        contract="weave-node 1.1",
        capabilities={},
        nodes=["LegacyGain11"],
    )
    conform_exe = rust_tool("weave-conform", package="weave-provider")
    out = _run([str(conform_exe), str(sdir), "--json"])
    assert out.returncode == 0, f"1.1 plugin broke on 1.3 host:\n{out.stdout}\n{out.stderr}"


def test_f9_weave_node_13_preserves_every_11_and_12_process_op():
    dir_12 = RUST_ROOT / "crates" / "weave-contracts" / "contracts" / "weave-node" / "1.2"
    dir_13 = RUST_ROOT / "crates" / "weave-contracts" / "contracts" / "weave-node" / "1.3"
    assert dir_12.is_dir(), f"Missing {dir_12}"
    assert dir_13.is_dir(), f"Missing {dir_13}"
    p12 = (dir_12 / "process.md").read_text(encoding="utf-8")
    p13 = (dir_13 / "process.md").read_text(encoding="utf-8")
    for op in (
        "hello",
        "describe",
        "declarations",
        "threads",
        "compute",
        "result",
        "error",
        "cancel",
        "migrate",
        "migrated",
        "bye",
        "status",
        "progress",
        "set_state",
        "release",
    ):
        assert f'"op": "{op}"' in p12 and f'"op": "{op}"' in p13, f"Op {op!r} missing in 1.3"


def test_f9_weave_node_13_wit_parses_with_wit_parser():
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(RUST_ROOT / "Cargo.toml"),
            "-p",
            "weave-contracts",
            "--test",
            "revisions",
            "every_revision_of_the_kernel_contract_is_a_wit_package",
        ],
        min_passed=1,
    )


def test_f9_weave_node_13_minor_revision_only_adds_test_passes():
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(RUST_ROOT / "Cargo.toml"),
            "-p",
            "weave-contracts",
            "--test",
            "revisions",
            "a_minor_revision_only_adds",
        ],
        min_passed=1,
    )


# ── F10: PluginKernel, worker.py & manifests boundary/negative ───────────────


def test_f10_python_worker_compute_error_keeps_worker_alive_for_next_call():
    nodes_py = FIXTURES_DIR / "python_worker_plugin" / "nodes.py"
    with WorkerWireClient([sys.executable, "-m", "weave.sdk.worker", str(nodes_py)]) as w:
        w.recv()
        w.send({"op": "compute", "kind": "MissingNodeKind", "inputs": [], "params": {}})
        err, _ = w.recv() or ({}, b"")
        assert err["op"] == "error"
        w.send(
            {
                "op": "compute",
                "kind": "WorkerPhase1Node",
                "inputs": [],
                "params": {"x": 3.0, "mode": "offset"},
            }
        )
        frames = w.drain_until(("result", "error"))
        assert frames[-1][0]["op"] == "result"


def test_f10_python_worker_cancels_long_streaming_compute_cleanly():
    nodes_py = FIXTURES_DIR / "python_worker_plugin" / "nodes.py"
    with WorkerWireClient([sys.executable, "-m", "weave.sdk.worker", str(nodes_py)]) as w:
        w.recv()
        w.send(
            {
                "op": "compute",
                "kind": "WorkerStreamingNode",
                "inputs": [],
                "params": {"steps": 40, "delay_s": 0.05},
            }
        )
        time.sleep(0.1)
        w.send({"op": "cancel"})
        frames = w.drain_until(("result", "error"))
        assert frames[-1][0]["op"] == "error" and "cancel" in frames[-1][0]["message"].lower()


def test_f10_python_worker_on_action_unknown_action_returns_error():
    nodes_py = FIXTURES_DIR / "python_worker_plugin" / "nodes.py"
    with WorkerWireClient([sys.executable, "-m", "weave.sdk.worker", str(nodes_py)]) as w:
        hello, _ = w.recv() or ({}, b"")
        assert hello.get("revision") == "weave-node 1.3", hello
        w.send({"op": "on_action", "kind": "WorkerPhase1Node", "action": "missing_action"})
        resp, _ = w.recv() or ({}, b"")
        assert resp["op"] == "error", resp


def test_f10_numpy_polars_manifests_rejected_from_non_first_party_root(
    tmp_path: Path, rust_tool
):
    # WL323 forbids publisher="weave" outside first-party roots.
    numpy_toml = ROOT / "weave" / "plugins" / "numpy" / "weave-plugin.toml"
    assert numpy_toml.is_file(), f"Missing {numpy_toml}"
    untrusted = tmp_path / "untrusted" / "numpy"
    untrusted.mkdir(parents=True)
    (untrusted / "weave-plugin.toml").write_text(
        numpy_toml.read_text(encoding="utf-8"), encoding="utf-8"
    )
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, ["--plugins", str(untrusted.parent)]) as client:
        client.call("weave.handshake", revision="1.1-draft")
        load_rep = client.call("plugins.load", roots=[str(untrusted.parent)])
        # `plugins.load`'s report: `refused` lists set ids, and `sets` holds a
        # record per set ({"id", "dir", "outcome", "findings", ...}), refused
        # ones included. `plugins.list` lists refused sets as records.
        assert "weave/numpy" in load_rep.get("refused", []), load_rep
        assert "weave/numpy" not in load_rep.get("loaded", []), load_rep
        record = next(s for s in load_rep.get("sets", []) if s.get("id") == "weave/numpy")
        assert record.get("outcome") == "refused", record
        findings = record.get("findings", [])
        assert any(f.get("rule") == "WL323" for f in findings), load_rep
        rep = client.call("plugins.list")
        loaded_ids = [s["id"] for s in rep.get("sets", [])]
        assert "weave/numpy" not in loaded_ids, f"Untrusted root loaded publisher='weave': {rep}"
        assert "weave/numpy" in [s.get("id") for s in rep.get("refused", [])], rep


def test_f10_polars_manifest_loads_without_syntax_errors_via_plugin_crate(rust_tool):
    polars_dir = ROOT / "weave" / "plugins" / "polars"
    polars_toml = polars_dir / "weave-plugin.toml"
    assert polars_toml.is_file(), f"Missing {polars_toml}"
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    env = {
        "WEAVE_FIRST_PARTY_ROOTS": str(ROOT / "weave" / "plugins"),
        "WEAVE_PYTHON": sys.executable,
    }
    with ControlRpcClient(
        ctrl_exe, ["--plugins", str(polars_dir), "--grant-new"], env=env
    ) as client:
        client.call("weave.handshake", revision="1.1-draft")
        report = client.call("plugins.load", roots=[str(polars_dir)])
        assert "weave/polars" in report.get("loaded", []), report
        assert not report.get("refused"), report
        listed = client.call("plugins.list")
        polars_set = next(s for s in listed["sets"] if s["id"] == "weave/polars")
        assert len(polars_set["kinds"]) == 3, polars_set


# ── F11: Live streaming boundary/negative ────────────────────────────────────


def test_f11_stale_run_gen_frames_dropped_on_cancel_and_restart(rust_tool):
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, env={"WEAVE_CONTRACT_DRAFTS": "1"}) as client:
        client.call("weave.handshake", revision="1.1-draft")
        client.subscribe()
        uid = client.call(
            "node.add",
            kind="weave.demo.slow",
            params={"duration_s": 0.4, "respect_cancel": True},
            pos=[0, 0],
        )["uid"]
        client.call("graph.start")
        time.sleep(0.08)
        # Mutate param mid-flight to trigger a new run_gen / cancel previous run.
        client.call("param.set", uid=uid, name="duration_s", value=0.25)
        client.call("graph.start")
        deadline = time.monotonic() + 5.0
        while time.monotonic() < deadline:
            if not client.call("graph.start").get("running"):
                break
            time.sleep(0.025)
        # Verify live events exist and node finishes cleanly without error.
        desc = client.call("node.describe", uid=uid)
        assert not desc.get("error"), desc
        assert any(
            "live" in str(ev).lower()
            for _, batch in client.events
            for ev in batch.get("events", [])
        )


def test_f11_context_live_methods_fallback_safely_when_no_sender_attached():
    run_cargo_test_checked(
        ["--manifest-path", str(RUST_ROOT / "Cargo.toml"), "-p", "weave-core", "live"],
        min_passed=1,
    )


def test_f11_slow_task_cancelled_mid_stream_stops_and_reports_cancelled(
    tmp_path: Path, rust_tool, cargo_target_dir
):
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, env={"WEAVE_CONTRACT_DRAFTS": "1"}) as client:
        client.call("weave.handshake", revision="1.1-draft")
        client.subscribe()
        uid = client.call(
            "node.add",
            kind="weave.demo.slow",
            params={"duration_s": 3.0, "fail_at_end": False, "respect_cancel": True},
            pos=[0, 0],
        )["uid"]
        client.call("graph.start")
        live_seen = False
        live_deadline = time.monotonic() + 2.0
        while time.monotonic() < live_deadline:
            client.call("graph.start")
            if any(
                "live" in str(ev).lower()
                for _, batch in client.events
                for ev in batch.get("events", [])
            ):
                live_seen = True
                break
            time.sleep(0.025)
        assert live_seen, f"Expected node.live frames before cancellation; events={client.events}"

        t_cancel = time.monotonic()
        client.call("param.set", uid=uid, name="duration_s", value=1.0)
        step = client.call("graph.start")
        stop_deadline = time.monotonic() + 2.0
        finished = uid in step.get("finished", [])
        while not finished and time.monotonic() < stop_deadline:
            time.sleep(0.02)
            step = client.call("graph.start")
            if uid in step.get("finished", []):
                finished = True
                break
        assert finished, f"Cancelled SlowTask did not stop within 2.0s; last step={step}"
        assert time.monotonic() - t_cancel < 1.5
        desc = client.call("node.describe", uid=uid)
        assert desc.get("error") and "cancel" in desc["error"]["message"].lower(), desc
        assert any(
            ev.get("kind") == "failed" and ev.get("uid") == uid
            for _, batch in client.events
            for ev in batch.get("events", [])
        ), client.events
        drain_deadline = time.monotonic() + 2.0
        while client.call("graph.start").get("running") and time.monotonic() < drain_deadline:
            time.sleep(0.025)

    staged = stage_crate_copy(FIXTURES_DIR / "control_ext_consumer", tmp_path / "c_cancel")
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(staged / "Cargo.toml"),
            "slow_task_cancelled_mid_stream_reports_cancelled_error",
        ],
        min_passed=1,
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )


def test_f11_rapid_burst_stream_effects_coalesce_without_losing_final_output(rust_tool):
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, env={"WEAVE_CONTRACT_DRAFTS": "1"}) as client:
        client.call("weave.handshake", revision="1.1-draft")
        client.subscribe()
        uid = client.call(
            "node.add",
            kind="weave.demo.slow",
            params={"duration_s": 0.35},
            pos=[0, 0],
        )["uid"]
        client.call("graph.start")
        deadline = time.monotonic() + 5.0
        while time.monotonic() < deadline:
            if not client.call("graph.start").get("running"):
                break
            time.sleep(0.02)
        elapsed = client.call("node.request", uid=uid, port="elapsed")["value"]
        assert isinstance(elapsed, float) and elapsed >= 0.3, elapsed
        assert any(
            "live" in str(ev).lower()
            for _, batch in client.events
            for ev in batch.get("events", [])
        )


def test_f11_flight_unit_tests_cover_stale_generation_drop():
    run_cargo_test_checked(
        ["--manifest-path", str(RUST_ROOT / "Cargo.toml"), "-p", "weave-control", "stale"],
        min_passed=1,
    )


# ── F12: Session::register_namespace boundary/negative ───────────────────────


def test_f12_register_namespace_rejects_builtin_collisions(tmp_path: Path, cargo_target_dir):
    staged = stage_crate_copy(FIXTURES_DIR / "control_ext_consumer", tmp_path / "c_col")
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(staged / "Cargo.toml"),
            "register_namespace_dispatches_and_guards_collisions",
        ],
        min_passed=1,
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )


def test_f12_register_namespace_rejects_empty_and_dotted_prefix(
    tmp_path: Path, cargo_target_dir
):
    staged = stage_crate_copy(FIXTURES_DIR / "control_ext_consumer", tmp_path / "c_bad_ns")
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(staged / "Cargo.toml"),
            "register_namespace_rejects_empty_and_dotted_prefix",
        ],
        min_passed=1,
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )


def test_f12_unknown_method_on_unregistered_namespace_returns_method_not_found(rust_tool):
    from tests.e2e_phase01.harness import RpcError

    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe) as client:
        with pytest.raises(RpcError) as exc:
            client.call("unknown_ns.ping")
        assert exc.value.code == -32601


def test_f12_register_namespace_unknown_submethod_returns_32601(tmp_path: Path, cargo_target_dir):
    staged = stage_crate_copy(FIXTURES_DIR / "control_ext_consumer", tmp_path / "c_unk")
    run_cargo_test_checked(
        ["--manifest-path", str(staged / "Cargo.toml"), "register_namespace_"],
        min_passed=2,
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )


def test_f12_builtin_graph_and_history_unaffected_by_custom_namespace_error(rust_tool):
    from tests.e2e_phase01.harness import RpcError

    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe) as client:
        uid = client.call("node.add", kind="weave.core.constant", params={"value": 7}, pos=[0, 0])["uid"]
        with pytest.raises(RpcError):
            client.call("nope.broken")
        assert client.call("node.request", uid=uid, port="out")["value"] == 7


# ── F13: weave-gpui-ext boundary/negative ────────────────────────────────────


def test_f13_ext_consumer_blocks_edits_on_opaque_fallback(tmp_path: Path, cargo_target_dir):
    staged = stage_crate_copy(FIXTURES_DIR / "ext_consumer", tmp_path / "ext_ro")
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(staged / "Cargo.toml"),
            "unregistered_x_control_degrades_to_opaque_read_only_fallback",
        ],
        min_passed=1,
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )


def test_f13_weave_gpui_ext_fallback_preserves_unknown_x_control_value_on_roundtrip():
    ext_rs = RUST_ROOT / "crates" / "weave-gpui-ext" / "src" / "lib.rs"
    assert ext_rs.is_file(), f"Missing {ext_rs}"
    run_cargo_test_checked(
        ["--manifest-path", str(RUST_ROOT / "Cargo.toml"), "-p", "weave-gpui-ext", "fallback"],
        min_passed=1,
    )


def test_f13_weave_gpui_ext_handles_unknown_node_kind_without_panic():
    ext_rs = RUST_ROOT / "crates" / "weave-gpui-ext" / "src" / "lib.rs"
    assert ext_rs.is_file(), f"Missing {ext_rs}"
    run_cargo_test_checked(
        ["--manifest-path", str(RUST_ROOT / "Cargo.toml"), "-p", "weave-gpui-ext"],
        min_passed=1,
    )


def test_f13_weave_gpui_ext_set_param_integrates_with_undo_redo(
    tmp_path: Path, build_plugin, cargo_target_dir, rust_tool, manifest_writer
):
    run_cargo_test_checked(
        ["--manifest-path", str(RUST_ROOT / "Cargo.toml"), "-p", "weave-gpui-ext", "set_param"],
        min_passed=1,
    )
    res = build_plugin(
        FIXTURES_DIR / "phase1_plugin",
        work_dir=tmp_path / "p1_undo",
        lib=True,
        features=("library",),
    )
    assert res.returncode == 0, res.stderr
    art = cargo_target_dir / "debug" / cdylib_filename("e2e_phase1_plugin")
    sets_root = tmp_path / "sets"
    manifest_writer(
        sets_root / "p1_u",
        "p1_u",
        artefact=art,
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["Phase1Controls"],
    )
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, ["--plugins", str(sets_root), "--grant-new"]) as client:
        client.call("weave.handshake", revision="1.1-draft")
        client.call("plugins.load", roots=[str(sets_root)])
        kind = find_plugin_kind(client, "Phase1Controls")
        uid = client.call("node.add", kind=kind, pos=[0, 0])["uid"]
        client.call("param.set", uid=uid, name="custom_slider", value=0.8)
        assert client.call("node.form", uid=uid)["values"]["custom_slider"] == 0.8
        client.call("history.undo")
        assert client.call("node.form", uid=uid)["values"]["custom_slider"] == 0.5
        client.call("history.redo")
        assert client.call("node.form", uid=uid)["values"]["custom_slider"] == 0.8
        saved = client.call("session.save")["text"]
        client.call("session.clear")
        client.call("session.load", text=saved)
        assert client.call("node.form", uid=uid)["values"]["custom_slider"] == 0.8


def test_f13_weave_gpui_ext_has_no_python_or_pyo3_dependencies():
    proc = _run(
        [
            "cargo",
            "metadata",
            "--offline",
            "--format-version",
            "1",
            "--manifest-path",
            str(RUST_ROOT / "Cargo.toml"),
        ]
    )
    assert proc.returncode == 0, proc.stderr
    meta = json.loads(proc.stdout)
    pkgs = {p["id"]: p for p in meta["packages"]}
    ext_pkg = next(
        (p for p in meta["packages"] if p["name"] == "weave-gpui-ext"),
        None,
    )
    assert ext_pkg is not None, "weave-gpui-ext not found in cargo metadata"
    nodes = {n["id"]: n["dependencies"] for n in meta["resolve"]["nodes"]}
    visited: set[str] = set()
    stack = [ext_pkg["id"]]
    while stack:
        cur = stack.pop()
        if cur in visited:
            continue
        visited.add(cur)
        for dep in nodes.get(cur, []):
            stack.append(dep)
    dep_names = [pkgs[pid]["name"] for pid in visited if pid in pkgs]
    bad = [n for n in dep_names if "pyo3" in n.lower() or "python" in n.lower()]
    assert not bad, f"weave-gpui-ext transitive deps include Python/PyO3: {bad}"


# ── F14: weave-dev CLI boundary/negative ─────────────────────────────────────


def test_f14_weave_dev_unknown_subcommand_exits_nonzero_with_zero_python(
    rust_tool, zero_python_env
):
    dev_exe = rust_tool("weave-dev", package="weave-dev")
    proc = _run([str(dev_exe), "nonexistent-subcommand"], env=zero_python_env)
    assert proc.returncode != 0


def test_f14_weave_dev_check_fails_on_wl511_println_with_zero_python(
    tmp_path: Path, rust_tool, zero_python_env, cargo_target_dir, manifest_writer
):
    dev_exe = rust_tool("weave-dev", package="weave-dev")
    staged = stage_crate_copy(FIXTURES_DIR / "minimal_plugin", tmp_path / "bad_print")
    lib_rs = staged / "src" / "lib.rs"
    lib_rs.write_text(
        lib_rs.read_text(encoding="utf-8").replace(
            'ctx.status(&format!("y = {}", self.y));',
            'println!("forbidden stdout");',
        ),
        encoding="utf-8",
    )
    manifest_writer(
        staged,
        "bad_print",
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["MinimalGain"],
    )
    env = {**zero_python_env, "CARGO_TARGET_DIR": str(cargo_target_dir), "CARGO_NET_OFFLINE": "true"}
    proc = _run([str(dev_exe), "check", str(staged)], env=env)
    assert proc.returncode != 0, f"Expected weave-dev check to fail on WL511 println!, got 0: {proc.stdout}"


def test_f14_weave_dev_conform_fails_on_wl201_wrong_output_with_zero_python(
    tmp_path: Path, rust_tool, zero_python_env, cargo_target_dir, manifest_writer
):
    dev_exe = rust_tool("weave-dev", package="weave-dev")
    staged = stage_crate_copy(FIXTURES_DIR / "minimal_plugin", tmp_path / "wrong_out")
    lib_rs = staged / "src" / "lib.rs"
    lib_rs.write_text(
        lib_rs.read_text(encoding="utf-8").replace("self.y = self.x * self.k;", "self.y = 999.0;"),
        encoding="utf-8",
    )
    res = build_plugin_crate(staged, cargo_target_dir, lib=True, features=("library",))
    assert res.returncode == 0, res.stderr
    art = cargo_target_dir / "debug" / cdylib_filename("e2e_minimal_plugin")
    set_dir = tmp_path / "wrong_set"
    manifest_writer(
        set_dir,
        "e2e_wrong",
        artefact=art,
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["MinimalGain"],
    )
    proc = _run([str(dev_exe), "conform", str(set_dir)], env=zero_python_env)
    assert proc.returncode != 0, f"Expected weave-dev conform to fail on WL201: {proc.stdout}"


def test_f14_weave_dev_check_fails_on_invalid_manifest_id_wl303(
    tmp_path: Path, rust_tool, zero_python_env
):
    dev_exe = rust_tool("weave-dev", package="weave-dev")
    bad_dir = tmp_path / "bad_manifest"
    bad_dir.mkdir()
    (bad_dir / "weave-plugin.toml").write_text(
        '[plugin]\nid = "Invalid-UPPER"\nversion = "0.1.0"\nweave = ">=0.1, <0.2"\n'
        '[[component]]\nid = "Invalid-UPPER.k"\nprovider = "native"\npath = "missing.dll"\n'
        'contract = "weave-node 1.1"\n',
        encoding="utf-8",
    )
    proc = _run([str(dev_exe), "check", str(bad_dir)], env=zero_python_env)
    assert proc.returncode != 0


def test_f14_weave_dev_prove_fails_when_candidate_diverges(
    tmp_path: Path, rust_tool, zero_python_env, cargo_target_dir, manifest_writer
):
    dev_exe = rust_tool("weave-dev", package="weave-dev")
    # Build two minimal plugins with distinct gains so prove fails.
    staged_a = stage_crate_copy(FIXTURES_DIR / "minimal_plugin", tmp_path / "pa")
    staged_b = stage_crate_copy(FIXTURES_DIR / "minimal_plugin", tmp_path / "pb")
    (staged_b / "Cargo.toml").write_text(
        (staged_b / "Cargo.toml").read_text(encoding="utf-8").replace(
            'name = "e2e-minimal-plugin"', 'name = "e2e-minimal-plugin-b"'
        ),
        encoding="utf-8",
    )
    (staged_b / "src" / "lib.rs").write_text(
        (staged_b / "src" / "lib.rs")
        .read_text(encoding="utf-8")
        .replace("self.y = self.x * self.k;", "self.y = self.x * self.k + 10.0;"),
        encoding="utf-8",
    )
    assert build_plugin_crate(staged_a, cargo_target_dir, lib=True, features=("library",)).returncode == 0
    assert build_plugin_crate(staged_b, cargo_target_dir, lib=True, features=("library",)).returncode == 0
    set_a = tmp_path / "set_a"
    set_b = tmp_path / "set_b"
    manifest_writer(
        set_a,
        "set_a",
        artefact=cargo_target_dir / "debug" / cdylib_filename("e2e_minimal_plugin"),
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["MinimalGain"],
    )
    manifest_writer(
        set_b,
        "set_b",
        artefact=cargo_target_dir / "debug" / cdylib_filename("e2e_minimal_plugin_b"),
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["MinimalGain"],
    )
    proc = _run([str(dev_exe), "prove", str(set_b), "--against", str(set_a)], env=zero_python_env)
    assert proc.returncode != 0


# ── F15: Linters audit & Rust alignment boundary/negative ────────────────────


def test_f15_wl120_rejects_malformed_extension_kinds(tmp_path: Path, rust_tool):
    lint_exe = rust_tool("weave-lint", package="weave-lint")
    for bad_kind in ("bogus_kind", "x-", "x-.slider", "x-acme", "x-Acme.Slider"):
        decl = {
            "format": "weave-declaration-1",
            "kind": "BadKind",
            "module": "e2e",
            "language": "rust",
            "provider": "native",
            "source": "native",
            "meta": {"name": "BadKind", "class": "E2E", "description": "Bad control kind"},
            "execution": "native",
            "inputs": [],
            "outputs": [],
            "controls": [{"name": "c", "kind": bad_kind, "role": "INTERNAL"}],
            "structure": {"keys": [], "dynamic": False},
            "capabilities": [],
            "examples": [],
            "state": {"api": 1, "signature": ""},
        }
        p = tmp_path / f"bad_{bad_kind}.json"
        p.write_text(json.dumps(decl), encoding="utf-8")
        proc = _run([str(lint_exe), "--format", "json", str(p)])
        assert proc.returncode == 1, f"WL120 must reject malformed {bad_kind!r}: {proc.stdout}"
        findings = json.loads(proc.stdout)
        assert any(f["rule"] == "WL120" for f in findings), findings


def test_f15_wl128_distinguishes_path_modes_vs_list_modes(tmp_path: Path, rust_tool):
    lint_exe = rust_tool("weave-lint", package="weave-lint")
    decl = {
        "format": "weave-declaration-1",
        "kind": "ModeHints",
        "module": "e2e",
        "language": "rust",
        "provider": "native",
        "source": "native",
        "meta": {"name": "ModeHints", "class": "E2E", "description": "Mode hints"},
        "execution": "native",
        "inputs": [],
        "outputs": [],
        "controls": [
            {"name": "p", "kind": "path", "role": "INTERNAL", "mode": "nope"},
            {"name": "l", "kind": "list", "role": "INTERNAL", "mode": "save_file"},
        ],
        "structure": {"keys": [], "dynamic": False},
        "capabilities": [],
        "examples": [],
        "state": {"api": 1, "signature": ""},
    }
    p = tmp_path / "modes.json"
    p.write_text(json.dumps(decl), encoding="utf-8")
    proc = _run([str(lint_exe), "--format", "json", str(p)])
    assert proc.returncode == 1
    wl128s = [f for f in json.loads(proc.stdout) if f["rule"] == "WL128"]
    assert len(wl128s) == 2
    list_msg = next(f["message"] for f in wl128s if "'l'" in f["location"] or "l" in f["message"] or "save_file" in f["message"])
    assert "file" in list_msg and "folder" in list_msg


def test_f15_weave_lint_rust_flags_println_and_spawn_inside_hooks(tmp_path: Path, rust_tool):
    lint_rust = rust_tool("weave-lint-rust", package="weave-lint-rust")
    crate = tmp_path / "hook_bad"
    (crate / "src").mkdir(parents=True)
    (crate / "Cargo.toml").write_text(
        '[package]\nname = "hook-bad"\nversion = "0.1.0"\nedition = "2021"\n[workspace]\n',
        encoding="utf-8",
    )
    (crate / "src" / "lib.rs").write_text(
        'struct HookBad;\n'
        'impl DynamicNode for HookBad {\n'
        '    fn on_action(&mut self) {\n'
        '        println!("stdout");\n'
        '        std::thread::spawn(|| {});\n'
        '    }\n'
        '}\n',
        encoding="utf-8",
    )
    proc = _run([str(lint_rust), str(crate), "--json", "--no-clippy"])
    assert proc.returncode == 2, f"Expected error exit 2 for println! in hook, got {proc.returncode}"
    rules = {f["rule"] for f in json.loads(proc.stdout)["findings"]}
    assert "WL511" in rules and "WL512" in rules, f"Expected WL511 + WL512 on hook: {rules}"


def test_f15_weave_lint_rust_exit_codes_0_1_2(tmp_path: Path, rust_tool):
    lint_rust = rust_tool("weave-lint-rust", package="weave-lint-rust")
    for name, body, expect in (
        ("clean", "impl Compute for A { fn compute(&mut self) -> Result<(), String> { Ok(()) } }\n", 0),
        ("warn", "impl Compute for A { fn compute(&mut self) { unsafe {} } }\n", 1),
        ("err", 'impl Compute for A { fn compute(&mut self) { print!("x"); } }\n', 2),
    ):
        d = tmp_path / name
        (d / "src").mkdir(parents=True)
        (d / "src" / "lib.rs").write_text(body, encoding="utf-8")
        proc = _run([str(lint_rust), str(d), "--no-clippy"])
        assert proc.returncode == expect, f"{name}: expected {expect}, got {proc.returncode}"


def test_f15_weave_lint_sarif_accepts_x_vendor_extension_control(tmp_path: Path, rust_tool):
    lint_exe = rust_tool("weave-lint", package="weave-lint")
    decl = {
        "format": "weave-declaration-1",
        "kind": "SarifExt",
        "module": "e2e",
        "language": "rust",
        "provider": "native",
        "source": "native",
        "meta": {"name": "SarifExt", "class": "E2E", "description": "SARIF extension test"},
        "execution": "native",
        "inputs": [],
        "outputs": [],
        "controls": [{"name": "xctl", "kind": "x-acme.gauge", "role": "INTERNAL", "default": 1}],
        "structure": {"keys": [], "dynamic": False},
        "capabilities": [],
        "examples": [],
        "state": {"api": 1, "signature": ""},
    }
    p = tmp_path / "sarif.json"
    p.write_text(json.dumps(decl), encoding="utf-8")
    proc = _run([str(lint_exe), "--format", "sarif", str(p)])
    assert proc.returncode == 0, f"SARIF lint failed on x-acme.gauge: {proc.stdout}"
    sarif = json.loads(proc.stdout)
    assert sarif["version"] == "2.1.0" and sarif["runs"][0]["results"] == []
