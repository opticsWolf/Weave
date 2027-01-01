#!/usr/bin/env python3
"""Reproducible cross-file CodeRadar structural audit (Plan 17 AM-31).

Usage:
    python spaghetti.py <repo_path> [--no-reindex] [--types TypeA,TypeB]
                        [--gate [--baseline FILE]] [--write-baseline FILE]
    python spaghetti.py --self-test

`--gate` turns the audit into a verdict: a prod `god-class` smell or a
file-level call cycle makes it exit 1, so CI can fail on one. With
`--baseline`, only findings the file does not list fail, and so does a listed
one that is gone: the baseline may only shrink. `--write-baseline` records the
current findings. A plain audit still exits 0, however much it prints.
"""
from __future__ import annotations

import argparse
import collections
import json
import subprocess
import sys
from pathlib import Path
from typing import Dict, List, Optional, Set, Tuple

EXCLUDED_FRAGMENTS = (
    "/tests/",
    "\\tests\\",
    "fake-mcp-server.rs",
    "templates/c/",
    "templates\\c\\",
    "examples/",
    "examples\\",
)

# The rules `filter_smells` reports, in the order the audit prints them.
SMELL_RULES = ("god-class", "brain-method")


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


# The row schemas this audit reads. CodeRadar 0.17.1 stamps every JSON row
# with `schema_version: 1`; older releases stamp nothing, which is accepted.
SUPPORTED_SCHEMA_VERSIONS = (1,)


def check_schema_version(rows: List[dict], query: str) -> None:
    """Refuse rows stamped with a schema version this audit does not know (N30)."""
    seen = {row["schema_version"] for row in rows if "schema_version" in row}
    unknown = sorted(seen - set(SUPPORTED_SCHEMA_VERSIONS), key=repr)
    if unknown:
        raise RuntimeError(
            f"{query} rows carry schema_version {unknown!r}; this audit reads "
            f"{list(SUPPORTED_SCHEMA_VERSIONS)!r}, so CodeRadar's row schema changed"
        )


def validate_smell_schema(smells: List[dict]) -> None:
    """Refuse a `get-smells` payload we cannot read (N23).

    `filter_smells` needs `rule_id` and `entity_id`, and a real Weave or Silk
    repository never has zero smells: `extract_json` returns `[]` when
    CodeRadar prints no JSON. An empty payload, or a non-empty one in which
    not one row has both keys, means CodeRadar's output or schema moved.
    Raise instead of reporting 0 god classes, which reads as "no smells".
    """
    if not smells:
        raise RuntimeError("get-smells returned 0 rows; CodeRadar output may be empty or broken")
    rows = [row for row in smells if isinstance(row, dict)]
    if any("rule_id" in row and "entity_id" in row for row in rows):
        check_schema_version(rows, "get-smells")
        return
    keys = sorted(rows[0])[:8] if rows else []
    raise RuntimeError(
        f"get-smells rows carry neither 'rule_id' nor 'entity_id' ({len(smells)} row(s), "
        f"first row keys: {keys}); CodeRadar's smell schema changed"
    )


def validate_functions_schema(funcs: List[dict]) -> None:
    """Refuse a `query functions` payload we cannot audit (N27).

    `load_prod_functions` needs each row's `file_path`, and the reports read
    `id`. An empty payload (CodeRadar printed no JSON) or one in which not one
    row is a dict with both keys would silently print "0 cycles, 0 hubs" and
    exit 0. Raise instead, so the drift stops the run.
    """
    if not funcs:
        raise RuntimeError(
            "query functions returned 0 rows; CodeRadar output may be empty or broken"
        )
    rows = [row for row in funcs if isinstance(row, dict)]
    if any("file_path" in row and "id" in row for row in rows):
        check_schema_version(rows, "query functions")
        return
    keys = sorted(rows[0])[:8] if rows else []
    raise RuntimeError(
        f"query functions rows carry neither 'file_path' nor 'id' ({len(funcs)} row(s), "
        f"first row keys: {keys}); CodeRadar's function schema changed"
    )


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

