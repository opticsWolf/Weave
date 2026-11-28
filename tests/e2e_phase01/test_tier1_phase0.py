# -*- coding: utf-8 -*-
"""Tier 1 happy-path E2E tests for Phase 0 (R1: F1-F6, 30 tests)."""
from __future__ import annotations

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
    cdylib_filename,
    env_with_home,
    run_cargo_test_checked,
)

pytestmark = pytest.mark.tier1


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


# ── F1: .gitattributes & LF WIT normalization (revisions.rs) ─────────────────


def test_f1_gitattributes_exists_and_enforces_lf_on_wit():
    gitattr = ROOT / ".gitattributes"
    assert gitattr.is_file(), ".gitattributes missing at repository root (R1.1)"
    text = gitattr.read_text(encoding="utf-8")
    assert "*.wit" in text and "eol=lf" in text, f".gitattributes must enforce eol=lf on *.wit:\n{text}"


def test_f1_all_contract_wit_files_use_lf_line_endings():
    wit_roots = [
        RUST_ROOT / "crates" / "weave-contracts" / "contracts",
        RUST_ROOT / "sdk" / "weave-node" / "wit",
    ]
    wit_files = [p for root in wit_roots if root.exists() for p in root.rglob("*.wit")]
    assert wit_files, "Expected .wit files under weave-contracts/contracts and sdk/weave-node/wit"
    crlf = [str(p.relative_to(ROOT)) for p in wit_files if b"\r\n" in p.read_bytes()]
    assert not crlf, f"WIT files contain CRLF bytes: {crlf}"


def test_f1_weave_contracts_revisions_test_passes_on_windows():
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


def test_f1_git_check_attr_reports_lf_for_wit_contracts():
    sample_wit = RUST_ROOT / "crates" / "weave-contracts" / "contracts" / "weave-node" / "1.0" / "node.wit"
    proc = _run(["git", "check-attr", "eol", "--", str(sample_wit.relative_to(ROOT))])
    assert proc.returncode == 0, proc.stderr
    assert "eol: lf" in proc.stdout.lower(), f"Expected eol: lf attribute, got: {proc.stdout!r}"


def test_f1_gitattributes_covers_core_source_and_schema_extensions():
    gitattr = ROOT / ".gitattributes"
    assert gitattr.is_file(), ".gitattributes missing"
    text = gitattr.read_text(encoding="utf-8")
    for pattern in ("*.wit", "*.rs", "*.toml", "*.json"):
        assert pattern in text, f".gitattributes missing LF/text rule for {pattern}"


# ── F2: Place::plugin_data() & $HOME / USERPROFILE fallback ──────────────────


def test_f2_place_plugin_data_resolves_with_home_only(tmp_path: Path, provider_probe: Path):
    home = tmp_path / "home_dir"
    home.mkdir()
    proc = _run(
        [str(provider_probe), "plugin-data", "probe_home"],
        env=env_with_home(home=str(home), userprofile=None),
        replace_env=True,
    )
    assert proc.returncode == 0, f"{proc.stdout}\n{proc.stderr}"
    data = json.loads(proc.stdout)
    expected = home / ".weave" / "plugins" / "probe_home" / "data"
    assert data["plugin_data"] == str(expected), data
    assert expected.is_dir(), f"Expected plugin_data dir created at {expected}"


def test_f2_place_plugin_data_uses_userprofile_when_home_unset(
    tmp_path: Path, provider_probe: Path
):
    profile = tmp_path / "win_profile"
    profile.mkdir()
    proc = _run(
        [str(provider_probe), "plugin-data", "probe_prof"],
        env=env_with_home(home=None, userprofile=str(profile)),
        replace_env=True,
    )
    assert proc.returncode == 0, f"{proc.stdout}\n{proc.stderr}"
    data = json.loads(proc.stdout)
    expected = profile / ".weave" / "plugins" / "probe_prof" / "data"
    assert data["plugin_data"] == str(expected), data
    assert expected.is_dir(), f"Expected plugin_data dir created at {expected}"


