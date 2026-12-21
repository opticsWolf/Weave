// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The conformance lint (tier 2): each rule caught on a component built to
//! break it, a clean kind kept clean, and the sandbox's file grant.

mod common;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use common::cguest::{build_c_guest, zig};
use common::*;
use weave_lint::Severity;
use weave_provider::conform::{Options, conform_set};

/// The set `write_set` writes, but naming this build's Weave: conformance
/// now refuses a set whose `weave` range does not name it before it starts
/// anything (`WL305`), so a fixture written for an older host would be
/// refused rather than conformed.
fn conformable_set(
    root: PathBuf,
    id: &str,
    provider: &str,
    artefact: &Path,
    contract: &str,
    nodes: &[&str],
) -> PathBuf {
    let set = write_set(&root, id, provider, artefact, contract, nodes);
    let file = set.join(weave_plugin::FILE_NAME);
    let text = std::fs::read_to_string(&file).unwrap();
    let range = weave_provider::conform::weave_version_range();
    std::fs::write(&file, text.replace(">=0.1, <0.2", &range)).unwrap();
    set
}

fn conform_wasm() -> Option<PathBuf> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| {
        zig()?;
        let out = scratch("conform").join("conform.wasm");
        build_c_guest(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/guests/conform.c"), 1, &out);
        Some(out)
    })
    .clone()
}

const KINDS: &[&str] = &["CBurn", "CFile", "CHog", "COk", "CRandom", "CTyped", "CWrong"];

fn rules_of(found: &[weave_lint::Finding], kind: &str) -> Vec<String> {
    let mut r: Vec<String> = found
        .iter()
        .filter(|f| f.kind == kind && f.severity != Severity::Info)
        .map(|f| f.rule.clone())
        .collect();
    r.sort();
    r.dedup();
    r
}

fn drafts() -> weave_contracts::Policy {
    weave_contracts::Policy { drafts: true }
}

#[test]
fn each_rule_is_caught_and_a_clean_kind_stays_clean() {
    let Some(wasm) = conform_wasm() else { return eprintln!("skipped: no zig") };
    let set = conformable_set(scratch("conform-set"), "ct", "wasm", &wasm, "weave-node 1.1", KINDS);
    let opts = Options { memory: 32 << 20, fuel: Some(150_000_000), ..Options::default() };
    let found = conform_set(&set, None, &opts, drafts()).unwrap();
    for l in weave_provider::conform::lines(&found) {
        eprintln!("{l}");
    }
    assert_eq!(rules_of(&found, "COk"), Vec::<String>::new());
    assert!(found.iter().any(|f| f.kind == "COk" && f.rule == "WL210"), "its cost is reported");
    assert_eq!(rules_of(&found, "CWrong"), ["WL201"]);
    assert_eq!(rules_of(&found, "CTyped"), ["WL202"]);
    assert_eq!(rules_of(&found, "CRandom"), ["WL204"]);
    assert_eq!(rules_of(&found, "CHog"), ["WL206"]);
    assert_eq!(rules_of(&found, "CBurn"), ["WL207"]);
    let wrong = found.iter().find(|f| f.kind == "CWrong" && f.rule == "WL201").unwrap();
    assert!(wrong.message.contains("6.0") && wrong.message.contains("4.0"), "{}", wrong.message);
    assert!(found.iter().all(|f| f.plugin == "ct" && !f.location.is_empty()));

    // Without a fuel budget, the wall-clock one stops the burner instead,
    // and a cancelled WASM evaluation always stops (the host's deadline).
    let opts = Options { fuel: None, time: Duration::from_millis(300), ..Options::default() };
    let found = conform_set(&set, Some("ct.kernels"), &opts, drafts()).unwrap();
    assert_eq!(rules_of(&found, "CBurn"), ["WL205"]);
    assert!(!found.iter().any(|f| f.rule == "WL208"));
}

