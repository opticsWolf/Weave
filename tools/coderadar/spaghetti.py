#!/usr/bin/env python3
"""Reproducible cross-file CodeRadar structural audit (Plan 17 AM-31).

Usage:
    python spaghetti.py <repo_path> [--no-reindex] [--types TypeA,TypeB]
    python spaghetti.py --self-test
"""
from __future__ import annotations

import argparse
import collections
import json
import subprocess
import sys
from pathlib import Path
from typing import Dict, List, Set, Tuple

EXCLUDED_FRAGMENTS = (
    "/tests/",
    "\\tests\\",
    "fake-mcp-server.rs",
    "templates/c/",
    "templates\\c\\",
    "examples/",
    "examples\\",
)


def is_prod_file(path: str) -> bool:
    norm = path.replace("\\", "/")
    if any(frag.replace("\\", "/") in norm for frag in EXCLUDED_FRAGMENTS):
        return False
    if norm.startswith("tests/") or "/test_" in norm or norm.endswith("_test.rs"):
        return False
    return True


def run_coderadar(repo: Path, args: List[str]) -> str:
    cmd = ["coderadar", "-C", str(repo)] + args
    proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")
    if proc.returncode != 0:
        raise RuntimeError(f"coderadar failed ({proc.returncode}): {' '.join(cmd)}\n{proc.stderr}")
    return proc.stdout


def extract_json(text: str):
    for i, ch in enumerate(text):
        if ch in "[{":
            return json.loads(text[i:])
    return []


def tarjan_scc(adj: Dict[str, Set[str]]) -> List[List[str]]:
    index = 0
    indices: Dict[str, int] = {}
    lowlink: Dict[str, int] = {}
    stack: List[str] = []
    on_stack: Set[str] = set()
    sccs: List[List[str]] = []

    sys.setrecursionlimit(max(10000, len(adj) * 4 + 100))

    def strongconnect(v: str) -> None:
        nonlocal index
        indices[v] = index
        lowlink[v] = index
        index += 1
        stack.append(v)
        on_stack.add(v)
        for w in adj.get(v, ()):
            if w not in indices:
                strongconnect(w)
                lowlink[v] = min(lowlink[v], lowlink[w])
            elif w in on_stack:
                lowlink[v] = min(lowlink[v], indices[w])
        if lowlink[v] == indices[v]:
            comp: List[str] = []
            while True:
                w = stack.pop()
                on_stack.remove(w)
                comp.append(w)
                if w == v:
                    break
            if len(comp) >= 2:
                sccs.append(sorted(comp))

    for node in sorted(adj.keys()):
        if node not in indices:
            strongconnect(node)
    return sorted(sccs, key=lambda c: (-len(c), c[0]))


def filter_smells(smells: List[dict], rule_id: str) -> List[Tuple[str, str, str]]:
    """The prod smells of one rule, as `(file, entity, message)` rows (N15).

    CodeRadar's `get-smells --format json` names the rule in `rule_id` and the
    file inside a `file::entity` `entity_id`; there is no `kind`, `smell`,
    `file_path` or `file` key. Filtering on those matched nothing on every run,
    which read exactly like "no smells at all".
    """
    rows: List[Tuple[str, str, str]] = []
    for smell in smells:
        if smell.get("rule_id") != rule_id:
            continue
        path = str(smell.get("entity_id", "")).split("::", 1)[0]
        if not is_prod_file(path):
            continue
        rows.append((path, str(smell.get("entity_name", "")), str(smell.get("message", ""))))
    return rows


# Recorded `get-smells --format json` rows, one per case the filter must get
# right: a prod god class, a god class in a test file, and rows of other rules.
SMELL_SAMPLE: List[dict] = [
    {
        "rule_id": "god-class",
        "entity_id": "crates/weave-core/src/document.rs::Document",
        "severity": "Critical",
        "message": "Class 'Document' has WMC=118 and CBO=5 - likely God Class",
        "entity_name": "Document",
        "signals": {"wmc": 118.0, "cbo": 5.0},
    },
    {
        "rule_id": "god-class",
        "entity_id": "crates/weave-core/tests/document.rs::Document",
        "severity": "Critical",
        "message": "Class 'Document' has WMC=118 and CBO=5 - likely God Class",
        "entity_name": "Document",
        "signals": {"wmc": 118.0, "cbo": 5.0},
    },
    {
        "rule_id": "long-method",
        "entity_id": "crates/weave-core/src/document.rs::parse",
        "severity": "Medium",
        "message": "Method 'parse' is too long (LOC=90, Cyclomatic=10)",
        "entity_name": "parse",
        "signals": {"LOC": 90.0, "cyclomatic": 10.0},
    },
    {
        "rule_id": "brain-method",
        "entity_id": "apps/weave-gpui/src/lib.rs::WeaveWindow",
        "severity": "High",
        "message": "Class 'WeaveWindow' likely contains a Brain Method (Max Method Cyclomatic=15, WMC=120)",
        "entity_name": "WeaveWindow",
        "signals": {"max_method_cyclomatic": 15.0, "wmc": 120.0},
    },
]

