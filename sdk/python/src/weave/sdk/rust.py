# -*- coding: utf-8 -*-
"""
Weave: a modular framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Rust kernel crates from declarations: scaffold, build, lint (P6).

The Python half of the Rust guest SDK's workflow, for a person at a shell
and for Silk's ``node-dev`` tools alike:

* :func:`scaffold` writes a crate for one declared kind (weave-declaration-1,
  what ``weave.sdk.declarations`` gives for a ``@node`` function): a
  ``#[derive(Node)]`` struct whose fields are its ports and controls, its
  examples kept, and a ``compute`` left to write. The crate builds to every
  provider: a native library, a child process, or a WASM component.
* :func:`build` runs cargo and returns the artefact, or the compiler's
  errors as findings (rule ``rustc``).
* :func:`check` runs the three lint tiers on a built crate and the set it
  is in: tier 1 on what the build declares (``weave-component
  --declarations``, then ``weave-lint``), tier 2 by running its examples
  (``weave-conform``), tier 3 over its source (``weave-lint-rust``, with
  Clippy). Every tier writes the shared findings record.

The tools are the workspace's binaries, built on first use; ``$WEAVE_RUST_TOOLS``
names a folder that holds them instead. Nothing here imports Qt.

CLI: ``python -m weave.sdk scaffold-rust DECL.json -o DIR [--kind KIND]``.
"""
from __future__ import annotations

import json
import keyword
import os
import re
import shutil
import subprocess
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Dict, Iterable, List, Mapping, Optional, Sequence

__all__ = ["RUST_ROOT", "SDK_PATH", "Built", "checkout_root", "scaffold", "build", "declarations_of",
           "tool", "tier1", "tier2", "tier3", "check", "errors_in", "write_set", "put_component",
           "manifest_head"]


def checkout_root() -> Path:
    """The Weave checkout this SDK lies in: the nearest parent holding the
    Cargo workspace and its ``crates`` folder (this package sits at
    ``sdk/python``), or the folder three levels up when it is installed
    elsewhere."""
    for parent in Path(__file__).resolve().parents:
        if (parent / "Cargo.toml").is_file() and (parent / "crates").is_dir():
            return parent
    return Path(__file__).resolve().parents[2]


#: The Rust workspace this Weave was built from (``$WEAVE_RUST_ROOT`` when
#: the checkout is somewhere else).
RUST_ROOT = Path(os.environ.get("WEAVE_RUST_ROOT") or checkout_root())
#: The guest SDK crate a scaffolded crate depends on, by path.
SDK_PATH = RUST_ROOT / "sdk" / "rust" / "weave-node"

#: A declaration's port datatype → the Rust field type it travels as.
RUST_TYPES = {"float": "f64", "number": "f64", "int": "i64", "bool": "bool", "string": "String",
              "str": "String", "text": "String", "ndarray": "Array", "array": "Array", "json": "Json",
              "dict": "Json", "list": "Json"}

#: The artefact's file name, per provider and platform.
_LIB = {"linux": "lib{}.so", "darwin": "lib{}.dylib", "win32": "{}.dll"}


@dataclass
class Built:
    """What a build produced: the artefact, or why there is none."""
    ok: bool
    artefact: Optional[Path] = None
    provider: str = "native"
    findings: List[Dict[str, Any]] = field(default_factory=list)
    log: str = ""


# ── scaffold ─────────────────────────────────────────────────────────────

def _ident(name: str) -> str:
    """A Rust field name for port or control *name*."""
    ident = re.sub(r"\W", "_", name)
    if not ident or ident[0].isdigit():
        ident = "_" + ident
    if keyword.iskeyword(ident) or ident in {"type", "fn", "mod", "impl", "struct", "self", "match", "ref", "move",
                                             "loop", "use", "crate", "where", "trait", "enum", "dyn", "box"}:
        ident = "r#" + ident
    return ident


def _struct_name(kind: str) -> str:
    base = kind.rsplit(".", 1)[-1].rsplit(":", 1)[-1]
    name = "".join(p[:1].upper() + p[1:] for p in re.split(r"[^0-9A-Za-z]+", base) if p)
    return name if name and not name[0].isdigit() else "Node" + name