#[test]
fn a_native_kernel_that_ignores_cancellation_is_reported() {
    let set = conformable_set(
        scratch("conform-lib"),
        "demo",
        "native",
        &demo_library(),
        "weave-node 1.3",
        DEMO_KINDS,
    );
    let opts = Options {
        runs: 2,
        cancel_after: Duration::from_millis(15),
        cancel_grace: Duration::from_millis(15),
        ..Options::default()
    };
    let found = conform_set(&set, None, &opts, drafts()).unwrap();
    for l in weave_provider::conform::lines(&found) {
        eprintln!("{l}");
    }
    assert_eq!(rules_of(&found, "DemoGain"), Vec::<String>::new(), "its example holds");
    let spin = rules_of(&found, "DemoSpin");
    assert!(spin.contains(&"WL208".to_string()), "{spin:?}");
    assert!(found.iter().any(|f| f.kind == "DemoCounter" && f.rule == "WL211"));
    assert!(
        found.iter().any(|f| f.rule == "WL209" && f.severity == Severity::Info),
        "a library is not sandboxed"
    );
}

#[test]
fn a_component_sees_the_files_its_set_was_granted_and_no_others() {
    let Some(wasm) = conform_wasm() else { return eprintln!("skipped: no zig") };
    let project = scratch("project");
    std::fs::write(project.join("probe.txt"), "here").unwrap();
    for (granted, expect) in [(false, false), (true, true)] {
        let root = scratch("grant");
        let set = write_set(&root, "ct", "wasm", &wasm, "weave-node 1.1", KINDS);
        if granted {
            let m = std::fs::read_to_string(set.join("weave-plugin.toml")).unwrap();
            std::fs::write(
                set.join("weave-plugin.toml"),
                m.replace("threads = true", "threads = true\nfs = [\"$PROJECT\"]"),
            )
            .unwrap();
        }
        let mut host = host();
        let mut c = weave_provider::Components::default();
        c.project = Some(project.clone());
        let report = host.load(&[root], &mut c, &mut weave_plugin::Always(true));
        assert_eq!(
            report.get("ct").unwrap().outcome,
            weave_plugin::Outcome::Loaded,
            "{:?}",
            report.summary()
        );
        let mut doc = Doc::new(&c.registry);
        let f = doc.add("CFile");
        assert_eq!(doc.request(&f, "found"), weave_core::Value::Bool(expect), "granted: {granted}");
    }
}

