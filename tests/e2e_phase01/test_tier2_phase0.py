# -*- coding: utf-8 -*-
"""Tier 2 boundary, negative & corner-case E2E tests for Phase 0 (R1: F1-F6, 30 tests)."""
from __future__ import annotations

import importlib.util
import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

from tests.e2e_phase01.harness import (
    FIXTURES_DIR,
    ROOT,
    RUST_ROOT,
    WorkerWireClient,
    build_plugin_crate,
    cdylib_filename,
    env_with_home,
    find_plugin_kind,
    run_cargo_test_checked,
    stage_crate_copy,
)

pytestmark = pytest.mark.tier2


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


# ── F1: .gitattributes & LF WIT normalization boundary/negative ──────────────


def test_f1_wit_files_have_no_utf8_bom_or_trailing_cr():
    wit_roots = [
        RUST_ROOT / "crates" / "weave-contracts" / "contracts",
        RUST_ROOT / "sdk" / "weave-node" / "wit",
    ]
    wit_files = [p for root in wit_roots if root.exists() for p in root.rglob("*.wit")]
    assert wit_files
    bad = []
    for p in wit_files:
        raw = p.read_bytes()
        if raw.startswith(b"\xef\xbb\xbf") or b"\r" in raw:
            bad.append(str(p.relative_to(ROOT)))
    assert not bad, f"WIT files contain UTF-8 BOM or CR bytes: {bad}"


def test_f1_revisions_test_detects_crlf_tampering_on_frozen_digest(
    tmp_path: Path, cargo_target_dir
):
    staged = stage_crate_copy(RUST_ROOT / "crates" / "weave-contracts", tmp_path / "wc")
    ws_toml = (RUST_ROOT / "Cargo.toml").read_text(encoding="utf-8")
    ws_inherited = ws_toml[ws_toml.index("[workspace.package]") :]
    cargo_toml = staged / "Cargo.toml"
    cargo_toml.write_text(
        cargo_toml.read_text(encoding="utf-8") + "\n[workspace]\n\n" + ws_inherited,
        encoding="utf-8",
    )
    wit_path = staged / "contracts" / "weave-node" / "1.0" / "node.wit"
    lf_bytes = wit_path.read_bytes()
    assert b"\r\n" not in lf_bytes, "1.0/node.wit itself must be LF"
    wit_path.write_bytes(lf_bytes.replace(b"\n", b"\r\n"))

    proc = _run(
        [
            "cargo",
            "test",
            "--offline",
            "--manifest-path",
            str(cargo_toml),
            "--test",
            "revisions",
            "a_frozen_revision_is_what_it_was_frozen_as",
        ],
        env={"CARGO_TARGET_DIR": str(cargo_target_dir), "CARGO_NET_OFFLINE": "true"},
    )
    combined = proc.stdout + "\n" + proc.stderr
    assert proc.returncode != 0, f"Expected revisions test to reject CRLF tampering:\n{combined}"
    assert "changed since it was frozen" in combined, combined


def test_f1_git_check_attr_reports_lf_across_all_wit_revisions():
    wit_dir = RUST_ROOT / "crates" / "weave-contracts" / "contracts"
    for wit in wit_dir.rglob("*.wit"):
        proc = _run(["git", "check-attr", "eol", "--", str(wit.relative_to(ROOT))])
        assert proc.returncode == 0
        assert "eol: lf" in proc.stdout.lower(), f"{wit}: {proc.stdout!r}"


def test_f1_sdk_wit_dir_matches_contract_wit_lf_policy():
    sdk_wit = RUST_ROOT / "sdk" / "weave-node" / "wit"
    assert sdk_wit.is_dir()
    for wit in sdk_wit.rglob("*.wit"):
        raw = wit.read_bytes()
        assert b"\r\n" not in raw, f"{wit} contains CRLF"
        proc = _run(["git", "check-attr", "eol", "--", str(wit.relative_to(ROOT))])
        assert "eol: lf" in proc.stdout.lower(), f"{wit}: {proc.stdout!r}"


