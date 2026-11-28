# -*- coding: utf-8 -*-
"""Tier 1 happy-path E2E tests for Phase 1 Core & SDK (R2: F7-F10, 20 tests)."""
from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

from tests.e2e_phase01.harness import (
    EXE,
    FIXTURES_DIR,
    ROOT,
    RUST_ROOT,
    ControlRpcClient,
    WorkerWireClient,
    cdylib_filename,
    find_plugin_kind,
    has_wasm32_wasip2,
    run_cargo_test_checked,
)

pytestmark = pytest.mark.tier1


def _run(cmd: list[str], *, env: dict[str, str] | None = None, cwd: Path = ROOT, timeout: int = 300):
    merged = {**os.environ, **(env or {})}
    return subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace", cwd=str(cwd), env=merged, timeout=timeout)


# ── F7: Catalog::Entry Declaration retention & built-in kernels ──────────────


def test_f7_catalog_entry_retains_full_declaration_on_arithmetic(rust_tool):
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, env={"WEAVE_CONTRACT_DRAFTS": "1"}) as client:
        client.call("weave.handshake", revision="1.1-draft")
        uid = client.call("node.add", kind="weave.math.arithmetic", pos=[0, 0])["uid"]
        form = client.call("node.form", uid=uid)
        op_row = next((r for r in form.get("controls", []) if r.get("name") == "op"), None)
        assert op_row is not None, f"op control missing from weave.math.arithmetic form: {form}"
        assert op_row.get("kind") == "choice", (
            f"Expected weave.math.arithmetic 'op' control kind='choice', got {op_row!r} "
            "(Catalog::Entry likely still uses lossy Declaration::from_spec())"
        )
        assert len(op_row.get("options", [])) >= 15


def test_f7_catalog_entry_retains_choice_declaration_on_unary_math(rust_tool):
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, env={"WEAVE_CONTRACT_DRAFTS": "1"}) as client:
        client.call("weave.handshake", revision="1.1-draft")
        uid = client.call("node.add", kind="weave.math.unary", pos=[0, 0])["uid"]
        form = client.call("node.form", uid=uid)
        op_row = next((r for r in form.get("controls", []) if r.get("name") == "op"), None)
        assert op_row is not None and op_row.get("kind") == "choice", (
            f"Expected weave.math.unary 'op' control kind='choice', got {op_row!r}"
        )
        assert len(op_row.get("options", [])) >= 20


def test_f7_catalog_core_constant_retains_declaration_metadata(rust_tool):
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, env={"WEAVE_CONTRACT_DRAFTS": "1"}) as client:
        kinds = client.call("graph.kinds")["kinds"]
        const = next(
            (
                k
                for k in kinds
                if k.get("module") == "weave.core.constant" or k.get("kind") == "Constant"
            ),
            None,
        )
        assert const is not None, f"weave.core.constant missing from graph.kinds: {kinds}"
        assert const.get("format") == "weave-declaration-1", const
        assert const.get("state", {}).get("signature", "").startswith("sha256:"), const


def test_f7_catalog_slow_task_retains_rich_numeric_and_display_schema(rust_tool):
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, env={"WEAVE_CONTRACT_DRAFTS": "1"}) as client:
        client.call("weave.handshake", revision="1.1-draft")
        uid = client.call("node.add", kind="weave.demo.slow", pos=[0, 0])["uid"]
        form = client.call("node.form", uid=uid)
        rows = {r["name"]: r for r in form.get("controls", []) if "name" in r}
        assert rows["status_text"]["kind"] == "display", rows["status_text"]
        dur = rows["duration_s"]
        assert dur.get("kind") == "float" and dur.get("minimum") is not None, (
            f"Expected numeric bounds retained on SlowTask duration_s, got {dur!r}"
        )


def test_f7_weave_lint_native_reads_catalog_entry_declaration_directly(rust_tool):
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(RUST_ROOT / "Cargo.toml"),
            "-p",
            "weave-core",
            "a_native_kernel_declares_itself_and_round_trips",
        ],
        min_passed=1,
    )
    lint_exe = rust_tool("weave-lint", package="weave-lint")
    proc = _run([str(lint_exe), "--native", "--format", "json"])
    assert proc.returncode == 0, f"weave-lint --native failed:\n{proc.stdout}\n{proc.stderr}"
    findings = json.loads(proc.stdout)
    errors = [f for f in findings if f["severity"] == "error"]
    assert not errors, f"Built-in Catalog declarations have lint errors: {errors}"