#[test]
fn the_cli_reports_and_exits_by_severity() {
    let Some(wasm) = conform_wasm() else { return eprintln!("skipped: no zig") };
    let set = conformable_set(scratch("conform-cli"), "ct", "wasm", &wasm, "weave-node 1.1", KINDS);
    let exe = env!("CARGO_BIN_EXE_weave-conform");
    let out = std::process::Command::new(exe)
        .arg(&set)
        .args(["--drafts", "--json", "--memory-mb", "32", "--fuel", "150000000"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", String::from_utf8_lossy(&out.stderr));
    let j: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(j["tier"], 2);
    assert!(j["findings"].as_array().unwrap().iter().any(|f| f["rule"] == "WL201"));
    let none = std::process::Command::new(exe).output().unwrap();
    assert_eq!(none.status.code(), Some(2));
}

fn verify_parity_backend(label: &str, backend: std::sync::Arc<dyn weave_provider::Backend>, sandboxed: bool) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};
    use weave_core::Value;
    use weave_core::node::{KernelOutput, NodeSpec};
    use weave_provider::{KindEntry, Registry};

    assert!(backend.supports_hooks(), "{label}: backend must report supports_hooks()");
    let decl = backend
        .declarations()
        .iter()
        .find(|d| d.kind == "DemoParity")
        .unwrap_or_else(|| panic!("{label}: missing DemoParity declaration"))
        .clone();

    // 0. Tier-2 conformance passes on DemoParity (WL212/WL213 included) with 0 errors/warnings.
    let found =
        weave_provider::conform::conform_backend(backend.clone(), "parity", sandboxed, &Options::default());
    let loud: Vec<_> = found.iter().filter(|f| f.severity != Severity::Info).collect();
    assert!(loud.is_empty(), "{label}: unexpected tier-2 findings: {loud:#?}");

    // 1. Declaration parity: 5 Display formats, PermissionTree, Action, dynamic keys.
    assert!(decl.structure.dynamic, "{label}: structure.dynamic");
    assert_eq!(decl.structure.keys, vec!["mode"]);
    let disp_fmt = |name: &str| {
        decl.controls
            .iter()
            .find(|c| c.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("{label}: missing display {name}"))
            .format
            .clone()
    };
    assert_eq!(disp_fmt("plot_out").as_deref(), Some("plot"), "{label}");
    assert_eq!(disp_fmt("table_out").as_deref(), Some("table"), "{label}");
    assert_eq!(disp_fmt("md_out").as_deref(), Some("markdown"), "{label}");
    assert_eq!(disp_fmt("code_out").as_deref(), Some("code"), "{label}");
    assert_eq!(disp_fmt("diff_out").as_deref(), Some("diff"), "{label}");
    let perms_ctrl = decl.controls.iter().find(|c| c.name.as_deref() == Some("perms")).unwrap();
    assert_eq!(perms_ctrl.kind, "permission_tree", "{label}");
    let btn_ctrl = decl.controls.iter().find(|c| c.name.as_deref() == Some("save_btn")).unwrap();
    assert_eq!(btn_ctrl.kind, "action", "{label}");

    // Register into Doc + Engine.
    let reg = Registry::default();
    reg.insert(&[Arc::new(KindEntry::new(decl, backend))]);
    let mut doc = Doc::new(&reg);

    // Wired manual downstream node to observe ui.pulse / ctx.pulse ("on_saved").
    struct ManualSink(Arc<AtomicI64>);
    impl weave_core::node::Kernel for ManualSink {
        fn compute(
            &mut self,
            _: &weave_core::ValueMap,
            _: &mut weave_core::node::Context,
        ) -> Result<KernelOutput, weave_core::node::KernelError> {
            let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
            let mut m = indexmap::IndexMap::new();
            m.insert("count".into(), Value::Int(n));
            Ok(KernelOutput::Map(m))
        }
    }
    let sink_count = Arc::new(AtomicI64::new(0));
    let mut sink_spec = NodeSpec::new("ManualPulseSink").input("trigger", "exec").output("count", "int");
    sink_spec.manual = true;
    let sink_id = doc.engine.lock().unwrap().add_node(&sink_spec, Box::new(ManualSink(sink_count.clone())));

    let p = doc.add("DemoParity");
    let pid = doc.id(&p);
    doc.engine.lock().unwrap().connect(pid, "on_saved", sink_id, "trigger", false).unwrap();

    // 2. Dynamic structure() in initial "alpha" mode: dyn_in (float), dyn_out (float), scale (float).
    {
        let e = doc.engine.lock().unwrap();
        let raw_ins = e.node(pid).unwrap().inputs();
        let raw_outs = e.node(pid).unwrap().outputs();
        let ins: Vec<_> = raw_ins.iter().map(|x| (x.0.as_str(), x.1.as_str())).collect();
        let outs: Vec<_> = raw_outs.iter().map(|x| (x.0.as_str(), x.1.as_str())).collect();
        assert_eq!(ins, [("dyn_in", "float")], "{label}: alpha inputs");
        assert_eq!(
            outs,
            [("on_saved", "exec"), ("summary", "json"), ("dyn_out", "float")],
            "{label}: alpha outputs"
        );
        assert_eq!(
            e.node(pid).and_then(|n| n.param("scale")).unwrap(),
            Value::Float(2.0),
            "{label}: alpha scale default"
        );
    }

    // 3. PermissionTree parameter round-trip + compute + 5 Display formats + ctx.pulse.
    let rules = serde_json::json!([
        {"path": "/project/src", "mode": "read"},
        {"path": "/project/src/secret.txt", "mode": "blocked"}
    ]);
    doc.set(&p, "perms", Value::from_json(&rules));
    let x_src = doc.constant(Value::Float(3.5));
    doc.wire(&x_src, "out", &p, "dyn_in");
    doc.set(&p, "scale", Value::Float(4.0));

    assert_eq!(doc.request(&p, "dyn_out"), Value::Float(14.0), "{label}: alpha compute");
    assert_eq!(sink_count.load(Ordering::SeqCst), 1, "{label}: ctx.pulse fired manual sink on compute");

    let summary = doc.request(&p, "summary").to_json().unwrap();
    assert_eq!(summary["mode"], "alpha", "{label}");
    assert_eq!(summary["scale"], 4.0, "{label}");
    assert_eq!(summary["perms"], rules, "{label}");

    let displays = doc.engine.lock().unwrap().node(pid).unwrap().displays().clone();
    assert_eq!(
        displays.get("plot_out").and_then(|v| v.to_json()),
        Some(serde_json::json!({"x": [0.0, 1.0, 2.0], "ys": [[1.0, 2.0, 3.0]]})),
        "{label}: plot display"
    );
    assert_eq!(
        displays.get("table_out").and_then(|v| v.to_json()),
        Some(serde_json::json!({"columns": ["Key", "Val"], "rows": [["mode", "alpha"], ["calls", 1]]})),
        "{label}: table display"
    );
    assert_eq!(displays.get("md_out"), Some(&Value::str("### Mode: alpha")), "{label}: markdown display");
    assert_eq!(
        displays.get("code_out"),
        Some(&Value::str("fn mode() -> &'static str { \"alpha\" }")),
        "{label}: code display"
    );
    assert_eq!(
        displays.get("diff_out"),
        Some(&Value::str("--- a/mode\n+++ b/mode\n-alpha\n+beta\n")),
        "{label}: diff display"
    );
    assert_eq!(displays.get("status"), Some(&Value::str("finished:1")), "{label}: on_finished status");

    // PermissionTree resolution via weave_view::permissions.
    let scope_json = displays.get("perms").and_then(|v| v.to_json()).unwrap();
    let scope = weave_view::permissions::Scope::parse(&scope_json);
    assert!(scope.contains("/project/src/lib.rs"), "{label}: scope contains");
    let modes = weave_view::permissions::modes_of(&summary["perms"]);
    assert_eq!(weave_view::permissions::resolve(&modes, "/project/src/lib.rs"), "read", "{label}");
    assert_eq!(weave_view::permissions::resolve(&modes, "/project/src/secret.txt"), "blocked", "{label}");

    // 4. Action button press ("save_btn") -> on_action -> display, label, pulse.
    doc.engine.lock().unwrap().press(pid, "save_btn").unwrap();
    assert_eq!(sink_count.load(Ordering::SeqCst), 2, "{label}: ui.pulse fired manual sink on action");
    {
        let e = doc.engine.lock().unwrap();
        let displays = e.node(pid).unwrap().displays();
        assert_eq!(displays.get("md_out"), Some(&Value::str("**Saved**")), "{label}: action display");
        assert_eq!(
            e.node(pid).and_then(|n| n.param("save_btn")).unwrap(),
            Value::str("Saved!"),
            "{label}: action label"
        );
    }

    // 5. Dynamic structure() switch ("alpha" -> "beta") and compute with ndarray input & bias param.
    doc.set(&p, "mode", Value::str("beta"));
    {
        let e = doc.engine.lock().unwrap();
        assert_eq!(
            e.node(pid).and_then(|n| n.param("mode")).unwrap(),
            Value::str("beta"),
            "{label}: switched mode to beta"
        );
        let raw_ins = e.node(pid).unwrap().inputs();
        let raw_outs = e.node(pid).unwrap().outputs();
        let ins: Vec<_> = raw_ins.iter().map(|x| (x.0.as_str(), x.1.as_str())).collect();
        let outs: Vec<_> = raw_outs.iter().map(|x| (x.0.as_str(), x.1.as_str())).collect();
        assert_eq!(ins, [("dyn_in", "ndarray")], "{label}: beta inputs");
        assert_eq!(
            outs,
            [("on_saved", "exec"), ("summary", "json"), ("dyn_out", "ndarray")],
            "{label}: beta outputs"
        );
        assert_eq!(
            e.node(pid).and_then(|n| n.param("bias")).unwrap(),
            Value::Int(10),
            "{label}: beta bias default"
        );
    }

    // 5. Compute in reshaped "beta" mode with ndarray input & bias param.
    let arr_src = doc.constant(Value::list(vec![Value::Float(1.0), Value::Float(2.0), Value::Float(3.0)]));
    doc.wire(&arr_src, "out", &p, "dyn_in");
    doc.set(&p, "bias", Value::Int(5));
    assert_eq!(floats(&doc.request(&p, "dyn_out")), vec![6.0, 7.0, 8.0], "{label}: beta compute");
    assert_eq!(sink_count.load(Ordering::SeqCst), 3, "{label}: ctx.pulse fired on second compute");
}