# A recorded `query functions --format json` row, enough for the schema guard.
FUNC_SAMPLE: List[dict] = [
    {
        "id": "crates/weave-core/src/document.rs::Document::parse",
        "file_path": "crates/weave-core/src/document.rs",
        "parent_class": "Document",
        "complexity": 10,
        "callee_count": 3,
        "line_count": 90,
        "callees": ["crates/weave-core/src/document.rs::Document::new"],
    }
]

# Payloads `get-smells` cannot have produced: a zero-row payload, a foreign
# schema, a row with no `entity_id`, and a row with no `rule_id`. Each must
# fail validation, not filter down to zero rows.
SMELL_DRIFT_SAMPLES: List[List[dict]] = [
    [],
    [{"kind": "god-class", "file_path": "crates/weave-core/src/document.rs"}],
    [{"rule_id": "god-class", "entity_name": "Document", "message": "likely God Class"}],
    [{"entity_id": "crates/weave-core/src/document.rs::Document", "entity_name": "Document"}],
    [
        {
            "rule_id": "god-class",
            "entity_id": "crates/weave-core/src/document.rs::Document",
            "schema_version": 2,
        }
    ],
]

# Payloads `query functions` cannot have produced: an empty payload, a foreign
# schema, and rows missing `file_path` or `id`. Each must fail validation.
FUNC_DRIFT_SAMPLES: List[List[dict]] = [
    [],
    [{"kind": "function", "path": "crates/weave-core/src/document.rs"}],
    [{"file_path": "crates/weave-core/src/document.rs", "complexity": 1}],
    [{"id": "crates/weave-core/src/document.rs::Document::parse"}],
    ["not-a-dict-row"],
    [
        {
            "file_path": "crates/weave-core/src/document.rs",
            "id": "crates/weave-core/src/document.rs::Document::parse",
            "schema_version": 2,
        }
    ],
]


def rejects_smells(smells: List[dict]) -> bool:
    """Whether `validate_smell_schema` refuses `smells`."""
    try:
        validate_smell_schema(smells)
    except RuntimeError:
        return True
    return False


def rejects_functions(funcs: List[dict]) -> bool:
    """Whether `validate_functions_schema` refuses `funcs`."""
    try:
        validate_functions_schema(funcs)
    except RuntimeError:
        return True
    return False


def check_smell_filter() -> int:
    """The failures of the recorded-row cases (N15)."""
    failures = 0
    for rule_id, expected in SMELL_EXPECTED.items():
        got = filter_smells(SMELL_SAMPLE, rule_id)
        if got != expected:
            failures += 1
            print(f"self-test: {rule_id}: expected {expected!r}, got {got!r}")
        elif not got:
            failures += 1
            print(f"self-test: {rule_id}: nothing matched the recorded rows")
    return failures


def check_smell_schema() -> int:
    """The failures of the schema cases: drift refused, readable rows kept."""
    failures = 0
    for smells in SMELL_DRIFT_SAMPLES:
        if not rejects_smells(smells):
            failures += 1
            print(f"self-test: schema drift accepted: {smells!r}")
    if rejects_smells(SMELL_SAMPLE):
        failures += 1
        print("self-test: readable smell payload refused")
    return failures


def check_functions_schema() -> int:
    """The failures of the function schema cases: drift refused, rows kept."""
    failures = 0
    for funcs in FUNC_DRIFT_SAMPLES:
        if not rejects_functions(funcs):
            failures += 1
            print(f"self-test: function schema drift accepted: {funcs!r}")
    if rejects_functions(FUNC_SAMPLE):
        failures += 1
        print("self-test: readable function payload refused")
    return failures


def check_group_by_type() -> int:
    """Generic type names like `NodeRef<'a>` group under their bare name (N32)."""
    sample = [
        {"file_path": "crates/weave-core/src/engine/node_ref.rs", "parent_class": "NodeRef<'a>"},
        {"file_path": "crates/weave-view/src/canvas.rs", "parent_class": "canvas::CanvasView<C>"},
    ]
    grouped = group_by_type(sample)
    failures = 0
    for name in ("NodeRef", "CanvasView"):
        if len(grouped.get(name, [])) != 1:
            failures += 1
            print(f"self-test: group_by_type missed generic type {name!r}: {list(grouped.keys())!r}")
    return failures