def test_f1_weave_contracts_rejects_unknown_or_malformed_contract_refs():
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(RUST_ROOT / "Cargo.toml"),
            "-p",
            "weave-contracts",
            "--test",
            "revisions",
            "a_stable_revision_binds_and_others_say_why_not",
        ],
        min_passed=1,
    )


# ── F2: Place::plugin_data() & $HOME/USERPROFILE boundary/negative ───────────


def test_f2_place_plugin_data_handles_missing_home_and_userprofile(provider_probe: Path):
    for env in (
        env_with_home(home=None, userprofile=None),
        env_with_home(home="", userprofile=""),
    ):
        proc = _run([str(provider_probe), "plugin-data", "missing_set"], env=env, replace_env=True)
        assert proc.returncode == 0, f"{proc.stdout}\n{proc.stderr}"
        data = json.loads(proc.stdout)
        assert data["plugin_data"] is None, f"Expected None when HOME/USERPROFILE unset: {data}"


def test_f2_userprofile_with_spaces_resolves_plugin_data_without_panic(
    tmp_path: Path, provider_probe: Path
):
    spaced = tmp_path / "Profile With Spaces"
    spaced.mkdir()
    proc = _run(
        [str(provider_probe), "plugin-data", "spaced_set"],
        env=env_with_home(home=None, userprofile=str(spaced)),
        replace_env=True,
    )
    assert proc.returncode == 0, f"{proc.stdout}\n{proc.stderr}"
    data = json.loads(proc.stdout)
    expected = spaced / ".weave" / "plugins" / "spaced_set" / "data"
    assert data["plugin_data"] == str(expected), data
    assert expected.is_dir(), f"Expected plugin_data directory at {expected}"


def test_f2_wasm_sandbox_handles_missing_home_subdir_gracefully(
    tmp_path: Path, provider_probe: Path
):
    # When $HOME/does_not_exist is requested in fs capabilities, Sandbox omits non-existent dirs.
    proc = _run(
        [str(provider_probe), "sandbox-home", "$HOME", "$HOME/does_not_exist"],
        env=env_with_home(home=None, userprofile=str(tmp_path)),
        replace_env=True,
    )
    assert proc.returncode == 0, f"{proc.stdout}\n{proc.stderr}"
    dirs = json.loads(proc.stdout)["dirs"]
    guests = [d["guest"] for d in dirs]
    assert guests == ["/home"], f"Expected missing $HOME/does_not_exist omitted, got: {dirs}"


def test_f2_wasm_sandbox_expands_home_and_userprofile_equally(
    tmp_path: Path, provider_probe: Path
):
    sub = tmp_path / "sub"
    sub.mkdir()
    via_home = _run(
        [str(provider_probe), "sandbox-home", "$HOME", "$HOME/sub"],
        env=env_with_home(home=str(tmp_path), userprofile=None),
        replace_env=True,
    )
    via_prof = _run(
        [str(provider_probe), "sandbox-home", "$HOME", "$HOME/sub"],
        env=env_with_home(home=None, userprofile=str(tmp_path)),
        replace_env=True,
    )
    assert via_home.returncode == 0 and via_prof.returncode == 0
    dirs_home = json.loads(via_home.stdout)["dirs"]
    dirs_prof = json.loads(via_prof.stdout)["dirs"]
    assert dirs_home == dirs_prof, (dirs_home, dirs_prof)
    assert dirs_home == [
        {"host": str(tmp_path), "guest": "/home", "writable": True},
        {"host": str(sub), "guest": "/home/sub", "writable": True},
    ]


