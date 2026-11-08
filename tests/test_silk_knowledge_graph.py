# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Knowledge Graph node and the ToolBox wire (real Qt, subprocess).

Subprocess-isolated like the other node tests. No ``okf serve`` here --
``OkfGraph.open`` is replaced by a stand-in that keeps one pin -- so what is
checked is the node's own half: that it reports instead of raising when
there is no graph to serve, that a device or model change made *in the
node* re-embeds while a graph embedded elsewhere only warns until Re-embed
is pressed, that the ToolBox attaches the okf tools through its recipe,
and that a derived ToolSet that leaves okf_ingest out also loses the
pre-compaction round.
"""
from __future__ import annotations

import os
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

SMALL = "jinaai/jina-embeddings-v5-text-small-retrieval"
NANO = "jinaai/jina-embeddings-v5-text-nano-retrieval"


class FakeServed:
    """One served graph whose vectors are pinned to ``PIN["model"]``."""

    PIN = {"model": SMALL}
    reembeds = 0

    def __init__(self, spec):
        self.spec = spec
        self.owned = True
        self.running = True

    @classmethod
    def open(cls, spec, **_kw):
        return cls(spec)

    def describe(self):
        return f"{self.spec.db_path} (fake)"

    def close(self):
        self.running = False

    def call(self, op, **kwargs):
        return {"op": op}

    def pins(self):
        want = self.spec.model_id
        have = self.PIN["model"]
        return {
            "empty": False, "concepts": 1, "chunks": 3,
            "pinned": {"model_id": have, "precision": "fp32"},
            "configured": {"model_id": want, "expected_precision": "fp32"},
            "mismatch": ["model_id"] if have != want else [],
        }

    @classmethod
    def repinned(cls, spec, **_kw):
        """okfgraph 0.12's flow: a pin-exempt boot, re-embed, a clean reboot."""
        FakeServed.reembeds += 1
        FakeServed.PIN["model"] = spec.model_id
        return cls(spec), {
            "reembedded": {"concepts": 1, "chunks": 3, "images_vision": 0},
            "seconds": 1.0,
            "pins_after": {"pinned": {"model_id": spec.model_id}},
        }