def crate_name(kind: str) -> str:
    """The crate name a kind scaffolds into: ``SumSquares`` → ``sum-squares-kernel``."""
    base = kind.rsplit(".", 1)[-1].rsplit(":", 1)[-1]
    snake = re.sub(r"(?<=[a-z0-9])(?=[A-Z])", "-", base).lower()
    snake = re.sub(r"[^a-z0-9]+", "-", snake).strip("-") or "node"
    return f"{snake}-kernel"


def _rust_type(datatype: str) -> str:
    return RUST_TYPES.get(str(datatype or "any").lower(), "Value")


def _lit(value: Any) -> str:
    """*value* as the expression a derive attribute takes (``json!`` syntax)."""
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, float):
        return repr(value) if value == value and value not in (float("inf"), float("-inf")) else "0.0"
    if isinstance(value, int):
        return str(value)
    return json.dumps(value)


def _str(text: str) -> str:
    return json.dumps(str(text))


def _raw(text: str) -> str:
    hashes = "#"
    while f'"{hashes}' in text:
        hashes += "#"
    return f'r{hashes}"{text}"{hashes}'


def _param(control: Mapping[str, Any]) -> tuple:
    kind = str(control.get("kind") or "")
    datatype = str(control.get("datatype") or kind or "float").lower()
    rust = {"float": "f64", "int": "i64", "bool": "bool"}.get(kind) or _rust_type(datatype)
    if rust in ("Array", "Value", "Json"):
        rust = "String"
    keys = []
    if "default" in control and control["default"] is not None:
        default = control["default"]
        if rust == "f64" and isinstance(default, int) and not isinstance(default, bool):
            default = float(default)
        keys.append(f"default = {_lit(default)}")
    for src, dst in (("minimum", "min"), ("maximum", "max"), ("step", "step")):
        v = control.get(src)
        if isinstance(v, (int, float)) and not isinstance(v, bool) and abs(v) < 1e15:
            keys.append(f"{dst} = {_lit(float(v) if rust == 'f64' else int(v))}")
    if isinstance(control.get("decimals"), int) and rust == "f64":
        keys.append(f"decimals = {control['decimals']}")
    if control.get("label"):
        keys.append(f"label = {_str(control['label'])}")
    if control.get("description"):
        keys.append(f"description = {_str(control['description'])}")
    choices = control.get("choices") or control.get("options")
    if choices:
        keys.append(f"choices = {json.dumps([c if isinstance(c, str) else c.get('value', c) for c in choices])}")
    return rust, keys


