# -*- coding: utf-8 -*-
"""
Weave: a modular framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The standalone SDK, tested against ``src`` alone.

Run it from ``sdk/python``::

    PYTHONPATH=src PYTHONNOUSERSITE=1 python -m unittest discover -s tests -v

Nothing here touches the repository's legacy ``weave`` package: the tests
put ``src`` on the path themselves and every child process they start gets
``src`` as its ``PYTHONPATH``.  The purity tests assert that, after importing
the SDK, nothing of Qt, the canvas, the engine, a registry or the Rust
extension is in ``sys.modules``, and the coexistence tests put a mock PyPI
Weights & Biases ``weave`` beside ``weave_node`` and before it, to assert the
import never reaches it.
"""
from __future__ import annotations

import io
import json
import math
import os
import queue
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path

SRC = Path(__file__).resolve().parents[1] / "src"
if str(SRC) not in sys.path:
    sys.path.insert(0, str(SRC))

from weave_node import Float, Int, declarations, definitions, node  # noqa: E402
from weave_node import wire  # noqa: E402
from weave_node.spec import (Display, Execution, Input, Layout, NodeDef,  # noqa: E402
                        Output, Separator, Structure, VerticalSizePolicy, declare)

#: Modules that would mean this SDK dragged in a host of its own.
FORBIDDEN = ("PySide6", "weave.canvas", "weave.engine", "weave.node", "weave.registry",
             "weave.library", "weave_rs")


def _remove(folder: Path) -> None:
    """Delete what a test made, ignoring what the OS keeps open."""
    shutil.rmtree(folder, ignore_errors=True)


def child_env(**extra: str) -> dict:
    """The environment a child process of these tests runs in: this SDK's
    ``src``, nothing of the user's site packages, no inherited ``WEAVE_*``
    switch."""
    env = {k: v for k, v in os.environ.items() if not k.startswith("WEAVE_")}
    env["PYTHONPATH"] = str(SRC)
    env["PYTHONNOUSERSITE"] = "1"
    env.update(extra)
    return env


# ── the definitions the declaration tests declare ─────────────────────────

@node(outputs={"y": "float"}, category="Test", description="multiply x by factor",
      examples=[{"inputs": {"x": 2.0}, "params": {"factor": 3.0}, "outputs": {"y": 6.0}}])
def Gain(x: float, factor: float = Float("factor", "Factor", default=2.0)) -> float:
    return (x or 0.0) * factor


class ScaleNode(NodeDef):
    """The class form: metadata, an execution mode and declared rows."""

    node_class = "Test"
    node_subclass = "Math"
    node_name = "Scale"
    node_description = "Scale a float"
    node_tags = ["test", "scale"]
    node_version = 2

    execution = Execution.THREADED
    inputs = (Input("x", "float"), Input("factor", "float"))
    outputs = (Output("y", "float"),)
    controls = (Float("factor", "Factor", default=2.0), Separator(), Display("status"))

    def compute(self, inputs, ctx):
        y = (inputs["x"] or 0.0) * inputs["factor"]
        ctx.display("status", f"y = {y:g}")
        return {"y": y}


class RepeatNode(NodeDef):
    """A dynamic node: its outputs are a function of ``count``."""

    node_class = "Test"
    node_name = "Repeat"
    structure_keys = ("count",)
    inputs = (Input("x", "float"),)
    controls = (Int("count", "Count", default=2, minimum=0, maximum=8),)

    def facts(self, values):
        return {"count": int(values.get("count") or 0)}

    def structure(self, facts):
        return Structure(outputs=[Output(f"y_{i}", "float") for i in range(facts["count"])])

    def compute(self, inputs, ctx):
        return {}


# ── declarations ─────────────────────────────────────────────────────────

