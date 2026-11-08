// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Building guests and writing plugin sets, for the provider tests.
#![allow(dead_code)]

pub mod cguest;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};

use weave_contracts::Policy;
use weave_core::document::Document;
use weave_core::kernels::Catalog;
use weave_core::{Engine, Factories, NodeFactory, Value};
use weave_plugin::{Always, Grants, Host, ProviderKind};
use weave_provider::{Components, Registry};

pub fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// Where guests are built: a target folder of their own, so a build from a
/// running test never waits on the workspace's lock.
pub fn guest_target() -> PathBuf {
    workspace().join("target").join("p4-guests")
}

/// `cargo build` of *manifest* with *args*, into [`guest_target`].
pub fn cargo_build(manifest: &Path, args: &[&str]) -> std::time::Duration {
    let t = std::time::Instant::now();
    let out = Command::new(env!("CARGO"))
        .arg("build")
        .arg("--manifest-path")
        .arg(manifest)
        .args(args)
        .env("CARGO_TARGET_DIR", guest_target())
        .output()
        .expect("cargo");
    assert!(out.status.success(), "cargo build {args:?}:\n{}", String::from_utf8_lossy(&out.stderr));
    t.elapsed()
}

fn demo_manifest() -> PathBuf {
    workspace().join("plugins/demo-kernels/Cargo.toml")
}

pub fn lib_name(stem: &str) -> String {
    if cfg!(target_os = "windows") {
        format!("{stem}.dll")
    } else if cfg!(target_os = "macos") {
        format!("lib{stem}.dylib")
    } else {
        format!("lib{stem}.so")
    }
}

/// demo-kernels as a native library.
pub fn demo_library() -> PathBuf {
    static P: OnceLock<PathBuf> = OnceLock::new();
    P.get_or_init(|| {
        cargo_build(&demo_manifest(), &["-p", "demo-kernels", "--lib", "--features", "library"]);
        guest_target().join("debug").join(lib_name("demo_kernels"))
    })
    .clone()
}

/// demo-kernels as a child process.
pub fn demo_process() -> PathBuf {
    static P: OnceLock<PathBuf> = OnceLock::new();
    P.get_or_init(|| {
        cargo_build(&demo_manifest(), &["-p", "demo-kernels", "--features", "process", "--bin", "demo-kernels-process"]);
        guest_target().join("debug").join(format!("demo-kernels-process{}", std::env::consts::EXE_SUFFIX))
    })
    .clone()
}

/// A fresh scratch folder.
pub fn scratch(name: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir()
        .join(format!("weave-p4-{name}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A set `id` under *root* with one component: *artefact* copied in as
/// `bin/<name>`.
pub fn write_set(root: &Path, id: &str, provider: &str, artefact: &Path, contract: &str, nodes: &[&str]) -> PathBuf {
    let dir = root.join(id);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    let name = artefact.file_name().unwrap().to_str().unwrap();
    std::fs::copy(artefact, dir.join("bin").join(name)).unwrap();
    let nodes: Vec<String> = nodes.iter().map(|n| format!("{n:?}")).collect();
    std::fs::write(
        dir.join("weave-plugin.toml"),
        format!(
            "[plugin]\nid = \"{id}\"\nversion = \"0.1.0\"\nweave = \">=0.1, <0.2\"\n\n[capabilities]\nthreads = true\n\n\
             [[component]]\nid = \"{id}.kernels\"\nprovider = \"{provider}\"\npath = \"bin/{name}\"\n\
             contract = \"{contract}\"\nnodes = [{}]\n",
            nodes.join(", ")
        ),
    )
    .unwrap();
    dir
}

pub const DEMO_KINDS: &[&str] = &["DemoCounter", "DemoFail", "DemoGain", "DemoSpin"];

/// A plugin host that binds drafts, with a provider over *registry*.
pub fn host() -> Host {
    let info = weave_plugin::host_info("0.1.0",
        &[ProviderKind::Native, ProviderKind::Process, ProviderKind::Wasm, ProviderKind::Python], &[],
        Policy { drafts: true }).unwrap();
    let mut info = info;
    info.libraries = true;
    Host::new(info, Grants::in_memory())
}

/// An engine and a document over the core's kernels and the plugins'.
pub struct Doc {
    pub engine: Arc<Mutex<Engine>>,
    pub doc: Document,
    pub now: u64,
}

impl Doc {
    pub fn new(registry: &Registry) -> Doc {
        let factory: Arc<dyn NodeFactory> =
            Arc::new(Factories(vec![Arc::new(Catalog::builtin()), Arc::new(registry.clone())]));
        let mut eng = Engine::new();
        eng.record_events(true);
        Doc { engine: Arc::new(Mutex::new(eng)), doc: Document::new(factory), now: 0 }
    }

    fn tick(&mut self) -> u64 {
        self.now += 10_000;
        self.now
    }

    /// Let the history close what is pending (it waits on the fence).
    pub fn settle(&mut self) {
        for _ in 0..8 {
            let now = self.tick();
            let e = self.engine.lock().unwrap();
            self.doc.tick(&e, now);
        }
    }

    /// Undo or redo one step; whether there was one.
    pub fn undo(&mut self) -> bool {
        self.settle();
        let now = self.tick();
        let mut e = self.engine.lock().unwrap();
        self.doc.undo(&mut e, now).unwrap()
    }

    pub fn redo(&mut self) -> bool {
        self.settle();
        let now = self.tick();
        let mut e = self.engine.lock().unwrap();
        self.doc.redo(&mut e, now).unwrap()
    }

    pub fn add(&mut self, class: &str) -> String {
        let now = self.tick();
        let mut e = self.engine.lock().unwrap();
        self.doc.add_node(&mut e, class, (0.0, 0.0), now).unwrap()
    }

    pub fn constant(&mut self, value: Value) -> String {
        let uid = self.add("weave.core.constant");
        self.set(&uid, "value", value);
        uid
    }

    pub fn set(&mut self, uid: &str, name: &str, value: Value) {
        let now = self.tick();
        let mut e = self.engine.lock().unwrap();
        self.doc
            .set_param(&mut e, uid, name, value, weave_core::history::Coalesce::Window, now)
            .unwrap();
    }

    pub fn wire(&mut self, src: &str, output: &str, dst: &str, input: &str) {
        let now = self.tick();
        let mut e = self.engine.lock().unwrap();
        self.doc.connect(&mut e, src, output, dst, input, now).unwrap();
    }

    pub fn id(&mut self, uid: &str) -> weave_core::NodeId {
        let e = self.engine.lock().unwrap();
        self.doc.resolve(&e, uid).unwrap()
    }

    pub fn request(&mut self, uid: &str, port: &str) -> Value {
        let id = self.id(uid);
        self.engine.lock().unwrap().request(id, port).unwrap()
    }

    pub fn error(&mut self, uid: &str) -> Option<String> {
        let id = self.id(uid);
        self.engine.lock().unwrap().last_error(id).unwrap().map(|e| e.message.clone())
    }
}

/// Load *roots* into *host* with a fresh [`Components`].
pub fn load(host: &mut Host, roots: &[PathBuf]) -> (Components, weave_plugin::Report) {
    let mut c = Components::default();
    let report = host.load(roots, &mut c, &mut Always(true));
    (c, report)
}

pub fn floats(v: &Value) -> Vec<f64> {
    match v {
        Value::Array(a) => a.to_f64(),
        Value::List(items) => items.iter().filter_map(Value::as_f64).collect(),
        other => panic!("not an array: {other:?}"),
    }
}
