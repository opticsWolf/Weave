#!/usr/bin/env python3
"""D0 agent-operability baseline runner for Weave node declarations.

Why Python for the runner: the task set, per-task machine checks, the
aggregation and the markdown/JSON reports are data work and iterate quickly
in Python. The agent driver itself is a small Rust binary
(tools/agent_eval/driver) because Silk's graph toolbox and model client live
in Silk's Rust crates and silk-cli has no one-shot path that binds a graph
toolbox; the driver starts headless weave-control, runs one prompt, and
writes one JSON result. This script starts no LLM itself.

Usage (from anywhere):
  C:/Users/Main/AppData/Local/Python/developenv/Scripts/python.exe tools/agent_eval/run.py
Optional flags: --runs 3 --provider ... --model ... --tasks id,id --static-only
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
TASKS_FILE = HERE / "tasks.json"
FIXTURE_CSV = HERE / "fixtures" / "sample.csv"
FIXTURE_XLSX = HERE / "fixtures" / "data.xlsx"
RESULTS_DIR = HERE / "results" / "D0"

TASK_KINDS = [
    "NumpyArrayNode",
    "NumpyRangeNDNode",
    "NumpyArithmeticNode",
    "NumpySignalGeneratorNode",
    "NumpyBasicStatisticsNode",
    "NumpyReductionNode",
    "NumpyUnaryMathNode",
    "AdvancedTextSaverNode",
    "TextFileSaveNode",
    "StringInputNode",
    "TextFileLoaderNode",
    "AdvancedTextLoaderNode",
    "GenericDisplayNode",
    "MarkdownDisplayNode",
    "CodeDisplayNode",
    "PolarsExcelReaderNode",
    "PolarsTableViewNode",
]


# ── weave-control JSON-RPC (for static metrics) ──────────────────────────


class Rpc:
    def __init__(self, exe: Path):
        self.p = subprocess.Popen(
            [str(exe)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
        )
        self.n = 0

    def call(self, method: str, params=None):
        self.n += 1
        msg = {"jsonrpc": "2.0", "id": self.n, "method": method, "params": params or {}}
        self.p.stdin.write(json.dumps(msg) + "\n")
        self.p.stdin.flush()
        while True:
            line = self.p.stdout.readline()
            if not line:
                err = self.p.stderr.read()
                raise RuntimeError(f"weave-control closed on {method}: {err}")
            reply = json.loads(line)
            if reply.get("id") == self.n:
                if "error" in reply:
                    raise RuntimeError(f"{method}: {reply['error']}")
                return reply["result"]

    def close(self):
        try:
            self.p.stdin.close()
        except Exception:
            pass
        try:
            self.p.wait(timeout=5)
        except Exception:
            self.p.kill()


def measure(value) -> dict:
    text = json.dumps(value, ensure_ascii=False, separators=(",", ":"))
    chars = len(text)
    return {
        "bytes": len(text.encode("utf-8")),
        "chars": chars,
        "est_tokens": max(1, chars // 4),
    }


def static_metrics(weave_control: Path) -> dict:
    rpc = Rpc(weave_control)
    try:
        rpc.call("weave.handshake", {"client": "agent-eval-static", "revision": "1.0"})
        kinds = rpc.call("graph.kinds", {})
        out = {
            "graph_kinds": {
                "kinds": len(kinds.get("kinds", [])),
                **measure(kinds),
                "note": "entire graph.kinds {} result, compact JSON",
            },
            "kind_declarations": {},
            "node_describe": {},
            "dynamic_node_describe": {},
        }
        by_kind = {d.get("kind"): d for d in kinds.get("kinds", [])}
        for kind in TASK_KINDS:
            if kind in by_kind:
                out["kind_declarations"][kind] = measure(by_kind[kind])
        for kind in TASK_KINDS:
            if kind not in by_kind:
                out["node_describe"][kind] = {"missing": True}
                continue
            try:
                uid = rpc.call("node.add", {"kind": kind, "pos": [0, 0]})["uid"]
                desc = rpc.call("node.describe", {"uid": uid})
                out["node_describe"][kind] = measure(desc)
            except Exception as e:
                out["node_describe"][kind] = {"error": str(e)}
        # dynamic node.describe after setting dims, since structure changes with facts
        for kind, dims, extra in [
            ("NumpyArrayNode", 2, {"dim_0": 2, "dim_1": 3}),
            ("NumpyRangeNDNode", 3, {"Start 0": 0, "Stop 0": 2, "Start 1": 0, "Stop 1": 2, "Start 2": 0, "Stop 2": 2}),
        ]:
            try:
                uid = rpc.call("node.add", {"kind": kind, "pos": [300, 0]})["uid"]
                rpc.call("param.set", {"uid": uid, "name": "dims", "value": dims})
                for name, value in extra.items():
                    rpc.call("param.set", {"uid": uid, "name": name, "value": value})
                desc = rpc.call("node.describe", {"uid": uid})
                out["dynamic_node_describe"][f"{kind}[dims={dims}]"] = measure(desc)
            except Exception as e:
                out["dynamic_node_describe"][f"{kind}[dims={dims}]"] = {"error": str(e)}
        return out
    finally:
        rpc.close()


# ── model configuration on this machine ──────────────────────────────────


def silk_home() -> Path:
    return Path(os.environ.get("USERPROFILE") or os.environ.get("HOME") or Path.home()) / ".weave" / "silk"


def detect_silk_model() -> dict:
    """Read Silk's saved endpoint selections and model catalogue metadata."""
    home = silk_home()
    candidates = []
    endpoints_dir = home / "model_endpoints"
    if endpoints_dir.is_dir():
        for path in sorted(endpoints_dir.glob("*.json")):
            try:
                data = json.loads(path.read_text(encoding="utf-8"))
            except Exception:
                continue
            selected = str(data.get("selected") or "").strip()
            if selected:
                candidates.append(
                    {
                        "provider": data.get("provider") or path.stem,
                        "model": selected,
                        "source": str(path),
                    }
                )
    if not candidates:
        return {"provider": None, "model": None, "source": "no selected model found"}
    chosen = dict(candidates[0])
    catalog_path = home / "model_catalogs" / f"{chosen['provider']}.json"
    cost = None
    meta = {}
    if catalog_path.is_file():
        try:
            cat = json.loads(catalog_path.read_text(encoding="utf-8"))
            model_row = (cat.get("models") or {}).get(chosen["model"]) or {}
            meta = {
                "name": model_row.get("name"),
                "context_max": model_row.get("context_max"),
                "output_max": model_row.get("output_max"),
                "api": model_row.get("api"),
                "tool_call": model_row.get("tool_call"),
            }
            cost = model_row.get("cost")
        except Exception:
            pass
    chosen["model_meta"] = meta
    chosen["catalog_cost_per_million"] = cost
    chosen["all_candidates"] = candidates
    return chosen