class DeclarationsTest(unittest.TestCase):
    """`declare` and the shape a definition carries."""

    def test_a_function_node_declares_its_ports_and_controls(self):
        decl = declare(Gain)
        self.assertEqual(decl["format"], "weave-declaration-2")
        self.assertNotIn("source", decl)
        self.assertEqual((decl["kind"], decl["language"]), ("Gain", "python"))
        self.assertEqual(decl["provider"], "python")
        self.assertEqual([p["name"] for p in decl["ports"]["inputs"]], ["x", "factor"])
        self.assertEqual([p["type"] for p in decl["ports"]["inputs"]], ["float", "float"])
        self.assertEqual([(p["name"], p["type"]) for p in decl["ports"]["outputs"]], [("y", "float")])
        self.assertEqual(decl["execution"], "active")
        self.assertEqual(decl["meta"]["class"], "Test")
        self.assertEqual(decl["meta"]["description"], "multiply x by factor")
        self.assertEqual(len(decl["examples"]), 1)
        self.assertEqual(decl["structure"], {"keys": [], "dynamic": False})
        self.assertTrue(decl["state"]["signature"].startswith("sha256:"), decl["state"])
        self.assertEqual(decl["state"]["api"], 2)

        (factor,) = decl["controls"]
        self.assertEqual((factor["kind"], factor["name"], factor["label"]), ("float", "factor", "Factor"))
        self.assertEqual(factor["role"], "BIDIRECTIONAL")   # it backs the input of its name
        self.assertEqual(factor["datatype"], "float")
        self.assertEqual(factor["default"], 2.0)
        self.assertTrue(factor["persisted"])

    def test_a_class_node_declares_roles_order_and_state(self):
        decl = declare(ScaleNode)
        self.assertEqual(decl["kind"], "ScaleNode")
        self.assertEqual(decl["execution"], "threaded")
        self.assertEqual([p["name"] for p in decl["ports"]["inputs"]], ["x", "factor"])
        self.assertEqual([c["kind"] for c in decl["controls"]], ["float", "separator", "display"])
        role = {c.get("name"): c.get("role") for c in decl["controls"]}
        self.assertEqual(role["factor"], "BIDIRECTIONAL")
        self.assertEqual(role["status"], "DISPLAY")
        self.assertFalse(decl["controls"][2]["persisted"])
        self.assertEqual(decl["meta"]["version"], 2)
        self.assertEqual(decl["meta"]["tags"], ["test", "scale"])

    def test_a_dynamic_node_declares_its_keys_and_structure(self):
        decl = declare(RepeatNode)
        self.assertEqual(decl["structure"], {"keys": ["count"], "dynamic": True})
        self.assertEqual([p["name"] for p in decl["ports"]["inputs"]], ["x"])
        self.assertEqual(RepeatNode.static_layout().control("count").default, 2)
        shape = Layout(RepeatNode, RepeatNode().structure({"count": 3}))
        self.assertEqual(shape.output_names(), ["y_0", "y_1", "y_2"])

    def test_the_signature_follows_what_a_node_saves(self):
        class Reshaped(ScaleNode):
            node_name = "Scale"
            inputs = (Input("x", "float"), Input("factor", "float"))
            outputs = (Output("y", "float"), Output("y2", "float"))
            controls = ScaleNode.controls

        self.assertNotEqual(declare(ScaleNode)["state"]["signature"], declare(Reshaped)["state"]["signature"])

    def test_a_definition_is_validated_as_its_class_is_created(self):
        from weave_node.spec import SpecError

        with self.assertRaises(SpecError):
            class Broken(NodeDef):                                  # noqa: F841 - raises on creation
                node_name = "Broken"
                inputs = (Input("x", "float"), Input("x", "int"))    # a duplicate name

        self.assertIs(ScaleNode.vertical_size_policy, VerticalSizePolicy.FIT)
        self.assertEqual((VerticalSizePolicy.GROW_ONLY, VerticalSizePolicy.FIT), (0, 1))

    def test_a_module_lists_the_nodes_it_defines(self):
        found = definitions(sys.modules[__name__])
        self.assertEqual([d.__name__ for d in found], ["Gain", "ScaleNode", "RepeatNode"])
        self.assertEqual([d["kind"] for d in declarations(sys.modules[__name__])],
                         ["Gain", "ScaleNode", "RepeatNode"])