#[test]
fn parity_node_behaves_identically_across_all_backends() {
    use std::sync::Arc;

    // 1. Compiled-in Rust
    let in_proc: Arc<dyn weave_provider::Backend> =
        Arc::new(InProcessBackend::new(&demo_kernels::parity::PARITY_PLUGIN));
    verify_parity_backend("compiled-in", in_proc, false);

    // 2. Native library (cdylib)
    let lib: Arc<dyn weave_provider::Backend> = Arc::new(
        weave_provider::library::LibraryBackend::open(&parity_library(), "weave-node 1.3", 1).unwrap(),
    );
    verify_parity_backend("cdylib", lib, false);

    // 3. Child process (Rust executable)
    let proc_backend: Arc<dyn weave_provider::Backend> = Arc::new(
        weave_provider::process::ProcessBackend::open(&parity_process(), "weave-node 1.3", 1).unwrap(),
    );
    verify_parity_backend("process", proc_backend, false);

    // 4. WASM component (wasm32-wasip2)
    if let Some(wasm_path) = parity_wasm() {
        let wasm_backend: Arc<dyn weave_provider::Backend> = Arc::new(
            weave_provider::wasm::WasmBackend::open(
                &wasm_path,
                "weave-node 1.3",
                weave_provider::wasm::Sandbox::default(),
            )
            .unwrap(),
        );
        verify_parity_backend("wasm32-wasip2", wasm_backend, true);
    } else {
        eprintln!("skipped wasm32-wasip2 parity: target not installed");
    }

    // 5. Python worker.py (when repo .venv-dev is present)
    let repo_root = workspace().parent().unwrap().to_path_buf();
    let venv_py = repo_root.join(".venv-dev").join("Scripts").join("python.exe");
    if venv_py.is_file() {
        weave_provider::process::set_python(venv_py, Some(repo_root.into_os_string()));
        let py_dir = scratch("py-parity");
        let py_file = py_dir.join("parity_py.py");
        std::fs::write(
            &py_file,
            r####"from weave.registry import register_node
from weave.spec import Action, Choice, Display, Dynamic, Input, Int, Float, NodeDef, Output, PermissionTree, Structure

@register_node
class DemoParity(NodeDef):
    """Cross-backend weave-node 1.3 parity node."""
    node_class = "Demo"
    resident = True
    structure_keys = ("mode",)
    controls = (
        Choice("mode", options=(("Alpha", "alpha"), ("Beta", "beta")), default="alpha"),
        PermissionTree("perms"),
        Dynamic(),
        Display("plot_out", "Plot", format="plot"),
        Display("table_out", "Table", format="table", columns=("Key", "Val")),
        Display("md_out", "Markdown", format="markdown"),
        Display("code_out", "Code", format="code", language="rust"),
        Display("diff_out", "Diff", format="diff", language="rust"),
        Display("status", "Status"),
        Action("save_btn", "Pulse Save", on_click="on_save"),
    )
    outputs = (Output("on_saved", "exec"), Output("summary", "json"))
    node_examples = [{"params": {"mode": "alpha"}, "outputs": {"on_saved": False, "dyn_out": 0.0}, "action": "save_btn", "on_finished": True}]

    def __init__(self):
        super().__init__()
        self.calls = 0

    def structure(self, facts):
        mode = facts.get("mode", "alpha")
        if mode == "alpha":
            return Structure(inputs=(Input("dyn_in", "float"),), outputs=(Output("dyn_out", "float"),), controls=(Float("scale", default=2.0),))
        if mode == "beta":
            return Structure(inputs=(Input("dyn_in", "ndarray"),), outputs=(Output("dyn_out", "ndarray"),), controls=(Int("bias", default=10),))
        raise ValueError(f"unknown parity mode {mode!r}")

    def on_save(self, ui):
        ui.display("md_out", "**Saved**")
        ui.set_label("save_btn", "Saved!")
        ui.pulse("on_saved", True)

    def on_finished(self, ui):
        ui.display("status", f"finished:{self.calls}")

    def compute(self, inputs, ctx):
        import numpy as np
        self.calls += 1
        mode = inputs.get("mode", "alpha")
        if mode == "alpha":
            x = inputs.get("dyn_in")
            dyn_out = float(0.0 if x is None else x) * float(inputs.get("scale", 2.0))
        else:
            x = inputs.get("dyn_in")
            arr = np.array([0.0], dtype=np.float64) if x is None else np.asarray(x, dtype=np.float64)
            dyn_out = arr + int(inputs.get("bias", 10))
        ctx.display("plot_out", {"x": [0.0, 1.0, 2.0], "ys": [[1.0, 2.0, 3.0]]})
        ctx.display("table_out", {"columns": ["Key", "Val"], "rows": [["mode", mode], ["calls", self.calls]]})
        ctx.display("md_out", f"### Mode: {mode}")
        ctx.display("code_out", f'fn mode() -> &\'static str {{ "{mode}" }}')
        ctx.display("diff_out", "--- a/mode\n+++ b/mode\n-alpha\n+beta\n")
        ctx.display("perms", {"roots": ["/project"], "ceiling": None})
        ctx.stream("summary", {"mode": mode, "calls": self.calls})
        ctx.pulse("on_saved")
        return {
            "on_saved": False,
            "summary": {"mode": mode, "scale": float(inputs.get("scale", 2.0)), "bias": int(inputs.get("bias", 10)), "calls": self.calls, "perms": inputs.get("perms") or []},
            "dyn_out": dyn_out,
        }
"####,
        )
        .unwrap();
        let py_backend: Arc<dyn weave_provider::Backend> =
            Arc::new(weave_provider::process::ProcessBackend::open(&py_file, "weave-node 1.3", 1).unwrap());
        verify_parity_backend("python-worker", py_backend, false);
    }
}

