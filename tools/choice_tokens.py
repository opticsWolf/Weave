#!/usr/bin/env python3
"""Rename choice values to stable tokens across every Weave declaration.

The token table is shared: one concept gets one token in every kind that
offers it (``std`` for Std / Standard Deviation, ``prod`` for Prod /
Product, ``mean`` for Mean, ``true_divide`` for True Divide, ...). Labels
stay as they were; only the saved value changes.

Rewrites ``declarations/*.json``, ``samples.json`` and
``structures.json`` in one pass, recomputes each declaration's state
signature (and the V6 state manifest's declaration signatures), and fails
if any old value is left where a token belongs, if a token does not match
``^[a-z0-9_]+$``, or if a token repeats within one control.
"""
from __future__ import annotations

import glob
import hashlib
import json
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TOKEN_RE = re.compile(r"^[a-z0-9_]+$")
SKIP = {"samples.json", "structures.json", "display_samples.json"}

# One concept, one token. Old values whose spelling is not already a token,
# plus the shared aliases where sibling kinds used different old values
# for the same concept.
TOKENS = {
    "D'Agostino's K-squared": "dagostino_k2",
    "False (Welch's t-test)": "welch",
    "1-Sample T-Test": "one_sample",
    "Abs (|x|)": "abs",
    "Add (A + B)": "add",
    "All": "all",
    "All (:)": "all",
    "Angle (deg)": "angle_deg",
    "Angle (rad)": "angle_rad",
    "Any": "any",
    "Arccos": "arccos",
    "Arccosh": "arccosh",
    "Arcsin": "arcsin",
    "Arcsinh": "arcsinh",
    "Arctan": "arctan",
    "Arctan2 (y=A, x=B)": "arctan2",
    "Arctanh": "arctanh",
    "Argsort (axis=-1)": "argsort",
    "Auto Rule": "auto_rule",
    "Auto": "auto",
    "Bitwise AND": "bitwise_and",
    "Bitwise NOT": "bitwise_not",
    "Bitwise OR": "bitwise_or",
    "Bitwise XOR": "bitwise_xor",
    "Ceil (⌈x⌉)": "ceil",
    "Clip (Limit to Bounds)": "clip",
    "Conjugate": "conjugate",
    "Copysign (|A|·sgn B)": "copysign",
    "Cos": "cos",
    "Cosh": "cosh",
    "Cross Product": "cross",
    "Cube Root": "cube_root",
    "Cumprod": "cumprod",
    "Cumsum": "cumsum",
    "Custom Range": "custom_range",
    "Data Extents (Auto)": "data_extents",
    "Deg → Rad": "deg_to_rad",
    "Dot Product": "dot",
    "Drop (Flattens Array)": "drop",
    "EMA (Exponential)": "ema",
    "Equal (A == B)": "equal",
    "Exp (eˣ)": "exp",
    "Exp2 (2ˣ)": "exp2",
    "Expm1 (eˣ − 1)": "expm1",
    "False (Columns are variables)": "columns_are_variables",
    "False": "false",
    False: "false",
    "Fix (→ 0 int)": "fix",
    "Fixed Count": "fixed_count",
    "Fixed Scalar": "fixed_scalar",
    "Flattened Array": "flattened",
    "Flip (all axes)": "flip",
    "Flip Left-Right": "flip_lr",
    "Flip Up-Down": "flip_ud",
    "Floor (⌊x⌋)": "floor",
    "Floor Divide (A // B)": "floor_divide",
    "Fmod (C fmod)": "fmod",
    "G": "g_gravitational",
    "GCD (integer)": "gcd",
    "Greater (A > B)": "greater",
    "Greater or Equal (A >= B)": "greater_equal",
    "Hypot (√(A²+B²))": "hypot",
    "Imaginary Part": "imaginary_part",
    "Independent 2-Sample T-Test": "independent_two_sample",
    "Index": "index",
    "Inf Only": "inf_only",
    "Is Finite": "is_finite",
    "Is Inf": "is_inf",
    "Is NaN": "is_nan",
    "Is Neg Inf": "is_neg_inf",
    "Is Pos Inf": "is_pos_inf",
    "Join": "join",
    "k_B": "k_b",
    "Kendall Tau (1D Pairwise)": "kendall_tau",
    "LCM (integer)": "lcm",
    "Left Shift (A << B)": "left_shift",
    "Less (A < B)": "less",
    "Less or Equal (A <= B)": "less_equal",
    "Log (ln)": "log",
    "Log10": "log10",
    "Log1p (ln(1+x))": "log1p",
    "Log2": "log2",
    "Logical AND": "logical_and",
    "Logical OR": "logical_or",
    "Logical XOR": "logical_xor",
    "Mask (Insert NaNs)": "mask",
    "Matrix Multiply (A @ B)": "matmul",
    "Max": "max",
    "Maximum (elem-wise)": "maximum",
    "Mean": "mean",
    "Median": "median",
    "Min": "min",
    "Minimum (elem-wise)": "minimum",
    "Modulo (A % B)": "modulo",
    "Multiply (A * B)": "multiply",
    "N_A": "n_avogadro",
    "NaN Only": "nan_only",
    "NaN or Inf": "nan_or_inf",
    "Nan Max": "nan_max",
    "Nan Mean": "nan_mean",
    "Nan Min": "nan_min",
    "Nan Prod": "nan_prod",
    "Nan Std": "nan_std",
    "Nan Sum": "nan_sum",
    "Nan Var": "nan_var",
    "Negative": "negative",
    "Norm (Frobenius)": "norm",
    "Not Equal (A != B)": "not_equal",
    "Outer Product": "outer",
    "Paired (Related) 2-Sample T-Test": "paired_two_sample",
    "Pearson (1D Pairwise)": "pearson",
    "Pearson Matrix (2D)": "pearson_matrix",
    "Percentile": "percentile",
    "Population (N)": "population",
    "Positive": "positive",
    "Power (A ** B)": "power",
    "Prod": "prod",
    "Product": "prod",
    "R_gas": "r_gas",
    "Rad → Deg": "rad_to_deg",
    "Real Part": "real_part",
    "Reciprocal": "reciprocal",
    "Remove (Flattens Array)": "remove",
    "Resolve Absolute": "resolve_absolute",
    "Resolve Name": "resolve_name",
    "Right Shift (A >> B)": "right_shift",
    "Rint (round int)": "rint",
    "Round (nearest)": "round",
    "SMA (Simple)": "sma",
    "Same (Pads with NaNs)": "same",
    "Sample (N-1)": "sample",
    "Shapiro-Wilk": "shapiro_wilk",
    "Sign": "sign",
    "Sin": "sin",
    "Sinh": "sinh",
    "Slice": "slice",
    "Sort (axis=-1)": "sort",
    "Spearman (1D Pairwise)": "spearman",
    "Spearman Matrix (2D)": "spearman_matrix",
    "Specific Axis": "specific_axis",
    "Split": "split",
    "Sqrt": "sqrt",
    "Square": "square",
    "Standard Deviation": "std",
    "Std": "std",
    "Subtract (A - B)": "subtract",
    "Sum": "sum",
    "Tan": "tan",
    "Tanh": "tanh",
    "Tensordot (axes=1)": "tensordot",
    "Trace": "trace",
    "True (Rows are variables)": "rows_are_variables",
    "True (Standard t-test)": "student",
    "True Divide (A / B)": "true_divide",
    "True": "true",
    True: "true",
    "Trunc (→ 0)": "trunc",
    "Truncate (→0)": "trunc",
    "Valid (Shrinks Array)": "valid",
    "Var": "variance",
    "Variance": "variance",
    "fd (Freedman-Diaconis)": "fd",
    "latin-1": "latin_1",
    "rustpy-xlsxwriter": "rustpy_xlsxwriter",
    "utf-16": "utf_16",
    "utf-8": "utf_8",
}