# ── the wire ─────────────────────────────────────────────────────────────

class WireTest(unittest.TestCase):
    """`wire` frames and values, the bytes `weave-node 2.0` travels in."""

    def test_a_frame_round_trips(self):
        values = [("none", None), ("flag", True), ("count", 3), ("half", 0.5), ("text", "héllo ☃"),
                  ("list", [1, "a", None]), ("map", {"a": 1})]
        out = wire.Outgoing()
        header = {"op": "compute", "inputs": out.values(values)}
        stream = io.BytesIO()
        wire.write_frame(stream, header, bytes(out.payload))

        stream.seek(0)
        head, payload = wire.read_frame(stream)
        self.assertEqual(head["op"], "compute")
        self.assertEqual(wire.read_values(head["inputs"], payload), values)
        self.assertIsNone(wire.read_frame(stream), "the end of the stream")

    def test_the_special_floats_survive(self):
        out = wire.Outgoing()
        header = {"v": out.values([("nan", float("nan")), ("inf", float("inf")),
                                   ("neg", float("-inf"))])}
        back = dict(wire.read_values(header["v"], bytes(out.payload)))
        self.assertTrue(math.isnan(back["nan"]))
        self.assertEqual((back["inf"], back["neg"]), (float("inf"), float("-inf")))

    def test_an_array_round_trips_when_numpy_is_installed(self):
        try:
            import numpy as np
        except ImportError:
            self.skipTest("arrays need NumPy, which this SDK does not require")
        for shape in ((4,), (40,), (20, 20), (80, 80)):
            array = np.arange(int(np.prod(shape)), dtype="float64").reshape(shape)
            out = wire.Outgoing()
            header = {"v": out.values([("array", array)])}
            (name, back), = wire.read_values(header["v"], bytes(out.payload))
            self.assertEqual(name, "array")
            self.assertEqual(back.shape, shape)
            self.assertTrue(np.array_equal(back, array), f"{shape} came back changed")
            out.discard()

    def test_a_short_frame_is_an_end_or_an_error_not_a_value(self):
        self.assertIsNone(wire.read_frame(io.BytesIO(b"")))
        stream = io.BytesIO(b"\x10\x00\x00\x00{}")   # a header cut short
        with self.assertRaises(EOFError):
            wire.read_frame(stream)


# ── the worker ───────────────────────────────────────────────────────────

#: The node file the worker tests serve.  Every node in it is Qt-free, as
#: the SDK's documentation promises.
NODES = '''\
from weave_node import Display, Float, node


@node(outputs={"y": "float"}, category="Test", description="x times k")
def PyGain(x: float, k: float = Float("k", "Factor", default=2.0)) -> float:
    return (x or 0.0) * k


@node(outputs={"y": "float"}, category="Test", description="streams while it works",
      controls=(Display("status"),))
def PyLive(x: float, ctx=None) -> float:
    ctx.display("status", "start")
    ctx.progress(50)
    ctx.stream("y", (x or 0.0) * 0.5)
    ctx.display("status", "done")
    return (x or 0.0) * 2.0


@node(outputs={"y": "float"}, category="Test", description="always fails")
def PyBoom(x: float) -> float:
    raise ValueError("boom")
'''


