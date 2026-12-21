# Copyright (c) 2026 opticsWolf
# SPDX-License-Identifier: AGPL-3.0-only

"""Check a pinned catalog and write its compatibility table to stdout."""

import subprocess
import sys
from pathlib import Path


if __name__ == "__main__":
    root = Path(__file__).resolve().parents[1]
    shipped = (root / "packaging" / "plugins.json").resolve()
    paths = [Path(value).resolve() for value in sys.argv[1:]]
    for path in paths or [shipped]:
        mode = ["--shipped"] if path == shipped else []
        subprocess.run(
            ["cargo", "run", "--quiet", "-p", "weave-plugin", "--bin", "weave-plugin-catalog", "--", *mode, str(path)],
            cwd=root,
            check=True,
        )
