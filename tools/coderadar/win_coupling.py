#!/usr/bin/env python3
"""How many GPUI functions can reach the whole WeaveWindow, per file and kind.

A function is window-coupled when it is a `WeaveWindow` method, takes a
`WeaveWindow` borrow as a parameter, or is a method of a struct whose fields
hold a `WeaveWindow` borrow (`struct X<'a> { w: &'a mut WeaveWindow }`).

The numbers are a guide, not a limit: they never stand in the way of a new
feature or function. A function that is given only the parts it needs (the
canvas, the dialog) is easier to change safely than one that is given the whole
window, so `--guide` warns when the count passes a guide value, with a hint on how
to follow up. It exits 0 either way. When a feature is better off with the
window, give it the window, and raise the guide value if it no longer fits.

Usage:
    python win_coupling.py <apps/weave-gpui/src dir> [--guide]
    python win_coupling.py --self-test
"""
from __future__ import annotations

import argparse
import os
import re
import sys
import tempfile

FN = re.compile(r"^\s*(?:pub(?:\([a-z]+\))?\s+)?(?:async\s+)?fn\s+([a-z_0-9]+)")
IMPL = re.compile(r"^impl(?:<[^>]*>)?\s+(?:[A-Za-z_:<>' ,]+\s+for\s+)?([A-Za-z_]+)")
STRUCT = re.compile(r"^\s*(?:pub(?:\([a-z]+\))?\s+)?struct\s+([A-Za-z_]+)(?:<[^>]*>)?\s*\{")
CARRIER_FIELD = re.compile(r"&('[a-z]+ )?(mut )?WeaveWindow\b")
PARAM = re.compile(r":\s*&('[a-z]+ )?(mut )?WeaveWindow\b")
CFG_TEST = re.compile(r"^\s*#\[cfg\(test\)\]")

KINDS = ("method", "param", "carrier", "free")


def read_rs_files(src_dir: str) -> dict[str, list[str]]:
    """Every `.rs` file in `src_dir`, as lines keyed by file name (sorted)."""
    texts: dict[str, list[str]] = {}
    for name in sorted(os.listdir(src_dir)):
        if not name.endswith(".rs"):
            continue
        with open(os.path.join(src_dir, name), encoding="utf-8") as f:
            texts[name] = f.read().split("\n")
    return texts


def find_carriers(texts: dict[str, list[str]]) -> set[str]:
    """Struct names with a field holding a `WeaveWindow` borrow."""
    carriers: set[str] = set()
    for lines in texts.values():
        cur = None
        for line in lines:
            m = STRUCT.match(line)
            if m:
                cur = m.group(1)
                continue
            if cur and line.strip().startswith("}"):
                cur = None
                continue
            if cur and CARRIER_FIELD.search(line):
                carriers.add(cur)
    return carriers


def collect_signature(lines: list[str], start: int) -> str:
    """A function signature, from its `fn` line to the first `{` or `;`."""
    sig: list[str] = []
    for j in range(start, min(start + 30, len(lines))):
        sig.append(lines[j])
        if "{" in lines[j] or lines[j].rstrip().endswith(";"):
            break
    return " ".join(sig)


def classify_function(impl: str | None, sig: str, carriers: set[str]) -> str:
    """Which coupling kind a function belongs to."""
    if impl == "WeaveWindow":
        return "method"
    if PARAM.search(sig):
        return "param"
    if impl in carriers:
        return "carrier"
    return "free"


def count_file(lines: list[str], carriers: set[str]) -> dict[str, int]:
    """The coupling counts of one file."""
    counts = {kind: 0 for kind in KINDS}
    impl = None
    in_tests = False
    for i, line in enumerate(lines):
        if CFG_TEST.match(line):
            in_tests = True
        if in_tests:
            continue
        m = IMPL.match(line)
        if m:
            impl = m.group(1)
            continue
        if line.startswith("}"):
            impl = None
        m = FN.match(line)
        if not m:
            continue
        sig = collect_signature(lines, i)
        counts[classify_function(impl, sig, carriers)] += 1
    return counts


