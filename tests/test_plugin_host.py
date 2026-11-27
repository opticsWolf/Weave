# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Plugin sets load from ``weave-plugin.toml`` (manifest P2, gate part one).

The host (``weave.plugin.PluginHost`` over ``weave_rs.PluginHost``) runs
the six load steps. These tests write small sets to a temporary folder
and hold the host to the rules: a set loads requirements first and its
kinds are namespaced; a set that fails any step leaves the registry and
``sys.modules`` as they were; capabilities are asked once per project and
a refusal holds; contract revisions gate components; and Silk and Veil
load from their own manifests (each in its own process, from the
checkouts in ``$WEAVE_PLUGIN_SOURCES``).
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import textwrap

import pytest

weave_rs = pytest.importorskip("weave_rs")
if not hasattr(weave_rs, "PluginHost"):
    pytest.skip("weave_rs without the plugin host (P2)", allow_module_level=True)

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def _write_set(base, name, *, set_id=None, requires=(), caps="", body=None, contract="weave-node 1.0",
               weave=">=0.1, <0.2", publisher=None):
    """A set *name* whose package (same name) declares one node per entry
    of *body* (class name -> NodeDef source), or the raw ``nodes.py``."""
    set_dir = base / name
    (set_dir / "nodes").mkdir(parents=True)
    (set_dir / "__init__.py").write_text("")
    (set_dir / "nodes" / "__init__.py").write_text("")
    if isinstance(body, str):
        (set_dir / "nodes" / "main.py").write_text(textwrap.dedent(body))
    else:
        src = ["from typing import Any, Dict\n",
               "from weave.registry import register_node\n",
               "from weave.spec import NodeDef, Output\n"]
        for cls in body or ():
            src.append(textwrap.dedent(f'''
                @register_node
                class {cls}(NodeDef):
                    """A test node."""
                    node_class = "Test"
                    node_description = "A test node."
                    outputs = (Output("out", "float"),)

                    def compute(self, inputs: Dict[str, Any], ctx) -> Dict[str, Any]:
                        return {{"out": 1.0}}
                '''))
        (set_dir / "nodes" / "main.py").write_text("".join(src))
    reqs = ", ".join(f'"{r}"' for r in requires)
    head = (f'format = "weave-plugin 1.1"\n[plugin]\npublisher = "{publisher}"\n' if publisher
            else "[plugin]\n")
    (set_dir / "weave-plugin.toml").write_text(head + textwrap.dedent(f'''\
        id = "{set_id or name}"
        version = "1.0.0"
        weave = "{weave}"
        requires = [{reqs}]
        ''') + caps + textwrap.dedent(f'''
        [[component]]
        id = "{set_id or name}.nodes"
        provider = "python"
        module = "{name}"
        contract = "{contract}"
        '''))
    return set_dir


@pytest.fixture
def clean():
    """Undo what a test's loads registered."""
    from weave.registry import NODE_REGISTRY
    before_classes = {c.__name__ for c in NODE_REGISTRY.get_all_nodes()}
    before_modules = set(sys.modules)
    import weave.plugins
    before_path = list(weave.plugins.__path__)
    yield
    for cls in list(NODE_REGISTRY.get_all_nodes()):
        if cls.__name__ not in before_classes:
            NODE_REGISTRY.unregister(cls)
    for name in set(sys.modules) - before_modules:
        if name.startswith("weave.plugins."):
            sys.modules.pop(name, None)
    weave.plugins.__path__[:] = before_path


def _first_error(line):
    """A line's first finding that is not info (a 1.0 manifest's WL324 says only that it has no publisher)."""
    return next(f for f in line["findings"] if f["severity"] != "info")


def _host(**kw):
    from weave.plugin import PluginHost, grant_all
    kw.setdefault("ask", grant_all)
    return PluginHost(**kw)


def test_sets_load_requirements_first_into_their_namespaces(tmp_path, clean):
    from weave.registry import NODE_REGISTRY
    _write_set(tmp_path, "p2_optics", requires=["p2_base >=1"], body=["P2OpticsNode"])
    _write_set(tmp_path, "p2_base", body=["P2BaseNode", "P2GridNode"])
    host = _host()
    report = host.load([tmp_path])
    assert report.loaded == ["local/p2_base", "local/p2_optics"], report.summary_lines()
    assert NODE_REGISTRY.get_node_class("P2OpticsNode").__module__ == "weave.plugins.p2_optics.nodes.main"
    assert host.owner("P2GridNode") == "local/p2_base"
    assert host.owner("local/p2_base:P2GridNode") == "local/p2_base"
    assert host.owner("local/p2_optics:P2GridNode") is None
    assert host.owner("PythonArithmeticNode") == "weave", "the host's own kinds"
    assert host.qualified("P2OpticsNode") == "local/p2_optics:P2OpticsNode"
    state = host.state()
    assert [s["id"] for s in state["sets"]] == ["local/p2_base", "local/p2_optics"]
    assert [s["short_id"] for s in state["sets"]] == ["p2_base", "p2_optics"]
    again = host.load([tmp_path])
    assert {s["outcome"] for s in again.sets} == {"already loaded"}