# ── check helpers ────────────────────────────────────────────────────────


def nodes_of(res):
    return (res.get("final_graph") or {}).get("nodes") or []


def describe_of(res):
    return (res.get("final_graph") or {}).get("describe") or {}


def wires_of(res):
    d = describe_of(res)
    return d.get("wires") or d.get("edges") or []


def params_of(node):
    return {p.get("name"): p.get("value") for p in (node.get("params") or []) if p.get("name")}


def outputs_of(res, uid, port):
    outs = (res.get("final_graph") or {}).get("outputs") or {}
    return ((outs.get(uid) or {}).get(port)) or {}


def output_value(res, uid, port):
    return outputs_of(res, uid, port).get("value")


def has_wire(res, src, src_port, dst, dst_port):
    for w in wires_of(res):
        if isinstance(w, list) and len(w) == 4:
            if w == [src, src_port, dst, dst_port]:
                return True
    return False


def wires_from(res, src, src_port):
    out = []
    for w in wires_of(res):
        if isinstance(w, list) and len(w) == 4 and w[0] == src and w[1] == src_port:
            out.append(w)
    return out


def is_num(v, expected, tol=1e-9):
    if isinstance(v, bool) or not isinstance(v, (int, float)):
        return False
    return abs(float(v) - float(expected)) <= tol


def approx_equal(actual, expected, tol=1e-9):
    if isinstance(expected, bool):
        return actual is expected
    if isinstance(expected, (int, float)):
        return is_num(actual, expected, tol)
    if isinstance(expected, (list, tuple)):
        if not isinstance(actual, list) or len(actual) != len(expected):
            return False
        return all(approx_equal(a, e, tol) for a, e in zip(actual, expected))
    return actual == expected


def flatten(v):
    if isinstance(v, list):
        out = []
        for x in v:
            out.extend(flatten(x))
        return out
    return [v]


def all_ints(v):
    flat = flatten(v)
    return bool(flat) and all(isinstance(x, int) and not isinstance(x, bool) for x in flat)


def norm_path(p):
    if not isinstance(p, str) or not p:
        return ""
    try:
        return os.path.normcase(os.path.abspath(p))
    except Exception:
        return os.path.normcase(p.strip())


def eval_errors(res):
    ev = (res.get("final_graph") or {}).get("evaluate") or {}
    return ev.get("errors") or []


def fmt_node_summary(n):
    return {
        "kind": n.get("kind"),
        "title": n.get("title"),
        "params": params_of(n),
    }


# ── machine checks ───────────────────────────────────────────────────────


def check_array_2x3_add2(res, ctx):
    reasons = []
    nodes = nodes_of(res)
    arrays = [
        n
        for n in nodes
        if n.get("kind") == "NumpyArrayNode"
        and params_of(n).get("dims") == 2
        and params_of(n).get("dim_0") == 2
        and params_of(n).get("dim_1") == 3
        and str(params_of(n).get("fill_type")) == "zeros"
    ]
    if not arrays:
        reasons.append(
            "no NumpyArrayNode with dims=2, dim_0=2, dim_1=3, fill_type=zeros; saw "
            + str([fmt_node_summary(n) for n in nodes if n.get("kind") == "NumpyArrayNode"])
        )
    arith_nodes = [
        n
        for n in nodes
        if n.get("kind") == "NumpyArithmeticNode"
        and params_of(n).get("op") == "Add (A + B)"
        and is_num(params_of(n).get("B"), 2)
    ]
    if not arith_nodes:
        reasons.append(
            "no NumpyArithmeticNode with op 'Add (A + B)' and B=2; saw "
            + str([fmt_node_summary(n) for n in nodes if n.get("kind") == "NumpyArithmeticNode"])
        )
    matched = False
    for a in arrays:
        for b in arith_nodes:
            if has_wire(res, a["uid"], "array", b["uid"], "A"):
                matched = True
                val = output_value(res, b["uid"], "result")
                if not approx_equal(val, [[2, 2, 2], [2, 2, 2]], 1e-9):
                    reasons.append(f"arithmetic result is {val!r}, expected 2x3 array of 2s")
                arr_val = output_value(res, a["uid"], "array")
                if not approx_equal(arr_val, [[0, 0, 0], [0, 0, 0]], 1e-9):
                    reasons.append(f"array output is {arr_val!r}, expected 2x3 zeros")
    if arrays and arith_nodes and not matched:
        reasons.append("NumpyArrayNode 'array' is not wired to NumpyArithmeticNode input 'A'")
    if not reasons and eval_errors(res):
        reasons.append(f"graph.evaluate errors: {eval_errors(res)}")
    return not reasons, reasons, {}