def lib_rs(decl: Mapping[str, Any]) -> str:
    """The ``src/lib.rs`` of a crate for *decl*: its struct, an unwritten
    ``compute`` and the export."""
    kind = decl["kind"]
    meta = decl.get("meta") or {}
    struct = _struct_name(kind)
    description = meta.get("description") or decl.get("description") or f"The {kind} node."
    controls = {c["name"]: c for c in decl.get("controls") or [] if c.get("name") and
                str(c.get("role") or "").upper() not in ("DISPLAY", "OUTPUT", "ACTION")}
    keys = [f"kind = {_str(kind)}"]
    if meta.get("class"):
        keys.append(f"class = {_str(meta['class'])}")
    if meta.get("name") and meta["name"] != kind:
        keys.append(f"name = {_str(meta['name'])}")
    api = int((decl.get("state") or {}).get("api") or 1)
    keys.append(f"state_api = {api}")
    if decl.get("capabilities"):
        keys.append(f"capabilities = {json.dumps(list(decl['capabilities']))}")
    if meta.get("tags"):
        keys.append(f"tags = {json.dumps(list(meta['tags']))}")
    for ex in decl.get("examples") or []:
        keys.append(f"example = {_raw(json.dumps(ex, separators=(', ', ': ')))}")
    fields = []
    for port in decl.get("inputs") or []:
        if port["name"] in controls:
            continue        # a control that also takes a wire: a parameter here
        attrs = [f"description = {_str(port['description'])}"] if port.get("description") else []
        rust = _rust_type(port.get("datatype"))
        if not port.get("required", True) or port.get("optional"):
            rust = f"Option<{rust}>"
        fields.append((f"#[input({', '.join(attrs)})]" if attrs else "#[input]", _ident(port["name"]), rust))
    for name, control in controls.items():
        rust, attrs = _param(control)
        fields.append((f"#[param({', '.join(attrs)})]" if attrs else "#[param]", _ident(name), rust))
    for port in decl.get("outputs") or []:
        fields.append(("#[output]", _ident(port["name"]), _rust_type(port.get("datatype"))))
    body = "\n".join(f"    {attr}\n    {name}: {rust}," for attr, name, rust in fields)
    node_keys = ",\n       ".join(keys)
    return f'''//! `{kind}`: {description.splitlines()[0] if description else kind}
//!
//! Scaffolded by `weave.sdk.rust` from the kind's declaration: the fields
//! are its ports and controls, the examples its conformance cases. Write
//! `compute`; `cargo build --features library` makes a native library,
//! `--features process --bin {crate_name(kind)}-process` a child process,
//! `--target wasm32-wasip2` a WASM component.

use weave_node::prelude::*;

/// {description}
#[derive(Default, Node)]
#[node({node_keys})]
pub struct {struct} {{
{body}
}}

impl Compute for {struct} {{
    fn compute(&mut self, _ctx: &mut Ctx) -> Result<(), String> {{
        Err("{kind}: compute is not written yet".into())
    }}
}}

weave_node::export!({struct});
'''


def cargo_toml(name: str, sdk: Path = SDK_PATH) -> str:
    return f'''[package]
name = "{name}"
version = "0.1.0"
edition = "2021"
publish = false

[lib]
crate-type = ["cdylib", "rlib"]

[features]
library = []
process = []
check-wasm = ["weave-node/check-wasm"]

[dependencies]
weave-node = {{ path = {json.dumps(str(sdk))}, features = ["rayon"] }}
rayon = "1"

[[bin]]
name = "{name}-process"
path = "src/bin/process.rs"
required-features = ["process"]

[profile.release]
codegen-units = 1
lto = "thin"

# Its own workspace: built where it lies, outside Weave's.
[workspace]
'''


def scaffold(decl: Mapping[str, Any], dest: os.PathLike, *, name: Optional[str] = None,
             overwrite: bool = False) -> Path:
    """Write a crate for *decl* into *dest* and return its folder.

    An existing ``src/lib.rs`` is kept unless *overwrite* (the kernel is
    the author's from the first edit on); the manifest and the process
    entry point are always written."""
    dest = Path(dest)
    name = name or crate_name(decl["kind"])
    (dest / "src" / "bin").mkdir(parents=True, exist_ok=True)
    (dest / "Cargo.toml").write_text(cargo_toml(name))
    (dest / "src" / "bin" / "process.rs").write_text(
        f"//! The kernels as a child process (`--features process`).\n"
        f"fn main() {{\n    weave_node::process::serve(&{name.replace('-', '_')}::WEAVE_NODES);\n}}\n")
    lib = dest / "src" / "lib.rs"
    if overwrite or not lib.exists():
        lib.write_text(lib_rs(decl))
    lock = RUST_ROOT / "Cargo.lock"
    if lock.is_file() and not (dest / "Cargo.lock").exists():
        # The workspace's versions, so the crate builds what Weave was tested with.
        shutil.copy2(lock, dest / "Cargo.lock")
    (dest / ".gitignore").write_text("/target\n")
    return dest


# ── build ────────────────────────────────────────────────────────────────

def _cargo() -> str:
    cargo = shutil.which("cargo") or str(Path.home() / ".cargo" / "bin" / "cargo")
    if not Path(cargo).exists() and shutil.which(cargo) is None:
        raise FileNotFoundError("cargo is not installed (https://rustup.rs)")
    return cargo


def _package(crate_dir: Path) -> str:
    text = (crate_dir / "Cargo.toml").read_text()
    m = re.search(r'^\s*name\s*=\s*"([^"]+)"', text, re.M)
    if not m:
        raise ValueError(f"{crate_dir / 'Cargo.toml'}: no package name")
    return m.group(1)