def self_test() -> int:
    """Check the smell filter and schema guards against recorded rows.

    Without this, a CodeRadar that renames `rule_id` or reshapes `entity_id`,
    or returns an empty payload for either query, turns the counts into silent
    zeroes.
    """
    failures = (
        check_smell_filter()
        + check_smell_schema()
        + check_functions_schema()
        + check_group_by_type()
        + check_baseline()
    )
    if failures:
        print(f"self-test: FAILED ({failures} check(s))")
        return 1
    print("self-test: filter_smells matches the recorded smell rows")
    print("self-test: validate_smell_schema refuses empty and malformed payloads")
    print("self-test: validate_functions_schema refuses empty and malformed payloads")
    print("self-test: group_by_type strips generic parameters for --types lookup")
    print("self-test: baseline_problems refuses new findings and stale entries")
    return 0


def load_prod_functions(repo: Path) -> List[dict]:
    """The repository's prod functions, as `query functions` records them."""
    funcs = extract_json(run_coderadar(repo, ["query", "functions", "--format", "json"]))
    validate_functions_schema(funcs)
    return [f for f in funcs if is_prod_file(f.get("file_path", ""))]


def group_by_type(funcs: List[dict]) -> Dict[str, List[dict]]:
    """Each type's methods, keyed by the type's bare name (without `<...>`)."""
    by_type: Dict[str, List[dict]] = collections.defaultdict(list)
    for f in funcs:
        parent = f.get("parent_class") or ""
        if not parent:
            continue
        bare = parent.split("::")[-1].split("<", 1)[0]
        by_type[bare].append(f)
    return by_type


def print_type_summary(repo_name: str, by_type: Dict[str, List[dict]]) -> None:
    """The cross-file aggregate types, widest first."""
    rows: List[Tuple[int, int, int, str, Dict[str, int]]] = []
    for tname, flist in by_type.items():
        wmc = sum(int(f.get("complexity") or 1) for f in flist)
        per_file = collections.Counter(f["file_path"] for f in flist)
        rows.append((len(flist), wmc, len(per_file), tname, dict(per_file)))
    rows.sort(key=lambda r: (-r[0], -r[1]))
    print(f"=== Cross-file aggregate types ({repo_name}) ===")
    for count, wmc, nfiles, tname, _per_file in rows[:15]:
        print(f"  {tname:28s} methods={count:3d}  WMC={wmc:4d}  files={nfiles}")


def parse_types(types: str) -> List[str]:
    """The `--types` names, split and trimmed."""
    return [t.strip() for t in types.split(",") if t.strip()]


def print_type_breakdowns(wanted: List[str], by_type: Dict[str, List[dict]]) -> None:
    """One `--types` type's methods per file, if any were asked for."""
    if not wanted:
        return
    print("\n=== Requested type breakdowns ===")
    for t in wanted:
        flist = by_type.get(t, [])
        wmc = sum(int(f.get("complexity") or 1) for f in flist)
        per_file = collections.Counter(f["file_path"] for f in flist)
        print(f"  {t}: total_methods={len(flist)}, WMC={wmc}, files={len(per_file)}")
        for fp, cnt in sorted(per_file.items(), key=lambda kv: (-kv[1], kv[0])):
            print(f"    {cnt:3d}  {fp}")


def print_hubs(funcs: List[dict]) -> None:
    """The top hub functions: fan-out >= 12 and CC >= 8."""
    hubs: List[Tuple[int, int, int, str]] = []
    for f in funcs:
        fanout = int(f.get("callee_count") or 0)
        cc = int(f.get("complexity") or 1)
        if fanout >= 12 and cc >= 8:
            hubs.append((fanout, cc, int(f.get("line_count") or 0), f["id"]))
    hubs.sort(key=lambda r: (-r[0], -r[1]))
    print(f"\n=== Hub functions (fan-out >= 12 & CC >= 8): {len(hubs)} ===")
    for fanout, cc, loc, fid in hubs[:15]:
        print(f"  fo={fanout:2d}  CC={cc:2d}  LOC={loc:3d}  {fid}")