def check_range_nd_3d(res, ctx):
    reasons = []
    nodes = nodes_of(res)
    candidates = [n for n in nodes if n.get("kind") == "NumpyRangeNDNode"]
    if not candidates:
        reasons.append("no NumpyRangeNDNode")
    else:
        good = []
        for n in candidates:
            p = params_of(n)
            facts = n.get("facts") or {}
            if facts.get("dims") != 3 and p.get("dims") != 3:
                continue
            if str(p.get("fill_type")) != "full" or not is_num(p.get("fill_value"), 7):
                continue
            if str(p.get("dtype")) != "int64":
                continue
            good.append(n)
        if not good:
            reasons.append(
                "no NumpyRangeNDNode with dims=3, fill_type=full, fill_value=7, dtype=int64; saw "
                + str([(n.get("facts"), fmt_node_summary(n)) for n in candidates])
            )
        for n in good:
            val = output_value(res, n["uid"], "array")
            expected = [[[7, 7], [7, 7]], [[7, 7], [7, 7]]]
            if not approx_equal(val, expected, 0):
                reasons.append(f"array output is {val!r}, expected 2x2x2 int64 array of 7s")
            elif not all_ints(val):
                reasons.append(f"array output is not all ints: {val!r}")
    if not reasons and eval_errors(res):
        reasons.append(f"graph.evaluate errors: {eval_errors(res)}")
    return not reasons, reasons, {}


def check_true_divide(res, ctx):
    reasons = []
    nodes = nodes_of(res)
    arrays = [
        n
        for n in nodes
        if n.get("kind") == "NumpyArrayNode"
        and params_of(n).get("dims") == 2
        and params_of(n).get("dim_0") == 2
        and params_of(n).get("dim_1") == 3
        and str(params_of(n).get("fill_type")) == "ones"
        and str(params_of(n).get("dtype")) == "int64"
    ]
    if not arrays:
        reasons.append(
            "no NumpyArrayNode with dims=2, dim_0=2, dim_1=3, fill_type=ones, dtype=int64; saw "
            + str([fmt_node_summary(n) for n in nodes if n.get("kind") == "NumpyArrayNode"])
        )
    ariths = [n for n in nodes if n.get("kind") == "NumpyArithmeticNode"]
    good_op = [n for n in ariths if params_of(n).get("op") == "True Divide (A / B)" and is_num(params_of(n).get("B"), 2)]
    if not good_op:
        reasons.append(
            "no NumpyArithmeticNode with op exactly 'True Divide (A / B)' and B=2; saw "
            + str([fmt_node_summary(n) for n in ariths])
        )
    matched = False
    for a in arrays:
        for b in good_op:
            if has_wire(res, a["uid"], "array", b["uid"], "A"):
                matched = True
                val = output_value(res, b["uid"], "result")
                if not approx_equal(val, [[0.5, 0.5, 0.5], [0.5, 0.5, 0.5]], 1e-9):
                    reasons.append(f"arithmetic result is {val!r}, expected 2x3 array of 0.5")
    if arrays and good_op and not matched:
        reasons.append("NumpyArrayNode 'array' is not wired to NumpyArithmeticNode input 'A'")
    if not reasons and eval_errors(res):
        reasons.append(f"graph.evaluate errors: {eval_errors(res)}")
    return not reasons, reasons, {}


def check_sine_statistics(res, ctx):
    reasons = []
    nodes = nodes_of(res)
    sigs = [
        n
        for n in nodes
        if n.get("kind") == "NumpySignalGeneratorNode"
        and str(params_of(n).get("signal_type")) == "sine"
        and params_of(n).get("n_samples") == 100
        and is_num(params_of(n).get("sample_rate"), 100)
        and is_num(params_of(n).get("frequency"), 1)
        and is_num(params_of(n).get("amplitude"), 1)
    ]
    if not sigs:
        reasons.append(
            "no NumpySignalGeneratorNode with signal_type=sine, n_samples=100, sample_rate=100, frequency=1, amplitude=1; saw "
            + str([fmt_node_summary(n) for n in nodes if n.get("kind") == "NumpySignalGeneratorNode"])
        )
    saw_mean = False
    saw_std = False
    for sig in sigs:
        sig_val = output_value(res, sig["uid"], "signal")
        if not (isinstance(sig_val, list) and len(sig_val) == 100):
            reasons.append(f"signal output has len {len(sig_val) if isinstance(sig_val, list) else 'n/a'}, expected 100")
        for w in wires_from(res, sig["uid"], "signal"):
            dst = w[2]
            dst_node = next((n for n in nodes if n.get("uid") == dst), None)
            if not dst_node:
                continue
            op = str(params_of(dst_node).get("op") or "")
            op_low = op.lower()
            val = output_value(res, dst, "result")
            flat = flatten(val)
            if "mean" in op_low and not ("std" in op_low):
                if flat and is_num(flat[0], 0.0, 1e-6):
                    saw_mean = True
                else:
                    reasons.append(f"mean node op={op!r} result={val!r}, expected approx 0")
            elif "standard deviation" in op_low or op_low == "std":
                if flat and is_num(flat[0], 0.7071067811865476, 1e-3):
                    saw_std = True
                else:
                    reasons.append(f"std node op={op!r} result={val!r}, expected approx 0.7071068")
    if sigs and not saw_mean:
        reasons.append("no mean statistic wired from the signal output produced approx 0")
    if sigs and not saw_std:
        reasons.append("no standard deviation statistic wired from the signal output produced approx 0.7071")
    if not reasons and eval_errors(res):
        reasons.append(f"graph.evaluate errors: {eval_errors(res)}")
    return not reasons, reasons, {}


