# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Tests for the toolchain tool layer (Qt-free).

Uses the running interpreter (``sys.executable``) as a real "python"
toolchain, so probing and end-to-end ``run_python`` execution are tested
against something guaranteed to exist.
"""

from __future__ import annotations

import asyncio
import json
import os
import sys
from types import SimpleNamespace

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.plugins.silk.functions.tool_box import ToolBox
from weave.plugins.silk.functions.tools.file_sandbox import FileToolSandbox
from weave.plugins.silk.functions.tools.toolchains import (
    SPEC_PACKS,
    CommandSpec,
    ParamSpec,
    ToolchainEnv,
    ToolchainError,
    attach_toolchain_tools,
    build_argv,
    probe_toolchain,
)


def _tool_call(name: str, args: dict) -> SimpleNamespace:
    return SimpleNamespace(
        id="tc-1",
        function=SimpleNamespace(name=name, arguments=json.dumps(args)),
    )


# ── probing ──────────────────────────────────────────────────────────────


def test_probe_python_via_explicit_executable():
    env = probe_toolchain("python", sys.executable)
    assert env.id == "python"
    assert env.executable.lower() == sys.executable.lower()
    assert env.version.startswith("Python ")


def test_probe_unknown_kind_raises():
    with pytest.raises(ToolchainError, match="Unknown toolchain"):
        probe_toolchain("frobnicator")


def test_probe_missing_executable_raises():
    with pytest.raises(ToolchainError, match="not found"):
        probe_toolchain("python", "definitely-not-a-real-binary-xyz")


# ── argv assembly ────────────────────────────────────────────────────────


def _spec(**overrides) -> CommandSpec:
    base = dict(
        tool_name="demo",
        toolchain_id="demo",
        description="demo",
        base_args=["sub"],
        params=[
            ParamSpec(name="target", type="path", default="."),
            ParamSpec(name="fix", type="bool", default=False, flag="--fix"),
            ParamSpec(name="level", type="int", default=None, flag="--level"),
        ],
    )
    base.update(overrides)
    return CommandSpec(**base)


def test_build_argv_flags_positionals_and_paths(tmp_path):
    env = ToolchainEnv(id="demo", executable="demo.exe")
    sandbox = FileToolSandbox(root_dir=tmp_path)

    argv = build_argv(_spec(), env, {"target": ".", "fix": True, "level": 2}, sandbox)
    assert argv[0] == "demo.exe"
    assert argv[1] == "sub"
    assert str(tmp_path.resolve()) in argv       # path resolved via sandbox
    assert "--fix" in argv
    assert argv[-2:] == ["--level", "2"]

    # bool false → flag absent; None int → omitted.
    argv = build_argv(_spec(), env, {"target": ".", "fix": False}, sandbox)
    assert "--fix" not in argv and "--level" not in argv


def test_build_argv_rejects_sandbox_escape(tmp_path):
    inner = tmp_path / "inner"
    inner.mkdir()
    env = ToolchainEnv(id="demo", executable="demo.exe")
    sandbox = FileToolSandbox(root_dir=inner)
    with pytest.raises((ValueError, PermissionError)):
        build_argv(_spec(), env, {"target": ".."}, sandbox)


# ── attachment + end-to-end execution ────────────────────────────────────


def test_attach_registers_python_pack_with_metadata(tmp_path):
    box = ToolBox()
    sandbox = FileToolSandbox(root_dir=tmp_path)
    env = probe_toolchain("python", sys.executable)

    attach_toolchain_tools(box, sandbox, [env])

    assert "run_python" in box.tools
    meta = box.tools["run_python"]
    assert meta["category"] == "code"
    assert meta["risk"] == "high"
    assert meta["sequential"] is True
    assert "exec" in meta["tags"]
    # The env label/version lands in the model-visible description.
    description = meta["definition"]["function"]["description"]
    assert "python" in description.lower()


def test_run_python_executes_end_to_end(tmp_path):
    box = ToolBox()
    sandbox = FileToolSandbox(root_dir=tmp_path)
    env = probe_toolchain("python", sys.executable)
    attach_toolchain_tools(box, sandbox, [env])

    call = _tool_call("run_python", {"code": "print('hello silk toolchain')"})
    results = asyncio.run(box.execute_tool_calls_async([call]))

    assert len(results) == 1
    content = results[0]["content"]
    assert "exit code: 0" in content
    assert "hello silk toolchain" in content


def test_run_python_reports_nonzero_exit(tmp_path):
    box = ToolBox()
    sandbox = FileToolSandbox(root_dir=tmp_path)
    env = probe_toolchain("python", sys.executable)
    attach_toolchain_tools(box, sandbox, [env])

    call = _tool_call("run_python", {"code": "import sys; sys.exit(3)"})
    results = asyncio.run(box.execute_tool_calls_async([call]))
    assert "exit code: 3" in results[0]["content"]


def test_duplicate_toolchains_get_suffixed_tool_names(tmp_path):
    """Two envs of the same kind (e.g. two venvs) must coexist: the
    first keeps the plain tool name, later ones get numbered suffixes."""
    box = ToolBox()
    sandbox = FileToolSandbox(root_dir=tmp_path)
    env_a = probe_toolchain("python", sys.executable)
    env_b = ToolchainEnv(id="python", executable=sys.executable, label="venvB")

    attach_toolchain_tools(box, sandbox, [env_a, env_b])

    assert "run_python" in box.tools
    assert "run_python_2" in box.tools
    description = box.tools["run_python_2"]["definition"]["function"]["description"]
    assert "venvB" in description, "suffix instance must carry its env label"


def test_dirpath_casts_to_dirpath_list():
    from weave.node.port_registry import PortRegistry
    import weave.plugins.silk.nodes.silk_ports  # noqa: F401 — registers cast

    dirpath = PortRegistry._by_name.get("dirpath")
    dirpath_list = PortRegistry._by_name.get("dirpath_list")
    assert dirpath is not None and dirpath_list is not None
    converter = PortRegistry._cast_registry.get(
        (dirpath.type_id, dirpath_list.type_id)
    )
    assert converter is not None, "dirpath must cast into dirpath_list"
    assert converter("C:/data") == ["C:/data"]
    assert converter("") == []


def test_spec_packs_cover_requested_toolchains():
    for kind in ("python", "ruff", "mypy", "radon", "maturin", "cargo"):
        assert SPEC_PACKS.get(kind), f"no spec pack for {kind}"
    # Build tools that execute project code must be capped as high risk.
    for spec in SPEC_PACKS["cargo"] + SPEC_PACKS["maturin"]:
        if spec.tool_name != "cargo_fmt":
            assert spec.risk == "high", spec.tool_name