def compute_sccs(funcs: List[dict]) -> List[List[str]]:
    """The file-level call cycles among prod files."""
    adj: Dict[str, Set[str]] = collections.defaultdict(set)
    for f in funcs:
        src = f["file_path"].replace("\\", "/")
        for callee in f.get("callees") or []:
            if "::" not in callee or callee.startswith("external::"):
                continue
            dst = callee.split("::", 1)[0].replace("\\", "/")
            if dst != src and is_prod_file(dst):
                adj[src].add(dst)
                adj.setdefault(dst, set())
    return tarjan_scc(adj)


def print_sccs(sccs: List[List[str]]) -> None:
    """The file-level cycles found, widest first."""
    print(f"\n=== File-level SCC cycles (size >= 2): {len(sccs)} ===")
    for comp in sccs:
        print(f"  [{len(comp)}] {' <-> '.join(comp)}")


def load_smells(repo: Path) -> List[dict]:
    """The repository's smells, refusing a payload the filter cannot read."""
    smells = extract_json(run_coderadar(repo, ["get-smells", "--format", "json"]))
    if isinstance(smells, dict):
        smells = smells.get("smells") or smells.get("findings") or []
    validate_smell_schema(smells)
    return smells


def print_smells(smells: List[dict], rule_id: str) -> List[Tuple[str, str, str]]:
    """One rule's prod rows, printed and returned for `--gate`."""
    rows = filter_smells(smells, rule_id)
    print(f"\n=== Per-file {rule_id} smells (prod): {len(rows)} ===")
    for path, entity, message in rows[:20]:
        print(f"  {entity} @ {path} ({message})")
    return rows


def load_and_print_smells(repo: Path) -> Dict[str, List[Tuple[str, str, str]]]:
    """Both prod smell sections, as the rows each rule found."""
    smells = load_smells(repo)
    found: Dict[str, List[Tuple[str, str, str]]] = {}
    for rule_id in SMELL_RULES:
        found[rule_id] = print_smells(smells, rule_id)
    return found


def parse_args(argv: Optional[List[str]] = None) -> argparse.Namespace:
    """The audit's command line."""
    ap = argparse.ArgumentParser()
    ap.add_argument("repo", type=Path, nargs="?", help="the repository to audit")
    ap.add_argument("--no-reindex", action="store_true")
    ap.add_argument("--types", default="", help="Comma-separated type names to print breakdown for")
    ap.add_argument(
        "--self-test", action="store_true", help="Check the smell filter against recorded rows"
    )
    ap.add_argument(
        "--gate",
        action="store_true",
        help="Exit 1 on a prod god-class smell or a file-level call cycle",
    )
    ap.add_argument(
        "--baseline",
        type=Path,
        help="With --gate: allow only the findings this file lists, and fail on fixed ones still listed",
    )
    ap.add_argument(
        "--write-baseline",
        type=Path,
        help="Write the current god classes and cycles to this file and exit 0",
    )
    args = ap.parse_args(argv)
    if args.repo is None and not args.self_test:
        ap.error("repo is required unless --self-test is given")
    return args


def report_drift(error: RuntimeError) -> int:
    """Print a schema-drift error to stderr and return the drift exit code."""
    print(f"spaghetti: {error}", file=sys.stderr)
    return 2


def gate_fails(found: Dict[str, List[Tuple[str, str, str]]], sccs: List[List[str]]) -> bool:
    """Whether `--gate` without a baseline should reject these findings."""
    return bool(found.get("god-class") or sccs)


def baseline_of(found: Dict[str, List[Tuple[str, str, str]]], sccs: List[List[str]]) -> dict:
    """The findings as a baseline document: god classes as `file::Type`, cycles as sorted files."""
    return {
        "god_classes": sorted({f"{path}::{entity}" for path, entity, _ in found.get("god-class", [])}),
        "cycles": sorted(sorted(comp) for comp in sccs),
    }