def analyze(src_dir: str) -> dict:
    """Analyze `src_dir`, returning carriers, per-file counts, totals and sum."""
    texts = read_rs_files(src_dir)
    if not texts:
        raise RuntimeError(f"no .rs files found in {src_dir!r}; check the source directory path")
    carriers = find_carriers(texts)
    counts = {name: count_file(lines, carriers) for name, lines in texts.items()}
    total = {kind: 0 for kind in KINDS}
    for file_counts in counts.values():
        for kind in KINDS:
            total[kind] += file_counts[kind]
    if sum(total.values()) == 0:
        raise RuntimeError(f"no functions found in {src_dir!r}; check the source directory path")
    coupled = total["method"] + total["param"] + total["carrier"]
    return {
        "carriers": sorted(carriers),
        "counts": counts,
        "total": total,
        "coupled": coupled,
    }


def is_coupled(counts: dict[str, int]) -> bool:
    """Whether a file has any window-coupled function to show."""
    return bool(counts["method"] or counts["param"] or counts["carrier"])


def print_report(report: dict) -> None:
    """Print the report in the script's established table format."""
    print("structs carrying a WeaveWindow borrow:", report["carriers"])
    print(f"{'file':20s} {'WW method':>9s} {'WW param':>9s} {'carrier':>8s} {'other':>6s}")
    for name, counts in report["counts"].items():
        if is_coupled(counts):
            print(
                f"{name:20s} {counts['method']:9d} {counts['param']:9d} "
                f"{counts['carrier']:8d} {counts['free']:6d}"
            )
    total = report["total"]
    print(
        f"{'TOTAL':20s} {total['method']:9d} {total['param']:9d} "
        f"{total['carrier']:8d} {total['free']:6d}"
    )
    print("window-coupled functions:", report["coupled"])


def guide_notes(report: dict, guide_methods: int, guide_coupled: int) -> list[str]:
    """What a report has above the guide values, one note each."""
    notes = []
    if report["carriers"]:
        notes.append(f"structs that hold the whole window: {', '.join(report['carriers'])}")
    methods = report["total"]["method"]
    if methods > guide_methods:
        notes.append(f"{methods} WeaveWindow methods (guide value {guide_methods})")
    if report["coupled"] > guide_coupled:
        notes.append(
            f"{report['coupled']} functions can reach the whole window (guide value {guide_coupled})"
        )
    return notes


# What is above the guide now, kept for a later clean-up. Change it with the count.
KNOWN = (
    "Known: `canvas_focused` in lib.rs (26 December 2026) is the one that took the count to 76. "
    "Left for a later clean-up; it needs only the canvas's focus, not the whole window."
)

HINT = """\
Nothing is blocked: this is a reminder to look and decide what to do next.
  1. Keep it, if the feature really works on the whole window, and raise the
     guide value (the --guide-methods / --guide-coupled defaults).
  2. Give the new function only the parts it uses, as PluginParts does in
     apps/weave-gpui/src/plugin_work.rs.
  3. Free an older function from the window, in one of the files listed here."""


def follow_up(report: dict, notes: list[str]) -> str:
    """The warning's text: what is above the guide, where, and the choices."""
    coupled = {n: c["method"] + c["param"] + c["carrier"] for n, c in report["counts"].items()}
    most = sorted((n for n in coupled if coupled[n]), key=lambda n: (-coupled[n], n))[:5]
    where = ", ".join(f"{name} {coupled[name]}" for name in most)
    return "\n".join([*notes, f"Most are in: {where}.", KNOWN, HINT])


def print_warning(text: str) -> None:
    """Print the warning; on GitHub also as an annotation and in the summary."""
    if not os.environ.get("GITHUB_ACTIONS"):
        print(f"warning: {text}")
        return
    escaped = text.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
    print(f"::warning title=Window coupling is above its guide value::{escaped}")
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as f:
            f.write(f"### Window coupling is above its guide value\n\n```text\n{text}\n```\n")


SNIPPET_MIXED = """\
pub struct State<'a> {
    w: &'a mut WeaveWindow,
}

impl WeaveWindow {
    pub fn render(&mut self) {
        let x = 1;
    }
}

fn takes_window(w: &mut WeaveWindow) {
    let y = 2;
}

fn clean_helper() -> i32 {
    3
}

impl<'a> State<'a> {
    fn uses_carrier(&mut self) {
        let z = 4;
    }
}
"""

SNIPPET_TWO_METHODS = """\
impl WeaveWindow {
    pub fn first(&self) {
        let a = 1;
    }

    fn second(&mut self) {
        let b = 2;
    }
}
"""

SNIPPET_CLEAN = """\
pub fn helper(value: i32) -> i32 {
    value + 1
}
"""

