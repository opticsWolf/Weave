# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Rust kernel crates from declarations (P6, ``weave.sdk.rust``).

A ``@node`` function's declaration scaffolds a crate; written, it builds
into a native library that declares the same kind, and lint tiers 1 to 3
run on it in its set. Builds use cargo; the crates share one target folder.
"""
from __future__ import annotations

import json
import shutil
import subprocess
import sys
import textwrap
from pathlib import Path

import pytest

weave_rs = pytest.importorskip("weave_rs")

ROOT = Path(__file__).resolve().parent.parent

NODE_FILE = textwrap.dedent('''\
    import numpy as np
    from weave.sdk import node

    @node(outputs={"total": "float"}, category="Dev",
          examples=[{"inputs": {"x": [1.0, 2.0]}, "outputs": {"total": 5.0}},
                    {"inputs": {"x": [3.0]}, "params": {"scale": 2.0}, "outputs": {"total": 18.0}}])
    def SumSquares(x: np.ndarray, scale: float = 1.0):
        """The sum of the squares, scaled."""
        return float((np.asarray(x, dtype=float) ** 2).sum() * scale)
    ''')

COMPUTE = '''    fn compute(&mut self, _ctx: &mut Ctx) -> Result<(), String> {
        self.total = self.x.to_f64().iter().map(|v| v * v).sum::<f64>() * self.scale;
        Ok(())
    }'''

UNWRITTEN = '''    fn compute(&mut self, _ctx: &mut Ctx) -> Result<(), String> {
        Err("SumSquares: compute is not written yet".into())
    }'''


@pytest.fixture(scope="module")
def target(tmp_path_factory):
    if shutil.which("cargo") is None:
        pytest.skip("no cargo")
    d = tmp_path_factory.mktemp("rust-target")
    yield d
    shutil.rmtree(d, ignore_errors=True)


@pytest.fixture
def decl(tmp_path, monkeypatch):
    monkeypatch.setenv("WEAVE_HEADLESS", "1")
    from weave.sdk import declarations, load
    f = tmp_path / "sum_squares.py"
    f.write_text(NODE_FILE)
    (d,) = declarations(load(f), provider="rust")
    return d


def test_the_scaffold_has_the_declarations_ports_controls_and_examples(decl, tmp_path):
    from weave.sdk.rust import crate_name, lib_rs
    src = lib_rs(decl)
    assert "#[input]\n    x: Array," in src
    assert "#[param(default = 1.0" in src and "scale: f64," in src, "a control that takes a wire is a parameter"
    assert "#[output]\n    total: f64," in src
    assert src.count("example = r#") == 2
    assert "weave_node::export!(SumSquares);" in src
    assert crate_name("SumSquares") == "sum-squares-kernel" and crate_name("dev.FFTWindow") == "fftwindow-kernel"
    # Other shapes: an optional input, an int and a choice, a keyword name.
    other = lib_rs({"kind": "dev.Pick", "inputs": [{"name": "type", "datatype": "string", "required": False}],
                    "outputs": [{"name": "n", "datatype": "int"}],
                    "controls": [{"name": "count", "kind": "int", "default": 3},
                                 {"name": "mode", "kind": "choice", "datatype": "string", "default": "a",
                                  "choices": ["a", "b"]}]})
    assert "r#type: Option<String>," in other and "count: i64," in other and 'choices = ["a", "b"]' in other
    assert "pub struct Pick" in other


def test_a_written_crate_builds_declares_its_kind_and_passes_the_three_tiers(decl, tmp_path, target):
    from weave.sdk import rust
    crate = rust.scaffold(decl, tmp_path / "crate")
    lib = crate / "src" / "lib.rs"
    # Unwritten, it builds and declares, and tier 2 finds that it fails its examples.
    built = rust.build(crate, "native", release=False, target_dir=target)
    assert built.ok, built.findings or built.log
    (built_decl,) = rust.declarations_of(built.artefact)
    assert built_decl["kind"] == "SumSquares" and [p["name"] for p in built_decl["outputs"]] == ["total"]
    assert [c["name"] for c in built_decl["controls"]] == ["scale"]
    assert len(built_decl["examples"]) == 2
    set_dir = rust.write_set(tmp_path / "sets" / "dev", "dev", built.artefact)
    first = rust.check(crate, built, set_dir, plugin="dev", clippy=False, target_dir=target)
    assert not first["ok"] and any(f["severity"] == "error" for f in first["tiers"][2]), first["tiers"][2]
    # Written, every tier passes.
    lib.write_text(lib.read_text().replace(UNWRITTEN, COMPUTE))
    built = rust.build(crate, "native", release=False, target_dir=target)
    assert built.ok, built.findings
    rust.write_set(set_dir, "dev", built.artefact)
    done = rust.check(crate, built, set_dir, plugin="dev", target_dir=target)
    assert done["ok"], json.dumps(done["tiers"], indent=1)
    assert done["errors"] == 0
    assert "nodes = [\"SumSquares\"]" in (set_dir / "weave-plugin.toml").read_text()


def _wasm_target() -> bool:
    out = subprocess.run(["rustc", "--print", "sysroot"], capture_output=True, text=True)
    return out.returncode == 0 and (Path(out.stdout.strip()) / "lib" / "rustlib" / "wasm32-wasip2").is_dir()


@pytest.mark.skipif(not _wasm_target(), reason="no wasm32-wasip2 target")
def test_a_written_crate_builds_to_a_wasm_component_that_passes_the_three_tiers(decl, tmp_path, target):
    """The SDK's WASM build (left for later in P5, D3): the same crate is a
    WASM component that declares the kind and passes tiers 1 to 3."""
    from weave.sdk import rust
    crate = rust.scaffold(decl, tmp_path / "crate")
    lib = crate / "src" / "lib.rs"
    lib.write_text(lib.read_text().replace(UNWRITTEN, COMPUTE))
    built = rust.build(crate, "wasm", release=True, target_dir=target)
    assert built.ok and built.artefact.suffix == ".wasm", built.findings or built.log
    (built_decl,) = rust.declarations_of(built.artefact, "wasm")
    assert built_decl["kind"] == "SumSquares" and [c["name"] for c in built_decl["controls"]] == ["scale"]
    set_dir = rust.write_set(tmp_path / "sets" / "dev", "dev", built.artefact, "wasm")
    assert 'provider = "wasm"' in (set_dir / "weave-plugin.toml").read_text()
    done = rust.check(crate, built, set_dir, plugin="dev", clippy=False, target_dir=target)
    assert done["ok"], json.dumps(done["tiers"], indent=1)


def test_a_compile_error_is_a_finding_at_its_line(decl, tmp_path, target):
    from weave.sdk import rust
    crate = rust.scaffold(decl, tmp_path / "broken")
    lib = crate / "src" / "lib.rs"
    lib.write_text(lib.read_text().replace(UNWRITTEN, COMPUTE.replace("self.scale", "self.scael")))
    built = rust.build(crate, "native", release=False, target_dir=target)
    assert not built.ok and built.artefact is None
    (error,) = [f for f in built.findings if f["severity"] == "error"]
    assert error["rule"].startswith("rustc") and "scael" in error["message"] + error["hint"]
    assert error["location"].split(":")[0].endswith("lib.rs") and error["location"].split(":")[1].isdigit(), error


def test_the_cli_scaffolds_from_a_node_file(tmp_path):
    f = tmp_path / "sum_squares.py"
    f.write_text(NODE_FILE)
    out = subprocess.run([sys.executable, "-m", "weave.sdk", "scaffold-rust", str(f), "-o", str(tmp_path / "c")],
                         capture_output=True, text=True, cwd=ROOT, timeout=300)
    assert out.returncode == 0, out.stderr
    assert (tmp_path / "c" / "Cargo.toml").is_file() and "SumSquares" in (tmp_path / "c" / "src" / "lib.rs").read_text()
    again = subprocess.run([sys.executable, "-m", "weave.sdk", "scaffold-rust", str(f), "-o", str(tmp_path / "c"),
                            "--kind", "Nope"], capture_output=True, text=True, cwd=ROOT, timeout=300)
    assert again.returncode == 2 and "SumSquares" in again.stderr


def test_a_string_annotation_names_its_datatype(tmp_path, monkeypatch):
    monkeypatch.setenv("WEAVE_HEADLESS", "1")
    from weave.sdk import declarations, load
    f = tmp_path / "deferred.py"
    f.write_text("from __future__ import annotations\n" + NODE_FILE.replace("def SumSquares", "def Deferred"))
    (d,) = declarations(load(f))
    assert [p["datatype"] for p in d["inputs"]] == ["ndarray", "float"]


def test_a_set_keeps_its_other_components_when_one_is_written():
    from weave.sdk.rust import manifest_head, put_component
    text = manifest_head("s", description="two kinds", capabilities={"threads": True})
    text = put_component(text, "s.a", '[[component]]\nid = "s.a"\nprovider = "native"\n')
    text = put_component(text, "s.b", '[[component]]\nid = "s.b"\nprovider = "process"\n')
    text = put_component(text, "s.a", '[[component]]\nid = "s.a"\nprovider = "wasm"\n')
    assert text.count("[[component]]") == 2 and 'provider = "wasm"' in text and 'provider = "native"' not in text
    assert text.index('id = "s.b"') < text.index('id = "s.a"'), "a replaced component goes last"
    assert 'description = "two kinds"' in text and "threads = true" in text
    import tomllib
    doc = tomllib.loads(text)
    assert doc["plugin"]["id"] == "s" and [c["id"] for c in doc["component"]] == ["s.b", "s.a"]