VALUE_KINDS = {"float", "int", "bool", "choice", "text", "path", "markdown", "code",
               "tree", "table", "list", "permission_tree"}


def is_extension_control_kind(kind: str) -> bool:
    if not kind.startswith("x-") or "." not in kind[2:]:
        return False
    vendor, name = kind[2:].split(".", 1)
    ok = lambda s: bool(s) and "a" <= s[0] <= "z" and all(
        ("a" <= c <= "z") or ("0" <= c <= "9") or c in "_-" for c in s)
    return ok(vendor) and ok(name)


def is_value_control(c: dict) -> bool:
    kind = c.get("kind", "")
    return (kind in VALUE_KINDS
            or (kind == "widget" and c.get("persisted") is True)
            or (is_extension_control_kind(kind) and c.get("role") not in ("DISPLAY", "ACTION")
                and c.get("persisted") is not False))


def state_signature(decl: dict) -> str:
    def ports(side: str):
        ps = decl.get("ports", {}).get(side, decl.get(side, []))
        return [[p.get("name", ""), p.get("type", p.get("datatype", ""))] for p in ps]
    state = []
    for c in decl.get("controls", []):
        if not is_value_control(c) or c.get("persisted") is False or c.get("name") is None:
            continue
        kind = c.get("kind", "")
        dt = c.get("datatype") or ""
        if kind == "choice" and c.get("options") is not None:
            state.append([c["name"], kind, dt, [o.get("value") for o in c["options"]]])
        else:
            state.append([c["name"], kind, dt])
    structure = decl.get("structure") or {}
    shape = {"inputs": ports("inputs"), "outputs": ports("outputs"), "state": state,
             "structure": {"dynamic": bool(structure.get("dynamic", False)),
                           "keys": list(structure.get("keys", []))}}
    text = json.dumps(shape, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return "sha256:" + hashlib.sha256(text.encode("utf-8")).hexdigest()


def token_for(old):
    if isinstance(old, str) and TOKEN_RE.match(old) and old not in TOKENS:
        return old
    if old in TOKENS:
        return TOKENS[old]
    # bool keys and ints: True == 1 in a dict, already handled above.
    raise SystemExit(f"choice_tokens: no token for old value {old!r}")


def key_of(value):
    """A JSON-stable key for an option value (bool vs string stay apart)."""
    if isinstance(value, bool):
        return ("b", value)
    if isinstance(value, str):
        return ("s", value)
    return ("j", json.dumps(value, sort_keys=True, ensure_ascii=False))


def old_label_keys():
    """Old spellings that must not survive where a token belongs."""
    labels = set()
    for old, new in TOKENS.items():
        if isinstance(old, bool):
            continue
        if old != new:
            labels.add(old)
    return labels


def write(path: str, data) -> None:
    with open(path, "w", encoding="utf-8", newline="\n") as fh:
        json.dump(data, fh, indent=1, ensure_ascii=False, sort_keys=True)
        fh.write("\n")


def declaration_files(root: str):
    out = []
    for pat in (os.path.join(root, "crates", "*", "declarations", "*.json"),
                os.path.join(root, "plugins", "*", "declarations", "*.json")):
        out += glob.glob(pat)
    out = sorted(f for f in out if os.path.basename(f) not in SKIP)
    fn = os.path.join(root, "crates", "weave-provider", "src", "function_node.json")
    if os.path.isfile(fn):
        out.append(fn)
    return out


def rewrite_choice(control: dict, old_map: dict, where: str):
    """Rename one choice control's option values and default, checking tokens."""
    seen = {}
    for option in control.get("options", []):
        old = option.get("value")
        # On a second run the value is already a token; keep it.
        if isinstance(old, str) and TOKEN_RE.match(old) and old not in TOKENS:
            token = old
        else:
            token = token_for(old)
            old_map[key_of(old)] = token
        if not isinstance(token, str) or not TOKEN_RE.match(token):
            raise SystemExit(f"choice_tokens: {where}: token {token!r} does not match ^[a-z0-9_]+$")
        if token in seen:
            raise SystemExit(
                f"choice_tokens: {where}: token {token!r} repeats in one control "
                f"({seen[token]!r} and {old!r})")
        seen[token] = old
        option["value"] = token
    old_map.setdefault(key_of(None), None)
    if "default" in control and control["default"] is not None:
        dflt = control["default"]
        if isinstance(dflt, str) and dflt in seen:
            pass
        else:
            control["default"] = old_map.get(key_of(dflt), token_for(dflt))


def declaration_choice_maps(decl: dict, where: str):
    """Per-control old-value -> token maps for one declaration kind."""
    maps = {}
    for i, c in enumerate(decl.get("controls", [])):
        name = c.get("name")
        if c.get("kind") != "choice" or not name:
            continue
        old_map = {}
        rewrite_choice(c, old_map, f"{where}: {decl.get('kind')}.{name}")
        maps[name] = old_map
    # show_when values refer to another control's options
    for c in decl.get("controls", []):
        sw = c.get("show_when")
        if not sw:
            continue
        target = maps.get(sw.get("control"))
        if target is None:
            continue
        vals = []
        for v in sw.get("values", []):
            token = target.get(key_of(v))
            if token is None:
                token = token_for(v) if key_of(v) in set() else None
            if token is None:
                # The value is not an option of the trigger: leave it for lint to name.
                vals.append(v)
            else:
                vals.append(token)
        sw["values"] = vals
    return maps


def check_no_old_value(value, old_keys, where):
    if isinstance(value, str) and value in old_keys:
        raise SystemExit(f"choice_tokens: {where}: old label {value!r} survives where a token belongs")


def main(root: str = ROOT) -> int:
    files = declaration_files(root)
    names = [os.path.basename(f) for f in files]
    if len(names) != len(set(names)):
        # Different crates may legitimately each have declarations/<name>.json;
        # only key manifests by their relative path.
        pass

    kind_maps = {}
    sigs = {}
    for path in files:
        rel = os.path.relpath(path, root)
        data = json.load(open(path, encoding="utf-8"))
        single = isinstance(data, dict)
        decls = [data] if single else data
        for d in decls:
            if not isinstance(d, dict) or d.get("format") != "weave-declaration-2":
                continue
            maps = declaration_choice_maps(d, rel)
            kind_maps.setdefault(d.get("kind"), {}).update(maps)
            d["state"]["signature"] = state_signature(d)
            sigs[d["kind"]] = (d["state"]["api"], d["state"]["signature"])
        write(path, data)

    old_keys = old_label_keys()

    # samples.json: rewrite the choice control keys each sample sets.
    for path in sorted(glob.glob(os.path.join(root, "crates", "*", "declarations", "samples.json"))):
        data = json.load(open(path, encoding="utf-8"))
        for sample in data:
            kind = sample.get("kind")
            maps = kind_maps.get(kind, {})
            inputs = sample.get("inputs", {})
            for key, val in list(inputs.items()):
                if key in maps:
                    token = maps[key].get(key_of(val))
                    if token is not None:
                        inputs[key] = token
                elif kind == "NumpyArraySlicerNode" and key.startswith("mode_"):
                    token = token_for(val) if val in TOKENS else None
                    if token is not None:
                        inputs[key] = token
                if key in maps:
                    check_no_old_value(inputs[key], old_keys, f"{os.path.relpath(path, root)}: {kind}.{key}")
        write(path, data)

    # structures.json: both the structure rows and the values that build them.
    for path in sorted(glob.glob(os.path.join(root, "crates", "*", "declarations", "structures.json"))):
        rel = os.path.relpath(path, root)
        data = json.load(open(path, encoding="utf-8"))
        for kind, rows in data.items():
            maps = kind_maps.get(kind, {})
            dynamic_modes = kind == "NumpyArraySlicerNode"
            dynamic_bool = kind == "MultiBoolOutputNode"
            for row in rows:
                values = row.get("values", {})
                for key, val in list(values.items()):
                    if key in maps:
                        token = maps[key].get(key_of(val))
                        if token is not None:
                            values[key] = token
                    elif dynamic_modes and key.startswith("mode_"):
                        token = token_for(val) if val in TOKENS else None
                        if token is not None:
                            values[key] = token
                    elif dynamic_bool and key.startswith("internal_bool_"):
                        values[key] = token_for(val)
                facts = row.get("facts", {})
                for key, val in list(facts.items()):
                    if key in maps:
                        token = maps[key].get(key_of(val))
                        if token is not None:
                            facts[key] = token
                st = row.get("structure", {})
                local_maps = {k: dict(v) for k, v in maps.items()}
                for c in st.get("controls", []):
                    if c.get("kind") != "choice":
                        continue
                    name = c.get("name", "")
                    old_map = local_maps.get(name)
                    if old_map is None:
                        old_map = {}
                        if dynamic_modes and name.startswith("mode_"):
                            for old in ("All (:)", "Index", "Slice"):
                                old_map[key_of(old)] = token_for(old)
                        elif dynamic_bool and name.startswith("internal_bool_"):
                            for old in (True, False):
                                old_map[key_of(old)] = token_for(old)
                        local_maps[name] = old_map
                    rewrite_choice(c, old_map, f"{rel}: {kind}.{name}")
                for c in st.get("controls", []):
                    sw = c.get("show_when")
                    if not sw:
                        continue
                    target = local_maps.get(sw.get("control"))
                    if target is None:
                        continue
                    sw["values"] = [target.get(key_of(v), v) for v in sw.get("values", [])]
                for c in st.get("controls", []):
                    if c.get("kind") == "choice":
                        for o in c.get("options", []):
                            check_no_old_value(o.get("value"), old_keys, f"{rel}: {kind}.{c.get('name')} option")
                        if c.get("default") is not None:
                            check_no_old_value(c.get("default"), old_keys, f"{rel}: {kind}.{c.get('name')} default")
                for name, old_map in local_maps.items():
                    if name in values:
                        check_no_old_value(values[name], old_keys, f"{rel}: {kind}.value.{name}")
                    if name in facts:
                        check_no_old_value(facts[name], old_keys, f"{rel}: {kind}.fact.{name}")
        write(path, data)

    # Verify no old spelling survives as a choice value anywhere.
    for path in files:
        rel = os.path.relpath(path, root)
        data = json.load(open(path, encoding="utf-8"))
        decls = [data] if isinstance(data, dict) else data
        for d in decls:
            if not isinstance(d, dict) or d.get("format") != "weave-declaration-2":
                continue
            for c in d.get("controls", []):
                if c.get("kind") == "choice":
                    for o in c.get("options", []):
                        check_no_old_value(o.get("value"), old_keys, f"{rel}: {d.get('kind')}.{c.get('name')}")
                    if c.get("default") is not None:
                        check_no_old_value(c.get("default"), old_keys, f"{rel}: {d.get('kind')}.{c.get('name')}")

    # The V6 state manifest's declaration signatures move with the tokens.
    mf = os.path.join(root, "weave_lint", "node_state_manifest.json")
    if os.path.isfile(mf):
        manifest = json.load(open(mf, encoding="utf-8"))
        for kind, (api, sig) in sigs.items():
            entry = manifest.get("classes", {}).get(kind)
            if entry is not None:
                entry["state_api"] = api
                entry["declaration_signature"] = sig
        write(mf, manifest)

    print(f"choice_tokens: rewrote {len(files)} declaration files")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1] if len(sys.argv) > 1 else ROOT))
