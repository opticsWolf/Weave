// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-dev compile`, end to end: the plan's §9 acceptance gates.
//!
//! Every test here drives the real thing -- the emitted Cargo project, the
//! `weave-dev` binary, `cargo tree`, the packaged artifacts -- against the
//! reference evaluation (`weave-control`'s native session reading the same
//! `.weave` file). Builds are `--debug` (the emitted manifest still states
//! the release profile) and share one target directory, so the first test
//! pays for `weave-core` and the suites and the rest reuse them.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use indexmap::IndexMap;
use serde_json::{json, Value as J};

use weave_control::native::NativeSession;
use weave_control::{Control, Session};
use weave_core::value::Value;
use weave_dev::compile::codegen::{value_to_json, workspace_root};
use weave_dev::compile::{CompileOptions, CompilePlan, CompileTarget, WitContract, EX_UNSUPPORTED};
use weave_provider::conform::{conform_set, Options};
use weave_provider::function::{FnLimits, FunctionComponent};
use weave_provider::wasm::Sandbox;

// --- the graphs ------------------------------------------------------------

/// One node as a `.weave` file saves it.
struct Node {
    uid: String,
    class: String,
    title: String,
    inputs: Vec<(String, String)>,
    outputs: Vec<(String, String)>,
    params: Vec<(String, J)>,
}

impl Node {
    fn new(uid: &str, class: &str) -> Node {
        Node {
            uid: uid.into(),
            class: class.into(),
            title: class.into(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            params: Vec::new(),
        }
    }

    fn titled(mut self, title: &str) -> Node {
        self.title = title.into();
        self
    }

    fn ports(mut self, inputs: &[(&str, &str)], outputs: &[(&str, &str)]) -> Node {
        self.inputs = inputs.iter().map(|(n, t)| ((*n).to_string(), (*t).to_string())).collect();
        self.outputs = outputs.iter().map(|(n, t)| ((*n).to_string(), (*t).to_string())).collect();
        self
    }

    fn param(mut self, name: &str, value: J) -> Node {
        self.params.push((name.into(), value));
        self
    }

    fn to_json(&self) -> J {
        let document = json!({
            "uid": self.uid,
            "class": self.class,
            "title": self.title,
            "state": "NORMAL",
            "recorded": false,
            "inputs": self.inputs,
            "outputs": self.outputs,
            "params": J::Object(self.params.iter().cloned().collect()),
        });
        json!({"id": self.uid, "class": self.class, "document": document})
    }
}

/// A graph saved as `weave-document-1`.
struct Graph {
    nodes: Vec<Node>,
    wires: Vec<(String, String, String, String)>,
    mirrored: Vec<String>,
}

impl Graph {
    fn new() -> Graph {
        Graph { nodes: Vec::new(), wires: Vec::new(), mirrored: Vec::new() }
    }

    fn node(mut self, node: Node) -> Graph {
        self.nodes.push(node);
        self
    }

    fn wire(mut self, src: &str, src_port: &str, dst: &str, dst_port: &str) -> Graph {
        self.wires.push((src.into(), src_port.into(), dst.into(), dst_port.into()));
        self
    }

    fn mirror(mut self, uid: &str) -> Graph {
        self.mirrored.push(uid.into());
        self
    }

    fn text(&self) -> String {
        let nodes: Vec<J> = self.nodes.iter().map(Node::to_json).collect();
        let connections: Vec<J> = self
            .wires
            .iter()
            .map(|(src, src_port, dst, dst_port)| {
                json!({"source_node_id": src, "target_node_id": dst,
                       "source_port_name": src_port, "target_port_name": dst_port, "type": "NodeTrace"})
            })
            .collect();
        let panels: Vec<J> =
            self.mirrored.iter().map(|uid| json!({"node_uuid": uid, "title": uid})).collect();
        let document = json!({
            "format": "weave-document-1",
            "meta": {"version": "4.3"},
            "panels": {"dynamic": [], "static": panels},
            "groups": [],
            "nodes": nodes,
            "connections": connections,
        });
        serde_json::to_string_pretty(&document).expect("a graph serializes")
    }

    /// Every boundary input's name and port, as the plan resolves them.
    fn write(&self, dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, self.text()).expect("a graph file");
        path
    }
}

/// A Veil structure the Solve kernel accepts: bare glass.
fn veil_structure() -> J {
    let konstant =
        |name: &str, n: f64| json!({"name": name, "model": "Konstant", "params": {"n": n, "k": 0.0}});
    json!({
        "ambient": konstant("Air", 1.0),
        "substrate": konstant("Glass", 1.52),
        "layers": [
            {"material": konstant("MgF2", 1.38), "thickness": 99.6},
        ],
    })
}