def errors_in(messages: Iterable[str], crate_dir: Path) -> List[Dict[str, Any]]:
    """The findings in cargo's ``--message-format=json`` lines: one per
    compiler error or warning in the crate's own source."""
    out = []
    for line in messages:
        try:
            msg = json.loads(line)
        except ValueError:
            continue
        if msg.get("reason") != "compiler-message":
            continue
        d = msg.get("message") or {}
        level = d.get("level")
        if level not in ("error", "warning"):
            continue
        span = next((s for s in d.get("spans") or [] if s.get("is_primary")), None)
        location = f"{span['file_name']}:{span['line_start']}:{span['column_start']}" if span else str(crate_dir)
        code = (d.get("code") or {}).get("code") or ""
        out.append({"tier": 0, "rule": f"rustc:{code}" if code else "rustc", "severity": level,
                    "plugin": "", "kind": "", "location": location, "message": d.get("message", ""),
                    "hint": (d.get("rendered") or "").strip()[:2000]})
    return out


def build(crate_dir: os.PathLike, provider: str = "native", *, release: bool = True,
          target_dir: Optional[os.PathLike] = None, timeout: float = 1800) -> Built:
    """Build *crate_dir* for *provider* (``native``, ``process`` or ``wasm``)."""
    crate_dir = Path(crate_dir)
    name = _package(crate_dir)
    target = Path(target_dir) if target_dir else crate_dir / "target"
    args = [_cargo(), "build", "--manifest-path", str(crate_dir / "Cargo.toml"), "--message-format=json",
            "--target-dir", str(target)]
    profile = "release" if release else "debug"
    if release:
        args.append("--release")
    if provider == "native":
        args += ["--lib", "--features", "library"]
        artefact = target / profile / _LIB.get(sys.platform, "lib{}.so").format(name.replace("-", "_"))
    elif provider == "process":
        args += ["--features", "process", "--bin", f"{name}-process"]
        artefact = target / profile / (f"{name}-process" + (".exe" if sys.platform == "win32" else ""))
    elif provider == "wasm":
        args += ["--lib", "--target", "wasm32-wasip2"]
        artefact = target / "wasm32-wasip2" / profile / f"{name.replace('-', '_')}.wasm"
    else:
        raise ValueError(f"no provider {provider!r} (native, process or wasm)")
    env = {**os.environ, "CARGO_TERM_COLOR": "never"}
    try:
        out = subprocess.run(args, capture_output=True, text=True, timeout=timeout, env=env)
    except subprocess.TimeoutExpired:
        return Built(False, None, provider, [{"tier": 0, "rule": "rustc", "severity": "error", "plugin": "",
                                              "kind": "", "location": str(crate_dir),
                                              "message": f"the build took longer than {timeout:.0f} s"}])
    findings = errors_in(out.stdout.splitlines(), crate_dir)
    if out.returncode != 0 and not any(f["severity"] == "error" for f in findings):
        findings.append({"tier": 0, "rule": "rustc", "severity": "error", "plugin": "", "kind": "",
                         "location": str(crate_dir), "message": out.stderr.strip()[-2000:] or "cargo failed"})
    ok = out.returncode == 0 and artefact.exists()
    return Built(ok, artefact if ok else None, provider, findings, out.stderr[-4000:])


# ── the tools and the tiers ──────────────────────────────────────────────

_TOOLS = {"weave-component": "weave-provider", "weave-conform": "weave-provider",
          "weave-lint-rust": "weave-lint-rust", "weave-lint": "weave-lint"}


