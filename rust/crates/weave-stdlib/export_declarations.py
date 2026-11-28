# -*- coding: utf-8 -*-
"""Write the V6 standard library's declarations for ``weave-stdlib``.

The native nodes keep the V6 Python nodes' class names, ports, controls
and saved-state signatures exactly, so a ``.weave`` file saved by V6 loads
onto them. Their declarations are therefore taken from the Python
definitions, once, and committed under ``declarations/``; the crate embeds
them and ``tests/parity.rs`` holds each to ``weave_lint/node_state_manifest.json``.

Run from the repository root, with Weave's development environment::

    python rust/crates/weave-stdlib/export_declarations.py

It needs Weave's Python package and Qt (the V6 nodes import it). Only the
kinds in ``PORTED`` are written: a node is added there when its kernel is.
"""
from __future__ import annotations

import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.normpath(os.path.join(HERE, "..", "..", ".."))
OUT = os.path.join(HERE, "declarations")

# module (under weave.library) -> the classes ported from it.
PORTED: dict[str, tuple[str, ...]] = {
    "basic": ("IntInputNode", "FloatInputNode", "StringInputNode", "TextBoxInputNode",
              "BoolInputNode", "TextListNode"),
    "basic_converter": ("FloatToIntConverterNode",),
    "list_generators": ("IntRangeListNode", "FloatRangeListNode"),
    "multi_output": ("MultiFloatOutputNode", "MultiIntOutputNode", "MultiTextOutputNode",
                     "MultiBoolOutputNode"),
    "paths": ("FilePathInputNode", "FolderPathInputNode", "PathJoinNode", "PathSplitNode",
              "FileNameResolverNode", "PathResolverNode"),
    "advanced_paths": ("AdvancedPathNode",),
    "text_files": ("TextFileLoaderNode", "TextFileSaveNode"),
    "advanced_text_files": ("AdvancedTextLoaderNode", "AdvancedTextSaverNode"),
    "generic_display": ("GenericDisplayNode",),
    "type_adapter": ("TypeAdapterNode",),
    "markdown": ("MarkdownDisplayNode", "MarkdownInputNode", "MarkdownEditInputNode"),
    "code.nodes.code": ("CodeDisplayNode", "CodeInputNode", "CodeEditInputNode", "CodeDiffNode"),
    "file_keyword_search": ("FileKeywordSearchNode",),
    "file_tree": ("FileSelectorNode",),
    "folder_list": ("FolderListNode",),
    "file_permission.nodes.file_permission": ("FilePermissionNode",),
    "countdown_timer": ("CountdownTimerNode",),
    "long_task": ("LongRunningTaskNode",),
}


# Dynamic kinds -> structure-key values to record V6's facts and structure for
# (``structures.json``; ``tests/parity.rs`` holds the native hooks to them).
SAMPLES: dict[str, list[dict]] = {
    **{k: [{"count": 1}, {"count": 3}, {"count": "x"}, {"count": 99}, {"count": None}]
       for k in ("MultiFloatOutputNode", "MultiIntOutputNode", "MultiTextOutputNode",
                 "MultiBoolOutputNode")},
    **{k: [{"language": None}, {"language": "rust"}, {"language": "lib.rs"}, {"language": "JSON"},
           {"language": "nonsense"}]
       for k in ("CodeDisplayNode", "CodeInputNode", "CodeEditInputNode", "CodeDiffNode")},
    "TypeAdapterNode": [{"data_in": None}, {"data_in": 3}, {"data_in": 2.5}, {"data_in": "x"},
                        {"data_in": True}, {"data_in": [1, 2]}, {"data_in": {"a": 1}}],
}


def _structure_json(D, structure) -> dict:
    port = lambda p: {"name": p.name, "datatype": p.datatype, "description": p.description}
    return {
        "inputs": [port(p) for p in structure.inputs],
        "outputs": [port(p) for p in structure.outputs],
        "controls": [D.control_schema(c) for c in structure.controls],
    }


