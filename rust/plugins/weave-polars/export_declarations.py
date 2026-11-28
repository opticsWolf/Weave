# -*- coding: utf-8 -*-
"""Write the V6 Polars suite's declarations for ``weave-polars``.

As ``weave-numpy/export_declarations.py``: the native nodes keep the V6
nodes' class names, ports, controls and saved-state signatures, so the
declarations are taken from the Python definitions once and committed
under ``declarations/``.

Run from the repository root, with Weave's development environment::

    python rust/plugins/weave-polars/export_declarations.py
"""
from __future__ import annotations

import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.normpath(os.path.join(HERE, "..", "..", ".."))
OUT = os.path.join(HERE, "declarations")
PACKAGE = "weave.plugins.polars.nodes."


def main() -> int:
    sys.path.insert(0, ROOT)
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
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