def tool(name: str) -> Path:
    """The workspace binary *name*, built (debug) the first time it is asked for."""
    exe = name + (".exe" if sys.platform == "win32" else "")
    folders = [os.environ.get("WEAVE_RUST_TOOLS")] if os.environ.get("WEAVE_RUST_TOOLS") else []
    folders += [str(RUST_ROOT / "target" / "release"), str(RUST_ROOT / "target" / "debug")]
    for folder in folders:
        p = Path(folder) / exe
        if p.is_file():
            return p
    found = shutil.which(name)
    if found:
        return Path(found)
    package = _TOOLS[name]
    out = subprocess.run([_cargo(), "build", "--manifest-path", str(RUST_ROOT / "Cargo.toml"), "-p", package,
                          "--bin", name], capture_output=True, text=True, timeout=3600)
    p = RUST_ROOT / "target" / "debug" / exe
    if out.returncode != 0 or not p.is_file():
        raise RuntimeError(f"{name} could not be built: {out.stderr[-2000:]}")
    return p


def declarations_of(artefact: os.PathLike, provider: str = "native") -> List[Dict[str, Any]]:
    """What a built artefact declares, as the host would read it."""
    out = subprocess.run([str(tool("weave-component")), str(artefact), "--provider", provider,
                          "--declarations", "-"], capture_output=True, text=True, timeout=300)
    if out.returncode != 0:
        raise RuntimeError(out.stderr.strip() or "weave-component failed")
    return json.loads(out.stdout)["declarations"]


def tier1(declarations: Sequence[Mapping[str, Any]], plugin: str = "") -> List[Dict[str, Any]]:
    """Tier 1, the declaration lint: the workspace's ``weave-lint`` over the
    declarations' JSON (this SDK carries no Rust extension of its own)."""
    out = subprocess.run([str(tool("weave-lint")), "-", "--format", "json", "--plugin", plugin],
                         input=json.dumps({"declarations": list(declarations)}),
                         capture_output=True, text=True, timeout=300)
    try:
        rows = json.loads(out.stdout or "[]")
    except ValueError:
        rows = [{"tier": 1, "rule": "tier1", "severity": "error", "plugin": plugin, "kind": "",
                 "location": "", "message": (out.stderr or out.stdout).strip()[-2000:] or "tier 1 did not run"}]
    return [dict(r, tier=1) for r in rows]


def _json_tier(args: List[str], tier: int, timeout: float) -> List[Dict[str, Any]]:
    out = subprocess.run(args, capture_output=True, text=True, timeout=timeout)
    try:
        doc = json.loads(out.stdout[out.stdout.find("{"):]) if "{" in out.stdout else None
    except ValueError:
        doc = None
    if doc is None:
        return [{"tier": tier, "rule": f"tier{tier}", "severity": "error", "plugin": "", "kind": "",
                 "location": "", "message": (out.stderr or out.stdout).strip()[-2000:] or f"tier {tier} did not run"}]
    return [dict(f, tier=tier) for f in doc.get("findings", [])]


def tier2(set_dir: os.PathLike, *, component: Optional[str] = None, tolerance: Optional[float] = None,
          runs: Optional[int] = None, timeout: float = 900) -> List[Dict[str, Any]]:
    """Tier 2, conformance: the set's components run their declared examples."""
    args = [str(tool("weave-conform")), str(set_dir), "--json"]
    if component:
        args += ["--component", component]
    if tolerance is not None:
        args += ["--tolerance", repr(float(tolerance))]
    if runs is not None:
        args += ["--runs", str(int(runs))]
    return _json_tier(args, 2, timeout)


def tier3(crate_dir: os.PathLike, *, plugin: str = "", clippy: bool = True,
          target_dir: Optional[os.PathLike] = None, timeout: float = 1800) -> List[Dict[str, Any]]:
    """Tier 3, the Rust code lint (Weave's rules, then Clippy's)."""
    args = [str(tool("weave-lint-rust")), str(crate_dir), "--json"]
    if plugin:
        args += ["--plugin", plugin]
    if not clippy:
        args.append("--no-clippy")
    if target_dir:
        args += ["--target-dir", str(target_dir)]
    return _json_tier(args, 3, timeout)