def export_structures(D, classes) -> dict:
    out = {}
    for kind, samples in SAMPLES.items():
        defn = getattr(classes[kind], "node_definition", None) or classes[kind]
        node = defn()
        rows = []
        for values in samples:
            facts = node.facts(dict(values))
            rows.append({"values": values, "facts": facts,
                         "structure": _structure_json(D, node.structure(facts))})
        out[kind] = rows
    # AdvancedPathNode: every mode it offers.
    defn = getattr(classes["AdvancedPathNode"], "node_definition", None) or classes["AdvancedPathNode"]
    node = defn()
    modes = [o["value"] for d in D.registered_declarations({"AdvancedPathNode": classes["AdvancedPathNode"]})
             for c in d["controls"] if c.get("name") == "mode" for o in c["options"]]
    out["AdvancedPathNode"] = []
    for mode in modes + ["nonsense"]:
        facts = node.facts({"mode": mode})
        out["AdvancedPathNode"].append({"values": {"mode": mode}, "facts": facts,
                                        "structure": _structure_json(D, node.structure(facts))})
    return out


#: Values for ``display_samples.json``: what V6's ``ValueConverter`` writes
#: for each (``tests/parity.rs`` holds ``GenericDisplayNode`` to it).
DISPLAY_SAMPLES = [
    None, True, False, 0, 7, -1234567, 0.0, 0.1, 123.456789, -2.5, 1e-5, 1e7, 999999.95, 1.0,
    float("nan"), float("inf"), "x", "", "a" * 5000, [], {}, [1, 2.0, "a"], [[1, 2], [3]],
    [[[1]]], {"a": 1, "b": [1, {"c": 2}]}, {"k": "line\nbreak"}, [None, None],
]
#: (dtype, shape, flat data) arrays for the same file.
ARRAY_SAMPLES = [
    ("float64", [2, 3], [0.0, 1.0, 2.5, -3.0, 1e8, 0.001]),
    ("int64", [3], [1, -2000, 3]),
    ("float64", [2, 1, 2], [0.0, 1.0, 2.0, 3.0]),
    ("bool", [2], [True, False]),
    ("float64", [0], []),
    ("float64", [3], [float("nan"), 1.0, 2.0]),
    ("int32", [12, 1], list(range(12))),
]


def export_display_samples() -> list:
    import numpy as np
    from weave.library.generic_display import ValueConverter

    rows = [{"value": v, "text": ValueConverter.convert(v)} for v in DISPLAY_SAMPLES]
    for dtype, shape, data in ARRAY_SAMPLES:
        arr = np.array(data, dtype=dtype).reshape(shape)
        rows.append({"array": {"dtype": dtype, "shape": shape, "data": data},
                     "text": ValueConverter.convert(arr)})
    return rows


def main() -> int:
    sys.path.insert(0, ROOT)
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication

    _app = QApplication.instance() or QApplication([])
    from weave.spec import declaration as D

    D.load_bundled()
    classes = D.registered_classes()
    os.makedirs(OUT, exist_ok=True)
    missing = []
    for module, names in PORTED.items():
        found = {}
        for name in names:
            cls = classes.get(name)
            if cls is None or not cls.__module__.endswith("weave.library." + module):
                missing.append(f"{module}.{name}")
                continue
            found[name] = cls
        decls = D.registered_declarations(found)
        decls.sort(key=lambda d: names.index(d["kind"]))
        path = os.path.join(OUT, module.split(".")[-1] + ".json")
        with open(path, "w", encoding="utf-8", newline="\n") as fh:
            json.dump(decls, fh, indent=1, ensure_ascii=False, sort_keys=True)
            fh.write("\n")
        print(f"{os.path.relpath(path, ROOT)}: {len(decls)} kind(s)")
    if missing:
        print("not found:", ", ".join(missing), file=sys.stderr)
        return 1
    path = os.path.join(OUT, "structures.json")
    with open(path, "w", encoding="utf-8", newline="\n") as fh:
        json.dump(export_structures(D, classes), fh, indent=1, ensure_ascii=False, sort_keys=True)
        fh.write("\n")
    print(f"{os.path.relpath(path, ROOT)}: dynamic samples")
    path = os.path.join(OUT, "display_samples.json")
    with open(path, "w", encoding="utf-8", newline="\n") as fh:
        # NaN and infinity as JSON's extension (serde_json reads neither).
        text = json.dumps(export_display_samples(), indent=1, ensure_ascii=False, sort_keys=True)
        fh.write(text.replace("NaN", '"__nan__"').replace("-Infinity", '"__-inf__"')
                 .replace("Infinity", '"__inf__"'))
        fh.write("\n")
    print(f"{os.path.relpath(path, ROOT)}: display samples")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