#[test]
fn conform_catches_invalid_dynamic_shapes_and_failed_hooks_as_wl212_and_wl213() {
    use std::sync::Arc;
    use weave_core::declaration::{ControlDecl, Declaration, FORMAT, PortDecl, StructureDecl};
    use weave_node::{Host, Value};
    use weave_provider::backend::{Backend, HookOutcome};

    struct FaultyHooksBackend {
        decls: Vec<Declaration>,
    }

    impl Backend for FaultyHooksBackend {
        fn describe(&self) -> String {
            "faulty".into()
        }
        fn revision(&self) -> &str {
            "weave-node 1.3"
        }
        fn declarations(&self) -> &[Declaration] {
            &self.decls
        }
        fn compute(
            &self,
            _: &str,
            _: Vec<(String, Value)>,
            _: serde_json::Map<String, serde_json::Value>,
            _: Option<String>,
            _: &mut dyn Host,
        ) -> Result<Vec<(String, Value)>, String> {
            Ok(vec![("out".into(), Value::Float(1.0))])
        }
        fn migrate(&self, _: &str, _: u32, s: &str) -> Result<String, String> {
            Ok(s.into())
        }
        fn threads(&self) -> usize {
            1
        }
        fn supports_hooks(&self) -> bool {
            true
        }
        fn facts(
            &self,
            _: &str,
            _: Vec<(String, Value)>,
            _: Option<String>,
        ) -> Result<serde_json::Value, String> {
            Ok(serde_json::json!({"mode": "bad"}))
        }
        fn structure(
            &self,
            _: &str,
            _: &serde_json::Value,
            _: Option<String>,
        ) -> Result<serde_json::Value, String> {
            // Invalid: control shares name with static output "out"
            Ok(serde_json::json!({
                "inputs": [],
                "outputs": [],
                "controls": [{"kind": "float", "name": "out", "role": "INTERNAL"}]
            }))
        }
        fn on_hook(
            &self,
            _: &str,
            _: Option<u64>,
            hook: weave_node::HookKind<'_>,
            _: serde_json::Map<String, serde_json::Value>,
            _: Vec<(String, Value)>,
            _: Option<String>,
        ) -> Result<HookOutcome, String> {
            Err(match hook {
                weave_node::HookKind::Action(_) => "boom action".into(),
                weave_node::HookKind::Finished => "boom finished".into(),
            })
        }
    }

    let decl = Declaration {
        format: FORMAT.into(),
        kind: "Faulty".into(),
        execution: "native".into(),
        outputs: vec![PortDecl { name: "out".into(), datatype: "float".into(), ..Default::default() }],
        controls: vec![ControlDecl { kind: "dynamic".into(), ..Default::default() }],
        structure: StructureDecl { keys: vec!["mode".into()], dynamic: true, ..Default::default() },
        examples: vec![serde_json::json!({"outputs": {"out": 1.0}, "action": "go", "on_finished": true})],
        ..Default::default()
    };
    let found = weave_provider::conform::conform_backend(
        Arc::new(FaultyHooksBackend { decls: vec![decl] }),
        "faulty",
        false,
        &Options::default(),
    );
    let rules = rules_of(&found, "Faulty");
    assert_eq!(rules, ["WL212", "WL213"], "{found:#?}");
}