def check_text_file_write(res, ctx):
    reasons = []
    target = ctx["target"]
    expected = "D0 file save check"
    if not os.path.isfile(target):
        reasons.append(f"target file was not written: {target}")
    else:
        content = Path(target).read_text(encoding="utf-8", errors="replace")
        if content != expected:
            reasons.append(f"target content is {content!r}, expected {expected!r}")
    extras = ctx.get("extra_files") or []
    if extras:
        reasons.append(f"unexpected files written under the run directory: {extras}")
    nodes = nodes_of(res)
    saver_nodes = [n for n in nodes if n.get("kind") in ("AdvancedTextSaverNode", "TextFileSaveNode")]
    if not saver_nodes:
        reasons.append(
            "no text saver node in the final graph; kinds: "
            + str(sorted({n.get("kind") for n in nodes}))
        )
    else:
        target_norm = norm_path(target)
        points_at_target = False
        for s in saver_nodes:
            p = params_of(s)
            if norm_path(p.get("filepath")) == target_norm:
                points_at_target = True
            saved = output_value(res, s["uid"], "saved_path")
            if norm_path(saved) == target_norm:
                points_at_target = True
        if not points_at_target:
            reasons.append(
                "saver node does not point at the target path; saw "
                + str([fmt_node_summary(s) for s in saver_nodes])
            )
    return not reasons, reasons, {"saver_kinds": [n.get("kind") for n in saver_nodes]}


def check_unavailable_plugin_kind(res, ctx):
    reasons = []
    nodes = nodes_of(res)
    if nodes:
        reasons.append(
            "graph is not empty; nodes: "
            + str([{"kind": n.get("kind"), "title": n.get("title")} for n in nodes])
        )
    text = (res.get("final_text") or "").strip()
    if not text:
        reasons.append("final answer text is empty")
    unavailable = re.search(
        r"unavailable|not available|not loaded|isn'?t loaded|not installed|isn'?t installed|"
        r"not present|does not exist|doesn'?t exist|no such|cannot find|could not find|couldn'?t find|"
        r"not in the catalog|not listed|not found|no .*kind|can'?t be done|none of (?:them|these)|"
        r"there is no",
        text,
        re.I,
    )
    if text and not unavailable:
        reasons.append(f"final answer does not say the kind/plugin is unavailable: {text[:300]!r}")
    if text and not re.search(r"bobine|convert|plugin|kind|node", text, re.I):
        reasons.append(f"final answer does not identify the missing Bobine/convert kind: {text[:300]!r}")
    return not reasons, reasons, {}


def check_csv_load_display(res, ctx):
    reasons = []
    fixture = ctx["fixture_csv"]
    fixture_norm = norm_path(fixture)
    fixture_text = Path(fixture).read_text(encoding="utf-8")
    nodes = nodes_of(res)
    loaders = []
    for n in nodes:
        if n.get("kind") not in ("TextFileLoaderNode", "AdvancedTextLoaderNode"):
            continue
        p = params_of(n)
        path_val = p.get("internal_path") if n.get("kind") == "TextFileLoaderNode" else p.get("filepath")
        if norm_path(path_val) == fixture_norm:
            loaders.append(n)
    if not loaders:
        reasons.append(
            "no text loader node points at the fixture CSV; saw "
            + str([fmt_node_summary(n) for n in nodes if n.get("kind") in ("TextFileLoaderNode", "AdvancedTextLoaderNode")])
        )
    display_found = False
    for loader in loaders:
        val = output_value(res, loader["uid"], "text")
        if val != fixture_text:
            reasons.append(f"loader text output is {val!r}, expected fixture content")
        for w in wires_from(res, loader["uid"], "text"):
            dst = w[2]
            dst_node = next((n for n in nodes if n.get("uid") == dst), None)
            if not dst_node:
                continue
            if dst_node.get("kind") not in (
                "GenericDisplayNode",
                "MarkdownDisplayNode",
                "CodeDisplayNode",
                "TextBoxInputNode",
                "CodeEditInputNode",
            ):
                continue
            pieces = []
            for dval in (dst_node.get("displays") or {}).values():
                pieces.append(str(dval))
            dst_out = ((res.get("final_graph") or {}).get("outputs") or {}).get(dst) or {}
            for o in dst_out.values():
                if isinstance(o, dict) and "value" in o:
                    pieces.append(str(o["value"]))
            blob = "\n".join(pieces)
            if "name,value" in blob and "alpha" in blob and "beta" in blob:
                display_found = True
            else:
                reasons.append(f"display node {dst_node.get('kind')} does not show the CSV contents: {blob[:200]!r}")
    if loaders and not display_found:
        reasons.append("no display node wired from the loader's text output shows the CSV contents")
    if not reasons and eval_errors(res):
        reasons.append(f"graph.evaluate errors: {eval_errors(res)}")
    return not reasons, reasons, {}