def test_a_set_that_fails_any_step_leaves_nothing_behind(tmp_path, clean):
    from weave.registry import NODE_REGISTRY
    host_class = NODE_REGISTRY.get_node_class("PythonArithmeticNode")
    _write_set(tmp_path, "p2_thief", body=["PythonArithmeticNode", "P2ThiefNode"])
    _write_set(tmp_path, "p2_raises", body="raise RuntimeError('no compute here')\n")
    _write_set(tmp_path, "p2_needs", requires=["p2_raises"], body=["P2NeedsNode"])
    _write_set(tmp_path, "p2_draft", body=["P2DraftNode"], contract="weave-node 1.1-draft")
    modules = set(sys.modules)
    report = _host().load([tmp_path])
    assert report.loaded == [], report.summary_lines()
    rules = {s["id"]: sorted({f["rule"] for f in s["findings"] if f["severity"] == "error"}) for s in report.sets}
    assert rules == {"local/p2_thief": ["WL316"], "local/p2_raises": ["WL315"], "local/p2_needs": ["WL306"],
                     "local/p2_draft": ["WL401"]}
    assert NODE_REGISTRY.get_node_class("PythonArithmeticNode") is host_class, "the host's class is untouched"
    for name in ("P2ThiefNode", "P2NeedsNode", "P2DraftNode"):
        assert NODE_REGISTRY.get_node_class(name) is None, name
    leaked = [m for m in set(sys.modules) - modules if m.startswith("weave.plugins.p2_")]
    assert leaked == [], leaked
    raised = _first_error(report.get("p2_raises"))["message"]
    assert "no compute here" in raised


def test_capabilities_are_asked_once_per_project(tmp_path, clean):
    caps = '[capabilities]\nnet = ["refractiveindex.info"]\nthreads = true\n'
    sets = tmp_path / "sets"
    _write_set(sets, "p2_net", caps=caps, body=["P2NetNode"])
    asked = []

    def ask(set_, lines):
        asked.append((set_["id"], lines, sorted(set_["asked"])))
        return False

    project = tmp_path / "project"
    report = _host(project=project, ask=ask).load([sets])
    assert asked == [("p2_net", ["reach refractiveindex.info", "run threads of its own"], ["net", "threads"])]
    assert report.refused == ["local/p2_net"]
    grants = json.loads((project / ".weave" / "grants.json").read_text())
    assert grants["format"] == "weave-grants 1"
    assert grants["sets"]["local/p2_net"]["refused"] == {"net": ["refractiveindex.info"], "threads": True}

    # The refusal holds: nobody is asked, the set stays out.
    asked.clear()
    report = _host(project=project, ask=ask).load([sets])
    assert asked == [] and report.refused == ["local/p2_net"]
    assert "refused" in _first_error(report.get("p2_net"))["message"]

    # Revoked, it is asked again; granted, it loads, and is not asked a third time.
    host = _host(project=project, ask=lambda s, lines: asked.append(s["id"]) or True)
    host.revoke("p2_net")
    assert host.load([sets]).loaded == ["local/p2_net"]
    assert asked == ["p2_net"]
    assert _host(project=project, ask=lambda s, lines: pytest.fail("asked again")).plan([sets])["order"]


def test_planning_starts_nothing(tmp_path, clean):
    _write_set(tmp_path, "p2_plan", body="raise RuntimeError('imported')\n")
    _write_set(tmp_path, "p2_future", body=["P2FutureNode"], weave=">=9")
    plan = _host().plan([tmp_path])
    assert [p["id"] for p in plan["order"]] == ["local/p2_plan"]
    assert [r["id"] for r in plan["refused"]] == ["p2_future"]
    assert _first_error(plan["refused"][0])["rule"] == "WL305"
    assert "weave.plugins.p2_plan" not in sys.modules


