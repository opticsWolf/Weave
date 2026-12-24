// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Rust-only Weave's plugin host (`NativeSession::with_plugins`): the
//! `plugins.*` methods of weave-control 1.1-draft over a native library,
//! with no Python in the process.
#![cfg(feature = "plugins")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use serde_json::{Value as J, json};
use weave_control::native::NativeSession;
use weave_control::{Control, RpcError};

/// The workspace root, as Windows spells it plainly: `canonicalize` answers
/// `\\?\C:\...`, and a linker given that verbatim form reports `LNK1181`
/// (AM-13).
fn workspace() -> PathBuf {
    plain(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap())
}

/// *path* without a `VerbatimDisk` `\\?\` prefix (`\\?\C:\x` -> `C:\x`).
/// It comes off the text because `Path::strip_prefix` cannot take it:
/// `\\?\C:` is a single `Prefix` component. A UNC verbatim path
/// (`\\?\UNC\server\share`) is left whole.
fn plain(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy().into_owned();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

/// demo-kernels as a native library, built into the guests' own target.
fn demo_library() -> PathBuf {
    static P: OnceLock<PathBuf> = OnceLock::new();
    P.get_or_init(|| {
        let target = workspace().join("target").join("p4-guests");
        let out = Command::new(env!("CARGO"))
            .args(["build", "--manifest-path"])
            .arg(workspace().join("plugins/demo-kernels/Cargo.toml"))
            .args(["-p", "demo-kernels", "--lib", "--features", "library"])
            .env("CARGO_TARGET_DIR", &target)
            .output()
            .expect("cargo");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let name = if cfg!(target_os = "macos") {
            "libdemo_kernels.dylib"
        } else if cfg!(windows) {
            "demo_kernels.dll"
        } else {
            "libdemo_kernels.so"
        };
        target.join("debug").join(name)
    })
    .clone()
}

/// demo-kernels as a WASM component (`wasm32-wasip2`), or `None` on a
/// machine without the target.
#[cfg(feature = "plugins-wasm")]
fn demo_component() -> Option<PathBuf> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| {
        let target = workspace().join("target").join("p4-guests");
        let out = Command::new(env!("CARGO"))
            .args(["build", "--manifest-path"])
            .arg(workspace().join("plugins/demo-kernels/Cargo.toml"))
            .args(["-p", "demo-kernels", "--lib", "--release", "--target", "wasm32-wasip2"])
            .env("CARGO_TARGET_DIR", &target)
            .output()
            .expect("cargo");
        if !out.status.success() {
            eprintln!("no wasm32-wasip2 build: {}", String::from_utf8_lossy(&out.stderr));
            return None;
        }
        Some(target.join("wasm32-wasip2").join("release").join("demo_kernels.wasm"))
    })
    .clone()
}