# ── F8: #[derive(Node)] parity & DynamicNode hooks ───────────────────────────


def test_f8_phase1_plugin_compiles_library_and_process(tmp_path: Path, build_plugin):
    lib_res = build_plugin(
        FIXTURES_DIR / "phase1_plugin",
        work_dir=tmp_path / "p1_lib",
        lib=True,
        features=("library",),
    )
    assert lib_res.returncode == 0, (
        f"phase1_plugin cdylib failed to compile (M2 #[derive(Node)] / DynamicNode required):\n"
        f"{lib_res.stderr}"
    )
    proc_res = build_plugin(
        FIXTURES_DIR / "phase1_plugin",
        work_dir=tmp_path / "p1_proc",
        bin_name="e2e-phase1-plugin-process",
        features=("process",),
    )
    assert proc_res.returncode == 0, f"phase1_plugin process build failed:\n{proc_res.stderr}"


def test_f8_phase1_plugin_emits_bidirectional_input_and_all_control_kinds(
    tmp_path: Path, build_plugin, cargo_target_dir, rust_tool
):
    res = build_plugin(
        FIXTURES_DIR / "phase1_plugin",
        work_dir=tmp_path / "p1_decl",
        lib=True,
        features=("library",),
    )
    assert res.returncode == 0, f"phase1_plugin build failed:\n{res.stderr}"
    artefact = cargo_target_dir / "debug" / cdylib_filename("e2e_phase1_plugin")
    comp_exe = rust_tool("weave-component", package="weave-provider")
    out_file = tmp_path / "decls.json"
    proc = _run(
        [
            str(comp_exe),
            str(artefact),
            "--provider",
            "native",
            "--declarations",
            str(out_file),
        ]
    )
    assert proc.returncode == 0, proc.stderr
    decls = json.loads(out_file.read_text(encoding="utf-8"))["declarations"]
    (decl,) = [d for d in decls if d["kind"] == "Phase1Controls"]
    by_name = {c["name"]: c for c in decl["controls"] if "name" in c}
    assert by_name["gain"]["role"] == "BIDIRECTIONAL", by_name["gain"]
    expected_kinds = {
        "gain": "float",
        "op": "choice",
        "custom_slider": "x-acme.custom_slider",
        "data_path": "path",
        "code_src": "code",
        "notes": "markdown",
        "features": "tree",
        "cfg_table": "table",
        "watch_dirs": "list",
        "permissions": "permission_tree",
        "table_view": "display",
        "pct": "progress",
        "trigger_btn": "action",
    }
    for name, kind in expected_kinds.items():
        assert by_name[name]["kind"] == kind, f"{name}: expected {kind}, got {by_name[name]}"


def test_f8_phase1_plugin_emits_layout_items_and_show_when(
    tmp_path: Path, build_plugin, cargo_target_dir, rust_tool
):
    res = build_plugin(
        FIXTURES_DIR / "phase1_plugin",
        work_dir=tmp_path / "p1_layout",
        lib=True,
        features=("library",),
    )
    assert res.returncode == 0, f"phase1_plugin build failed:\n{res.stderr}"
    artefact = cargo_target_dir / "debug" / cdylib_filename("e2e_phase1_plugin")
    comp_exe = rust_tool("weave-component", package="weave-provider")
    out_file = tmp_path / "decls.json"
    proc = _run([str(comp_exe), str(artefact), "--provider", "native", "--declarations", str(out_file)])
    assert proc.returncode == 0, proc.stderr
    decl = json.loads(out_file.read_text(encoding="utf-8"))["declarations"][0]
    kinds = [c["kind"] for c in decl["controls"]]
    assert "heading" in kinds and "separator" in kinds, f"Missing heading/separator in {kinds}"
    slider = next(c for c in decl["controls"] if c.get("name") == "custom_slider")
    assert slider.get("show_when", {}).get("control") == "op", slider