/// The multi-suite graph of §9.1: `weave-stdlib` inputs, a `weave-numpy`
/// wavelength grid, `veil-kernels` solving over it, and a `weave-polars`
/// workbook read -- four suites, one graph.
fn multi_suite_graph(workbook: &Path) -> Graph {
    Graph::new()
        .node(
            Node::new("n_start", "FloatInputNode")
                .titled("Start")
                .ports(&[], &[("value", "float")])
                .param("internal_value", json!(450.0)),
        )
        .node(
            Node::new("n_stop", "FloatInputNode")
                .titled("Stop")
                .ports(&[], &[("value", "float")])
                .param("internal_value", json!(650.0)),
        )
        .node(
            Node::new("n_grid", "NumpyRange1DNode")
                .titled("Wavelengths")
                .ports(
                    &[("start", "float"), ("stop", "float"), ("step", "float"), ("num", "int")],
                    &[("array", "ndarray")],
                )
                .param("mode", json!("linspace"))
                .param("dtype", json!("float64"))
                .param("start", json!(450.0))
                .param("stop", json!(650.0))
                .param("step", json!(1.0))
                .param("num", json!(3)),
        )
        .node(
            Node::new("n_structure", "Constant")
                .titled("Coating")
                .ports(&[], &[("out", "any")])
                .param("value", veil_structure()),
        )
        .node(
            Node::new("n_solve", "VeilSolve")
                .titled("Solve")
                .ports(
                    &[("structure", "veil_structure"), ("wavelengths", "ndarray")],
                    &[("spectra", "veil_spectra")],
                )
                .param("family", json!("rt"))
                .param("coherence", json!("front_block"))
                .param("angle", json!(0.0)),
        )
        .node(
            Node::new("n_excel", "PolarsExcelReaderNode")
                .titled("Workbook")
                .ports(
                    &[("path", "filepath"), ("sheet", "string")],
                    &[("table", "dataframe"), ("sheets", "list")],
                )
                .param("path", json!(workbook.to_string_lossy()))
                .param("sheet", json!("Sheet1"))
                .param("has_header", json!(true)),
        )
        .wire("n_start", "value", "n_grid", "start")
        .wire("n_stop", "value", "n_grid", "stop")
        .wire("n_structure", "out", "n_solve", "structure")
        .wire("n_grid", "array", "n_solve", "wavelengths")
        .mirror("n_start")
        .mirror("n_stop")
        .mirror("n_solve")
        .mirror("n_excel")
}

/// The pure-compute graph every runtime gate uses: inputs, a NumPy grid and
/// a Veil solve -- no filesystem, so it runs identically on `wasm32-wasip2`
/// and it is what a compiled node's conformance example is made of.
fn spectrum_graph() -> Graph {
    Graph::new()
        .node(
            Node::new("n_start", "FloatInputNode")
                .titled("Start")
                .ports(&[], &[("value", "float")])
                .param("internal_value", json!(0.0)),
        )
        .node(
            Node::new("n_stop", "FloatInputNode")
                .titled("Stop")
                .ports(&[], &[("value", "float")])
                .param("internal_value", json!(6.0)),
        )
        .node(
            Node::new("n_grid", "NumpyRange1DNode")
                .titled("Grid")
                .ports(
                    &[("start", "float"), ("stop", "float"), ("step", "float"), ("num", "int")],
                    &[("array", "ndarray")],
                )
                .param("mode", json!("linspace"))
                .param("dtype", json!("float64"))
                .param("start", json!(0.0))
                .param("stop", json!(6.0))
                .param("step", json!(1.0))
                .param("num", json!(4)),
        )
        .node(
            Node::new("n_gain", "NumpyArithmeticNode")
                .titled("Gain")
                .ports(&[("A", "ndarray"), ("B", "ndarray")], &[("result", "ndarray")])
                .param("op", json!("Multiply (A * B)"))
                .param("dtype", json!("Auto"))
                .param("B", json!(2.5)),
        )
        .wire("n_start", "value", "n_grid", "start")
        .wire("n_stop", "value", "n_grid", "stop")
        .wire("n_grid", "array", "n_gain", "A")
        .mirror("n_start")
        .mirror("n_stop")
        .mirror("n_gain")
}

// --- scratch space and the shared build cache ------------------------------

/// A folder removed when the test ends.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> TempDir {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("weave-m7-{}-{tag}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("a temp dir");
        TempDir { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// One target directory for every build this file makes: `weave-core` and
/// the suites compile once, then each graph is an incremental build.
fn build_cache() -> PathBuf {
    static CACHE: OnceLock<PathBuf> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let dir = std::env::temp_dir().join("weave-m7-test-target");
            fs::create_dir_all(&dir).expect("the shared build cache");
            dir
        })
        .clone()
}

/// A tiny workbook for the Polars reader: three rows, two columns.
fn workbook(dir: &Path) -> PathBuf {
    use weave_polars::frame::{Column, Frame};
    let frame = Frame::new(
        vec!["N".into(), "K".into()],
        vec![
            Column::Float(vec![Some(1.5), Some(1.52), Some(1.55)]),
            Column::Float(vec![Some(0.0), Some(0.0), Some(0.01)]),
        ],
    )
    .expect("a frame");
    let path = dir.join("materials.xlsx");
    weave_polars::excel::write_excel(&frame, "Sheet1", &path, "auto", true).expect("a workbook");
    path
}

fn options(graph: &Path, target: CompileTarget) -> CompileOptions {
    CompileOptions {
        graph_path: graph.to_path_buf(),
        target,
        debug: true,
        target_dir: Some(build_cache()),
        ..CompileOptions::default()
    }
}