def test_f2_place_plugin_data_prefers_home_over_userprofile_when_both_set(
    tmp_path: Path, provider_probe: Path
):
    home = tmp_path / "explicit_home"
    prof = tmp_path / "fallback_prof"
    home.mkdir()
    prof.mkdir()
    proc = _run(
        [str(provider_probe), "plugin-data", "pref_set"],
        env=env_with_home(home=str(home), userprofile=str(prof)),
        replace_env=True,
    )
    assert proc.returncode == 0, f"{proc.stdout}\n{proc.stderr}"
    data = json.loads(proc.stdout)
    expected = home / ".weave" / "plugins" / "pref_set" / "data"
    assert data["plugin_data"] == str(expected), data
    assert expected.is_dir(), f"Expected HOME plugin_data dir created at {expected}"
    assert not (prof / ".weave").exists(), "USERPROFILE must not be touched when HOME is set"


# ── F3: DemoSpin, WL208 & WL516 boundary/negative ───────────────────────────


def test_f3_demo_spin_work_one_boundary_and_negative_delay(
    tmp_path: Path, cargo_target_dir, rust_tool, manifest_writer
):
    # Run DemoSpin via weave-control with boundary params: work=1, delay_ms=-5.
    proc = _run(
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
    assert proc.returncode == 0, proc.stderr
    artefact = cargo_target_dir / "debug" / cdylib_filename("demo_kernels")
    sets_root = tmp_path / "sets"
    manifest_writer(
        sets_root / "demo_b",
        "demo_b",
        artefact=artefact,
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["DemoGain", "DemoSpin", "DemoFail"],
    )
    from tests.e2e_phase01.harness import ControlRpcClient

    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, ["--plugins", str(sets_root), "--grant-new"]) as client:
        client.call("weave.handshake", revision="1.1-draft")
        client.call("plugins.load", roots=[str(sets_root)])
        spin_kind = find_plugin_kind(client, "DemoSpin")
        uid = client.call(
            "node.add",
            kind=spin_kind,
            params={"work": 1, "delay_ms": -5},
            pos=[0, 0],
        )["uid"]
        ev = client.call("graph.evaluate")
        assert ev["errors"] == [], ev
        req = client.call("node.request", uid=uid, port="threads")
        assert req["value"] >= 1


def test_f3_demo_fail_panic_does_not_unwind_host_process(
    tmp_path: Path, cargo_target_dir, rust_tool, manifest_writer
):
    proc = _run(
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
    assert proc.returncode == 0, proc.stderr
    artefact = cargo_target_dir / "debug" / cdylib_filename("demo_kernels")
    sets_root = tmp_path / "sets"
    manifest_writer(
        sets_root / "demo_f",
        "demo_f",
        artefact=artefact,
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["DemoFail", "DemoGain"],
    )
    from tests.e2e_phase01.harness import ControlRpcClient

    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, ["--plugins", str(sets_root), "--grant-new"]) as client:
        client.call("weave.handshake", revision="1.1-draft")
        client.call("plugins.load", roots=[str(sets_root)])
        fail_kind = find_plugin_kind(client, "DemoFail")
        gain_kind = find_plugin_kind(client, "DemoGain")
        fail_uid = client.call(
            "node.add", kind=fail_kind, params={"panic": True}, pos=[0, 0]
        )["uid"]
        gain_uid = client.call(
            "node.add", kind=gain_kind, params={"k": 4.0}, pos=[200, 0]
        )["uid"]
        client.call("graph.evaluate")
        desc = client.call("node.describe", uid=fail_uid)
        assert desc.get("error"), f"Expected DemoFail error recorded cleanly: {desc}"
        # Host stays healthy and subsequent nodes still evaluate.
        assert client.call("node.describe", uid=gain_uid)["kind"] == gain_kind