class Worker:
    """``python -m weave_node.worker`` on *nodes*, spoken to over its pipes."""

    def __init__(self, nodes: Path, service: bool = False) -> None:
        env = child_env()
        if service:
            env["WEAVE_NODE_SERVICE"] = "1"
        self.proc = subprocess.Popen([sys.executable, "-m", "weave_node.worker", str(nodes)],
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.PIPE, env=env)
        self.written = ""
        self.closed = False

    def send(self, header: dict, payload: bytes = b"") -> None:
        wire.write_frame(self.proc.stdin, header, payload)

    def read(self):
        frame = wire.read_frame(self.proc.stdout)
        if frame is None:
            raise AssertionError(f"the worker closed its output; stderr:\n{self.stop()}")
        return frame

    def read_until(self, *ops: str):
        """The next frame of one of *ops*, with every frame read on the way."""
        seen = []
        while True:
            header, payload = self.read()
            seen.append(header.get("op"))
            if header.get("op") in ops:
                return header, payload, seen

    def stop(self) -> str:
        """End the worker and return what it wrote to stderr (once)."""
        if self.closed:
            return self.written
        self.closed = True
        if self.proc.poll() is None:
            try:
                self.send({"op": "bye"})
            except OSError:
                pass
        try:
            self.proc.wait(timeout=30)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=30)
        self.written = self.proc.stderr.read().decode("utf-8", "replace")
        for pipe in (self.proc.stdin, self.proc.stdout, self.proc.stderr):
            try:
                pipe.close()
            except OSError:
                pass
        return self.written