def _run_checks() -> None:
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication

    app = QApplication.instance() or QApplication([])  # noqa: F841

    import weave.plugins.silk  # noqa: F401  (registers nodes)
    from weave.registry import NODE_REGISTRY
    from weave.plugins.silk.functions.compaction import pre_compaction_prompt
    from weave.plugins.silk.functions.graph_author import AUTHORITY_TYPES
    from weave.plugins.silk.functions.toolset_build import build_toolset
    from weave.plugins.silk.functions.tools.okf_tools import OKF_TOOLS
    from weave.plugins.silk.nodes import knowledge_graph

    def node(class_name):
        made = NODE_REGISTRY.instantiate(class_name)
        assert made is not None, f"{class_name} is not registered"
        return made

    assert "okf_graph" in AUTHORITY_TYPES
    print("PASS the knowledge wire is authority-bearing")

    # ── nothing to serve: reported, never raised ──
    kg = node("SilkKnowledgeGraphNode")
    out = kg.compute({"db_path": ""})
    assert out == {"knowledge": None}
    assert "database file" in kg._sync_status
    out = kg.compute({"db_path": os.path.join(os.getcwd(), "kb.db"),
                      "executable": os.path.join(os.getcwd(), "no-such-okf.exe")})
    assert out == {"knowledge": None} and kg._sync_status.startswith("Not running")
    kg.cleanup()
    print("PASS a graph that cannot start is reported")

    # ── pins: a change of the wired model re-embeds, one made elsewhere warns ──
    knowledge_graph.OkfGraph = FakeServed

    def inputs(model):
        # The model comes on the wire, as an ONNX Embedder emits it.
        return {"db_path": "kb.db", "onnx_embedder": {
            "runtime": "embroider", "role": "embedding", "model_id": model,
            "device": "cpu", "precision": "auto", "cache_dir": ""}}

    kg = node("SilkKnowledgeGraphNode")
    graph = kg.compute(inputs(SMALL))["knowledge"]
    assert isinstance(graph, FakeServed) and "!" not in kg._sync_status
    again = kg.compute(inputs(SMALL))["knowledge"]
    assert again is graph, "same settings: the same server, not a restart"
    kg.compute(inputs(NANO))
    assert FakeServed.reembeds == 1 and FakeServed.PIN["model"] == NANO, kg._sync_status
    assert "Re-embedded 1 concepts, 3 chunks in 1s." in kg._sync_status
    state = kg.get_state()
    kg.cleanup()
    print("PASS a change of the wired model re-embeds")

    fresh = node("SilkKnowledgeGraphNode")
    fresh.compute(inputs(SMALL))
    assert FakeServed.reembeds == 1, "a graph embedded elsewhere is not rebuilt unasked"
    assert "! Embedded with other settings" in fresh._sync_status
    fresh._reembed_requested = True
    fresh.compute(inputs(SMALL))
    assert FakeServed.reembeds == 2 and FakeServed.PIN["model"] == SMALL
    assert "!" not in fresh._sync_status
    fresh.cleanup()
    print("PASS a foreign pin warns until Re-embed is pressed")

    restored = node("SilkKnowledgeGraphNode")
    restored.restore_state(state)
    assert restored._applied.get("model_id") == NANO
    print("PASS the applied settings survive a save")

    # ── the ToolBox attaches the tools, and the round goes with okf_ingest ──
    from weave.plugins.silk.functions.tool_groups import default_selection
    from weave.plugins.silk.functions.tools.okf_tools import (
        OKF_INGEST_TOOL, OKF_LEVEL_ATTR,
    )

    here = [os.path.dirname(os.path.abspath(__file__))]
    served = FakeServed.open(knowledge_graph.OkfSpec(db_path="kb.db"))
    curators = {"okf_update", "okf_supersede", "okf_delete"}
    assert set(OKF_TOOLS) <= set(default_selection()), "ticked on a fresh box"

    box_node = node("SilkToolBoxNode")
    unwired = box_node.compute({"sandbox_roots": here,
                                "enabled_tools": default_selection()})["toolbox"]
    assert not set(OKF_TOOLS) & set(unwired.tools), "no graph, no tools"
    unticked = box_node.compute({"sandbox_roots": here, "knowledge": served,
                                 "enabled_tools": ["read_file"]})["toolbox"]
    assert not set(OKF_TOOLS) & set(unticked.tools), "the tick is the switch"

    box = box_node.compute({"sandbox_roots": here, "knowledge": served,
                            "enabled_tools": default_selection()})["toolbox"]
    assert set(OKF_TOOLS) - curators <= set(box.tools)
    assert not curators & set(box.tools), "write, the default, does not curate"
    assert getattr(box, OKF_LEVEL_ATTR) == "write"
    assert any(name == "knowledge" for name, _ in box.build_recipe)
    assert pre_compaction_prompt(box)
    curated = box_node.compute({"sandbox_roots": here, "knowledge": served,
                                "enabled_tools": default_selection(),
                                "knowledge_level": "curate"})["toolbox"]
    assert set(OKF_TOOLS) <= set(curated.tools)
    print("PASS the ToolBox attaches the ticked okf tools up to its level")

    toolset_node = node("SilkToolSetNode")
    out = toolset_node.compute({"toolbox": curated, "checked_tools": list(OKF_TOOLS),
                                "knowledge_level": "read"})["toolset"]
    assert not {OKF_INGEST_TOOL, *curators} & set(out.tools)
    assert "okf_search" in out.tools and "knowledge: read" in toolset_node._sync_status
    assert pre_compaction_prompt(out) is None, "a reader is not asked to ingest"
    capped = toolset_node.compute({"toolbox": box, "checked_tools": list(OKF_TOOLS),
                                   "knowledge_level": "curate"})["toolset"]
    assert not curators & set(capped.tools), "a toolset cannot raise the level"
    assert "(the ToolBox's ceiling)" in toolset_node._sync_status
    toolset_node.cleanup()
    print("PASS a ToolSet lowers the knowledge level, never raises it")
    reader = build_toolset(box, ["okf_search", "okf_read"])
    assert "okf_search" in reader.tools and "okf_ingest" not in reader.tools
    assert pre_compaction_prompt(reader) is None, "no tool, no round"
    writer = build_toolset(box, ["okf_search", "okf_ingest"])
    assert pre_compaction_prompt(writer)
    box_node.cleanup()
    print("PASS toolbox attaches okf tools; a toolset without ingest has no round")


def test_knowledge_graph_node():
    proc = subprocess.run(
        [sys.executable, os.path.abspath(__file__)],
        capture_output=True, text=True, timeout=180,
    )
    assert proc.returncode == 0, (
        f"Knowledge Graph node check failed (exit {proc.returncode}):\n"
        f"{proc.stdout}\n{proc.stderr}"
    )


if __name__ == "__main__":
    _run_checks()
    print("PASS test_knowledge_graph_node")
