"""Save a V6 session holding one of every weave.library node (the
weave-stdlib kinds), a few wires and edited values, for the Rust loader.

Run from the repository root, in an environment with PySide6 and weave_rs:

    PYTHONPATH=. python rust/crates/weave-stdlib/tests/fixtures/make_v6_library_session.py \
        rust/crates/weave-stdlib/tests/fixtures/v6_library.weave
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

DECLS = sys.argv[2] if len(sys.argv) > 2 else os.path.join(os.path.dirname(__file__), "..", "..", "declarations")
kinds = []
for path in sorted(glob.glob(os.path.join(DECLS, "*.json"))):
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


edit("IntInputNode", "internal_value", 42)
edit("FloatInputNode", "internal_value", 2.5)
edit("TextBoxInputNode", "internal_value", "print('hi')")
edit("FloatToIntConverterNode", "method", "floor")
edit("AdvancedPathNode", "mode", "Split")
edit("MultiIntOutputNode", "count", 4)
wire("FloatInputNode", "value", "FloatToIntConverterNode", "val")
wire("FloatToIntConverterNode", "result", "GenericDisplayNode", "data")
wire("TextBoxInputNode", "text", "CodeDisplayNode", "code")
wire("FilePathInputNode", "path", "PathSplitNode", "path_in")
pump(1.0)

text = GraphSerializer(canvas.undo_manager._get_registry_map()).serialize(canvas)
with open(sys.argv[1], "w", encoding="utf-8", newline="\n") as f:
    f.write(text)
print(len(kinds), "nodes ->", sys.argv[1])