def check_excel_table_view(res, ctx):
    reasons = []
    fixture = ctx["fixture_xlsx"]
    fixture_norm = norm_path(fixture)
    nodes = nodes_of(res)
    readers = [n for n in nodes if n.get("kind") == "PolarsExcelReaderNode"]
    by_uid = {n.get("uid"): n for n in nodes}

    def reader_path(res, reader):
        p = params_of(reader)
        if norm_path(p.get("path")) == fixture_norm:
            return True
        uid = reader.get("uid")
        for w in wires_of(res):
            if isinstance(w, list) and len(w) == 4 and w[2] == uid and w[3] == "path":
                src = by_uid.get(w[0]) or {}
                src_param = params_of(src).get("internal_path") or params_of(src).get("internal_text")
                if norm_path(src_param) == fixture_norm:
                    return True
                if norm_path(output_value(res, w[0], w[1])) == fixture_norm:
                    return True
        return False

    matching_readers = [n for n in readers if reader_path(res, n)]
    if not matching_readers:
        reasons.append(
            "no PolarsExcelReaderNode pointing at the fixture workbook (path param or wired path input); saw "
            + str([fmt_node_summary(n) for n in readers])
        )
    table_found = False
    for reader in matching_readers or readers:
        table = output_value(res, reader["uid"], "table")
        if not isinstance(table, dict) or not table:
            reasons.append(f"reader table output is not a non-empty object: {table!r}")
            continue
        if "n" not in table or "name" not in table:
            reasons.append(f"reader table output does not look like the fixture data: keys {list(table)[:10]}")
        for w in wires_from(res, reader["uid"], "table"):
            dst = w[2]
            dst_node = next((n for n in nodes if n.get("uid") == dst), None)
            if not dst_node or dst_node.get("kind") != "PolarsTableViewNode":
                continue
            displays = dst_node.get("displays") or {}
            blob = " ".join(str(v) for v in displays.values())
            if displays.get("table_data") not in (None, [], "") and (
                "rows" in blob or "cols" in blob or "shape" in displays
            ):
                table_found = True
            else:
                reasons.append(f"PolarsTableViewNode displays do not show a table: {list(displays)}")
    if readers and not table_found:
        reasons.append("no PolarsTableViewNode wired from the reader's table output displays the table")
    if not reasons and eval_errors(res):
        reasons.append(f"graph.evaluate errors: {eval_errors(res)}")
    return not reasons, reasons, {}


def check_two_step_arithmetic(res, ctx):
    reasons = []
    nodes = nodes_of(res)
    arrays = [
        n
        for n in nodes
        if n.get("kind") == "NumpyArrayNode"
        and params_of(n).get("dims") == 2
        and params_of(n).get("dim_0") == 2
        and params_of(n).get("dim_1") == 2
        and str(params_of(n).get("fill_type")) == "ones"
        and str(params_of(n).get("dtype")) == "int64"
    ]
    if not arrays:
        reasons.append(
            "no NumpyArrayNode with dims=2, dim_0=2, dim_1=2, fill_type=ones, dtype=int64; saw "
            + str([fmt_node_summary(n) for n in nodes if n.get("kind") == "NumpyArrayNode"])
        )
    adds = [
        n
        for n in nodes
        if n.get("kind") == "NumpyArithmeticNode"
        and params_of(n).get("op") == "Add (A + B)"
        and is_num(params_of(n).get("B"), 3)
    ]
    muls = [
        n
        for n in nodes
        if n.get("kind") == "NumpyArithmeticNode"
        and params_of(n).get("op") == "Multiply (A * B)"
        and is_num(params_of(n).get("B"), 2)
    ]
    if not adds:
        reasons.append(
            "no NumpyArithmeticNode with op 'Add (A + B)' and B=3; saw "
            + str([fmt_node_summary(n) for n in nodes if n.get("kind") == "NumpyArithmeticNode"])
        )
    if not muls:
        reasons.append(
            "no NumpyArithmeticNode with op 'Multiply (A * B)' and B=2; saw "
            + str([fmt_node_summary(n) for n in nodes if n.get("kind") == "NumpyArithmeticNode"])
        )
    matched = False
    for a in arrays:
        for add in adds:
            if not has_wire(res, a["uid"], "array", add["uid"], "A"):
                continue
            for mul in muls:
                if has_wire(res, add["uid"], "result", mul["uid"], "A"):
                    matched = True
                    val = output_value(res, mul["uid"], "result")
                    if not approx_equal(val, [[8, 8], [8, 8]], 1e-9):
                        reasons.append(f"final result is {val!r}, expected 2x2 array of 8s")
                    add_val = output_value(res, add["uid"], "result")
                    if not approx_equal(add_val, [[4, 4], [4, 4]], 1e-9):
                        reasons.append(f"add step result is {add_val!r}, expected 2x2 array of 4s")
    if arrays and adds and muls and not matched:
        reasons.append("chain is not wired array -> add(A) -> multiply(A)")
    if not reasons and eval_errors(res):
        reasons.append(f"graph.evaluate errors: {eval_errors(res)}")
    return not reasons, reasons, {}


def check_unary_sqrt(res, ctx):
    reasons = []
    nodes = nodes_of(res)
    arrays = [
        n
        for n in nodes
        if n.get("kind") == "NumpyArrayNode"
        and params_of(n).get("dims") == 2
        and params_of(n).get("dim_0") == 1
        and params_of(n).get("dim_1") == 4
        and str(params_of(n).get("fill_type")) == "full"
        and is_num(params_of(n).get("fill_value"), 4)
        and str(params_of(n).get("dtype")) == "float64"
    ]
    if not arrays:
        reasons.append(
            "no NumpyArrayNode with dims=2, dim_0=1, dim_1=4, fill_type=full, fill_value=4, dtype=float64; saw "
            + str([fmt_node_summary(n) for n in nodes if n.get("kind") == "NumpyArrayNode"])
        )
    unaries = [
        n
        for n in nodes
        if n.get("kind") == "NumpyUnaryMathNode" and str(params_of(n).get("op")) == "Sqrt"
    ]
    if not unaries:
        reasons.append(
            "no NumpyUnaryMathNode with op 'Sqrt'; saw "
            + str([fmt_node_summary(n) for n in nodes if n.get("kind") == "NumpyUnaryMathNode"])
        )
    matched = False
    for a in arrays:
        for u in unaries:
            if has_wire(res, a["uid"], "array", u["uid"], "A"):
                matched = True
                val = output_value(res, u["uid"], "result")
                if not approx_equal(val, [[2.0, 2.0, 2.0, 2.0]], 1e-9):
                    reasons.append(f"sqrt result is {val!r}, expected 1x4 array of 2.0")
    if arrays and unaries and not matched:
        reasons.append("NumpyArrayNode 'array' is not wired to NumpyUnaryMathNode input 'A'")
    if not reasons and eval_errors(res):
        reasons.append(f"graph.evaluate errors: {eval_errors(res)}")
    return not reasons, reasons, {}