def test_manifests_and_the_contract_table_from_python():
    manifest, findings = weave_rs.plugin_manifest('[plugin]\nid = "Bad Id"\nversion = "1"\nweave = "*"\n')
    assert manifest is None
    assert {f["rule"] for f in findings} >= {"WL303", "WL304", "WL302"}
    table = {r["name"]: r for r in weave_rs.contract_table()}
    assert set(table) == {"weave-node 1.0", "weave-node 1.1", "weave-node 1.2", "weave-node 1.3",
                          "weave-control 1.0", "weave-control 1.1-draft",
                          "weave-ops 1.0", "weave-plugin 1.0", "weave-plugin 1.1"}
    stable = {n: r for n, r in table.items() if not n.endswith("-draft")}
    assert all(r["status"] == "stable" and r["digest"] == r["frozen"] for r in stable.values())
    # weave-control 1.1 is a draft (plugin loading through the API): no
    # frozen digest, and it binds only with drafts on.
    assert table["weave-control 1.1-draft"]["status"] == "draft" and table["weave-control 1.1-draft"]["frozen"] is None
    assert weave_rs.contract_bind("weave-control 1.1-draft")["rule"] == "WL402"
    assert weave_rs.contract_bind("weave-control 1.1-draft", True) is None
    assert weave_rs.contract_bind("weave-node 1.0") is None
    # 1.1 went from draft to stable (P4): its draft name no longer binds.
    assert weave_rs.contract_bind("weave-node 1.1") is None
    assert weave_rs.contract_bind("weave-node 1.1-draft", True)["rule"] == "WL401"
    assert weave_rs.contract_bind("weave-node 2.0")["rule"] == "WL401"
    # 1.0 is stable: "1.0-draft" names a revision this Weave does not have.
    assert weave_rs.contract_bind("weave-node 1.0-draft")["rule"] == "WL401"


def _sources():
    base = os.environ.get("WEAVE_PLUGIN_SOURCES")
    out = {}
    for suite in ("silk", "veil"):
        for root in (base, os.path.join(ROOT, "weave", "plugins")):
            if root and os.path.isfile(os.path.join(root, suite, "weave-plugin.toml")):
                out[suite] = os.path.join(root, suite)
                break
    return out


@pytest.mark.parametrize("suite,kinds", [("silk", 20), ("veil", 22)])
def test_silk_and_veil_load_from_their_manifests(suite, kinds, tmp_path):
    pytest.importorskip("PySide6.QtWidgets", reason="Qt required")
    found = _sources()
    if suite not in found:
        pytest.skip(f"no {suite} checkout with a manifest (set WEAVE_PLUGIN_SOURCES)")
    cmd = [sys.executable, "-m", "weave.plugin", found[suite], "--yes", "--json", "--project", str(tmp_path)]
    out = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True, timeout=600,
                         env={**os.environ, "QT_QPA_PLATFORM": "offscreen",
                              # The checkouts are first-party: they may name the publisher weave (D1).
                              # (the folder itself: the host compares resolved paths, and a source may be a link)
                              "WEAVE_FIRST_PARTY_ROOTS": os.path.realpath(found[suite])})
    assert out.stdout, out.stderr[-3000:]
    report = json.loads(out.stdout)
    line = next(s for s in report["sets"] if s["id"].split("/")[-1] == suite)
    # A Weave built without a set's native crate skips that component
    # (WL311, a warning) and the set loads on its Python components.
    skipped_crate = [f for f in line["findings"] if f["rule"] == "WL311" and ".crate" in f["location"]]
    loud = [f"{f['severity']} {f['rule']} {f['location']}: {f['message']}"
            for f in line["findings"] if f["severity"] != "info" and f not in skipped_crate]
    assert line["outcome"] == "loaded" and not loud, loud
    if suite == "veil" and "veil.solve" in weave_rs.kernels():
        kinds += 1  # the native VeilSolve, compiled in (veil.kernels)
        assert "VeilSolve" in line["kinds"]
    assert len(line["kinds"]) == kinds, line["kinds"]
    assert out.returncode == 0
    grants = json.loads((tmp_path / ".weave" / "grants.json").read_text())
    assert line["id"] in grants["sets"] and line["id"].endswith(f"/{suite}"), "kept with the project, by full id"