def test_f2_wasm_sandbox_home_preopen_works_with_userprofile_fallback(
    tmp_path: Path, provider_probe: Path
):
    proc = _run(
        [str(provider_probe), "sandbox-home", "$HOME"],
        env=env_with_home(home=None, userprofile=str(tmp_path)),
        replace_env=True,
    )
    assert proc.returncode == 0, f"{proc.stdout}\n{proc.stderr}"
    dirs = json.loads(proc.stdout)["dirs"]
    assert dirs == [{"host": str(tmp_path), "guest": "/home", "writable": True}], dirs


def test_f2_place_plugin_data_creates_data_directory_on_demand(
    tmp_path: Path, provider_probe: Path
):
    profile = tmp_path / "auto_mkdir_profile"
    profile.mkdir()
    expected = profile / ".weave" / "plugins" / "auto_set" / "data"
    assert not expected.exists()
    proc = _run(
        [str(provider_probe), "plugin-data", "auto_set"],
        env=env_with_home(home=None, userprofile=str(profile)),
        replace_env=True,
    )
    assert proc.returncode == 0, f"{proc.stdout}\n{proc.stderr}"
    data = json.loads(proc.stdout)
    assert data["plugin_data"] == str(expected), data
    assert expected.is_dir(), f"Expected on-demand plugin_data directory at {expected}"


def test_f2_weave_provider_lib_and_native_pass_with_both_home_and_userprofile(
    tmp_path: Path, provider_probe: Path
):
    h1 = tmp_path / "h1"
    h2 = tmp_path / "h2"
    h1.mkdir()
    h2.mkdir()
    env = env_with_home(home=str(h1), userprofile=str(h2))
    probe = _run([str(provider_probe), "plugin-data", "both_set"], env=env, replace_env=True)
    assert probe.returncode == 0, f"{probe.stdout}\n{probe.stderr}"
    data = json.loads(probe.stdout)
    assert data["plugin_data"] == str(h1 / ".weave" / "plugins" / "both_set" / "data"), data
    assert not (h2 / ".weave").exists(), "USERPROFILE must not be used when HOME is set"
    run_cargo_test_checked(
        ["--manifest-path", str(RUST_ROOT / "Cargo.toml"), "-p", "weave-provider", "--lib"],
        min_passed=1,
        env=env,
        replace_env=True,
    )


# ── F3: DemoSpin broadcast(), WL208 grace & WL516 lock ───────────────────────


def test_f3_demo_spin_passes_weave_provider_native_test():
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(RUST_ROOT / "Cargo.toml"),
            "-p",
            "weave-provider",
            "--test",
            "native",
        ],
        min_passed=1,
    )


def test_f3_demo_spin_triggers_wl208_deterministically_in_conform_test():
    run_cargo_test_checked(
        [
            "--manifest-path",
            str(RUST_ROOT / "Cargo.toml"),
            "-p",
            "weave-provider",
            "--test",
            "conform",
        ],
        min_passed=1,
    )


def test_f3_weave_lint_rust_preserves_wl516_on_demo_spin(rust_tool, cargo_target_dir):
    lint_rust = rust_tool("weave-lint-rust", package="weave-lint-rust")
    proc = _run(
        [
            str(lint_rust),
            str(RUST_ROOT / "plugins" / "demo-kernels"),
            "--json",
            "--no-clippy",
            "--plugin",
            "demo",
            "--target-dir",
            str(cargo_target_dir),
        ]
    )
    assert proc.returncode in (0, 1), f"Expected clean/info/warn exit, got {proc.returncode}: {proc.stderr}"
    report = json.loads(proc.stdout)
    findings = report["findings"]
    assert any(f["kind"] == "DemoSpin" and f["rule"] == "WL516" for f in findings), (
        f"DemoSpin must retain WL516 finding for weave-lint-rust cli test: {findings}"
    )