fn fresh(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("weave-native-plugins-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write_set(root: &Path, id: &str) -> PathBuf {
    let lib = demo_library();
    let dir = root.join(id);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    let name = lib.file_name().unwrap().to_str().unwrap().to_string();
    std::fs::copy(&lib, dir.join("bin").join(&name)).unwrap();
    // The `weave` range is open on purpose: the host's own version moves with
    // every release, so a closed range would refuse the set (WL305) on a
    // bump. The refusal a closed range earns is weave-plugin's to test
    // (`host.rs`), not this suite's.
    std::fs::write(
        dir.join("weave-plugin.toml"),
        format!(
            "[plugin]\nid = \"{id}\"\nversion = \"0.1.0\"\nweave = \">=0.1\"\n\n[capabilities]\nthreads = true\n\n\
             [[component]]\nid = \"{id}.kernels\"\nprovider = \"native\"\npath = \"bin/{name}\"\n\
             contract = \"weave-node 2.0\"\nnodes = [\"DemoCounter\", \"DemoFail\", \"DemoGain\", \"DemoSpin\"]\n"
        ),
    )
    .unwrap();
    dir
}

fn write_typed_set(root: &Path, id: &str, port_types: &str) -> PathBuf {
    let lib = demo_library();
    let dir = root.join(id);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    let name = lib.file_name().unwrap().to_str().unwrap().to_string();
    std::fs::copy(&lib, dir.join("bin").join(&name)).unwrap();
    std::fs::write(
        dir.join("weave-plugin.toml"),
        format!(
            "format = \"weave-plugin 1.3\"\n[plugin]\npublisher = \"test\"\nid = \"{id}\"\nversion = \"0.1.0\"\nweave = \">=0.1\"\n\n\
             [capabilities]\nthreads = true\n\n{port_types}\n\
             [[component]]\nid = \"{id}.kernels\"\nprovider = \"native\"\npath = \"bin/{name}\"\n\
             contract = \"weave-node 2.0\"\nnodes = [\"DemoCounter\", \"DemoFail\", \"DemoGain\", \"DemoSpin\"]\n"
        ),
    )
    .unwrap();
    dir
}

fn ok(c: &mut Control, s: &mut NativeSession, method: &str, params: J) -> J {
    c.call(s, method, &params).unwrap_or_else(|e| panic!("{method}: {e}"))
}

fn rebound(c: &mut Control, s: &mut NativeSession, uid: &str) -> bool {
    ok(c, s, "events.take", json!({}))["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "rebound" && e["uid"] == uid)
}

#[test]
fn a_rust_only_weave_loads_unloads_and_reloads_a_plugin_set() {
    let root = fresh("load");
    write_set(&root, "scratch");
    let mut c = Control::new().with_drafts(true);
    let mut s = NativeSession::with_plugins(vec![root.clone()], None, true, None).unwrap();
    let report = ok(&mut c, &mut s, "plugins.load", json!({}));
    assert_eq!(report["loaded"], json!(["local/scratch"]), "{report}");
    let listed = ok(&mut c, &mut s, "plugins.list", json!({}));
    let set = &listed["sets"][0];
    assert_eq!(
        (set["id"].as_str(), set["short_id"].as_str(), set["unreviewed"].as_bool()),
        (Some("local/scratch"), Some("scratch"), Some(true))
    );
    let kinds = ok(&mut c, &mut s, "graph.kinds", json!({"detail": "full"}));
    let gain = kinds["kinds"].as_array().unwrap().iter().find(|d| d["kind"] == "DemoGain").expect("served");
    assert!(
        gain["meta"]["tags"].as_array().unwrap().iter().any(|t| t == "unreviewed"),
        "a scratch set's kind"
    );

    let k = ok(
        &mut c,
        &mut s,
        "node.add",
        json!({"kind": "weave.core.constant", "params": {"value": [1.0, 2.0]}}),
    )["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let g = ok(&mut c, &mut s, "node.add", json!({"kind": "DemoGain", "params": {"k": 3.0}}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    ok(
        &mut c,
        &mut s,
        "wire.connect",
        json!({"src": k, "output": "out", "dst": g, "input": "signal", "check_types": false}),
    );
    assert_eq!(
        ok(&mut c, &mut s, "node.request", json!({"uid": g, "port": "out"}))["value"],
        json!([3.0, 6.0])
    );

    let out = ok(&mut c, &mut s, "plugins.unload", json!({"set": "scratch"}));
    assert_eq!(
        out,
        json!({"set": "local/scratch", "kinds": ["DemoCounter", "DemoFail", "DemoGain", "DemoSpin"], "open": 1})
    );
    assert!(
        c.call(&mut s, "node.add", &json!({"kind": "DemoGain"})).is_err(),
        "no new node of an unloaded kind"
    );
    let after = ok(&mut c, &mut s, "graph.kinds", json!({"query": "DemoGain"}));
    let row =
        after["kinds"].as_array().unwrap().iter().find(|r| r["kind"] == "DemoGain").expect("unloaded row");
    assert!(
        row["availability"].as_str().unwrap().starts_with("unavailable"),
        "an unloaded kind is listed unavailable: {row}"
    );
    assert!(
        c.call(&mut s, "plugins.unload", &json!({"set": "scratch"}))
            .is_err_and(|e| e.code == RpcError::REFUSED)
    );
    ok(&mut c, &mut s, "param.set", json!({"uid": g, "name": "k", "value": 4.0}));
    assert_eq!(
        ok(&mut c, &mut s, "node.request", json!({"uid": g, "port": "out"}))["value"],
        json!([4.0, 8.0]),
        "the open node runs on"
    );

    ok(&mut c, &mut s, "events.take", json!({}));
    assert_eq!(ok(&mut c, &mut s, "plugins.load", json!({}))["loaded"], json!(["local/scratch"]));
    assert!(rebound(&mut c, &mut s, &g), "the open node moved to the loaded build");
    assert_eq!(
        ok(&mut c, &mut s, "node.request", json!({"uid": g, "port": "out"}))["value"],
        json!([4.0, 8.0])
    );

    // A rebuilt artefact reloads in place.
    let bin = root.join("scratch").join("bin").join(demo_library().file_name().unwrap());
    let mut bytes = std::fs::read(&bin).unwrap();
    bytes.extend_from_slice(b"\0rebuilt");
    let tmp = bin.with_extension("new");
    std::fs::write(&tmp, bytes).unwrap();
    std::fs::rename(&tmp, &bin).unwrap();
    let reports = ok(&mut c, &mut s, "plugins.reload", json!({}))["reports"].clone();
    assert_eq!(
        (reports[0]["outcome"].as_str(), reports[0]["swapped"].as_u64()),
        (Some("loaded"), Some(1)),
        "{reports}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn plugin_port_types_register_on_load_unregister_on_unload_and_refuse_a_collision() {
    let root = fresh("port-types");
    let port_types = r#"[[port_type]]
name = "okf_graph"
base = "dict"
description = "An OKF graph handle."
encoding = "{\"path\": \"graph.okf\"}"
required_keys = ["path"]
schema = "schemas/okf_graph.json"
"#;
    write_typed_set(&root, "typed", port_types);
    let mut c = Control::new().with_drafts(true);
    let mut s = NativeSession::with_plugins(vec![root.clone()], None, true, None).unwrap();
    let report = ok(&mut c, &mut s, "plugins.load", json!({}));
    assert_eq!(report["loaded"], json!(["test/typed"]), "{report}");

    let types = ok(&mut c, &mut s, "types.describe", json!({"only": ["okf_graph"]}));
    let graph = &types["types"]["okf_graph"];
    assert_eq!(graph["description"], "An OKF graph handle.");
    assert_eq!(graph["encoding"], "{\"path\": \"graph.okf\"}");
    assert_eq!(graph["required_keys"], json!(["path"]));
    assert_eq!(graph["schema"], "schemas/okf_graph.json");
    assert_eq!(graph["casts"]["dict"], "lossless");

    let out = ok(&mut c, &mut s, "plugins.unload", json!({"set": "typed"}));
    assert_eq!(out["set"], "test/typed", "{out}");
    assert!(
        c.call(&mut s, "types.describe", &json!({"only": ["okf_graph"]})).is_err(),
        "unloading the set takes its port type back"
    );
    let report = ok(&mut c, &mut s, "plugins.load", json!({}));
    assert_eq!(report["loaded"], json!(["test/typed"]), "the unloaded set loads again: {report}");
    assert!(
        ok(&mut c, &mut s, "types.describe", json!({"only": ["okf_graph"]}))["types"]
            .get("okf_graph")
            .is_some()
    );

    write_typed_set(&root, "clash", port_types);
    let report = ok(&mut c, &mut s, "plugins.load", json!({}));
    let clash = report["sets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|set| set["id"] == "test/clash")
        .unwrap_or_else(|| panic!("no clash line: {report}"));
    assert_eq!(clash["outcome"], "refused", "{clash}");
    let findings = clash["findings"].to_string();
    assert!(
        findings.contains("WL330")
            && findings.contains("okf_graph")
            && findings.contains("already registered"),
        "{clash}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The interpreter Python workers run with, importing this checkout's
/// standalone `weave-node-py` SDK (`$WEAVE_PYTHON`, else the one on
/// `PATH`), or `None` when it cannot import `weave_node`. The SDK's `src`
/// is what goes on `PYTHONPATH`, so a worker imports it alone — the legacy
/// `weave` package at the repository root is only the fallback, for a
/// checkout from before the SDK was extracted.
fn worker_python() -> Option<()> {
    static P: OnceLock<bool> = OnceLock::new();
    let ok = *P.get_or_init(|| {
        let repo = workspace();
        let sdk = repo.join("sdk").join("python").join("src");
        let path = if sdk.is_dir() { sdk } else { repo };
        let (exe, _) = weave_control::python::python();
        let probe = Command::new(&exe).args(["-c", "import weave_node"]).env("PYTHONPATH", &path).output();
        match probe {
            Ok(o) if o.status.success() => {
                weave_control::python::set_python(exe, Some(path.into_os_string()));
                true
            }
            other => {
                eprintln!("no Python for workers ({}): {other:?}", exe.display());
                false
            }
        }
    });
    ok.then_some(())
}

const PY_NODES: &str = r#""""Python set test nodes."""
import os
from weave_node import node, Float


@node(outputs={"y": "float"}, category="Test", description="x times k")
def PyGain(x: float, k: float = Float("k", "Factor", default=2.0)) -> float:
    return (x or 0.0) * k


@node(outputs={"pid": "int"}, category="Test", description="the process it runs in")
def PyPid() -> int:
    return os.getpid()
"#;

/// A set with a `python` component: package `<id>_nodes`, its nodes in a
/// module of it (as a Python Weave's sets are laid out).
fn write_python_set(root: &Path, id: &str, nodes: &str) -> PathBuf {
    let dir = root.join(id);
    let pkg = dir.join(format!("{id}_nodes"));
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(pkg.join("__init__.py"), "").unwrap();
    std::fs::write(pkg.join("nodes.py"), nodes).unwrap();
    std::fs::write(
        dir.join("weave-plugin.toml"),
        format!(
            "[plugin]\nid = \"{id}\"\nversion = \"0.1.0\"\nweave = \">=0.1\"\n\n\
             [[component]]\nid = \"{id}.nodes\"\nprovider = \"python\"\nmodule = \"{id}_nodes\"\n\
             contract = \"weave-node 1.0\"\nnodes = [\"PyGain\", \"PyPid\"]\n"
        ),
    )
    .unwrap();
    dir
}

#[test]
fn a_rust_only_weave_runs_a_python_sets_nodes_in_workers() {
    if worker_python().is_none() {
        return;
    }
    let root = fresh("python");
    let dir = write_python_set(&root, "pyset", PY_NODES);
    write_python_set(&root, "empty", "X = 1\n");
    let mut c = Control::new().with_drafts(true);
    let mut s = NativeSession::with_plugins(vec![root.clone()], None, true, None).unwrap();
    let report = ok(&mut c, &mut s, "plugins.load", json!({}));
    assert_eq!(report["loaded"], json!(["local/pyset"]), "{report}");
    assert_eq!(report["refused"], json!(["local/empty"]), "a package with no nodes: {report}");

    let k = ok(&mut c, &mut s, "node.add", json!({"kind": "weave.core.constant", "params": {"value": 2.0}}))
        ["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let g = ok(&mut c, &mut s, "node.add", json!({"kind": "PyGain", "params": {"k": 3.0}}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    ok(
        &mut c,
        &mut s,
        "wire.connect",
        json!({"src": k, "output": "out", "dst": g, "input": "x", "check_types": false}),
    );
    assert_eq!(ok(&mut c, &mut s, "node.request", json!({"uid": g, "port": "y"}))["value"], json!(6.0));
    let p = ok(&mut c, &mut s, "node.add", json!({"kind": "PyPid"}))["uid"].as_str().unwrap().to_string();
    let pid = ok(&mut c, &mut s, "node.request", json!({"uid": p, "port": "pid"}))["value"].as_u64().unwrap();
    assert_ne!(pid, u64::from(std::process::id()), "in a worker, not here");

    // An edit to a module of the package (not its __init__.py) is a change
    // to the component; a reload restarts its workers on the new source.
    std::fs::write(
        dir.join("pyset_nodes").join("nodes.py"),
        PY_NODES.replace("(x or 0.0) * k", "(x or 0.0) * k + 1.0"),
    )
    .unwrap();
    let listed = ok(&mut c, &mut s, "plugins.list", json!({}));
    let set = listed["sets"].as_array().unwrap().iter().find(|s| s["id"] == "local/pyset").unwrap();
    assert_eq!(set["components"][0]["changed"], json!(true), "{set}");
    let reports = ok(&mut c, &mut s, "plugins.reload", json!({}))["reports"].clone();
    assert_eq!(reports[0]["outcome"].as_str(), Some("loaded"), "{reports}");
    ok(&mut c, &mut s, "param.set", json!({"uid": g, "name": "k", "value": 3.0}));
    assert_eq!(ok(&mut c, &mut s, "node.request", json!({"uid": g, "port": "y"}))["value"], json!(7.0));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn without_a_plugin_host_or_a_grant_nothing_loads() {
    let mut c = Control::new().with_drafts(true);
    let mut plain = NativeSession::with_catalog();
    assert!(c.call(&mut plain, "plugins.list", &json!({})).is_err_and(|e| e.code == RpcError::UNSUPPORTED));
    let root = fresh("grant");
    let dir = write_set(&root, "netty");
    let text = std::fs::read_to_string(dir.join("weave-plugin.toml")).unwrap();
    std::fs::write(
        dir.join("weave-plugin.toml"),
        text.replace("threads = true", "threads = true\nnet = [\"example.org\"]"),
    )
    .unwrap();
    let mut s = NativeSession::with_plugins(vec![root.clone()], None, false, None).unwrap();
    let report = ok(&mut c, &mut s, "plugins.load", json!({}));
    assert_eq!(report["refused"], json!(["local/netty"]), "the API never grants: {report}");
    assert_eq!(ok(&mut c, &mut s, "plugins.list", json!({}))["refused"][0]["id"], "local/netty");
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(feature = "plugins-wasm")]
#[test]
fn a_wasm_build_is_pinned_by_its_digest_in_the_projects_grants() {
    // D3: "always approve this build", kept with the project's grants.
    let Some(wasm) = demo_component() else { return };
    let root = fresh("pin");
    let (wasm_root, native_root) = (root.join("wasm"), root.join("native"));
    let dir = wasm_root.join("scratch_wasm");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::copy(&wasm, dir.join("bin/demo.wasm")).unwrap();
    std::fs::write(dir.join("weave-plugin.toml"),
        "[plugin]\nid = \"scratch_wasm\"\nversion = \"0.1.0\"\nweave = \">=0.1\"\n\n\
         [[component]]\nid = \"scratch_wasm.demo\"\nprovider = \"wasm\"\npath = \"bin/demo.wasm\"\n\
         contract = \"weave-node 2.0\"\nnodes = [\"DemoCounter\", \"DemoFail\", \"DemoGain\", \"DemoSpin\"]\n").unwrap();
    write_set(&native_root, "scratch");
    let grants = root.join("project/.weave/grants.json");
    let mut c = Control::new().with_drafts(true);
    let mut s =
        NativeSession::with_plugins(vec![wasm_root.clone()], Some(grants.as_path()), true, None).unwrap();
    let report = ok(&mut c, &mut s, "plugins.load", json!({}));
    assert_eq!(report["loaded"], json!(["local/scratch_wasm"]), "{report}");
    assert_eq!(
        ok(&mut c, &mut s, "plugins.list", json!({}))["sets"][0]["unreviewed"],
        json!(true),
        "a scratch set"
    );
    let k = ok(
        &mut c,
        &mut s,
        "node.add",
        json!({"kind": "weave.core.constant", "params": {"value": [1.0, 2.0]}}),
    )["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let g = ok(&mut c, &mut s, "node.add", json!({"kind": "DemoGain", "params": {"k": 3.0}}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    ok(
        &mut c,
        &mut s,
        "wire.connect",
        json!({"src": k, "output": "out", "dst": g, "input": "signal", "check_types": false}),
    );
    assert_eq!(
        ok(&mut c, &mut s, "node.request", json!({"uid": g, "port": "out"}))["value"],
        json!([3.0, 6.0]),
        "the SDK's WASM build computes"
    );

    let digest = |p: &Path| -> String {
        use sha2::Digest;
        sha2::Sha256::digest(std::fs::read(p).unwrap()).iter().map(|b| format!("{b:02x}")).collect()
    };
    let one = digest(&dir.join("bin/demo.wasm"));
    assert_eq!(ok(&mut c, &mut s, "plugins.pins", json!({}))["pins"], json!([]));
    let pin = ok(
        &mut c,
        &mut s,
        "plugins.pin",
        json!({"set": "scratch_wasm", "component": "scratch_wasm.demo", "sha256": one}),
    );
    assert_eq!(
        (pin["set"].as_str(), pin["new"].as_bool()),
        (Some("local/scratch_wasm"), Some(true)),
        "{pin}"
    );
    let kept: J = serde_json::from_str(&std::fs::read_to_string(&grants).unwrap()).unwrap();
    assert_eq!(
        kept["sets"]["local/scratch_wasm"]["pins"][0]["sha256"],
        json!(one),
        "in the project's grants: {kept}"
    );
    assert_eq!(
        ok(&mut c, &mut s, "plugins.pins", json!({"set": "scratch_wasm"}))["pins"][0]["component"],
        "scratch_wasm.demo"
    );

    // Never another digest; never native code.
    let other = c.call(
        &mut s,
        "plugins.pin",
        &json!({"set": "scratch_wasm", "component": "scratch_wasm.demo", "sha256": "0".repeat(64)}),
    );
    assert!(other.is_err_and(|e| e.message.contains("only the build approved")));
    let mut n =
        NativeSession::with_plugins(vec![native_root.clone()], Some(grants.as_path()), true, None).unwrap();
    ok(&mut c, &mut n, "plugins.load", json!({}));
    let lib = native_root.join("scratch/bin").join(demo_library().file_name().unwrap());
    let native = c.call(
        &mut n,
        "plugins.pin",
        &json!({"set": "scratch", "component": "scratch.kernels", "sha256": digest(&lib)}),
    );
    assert!(native.is_err_and(|e| e.code == RpcError::REFUSED && e.message.contains("only a WASM build")));
    drop(n);

    // A new session reads the pin back; unpinning takes it out of the file.
    drop(s);
    let mut s =
        NativeSession::with_plugins(vec![wasm_root.clone()], Some(grants.as_path()), true, None).unwrap();
    assert_eq!(ok(&mut c, &mut s, "plugins.pins", json!({}))["pins"][0]["sha256"], json!(one));
    assert_eq!(ok(&mut c, &mut s, "plugins.unpin", json!({"set": "scratch_wasm"}))["removed"], json!(1));
    let kept: J = serde_json::from_str(&std::fs::read_to_string(&grants).unwrap()).unwrap();
    assert!(kept["sets"]["local/scratch_wasm"].get("pins").is_none(), "{kept}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn reloading_a_set_prunes_its_kinds_from_unloaded_availability() {
    let root = fresh("prune-unloaded");
    write_set(&root, "demo");
    let mut c = Control::new().with_drafts(true);
    let mut s = NativeSession::with_plugins(vec![root.clone()], None, true, None).unwrap();

    ok(&mut c, &mut s, "plugins.load", json!({}));
    assert_eq!(ok(&mut c, &mut s, "kind.describe", json!({"kind": "DemoGain"}))["availability"], "available");

    ok(&mut c, &mut s, "plugins.unload", json!({"set": "demo"}));
    assert!(
        ok(&mut c, &mut s, "kind.describe", json!({"kind": "DemoGain"}))["availability"]
            .as_str()
            .unwrap_or("")
            .starts_with("unavailable")
    );

    ok(&mut c, &mut s, "plugins.load", json!({}));
    assert_eq!(ok(&mut c, &mut s, "kind.describe", json!({"kind": "DemoGain"}))["availability"], "available");
    let _ = std::fs::remove_dir_all(&root);
}

/// One request to a TCP server, and its answer.
fn over_tcp(stream: &mut std::io::BufReader<std::net::TcpStream>, method: &str) -> J {
    use std::io::{BufRead, Write};
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": method});
    writeln!(stream.get_mut(), "{line}").unwrap();
    let mut answer = String::new();
    stream.read_line(&mut answer).unwrap();
    serde_json::from_str(&answer).unwrap_or_else(|e| panic!("{e}: {answer:?}"))
}

/// A front end of another process gets a set's icons as text, with no leave
/// to manage plugins; a reload and an unload change what it gets.
#[test]
fn a_sets_icons_reach_a_remote_front_end_and_follow_reload_and_unload() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use weave_control::server::{Protocol, Server, TcpConfig};

    let root = fresh("icons");
    let dir = write_set(&root, "scratch");
    let svg = |d: &str| {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="{d}"/></svg>"#)
    };
    std::fs::create_dir_all(dir.join("icons")).unwrap();
    std::fs::write(dir.join("icons/star.svg"), svg("M1 1")).unwrap();

    let mut server = Server::new();
    let addr = server.listen_tcp(TcpConfig::loopback("127.0.0.1:0"), Protocol::Control).unwrap();
    let (stop, roots) = (Arc::new(AtomicBool::new(false)), vec![root.clone()]);
    let (flag, star) = (stop.clone(), dir.join("icons/star.svg"));
    let (steps, todo) = std::sync::mpsc::channel::<&str>();
    let (done, waited) = std::sync::mpsc::channel::<()>();
    let serving = std::thread::spawn(move || {
        let mut control = Control::new().with_drafts(true);
        let mut s = NativeSession::with_plugins(roots, None, true, None).unwrap();
        ok(&mut control, &mut s, "plugins.load", json!({}));
        done.send(()).unwrap();
        while !flag.load(Ordering::Acquire) {
            if let Ok(method) = todo.try_recv() {
                ok(
                    &mut control,
                    &mut s,
                    method,
                    if method == "plugins.unload" { json!({"set": "scratch"}) } else { json!({}) },
                );
                done.send(()).unwrap();
            }
            server.poll(&mut control, &mut s);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    });
    waited.recv().unwrap();
    let mut remote = std::io::BufReader::new(std::net::TcpStream::connect(addr).unwrap());
    let got = over_tcp(&mut remote, "kind.icons");
    let set = &got["result"]["sets"][0];
    assert_eq!(set["set"], "local/scratch", "{got}");
    assert!(set["kinds"].as_array().unwrap().iter().any(|k| k == "DemoGain"), "{got}");
    assert!(set["icons"]["star"].as_str().unwrap().contains("M1 1"), "{got}");

    std::fs::write(&star, svg("M2 2")).unwrap();
    steps.send("plugins.reload").unwrap();
    waited.recv().unwrap();
    let got = over_tcp(&mut remote, "kind.icons");
    assert!(got["result"]["sets"][0]["icons"]["star"].as_str().unwrap().contains("M2 2"), "{got}");

    steps.send("plugins.unload").unwrap();
    waited.recv().unwrap();
    let sets = over_tcp(&mut remote, "kind.icons")["result"]["sets"].clone();
    assert!(!sets.as_array().unwrap().iter().any(|s| s["set"] == "local/scratch"), "{sets}");

    stop.store(true, Ordering::Release);
    serving.join().unwrap();
    let _ = std::fs::remove_dir_all(&root);
}