class WorkerTest(unittest.TestCase):
    """A node file served as a child process, end to end."""

    def start(self, text: str = NODES, name: str = "nodes.py", service: bool = False) -> Worker:
        folder = Path(tempfile.mkdtemp(prefix="weave-node-py-"))
        self.addCleanup(_remove, folder)
        target = folder / name
        target.write_text(text, encoding="utf-8")
        worker = Worker(target, service)
        self.addCleanup(worker.stop)
        return worker

    def test_a_worker_says_hello_describes_computes_and_says_goodbye(self):
        worker = self.start()
        hello, _ = worker.read()
        self.assertEqual(hello["op"], "hello")
        self.assertEqual(hello["revision"], "weave-node 2.0")
        self.assertNotEqual(hello["pid"], os.getpid(), "a process of its own")

        worker.send({"op": "describe"})
        described, _, _ = worker.read_until("declarations", "error")
        self.assertEqual(described["op"], "declarations")
        decls = {d["kind"]: d for d in described["declarations"]}
        self.assertEqual(sorted(decls), ["PyBoom", "PyGain", "PyLive"])
        self.assertEqual(decls["PyGain"]["format"], "weave-declaration-2")
        self.assertEqual(decls["PyGain"]["provider"], "process")
        self.assertEqual([p["name"] for p in decls["PyGain"]["ports"]["outputs"]], ["y"])

        out = wire.Outgoing()
        worker.send({"op": "compute", "kind": "PyGain", "params": {"k": 3.0},
                     "inputs": out.values([("x", 2.0)])}, bytes(out.payload))
        result, payload, seen = worker.read_until("result", "error")
        self.assertEqual(seen, ["result"])
        self.assertEqual(dict(wire.read_values(result["outputs"], payload)), {"y": 6.0})

        self.assertEqual(worker.stop(), "")
        self.assertEqual(worker.proc.returncode, 0, "shutdown is a clean exit")

    def test_live_display_progress_and_stream_reach_the_host(self):
        worker = self.start()
        worker.read()                                    # hello
        out = wire.Outgoing()
        worker.send({"op": "compute", "kind": "PyLive", "params": {},
                     "inputs": out.values([("x", 2.0)])}, bytes(out.payload))

        shown, progress, streamed = [], [], []
        while True:
            header, payload = worker.read()
            op = header.get("op")
            if op == "display":
                shown.append((header["name"], wire.read_value(header["value"], payload)))
            elif op == "progress":
                progress.append(header["done"])
            elif op == "stream":
                streamed.append((header["port"], wire.read_value(header["value"], payload)))
            elif op == "result":
                self.assertEqual(dict(wire.read_values(header["outputs"], payload)), {"y": 4.0})
                break
            else:
                self.fail(f"unexpected frame {header}")
        self.assertEqual(shown, [("status", "start"), ("status", "done")])
        self.assertEqual(progress, [0.5])
        self.assertEqual(streamed, [("y", 1.0)])
        worker.stop()

    def test_stdin_eof_exits_while_a_compute_is_waiting(self):
        worker = self.start('''\
import threading
from weave_node import Display, node

@node(outputs={"y": "float"}, category="Test", description="waits", controls=(Display("status"),))
def Wait(ctx=None) -> float:
    ctx.display("status", "running")
    threading.Event().wait()
    return 0.0
''')
        started = queue.Queue()

        def read_display():
            worker.read()
            worker.send({"op": "compute", "kind": "Wait", "inputs": [], "params": {}})
            started.put(worker.read_until("display", "error")[0])

        threading.Thread(target=read_display, daemon=True).start()
        try:
            self.assertEqual(started.get(timeout=8)["op"], "display")
            worker.proc.stdin.close()
            self.assertEqual(worker.proc.wait(timeout=8), 0)
        finally:
            if worker.proc.poll() is None:
                worker.proc.kill()
                worker.proc.wait(timeout=8)

    def test_service_reader_accepts_another_rpc_during_a_control_call(self):
        worker = self.start('''\
def weave_rpc(method, params, cancelled, control):
    if method == "silk.wait":
        return control("craie.slow", params)
    return params
''', service=True)
        frames = queue.Queue()

        def listen():
            while True:
                frame = wire.read_frame(worker.proc.stdout)
                if frame is None:
                    return
                frames.put(frame[0])

        threading.Thread(target=listen, daemon=True).start()
        self.assertEqual(frames.get(timeout=8)["revision"], "weave-node 2.0")
        worker.send({"op": "rpc", "id": 1, "method": "silk.wait", "params": {}})
        request = frames.get(timeout=8)
        self.assertEqual(request["request"]["method"], "craie.slow")
        worker.send({"op": "rpc", "id": 2, "method": "silk.echo", "params": {"ok": True}})
        self.assertEqual(frames.get(timeout=8), {"op": "rpc_result", "id": 2, "result": {"ok": True}})
        worker.send({"op": "rpc_cancel", "id": 1})
        self.assertEqual(frames.get(timeout=8), {"op": "control_cancel", "id": request["id"]})
        cancelled = frames.get(timeout=8)
        self.assertEqual(cancelled["id"], 1)
        self.assertIn("cancelled", cancelled["error"]["message"])

    def test_control_result_with_a_null_error_is_a_success(self):
        worker = self.start('''\
def weave_rpc(method, params, cancelled, control):
    if method == "null":
        return control("craie.echo", params)
    return params
''', service=True)
        self.assertEqual(worker.read()[0]["op"], "hello")
        worker.send({"op": "rpc", "id": 1, "method": "null", "params": {"x": 1}})
        request = worker.read()[0]
        self.assertEqual(request["op"], "control")
        worker.send({"op": "control_result", "id": request["id"], "response": {
            "jsonrpc": "2.0", "id": request["request"]["id"], "result": {"ok": True}, "error": None,
        }})
        reply = worker.read()[0]
        self.assertEqual((reply["op"], reply["id"]), ("rpc_result", 1))
        self.assertNotIn("error", reply)
        self.assertEqual(reply["result"], {"ok": True})

    def test_control_events_run_in_arrival_order(self):
        import time
        worker = self.start('''\
import time
seen = []
def weave_event(event):
    if event.get("n") == 1:
        time.sleep(0.15)
    seen.append(event.get("n"))
def weave_rpc(method, params, cancelled, control):
    return list(seen)
''', service=True)
        self.assertEqual(worker.read()[0]["op"], "hello")
        worker.send({"op": "control_event", "event": {"n": 1}})
        worker.send({"op": "control_event", "event": {"n": 2}})
        deadline = time.monotonic() + 8
        for ident in range(1, 80):
            worker.send({"op": "rpc", "id": ident, "method": "seen", "params": {}})
            reply = worker.read()[0]
            self.assertEqual((reply["op"], reply["id"]), ("rpc_result", ident))
            seen = reply["result"]
            if len(seen) == 2:
                self.assertEqual(seen, [1, 2], "events ran on one ordered worker")
                break
            self.assertLess(time.monotonic(), deadline, f"events did not finish: {seen}")
            time.sleep(0.02)
        else:
            self.fail("events never arrived")

    def test_a_failing_compute_reports_an_error_and_the_worker_carries_on(self):
        worker = self.start()
        worker.read()                                    # hello
        worker.send({"op": "compute", "kind": "PyBoom", "params": {}, "inputs": []})
        failed, _, _ = worker.read_until("error", "result")
        self.assertEqual(failed["op"], "error")
        self.assertIn("ValueError: boom", failed["message"])
        self.assertIsNone(worker.proc.poll(), "a node's failure is not the worker's")

        out = wire.Outgoing()
        worker.send({"op": "compute", "kind": "PyGain", "params": {"k": 2.0},
                     "inputs": out.values([("x", 1.5)])}, bytes(out.payload))
        result, payload, _ = worker.read_until("result", "error")
        self.assertEqual(dict(wire.read_values(result["outputs"], payload)), {"y": 3.0})

        self.assertIn("ValueError: boom", worker.stop(), "the traceback goes to stderr")

    def test_a_worker_serves_every_module_of_a_package(self):
        folder = Path(tempfile.mkdtemp(prefix="weave-node-py-"))
        self.addCleanup(_remove, folder)
        package = folder / "pyset_nodes"
        package.mkdir()
        (package / "__init__.py").write_text("", encoding="utf-8")
        (package / "nodes.py").write_text(NODES, encoding="utf-8")
        worker = Worker(package / "__init__.py")
        self.addCleanup(worker.stop)

        worker.read()                                    # hello
        worker.send({"op": "describe"})
        described, _, _ = worker.read_until("declarations", "error")
        self.assertEqual(sorted(d["kind"] for d in described["declarations"]),
                         ["PyBoom", "PyGain", "PyLive"])
        worker.stop()

    def test_a_file_with_no_nodes_is_refused_with_a_reason(self):
        folder = Path(tempfile.mkdtemp(prefix="weave-node-py-"))
        self.addCleanup(_remove, folder)
        empty = folder / "empty.py"
        empty.write_text("X = 1\n", encoding="utf-8")
        done = subprocess.run([sys.executable, "-m", "weave_node.worker", str(empty)],
                              capture_output=True, text=True, timeout=120, env=child_env(),
                              stdin=subprocess.DEVNULL)
        self.assertEqual(done.returncode, 1)
        self.assertIn("defines no NodeDef or @node nodes", done.stderr)


