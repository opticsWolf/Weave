// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Building guests and writing plugin sets, for the provider tests.
#![allow(dead_code)]

pub mod cguest;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};

use weave_contracts::Policy;
use weave_core::declaration::Declaration;
use weave_core::document::Document;
use weave_core::kernels::Catalog;
use weave_core::{Engine, Factories, NodeFactory, Value};
use weave_node::{
    HookKind as SdkHookKind, Host as SdkHost, Inputs as SdkInputs, NodeUi as SdkNodeUi, Plugin as SdkPlugin,
    Value as SdkValue,
};
use weave_plugin::{Always, Grants, Host, ProviderKind};
use weave_provider::backend::{read_declarations, Backend, HookOutcome};
use weave_provider::{Components, Registry};

/// The workspace root, as Windows spells it plainly: `canonicalize` answers
/// `\\?\C:\...`, and a linker given that verbatim form reports `LNK1181`
/// (AM-13).
pub fn workspace() -> PathBuf {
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
        .arg("--offline")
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
        cargo_build(
            &demo_manifest(),
            &["-p", "demo-kernels", "--features", "process", "--bin", "demo-kernels-process"],
        );
        guest_target().join("debug").join(format!("demo-kernels-process{}", std::env::consts::EXE_SUFFIX))
    })
    .clone()
}

/// A fresh scratch folder.
pub fn scratch(name: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "weave-p4-{name}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A set `id` under *root* with one component: *artefact* copied in as
/// `bin/<name>`.
pub fn write_set(
    root: &Path,
    id: &str,
    provider: &str,
    artefact: &Path,
    contract: &str,
    nodes: &[&str],
) -> PathBuf {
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
    let info = weave_plugin::host_info(
        "0.1.0",
        &[ProviderKind::Native, ProviderKind::Process, ProviderKind::Wasm, ProviderKind::Python],
        &[],
        Policy { drafts: true },
    )
    .unwrap();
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
        eng.events().record_events(true);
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
        self.doc.set_param(&mut e, uid, name, value, weave_core::history::Coalesce::Window, now).unwrap();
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
        self.engine.lock().unwrap().node(id).unwrap().last_error().map(|e| e.message.clone())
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

/// Stage the `parity-kernels` fixture crate into `target/p4-guests/parity-crate`
/// with the workspace `Cargo.lock` so building leaves `tests/fixtures/` clean.
fn parity_manifest() -> PathBuf {
    static M: OnceLock<PathBuf> = OnceLock::new();
    M.get_or_init(|| {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/parity-kernels");
        let dst = guest_target().join("parity-crate");
        std::fs::create_dir_all(dst.join("src/bin")).unwrap();
        std::fs::copy(src.join("src/bin/process.rs"), dst.join("src/bin/process.rs")).unwrap();
        std::fs::copy(workspace().join("plugins/demo-kernels/src/parity.rs"), dst.join("src/parity.rs")).unwrap();
        std::fs::write(dst.join("src/lib.rs"), "mod parity;\nweave_node::export!(parity::ParityNode);\n").unwrap();
        let sdk = workspace().join("sdk/rust/weave-node");
        std::fs::write(
            dst.join("Cargo.toml"),
            format!(
                "[package]\nname = \"parity-kernels\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                 [lib]\ncrate-type = [\"cdylib\", \"rlib\"]\n\n\
                 [features]\nlibrary = []\nprocess = []\ncheck-wasm = [\"weave-node/check-wasm\"]\n\n\
                 [dependencies]\n\
                 weave-node = {{ path = {:?}, features = [\"rayon\"] }}\n\n\
                 [[bin]]\nname = \"parity-kernels-process\"\npath = \"src/bin/process.rs\"\nrequired-features = [\"process\"]\n\n\
                 [workspace]\n",
                sdk.display().to_string(),
            ),
        )
        .unwrap();
        std::fs::copy(workspace().join("Cargo.lock"), dst.join("Cargo.lock")).unwrap();
        dst.join("Cargo.toml")
    })
    .clone()
}

/// `parity-kernels` built as a native library (`cdylib`).
pub fn parity_library() -> PathBuf {
    static P: OnceLock<PathBuf> = OnceLock::new();
    P.get_or_init(|| {
        cargo_build(&parity_manifest(), &["-p", "parity-kernels", "--lib", "--features", "library"]);
        guest_target().join("debug").join(lib_name("parity_kernels"))
    })
    .clone()
}

/// `parity-kernels` built as a child-process executable.
pub fn parity_process() -> PathBuf {
    static P: OnceLock<PathBuf> = OnceLock::new();
    P.get_or_init(|| {
        cargo_build(
            &parity_manifest(),
            &["-p", "parity-kernels", "--features", "process", "--bin", "parity-kernels-process"],
        );
        guest_target().join("debug").join(format!("parity-kernels-process{}", std::env::consts::EXE_SUFFIX))
    })
    .clone()
}

/// `parity-kernels` built as a `wasm32-wasip2` component (None if target unavailable).
pub fn parity_wasm() -> Option<PathBuf> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| {
        let manifest = parity_manifest();
        let out = Command::new(env!("CARGO"))
            .args(["build", "--offline", "--manifest-path"])
            .arg(&manifest)
            .args(["-p", "parity-kernels", "--lib", "--release", "--target", "wasm32-wasip2"])
            .env("CARGO_TARGET_DIR", guest_target())
            .output()
            .ok()?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            if err.contains("may not be installed") || err.contains("target may not be installed") {
                return None;
            }
            panic!("cargo build parity wasm:\n{err}");
        }
        Some(guest_target().join("wasm32-wasip2/release/parity_kernels.wasm"))
    })
    .clone()
}