def put_component(text: str, component_id: str, entry: str) -> str:
    """Manifest *text* with the ``[[component]]`` whose id is *component_id*
    replaced by *entry* (a whole ``[[component]]`` table), or *entry*
    appended: the other components and the set's own tables stay as they are."""
    blocks = re.split(r"(?m)^(?=\[\[component\]\]\s*$)", text)
    head, comps = blocks[0], blocks[1:]
    ident = re.compile(r'(?m)^\s*id\s*=\s*"([^"]*)"')
    kept = [b for b in comps if (ident.search(b) or [None, None])[1] != component_id]
    entry = entry.strip() + "\n"
    parts = [head.rstrip() + "\n"] + [b.rstrip() + "\n" for b in kept] + [entry]
    return "\n".join(parts)


def manifest_head(set_id: str, *, version: str = "0.1.0", description: str = "",
                  capabilities: Mapping[str, Any] = None) -> str:
    """A new set's ``[plugin]`` table (and ``[capabilities]``, if any)."""
    caps = "".join(f"{k} = {json.dumps(v)}\n" for k, v in (capabilities or {}).items())
    return (f'format = "weave-plugin 1.0"\n\n[plugin]\nid = "{set_id}"\nversion = "{version}"\n'
            f'weave = ">=0.1, <0.2"\n' + (f"description = {json.dumps(description)}\n" if description else "")
            + (f"\n[capabilities]\n{caps}" if caps else ""))


def write_set(set_dir: os.PathLike, set_id: str, artefact: os.PathLike, provider: str = "native", *,
              component: Optional[str] = None, capabilities: Mapping[str, Any] = None,
              version: str = "0.1.0", description: str = "") -> Path:
    """Put a built component into the set at *set_dir*: the artefact under
    ``bin/`` and its ``[[component]]`` entry (``weave-component``) in the
    manifest, replacing the component of the same id. A set that does not
    exist yet is made, its manifest headed by *set_id*, *version*,
    *description* and *capabilities*."""
    set_dir, artefact = Path(set_dir), Path(artefact)
    (set_dir / "bin").mkdir(parents=True, exist_ok=True)
    manifest = set_dir / "weave-plugin.toml"
    target = set_dir / "bin" / artefact.name
    if target.resolve() != artefact.resolve():
        # A new file, never one written over in place: a loaded library is
        # mapped from its file, and a reload is told apart by the digest.
        tmp = target.with_name(target.name + ".new")
        shutil.copy2(artefact, tmp)
        os.replace(tmp, target)
    component = component or f"{set_id}.kernels"
    args = [str(tool("weave-component")), str(target), "--provider", provider, "--id", component,
            "--path", f"bin/{artefact.name}"]
    out = subprocess.run(args, capture_output=True, text=True, timeout=300)
    if out.returncode != 0:
        raise RuntimeError(out.stderr.strip() or "weave-component failed")
    text = manifest.read_text() if manifest.is_file() else manifest_head(
        set_id, version=version, description=description, capabilities=capabilities)
    manifest.write_text(put_component(text, component, out.stdout))
    return set_dir


def check(crate_dir: os.PathLike, built: Built, set_dir: os.PathLike, *, plugin: str = "",
          component: Optional[str] = None, tolerance: Optional[float] = None,
          clippy: bool = True, target_dir: Optional[os.PathLike] = None) -> Dict[str, Any]:
    """Tiers 1 to 3 on a built crate in its set: ``{"tiers": {1: [...], 2:
    [...], 3: [...]}, "errors": n, "warnings": n, "ok": bool}``. Tier 2 runs
    only when tier 1 has no error (a declaration that does not lint is not
    worth running)."""
    tiers: Dict[int, List[Dict[str, Any]]] = {1: [], 2: [], 3: []}
    if built.ok and built.artefact is not None:
        tiers[1] = tier1(declarations_of(built.artefact, built.provider), plugin)
        if not any(f.get("severity") == "error" for f in tiers[1]):
            tiers[2] = tier2(set_dir, component=component, tolerance=tolerance)
    tiers[3] = tier3(crate_dir, plugin=plugin, clippy=clippy, target_dir=target_dir)
    every = [f for fs in tiers.values() for f in fs]
    errors = sum(f.get("severity") == "error" for f in every)
    return {"tiers": tiers, "errors": errors, "warnings": sum(f.get("severity") == "warning" for f in every),
            "ok": built.ok and errors == 0}