# ── the linters ──────────────────────────────────────────────────────────

#: A node file the code lint has nothing to say about.
CLEAN = '''\
from weave_node import Float, node


@node(outputs={"y": "float"}, category="Test", description="x times k")
def CleanGain(x: float, k: float = Float("k", "Factor", default=2.0)) -> float:
    return (x or 0.0) * k
'''

#: One that prints in compute (WL526) and sleeps in a main-thread hook
#: (WL524).
NOISY = '''\
import time

from weave_node import node
from weave_node.spec import NodeDef


@node(outputs={"y": "float"}, category="Test", description="prints while it works")
def NoisyGain(x: float) -> float:
    print("computing")
    return (x or 0.0) * 2.0


class SlowNode(NodeDef):
    def compute(self, inputs, ctx):
        return {}

    def on_finished(self, ui):
        time.sleep(0.5)
'''


class LintTest(unittest.TestCase):
    """`python -m weave_node.lint --json`, tier 3."""

    def lint(self, text: str) -> tuple:
        folder = Path(tempfile.mkdtemp(prefix="weave-node-py-"))
        self.addCleanup(_remove, folder)
        target = folder / "nodes.py"
        target.write_text(text, encoding="utf-8")
        done = subprocess.run([sys.executable, "-m", "weave_node.lint", "--json", "--no-ruff",
                               str(target)],
                              capture_output=True, text=True, timeout=120, env=child_env())
        report = json.loads(done.stdout)
        self.assertEqual(report["tier"], 3)
        return done.returncode, report["findings"]

    def test_a_clean_node_file_lints_clean(self):
        code, findings = self.lint(CLEAN)
        self.assertEqual(findings, [])
        self.assertEqual(code, 0)

    def test_lint_findings_name_the_rule_and_where(self):
        code, findings = self.lint(NOISY)
        self.assertEqual(sorted(f["rule"] for f in findings), ["WL524", "WL526"])
        by_rule = {f["rule"]: f for f in findings}
        self.assertEqual(by_rule["WL524"]["severity"], "warning")
        self.assertEqual(by_rule["WL526"]["severity"], "info")
        line = NOISY.splitlines().index("        time.sleep(0.5)") + 1
        self.assertTrue(by_rule["WL524"]["location"].endswith(f"nodes.py:{line}:9"),
                        by_rule["WL524"])
        self.assertEqual(code, 1, "warnings are not a clean exit")

    def test_the_declaration_linter_says_so_when_it_is_not_installed(self):
        from unittest import mock
        from weave_node.spec import declaration

        with mock.patch.dict(os.environ, {"PATH": "", "WEAVE_RUST_TOOLS": ""}):
            with self.assertRaises(RuntimeError) as raised:
                declaration.lint([declare(Gain)])
        self.assertIn("weave-lint", str(raised.exception))