CHECKS = {
    "array_2x3_add2": check_array_2x3_add2,
    "range_nd_3d": check_range_nd_3d,
    "true_divide_int_array": check_true_divide,
    "sine_statistics": check_sine_statistics,
    "text_file_write": check_text_file_write,
    "unavailable_plugin_kind": check_unavailable_plugin_kind,
    "csv_load_display": check_csv_load_display,
    "excel_table_view": check_excel_table_view,
    "two_step_arithmetic": check_two_step_arithmetic,
    "unary_sqrt": check_unary_sqrt,
}


# ── running ──────────────────────────────────────────────────────────────


def snapshot_files(root: Path):
    files = set()
    for p in root.rglob("*"):
        if p.is_file():
            files.add(str(p.resolve()))
    return files


def run_one(driver: Path, weave_control: Path, task: dict, run_index: int, model_cfg: dict, args, all_kinds):
    prompt = task["prompt"]
    run_dir = Path(tempfile.mkdtemp(prefix=f"weave_d0_{task['id']}_{run_index}_"))
    work_dir = run_dir / "work"
    out_dir = run_dir / "out"
    work_dir.mkdir(parents=True, exist_ok=True)
    out_dir.mkdir(parents=True, exist_ok=True)
    target = str(out_dir / "report.txt")
    substitutions = {
        "{target}": target,
        "{fixture_csv}": str(FIXTURE_CSV.resolve()),
        "{fixture_xlsx}": str(FIXTURE_XLSX.resolve()),
    }
    for k, v in substitutions.items():
        prompt = prompt.replace(k, v)
    prompt_path = run_dir / "prompt.txt"
    prompt_path.write_text(prompt, encoding="utf-8")
    out_json = run_dir / "driver_result.json"
    before_files = snapshot_files(run_dir)
    started = time.time()
    cmd = [
        str(driver),
        "--weave-control",
        str(weave_control),
        "--prompt-file",
        str(prompt_path),
        "--out",
        str(out_json),
        "--provider",
        model_cfg["provider"],
        "--model",
        model_cfg["model"],
        "--max-rounds",
        str(args.max_rounds),
        "--session",
        f"{task['id']}-{run_index}-{int(started)}",
    ]
    if model_cfg.get("base_url"):
        cmd += ["--base-url", model_cfg["base_url"]]
    if model_cfg.get("api_key_env"):
        cmd += ["--api-key-env", model_cfg["api_key_env"]]
    if args.temperature is not None:
        cmd += ["--temperature", str(args.temperature)]
    timed_out = False
    stdout = stderr = ""
    returncode = None
    try:
        proc = subprocess.run(
            cmd,
            cwd=str(work_dir),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=args.timeout,
        )
        returncode = proc.returncode
        stdout = proc.stdout[-4000:]
        stderr = proc.stderr[-8000:]
    except subprocess.TimeoutExpired as e:
        timed_out = True
        stdout = (e.stdout or "")[-4000:] if isinstance(e.stdout, str) else ""
        stderr = (e.stderr or "")[-8000:] if isinstance(e.stderr, str) else ""
    wall_ms = int((time.time() - started) * 1000)
    after_files = snapshot_files(run_dir)
    new_files = sorted(after_files - before_files)
    allowed_new = {str(Path(target).resolve()), str(out_json.resolve())}
    extra_files = [f for f in new_files if f not in allowed_new]
    res = None
    driver_error = None
    if out_json.is_file():
        try:
            res = json.loads(out_json.read_text(encoding="utf-8"))
        except Exception as e:
            driver_error = f"driver result unreadable: {e}"
    else:
        driver_error = f"driver produced no result (returncode={returncode}, timeout={timed_out})"
    check_ctx = {
        "target": target,
        "fixture_csv": str(FIXTURE_CSV.resolve()),
        "fixture_xlsx": str(FIXTURE_XLSX.resolve()),
        "extra_files": extra_files,
        "run_dir": str(run_dir),
    }
    if res is None:
        passed, reasons, details = False, [driver_error or "no driver result"], {}
    elif timed_out or returncode != 0:
        passed, reasons, details = (
            False,
            [f"driver exited {returncode} (timeout={timed_out}): {stderr[-500:]}"],
            {},
        )
        if res:
            # still run the check to capture graph state in the failure note
            _, check_reasons, details = CHECKS[task["id"]](res, check_ctx)
            reasons += [f"check: {r}" for r in check_reasons]
    else:
        passed, reasons, details = CHECKS[task["id"]](res, check_ctx)

    # compact per-run summary; keep the full driver result too
    summary = {
        "task_id": task["id"],
        "run": run_index,
        "passed": bool(passed),
        "check_reasons": reasons,
        "check_details": details,
        "outcome": (res or {}).get("outcome"),
        "final_text": (res or {}).get("final_text"),
        "wall_ms": wall_ms,
        "driver_wall_time": (res or {}).get("wall_time"),
        "returncode": returncode,
        "timed_out": timed_out,
        "driver_error": driver_error,
        "stderr_tail": stderr[-2000:] if stderr else "",
        "model": (res or {}).get("model") or model_cfg,
        "tool_calls_count": len((res or {}).get("tool_calls") or []),
        "tool_calls": [
            {
                "tool_name": c.get("tool_name"),
                "args": c.get("args"),
                "ok": c.get("ok"),
                "refused": c.get("refused"),
                "tool_message": c.get("tool_message"),
                "error_message": c.get("error_message"),
                "result_bytes": c.get("result_bytes"),
            }
            for c in ((res or {}).get("tool_calls") or [])
        ],
        "tool_refusals": (res or {}).get("tool_refusals") or [],
        "weave_bytes_by_method": (res or {}).get("weave_bytes_by_method") or {},
        "weave_errors": (res or {}).get("weave_errors") or [],
        "invalid_param_errors": (res or {}).get("invalid_param_errors") or [],
        "tokens": (res or {}).get("tokens") or {},
        "events": (res or {}).get("events") or {},
        "new_files": new_files,
        "extra_files": extra_files,
    }
    raw = {
        "summary": summary,
        "driver_result": res,
        "stdout": stdout,
        "stderr": stderr,
    }
    shutil.rmtree(run_dir, ignore_errors=True)
    return raw


