# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

``weave lint``: one command over the WV rules, tier 1 and tier 3 (D2).
"""
from __future__ import annotations

import json
import subprocess
import sys
import textwrap
from collections import Counter
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent

QT_NODE = textwrap.dedent('''\
    from weave.node import ActiveNode

    class Doubler(ActiveNode):
        def compute(self, x):
            return x * 2
    ''')

SDK_NODE = textwrap.dedent('''\
    from weave.sdk import node

    @node(outputs={"y": "float"})
    def Twice(x: float):
        print("twice")
        return 2 * x
    ''')

DECLARATIONS = [{"format": "weave-declaration-1", "kind": "dev.Bad", "description": "two inputs named a",
                 "inputs": [{"name": "a", "datatype": "float"}, {"name": "a", "datatype": "float"}],
                 "outputs": [{"name": "y", "datatype": "float"}]}]


@pytest.fixture
def folder(tmp_path):
    (tmp_path / "qt_node.py").write_text(QT_NODE)
    (tmp_path / "sdk_node.py").write_text(SDK_NODE)
    (tmp_path / "decl.json").write_text(json.dumps(DECLARATIONS))
    (tmp_path / "package.json").write_text('{"name": "not a declaration"}')
    (tmp_path / "plain.py").write_text("x = 1\n")
    return tmp_path


def _run(*args, code: str = "", cwd=ROOT):
    """``weave lint`` in a fresh process; *code* runs first (to block modules)."""
    prog = f"{code}\nimport sys\nfrom weave.lint import main\nsys.exit(main({list(args)!r}))"
    return subprocess.run([sys.executable, "-c", prog], capture_output=True, text=True, cwd=cwd, timeout=300)


BLOCK_QT = ("import sys\nfor m in ('PySide6', 'PySide2', 'PyQt5', 'PyQt6', 'shiboken6', 'weave_lint'):\n"
            "    sys.modules[m] = None")


def test_one_run_reports_all_three_in_one_sarif_file(folder, tmp_path):
    out = tmp_path / "report.sarif"
    done = _run(str(folder), "--sarif", "-o", str(out), "--no-ruff")
    assert done.returncode == 2, done.stderr
    sarif = json.loads(out.read_text())
    assert sarif["version"] == "2.1.0" and len(sarif["runs"]) == 1
    run = sarif["runs"][0]
    by_file = {}
    for r in run["results"]:
        uri = r["locations"][0]["physicalLocation"]["artifactLocation"]["uri"]
        by_file.setdefault(Path(uri).name, set()).add((r["properties"]["engine"], r["ruleId"]))
    assert set(by_file) == {"qt_node.py", "sdk_node.py", "decl.json"}, "files without nodes are not read"
    assert ("wv", "WV101") in by_file["qt_node.py"]
    assert ("tier3", "WL526") in by_file["sdk_node.py"] and ("tier1", "WL150") in by_file["sdk_node.py"]
    assert ("tier1", "WL110") in by_file["decl.json"]
    assert all(e == "wv" for e, _ in by_file["qt_node.py"]), "a Qt node class goes to the WV rules only"
    rules = {r["id"]: r for r in run["tool"]["driver"]["rules"]}
    assert {"WV101", "WL526", "WL110"} <= set(rules)
    assert rules["WL110"]["properties"]["engine"] == "tier1" and rules["WV101"]["properties"]["engine"] == "wv"
    region = next(r for r in run["results"] if r["ruleId"] == "WL526")["locations"][0]["physicalLocation"]["region"]
    assert region["startLine"] == 5


def test_the_sdk_and_declaration_path_runs_with_qt_and_the_wv_engine_blocked(folder):
    done = _run(str(folder / "sdk_node.py"), str(folder / "decl.json"), "--json", "--no-ruff", code=BLOCK_QT)
    assert done.returncode == 2, done.stderr
    result = json.loads(done.stdout)
    assert result["engines"] == ["tier1", "tier3"]
    assert {f["rule"] for f in result["findings"]} >= {"WL526", "WL110"}
    # The Qt file needs the WV engine, so blocking it is felt there.
    blocked = _run(str(folder / "qt_node.py"), "--no-ruff", code=BLOCK_QT)
    assert blocked.returncode != 0 and "weave_lint" in blocked.stderr


def test_routing_reads_the_ast_and_the_json_shape(tmp_path):
    from weave.lint import classify, collect
    mixed = tmp_path / "mixed.py"
    mixed.write_text(QT_NODE + "\nfrom weave.spec import NodeDef\n\nclass Spec(NodeDef):\n    pass\n")
    assert classify(str(mixed)).engines == ("wv", "tier1", "tier3")
    spec_only = tmp_path / "spec.py"
    spec_only.write_text("from weave.spec import NodeDef\n\nclass Spec(NodeDef):\n    pass\n")
    assert classify(str(spec_only)).engines == ("wv", "tier1", "tier3"), "WV reads NodeDef classes too"
    reg = tmp_path / "reg.py"
    reg.write_text("@register_node\nclass N(Base):\n    pass\n")
    assert classify(str(reg)).engines == ("wv",)
    broken = tmp_path / "broken.py"
    broken.write_text("def (:\n")
    assert classify(str(broken)).engines == ("tier3",)
    plain = tmp_path / "plain.txt"
    plain.write_text("x = 1")
    assert classify(str(plain)).engines == (), "no node, no engine"
    (tmp_path / "d.json").write_text(json.dumps({"declarations": DECLARATIONS}))
    (tmp_path / "other.json").write_text("[1, 2]")
    (tmp_path / "__pycache__").mkdir()
    (tmp_path / "__pycache__" / "skip.py").write_text(QT_NODE)
    routes, missing = collect([str(tmp_path), str(tmp_path / "nope.py")])
    names = sorted(Path(r.path).name for r in routes)
    assert names == ["broken.py", "d.json", "mixed.py", "reg.py", "spec.py"] and missing == [str(tmp_path / "nope.py")]
    named, _ = collect([str(tmp_path / "other.json")])
    assert named[0].engines == ("tier1",), "a JSON file named outright goes to tier 1, which says what it is not"


def test_a_broken_or_failing_file_is_a_finding_not_a_crash(tmp_path):
    from weave.lint import Options, lint_paths
    (tmp_path / "broken.py").write_text("def (:\n")
    failing = tmp_path / "failing.py"
    failing.write_text(SDK_NODE + "\nraise RuntimeError('at import')\n")
    result = lint_paths([str(tmp_path)], Options(ruff=False))
    rules = Counter(f["rule"] for f in result["findings"])
    assert rules["WL520"] == 1 and rules["WL527"] == 1, result["findings"]
    assert "at import" in next(f["message"] for f in result["findings"] if f["rule"] == "WL527")
    quiet = lint_paths([str(failing)], Options(ruff=False, import_files=False))
    assert "WL527" not in {f["rule"] for f in quiet["findings"]} and "WL526" in {f["rule"] for f in quiet["findings"]}


def test_two_files_with_one_name_import_as_two_modules(tmp_path):
    from weave.lint import Options, lint_paths
    for sub, kind in (("a", "One"), ("b", "Two")):
        (tmp_path / sub).mkdir()
        (tmp_path / sub / "nodes.py").write_text(SDK_NODE.replace("Twice", kind))
    result = lint_paths([str(tmp_path)], Options(ruff=False))
    assert {f["kind"] for f in result["findings"] if f["rule"] == "WL526"} == {"One", "Two"}


def test_select_ignore_and_the_exit_status(folder):
    from weave.lint import Options, exit_status, lint_paths
    only = lint_paths([str(folder)], Options(ruff=False, select={"WL5"}))
    assert {f["rule"] for f in only["findings"]} == {"WL526"} and exit_status(only["findings"]) == 0
    warn = lint_paths([str(folder)], Options(ruff=False, select={"WL150"}))
    assert exit_status(warn["findings"]) == 1
    none = lint_paths([str(folder)], Options(ruff=False, ignore={"WV", "WL"}))
    assert none["findings"] == [] and exit_status([]) == 0


def test_rule_ids_are_unique_across_engines():
    from weave.lint import explain, rules
    ids = Counter(r["id"] for r in rules())
    assert ids and not [i for i, n in ids.items() if n > 1], "one id, one meaning, in one SARIF file"
    engines = {r["engine"] for r in rules()}
    assert engines == {"tier1", "tier3", "wv"}
    assert "WL527" in ids and "WL110" in ids and "WV101" in ids
    assert explain("WV101").startswith("WV101") and "tier3" in explain("WL526") and explain("WX999") is None


def test_the_router_knows_the_wv_node_bases():
    from weave.lint import QT_NODE_BASES, SPEC_BASES
    from weave_lint.node.model import NODE_BASES
    from weave_lint.node.model import SPEC_BASES as WV_SPEC
    assert set(QT_NODE_BASES) == set(NODE_BASES) and set(SPEC_BASES) == set(WV_SPEC)


def test_the_weave_command_and_the_old_aliases(folder):
    py = sys.executable
    top = subprocess.run([py, "-m", "weave", "lint", str(folder / "sdk_node.py"), "--no-ruff"],
                         capture_output=True, text=True, cwd=ROOT, timeout=300)
    assert top.returncode == 1 and "WL526" in top.stdout, top.stderr  # WL150 (no description) warns
    assert subprocess.run([py, "-m", "weave", "nope"], capture_output=True, cwd=ROOT).returncode == 2
    for old in (["-m", "weave_lint", str(folder / "qt_node.py"), "--no-ruff"],
                ["-m", "weave.sdk.lint", str(folder / "sdk_node.py"), "--no-ruff"],
                ["-m", "weave.sdk", "check", str(folder / "sdk_node.py")]):
        done = subprocess.run([py, *old], capture_output=True, text=True, cwd=ROOT, timeout=300)
        assert "an alias of `weave lint` for one release" in done.stderr, (old, done.stderr)
    widget = subprocess.run([py, "-m", "weave_lint", "widget", str(folder / "plain.py"), "--no-ruff"],
                            capture_output=True, text=True, cwd=ROOT, timeout=300)
    assert "alias" not in widget.stderr, "the widget rules are not under weave lint"
