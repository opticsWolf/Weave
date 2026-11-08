# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

MCP Server / Aggregator nodes and the ToolBox wire (real Qt, subprocess).

Subprocess-isolated like the other node tests. What is checked here is the
node-level half of D19-D22: that the node keeps one session across
re-evaluations instead of reconnecting, that unchecking a tool in the
aggregator does not close anything, that the ToolBox attaches the enabled
tools through its recipe, and that a derived ToolSet keeps them without
another handshake -- the failure the whole design exists to avoid.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


class FakeToolset:
    """A stand-in MCP server that counts how often it is opened."""

    opened = 0

    def __init__(self, tools):
        self._tools = tools

    async def __aenter__(self):
        FakeToolset.opened += 1
        return self

    async def __aexit__(self, *exc):
        return False

    async def list_tools(self):
        return self._tools

    async def direct_call_tool(self, name, args, **kw):
        return f"{name}:{json.dumps(args, sort_keys=True)}"


def _run_checks() -> None:
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from types import SimpleNamespace

    from PySide6.QtWidgets import QApplication

    app = QApplication.instance() or QApplication([])  # noqa: F841

    import weave.plugins.silk  # noqa: F401  (registers nodes)
    from weave.registry import NODE_REGISTRY
    from weave.plugins.silk.functions.mcp_session import (
        MCPBundle, MCPServerSpec, MCPSession,
    )
    from weave.plugins.silk.functions.toolset_build import build_toolset

    def node(class_name):
        made = NODE_REGISTRY.instantiate(class_name)
        assert made is not None, f"{class_name} is not registered"
        return made

    def fake_tools(prefix):
        return [
            SimpleNamespace(name="search", description=f"{prefix} search",
                            inputSchema={"type": "object", "properties": {}}),
            SimpleNamespace(name="fetch", description=f"{prefix} fetch",
                            inputSchema=None),
        ]

    def live(server_id):
        spec = MCPServerSpec(id=server_id, transport="stdio", command="python")
        session = MCPSession(spec)
        session.spec.build_toolset = lambda: FakeToolset(fake_tools(server_id))
        assert session.connect(timeout=10), session.error
        return session

    # ── the MCP node registers and describes a server from its inputs ──
    server = node("SilkMCPServerNode")
    spec = server.spec_from({
        "server_id": "docs", "transport": "stdio",
        "command": "python", "args": "-m my_server --flag",
        "credential": "DOCS_TOKEN",
    })
    assert spec.args == ["-m", "my_server", "--flag"]
    assert spec.credential == "DOCS_TOKEN"
    assert "DOCS_TOKEN" in json.dumps(spec.to_dict())
    print("PASS mcp node builds a spec from its inputs")

    # An unconfigured node degrades: no session, no exception, wire intact.
    out = server.compute({"mcp_in": None})
    assert out["mcp"] is not None and out["mcp"].sessions == []
    print("PASS mcp node degrades when unconfigured")

    # A String port takes pass-through wires (NdArray, List, ...): such a
    # value is reported on the node, never truth-tested into a crash.
    import numpy as np
    for value in (np.array([]), np.array([1, 2]), ["python"]):
        out = server.compute({"mcp_in": None, "command": value})
        assert out["mcp"].sessions == []
        assert "'command' needs text" in server._sync_status
    server.cleanup()
    print("PASS mcp node refuses non-text inputs without raising")

    # ── a session survives re-evaluation (D19) ──
    FakeToolset.opened = 0
    session = live("docs")
    assert FakeToolset.opened == 1

    bundle = MCPBundle().with_session(session)
    for _ in range(3):
        bundle = bundle.with_session(session)
    assert len(bundle.sessions) == 1, "one server means one session on the wire"
    assert FakeToolset.opened == 1, "re-emitting a session must not reconnect"
    print("PASS one handshake survives re-evaluation")

    # ── the aggregator disables without disconnecting (D20) ──
    agg = node("SilkMCPAggregatorNode")
    both = MCPBundle().with_session(session).with_session(live("wiki"))
    assert FakeToolset.opened == 2

    result = agg.compute({"mcp_in": both, "checked_tools": ["docs_search"]})
    selected = result["mcp"]
    assert selected.permits("docs", "docs_search")
    assert not selected.permits("docs", "docs_fetch")
    assert not selected.permits("wiki", "wiki_search")
    assert len(selected.sessions) == 2, (
        "unchecking a tool must not drop a live session"
    )
    assert FakeToolset.opened == 2, "nor reconnect one"

    # No selection at all means nothing has been unticked yet.
    untouched = agg.compute({"mcp_in": both, "checked_tools": []})["mcp"]
    assert untouched.permits("docs", "docs_fetch")
    agg.cleanup()
    print("PASS aggregator disables tools without closing sessions")

    # ── the ToolBox attaches what is enabled, through its recipe ──
    box_node = node("SilkToolBoxNode")
    built = box_node.compute({
        "sandbox_roots": [os.path.dirname(os.path.abspath(__file__))],
        "mcp": selected,
    })
    box = built["toolbox"]
    assert "docs_search" in box.tools
    assert "docs_fetch" not in box.tools, "the aggregator's answer is honoured"
    assert "wiki_search" not in box.tools
    assert ("mcp", ) not in box.build_recipe, "recipe entries are (name, attacher)"
    assert any(name == "mcp" for name, _ in box.build_recipe)
    print("PASS toolbox attaches enabled MCP tools")

    # ── and a derived ToolSet keeps them, without another handshake ──
    opened_before = FakeToolset.opened
    toolset = build_toolset(box, ["docs_search"])
    assert "docs_search" in toolset.tools
    assert FakeToolset.opened == opened_before, (
        "deriving a toolset replays the recipe; if that re-handshaked, "
        "every agent would respawn every MCP server (D19)"
    )
    box_node.cleanup()

    for candidate in selected.sessions:
        candidate.close()
    print("PASS a derived toolset reuses the same session")


def test_mcp_nodes():
    proc = subprocess.run(
        [sys.executable, os.path.abspath(__file__)],
        capture_output=True, text=True, timeout=180,
    )
    assert proc.returncode == 0, (
        f"MCP node check failed (exit {proc.returncode}):\n"
        f"{proc.stdout}\n{proc.stderr}"
    )


if __name__ == "__main__":
    _run_checks()
    print("PASS test_mcp_nodes")