def with_remarks(current: dict, path: Path) -> dict:
    """*current* with the `review_later` remarks of the file at *path* whose class is still listed."""
    try:
        remarks = json.loads(path.read_text(encoding="utf-8")).get("review_later", {})
    except (OSError, ValueError):
        remarks = {}
    kept = {name: why for name, why in remarks.items() if name in current["god_classes"]}
    return {"review_later": kept, **current} if kept else current


def baseline_problems(current: dict, baseline: dict) -> List[str]:
    """What breaks the ratchet: anything new, and anything fixed but still listed.

    The baseline may only shrink. A new god class or a cycle the baseline does
    not list fails. So does a listed entry that is gone or has changed, so the
    file is tightened as soon as something is fixed (`--write-baseline`).
    """
    problems: List[str] = []
    old_gods, new_gods = set(baseline.get("god_classes", [])), set(current["god_classes"])
    old_cycles = {tuple(c) for c in baseline.get("cycles", [])}
    new_cycles = {tuple(c) for c in current["cycles"]}
    problems += [f"new god class: {g}" for g in sorted(new_gods - old_gods)]
    problems += [f"new or grown cycle: {' <-> '.join(c)}" for c in sorted(new_cycles - old_cycles)]
    problems += [f"fixed, remove from baseline: god class {g}" for g in sorted(old_gods - new_gods)]
    problems += [
        f"fixed or shrunk, remove from baseline: cycle {' <-> '.join(c)}"
        for c in sorted(old_cycles - new_cycles)
    ]
    return problems


def check_baseline() -> int:
    """The failures of the ratchet cases: equal passes, new and fixed both fail."""
    base = {"god_classes": ["a.rs::A"], "cycles": [["a.rs", "b.rs"]]}
    cases = [
        (base, 0),
        ({"god_classes": ["a.rs::A", "c.rs::C"], "cycles": [["a.rs", "b.rs"]]}, 1),
        ({"god_classes": ["a.rs::A"], "cycles": [["a.rs", "b.rs", "c.rs"]]}, 2),
        ({"god_classes": [], "cycles": [["a.rs", "b.rs"]]}, 1),
        ({"god_classes": ["a.rs::A"], "cycles": []}, 1),
    ]
    failures = 0
    for current, expected in cases:
        got = baseline_problems(current, base)
        if len(got) != expected:
            failures += 1
            print(f"self-test: baseline {current!r}: expected {expected} problem(s), got {got!r}")
    return failures


def main(argv: Optional[List[str]] = None) -> int:
    args = parse_args(argv)
    if args.self_test:
        return self_test()

    repo = args.repo.resolve()
    if not args.no_reindex:
        run_coderadar(repo, ["reindex"])
    try:
        prod_funcs = load_prod_functions(repo)
    except RuntimeError as drift:
        return report_drift(drift)
    by_type = group_by_type(prod_funcs)
    print_type_summary(repo.name, by_type)
    print_type_breakdowns(parse_types(args.types), by_type)
    print_hubs(prod_funcs)
    sccs = compute_sccs(prod_funcs)
    print_sccs(sccs)
    try:
        found = load_and_print_smells(repo)
    except RuntimeError as drift:
        return report_drift(drift)
    current = baseline_of(found, sccs)
    if args.write_baseline:
        current = with_remarks(current, args.write_baseline)
        args.write_baseline.write_text(json.dumps(current, indent=2) + "\n", encoding="utf-8")
        print(f"\nbaseline written: {args.write_baseline}")
        return 0
    if not args.gate:
        return 0
    if args.baseline:
        try:
            baseline = json.loads(args.baseline.read_text(encoding="utf-8"))
        except (OSError, ValueError) as err:
            print(f"spaghetti: cannot read baseline {args.baseline}: {err}", file=sys.stderr)
            return 2
        problems = baseline_problems(current, baseline)
        print(f"\n=== Baseline {args.baseline}: {len(problems)} problem(s) ===")
        for problem in problems:
            print(f"  {problem}")
        if problems:
            print("  fix the new finding, or after a fix rerun with --write-baseline")
        return 1 if problems else 0
    if gate_fails(found, sccs):
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