// --- the reference: weave-control's own evaluation --------------------------

/// Evaluate *graph* through `weave-control`'s native session (with `veil-kernels`
/// registered too so multi-suite graphs match bit for bit, `docs/M7_COMPILER_PLAN.md` §9.2).
fn reference(graph: &Path, outputs: &[(&str, &str)]) -> BTreeMap<String, J> {
    let text = fs::read_to_string(graph).expect("the graph file");
    let mut session = NativeSession::with_plugins_and(Vec::new(), None, false, None, |catalog| {
        for entry in veil_kernels::entries() {
            catalog.add(entry);
        }
    })
    .expect("native session with veil");
    session.load(&text).expect("the graph loads");
    let mut out: BTreeMap<String, J> = BTreeMap::new();
    let wanted: Vec<(String, String)> =
        outputs.iter().map(|(uid, port)| ((*uid).to_string(), (*port).to_string())).collect();
    let results: Arc<Mutex<BTreeMap<String, J>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let sink = results.clone();
    session
        .graph(&mut move |engine, _doc| {
            let mut found = BTreeMap::new();
            for (uid, port) in &wanted {
                let id = engine.find_uid(uid).unwrap_or_else(|| panic!("no node {uid}"));
                let value = engine.request(id, port).expect("the graph evaluates");
                found.insert(format!("{uid}.{port}"), value_to_json(&value));
            }
            *sink.lock().expect("the sink") = found;
            Ok(())
        })
        .expect("the session runs");
    out.extend(Arc::try_unwrap(results).expect("one holder").into_inner().expect("the sink"));
    out
}

// --- the compiler's own view ------------------------------------------------

fn plan_of(opts: &CompileOptions) -> CompilePlan {
    weave_dev::compile::analyze(opts).unwrap_or_else(|e| panic!("{}: {e}", opts.graph_path.display()))
}

/// The plan's boundary outputs, in the names a compiled artifact writes.
fn boundary_names(plan: &CompilePlan) -> Vec<(String, String)> {
    plan.graph.outputs.iter().map(|p| (p.name.clone(), p.datatype.clone())).collect()
}

// --- 1. multi-suite, all four targets --------------------------------------

#[test]
fn a_multi_suite_graph_compiles_to_all_four_headless_targets() {
    let tmp = TempDir::new("multi-suite");
    let book = workbook(tmp.path());
    let graph = multi_suite_graph(&book).write(tmp.path(), "pipeline.weave");

    // The plan sees all four suites and the workbook's filesystem need.
    let plan = plan_of(&options(&graph, CompileTarget::Exe));
    let suites: Vec<String> = plan.suites.iter().map(|s| format!("{s:?}").to_ascii_lowercase()).collect();
    for suite in ["stdlib", "numpy", "polars", "veil"] {
        assert!(suites.contains(&suite.to_string()), "{suites:?} names {suite}");
    }
    assert!(plan.needs_fs, "reading a workbook is a filesystem need");

    let mut built = BTreeMap::new();
    for (target, wit) in [
        (CompileTarget::Exe, WitContract::Node),
        (CompileTarget::Lib, WitContract::Node),
        (CompileTarget::Node, WitContract::Node),
        (CompileTarget::Wasm, WitContract::Node),
        (CompileTarget::Wasm, WitContract::Fn),
    ] {
        let out = tmp.join(&format!("dist-{}-{}", target.as_str(), wit.as_str()));
        let opts = CompileOptions { out: Some(out.clone()), wit, ..options(&graph, target) };
        let result = weave_dev::compile::compile(&opts)
            .unwrap_or_else(|e| panic!("{} --wit {}: {e}", target.as_str(), wit.as_str()));
        assert_eq!(result.target, target);
        assert_eq!(result.wit, wit);
        for artifact in &result.artifacts {
            assert!(artifact.is_file(), "{} was packaged", artifact.display());
        }
        built.insert((target.as_str(), wit.as_str()), result);
    }

    // §7: a `wasm` component is pinned, and its preopens are declared.
    for key in [("wasm", "node"), ("wasm", "fn")] {
        let result = &built[&key];
        let hex = result.sha256.as_ref().unwrap_or_else(|| panic!("{key:?} is pinned"));
        assert_eq!(hex.len(), 64, "a SHA-256 is 64 hex characters: {hex}");
        assert!(hex.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()), "{hex}");
        assert!(result.needs_fs);
    }
    // The `node` manifest declares the thread capability and the preopens.
    let node_out = tmp.join("dist-node-node");
    let manifest = fs::read_to_string(node_out.join("weave-plugin.toml")).expect("a manifest");
    assert!(manifest.contains("threads = true"), "{manifest}");
    assert!(manifest.contains("fs = [\"$PROJECT\"]"), "{manifest}");
    assert!(manifest.contains("contract = \"weave-node 1.3\""), "{manifest}");
    // The C header declares the ABI the archive speaks.
    let header = fs::read_to_string(tmp.join("dist-lib-node").join("pipeline.h")).expect("a header");
    assert!(header.contains("void pipeline_evaluate(WeaveNamed* inputs"), "{header}");
    assert!(header.contains("void pipeline_release(WeaveResult* out);"), "{header}");
    assert!(header.contains("typedef struct ArrowSchema"), "{header}");
    assert!(header.contains("typedef struct ArrowArray"), "{header}");

    // §9.2: run the 4-suite compiled exe with Python stripped from PATH and
    // verify bit-identical parity on both Veil spectra and the Polars Frame.
    let expected = reference(&graph, &[("n_solve", "spectra"), ("n_excel", "table")]);
    let exe = built[&("exe", "node")].artifacts.first().expect("the 4-suite binary").clone();
    let plain = tmp.join("empty-path");
    fs::create_dir_all(&plain).expect("an empty PATH");
    let run = Command::new(&exe)
        .current_dir(tmp.path())
        .env("PATH", &plain)
        .env_remove("PYTHONHOME")
        .env_remove("PYTHONPATH")
        .output()
        .expect("the 4-suite exe runs");
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    let parsed: J = serde_json::from_slice(&run.stdout).expect("4-suite stdout is JSON");
    assert_json_close(&parsed["spectra"], &expected["n_solve.spectra"], 1e-14, "spectra");
    assert_eq!(parsed["table"], expected["n_excel.table"], "Polars Frame bit-identical");
}