def test_f8_phase1_plugin_declares_dynamic_structure_and_resident_flag(
    tmp_path: Path, build_plugin, cargo_target_dir, rust_tool
):
    res = build_plugin(
        FIXTURES_DIR / "phase1_plugin",
        work_dir=tmp_path / "p1_dyn",
        lib=True,
        features=("library",),
    )
    assert res.returncode == 0, f"phase1_plugin build failed:\n{res.stderr}"
    artefact = cargo_target_dir / "debug" / cdylib_filename("e2e_phase1_plugin")
    comp_exe = rust_tool("weave-component", package="weave-provider")
    out_file = tmp_path / "decls.json"
    proc = _run([str(comp_exe), str(artefact), "--provider", "native", "--declarations", str(out_file)])
    assert proc.returncode == 0, proc.stderr
    decl = json.loads(out_file.read_text(encoding="utf-8"))["declarations"][0]
    assert decl["structure"]["dynamic"] is True, decl["structure"]
    assert decl.get("resident") is True, decl


def test_f8_phase1_plugin_executes_dynamic_hooks_and_action_via_control(
    tmp_path: Path, build_plugin, cargo_target_dir, rust_tool, manifest_writer
):
    res = build_plugin(
        FIXTURES_DIR / "phase1_plugin",
        work_dir=tmp_path / "p1_ctrl",
        lib=True,
        features=("library",),
    )
    assert res.returncode == 0, f"phase1_plugin build failed:\n{res.stderr}"
    artefact = cargo_target_dir / "debug" / cdylib_filename("e2e_phase1_plugin")
    sets_root = tmp_path / "sets"
    manifest_writer(
        sets_root / "e2e_phase1",
        "e2e_phase1",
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
        dst_uid = client.call(
            "node.add",
            kind="weave.demo.slow",
            params={"duration_s": 0.01},
            pos=[300, 0],
        )["uid"]
        client.call("wire.connect", src=uid, output="on_saved", dst=dst_uid, input="in")
        client.call("graph.evaluate")
        client.call("events.take")
        desc = client.call("node.describe", uid=uid)
        out_names = {p["name"] for p in desc["outputs"]}
        assert "scaled_extra" in out_names, f"DynamicNode::structure() port missing: {out_names}"
        client.call("node.press", uid=uid, action="trigger_btn")
        events = client.call("events.take")["events"]
        assert any(
            e.get("kind") == "display" and e.get("uid") == uid and e.get("detail") == "md_view"
            for e in events
        ), f"Expected Display event from trigger_btn on_action: {events}"
        assert any(
            e.get("kind") == "dirty" and e.get("uid") == dst_uid for e in events
        ), f"Expected Pulse->Dirty event on downstream node {dst_uid}: {events}"
        assert client.call("node.describe", uid=uid)["displays"].get("md_view") == "**Triggered**"
        assert client.call("node.describe", uid=dst_uid)["dirty"] is True


# ── F9: Frozen strictly additive weave-node 1.3 contract ─────────────────────


def test_f9_weave_node_13_contract_directory_and_wit_exist():
    dir_13 = RUST_ROOT / "crates" / "weave-contracts" / "contracts" / "weave-node" / "1.3"
    assert dir_13.is_dir(), f"Frozen weave-node 1.3 contract folder missing at {dir_13}"
    for fname in ("types.wit", "host.wit", "node.wit", "weave_node.h", "process.md"):
        assert (dir_13 / fname).is_file(), f"Missing {fname} in weave-node 1.3 contract"


def test_f9_weave_node_13_is_frozen_and_passes_revisions_rs():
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


def test_f9_weave_node_13_wit_exposes_display_progress_stream_pulse_and_hooks():
    dir_13 = RUST_ROOT / "crates" / "weave-contracts" / "contracts" / "weave-node" / "1.3"
    assert dir_13.is_dir(), f"Missing {dir_13}"
    host_wit = (dir_13 / "host.wit").read_text(encoding="utf-8")
    node_wit = (dir_13 / "node.wit").read_text(encoding="utf-8")
    for fn in ("display:", "stream:", "pulse:"):
        assert fn in host_wit, f"Missing {fn} in 1.3/host.wit"
    assert "progress:" in host_wit
    for hook in ("facts", "on-action", "on-finished"):
        assert hook in node_wit, f"Missing {hook} hook in 1.3/node.wit"
    assert "shape" in node_wit or "structure" in node_wit, "Missing shape/structure hook in 1.3/node.wit"


def test_f9_weave_node_13_c_header_preserves_11_symbols_and_defines_13_revision():
    hdr = RUST_ROOT / "crates" / "weave-contracts" / "contracts" / "weave-node" / "1.3" / "weave_node.h"
    assert hdr.is_file(), f"Missing {hdr}"
    text = hdr.read_text(encoding="utf-8")
    assert '#define WEAVE_NODE_REVISION "weave-node 1.3"' in text, "Missing 1.3 revision macro"
    for sym in (
        "weave_node_revision",
        "weave_node_declarations",
        "weave_node_compute",
        "weave_node_migrate",
        "weave_node_set_threads",
        "weave_node_release",
    ):
        assert f"{sym}(" in text, f"1.1 C symbol {sym} dropped from 1.3 header"


def test_f9_weave_node_13_process_md_adds_13_ops_and_preserves_resident():
    proc_md = RUST_ROOT / "crates" / "weave-contracts" / "contracts" / "weave-node" / "1.3" / "process.md"
    assert proc_md.is_file(), f"Missing {proc_md}"
    text = proc_md.read_text(encoding="utf-8")
    for op in ("display", "stream", "pulse", "facts", "on_action", "on_finished", "release"):
        assert f'"op": "{op}"' in text, f"Missing op {op!r} in 1.3/process.md"
    assert "shape" in text or "structure" in text


# ── F10: PluginKernel, worker.py 1.3 parity, manifests & conformance ─────────


def test_f10_phase1_plugin_conforms_identically_across_cdylib_and_process(
    tmp_path: Path, build_plugin, cargo_target_dir, rust_tool, manifest_writer
):
    assert (
        build_plugin(
            FIXTURES_DIR / "phase1_plugin",
            work_dir=tmp_path / "c_lib",
            lib=True,
            features=("library",),
        ).returncode
        == 0
    ), "phase1_plugin cdylib build failed"
    assert (
        build_plugin(
            FIXTURES_DIR / "phase1_plugin",
            work_dir=tmp_path / "c_proc",
            bin_name="e2e-phase1-plugin-process",
            features=("process",),
        ).returncode
        == 0
    ), "phase1_plugin process build failed"

    conform_exe = rust_tool("weave-conform", package="weave-provider")
    lib_art = cargo_target_dir / "debug" / cdylib_filename("e2e_phase1_plugin")
    proc_art = cargo_target_dir / "debug" / f"e2e-phase1-plugin-process{EXE}"
    for label, prov, art in (("lib", "native", lib_art), ("proc", "process", proc_art)):
        sdir = tmp_path / f"set_{label}"
        manifest_writer(
            sdir,
            f"e2e_{label}",
            artefact=art,
            provider=prov,
            contract="weave-node 1.3",
            capabilities={"threads": True},
            nodes=["Phase1Controls"],
        )
        out = _run([str(conform_exe), str(sdir), "--json"])
        assert out.returncode == 0, f"{label} conformance failed:\n{out.stdout}\n{out.stderr}"


@pytest.mark.skipif(not has_wasm32_wasip2(), reason="wasm32-wasip2 target sysroot not installed")
def test_f10_phase1_plugin_conforms_on_wasm32_wasip2(
    tmp_path: Path, build_plugin, cargo_target_dir, rust_tool, manifest_writer
):
    res = build_plugin(
        FIXTURES_DIR / "phase1_plugin",
        work_dir=tmp_path / "c_wasm",
        lib=True,
        target="wasm32-wasip2",
        release=True,
    )
    assert res.returncode == 0, f"phase1_plugin wasm32-wasip2 build failed:\n{res.stderr}"
    wasm_art = cargo_target_dir / "wasm32-wasip2" / "release" / "e2e_phase1_plugin.wasm"
    sdir = tmp_path / "set_wasm"
    manifest_writer(
        sdir,
        "e2e_wasm",
        artefact=wasm_art,
        provider="wasm",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["Phase1Controls"],
    )
    conform_exe = rust_tool("weave-conform", package="weave-provider")
    out = _run([str(conform_exe), str(sdir), "--json"])
    assert out.returncode == 0, f"WASM conformance failed:\n{out.stdout}\n{out.stderr}"


def test_f10_python_worker_speaks_weave_node_13_displays_stream_and_hooks():
    nodes_py = FIXTURES_DIR / "python_worker_plugin" / "nodes.py"
    with WorkerWireClient([sys.executable, "-m", "weave.sdk.worker", str(nodes_py)]) as w:
        hello, _ = w.recv() or ({}, b"")
        assert hello.get("revision") == "weave-node 1.3", (
            f"Expected worker.py REVISION == 'weave-node 1.3', got {hello!r}"
        )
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
        ops = [h.get("op") for h, _ in frames]
        display_names = {h.get("name") for h, _ in frames if h.get("op") == "display"}
        assert {"table_out", "plot_out", "md_out", "code_out"} <= display_names, frames
        assert any(h.get("op") == "stream" and h.get("port") == "y" for h, _ in frames), ops
        assert "progress" in ops, f"Expected progress frames, got ops={ops}"
        assert frames[-1][0]["op"] == "result", frames[-1]
        vals = {name: val for name, val in frames[-1][0]["outputs"]}
        assert vals["y"] == {"float": 8.0}, vals
        assert vals["scaled_copy"] == {"float": 8.0}, vals

        w.send(
            {
                "op": "facts",
                "kind": "WorkerPhase1Node",
                "values": [["mode", {"text": "scale"}]],
                "state": None,
            }
        )
        facts_resp, _ = w.recv() or ({}, b"")
        assert facts_resp.get("op") == "facts_result", facts_resp
        assert facts_resp.get("facts") == {"mode": "scale"}, facts_resp

        w.send(
            {
                "op": "structure",
                "kind": "WorkerPhase1Node",
                "facts": {"mode": "scale"},
                "state": None,
            }
        )
        struct_resp, _ = w.recv() or ({}, b"")
        assert struct_resp.get("op") == "structure_result", struct_resp
        out_names = [o["name"] for o in struct_resp["structure"]["outputs"]]
        assert "scaled_copy" in out_names, struct_resp

        w.send(
            {
                "op": "on_action",
                "kind": "WorkerPhase1Node",
                "instance": 1,
                "action": "save_btn",
                "params": {"x": 4.0, "mode": "scale"},
                "cached": [],
                "state": None,
            }
        )
        act_resp, _ = w.recv() or ({}, b"")
        assert act_resp.get("op") == "hook_result", act_resp
        effects = act_resp.get("effects", [])
        assert any(e.get("kind") == "display" and e.get("name") == "md_out" for e in effects), effects
        assert any(e.get("kind") == "pulse" and e.get("port") == "on_saved" for e in effects), effects

        w.send(
            {
                "op": "on_finished",
                "kind": "WorkerPhase1Node",
                "instance": 1,
                "params": {"x": 4.0, "mode": "scale"},
                "cached": [["y", {"float": 8.0}]],
                "state": None,
            }
        )
        fin_resp, _ = w.recv() or ({}, b"")
        assert fin_resp.get("op") == "hook_result", fin_resp
        fin_effects = fin_resp.get("effects", [])
        assert any(
            e.get("kind") == "display" and e.get("name") == "diff_out" for e in fin_effects
        ), fin_effects


def test_f10_numpy_manifest_exists_valid_and_runs_under_worker(rust_tool):
    manifest = ROOT / "weave" / "plugins" / "numpy" / "weave-plugin.toml"
    assert manifest.is_file(), f"Missing {manifest} (R2.3)"
    text = manifest.read_text(encoding="utf-8")
    assert 'publisher = "weave"' in text and 'provider = "python"' in text
    init_py = ROOT / "weave" / "plugins" / "numpy" / "__init__.py"
    with WorkerWireClient([sys.executable, "-m", "weave.sdk.worker", str(init_py)]) as w:
        hello, _ = w.recv() or ({}, b"")
        assert hello["op"] == "hello"
        w.send({"op": "describe"})
        resp, _ = w.recv() or ({}, b"")
        assert len(resp["declarations"]) == 33


def test_f10_polars_manifest_exists_valid_and_runs_under_worker():
    manifest = ROOT / "weave" / "plugins" / "polars" / "weave-plugin.toml"
    assert manifest.is_file(), f"Missing {manifest} (R2.3)"
    text = manifest.read_text(encoding="utf-8")
    assert 'publisher = "weave"' in text and 'provider = "python"' in text
    init_py = ROOT / "weave" / "plugins" / "polars" / "__init__.py"
    with WorkerWireClient([sys.executable, "-m", "weave.sdk.worker", str(init_py)]) as w:
        hello, _ = w.recv() or ({}, b"")
        assert hello["op"] == "hello"
        w.send({"op": "describe"})
        resp, _ = w.recv() or ({}, b"")
        assert len(resp["declarations"]) == 3