EXPECTED_MIXED = {
    "carriers": ["State"],
    "counts": {
        "window.rs": {"method": 1, "param": 1, "carrier": 1, "free": 1},
    },
    "total": {"method": 1, "param": 1, "carrier": 1, "free": 1},
    "coupled": 3,
}

EXPECTED_CLEAN = {
    "carriers": [],
    "counts": {
        "lib.rs": {"method": 0, "param": 0, "carrier": 0, "free": 1},
    },
    "total": {"method": 0, "param": 0, "carrier": 0, "free": 1},
    "coupled": 0,
}


def analyze_snippet(files: dict[str, str]) -> dict:
    """Write synthetic `.rs` snippets to a temp dir and analyze them."""
    with tempfile.TemporaryDirectory() as tmp:
        for name, text in files.items():
            with open(os.path.join(tmp, name), "w", encoding="utf-8") as f:
                f.write(text)
        return analyze(tmp)


def check_guide_cases(mixed: dict, clean: dict) -> int:
    """Guide expectations over the synthetic reports; returns failure count."""
    methods = analyze_snippet({"window.rs": SNIPPET_TWO_METHODS})
    cases = [
        ("carrier", mixed, 75, 75, 1),
        ("methods", methods, 1, 75, 1),
        ("coupled", methods, 75, 1, 1),
        ("at-guide", methods, 2, 2, 0),
        ("clean", clean, 75, 75, 0),
    ]
    failures = 0
    for label, report, guide_methods, guide_coupled, expected in cases:
        got = len(guide_notes(report, guide_methods, guide_coupled))
        if got != expected:
            failures += 1
            print(f"self-test: guide {label}: expected {expected} note(s), got {got}")
    return failures


def rejects_snippet(files: dict[str, str]) -> bool:
    """Whether `analyze` refuses a directory with these synthetic files."""
    try:
        analyze_snippet(files)
    except RuntimeError:
        return True
    return False


def check_empty_cases() -> int:
    """Empty or function-less directories must fail rather than pass (N31)."""
    failures = 0
    for label, files in (("empty-dir", {}), ("no-functions", {"empty.rs": "pub struct Empty;\n"})):
        if not rejects_snippet(files):
            failures += 1
            print(f"self-test: {label} accepted instead of rejected")
    return failures


def self_test() -> int:
    """Check `analyze` and `--guide` against synthetic Rust snippets."""
    failures = 0
    mixed = analyze_snippet({"window.rs": SNIPPET_MIXED})
    if mixed != EXPECTED_MIXED:
        failures += 1
        print(f"self-test: mixed snippet: expected {EXPECTED_MIXED!r}, got {mixed!r}")
    clean = analyze_snippet({"lib.rs": SNIPPET_CLEAN})
    if clean != EXPECTED_CLEAN:
        failures += 1
        print(f"self-test: clean snippet: expected {EXPECTED_CLEAN!r}, got {clean!r}")
    failures += check_guide_cases(mixed, clean) + check_empty_cases()
    if failures:
        print(f"self-test: FAILED ({failures} check(s))")
        return 1
    print("self-test: analyze counts carrier structs, methods, params and clean helpers")
    print("self-test: --guide notes carriers and counts above the guide values; empty directories are errors")
    return 0


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    """The CLI's arguments."""
    ap = argparse.ArgumentParser(
        description="Count GPUI functions coupled to WeaveWindow, per file and kind."
    )
    ap.add_argument("src", nargs="?", help="the Rust source directory to scan")
    ap.add_argument("--guide", action="store_true", help="Warn above the guide values; exits 0")
    ap.add_argument(
        "--guide-methods",
        type=int,
        default=75,
        help="WeaveWindow methods above which --guide says so (default 75)",
    )
    ap.add_argument(
        "--guide-coupled",
        type=int,
        default=75,
        help="window-coupled functions above which --guide says so (default 75)",
    )
    ap.add_argument(
        "--self-test", action="store_true", help="Check analyze and --guide on synthetic snippets"
    )
    args = ap.parse_args(argv)
    if not args.self_test and not args.src:
        ap.error("src is required unless --self-test is given")
    return args


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.self_test:
        return self_test()
    try:
        report = analyze(args.src)
    except RuntimeError as err:
        print(f"win_coupling: {err}", file=sys.stderr)
        return 2
    print_report(report)
    if args.guide:
        notes = guide_notes(report, args.guide_methods, args.guide_coupled)
        if notes:
            print_warning(follow_up(report, notes))
    return 0


if __name__ == "__main__":
    sys.exit(main())