# What `filter_smells` must make of `SMELL_SAMPLE`: the prod god class alone,
# the brain-method row under its own rule, and nothing else either way.
SMELL_EXPECTED: Dict[str, List[Tuple[str, str, str]]] = {
    "god-class": [
        (
            "crates/weave-core/src/document.rs",
            "Document",
            "Class 'Document' has WMC=118 and CBO=5 - likely God Class",
        )
    ],
    "brain-method": [
        (
            "apps/weave-gpui/src/lib.rs",
            "WeaveWindow",
            "Class 'WeaveWindow' likely contains a Brain Method (Max Method Cyclomatic=15, WMC=120)",
        )
    ],
}


def self_test() -> int:
    """Check the smell filter against recorded rows, so schema drift fails loudly.

    Without this, a CodeRadar that renames `rule_id` or reshapes `entity_id`
    turns the god-class and brain-method counts into silent zeroes.
    """
    failures = 0
    for rule_id, expected in SMELL_EXPECTED.items():
        got = filter_smells(SMELL_SAMPLE, rule_id)
        if got != expected:
            failures += 1
            print(f"self-test: {rule_id}: expected {expected!r}, got {got!r}")
        elif not got:
            failures += 1
            print(f"self-test: {rule_id}: nothing matched the recorded rows")
    if failures:
        print(f"self-test: FAILED ({failures} check(s))")
        return 1
    print("self-test: filter_smells matches the recorded smell rows")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("repo", type=Path, nargs="?", help="the repository to audit")
    ap.add_argument("--no-reindex", action="store_true")
    ap.add_argument("--types", default="", help="Comma-separated type names to print breakdown for")
    ap.add_argument(
        "--self-test", action="store_true", help="Check the smell filter against recorded rows"
    )
    args = ap.parse_args()

    if args.self_test:
        return self_test()
    if args.repo is None:
        ap.error("repo is required unless --self-test is given")

    repo = args.repo.resolve()
    if not args.no_reindex:
        run_coderadar(repo, ["reindex"])

    funcs = extract_json(run_coderadar(repo, ["query", "functions", "--format", "json"]))
    prod_funcs = [f for f in funcs if is_prod_file(f.get("file_path", ""))]

    # 1. Cross-file methods & WMC per type
    by_type: Dict[str, List[dict]] = collections.defaultdict(list)
    for f in prod_funcs:
        pc = f.get("parent_class") or ""
        if not pc:
            continue
        tname = pc.split("::")[-1]
        by_type[tname].append(f)

    type_rows: List[Tuple[int, int, int, str, Dict[str, int]]] = []
    for tname, flist in by_type.items():
        wmc = sum(int(f.get("complexity") or 1) for f in flist)
        per_file = collections.Counter(f["file_path"] for f in flist)
        type_rows.append((len(flist), wmc, len(per_file), tname, dict(per_file)))
    type_rows.sort(key=lambda r: (-r[0], -r[1]))

    print(f"=== Cross-file aggregate types ({repo.name}) ===")
    for count, wmc, nfiles, tname, per_file in type_rows[:15]:
        print(f"  {tname:28s} methods={count:3d}  WMC={wmc:4d}  files={nfiles}")

    wanted = [t.strip() for t in args.types.split(",") if t.strip()]
    if wanted:
        print("\n=== Requested type breakdowns ===")
        for t in wanted:
            flist = by_type.get(t, [])
            wmc = sum(int(f.get("complexity") or 1) for f in flist)
            per_file = collections.Counter(f["file_path"] for f in flist)
            print(f"  {t}: total_methods={len(flist)}, WMC={wmc}, files={len(per_file)}")
            for fp, cnt in sorted(per_file.items(), key=lambda kv: (-kv[1], kv[0])):
                print(f"    {cnt:3d}  {fp}")

    # 2. Top hub functions (fan-out >= 12, CC >= 8)
    hubs = []
    for f in prod_funcs:
        fo = int(f.get("callee_count") or 0)
        cc = int(f.get("complexity") or 1)
        if fo >= 12 and cc >= 8:
            hubs.append((fo, cc, int(f.get("line_count") or 0), f["id"]))
    hubs.sort(key=lambda r: (-r[0], -r[1]))
    print(f"\n=== Hub functions (fan-out >= 12 & CC >= 8): {len(hubs)} ===")
    for fo, cc, loc, fid in hubs[:15]:
        print(f"  fo={fo:2d}  CC={cc:2d}  LOC={loc:3d}  {fid}")

    # 3. File-level SCC cycles
    adj: Dict[str, Set[str]] = collections.defaultdict(set)
    for f in prod_funcs:
        src = f["file_path"].replace("\\", "/")
        for callee in f.get("callees") or []:
            if "::" not in callee or callee.startswith("external::"):
                continue
            dst = callee.split("::", 1)[0].replace("\\", "/")
            if dst != src and is_prod_file(dst):
                adj[src].add(dst)
                adj.setdefault(dst, set())
    sccs = tarjan_scc(adj)
    print(f"\n=== File-level SCC cycles (size >= 2): {len(sccs)} ===")
    for comp in sccs:
        print(f"  [{len(comp)}] {' <-> '.join(comp)}")

    # 4. Per-file god-class and brain-method smells
    smells = extract_json(run_coderadar(repo, ["get-smells", "--format", "json"]))
    if isinstance(smells, dict):
        smells = smells.get("smells") or smells.get("findings") or []
    for rule_id in ("god-class", "brain-method"):
        rows = filter_smells(smells, rule_id)
        print(f"\n=== Per-file {rule_id} smells (prod): {len(rows)} ===")
        for path, entity, message in rows[:20]:
            print(f"  {entity} @ {path} ({message})")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