# ── purity ───────────────────────────────────────────────────────────────

class PurityTest(unittest.TestCase):
    """The SDK is the SDK: no Qt, no canvas, no engine, no registry."""

    def test_importing_the_sdk_pulls_in_nothing_of_a_host(self):
        import weave_node
        import weave_node.spec

        for name in FORBIDDEN:
            self.assertNotIn(name, sys.modules, f"{name} came in with the SDK")
            pulled = [m for m in sys.modules if m == name or m.startswith(name + ".")]
            self.assertEqual(pulled, [], f"the SDK imported {name}")

        for module in (weave_node, weave_node.spec):
            path = Path(module.__file__).resolve()
            self.assertTrue(path.is_relative_to(SRC), f"{module.__name__} came from {path}")

    def test_no_source_file_names_a_host(self):
        names = ("PySide6", "weave.canvas", "weave.engine", "weave.node", "weave.registry",
                 "weave.library", "weave_rs")
        for source in sorted((SRC / "weave_node").rglob("*.py")):
            text = source.read_text(encoding="utf-8")
            for name in names:
                self.assertNotIn(name, text, f"{source} names {name}")


# ── coexistence with PyPI's `weave` ──────────────────────────────────────

#: A stand-in for PyPI's Weights & Biases `weave`: importing it raises. The
#: `weave_node` rename (`09` §A4.3) exists because the SDK was a PEP 420
#: `weave` namespace portion, which beside this package either broke with
#: `ModuleNotFoundError` (two `sys.path` entries) or ran this file on every
#: worker start (one merged `site-packages`). Neither may happen now.
POISON = 'raise RuntimeError("poison")\n'

#: Run in the child, after `import weave_node`: the W&B package must still be
#: un-imported, and importing it on purpose must reach the poison.
COEXIST = """\
import sys
import weave_node
import weave_node.spec
import weave_node.worker
assert "weave" not in sys.modules, sorted(m for m in sys.modules if m.startswith("weave"))
try:
    import weave
except RuntimeError as exc:
    assert str(exc) == "poison", exc
else:
    raise AssertionError("the stand-in weave did not raise; the layout proves nothing")
print(weave_node.__file__)
"""