def test_f3_demo_gain_passes_weave_conform_with_wl210_timing(
    tmp_path: Path, rust_tool, cargo_target_dir, manifest_writer
):
    # Build demo-kernels cdylib into isolated cargo_target_dir and conform DemoGain only.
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
    set_dir = tmp_path / "demo_gain_set"
    manifest_writer(
        set_dir,
        "demo_gain",
        artefact=artefact,
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["DemoGain"],
    )
    conform_exe = rust_tool("weave-conform", package="weave-provider")
    res = _run([str(conform_exe), str(set_dir), "--json"])
    assert res.returncode == 0, f"weave-conform failed: {res.stdout}\n{res.stderr}"
    payload = json.loads(res.stdout)
    assert payload["tier"] == 2
    assert any(f["kind"] == "DemoGain" and f["rule"] == "WL210" for f in payload["findings"])


def test_f3_minimal_plugin_compiles_and_passes_conform(
    tmp_path: Path, build_plugin, cargo_target_dir, rust_tool, manifest_writer
):
    res = build_plugin(
        FIXTURES_DIR / "minimal_plugin",
        work_dir=tmp_path / "crate",
        lib=True,
        features=("library",),
    )
    assert res.returncode == 0, f"minimal_plugin cdylib build failed:\n{res.stderr}"
    artefact = cargo_target_dir / "debug" / cdylib_filename("e2e_minimal_plugin")
    assert artefact.is_file(), f"Missing minimal_plugin cdylib at {artefact}"
    set_dir = tmp_path / "minimal_set"
    manifest_writer(
        set_dir,
        "e2e_minimal",
        artefact=artefact,
        provider="native",
        contract="weave-node 1.3",
        capabilities={"threads": True},
        nodes=["MinimalGain"],
    )
    conform_exe = rust_tool("weave-conform", package="weave-provider")
    conf = _run([str(conform_exe), str(set_dir), "--json"])
    assert conf.returncode == 0, f"minimal_plugin conform failed:\n{conf.stdout}\n{conf.stderr}"
    report = json.loads(conf.stdout)
    assert any(f["kind"] == "MinimalGain" and f["rule"] == "WL210" for f in report["findings"])


# ── F4: Headless Python worker & discovery seams ─────────────────────────────


def test_f4_suite_loader_catches_oserror_on_unreadable_directory(tmp_path: Path):
    code = (
        "import os, pathlib\n"
        "os.environ['WEAVE_HEADLESS'] = '1'\n"
        "from weave.engine import suite_loader\n"
        "bad = pathlib.Path(r'" + str(tmp_path) + "') / 'missing_dir'\n"
        "orig = pathlib.Path.iterdir\n"
        "def boom(self):\n"
        "    if self == bad:\n"
        "        raise PermissionError('denied')\n"
        "    return orig(self)\n"
        "pathlib.Path.iterdir = boom\n"
        "assert suite_loader._is_package_dir(bad) is False\n"
        "print('OK')\n"
    )
    proc = _run([sys.executable, "-c", code])
    assert proc.returncode == 0 and "OK" in proc.stdout, f"{proc.stdout}\n{proc.stderr}"


def test_f4_registration_qt_missing_recognizes_shiboken6(tmp_path: Path):
    blocked = tmp_path / "blocked"
    (blocked / "shiboken6").mkdir(parents=True)
    (blocked / "shiboken6" / "__init__.py").write_text(
        "raise ImportError('no shiboken6', name='shiboken6')\n", encoding="utf-8"
    )
    (blocked / "PySide6").mkdir(parents=True)
    (blocked / "PySide6" / "__init__.py").write_text(
        "raise ImportError('no PySide6', name='PySide6')\n", encoding="utf-8"
    )
    code = (
        "import os; os.environ['WEAVE_HEADLESS'] = '1'\n"
        "from weave.spec.registration import _qt_missing\n"
        "try:\n"
        "    import shiboken6\n"
        "except ImportError as exc:\n"
        "    assert _qt_missing(exc), f'Expected _qt_missing=True for shiboken6, got False: {exc}'\n"
        "print('OK')\n"
    )
    proc = _run(
        [sys.executable, "-c", code],
        env={"PYTHONPATH": os.pathsep.join([str(blocked), str(ROOT)])},
    )
    assert proc.returncode == 0 and "OK" in proc.stdout, f"{proc.stdout}\n{proc.stderr}"


