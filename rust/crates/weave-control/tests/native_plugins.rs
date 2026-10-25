//! The Rust-only Weave's plugin host (`NativeSession::with_plugins`): the
//! `plugins.*` methods of weave-control 1.1-draft over a native library,
//! with no Python in the process.
#![cfg(feature = "plugins")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use serde_json::{json, Value as J};
use weave_control::native::NativeSession;
use weave_control::{Control, RpcError};

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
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
        let name = if cfg!(target_os = "macos") { "libdemo_kernels.dylib" } else if cfg!(windows) { "demo_kernels.dll" } else { "libdemo_kernels.so" };
        target.join("debug").join(name)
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
    std::fs::write(
        dir.join("weave-plugin.toml"),
        format!(
            "[plugin]\nid = \"{id}\"\nversion = \"0.1.0\"\nweave = \">=0.1, <0.2\"\n\n[capabilities]\nthreads = true\n\n\
             [[component]]\nid = \"{id}.kernels\"\nprovider = \"native\"\npath = \"bin/{name}\"\n\
             contract = \"weave-node 1.1\"\nnodes = [\"DemoCounter\", \"DemoFail\", \"DemoGain\", \"DemoSpin\"]\n"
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
    assert_eq!((set["id"].as_str(), set["short_id"].as_str(), set["unreviewed"].as_bool()), (Some("local/scratch"), Some("scratch"), Some(true)));
    let kinds = ok(&mut c, &mut s, "graph.kinds", json!({}));
    let gain = kinds["kinds"].as_array().unwrap().iter().find(|d| d["kind"] == "DemoGain").expect("served");
    assert!(gain["meta"]["tags"].as_array().unwrap().iter().any(|t| t == "unreviewed"), "a scratch set's kind");

    let k = ok(&mut c, &mut s, "node.add", json!({"kind": "weave.core.constant", "params": {"value": [1.0, 2.0]}}))["uid"]
        .as_str().unwrap().to_string();
    let g = ok(&mut c, &mut s, "node.add", json!({"kind": "DemoGain", "params": {"k": 3.0}}))["uid"].as_str().unwrap().to_string();
    ok(&mut c, &mut s, "wire.connect", json!({"src": k, "output": "out", "dst": g, "input": "signal", "check_types": false}));
    assert_eq!(ok(&mut c, &mut s, "node.request", json!({"uid": g, "port": "out"}))["value"], json!([3.0, 6.0]));

    let out = ok(&mut c, &mut s, "plugins.unload", json!({"set": "scratch"}));
    assert_eq!(out, json!({"set": "local/scratch", "kinds": ["DemoCounter", "DemoFail", "DemoGain", "DemoSpin"], "open": 1}));
    assert!(c.call(&mut s, "node.add", &json!({"kind": "DemoGain"})).is_err(), "no new node of an unloaded kind");
    assert!(c.call(&mut s, "plugins.unload", &json!({"set": "scratch"})).is_err_and(|e| e.code == RpcError::REFUSED));
    ok(&mut c, &mut s, "param.set", json!({"uid": g, "name": "k", "value": 4.0}));
    assert_eq!(ok(&mut c, &mut s, "node.request", json!({"uid": g, "port": "out"}))["value"], json!([4.0, 8.0]),
               "the open node runs on");

    ok(&mut c, &mut s, "events.take", json!({}));
    assert_eq!(ok(&mut c, &mut s, "plugins.load", json!({}))["loaded"], json!(["local/scratch"]));
    assert!(rebound(&mut c, &mut s, &g), "the open node moved to the loaded build");
    assert_eq!(ok(&mut c, &mut s, "node.request", json!({"uid": g, "port": "out"}))["value"], json!([4.0, 8.0]));

    // A rebuilt artefact reloads in place.
    let bin = root.join("scratch").join("bin").join(demo_library().file_name().unwrap());
    let mut bytes = std::fs::read(&bin).unwrap();
    bytes.extend_from_slice(b"\0rebuilt");
    let tmp = bin.with_extension("new");
    std::fs::write(&tmp, bytes).unwrap();
    std::fs::rename(&tmp, &bin).unwrap();
    let reports = ok(&mut c, &mut s, "plugins.reload", json!({}))["reports"].clone();
    assert_eq!((reports[0]["outcome"].as_str(), reports[0]["swapped"].as_u64()), (Some("loaded"), Some(1)), "{reports}");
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
    std::fs::write(dir.join("weave-plugin.toml"), text.replace("threads = true", "threads = true\nnet = [\"example.org\"]")).unwrap();
    let mut s = NativeSession::with_plugins(vec![root.clone()], None, false, None).unwrap();
    let report = ok(&mut c, &mut s, "plugins.load", json!({}));
    assert_eq!(report["refused"], json!(["local/netty"]), "the API never grants: {report}");
    assert_eq!(ok(&mut c, &mut s, "plugins.list", json!({}))["refused"][0]["id"], "local/netty");
    let _ = std::fs::remove_dir_all(&root);
}