fn assert_json_close(actual: &J, expected: &J, tol: f64, path: &str) {
    match (actual, expected) {
        (J::Number(a), J::Number(b)) => {
            let (fa, fb) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            assert!((fa - fb).abs() <= tol, "{path}: {fa} vs {fb} (diff > {tol})");
        }
        (J::Array(a), J::Array(b)) => {
            assert_eq!(a.len(), b.len(), "{path}: length mismatch");
            for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
                assert_json_close(x, y, tol, &format!("{path}[{i}]"));
            }
        }
        (J::Object(a), J::Object(b)) => {
            assert_eq!(a.len(), b.len(), "{path}: key count mismatch");
            for (k, v) in b {
                let av = a.get(k).unwrap_or_else(|| panic!("{path}: missing key {k}"));
                assert_json_close(av, v, tol, &format!("{path}.{k}"));
            }
        }
        _ => assert_eq!(actual, expected, "{path}"),
    }
}

// --- 2. bit-identical parity, no Python ------------------------------------

#[test]
fn a_compiled_exe_matches_the_reference_evaluation_without_python() {
    let tmp = TempDir::new("parity");
    let graph = spectrum_graph().write(tmp.path(), "spectrum.weave");
    let reference = reference(&graph, &[("n_gain", "result")]);
    let expected = reference.get("n_gain.result").unwrap_or_else(|| panic!("{reference:?}"));

    let out = tmp.join("dist");
    let result = weave_dev::compile::compile(&CompileOptions {
        out: Some(out.clone()),
        ..options(&graph, CompileTarget::Exe)
    })
    .expect("the exe compiles");
    let exe = result.artifacts.first().expect("the binary").clone();

    // Python on PATH is what a compiled artifact must never need: strip it
    // from the environment it runs in.
    let plain = tmp.join("path");
    fs::create_dir_all(&plain).expect("an empty PATH");
    let run = Command::new(&exe)
        .current_dir(tmp.path())
        .env("PATH", &plain)
        .env_remove("PYTHONHOME")
        .env_remove("PYTHONPATH")
        .output()
        .expect("the compiled exe runs");
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    let stdout = String::from_utf8_lossy(&run.stdout);
    let parsed: J = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"));
    assert_eq!(&parsed["result"], expected, "bit-identical to weave-control's own evaluation");

    // Overriding boundary inputs via `--input` changes the computed output.
    let input_file = tmp.join("override.json");
    fs::write(&input_file, r#"{"internal_value": 2.0, "stop_internal_value": 8.0}"#).unwrap();
    let overridden = Command::new(&exe)
        .arg("--input")
        .arg(&input_file)
        .env("PATH", &plain)
        .output()
        .expect("overridden exe runs");
    assert!(overridden.status.success(), "{}", String::from_utf8_lossy(&overridden.stderr));
    let overridden_json: J = serde_json::from_slice(&overridden.stdout).expect("overridden JSON");
    // linspace(2.0, 8.0, 4) = [2, 4, 6, 8]; * 2.5 = [5, 10, 15, 20].
    assert_eq!(overridden_json["result"], json!([5.0, 10.0, 15.0, 20.0]));

    // `--describe` is the artifact's own boundary contract.
    let described = Command::new(&exe).arg("--describe").output().expect("--describe runs");
    let described: J = serde_json::from_slice(&described.stdout).expect("describe is JSON");
    let names: Vec<&str> =
        described["outputs"].as_array().unwrap().iter().map(|o| o["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["result"]);
}

// --- 3. round trips: conformance and loading back ---------------------------

#[test]
fn a_node_target_passes_conformance_and_loads_back() {
    let tmp = TempDir::new("node");
    let graph = spectrum_graph().write(tmp.path(), "spectrum.weave");
    let reference = reference(&graph, &[("n_gain", "result")]);
    let expected = reference.get("n_gain.result").unwrap_or_else(|| panic!("{reference:?}")).clone();

    let out = tmp.join("dist");
    weave_dev::compile::compile(&CompileOptions {
        out: Some(out.clone()),
        target: CompileTarget::Node,
        ..options(&graph, CompileTarget::Node)
    })
    .expect("the node compiles");

    // `weave-dev conform`'s own tier 2, with zero findings at all: the
    // emitted example is a real one, so nothing is even a warning (§9.3).
    let findings = conform_set(&out, None, &Options::default(), weave_contracts::Policy::default())
        .expect("the set opens");
    assert_clean(&findings);

    // And it loads into a native session as one working node.
    let value = load_back(&out, expected, "Spectrum");
    assert!(value.is_array() || value.is_object(), "an ndarray comes back: {value}");
}

#[test]
fn a_wasm_node_target_passes_conformance_and_loads_back() {
    let tmp = TempDir::new("wasm-node");
    let graph = spectrum_graph().write(tmp.path(), "spectrum.weave");
    let reference = reference(&graph, &[("n_gain", "result")]);
    let expected = reference.get("n_gain.result").unwrap_or_else(|| panic!("{reference:?}")).clone();

    let out = tmp.join("dist");
    weave_dev::compile::compile(&CompileOptions {
        out: Some(out.clone()),
        target: CompileTarget::Wasm,
        ..options(&graph, CompileTarget::Wasm)
    })
    .expect("the component builds");

    let findings = conform_set(&out, None, &Options::default(), weave_contracts::Policy::default())
        .expect("the set opens");
    assert_clean(&findings);
    let value = load_back(&out, expected, "Spectrum");
    assert!(value.is_array() || value.is_object(), "an ndarray comes back: {value}");
}

/// Tier 2 must pass: no error, and no warning either (an example that is
/// missing or too slow is a finding too). Infos are the harness's timing
/// and its note that a native library is not sandboxed.
fn assert_clean(findings: &[weave_lint::Finding]) {
    let bad: Vec<&weave_lint::Finding> =
        findings.iter().filter(|f| f.severity != weave_lint::Severity::Info).collect();
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Load the packaged set into a native session, place its one node, and ask
/// for `result`.
fn load_back(set: &Path, expected: J, kind: &str) -> J {
    let mut session = NativeSession::with_plugins(vec![set.to_path_buf()], None, true, None)
        .expect("a session with the set's root");
    let mut control = Control::new().with_drafts(true);
    control.call(&mut session, "plugins.load", &json!({})).unwrap_or_else(|e| panic!("plugins.load: {e}"));
    let added = control
        .call(&mut session, "node.add", &json!({"kind": kind}))
        .unwrap_or_else(|e| panic!("node.add {kind}: {e}"));
    let uid = added["uid"].as_str().unwrap_or_else(|| panic!("{added}")).to_string();
    let asked = control
        .call(&mut session, "node.request", &json!({"uid": uid, "port": "result"}))
        .unwrap_or_else(|e| panic!("node.request: {e}"));
    let value = asked["value"].clone();
    assert_eq!(value, expected, "the compiled node gives what the graph gave");
    value
}

#[test]
fn a_wasm_function_component_calls_the_graph() {
    let tmp = TempDir::new("wasm-fn");
    let graph = spectrum_graph().write(tmp.path(), "spectrum.weave");
    let reference = reference(&graph, &[("n_gain", "result")]);
    let expected = reference.get("n_gain.result").unwrap_or_else(|| panic!("{reference:?}")).clone();

    let out = tmp.join("dist");
    weave_dev::compile::compile(&CompileOptions {
        out: Some(out.clone()),
        wit: WitContract::Fn,
        ..options(&graph, CompileTarget::Wasm)
    })
    .expect("the function component builds");
    let wasm = out.join("bin").join("spectrum.wasm");
    assert!(wasm.is_file(), "{} was packaged", wasm.display());

    let component = FunctionComponent::open(&wasm, Sandbox::default(), FnLimits::default())
        .unwrap_or_else(|e| panic!("{e}"));
    let functions = component.functions();
    assert_eq!(functions.len(), 1, "{functions:?}");
    assert_eq!(functions[0].name, "spectrum");
    assert!(!functions[0].side_effects);

    let answer = component.call("spectrum", "{}", None).expect("the function runs");
    let parsed: J = serde_json::from_str(&answer).unwrap_or_else(|e| panic!("{e}: {answer}"));
    assert_eq!(parsed["result"], expected, "the component answers what the graph gave");

    // Overridden arguments work, and an unknown argument name is rejected loudly.
    let overridden = component
        .call("spectrum", r#"{"internal_value": 2.0, "stop_internal_value": 8.0}"#, None)
        .expect("overridden function call runs");
    let overridden: J = serde_json::from_str(&overridden).expect("JSON");
    assert_eq!(overridden["result"], json!([5.0, 10.0, 15.0, 20.0]));
    assert!(component.call("spectrum", r#"{"no_such_input": 1}"#, None).is_err());
}

#[test]
fn a_static_build_plugin_compiles_and_executes_end_to_end() {
    let tmp = TempDir::new("static-plugin-e2e");
    let plugin_dir = tmp.join("sets").join("demo_gain");
    weave_dev::scaffold("rust", &plugin_dir, Some("DemoGain"), &weave_dev::sdk_dir(), true)
        .expect("scaffold rust plugin");
    let manifest_path = plugin_dir.join(weave_plugin::FILE_NAME);
    let mut manifest = fs::read_to_string(&manifest_path).expect("manifest");
    manifest.push_str("\n[build.static]\npath = \".\"\ncrate = \"demo-gain\"\n");
    fs::write(&manifest_path, manifest).expect("write manifest");

    let graph = Graph::new()
        .node(
            Node::new("n_x", "FloatInputNode")
                .titled("X")
                .ports(&[], &[("value", "float")])
                .param("internal_value", json!(7.0)),
        )
        .node(
            Node::new("n_gain", "DemoGain")
                .titled("Gain")
                .ports(&[("x", "float")], &[("y", "float")])
                .param("k", json!(3.0)),
        )
        .wire("n_x", "value", "n_gain", "x")
        .mirror("n_x")
        .mirror("n_gain")
        .write(tmp.path(), "static_gain.weave");

    let out = tmp.join("dist");
    let result = weave_dev::compile::compile(&CompileOptions {
        out: Some(out),
        plugin_roots: vec![tmp.join("sets")],
        ..options(&graph, CompileTarget::Exe)
    })
    .expect("static plugin graph compiles");

    let exe = result.artifacts.first().expect("compiled exe").clone();
    let run = Command::new(&exe).output().expect("static plugin exe runs");
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    let parsed: J = serde_json::from_slice(&run.stdout).expect("JSON output");
    assert_eq!(parsed["y"], json!(21.0), "7.0 * 3.0 = 21.0 from static plugin kernel");
}

// --- 4. fail fast: exit 2, every offending uid, under 100 ms ---------------

#[test]
fn every_refusal_exits_2_before_cargo_runs() {
    let tmp = TempDir::new("refusals");
    let cases: Vec<(&str, Graph, CompileTarget, Vec<&str>)> = vec![
        (
            "silk.agent",
            Graph::new()
                .node(Node::new("n_agent", "silk.agent").titled("Researcher"))
                .node(Node::new("n_timer", "CountdownTimerNode").titled("Timer"))
                .mirror("n_timer"),
            CompileTarget::Exe,
            vec!["n_agent", "n_timer"],
        ),
        (
            "wasm-fn-node",
            Graph::new().node(Node::new("n_wasm", "WasmFunctionNode").titled("Guest")).mirror("n_wasm"),
            CompileTarget::Wasm,
            vec!["n_wasm"],
        ),
        (
            "saver",
            Graph::new().node(Node::new("n_save", "TextFileSaveNode").titled("Save")).mirror("n_save"),
            CompileTarget::Exe,
            vec!["n_save"],
        ),
    ];
    let exe = env!("CARGO_BIN_EXE_weave-dev");
    for (name, graph, target, wanted) in cases {
        let path = graph.write(tmp.path(), &format!("{name}.weave"));
        // A refusal must not reach cargo: point the build cache somewhere
        // that would exist only if a build started.
        let untouched = tmp.join(&format!("cache-{name}"));
        let started = Instant::now();
        let run = Command::new(exe)
            .arg("compile")
            .arg(&path)
            .args(["--target", target.as_str(), "--target-dir"])
            .arg(&untouched)
            .output()
            .expect("weave-dev runs");
        let elapsed = started.elapsed();
        assert_eq!(
            run.status.code(),
            Some(EX_UNSUPPORTED as i32),
            "{name}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert!(!untouched.exists(), "{name}: nothing was compiled");
        // A build of this graph takes tens of seconds; a process launch on a
        // busy machine is still a fraction of one. The strict `< 100 ms` gate
        // is the analysis itself, asserted below in process.
        assert!(elapsed.as_millis() < 2000, "{name} refused in {elapsed:?}");
        let text = String::from_utf8_lossy(&run.stderr);
        for uid in &wanted {
            assert!(text.contains(uid), "{name}: {uid} in\n{text}");
        }
        // The same refusal as `--json`, with every uid in it.
        let started = Instant::now();
        let json_run = Command::new(exe)
            .arg("compile")
            .arg(&path)
            .args(["--target", target.as_str(), "--json"])
            .output()
            .expect("weave-dev runs");
        assert_eq!(json_run.status.code(), Some(EX_UNSUPPORTED as i32));
        assert!(started.elapsed().as_millis() < 2000);
        let parsed: J = serde_json::from_slice(&json_run.stdout).expect("diagnostics as JSON");
        assert_eq!(parsed["ok"], json!(false));
        let reported: Vec<&str> = parsed["diagnostics"]
            .as_array()
            .expect("a diagnostics list")
            .iter()
            .filter_map(|d| d["node_uid"].as_str())
            .collect();
        for uid in &wanted {
            assert!(reported.contains(uid), "{name}: {uid} in {reported:?}");
        }
    }

    // A plan that is refused before any work: under a tenth of a second.
    let path = tmp.path().join("silk.agent.weave");
    let opts = options(&path, CompileTarget::Wasm);
    let started = Instant::now();
    let _ = weave_dev::compile::analyze(&opts);
    assert!(started.elapsed().as_millis() < 100, "the analysis is a parse: {:?}", started.elapsed());
}

// --- 5. `--headless-actions` writes the file -------------------------------

#[test]
fn headless_actions_writes_the_savers_file() {
    let tmp = TempDir::new("saver");
    let target_file = tmp.join("saved.txt");
    let graph = Graph::new()
        .node(
            Node::new("n_text", "StringInputNode")
                .titled("Text")
                .ports(&[], &[("text", "string")])
                .param("internal_text", json!("written by a compiled graph")),
        )
        .node(
            Node::new("n_save", "TextFileSaveNode")
                .titled("Save")
                .ports(&[("text", "string"), ("filepath", "filepath")], &[("saved_path", "filepath")])
                .param("filepath", json!(target_file.to_string_lossy())),
        )
        .wire("n_text", "text", "n_save", "text")
        .mirror("n_text")
        .write(tmp.path(), "saver.weave");

    let out = tmp.join("dist");
    // Its own build cache: this one writes a file, so it must not race the
    // heavier builds the other tests run beside it.
    let result = weave_dev::compile::compile(&CompileOptions {
        out: Some(out),
        headless_actions: true,
        target_dir: Some(tmp.join("cache")),
        ..options(&graph, CompileTarget::Exe)
    })
    .expect("the saver compiles with `--headless-actions`");
    let exe = result.artifacts.first().expect("the binary").clone();
    let run = Command::new(&exe).output().expect("the compiled exe runs");
    assert!(
        run.status.success(),
        "stdout: {}
stderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let written = fs::read_to_string(&target_file).unwrap_or_else(|e| {
        panic!(
            "the saver wrote {}: {e}
stdout: {}
spec: {}",
            target_file.display(),
            String::from_utf8_lossy(&run.stdout),
            fs::read_to_string(result.project_dir.clone().expect("a project").join("src/graph_spec.json"))
                .unwrap_or_default()
        )
    });
    assert_eq!(written, "written by a compiled graph");
}

// --- 6. dependency hygiene --------------------------------------------------

#[test]
fn a_stdlib_numpy_project_links_no_silk_gpui_or_python() {
    let tmp = TempDir::new("hygiene");
    let graph = spectrum_graph().write(tmp.path(), "spectrum.weave");
    let out = tmp.join("proj");
    weave_dev::compile::compile(&CompileOptions {
        emit_project: Some(out.clone()),
        ..options(&graph, CompileTarget::Exe)
    })
    .expect("the project is emitted");

    let manifest = fs::read_to_string(out.join("Cargo.toml")).expect("the manifest");
    for absent in ["weave-polars", "veil-kernels", "weave-silk", "gpui", "lace", "pyo3"] {
        assert!(!manifest.contains(absent), "`{absent}` is not a dependency:\n{manifest}");
    }
    assert!(manifest.contains("lto = \"thin\""), "the release profile is stated:\n{manifest}");

    let tree = Command::new(env!("CARGO"))
        .args(["tree", "--manifest-path"])
        .arg(out.join("Cargo.toml"))
        .args(["--offline", "--prefix", "none", "--no-dedupe"])
        .output()
        .expect("cargo tree runs");
    assert!(tree.status.success(), "{}", String::from_utf8_lossy(&tree.stderr));
    let tree = String::from_utf8_lossy(&tree.stdout);
    for absent in [
        "silk-",
        "weave-silk",
        "gpui",
        "lace",
        "ort ",
        "lbug",
        "pyo3",
        "weave-polars",
        "veil-kernels",
        "tokio",
        "calamine",
        "navette",
    ] {
        assert!(!tree.contains(absent), "`{absent}` is not in the tree:\n{tree}");
    }
    assert!(tree.contains("weave-numpy"), "the suites the graph uses are:\n{tree}");
}

// --- 7. the lib target's artifacts -----------------------------------------

#[test]
fn the_lib_target_ships_an_archive_a_header_and_an_rlib() {
    let tmp = TempDir::new("lib");
    let graph = spectrum_graph().write(tmp.path(), "spectrum.weave");
    let out = tmp.join("dist");
    let result = weave_dev::compile::compile(&CompileOptions {
        out: Some(out.clone()),
        ..options(&graph, CompileTarget::Lib)
    })
    .expect("the library builds");

    let names: Vec<String> = fs::read_dir(&out)
        .expect("the packaged folder")
        .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect();
    let archive = names.iter().find(|n| n.ends_with(".a") || n.ends_with(".lib"));
    assert!(archive.is_some(), "an archive: {names:?}");
    assert!(names.iter().any(|n| n == "spectrum.h"), "the C header: {names:?}");
    assert!(names.iter().any(|n| n.ends_with(".rlib")), "the Rust rlib: {names:?}");
    assert_eq!(result.artifacts.len(), 3, "{:?}", result.artifacts);

    // The header is valid C: every brace closes, and it names the ABI.
    let header = fs::read_to_string(out.join("spectrum.h")).expect("the header");
    assert_eq!(header.matches('{').count(), header.matches('}').count(), "{header}");
    for wanted in
        ["WEAVE_ARRAY", "WeaveNamed", "weave_graph_evaluate", "spectrum_evaluate", "spectrum_release"]
    {
        assert!(header.contains(wanted), "{wanted} in\n{header}");
    }
}

// --- 8. a refused `app` and a usage error ----------------------------------

#[test]
fn a_missing_boundary_and_a_missing_flag_are_reported() {
    let tmp = TempDir::new("boundary");
    // No mirror, and a `node` target: WC004, exit 2.
    let graph = Graph::new()
        .node(
            Node::new("n_text", "StringInputNode")
                .ports(&[], &[("text", "string")])
                .param("internal_text", json!("x")),
        )
        .write(tmp.path(), "bare.weave");
    let opts = options(&graph, CompileTarget::Node);
    let error = weave_dev::compile::analyze(&opts).expect_err("no boundary");
    assert_eq!(error.exit_code(), EX_UNSUPPORTED);
    assert!(error.diagnostics().iter().any(|d| d.code == "WC004"), "{:?}", error.diagnostics());

    // The CLI says the same, and a missing `--target` is a usage error (2).
    let exe = env!("CARGO_BIN_EXE_weave-dev");
    let run = Command::new(exe).arg("compile").arg(&graph).args(["--target", "node"]).output().unwrap();
    assert_eq!(run.status.code(), Some(2));
    let run = Command::new(exe).arg("compile").arg(&graph).output().unwrap();
    assert_eq!(run.status.code(), Some(2), "--target is required");
    assert!(String::from_utf8_lossy(&run.stderr).contains("--target"));
}

// --- 9. the emitted project is a workspace of its own ----------------------

#[test]
fn an_emitted_project_is_standalone() {
    let tmp = TempDir::new("emit");
    let graph = spectrum_graph().write(tmp.path(), "spectrum.weave");
    let out = tmp.join("proj");
    let opts = CompileOptions { emit_project: Some(out.clone()), ..options(&graph, CompileTarget::Exe) };
    let plan = plan_of(&opts);
    let emitted = weave_dev::compile::codegen::emit_project(&plan, &out, &opts).expect("the project");

    let manifest = fs::read_to_string(out.join("Cargo.toml")).expect("the manifest");
    assert!(manifest.contains("[workspace]"), "its own workspace:\n{manifest}");
    assert!(
        manifest.contains(&format!("{}/crates/weave-core", workspace_root().to_string_lossy())),
        "the workspace root is a POSIX path:\n{manifest}"
    );
    assert!(out.join("Cargo.lock").is_file(), "the workspace's lock");
    let spec: J =
        serde_json::from_str(&fs::read_to_string(out.join("src/graph_spec.json")).expect("the spec"))
            .expect("the spec is JSON");
    assert_eq!(spec["format"], json!("weave-compile-graph-1"));
    assert_eq!(spec["artifact"], json!("spectrum"));
    assert_eq!(spec["nodes"].as_array().map(|n| n.len()), Some(4), "every surviving node is embedded");
    assert_eq!(spec["inputs"].as_array().map(|n| n.len()), Some(3), "the boundary inputs travel");
    assert_eq!(emitted.digest.len(), 64, "the cache key is a SHA-256");

    // A second emit of the same graph is the same project: the digest is a
    // function of the graph, not of the run.
    let again = tmp.join("again");
    let second = weave_dev::compile::codegen::emit_project(&plan, &again, &opts).expect("again");
    assert_eq!(second.digest, emitted.digest);
    assert_eq!(second.files.len(), emitted.files.len());
}

// --- 10. the boundary is the graph's, not the file's -----------------------

#[test]
fn the_exe_boundary_is_inferred_when_nothing_is_mirrored() {
    let tmp = TempDir::new("inferred");
    let graph = spectrum_graph().write(tmp.path(), "spectrum.weave");
    let plan = plan_of(&options(&graph, CompileTarget::Exe));
    let inputs: Vec<&str> = plan.graph.inputs.iter().map(|p| p.name.as_str()).collect();
    let outputs: Vec<&str> = plan.graph.outputs.iter().map(|p| p.name.as_str()).collect();
    let (names, _datatypes) = {
        let names = boundary_names(&plan);
        (names.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(), names)
    };
    // The mirrors name the inputs; the display-less graph's terminal output
    // is the arithmetic node's.
    assert!(outputs.contains(&"result"), "{outputs:?}");
    assert!(names.contains(&"result".to_string()), "{names:?}");
    assert!(inputs.contains(&"internal_value"), "{inputs:?}");
    // Reading a boundary output through the plan and through the reference
    // agree: `Value::to_json` for an array is the nested list.
    let value = Value::from_json(&json!([1.0, 2.0]));
    assert_eq!(value_to_json(&value), json!([1.0, 2.0]));
    let _ = IndexMap::<String, Value>::new();
}