def test_publishers_full_ids_and_the_reserved_weave_publisher(tmp_path, clean):
    """D1: a set's full id is publisher/id; short ids repeat across
    publishers; ``weave`` is for first-party roots only."""
    from weave.control import LocalControl, headless_document
    third, first = tmp_path / "third", tmp_path / "first"
    _write_set(third, "d1_acme", set_id="tools", publisher="acme", body=["D1AcmeNode"])
    _write_set(third, "d1_beta", set_id="tools", publisher="beta", body=["D1BetaNode"])
    _write_set(third, "d1_fake", set_id="fake", publisher="weave", body=["D1FakeNode"])
    _write_set(first, "d1_core", set_id="core", publisher="weave", body=["D1CoreNode"])
    _write_set(third, "d1_user", set_id="user", publisher="acme", requires=["core", "acme/tools"], body=["D1UserNode"])
    host = _host(drafts=True, first_party=[first])
    report = host.load([third, first])
    assert sorted(report.loaded) == ["acme/tools", "acme/user", "beta/tools", "weave/core"], report.summary_lines()
    assert [f["rule"] for f in report.get("weave/fake")["findings"] if f["severity"] == "error"] == ["WL323"]
    assert host.owner("D1BetaNode") == "beta/tools" and host.qualified("D1CoreNode") == "weave/core:D1CoreNode"
    assert host.resolve_set("core") == "weave/core"
    with pytest.raises(ValueError, match="WL325"):
        host.resolve_set("tools")
    assert report.get("tools") is None, "two lines have that short id"
    control = LocalControl(headless_document(), plugins=host, drafts=True)
    from weave.control import ControlError
    with pytest.raises(ControlError, match="WL325"):
        control.call("plugins.unload", set="tools")
    out = control.call("plugins.unload", set="beta/tools")
    assert out["set"] == "beta/tools" and out["kinds"] == ["D1BetaNode"]
    listed = {s["id"]: s for s in control.call("plugins.list")["sets"]}
    assert listed["acme/tools"]["short_id"] == "tools" and listed["acme/tools"]["publisher"] == "acme"
    # Now one set has the short id tools: it resolves.
    assert host.resolve_set("tools") == "acme/tools"


def test_a_session_saved_before_publishers_reopens_unchanged(tmp_path, clean):
    """D1's third gate: saved files name bare kinds, so a session saved with
    a 1.0 set's kind binds again when that set loads under a publisher."""
    from weave.control import LocalControl, headless_document
    _write_set(tmp_path / "sets", "d1_saved", set_id="saved", body=["D1SavedNode"])
    made = subprocess.run([sys.executable, "-c", textwrap.dedent(f'''
        import sys
        from weave.plugin import PluginHost, grant_all
        from weave.engine.rust_document import RustDocument
        host = PluginHost(ask=grant_all)
        assert host.load([{str(tmp_path / "sets")!r}]).loaded == ["local/saved"]
        doc = RustDocument()
        from weave.registry import NODE_REGISTRY
        cls = NODE_REGISTRY.get_node_class("D1SavedNode")
        doc.add(getattr(cls, "node_definition", cls), (10.0, 20.0))
        sys.stdout.write(doc.save({{}}))
        ''')], cwd=ROOT, capture_output=True, text=True, timeout=300)
    assert made.returncode == 0, made.stderr[-3000:]
    manifest = tmp_path / "sets" / "d1_saved" / "weave-plugin.toml"
    manifest.write_text('format = "weave-plugin 1.1"\n'
                        + manifest.read_text().replace("[plugin]\n", '[plugin]\npublisher = "acme"\n'))
    control = LocalControl(headless_document(), plugins=_host(drafts=True), drafts=True)
    loaded = control.call("session.load", text=made.stdout)
    (ghost,) = [n["uid"] for n in loaded["nodes"] if n["placeholder"]]
    line = control.call("plugins.load", roots=[str(tmp_path / "sets")])["sets"][0]
    assert (line["id"], line["outcome"], line["reconciled"]) == ("acme/saved", "loaded", 1), line
    assert control.call("node.describe", uid=ghost)["kind"] == "D1SavedNode"


@pytest.mark.parametrize("suite,expected_count", [("numpy", 33), ("polars", 3)])
def test_numpy_and_polars_manifests_lint_and_load_cleanly(suite, expected_count, tmp_path):
    """First-party numpy and polars manifests pass WL300-WL325 with 0 findings and load cleanly."""
    set_dir = os.path.join(ROOT, "weave", "plugins", suite)
    toml_path = os.path.join(set_dir, "weave-plugin.toml")
    assert os.path.isfile(toml_path), toml_path
    with open(toml_path, encoding="utf-8") as fh:
        manifest, findings = weave_rs.plugin_manifest(fh.read())
    assert manifest is not None
    assert findings == [], f"{suite} manifest had findings: {findings}"
    assert manifest["format"] == "weave-plugin 1.1"
    assert manifest["publisher"] == "weave"
    assert manifest["id"] == suite
    assert manifest["components"][0]["contract"] == "weave-node 1.3"
    assert len(manifest["components"][0]["nodes"]) == expected_count

    # Load directly from weave/plugins/<suite> via weave.plugin CLI (no --yes: zero capabilities).
    cmd = [sys.executable, "-m", "weave.plugin", set_dir, "--json", "--project", str(tmp_path)]
    out = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True, timeout=120)
    assert out.returncode == 0, out.stderr[-3000:]
    report = json.loads(out.stdout)
    line = next(s for s in report["sets"] if s["id"] == f"weave/{suite}")
    assert line["outcome"] == "loaded"
    assert line["findings"] == [], f"{suite} load findings: {line['findings']}"
    assert len(line["kinds"]) == expected_count
    assert set(line["kinds"]) == set(manifest["components"][0]["nodes"])