def test_f3_demo_fail_abort_isolated_in_process_provider(
    tmp_path: Path, cargo_target_dir, rust_tool, manifest_writer
):
    from tests.e2e_phase01.harness import EXE, ControlRpcClient

    proc = _run(
        [
            "cargo",
            "build",
            "--offline",
            "--manifest-path",
            str(RUST_ROOT / "Cargo.toml"),
            "-p",
            "demo-kernels",
            "--bin",
            "demo-kernels-process",
            "--features",
            "process",
        ],
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )
    assert proc.returncode == 0, proc.stderr
    artefact = cargo_target_dir / "debug" / f"demo-kernels-process{EXE}"
    sets_root = tmp_path / "sets"
    manifest_writer(
        sets_root / "demo_p",
        "demo_p",
        artefact=artefact,
        provider="process",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["DemoFail", "DemoGain"],
    )
    ctrl_exe = rust_tool("weave-control", package="weave-control", features=("plugins",))
    with ControlRpcClient(ctrl_exe, ["--plugins", str(sets_root), "--grant-new"]) as client:
        client.call("weave.handshake", revision="1.1-draft")
        client.call("plugins.load", roots=[str(sets_root)])
        fail_kind = find_plugin_kind(client, "DemoFail")
        fail_uid = client.call(
            "node.add", kind=fail_kind, params={"abort": True}, pos=[0, 0]
        )["uid"]
        client.call("graph.evaluate")
        desc = client.call("node.describe", uid=fail_uid)
        assert desc.get("error"), f"Expected process abort reported as node error: {desc}"


def test_f3_weave_conform_exits_one_when_wl208_fails_on_demo_spin(
    tmp_path: Path, cargo_target_dir, rust_tool, manifest_writer
):
    # Build a standalone minimal_plugin variant that sleeps past cancel_after+cancel_grace (600ms)
    # without checking ctx.cancelled() so weave-conform CLI catches WL208 with exit code 1.
    staged = stage_crate_copy(FIXTURES_DIR / "minimal_plugin", tmp_path / "slow_ignore")
    (staged / "Cargo.toml").write_text(
        (staged / "Cargo.toml").read_text(encoding="utf-8").replace(
            'name = "e2e-minimal-plugin"', 'name = "e2e-wl208-probe"'
        ),
        encoding="utf-8",
    )
    lib_rs = staged / "src" / "lib.rs"
    lib_rs.write_text(
        lib_rs.read_text(encoding="utf-8").replace(
            "self.y = self.x * self.k;",
            "std::thread::sleep(std::time::Duration::from_millis(1200));\n        self.y = self.x * self.k;",
        ),
        encoding="utf-8",
    )
    res_b = build_plugin_crate(staged, cargo_target_dir, lib=True, features=("library",))
    assert res_b.returncode == 0, res_b.stderr
    artefact = cargo_target_dir / "debug" / cdylib_filename("e2e_wl208_probe")
    set_dir = tmp_path / "wl208_set"
    manifest_writer(
        set_dir,
        "wl208_probe",
        artefact=artefact,
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["MinimalGain"],
    )
    conform_exe = rust_tool("weave-conform", package="weave-provider")
    res = _run([str(conform_exe), str(set_dir), "--json", "--time-ms", "5000"])
    assert res.returncode == 1, f"Expected WL208 exit 1, got {res.returncode}: {res.stdout}"
    findings = json.loads(res.stdout)["findings"]
    assert any(f["kind"] == "MinimalGain" and f["rule"] == "WL208" for f in findings), findings


def test_f3_weave_lint_rust_cli_test_passes(cargo_target_dir):
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(RUST_ROOT / "Cargo.toml"),
            "-p",
            "weave-lint-rust",
            "--test",
            "cli",
        ],
        min_passed=1,
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )


# ── F4: Headless Python worker & discovery boundary/negative ─────────────────


def test_f4_registration_qt_missing_does_not_swallow_non_qt_import_error():
    code = (
        "from weave.spec.registration import _qt_missing\n"
        "assert _qt_missing(ImportError('No module named PySide6.QtCore', name='PySide6.QtCore'))\n"
        "assert _qt_missing(ImportError('No module named shiboken6.Shiboken', name='shiboken6.Shiboken'))\n"
        "assert not _qt_missing(ImportError('No module named nonexistent_dep', name='nonexistent_dep'))\n"
        "print('OK')\n"
    )
    proc = _run([sys.executable, "-c", code])
    assert proc.returncode == 0 and "OK" in proc.stdout, f"{proc.stdout}\n{proc.stderr}"