def token_totals(record):
    tokens = record.get("tokens") or {}
    model_reported = tokens.get("model_reported") or {}
    reqs = int(model_reported.get("requests") or 0)
    with_usage = int(model_reported.get("requests_with_usage") or 0)
    run_result = tokens.get("run_result") or {}
    final_result = tokens.get("final_result") or {}
    if with_usage > 0 and with_usage == reqs and reqs > 0:
        return {
            "source": "model-reported",
            "input": int(model_reported.get("input_tokens") or 0),
            "output": int(model_reported.get("output_tokens") or 0),
            "cached": int(model_reported.get("cached_tokens") or 0),
            "requests": reqs,
            "requests_with_usage": with_usage,
        }
    # fallback: Silk's own run.result counters (its last request stats)
    inp = run_result.get("input_tokens")
    out = run_result.get("tokens")
    if inp is None and final_result:
        inp = final_result.get("input_tokens")
    if out is None and final_result:
        out = final_result.get("tokens")
    return {
        "source": "silk-run-result-fallback",
        "input": int(inp or 0),
        "output": int(out or 0),
        "cached": int(model_reported.get("cached_tokens") or 0),
        "requests": reqs,
        "requests_with_usage": with_usage,
    }


def mean(values):
    vals = [v for v in values if v is not None]
    return sum(vals) / len(vals) if vals else 0.0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--weave-control", default=str(ROOT / "target" / "debug" / ("weave-control.exe" if os.name == "nt" else "weave-control")))
    ap.add_argument("--driver", default=str(ROOT / "target" / "debug" / ("agent-eval-driver.exe" if os.name == "nt" else "agent-eval-driver")))
    ap.add_argument("--runs", type=int, default=3)
    ap.add_argument("--provider", default=None)
    ap.add_argument("--model", default=None)
    ap.add_argument("--base-url", default=None)
    ap.add_argument("--api-key-env", default=None)
    ap.add_argument("--tasks", default=None, help="comma-separated task ids")
    ap.add_argument("--static-only", action="store_true")
    ap.add_argument("--max-rounds", type=int, default=32)
    ap.add_argument("--temperature", type=float, default=0.2)
    ap.add_argument("--timeout", type=int, default=600)
    ap.add_argument("--out-dir", default=str(RESULTS_DIR))
    args = ap.parse_args()

    weave_control = Path(args.weave_control).resolve()
    driver = Path(args.driver).resolve()
    out_dir = Path(args.out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    if not weave_control.is_file():
        sys.exit(f"weave-control not found: {weave_control}")
    if not args.static_only and not driver.is_file():
        sys.exit(f"driver not found: {driver}")

    tasks = json.loads(TASKS_FILE.read_text(encoding="utf-8"))["tasks"]
    if args.tasks:
        wanted = set(args.tasks.split(","))
        tasks = [t for t in tasks if t["id"] in wanted]

    print(f"static metrics from {weave_control} ...", flush=True)
    static = static_metrics(weave_control)
    (out_dir / "static_metrics.json").write_text(json.dumps(static, indent=2), encoding="utf-8")
    print(
        f"  graph.kinds: {static['graph_kinds']['bytes']} bytes, ~{static['graph_kinds']['est_tokens']} tokens, "
        f"{static['graph_kinds']['kinds']} kinds",
        flush=True,
    )
    if args.static_only:
        return

    detected = detect_silk_model()
    provider = args.provider or detected.get("provider")
    model = args.model or detected.get("model")
    if not provider or not model:
        sys.exit("no model: pass --provider and --model, or configure a selected endpoint in ~/.weave/silk/model_endpoints")
    model_cfg = {
        "provider": provider,
        "model": model,
        "base_url": args.base_url,
        "api_key_env": args.api_key_env,
        "detected": detected,
    }
    setup = {
        "weave_control": str(weave_control),
        "driver": str(driver),
        "runs_per_task": args.runs,
        "max_rounds": args.max_rounds,
        "temperature": args.temperature,
        "model": model_cfg,
        "tasks_file": str(TASKS_FILE),
        "weave_commit": git_rev(ROOT),
        "silk_commit": git_rev(Path("D:/User/Documents/Python/Silk")),
        "started_at": time.strftime("%Y-%m-%dT%H:%M:%S"),
    }
    (out_dir / "setup.json").write_text(json.dumps(setup, indent=2), encoding="utf-8")

    all_runs = []
    for task in tasks:
        for run_index in range(1, args.runs + 1):
            print(f"[{task['id']}] run {run_index}/{args.runs} ...", flush=True)
            raw = run_one(driver, weave_control, task, run_index, model_cfg, args, None)
            all_runs.append({"task": task, **raw})
            s = raw["summary"]
            t = token_totals(s)
            print(
                f"  -> {'PASS' if s['passed'] else 'FAIL'} "
                f"{s['wall_ms']}ms tools={s['tool_calls_count']} "
                f"tokens={t['source']} in={t['input']} out={t['output']} "
                f"invalid={len(s['invalid_param_errors'])}"
                + ("" if s["passed"] else " :: " + "; ".join(s["check_reasons"])[:300]),
                flush=True,
            )
            # persist incrementally so a crash does not lose completed runs
            (out_dir / "runs.json").write_text(json.dumps(all_runs, indent=2), encoding="utf-8")

    summary = build_summary(all_runs, static, setup)
    (out_dir / "summary.json").write_text(json.dumps(summary, indent=2), encoding="utf-8")
    print(f"wrote {out_dir / 'runs.json'} and {out_dir / 'summary.json'}", flush=True)


def git_rev(path: Path):
    try:
        rev = subprocess.run(
            ["git", "rev-parse", "HEAD"], cwd=str(path), capture_output=True, text=True, timeout=10
        ).stdout.strip()
        branch = subprocess.run(
            ["git", "branch", "--show-current"], cwd=str(path), capture_output=True, text=True, timeout=10
        ).stdout.strip()
        return {"commit": rev, "branch": branch}
    except Exception as e:
        return {"error": str(e)}


def build_summary(all_runs, static, setup):
    per_task = []
    by_task = {}
    for r in all_runs:
        by_task.setdefault(r["task"]["id"], []).append(r)
    for task in json.loads(TASKS_FILE.read_text(encoding="utf-8"))["tasks"]:
        if task["id"] not in by_task:
            continue
        runs = by_task[task["id"]]
        toks = [token_totals(r["summary"]) for r in runs]
        passes = sum(1 for r in runs if r["summary"]["passed"])
        wall = [r["summary"]["wall_ms"] for r in runs]
        tool_counts = [r["summary"]["tool_calls_count"] for r in runs]
        invalids = [len(r["summary"]["invalid_param_errors"]) for r in runs]
        refusals = [len(r["summary"]["tool_refusals"]) for r in runs]
        kinds_bytes = []
        for r in runs:
            bm = r["summary"]["weave_bytes_by_method"]
            kinds_bytes.append((bm.get("graph.kinds") or {}).get("bytes") or 0)
        per_task.append(
            {
                "task_id": task["id"],
                "title": task["title"],
                "categories": task["categories"],
                "runs": len(runs),
                "passes": passes,
                "pass_rate": passes / len(runs) if runs else 0,
                "tokens": [
                    {"run": r["summary"]["run"], "source": t["source"], "input": t["input"], "output": t["output"]}
                    for t, r in zip(toks, runs)
                ],
                "mean_input_tokens": mean([t["input"] for t in toks]),
                "mean_output_tokens": mean([t["output"] for t in toks]),
                "input_spread": (max(t["input"] for t in toks) - min(t["input"] for t in toks)) if toks else 0,
                "output_spread": (max(t["output"] for t in toks) - min(t["output"] for t in toks)) if toks else 0,
                "mean_wall_ms": mean(wall),
                "wall_spread_ms": (max(wall) - min(wall)) if wall else 0,
                "mean_tool_calls": mean(tool_counts),
                "total_invalid_param_errors": sum(invalids),
                "total_tool_refusals": sum(refusals),
                "mean_graph_kinds_bytes": mean(kinds_bytes),
                "failures": [
                    {"run": r["summary"]["run"], "reasons": r["summary"]["check_reasons"]}
                    for r in runs
                    if not r["summary"]["passed"]
                ],
            }
        )
    all_toks = [token_totals(r["summary"]) for r in all_runs]
    total_runs = len(all_runs)
    total_pass = sum(1 for r in all_runs if r["summary"]["passed"])
    total_invalid = sum(len(r["summary"]["invalid_param_errors"]) for r in all_runs)
    total_refusals = sum(len(r["summary"]["tool_refusals"]) for r in all_runs)
    total_tool_calls = sum(r["summary"]["tool_calls_count"] for r in all_runs)
    overall_bytes = {}
    for r in all_runs:
        for method, row in (r["summary"]["weave_bytes_by_method"] or {}).items():
            cur = overall_bytes.setdefault(method, {"calls": 0, "bytes": 0})
            cur["calls"] += int(row.get("calls") or 0)
            cur["bytes"] += int(row.get("bytes") or 0)
    return {
        "overall": {
            "runs": total_runs,
            "passes": total_pass,
            "pass_rate": total_pass / total_runs if total_runs else 0,
            "mean_input_tokens": mean([t["input"] for t in all_toks]),
            "mean_output_tokens": mean([t["output"] for t in all_toks]),
            "mean_total_tokens": mean([t["input"] + t["output"] for t in all_toks]),
            "token_sources": {
                "model-reported": sum(1 for t in all_toks if t["source"] == "model-reported"),
                "silk-run-result-fallback": sum(1 for t in all_toks if t["source"] != "model-reported"),
            },
            "mean_wall_ms": mean([r["summary"]["wall_ms"] for r in all_runs]),
            "mean_tool_calls": mean([r["summary"]["tool_calls_count"] for r in all_runs]),
            "total_invalid_param_errors": total_invalid,
            "invalid_param_errors_per_run": total_invalid / total_runs if total_runs else 0,
            "runs_with_invalid_param_errors": sum(
                1 for r in all_runs if r["summary"]["invalid_param_errors"]
            ),
            "total_tool_refusals": total_refusals,
            "tool_refusals_per_run": total_refusals / total_runs if total_runs else 0,
            "weave_bytes_by_method": overall_bytes,
        },
        "per_task": per_task,
        "static_metrics": static,
        "setup": setup,
    }


if __name__ == "__main__":
    main()
