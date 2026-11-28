"""Save a V6 session holding one of every weave.plugins.numpy and
weave.plugins.polars node (the weave-numpy and weave-polars kinds), a few
wires and edited values, for the native host's loader (tests/v6_suites.rs).

Run from the repository root, in an environment with PySide6, numpy,
polars and weave_rs:

    PYTHONPATH=. python rust/crates/weave-control/tests/fixtures/make_v6_suites_session.py \
        rust/crates/weave-control/tests/fixtures/v6_suites.weave
"""
import glob
import importlib
import json
import os
import sys
import time

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
os.environ["WEAVE_RUST_UNDO"] = "1"
os.environ["WEAVE_RUST_CANVAS"] = "1"

from PySide6.QtCore import QCoreApplication  # noqa: E402
from PySide6.QtWidgets import QApplication  # noqa: E402

app = QApplication.instance() or QApplication([])


def pump(seconds=0.5):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        QCoreApplication.processEvents()
        time.sleep(0.005)


from weave.canvas.core import Canvas  # noqa: E402
from weave.canvas.serializer import GraphSerializer  # noqa: E402
from weave.node.port_utils import ConnectionFactory  # noqa: E402
from weave.spec.registration import canvas_class  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))
RUST = os.path.join(HERE, "..", "..", "..", "..")
DECLS = [os.path.join(RUST, "crates", "weave-numpy", "declarations"),
         os.path.join(RUST, "plugins", "weave-polars", "declarations")]
kinds = []
for folder in DECLS:
    for path in sorted(glob.glob(os.path.join(folder, "*.json"))):
        data = json.load(open(path, encoding="utf-8"))
        if isinstance(data, list):
            kinds += [(d["module"], d["kind"]) for d in data if isinstance(d, dict) and "module" in d]

canvas = Canvas()
nodes = {}
for i, (module, kind) in enumerate(kinds):
    cls = getattr(importlib.import_module(module), kind)
    node = canvas_class(cls)()
    canvas.add_node(node, ((i % 8) * 320, (i // 8) * 260))
    nodes[kind] = node
pump()


def port(node, name, output):
    return next(p for p in (node.outputs if output else node.inputs) if p.name == name)


def wire(a, out, b, inp):
    ok = ConnectionFactory.create(canvas, port(nodes[a], out, True), port(nodes[b], inp, False))
    assert ok, (a, out, b, inp)


def edit(kind, name, value):
    nodes[kind]._widget_core.apply_port_value(name, value, user_edit=True)


edit("NumpySignalGeneratorNode", "signal_type", "square")
edit("NumpySignalGeneratorNode", "n_samples", 64)
edit("NumpyArithmeticNode", "op", "Multiply (A * B)")
edit("NumpyArithmeticNode", "B", 2.0)
edit("NumpyReductionNode", "op", "Max")
edit("NumpyRange1DNode", "stop", 5.0)
edit("PolarsExcelReaderNode", "has_header", False)
edit("PolarsExcelWriterNode", "sheet", "Results")
wire("NumpySignalGeneratorNode", "signal", "NumpyArithmeticNode", "A")
wire("NumpyArithmeticNode", "result", "NumpyReductionNode", "A")
wire("NumpyRange1DNode", "array", "NumpyBasicStatisticsNode", "A")
wire("NumpyRange1DNode", "array", "NumpyTableViewNode", "A")
wire("PolarsExcelReaderNode", "table", "PolarsTableViewNode", "table")
wire("PolarsExcelReaderNode", "table", "PolarsExcelWriterNode", "table")
pump(1.0)

text = GraphSerializer(canvas.undo_manager._get_registry_map()).serialize(canvas)
with open(sys.argv[1], "w", encoding="utf-8", newline="\n") as f:
    f.write(text)
print(len(kinds), "nodes ->", sys.argv[1])
