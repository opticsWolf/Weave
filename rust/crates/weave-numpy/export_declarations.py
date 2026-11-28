# -*- coding: utf-8 -*-
"""Write the V6 NumPy suite's declarations for ``weave-numpy``.

As ``weave-stdlib/export_declarations.py``: the native nodes keep the V6
nodes' class names, ports, controls and saved-state signatures, so the
declarations are taken from the Python definitions once and committed
under ``declarations/``. With ``--samples``, it also records what V6
computes for the inputs in ``samples.py`` (``declarations/samples.json``),
which ``tests/parity.rs`` holds the native kernels to.

Run from the repository root, with Weave's development environment::

    python rust/crates/weave-numpy/export_declarations.py [--samples]
"""
from __future__ import annotations

import json
import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.normpath(os.path.join(HERE, "..", "..", ".."))
OUT = os.path.join(HERE, "declarations")
PACKAGE = "weave.plugins.numpy.nodes."


def jsonable(value):
    """*value* as JSON, arrays as ``{"__array__": {dtype, shape, data}}``
    and non-finite floats as ``"__nan__"`` / ``"__inf__"`` / ``"__-inf__"``."""
    import numpy as np

    if isinstance(value, np.ndarray):
        if np.iscomplexobj(value):
            data = [[jsonable(float(z.real)), jsonable(float(z.imag))] for z in value.ravel()]
        else:
            data = [jsonable(v) for v in value.ravel().tolist()]
        return {"__array__": {"dtype": str(value.dtype), "shape": list(value.shape), "data": data}}
    if isinstance(value, np.generic):
        return jsonable(value.item())
    if isinstance(value, complex):
        return {"__complex__": [jsonable(value.real), jsonable(value.imag)]}
    if isinstance(value, float):
        if math.isnan(value):
            return "__nan__"
        if math.isinf(value):
            return "__inf__" if value > 0 else "__-inf__"
        return value
    if isinstance(value, dict):
        return {str(k): jsonable(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [jsonable(v) for v in value]
    return value


def main() -> int:
    sys.path.insert(0, ROOT)
    sys.path.insert(0, HERE)
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication

    _app = QApplication.instance() or QApplication([])
    from weave.spec import declaration as D

    D.load_bundled()
    classes = {k: v for k, v in D.registered_classes().items() if v.__module__.startswith(PACKAGE)}
    os.makedirs(OUT, exist_ok=True)
    by_module: dict[str, dict] = {}
    for name, cls in classes.items():
        by_module.setdefault(cls.__module__[len(PACKAGE):], {})[name] = cls
    for module, found in sorted(by_module.items()):
        decls = D.registered_declarations(found)
        decls.sort(key=lambda d: d["kind"])
        path = os.path.join(OUT, module + ".json")
        with open(path, "w", encoding="utf-8", newline="\n") as fh:
            json.dump(decls, fh, indent=1, ensure_ascii=False, sort_keys=True)
            fh.write("\n")
        print(f"{os.path.relpath(path, ROOT)}: {len(decls)} kind(s)")

    import samples

    path = os.path.join(OUT, "structures.json")
    with open(path, "w", encoding="utf-8", newline="\n") as fh:
        json.dump(jsonable(samples.structures(classes, D)), fh, indent=1, ensure_ascii=False, sort_keys=True)
        fh.write("\n")
    print(f"{os.path.relpath(path, ROOT)}: dynamic samples")

    if "--samples" in sys.argv:
        rows = samples.record(classes, D)
        path = os.path.join(OUT, "samples.json")
        with open(path, "w", encoding="utf-8", newline="\n") as fh:
            json.dump(jsonable(rows), fh, indent=1, ensure_ascii=False, sort_keys=True)
            fh.write("\n")
        print(f"{os.path.relpath(path, ROOT)}: {len(rows)} sample(s)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