/// Compiled-in Rust [`Backend`] wrapping a `&'static weave_node::Plugin` so
/// compiled-in Rust runs through the exact same `KindEntry` + `PluginKernel` + `Doc`
/// harness as `cdylib`, `process`, and `wasm32-wasip2`.
pub struct InProcessBackend {
    plugin: &'static SdkPlugin,
    declarations: Vec<Declaration>,
}

impl InProcessBackend {
    pub fn new(plugin: &'static SdkPlugin) -> Self {
        let declarations = read_declarations(&plugin.declarations_json(), "native").unwrap();
        InProcessBackend { plugin, declarations }
    }
}

fn sdk_ui_to_outcome(ui: SdkNodeUi) -> HookOutcome {
    let state = ui.changed_state().map(str::to_string);
    HookOutcome { effects: ui.effects, state }
}

impl Backend for InProcessBackend {
    fn describe(&self) -> String {
        format!("compiled-in {} ({})", self.plugin.name, weave_node::REVISION)
    }

    fn revision(&self) -> &str {
        weave_node::REVISION
    }

    fn declarations(&self) -> &[Declaration] {
        &self.declarations
    }

    fn compute(
        &self,
        kind: &str,
        inputs: Vec<(String, SdkValue)>,
        params: serde_json::Map<String, serde_json::Value>,
        state: Option<String>,
        host: &mut dyn SdkHost,
    ) -> Result<Vec<(String, SdkValue)>, String> {
        self.plugin.compute_instance(0, kind, &SdkInputs::new(inputs, params), host, state).map(|o| o.0)
    }

    fn compute_for(
        &self,
        instance: u64,
        kind: &str,
        inputs: Vec<(String, SdkValue)>,
        params: serde_json::Map<String, serde_json::Value>,
        state: Option<String>,
        host: &mut dyn SdkHost,
    ) -> Result<Vec<(String, SdkValue)>, String> {
        self.plugin
            .compute_instance(instance, kind, &SdkInputs::new(inputs, params), host, state)
            .map(|o| o.0)
    }

    fn release(&self, instance: u64) {
        self.plugin.release_instance(instance);
    }

    fn supports_hooks(&self) -> bool {
        true
    }

    fn facts(
        &self,
        kind: &str,
        values: Vec<(String, SdkValue)>,
        state: Option<String>,
    ) -> Result<serde_json::Value, String> {
        self.plugin.facts(kind, &SdkInputs::new(values, Default::default()), state.as_deref())
    }

    fn structure(
        &self,
        kind: &str,
        facts: &serde_json::Value,
        state: Option<String>,
    ) -> Result<serde_json::Value, String> {
        self.plugin.structure(kind, facts, state.as_deref()).map(|s| s.to_json())
    }

    fn on_hook(
        &self,
        kind: &str,
        instance: Option<u64>,
        hook: SdkHookKind<'_>,
        params: serde_json::Map<String, serde_json::Value>,
        cached: Vec<(String, SdkValue)>,
        state: Option<String>,
    ) -> Result<HookOutcome, String> {
        self.plugin
            .hook(hook, kind, instance, &SdkInputs::new(cached, params), state.as_deref())
            .map(sdk_ui_to_outcome)
    }

    fn migrate(&self, kind: &str, from: u32, state: &str) -> Result<String, String> {
        self.plugin.migrate(kind, from, state)
    }

    fn threads(&self) -> usize {
        weave_core::budget::total()
    }
}
