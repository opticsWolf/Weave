# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Tests for ``weave._discovery.import_node_tree`` — the recursive scanner
that backs role-structured suites (``<feature>/nodes/`` alongside
``widgets/`` and ``functions/``).

The contract under test:
  * flat top-level modules ARE imported (small-feature case),
  * modules under any ``nodes/`` subpackage ARE imported (structured case),
  * modules under ``widgets/`` / ``functions/`` are NOT imported,
  * feature-root helper modules (not under ``nodes/``) are NOT imported,
  * a broken node module is reported, not fatal.

No Qt required.
"""

from __future__ import annotations

import os
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave._discovery import import_node_tree  # noqa: E402

_PKG = "wv_disc_fixture"

# relpath -> file body. Every importable body records itself in a sentinel
# module so we can assert exactly what got imported.
_TREE = {
    "__init__.py": "",
    "flat.py": "import wv_disc_sentinel as s; s.SEEN.add('flat')",
    "feat/__init__.py": "",
    "feat/helper.py": "import wv_disc_sentinel as s; s.SEEN.add('feat.helper')",
    "feat/nodes/__init__.py": "",
    "feat/nodes/deep.py": "import wv_disc_sentinel as s; s.SEEN.add('feat.nodes.deep')",
    "feat/widgets/__init__.py": "",
    "feat/widgets/w.py": "import wv_disc_sentinel as s; s.SEEN.add('feat.widgets.w')",
    "feat/functions/__init__.py": "",
    "feat/functions/fn.py": "import wv_disc_sentinel as s; s.SEEN.add('feat.functions.fn')",
    "broken/__init__.py": "",
    "broken/nodes/__init__.py": "",
    "broken/nodes/bad.py": "raise RuntimeError('boom')",
}


def _build_tree(root: str) -> None:
    for rel, body in _TREE.items():
        full = os.path.join(root, _PKG, *rel.split("/"))
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, "w", encoding="utf-8") as fh:
            fh.write(body)


def _run():
    import types
    import warnings

    with tempfile.TemporaryDirectory() as tmp:
        _build_tree(tmp)
        sentinel = types.ModuleType("wv_disc_sentinel")
        sentinel.SEEN = set()
        sys.modules["wv_disc_sentinel"] = sentinel
        sys.path.insert(0, tmp)
        try:
            import importlib
            importlib.import_module(_PKG)
            with warnings.catch_warnings():
                warnings.simplefilter("ignore")  # broken module warns loudly
                failures = import_node_tree(_PKG)
            seen = set(sentinel.SEEN)
        finally:
            sys.path.remove(tmp)
            for name in [m for m in sys.modules if m == _PKG or m.startswith(_PKG + ".")]:
                del sys.modules[name]
            del sys.modules["wv_disc_sentinel"]

    # imported: flat top-level module + module under nodes/
    assert "flat" in seen, seen
    assert "feat.nodes.deep" in seen, seen
    # NOT imported: widgets/, functions/, feature-root helper
    assert "feat.widgets.w" not in seen, seen
    assert "feat.functions.fn" not in seen, seen
    assert "feat.helper" not in seen, seen
    # broken node under nodes/ is reported, not raised
    assert any(k.endswith("broken.nodes.bad") for k in failures), failures


def test_import_node_tree_scopes_to_flat_and_nodes():
    _run()


if __name__ == "__main__":
    try:
        test_import_node_tree_scopes_to_flat_and_nodes()
    except AssertionError as e:
        print(f"FAIL: {e}", file=sys.stderr)
        sys.exit(1)
    print("OK: import_node_tree discovery test passed")