def test_f4_suite_loader_discover_suites_tolerates_unreadable_builtin_root():
    code = (
        "import os, pathlib\n"
        "os.environ['WEAVE_HEADLESS'] = '1'\n"
        "from weave.engine import suite_loader\n"
        "orig = pathlib.Path.iterdir\n"
        "def boom(self):\n"
        "    if self.name == 'plugins':\n"
        "        raise OSError('simulated IO error')\n"
        "    return orig(self)\n"
        "pathlib.Path.iterdir = boom\n"
        "found = suite_loader.discover_suites()\n"
        "assert isinstance(found, list)\n"
        "print('OK')\n"
    )
    proc = _run([sys.executable, "-c", code])
    assert proc.returncode == 0 and "OK" in proc.stdout, f"{proc.stdout}\n{proc.stderr}"


def test_f4_package_definitions_on_empty_directory_returns_empty_list(tmp_path: Path):
    empty = tmp_path / "empty_pkg"
    empty.mkdir()
    (empty / "__init__.py").write_text("", encoding="utf-8")
    code = (
        "import os; os.environ['WEAVE_HEADLESS'] = '1'\n"
        "from weave.sdk import package_definitions\n"
        f"assert package_definitions({str(empty)!r}) == []\n"
        "print('OK')\n"
    )
    proc = _run([sys.executable, "-c", code])
    assert proc.returncode == 0 and "OK" in proc.stdout, f"{proc.stdout}\n{proc.stderr}"


def test_f4_python_worker_exits_nonzero_on_empty_file_and_bad_args(tmp_path: Path):
    empty_py = tmp_path / "empty_nodes.py"
    empty_py.write_text("# no nodes\n", encoding="utf-8")
    proc_empty = _run([sys.executable, "-m", "weave.sdk.worker", str(empty_py)])
    assert proc_empty.returncode == 1
    proc_bad = _run([sys.executable, "-m", "weave.sdk.worker"])
    assert proc_bad.returncode == 2


def test_f4_python_worker_returns_error_frame_on_unknown_op_and_stays_alive():
    nodes_py = FIXTURES_DIR / "python_worker_plugin" / "nodes.py"
    with WorkerWireClient([sys.executable, "-m", "weave.sdk.worker", str(nodes_py)]) as w:
        hello, _ = w.recv() or ({}, b"")
        assert hello["op"] == "hello"
        w.send({"op": "bogus_op"})
        err, _ = w.recv() or ({}, b"")
        assert err["op"] == "error"
        w.send({"op": "describe"})
        decls, _ = w.recv() or ({}, b"")
        assert decls["op"] == "declarations" and len(decls["declarations"]) == 2


# ── F5: Unified Cargo workspace boundary/negative ────────────────────────────


def test_f5_cargo_metadata_confirms_single_workspace_root():
    proc = _run(
        [
            "cargo",
            "metadata",
            "--offline",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
            str(RUST_ROOT / "Cargo.toml"),
        ]
    )
    assert proc.returncode == 0, proc.stderr
    meta = json.loads(proc.stdout)
    assert Path(meta["workspace_root"]).resolve() == RUST_ROOT.resolve()
    names = {p["name"] for p in meta["packages"]}
    assert "weave-gpui" in names and "weave-core" in names


def test_f5_default_members_exclude_weave_gpui_for_headless_ci():
    proc = _run(
        [
            "cargo",
            "metadata",
            "--offline",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
            str(RUST_ROOT / "Cargo.toml"),
        ]
    )
    meta = json.loads(proc.stdout)
    default_ids = set(meta["workspace_default_members"])
    gpui_id = next(p["id"] for p in meta["packages"] if p["name"] == "weave-gpui")
    assert gpui_id not in default_ids, "weave-gpui must remain excluded from default-members"