class WeaveCoexistenceTest(unittest.TestCase):
    """`import weave_node` beside a PyPI `weave` (W3.3, `09` §A4.3)."""

    def import_in(self, pythonpath: list) -> str:
        """`import weave_node` in a child whose `sys.path` is *pythonpath*
        plus this SDK's ``src``; returns where the package came from."""
        env = child_env()
        env["PYTHONPATH"] = os.pathsep.join(str(p) for p in pythonpath)
        done = subprocess.run([sys.executable, "-c", COEXIST], capture_output=True,
                              text=True, timeout=120, env=env)
        self.assertEqual(done.returncode, 0, done.stderr)
        return done.stdout.strip()

    def test_one_directory_holding_both_packages(self):
        """W&B's `weave/` merged into the same folder as `weave_node/`, as pip
        leaves two distributions that install into one ``site-packages``."""
        folder = Path(tempfile.mkdtemp(prefix="weave-node-py-same-"))
        self.addCleanup(_remove, folder)
        (folder / "weave").mkdir()
        (folder / "weave" / "__init__.py").write_text(POISON, encoding="utf-8")
        shutil.copytree(SRC / "weave_node", folder / "weave_node")
        where = self.import_in([folder])
        self.assertTrue(Path(where).is_relative_to(folder / "weave_node"), where)

    def test_a_wb_weave_in_an_earlier_sys_path_entry(self):
        """W&B's `weave/` in a directory *before* the SDK's ``src``: the
        layout that gave `import weave.sdk` a `ModuleNotFoundError`."""
        folder = Path(tempfile.mkdtemp(prefix="weave-node-py-earlier-"))
        self.addCleanup(_remove, folder)
        (folder / "weave").mkdir()
        (folder / "weave" / "__init__.py").write_text(POISON, encoding="utf-8")
        where = self.import_in([folder, SRC])
        self.assertTrue(Path(where).is_relative_to(SRC / "weave_node"), where)


class PackageServiceWorkerTest(unittest.TestCase):
    """A package ``__init__.py`` component retains its service hooks."""

    def test_package_init_service_keeps_rpc_handler(self):
        folder = Path(tempfile.mkdtemp(prefix="weave-node-pkg-svc-"))
        self.addCleanup(_remove, folder)
        pkg = folder / "sample_pkg_svc"
        pkg.mkdir()
        (pkg / "__init__.py").write_text(
            "WEAVE_CONTRACTS = {'sample': '1.0'}\n"
            "def weave_rpc(method, params, cancelled, control):\n"
            "    return {'method': method, 'params': params}\n",
            encoding="utf-8",
        )
        in_buf = io.BytesIO()
        for header in (
            {"op": "rpc", "id": 1, "method": "sample.ping", "params": {"ok": True}},
            {"op": "bye"},
        ):
            wire.write_frame(in_buf, header)
        env = child_env(WEAVE_NODE_SERVICE="1")
        done = subprocess.run(
            [sys.executable, "-m", "weave_node.worker", str(pkg / "__init__.py")],
            input=in_buf.getvalue(),
            capture_output=True,
            timeout=30,
            env=env,
        )
        self.assertEqual(done.returncode, 0, done.stderr.decode("utf-8", "replace"))
        out_buf = io.BytesIO(done.stdout)
        headers = []
        while True:
            frame = wire.read_frame(out_buf)
            if frame is None:
                break
            headers.append(frame[0])
        self.assertTrue(any(h.get("op") == "hello" and h.get("contracts") == {"sample": "1.0"} for h in headers), headers)
        self.assertTrue(
            any(h.get("op") == "rpc_result" and h.get("id") == 1 and h.get("result") == {"method": "sample.ping", "params": {"ok": True}} for h in headers),
            headers,
        )


if __name__ == "__main__":
    unittest.main()