def test_f4_package_definitions_loads_numpy_headless_without_shadowing(tmp_path: Path):
    blocked = tmp_path / "blocked"
    for pkg in ("PySide6", "shiboken6"):
        (blocked / pkg).mkdir(parents=True)
        (blocked / pkg / "__init__.py").write_text(
            f"raise ImportError('blocked {pkg}', name='{pkg}')\n", encoding="utf-8"
        )
    code = (
        "import os; os.environ['WEAVE_HEADLESS'] = '1'\n"
        "import numpy as np\n"
        "assert hasattr(np, 'ndarray'), 'PyPI numpy shadowed!'\n"
        "from weave.sdk import package_definitions\n"
        "defs = package_definitions('weave/plugins/numpy')\n"
        "assert len(defs) == 33, f'Expected 33 numpy nodes, got {len(defs)}'\n"
        "print('OK', len(defs))\n"
    )
    proc = _run(
        [sys.executable, "-c", code],
        env={"PYTHONPATH": os.pathsep.join([str(blocked), str(ROOT)])},
    )
    assert proc.returncode == 0 and "OK 33" in proc.stdout, f"{proc.stdout}\n{proc.stderr}"


def test_f4_package_definitions_loads_polars_headless_skipping_widgets(tmp_path: Path):
    blocked = tmp_path / "blocked"
    for pkg in ("PySide6", "shiboken6"):
        (blocked / pkg).mkdir(parents=True)
        (blocked / pkg / "__init__.py").write_text(
            f"raise ImportError('blocked {pkg}', name='{pkg}')\n", encoding="utf-8"
        )
    code = (
        "import os; os.environ['WEAVE_HEADLESS'] = '1'\n"
        "from weave.sdk import package_definitions\n"
        "defs = package_definitions('weave/plugins/polars')\n"
        "assert len(defs) == 3, f'Expected 3 polars nodes, got {len(defs)}'\n"
        "print('OK', len(defs))\n"
    )
    proc = _run(
        [sys.executable, "-c", code],
        env={"PYTHONPATH": os.pathsep.join([str(blocked), str(ROOT)])},
    )
    assert proc.returncode == 0 and "OK 3" in proc.stdout, f"{proc.stdout}\n{proc.stderr}"


def test_f4_python_worker_serves_describe_with_qt_blocked(tmp_path: Path):
    blocked = tmp_path / "blocked"
    for pkg in ("PySide6", "shiboken6"):
        (blocked / pkg).mkdir(parents=True)
        (blocked / pkg / "__init__.py").write_text(
            f"raise ImportError('blocked {pkg}', name='{pkg}')\n", encoding="utf-8"
        )
    nodes_py = FIXTURES_DIR / "python_worker_plugin" / "nodes.py"
    env = {"PYTHONPATH": os.pathsep.join([str(blocked), str(ROOT)])}
    with WorkerWireClient([sys.executable, "-m", "weave.sdk.worker", str(nodes_py)], env=env) as w:
        hello, _ = w.recv() or ({}, b"")
        assert hello["op"] == "hello"
        w.send({"op": "describe"})
        resp, _ = w.recv() or ({}, b"")
        assert resp["op"] == "declarations"
        kinds = {d["kind"] for d in resp["declarations"]}
        assert {"WorkerPhase1Node", "WorkerStreamingNode"} <= kinds


# ── F5: Unified Cargo workspace & worktree cleanup ───────────────────────────


def test_f5_unified_cargo_workspace_has_single_lockfile_and_gpui_member():
    cargo_toml = (RUST_ROOT / "Cargo.toml").read_text(encoding="utf-8")
    assert '"apps/weave-gpui"' in cargo_toml, "apps/weave-gpui must be in rust/Cargo.toml members"
    assert (RUST_ROOT / "Cargo.lock").is_file(), "rust/Cargo.lock must exist"
    assert not (RUST_ROOT / "apps" / "weave-gpui" / "Cargo.lock").exists(), (
        "Separate apps/weave-gpui/Cargo.lock must be removed"
    )