def test_f5_cargo_check_locked_succeeds_with_single_lockfile():
    proc = _run(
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
        ]
    )
    assert proc.returncode == 0, f"Unified Cargo.lock out of sync:\n{proc.stderr}"


def test_f5_smoke_bundled_and_gpui_gate_use_unified_target_dir():
    import tests.test_gpui_gate as gpui_gate

    smoke_path = RUST_ROOT / "apps" / "weave-gpui" / "tools" / "smoke_bundled.py"
    spec = importlib.util.spec_from_file_location("e2e_smoke_bundled_probe", smoke_path)
    assert spec is not None and spec.loader is not None
    smoke_mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(smoke_mod)

    unified_debug = (RUST_ROOT / "target" / "debug").resolve()
    assert gpui_gate.RUST_WORKSPACE.resolve() == RUST_ROOT.resolve()
    assert smoke_mod.GPUI.resolve().parent == unified_debug
    assert smoke_mod.CONTROL.resolve().parent == unified_debug


def test_f5_no_separate_gpui_target_or_lockfile_present():
    gpui_dir = RUST_ROOT / "apps" / "weave-gpui"
    assert not (gpui_dir / "Cargo.lock").exists()
    assert not (gpui_dir / "target").exists()


# ── F6: Python/Qt UI freeze boundary/negative ────────────────────────────────


def test_f6_frozen_qt_trees_contain_no_x_vendor_extension_dispatch():
    for d in (ROOT / "weave" / "canvas", ROOT / "weave" / "widgets", ROOT / "weave" / "widgetcore"):
        for py in d.rglob("*.py"):
            text = py.read_text(encoding="utf-8", errors="ignore")
            assert "ControlRenderer" not in text and "BodyRenderer" not in text, (
                f"Extension renderer added to frozen Qt file {py}"
            )


def test_f6_frozen_qt_trees_unreferenced_by_rust_crates():
    for rs in (RUST_ROOT / "crates").rglob("*.rs"):
        for line in rs.read_text(encoding="utf-8", errors="ignore").splitlines():
            stripped = line.lstrip()
            if stripped.startswith(("//", "/*")):
                continue
            assert "weave.widgets" not in stripped and "weave.widgetcore" not in stripped, (
                f"Rust crate code references frozen Qt tree in {rs}: {stripped}"
            )


def test_f6_minimal_plugin_does_not_depend_on_python_or_qt(tmp_path: Path, build_plugin):
    res = build_plugin(
        FIXTURES_DIR / "minimal_plugin",
        work_dir=tmp_path / "min_pure",
        lib=True,
        features=("library",),
    )
    assert res.returncode == 0, res.stderr
    cargo_toml = (FIXTURES_DIR / "minimal_plugin" / "Cargo.toml").read_text(encoding="utf-8")
    assert "pyo3" not in cargo_toml and "PySide6" not in cargo_toml


def test_f6_headless_discovery_never_imports_frozen_canvas_or_widgets():
    code = (
        "import os, sys\n"
        "os.environ['WEAVE_HEADLESS'] = '1'\n"
        "from weave.sdk import package_definitions\n"
        "package_definitions('weave/plugins/numpy')\n"
        "package_definitions('weave/plugins/polars')\n"
        "bad = [m for m in sys.modules if m.startswith(('weave.canvas', 'weave.widgets', 'weave.widgetcore'))]\n"
        "assert not bad, f'Imported frozen Qt modules during discovery: {bad}'\n"
        "print('OK')\n"
    )
    proc = _run([sys.executable, "-c", code])
    assert proc.returncode == 0 and "OK" in proc.stdout, f"{proc.stdout}\n{proc.stderr}"


def test_f6_existing_test_declarations_runs_cleanly_without_env_hacks():
    proc = _run([sys.executable, "-m", "pytest", "tests/test_declarations.py"])
    assert proc.returncode == 0, f"{proc.stdout}\n{proc.stderr}"
