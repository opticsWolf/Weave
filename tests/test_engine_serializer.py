# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Headless serializer + cancellation tests — must run with NO Qt.

Round-trips an engine graph through save_graph/load_graph (and the
JSON file helpers), verifies evaluation equivalence after reload, the
unknown-class fallback, and the ThreadedNode-compatible cooperative
cancellation surface on HeadlessNode.
"""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.engine import HeadlessNode, connect
from weave.engine import serializer


class Double(HeadlessNode):
    def __init__(self):
        super().__init__(inputs=["in"], outputs=["out"])

    def compute(self, inputs):
        return {"out": (inputs.get("in") or 0) * 2}


class Add(HeadlessNode):
    def __init__(self):
        super().__init__(inputs=["a", "b"], outputs=["out"])

    def compute(self, inputs):
        return {"out": (inputs.get("a") or 0) + (inputs.get("b") or 0)}


def _diamond():
    src = HeadlessNode("Src", outputs=["out"])
    src.set_output("out", 3)
    b1, b2, join = Double(), Double(), Add()
    connect(src.output("out"), b1.input("in"))
    connect(src.output("out"), b2.input("in"))
    connect(b1.output("out"), join.input("a"))
    connect(b2.output("out"), join.input("b"))
    return [src, b1, b2, join]


def test_round_trip_dict():
    nodes = _diamond()
    assert nodes[-1].request_data("out") == 12

    data = serializer.save_graph(nodes)
    assert data["format"] == serializer.FORMAT
    assert len(data["nodes"]) == 4 and len(data["connections"]) == 4

    registry = serializer.build_registry(Double, Add)
    rebuilt = serializer.load_graph(data, registry)
    assert [type(n).__name__ for n in rebuilt] == \
           ["HeadlessNode", "Double", "Double", "Add"]
    assert rebuilt[0].uid == nodes[0].uid, "node ids must survive the round trip"
    assert rebuilt[-1].request_data("out") == 12, \
        "reloaded graph must evaluate identically"


def test_round_trip_file():
    nodes = _diamond()
    path = os.path.join(tempfile.gettempdir(), "weave_engine_serializer_test.json")
    try:
        serializer.save_graph_file(path, nodes)
        rebuilt = serializer.load_graph_file(
            path, serializer.build_registry(Double, Add))
        assert rebuilt[-1].request_data("out") == 12
    finally:
        if os.path.exists(path):
            os.remove(path)


def test_unknown_class_falls_back_to_structure():
    nodes = _diamond()
    data = serializer.save_graph(nodes)
    rebuilt = serializer.load_graph(data, registry=None)  # no classes known
    join = rebuilt[-1]
    assert type(join) is HeadlessNode
    assert {p.name for p in join.inputs} == {"a", "b"}, \
        "port layout must be rebuilt from the file"


def test_format_version_check():
    try:
        serializer.load_graph({"format": "bogus-9"})
    except ValueError:
        pass
    else:
        raise AssertionError("wrong format must raise ValueError")


def test_headless_cancellation():
    progressed = []

    class Slow(HeadlessNode):
        def __init__(self):
            super().__init__(outputs=["out"])

        def compute(self, inputs):
            for i in range(200):
                if self.is_compute_cancelled():
                    return {"out": f"cancelled@{i}"}
                progressed.append(i)
                time.sleep(0.005)
            return {"out": "finished"}

    node = Slow()
    threading.Timer(0.05, node.cancel_compute).start()
    result = node.request_data("out")
    assert str(result).startswith("cancelled@"), \
        f"compute must observe cancellation, got {result!r}"
    assert 0 < len(progressed) < 200


def test_no_qt_imported():
    """weave.engine.serializer must import without pulling in Qt.

    Checked in a fresh interpreter: an in-process assertion on
    ``sys.modules`` is order-dependent under pytest — any earlier
    Qt-importing test in the shared session pollutes it.
    """
    repo_root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    code = (
        f"import sys; sys.path.insert(0, {repo_root!r}); "
        "from weave.engine import HeadlessNode, connect, serializer; "
        "sys.exit(1 if 'PySide6' in sys.modules else 0)"
    )
    proc = subprocess.run(
        [sys.executable, "-c", code], capture_output=True, text=True, timeout=60,
    )
    assert proc.returncode == 0, (
        f"engine serializer must not pull in Qt "
        f"(exit {proc.returncode}): {proc.stderr.strip()}"
    )


def main() -> int:
    failures = 0
    names = sorted(n for n in globals()
                   if n.startswith("test_") and n != "test_no_qt_imported")
    names.append("test_no_qt_imported")
    for name in names:
        try:
            globals()[name]()
            print(f"PASS {name}")
        except AssertionError as e:
            failures += 1
            print(f"FAIL {name}: {e}", file=sys.stderr)
    return failures


if __name__ == "__main__":
    sys.exit(1 if main() else 0)