def test_f5_cargo_test_default_headless_workspace_passes(cargo_target_dir):
    proc = _run(
        ["cargo", "test", "--offline", "--manifest-path", str(RUST_ROOT / "Cargo.toml")],
        env={"CARGO_TARGET_DIR": str(cargo_target_dir)},
    )
    assert proc.returncode == 0, f"Default workspace cargo test failed:\n{proc.stdout}\n{proc.stderr}"


def test_f5_cargo_check_weave_gpui_plugins_wasm_passes_with_zero_warnings():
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
    assert proc.returncode == 0, f"weave-gpui cargo check failed:\n{proc.stderr}"
    assert "warning:" not in proc.stderr.lower(), (
        f"Expected 0 warnings from weave-gpui check, got:\n{proc.stderr}"
    )


def test_f5_stale_wonderful_jones_worktree_removed():
    stale = ROOT / "weave" / ".claude" / "worktrees" / "wonderful-jones-0a6049"
    assert not stale.exists(), f"Merged stale worktree still present at {stale}"


def test_f5_gitignore_ignores_unified_rust_target():
    gitignore = (ROOT / ".gitignore").read_text(encoding="utf-8")
    assert "rust/target/" in gitignore or "/rust/target" in gitignore


# ── F6: Python/Qt UI freeze verification ─────────────────────────────────────


def test_f6_frozen_qt_trees_have_no_phase1_extension_or_13_hooks():
    frozen_dirs = [ROOT / "weave" / "canvas", ROOT / "weave" / "widgets", ROOT / "weave" / "widgetcore"]
    for d in frozen_dirs:
        assert d.is_dir(), f"Frozen legacy reference directory missing: {d}"
        for py in d.rglob("*.py"):
            text = py.read_text(encoding="utf-8", errors="ignore")
            assert "weave-node 1.3" not in text, f"Phase 1 contract reference in frozen {py}"
            assert "weave_gpui_ext" not in text, f"GPUI ext reference in frozen {py}"


def test_f6_frozen_qt_trees_not_imported_by_headless_worker():
    nodes_py = FIXTURES_DIR / "python_worker_plugin" / "nodes.py"
    code = (
        "import os, sys\n"
        "os.environ['WEAVE_HEADLESS'] = '1'\n"
        "from pathlib import Path\n"
        "from weave.sdk import definitions, load\n"
        f"definitions(load(Path({str(nodes_py)!r})))\n"
        "bad = [m for m in sys.modules if m.startswith(('weave.canvas', 'weave.widgets', 'weave.widgetcore'))]\n"
        "assert not bad, f'Headless worker imported frozen Qt modules: {bad}'\n"
        "print('OK')\n"
    )
    proc = _run([sys.executable, "-c", code])
    assert proc.returncode == 0 and "OK" in proc.stdout, f"{proc.stdout}\n{proc.stderr}"


def test_f6_existing_declarations_and_view_parity_suites_pass():
    proc = _run(
        [
            sys.executable,
            "-m",
            "pytest",
            "tests/test_declarations.py",
            "tests/test_view_parity.py",
        ]
    )
    assert proc.returncode == 0, f"test_declarations/test_view_parity failed:\n{proc.stdout}\n{proc.stderr}"


def test_f6_existing_rust_backend_and_document_suites_pass():
    proc = _run(
        [
            sys.executable,
            "-m",
            "pytest",
            "tests/test_rust_backend.py",
            "tests/test_rust_document.py",
        ]
    )
    assert proc.returncode == 0, f"test_rust_backend/test_rust_document failed:\n{proc.stdout}\n{proc.stderr}"


def test_f6_frozen_qt_dirs_clean_in_git_diff():
    proc = _run(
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
    assert proc.returncode == 0, proc.stderr
    assert proc.stdout.strip() == "", f"Unexpected modifications in frozen Qt trees:\n{proc.stdout}"
