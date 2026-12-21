// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-dev compile`'s frontend, end to end: stages 1-4 through
//! [`analyze`], with real `.weave` files on disk, covering the plan's §3
//! capability matrix, its boundary rules (§10) and its refusal contract
//! (§6).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use serde_json::{Value as J, json};

use weave_dev::compile::{
    AnalyzeError, CompileOptions, CompilePlan, CompileTarget, DecisionPolicy, DiagSeverity, EX_UNSUPPORTED,
    KernelClass, Suite, analyze, format_diagnostics_json, format_diagnostics_text,
};

// --- a `.weave` file on disk ------------------------------------------------

/// A node of a test graph: the fields a `.weave` file saves under
/// `document`.
struct Node {
    uid: String,
    class: String,
    title: String,
    inputs: Vec<(String, String)>,
    outputs: Vec<(String, String)>,
    params: Vec<(String, J)>,
    facts: Option<J>,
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
            facts: None,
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

    fn facts(mut self, facts: J) -> Node {
        self.facts = Some(facts);
        self
    }

    fn to_json(&self) -> J {
        let mut document = json!({
            "uid": self.uid,
            "class": self.class,
            "title": self.title,
            "state": "NORMAL",
            "recorded": false,
            "inputs": self.inputs,
            "outputs": self.outputs,
            "params": J::Object(self.params.iter().cloned().collect()),
        });
        if let Some(facts) = &self.facts {
            document["facts"] = facts.clone();
        }
        json!({"id": self.uid, "class": self.class, "document": document})
    }
}

/// A test graph, saved as `weave-document-1`.
struct Graph {
    nodes: Vec<Node>,
    wires: Vec<(String, String, String, String)>,
    panels: J,
}

impl Graph {
    fn new() -> Graph {
        Graph { nodes: Vec::new(), wires: Vec::new(), panels: json!({"dynamic": [], "static": []}) }
    }

    fn node(mut self, node: Node) -> Graph {
        self.nodes.push(node);
        self
    }

    fn wire(mut self, src: &str, src_port: &str, dst: &str, dst_port: &str) -> Graph {
        self.wires.push((src.into(), src_port.into(), dst.into(), dst_port.into()));
        self
    }

    /// Mirror *uid* in the save-time panel set.
    fn mirror(mut self, uid: &str) -> Graph {
        self.panels["static"].as_array_mut().unwrap().push(json!({"node_uuid": uid, "title": uid}));
        self
    }

    /// Mirror *uid* with the layout hints a compiled app reads: the section
    /// it belongs in and its place within it.
    fn surface(mut self, uid: &str, section: &str, order: i32) -> Graph {
        self.panels["static"].as_array_mut().unwrap().push(json!({
            "node_uuid": uid,
            "title": format!("{uid} surface"),
            "section": section,
            "order": order,
        }));
        self
    }

    /// Mirror *uid* as a closed dock: a hidden mirror shows nothing.
    fn hidden_mirror(mut self, uid: &str) -> Graph {
        self.panels["static"].as_array_mut().unwrap().push(json!({"node_uuid": uid, "hidden": true}));
        self
    }

    /// Save a session layout named *name* showing *uids*, as the active one.
    fn layout(mut self, name: &str, uids: &[&str]) -> Graph {
        let shown: Vec<J> = uids.iter().map(|uid| json!({"node_uuid": uid, "title": uid})).collect();
        self.panels["layouts"] = json!([{"name": name, "panels": {"dynamic": [], "static": shown}}]);
        self.panels["active_layout"] = json!(name);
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
        let document = json!({
            "format": "weave-document-1",
            "meta": {"version": "4.3"},
            "panels": self.panels,
            "groups": [],
            "nodes": nodes,
            "connections": connections,
        });
        serde_json::to_string_pretty(&document).expect("a graph serializes")
    }
}

/// A temporary folder, removed when the test ends.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> TempDir {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("weave-dev-compile-{}-{tag}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("a temp dir");
        TempDir { path }
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.path.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("a temp subdir");
        }
        fs::write(&path, text).expect("a temp file");
        path
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn options(graph: &Path, target: CompileTarget) -> CompileOptions {
    CompileOptions { graph_path: graph.to_path_buf(), target, ..CompileOptions::default() }
}

/// Every diagnostic of a refusal.
fn refusal(opts: &CompileOptions) -> Vec<weave_dev::compile::Diagnostic> {
    match analyze(opts) {
        Ok(plan) => panic!("expected a refusal, got a plan for {} nodes", plan.graph.nodes.len()),
        Err(AnalyzeError::Unsupported { diagnostics }) => diagnostics,
        Err(other) => panic!("expected a refusal, got {other}"),
    }
}

fn codes(diags: &[weave_dev::compile::Diagnostic]) -> Vec<&str> {
    diags.iter().map(|d| d.code.as_str()).collect()
}

// --- 1. the V6 Silk guard ----------------------------------------------------

#[test]
fn every_v6_silk_class_is_refused_with_its_replacement() {
    let tmp = TempDir::new("v6-silk");
    let mut graph = Graph::new().node(Node::new("n_keep", "Constant").titled("Kept"));
    for (i, (class, _)) in weave_dev::compile::classify::LEGACY_V6_SILK_CLASSES.iter().enumerate() {
        graph = graph.node(Node::new(&format!("n_{i:02}"), class));
    }
    let path = tmp.write("v6.weave", &graph.text());
    let diags = refusal(&options(&path, CompileTarget::Wasm));

    assert_eq!(diags.len(), 40, "one refusal per V6 class: {diags:#?}");
    assert!(diags.iter().all(|d| d.code == "WC006"), "{:?}", codes(&diags));
    assert!(diags.iter().all(|d| d.severity == DiagSeverity::Error));
    assert!(
        !diags.iter().any(|d| d.node_uid.as_deref() == Some("n_keep")),
        "a class that is not V6 Silk is untouched"
    );
    for (class, replacement) in weave_dev::compile::classify::LEGACY_V6_SILK_CLASSES {
        let diag = diags
            .iter()
            .find(|d| d.node_class.as_deref() == Some(*class))
            .unwrap_or_else(|| panic!("{class} is refused"));
        assert!(diag.message.contains(replacement), "{class} names {replacement}: {}", diag.message);
        assert!(diag.fix.as_deref().unwrap_or_default().contains("`silk.*` replacement"));
    }
}

// --- 2. one pass, every error, under 100 ms ---------------------------------

#[test]
fn one_pass_reports_every_offending_node_in_under_100_ms() {
    let tmp = TempDir::new("multi-error");
    let graph = Graph::new()
        .node(Node::new("n_silk", "silk.agent"))
        .node(Node::new("n_wasm", "WasmFunctionNode"))
        .node(Node::new("n_timer", "CountdownTimerNode"))
        .node(Node::new("n_save", "TextFileSaveNode"))
        .node(Node::new("n_unknown", "MysteryPluginNode"));
    let path = tmp.write("multi.weave", &graph.text());
    let opts = options(&path, CompileTarget::Wasm);
    // The declaration table is built once per process: the refusal itself is
    // what has to be quick, not a cold start in another test's wake.
    let _ = analyze(&opts);
    let started = Instant::now();
    let diags = refusal(&opts);
    let elapsed = started.elapsed();

    assert_eq!(codes(&diags), ["WC001", "WC001", "WC003", "WC003", "WC002"], "{diags:#?}");
    let uids: Vec<&str> = diags.iter().map(|d| d.node_uid.as_deref().unwrap_or_default()).collect();
    assert_eq!(uids, ["n_silk", "n_wasm", "n_timer", "n_save", "n_unknown"], "in file order");
    assert!(elapsed.as_millis() < 100, "a refusal is a parse, not a build: {elapsed:?}");
    assert_eq!(AnalyzeError::Unsupported { diagnostics: diags }.exit_code(), EX_UNSUPPORTED);
}

// --- 3. a real v7 Silk fixture ----------------------------------------------

#[test]
fn a_v7_silk_fixture_is_refused() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../weave-silk/tests/fixtures/v7/prompt_agent_chat.weave");
    assert!(fixture.is_file(), "{}: the in-repo v7 fixture", fixture.display());
    let opts = options(&fixture, CompileTarget::Exe);
    // The declaration table is built once per process: the refusal itself is
    // what has to be quick, not a cold start in another test's wake.
    let _ = analyze(&opts);
    let started = Instant::now();
    let diags = refusal(&opts);
    let elapsed = started.elapsed();
    assert!(diags.iter().any(|d| d.code == "WC001"), "{:?}", codes(&diags));
    assert!(elapsed.as_millis() < 100, "a refusal is a parse, not a build: {elapsed:?}");
}

// --- 4. Class 4 savers -------------------------------------------------------

/// A graph whose only sink is the saver, so `--headless-actions` decides
/// whether it survives at all.
fn saver_graph(class: &str) -> Graph {
    Graph::new()
        .node(Node::new("n_in", "FloatInputNode").titled("Value"))
        .node(Node::new("n_save", class))
        .wire("n_in", "value", "n_save", "text")
}

#[test]
fn savers_need_headless_actions_on_exe() {
    let tmp = TempDir::new("savers");
    for class in ["TextFileSaveNode", "AdvancedTextSaverNode", "PolarsExcelWriterNode"] {
        let path = tmp.write(&format!("{class}.weave"), &saver_graph(class).text());

        // Refused by default on every headless target.
        for target in [CompileTarget::Exe, CompileTarget::Lib, CompileTarget::Node, CompileTarget::Wasm] {
            let diags = refusal(&options(&path, target));
            assert_eq!(codes(&diags), ["WC003"], "{class} on {}", target.as_str());
            assert_eq!(diags[0].node_uid.as_deref(), Some("n_save"));

            // `--headless-actions` is `exe` only.
            let with_actions = CompileOptions { headless_actions: true, ..options(&path, target) };
            if target == CompileTarget::Exe {
                let plan = analyze(&with_actions).expect("exe fires the button");
                let saver = plan.graph.nodes.iter().find(|n| n.uid == "n_save").expect("the saver survives");
                assert_eq!(saver.class, KernelClass::InteractiveAction);
                assert_eq!(saver.action_to_fire.as_deref(), Some("btn_save"), "{class}");
                assert!(plan.needs_fs, "a saver writes a file: {class}");
                assert!(plan.diagnostics.iter().all(|d| d.severity != DiagSeverity::Error));
            } else {
                let diags = refusal(&with_actions);
                assert_eq!(codes(&diags), ["WC003"], "{class} on {} stays refused", target.as_str());
            }
        }
    }
}

// --- 5. timers ---------------------------------------------------------------

#[test]
fn a_timer_is_refused_even_with_headless_actions() {
    let tmp = TempDir::new("timer");
    let graph = saver_graph("CountdownTimerNode").wire("n_save", "remaining", "n_in", "value");
    let path = tmp.write("timer.weave", &graph.text());
    for target in [CompileTarget::Exe, CompileTarget::Lib, CompileTarget::Node, CompileTarget::Wasm] {
        let diags = refusal(&CompileOptions { headless_actions: true, ..options(&path, target) });
        assert_eq!(codes(&diags), ["WC003"], "on {}", target.as_str());
        assert!(diags[0].message.contains("timer"), "{}", diags[0].message);
    }
}

// --- 6. display-sink pruning ------------------------------------------------

#[test]
fn display_sinks_are_pruned_and_what_they_showed_is_kept() {
    let tmp = TempDir::new("prune");
    for class in ["GenericDisplayNode", "PolarsTableViewNode"] {
        let graph = Graph::new()
            .node(Node::new("n_in", "FloatInputNode").titled("Value").param("internal_value", json!(2.0)))
            .node(Node::new("n_show", class).titled("Shown"))
            .wire(
                "n_in",
                "value",
                "n_show",
                match class {
                    "PolarsTableViewNode" => "table",
                    _ => "data",
                },
            )
            .mirror("n_show");
        let path = tmp.write(&format!("{class}.weave"), &graph.text());
        let plan = analyze(&options(&path, CompileTarget::Exe)).expect("a mirrored display compiles");

        let pruned = plan.diagnostics.iter().find(|d| d.code == "WC_PRUNED").expect("an info note");
        assert_eq!(pruned.severity, DiagSeverity::Info);
        assert_eq!(pruned.node_uid.as_deref(), Some("n_show"));
        assert_eq!(pruned.node_class.as_deref(), Some(class));
        assert_eq!(pruned.node_title.as_deref(), Some("Shown"));
        assert!(!plan.graph.nodes.iter().any(|n| n.uid == "n_show"), "{class} is gone");
        assert_eq!(plan.graph.nodes.len(), 1, "its upstream stays");
        assert_eq!(plan.graph.outputs.len(), 1, "the display's wire is the output");
        assert_eq!(plan.graph.outputs[0].node_uid, "n_in");
        assert_eq!(plan.graph.outputs[0].port_name, "value");
        assert_eq!(plan.graph.outputs[0].name, "shown");
        assert_eq!(plan.graph.outputs[0].datatype, "float");
    }
}

#[test]
fn an_exe_infers_the_output_a_pruned_display_was_showing() {
    let tmp = TempDir::new("prune-inferred");
    let graph = Graph::new()
        .node(Node::new("n_in", "FloatInputNode"))
        .node(Node::new("n_show", "MarkdownDisplayNode"))
        .wire("n_in", "value", "n_show", "data");
    let path = tmp.write("hidden.weave", &graph.text());
    let plan = analyze(&options(&path, CompileTarget::Exe)).expect("an exe compiles without mirrors");
    assert_eq!(codes(&plan.diagnostics), ["WC_PRUNED"]);
    assert_eq!(plan.graph.outputs.len(), 1);
    assert_eq!(plan.graph.outputs[0].node_uid, "n_in");
}

// --- 7. boundary resolution --------------------------------------------------

/// `n_sum = n_a + n_b`, with `n_show` consuming the result.
fn sum_graph() -> Graph {
    Graph::new()
        .node(Node::new("n_a", "FloatInputNode").titled("A").param("internal_value", json!(1.0)))
        .node(Node::new("n_b", "FloatInputNode").titled("B").param("internal_value", json!(2.0)))
        .node(Node::new("n_sum", "PythonArithmeticNode").titled("Sum"))
        .node(Node::new("n_show", "GenericDisplayNode").titled("Total"))
        .wire("n_a", "value", "n_sum", "A")
        .wire("n_b", "value", "n_sum", "B")
        .wire("n_sum", "result", "n_show", "data")
}

#[test]
fn an_io_manifest_names_the_ports_exactly() {
    let tmp = TempDir::new("manifest");
    let path = tmp.write("sum.weave", &sum_graph().text());
    let manifest = tmp.write(
        "io.json",
        &json!({
            "inputs": [{"name": "a", "node": "n_sum", "port": "A"}],
            "outputs": [{"name": "total", "node": "n_sum", "port": "result", "datatype": "float"}],
        })
        .to_string(),
    );
    let opts = CompileOptions { io_manifest: Some(manifest), ..options(&path, CompileTarget::Wasm) };
    let plan = analyze(&opts).expect("an explicit manifest compiles for wasm");

    assert_eq!(plan.graph.inputs.len(), 1);
    assert_eq!(plan.graph.inputs[0].name, "a");
    assert_eq!(plan.graph.inputs[0].node_uid, "n_sum");
    assert_eq!(plan.graph.inputs[0].port_name, "A");
    assert!(!plan.graph.inputs[0].is_param, "A is an input port, not a control");
    assert_eq!(plan.graph.outputs.len(), 1);
    assert_eq!(plan.graph.outputs[0].name, "total");
    assert_eq!(plan.graph.outputs[0].datatype, "float");
    // The display the manifest does not name is dead.
    assert!(plan.graph.nodes.iter().all(|n| n.uid != "n_show"));
}

#[test]
fn a_manifest_that_names_what_the_graph_lacks_is_refused() {
    let tmp = TempDir::new("manifest-bad");
    let path = tmp.write("sum.weave", &sum_graph().text());
    let manifest = tmp.write(
        "io.json",
        &json!({
            "inputs": [{"name": "a", "node": "n_nowhere", "port": "A"}],
            "outputs": [{"name": "o", "node": "n_sum", "port": "A"}],
        })
        .to_string(),
    );
    let opts = CompileOptions { io_manifest: Some(manifest), ..options(&path, CompileTarget::Lib) };
    let diags = refusal(&opts);
    assert!(codes(&diags).iter().all(|c| *c == "WC004"), "{diags:#?}");
    assert_eq!(diags.len(), 2, "the missing node and the port that is not an output: {diags:#?}");
}

#[test]
fn mirrors_are_read_from_the_panels_and_from_the_active_layout() {
    let tmp = TempDir::new("mirrors");
    // Save-time panels: the display is mirrored.
    let path = tmp.write("panels.weave", &sum_graph().mirror("n_show").text());
    let plan = analyze(&options(&path, CompileTarget::Node)).expect("a mirrored graph compiles for node");
    assert_eq!(plan.graph.mirrored_uids, ["n_show"]);
    assert_eq!(plan.graph.outputs.len(), 1);
    assert_eq!(plan.graph.outputs[0].node_uid, "n_sum", "the display's wire is the output");
    assert_eq!(plan.graph.outputs[0].name, "total");
    assert!(plan.graph.inputs.is_empty(), "the display hides the two inputs it sums");

    // A mirrored control with no output to mirror is not a contract: the
    // node target has nothing to produce.
    let path = tmp.write("control-only.weave", &sum_graph().mirror("n_a").text());
    assert_eq!(codes(&refusal(&options(&path, CompileTarget::Node))), ["WC004"]);

    // ... and a session layout replaces the save-time panels when it loads,
    // so the layout's mirrors are the ones that count.
    let path =
        tmp.write("layout.weave", &sum_graph().mirror("n_a").layout("Main", &["n_a", "n_show"]).text());
    let plan = analyze(&options(&path, CompileTarget::Node)).expect("the layout's mirrors compile");
    assert_eq!(plan.graph.mirrored_uids, ["n_a", "n_show"], "the active layout replaces the saved panels");
    assert_eq!(plan.graph.inputs.len(), 1);
    assert_eq!(plan.graph.inputs[0].node_uid, "n_a");
    assert_eq!(plan.graph.inputs[0].port_name, "internal_value");
    assert_eq!(plan.graph.inputs[0].default_value, Some(json!(1.0)));
    assert!(plan.graph.inputs[0].is_param);
    assert_eq!(plan.graph.outputs.len(), 1);
    assert_eq!(plan.graph.outputs[0].node_uid, "n_sum");
}

#[test]
fn an_exe_without_mirrors_infers_its_ports() {
    let tmp = TempDir::new("inferred");
    let path = tmp.write("sum.weave", &sum_graph().text());
    let plan = analyze(&options(&path, CompileTarget::Exe)).expect("an exe infers its boundary");

    let names: Vec<&str> = plan.graph.inputs.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["internal_value", "b_internal_value"], "{names:?}");
    assert_eq!(plan.graph.inputs[0].default_value, Some(json!(1.0)));
    assert_eq!(plan.graph.inputs[1].default_value, Some(json!(2.0)));
    assert_eq!(plan.graph.inputs[0].datatype, "float");
    // The display was showing the sum: that wire is the exe's output.
    assert_eq!(plan.graph.outputs.len(), 1);
    assert_eq!(plan.graph.outputs[0].node_uid, "n_sum");
    assert_eq!(plan.graph.outputs[0].name, "result");
    assert_eq!(codes(&plan.diagnostics), ["WC_PRUNED"]);
}

#[test]
fn lib_node_and_wasm_need_a_mirror_or_a_manifest() {
    let tmp = TempDir::new("no-boundary");
    let path = tmp.write("sum.weave", &sum_graph().text());
    for target in [CompileTarget::Lib, CompileTarget::Node, CompileTarget::Wasm] {
        let diags = refusal(&options(&path, target));
        assert_eq!(codes(&diags), ["WC004"], "on {}", target.as_str());
        assert!(diags[0].message.contains(target.as_str()), "{}", diags[0].message);
        assert!(diags[0].fix.as_deref().unwrap_or_default().contains("--io-manifest"));
    }
}

// --- 8. suites and levels ----------------------------------------------------

#[test]
fn a_graph_links_only_the_suites_it_uses() {
    let tmp = TempDir::new("suites");
    let graph = Graph::new()
        .node(Node::new("n_a", "FloatInputNode"))
        .node(Node::new("n_b", "FloatInputNode"))
        .node(Node::new("n_sum", "NumpyArithmeticNode"))
        .node(Node::new("n_red", "NumpyReductionNode"))
        .wire("n_a", "value", "n_sum", "A")
        .wire("n_b", "value", "n_sum", "B")
        .wire("n_sum", "result", "n_red", "A");
    let path = tmp.write("numpy.weave", &graph.text());
    let plan = analyze(&options(&path, CompileTarget::Exe)).expect("a pure numpy graph compiles");

    let suites: Vec<Suite> = plan.suites.iter().copied().collect();
    assert_eq!(suites, [Suite::Core, Suite::Stdlib, Suite::Numpy], "no Polars, no Veil");
    assert!(!plan.needs_fs, "nothing here touches the disk");
    assert_eq!(plan.schedule.order, ["n_a", "n_b", "n_sum", "n_red"]);
    assert_eq!(plan.schedule.levels, [vec!["n_a", "n_b"], vec!["n_sum"], vec!["n_red"]]);
    assert_eq!(plan.schedule.level_of("n_red"), Some(2));
}

#[test]
fn a_multi_suite_graph_links_every_suite_it_uses() {
    let tmp = TempDir::new("multi-suite");
    let graph = Graph::new()
        .node(Node::new("n_a", "FloatInputNode"))
        .node(Node::new("n_b", "FloatInputNode"))
        .node(Node::new("n_sum", "NumpyArithmeticNode"))
        .node(Node::new("n_red", "NumpyReductionNode"))
        .node(Node::new("n_xl", "PolarsExcelReaderNode"))
        .node(Node::new("n_veil", "VeilSolve"))
        .wire("n_a", "value", "n_sum", "A")
        .wire("n_b", "value", "n_sum", "B")
        .wire("n_sum", "result", "n_red", "A");
    let path = tmp.write("everything.weave", &graph.text());
    let plan = analyze(&options(&path, CompileTarget::Exe)).expect("every headless suite compiles");

    let suites: Vec<Suite> = plan.suites.iter().copied().collect();
    assert_eq!(suites, [Suite::Core, Suite::Stdlib, Suite::Numpy, Suite::Polars, Suite::Veil]);
    assert!(plan.needs_fs, "the Excel reader reads a workbook");
    assert_eq!(plan.schedule.levels.len(), 3, "{:?}", plan.schedule.levels);
    assert_eq!(plan.schedule.levels[1], ["n_sum"]);
    assert_eq!(plan.schedule.levels[2], ["n_red"]);
    let diamonds = &plan.schedule.levels[0];
    assert!(diamonds.contains(&"n_a".to_string()) && diamonds.contains(&"n_b".to_string()), "{diamonds:?}");
}

#[test]
fn an_unused_suite_is_not_linked() {
    let tmp = TempDir::new("unused-suite");
    let graph = Graph::new()
        .node(Node::new("n_a", "FloatInputNode"))
        .node(Node::new("n_b", "FloatInputNode"))
        .node(Node::new("n_sum", "PythonArithmeticNode"))
        .wire("n_a", "value", "n_sum", "A")
        .wire("n_b", "value", "n_sum", "B");
    let path = tmp.write("core.weave", &graph.text());
    let plan = analyze(&options(&path, CompileTarget::Exe)).expect("a core-only graph compiles");
    assert_eq!(plan.suites.iter().copied().collect::<Vec<_>>(), [Suite::Core, Suite::Stdlib]);
}

// --- 9. cycles ---------------------------------------------------------------

#[test]
fn a_cycle_is_refused() {
    let tmp = TempDir::new("cycle");
    let graph = Graph::new()
        .node(Node::new("n_one", "PythonArithmeticNode"))
        .node(Node::new("n_two", "PythonUnaryMathNode"))
        .node(Node::new("n_show", "GenericDisplayNode"))
        .mirror("n_show")
        .wire("n_one", "result", "n_two", "x")
        .wire("n_two", "result", "n_one", "A")
        .wire("n_two", "result", "n_show", "data");
    let path = tmp.write("cycle.weave", &graph.text());
    let diags = refusal(&options(&path, CompileTarget::Exe));
    assert_eq!(
        codes(&diags),
        ["WC_PRUNED", "WC_CYCLE"],
        "the display is dead, the loop is fatal: {diags:#?}"
    );
    let errors: Vec<&str> =
        diags.iter().filter(|d| d.severity == DiagSeverity::Error).map(|d| d.code.as_str()).collect();
    assert_eq!(errors, ["WC_CYCLE"]);
}

// --- 10. `[build.static]` plugin discovery -----------------------------------

/// A set manifest as this binary writes one: its `weave` range comes from
/// `weave_version_range`, so the fixture cannot name another Weave (N13).
fn plugin_manifest() -> String {
    format!(
        r#"format = "weave-plugin 1.1"

[plugin]
publisher = "acme"
id = "acme"
version = "0.1.0"
weave = "{}"

[capabilities]
threads = true

[[component]]
id = "acme.kernels"
provider = "native"
crate = "acme-kernels"
contract = "weave-node 1.0"
nodes = ["AcmeGainNode"]

[build.static]
path = "kernels"
crate = "acme-kernels"
"#,
        weave_dev::weave_version_range()
    )
}

/// A graph holding one node of the plugin's class, wired to an output.
fn plugin_graph() -> Graph {
    Graph::new()
        .node(Node::new("n_in", "FloatInputNode"))
        .node(Node::new("n_plug", "AcmeGainNode").ports(&[("A", "float")], &[("gain", "float")]))
        .wire("n_in", "value", "n_plug", "A")
}

#[test]
fn a_static_plugin_crate_is_linked() {
    let tmp = TempDir::new("plugin-static");
    let manifest = tmp.write("sets/acme/weave-plugin.toml", &plugin_manifest());
    let crate_root = manifest.parent().unwrap().join("kernels");
    fs::create_dir_all(&crate_root).unwrap();
    fs::write(crate_root.join("Cargo.toml"), "[package]\nname = \"acme-kernels\"\n").unwrap();
    let path = tmp.write("plugin.weave", &plugin_graph().text());
    let opts =
        CompileOptions { plugin_roots: vec![tmp.path().join("sets")], ..options(&path, CompileTarget::Exe) };
    let plan = analyze(&opts).expect("a static plugin compiles in");
    let node = plan.graph.nodes.iter().find(|n| n.uid == "n_plug").expect("the plugin node survives");
    assert_eq!(node.class, KernelClass::PureCompute);
    assert_eq!(plan.static_plugins.len(), 1);
    assert_eq!(plan.static_plugins[0].set_id, "acme");
    assert_eq!(plan.static_plugins[0].crate_name, "acme-kernels");
    assert_eq!(plan.static_plugins[0].kinds, ["AcmeGainNode"]);
    assert_eq!(plan.static_plugins[0].crate_path, crate_root);
    assert!(plan.suites.iter().all(|s| *s == Suite::Core || *s == Suite::Stdlib));
}

#[test]
fn a_plugin_without_a_static_crate_is_refused() {
    let tmp = TempDir::new("plugin-no-static");
    let text =
        plugin_manifest().replace("[build.static]\npath = \"kernels\"\ncrate = \"acme-kernels\"\n", "");
    tmp.write("sets/acme/weave-plugin.toml", &text);
    let path = tmp.write("plugin.weave", &plugin_graph().text());
    let opts =
        CompileOptions { plugin_roots: vec![tmp.path().join("sets")], ..options(&path, CompileTarget::Exe) };
    let diags = refusal(&opts);
    assert_eq!(codes(&diags), ["WC002"], "{diags:#?}");
    assert_eq!(diags[0].node_uid.as_deref(), Some("n_plug"));
    assert_eq!(diags[0].node_class.as_deref(), Some("AcmeGainNode"));
}

#[test]
fn a_plugin_whose_crate_path_has_no_cargo_toml_is_refused() {
    let tmp = TempDir::new("plugin-empty-crate");
    tmp.write("sets/acme/weave-plugin.toml", &plugin_manifest());
    // `kernels/` exists but holds no `Cargo.toml`.
    fs::create_dir_all(tmp.path().join("sets/acme/kernels")).unwrap();
    let path = tmp.write("plugin.weave", &plugin_graph().text());
    let opts =
        CompileOptions { plugin_roots: vec![tmp.path().join("sets")], ..options(&path, CompileTarget::Exe) };
    assert_eq!(codes(&refusal(&opts)), ["WC002"]);
}

#[test]
fn a_python_plugin_node_is_refused_as_python() {
    let tmp = TempDir::new("plugin-python");
    let text = plugin_manifest()
        .replace("provider = \"native\"", "provider = \"python\"")
        .replace("crate = \"acme-kernels\"\ncontract", "module = \"acme\"\ncontract");
    tmp.write("sets/acme/weave-plugin.toml", &text);
    let path = tmp.write("plugin.weave", &plugin_graph().text());
    let opts =
        CompileOptions { plugin_roots: vec![tmp.path().join("sets")], ..options(&path, CompileTarget::Exe) };
    let diags = refusal(&opts);
    assert_eq!(codes(&diags), ["WC001"], "{diags:#?}");
    assert!(diags[0].message.contains("Python worker"), "{}", diags[0].message);
}

#[test]
fn a_dynamic_node_gets_the_ports_its_saved_facts_describe() {
    let tmp = TempDir::new("facts");
    // No ports saved at all: they come from the declaration, spliced through
    // the facts the file recorded.
    let graph = Graph::new()
        .node(Node::new("n_multi", "MultiFloatOutputNode").titled("Splits").facts(json!({"count": 3})))
        .mirror("n_multi");
    let path = tmp.write("multi.weave", &graph.text());
    let plan = analyze(&options(&path, CompileTarget::Exe)).expect("a three-way split compiles");

    let node = plan.graph.nodes.iter().find(|n| n.uid == "n_multi").expect("the node survives");
    assert_eq!(node.outputs.len(), 3, "{:?}", node.outputs);
    assert_eq!(plan.graph.outputs.len(), 3);
    assert_eq!(plan.graph.outputs[0].name, "float_0");
    assert_eq!(plan.graph.outputs[2].name, "float_2");
}

// --- the target gates --------------------------------------------------------

#[test]
fn silk_features_and_every_target_are_gated() {
    let tmp = TempDir::new("gates");
    let path = tmp.write("sum.weave", &sum_graph().text());

    // M7.1: an `exe` with Silk needs a policy, and refuses to compile without one.
    let diags =
        refusal(&CompileOptions { features: vec!["silk".into()], ..options(&path, CompileTarget::Exe) });
    assert_eq!(codes(&diags), ["WC001"], "{diags:#?}");
    assert!(diags[0].message.contains("--policy"), "{}", diags[0].message);

    // With one, the same graph compiles and says what the licence is.
    let with_policy = CompileOptions {
        features: vec!["silk".into()],
        policy: Some("deny-all".into()),
        ..options(&path, CompileTarget::Exe)
    };
    let plan = analyze(&with_policy).expect("a pure-compute graph compiles with Silk linked");
    assert!(plan.suites.contains(&Suite::Silk), "the runtime is linked: {:?}", plan.suites);
    assert_eq!(plan.silk_policy, Some(DecisionPolicy::DenyAll));
    assert!(plan.diagnostics.iter().any(|d| d.code == "WC_LICENSE"));

    // Only `exe` links Silk in M7.1: `lib`, `node` and `wasm` say so.
    for target in [CompileTarget::Lib, CompileTarget::Node, CompileTarget::Wasm] {
        let opts = CompileOptions {
            features: vec!["silk".into()],
            policy: Some("deny-all".into()),
            ..options(&path, target)
        };
        let diags = refusal(&opts);
        assert_eq!(codes(&diags), ["WC001"], "{target:?}: {diags:#?}");
        assert!(diags[0].message.contains("only supported for `--target exe`"), "{}", diags[0].message);
    }

    // M7.2: the app target is a real one. A graph that mirrors nothing is
    // refused for the mirror (`WC005`), not for the target, and
    // `--auto-surface` answers that refusal.
    let diags = refusal(&options(&path, CompileTarget::App));
    assert_eq!(codes(&diags), ["WC005"], "no mirrors: {diags:#?}");
    let auto = CompileOptions { auto_surface: true, ..options(&path, CompileTarget::App) };
    let plan = analyze(&auto).expect("`--auto-surface` answers the mirror refusal");
    assert_eq!(plan.target, CompileTarget::App);
    assert!(!plan.graph.app_surfaces.is_empty(), "{:?}", plan.graph.app_surfaces);

    let unknown_feat =
        CompileOptions { features: vec!["bogus".into()], ..options(&path, CompileTarget::Exe) };
    assert_eq!(codes(&refusal(&unknown_feat)), ["WC001"], "unknown --features refused");

    // `--policy` without Silk asks for a feature the compile does not have.
    let stray_policy =
        CompileOptions { policy: Some("deny-all".into()), ..options(&path, CompileTarget::Exe) };
    let diags = refusal(&stray_policy);
    assert_eq!(codes(&diags), ["WC001"], "{diags:#?}");
    assert!(diags[0].message.contains("--features silk"), "{}", diags[0].message);
}

#[test]
fn a_mirrored_compute_node_feeding_an_unmirrored_display_exposes_its_output() {
    let tmp = TempDir::new("mirror-compute-unmirrored-display");
    // Only n_a and n_sum are mirrored; n_show is an un-mirrored GenericDisplayNode.
    let graph = sum_graph().mirror("n_a").mirror("n_sum");
    let path = tmp.write("sum.weave", &graph.text());
    let plan = analyze(&options(&path, CompileTarget::Lib)).expect("mirrored compute output survives");
    assert_eq!(plan.graph.outputs.len(), 1);
    assert_eq!(plan.graph.outputs[0].node_uid, "n_sum");
    assert_eq!(plan.graph.outputs[0].port_name, "result");
    assert!(!plan.graph.nodes.iter().any(|n| n.uid == "n_show"), "unmirrored display sink pruned");
    assert!(plan.diagnostics.iter().any(|d| d.code == "WC_PRUNED"));
}

// --- formatters --------------------------------------------------------------

#[test]
fn the_refusal_reads_as_the_plan_shows_it() {
    let tmp = TempDir::new("format");
    let graph = Graph::new()
        .node(Node::new("n_04", "silk.agent").titled("Researcher"))
        .node(Node::new("n_09", "WasmFunctionNode").titled("Custom Filter"));
    let path = tmp.write("research_pipeline.weave", &graph.text());
    let diags = refusal(&options(&path, CompileTarget::Wasm));

    let text = format_diagnostics_text(&path, CompileTarget::Wasm, &diags);
    assert!(
        text.contains("error[WC001]: target `wasm` refuses 2 node(s) in `research_pipeline.weave`"),
        "{text}"
    );
    assert!(text.contains("`n_04` (`silk.agent` — \"Researcher\")"), "{text}");
    assert!(text.contains("    fix: "), "{text}");

    let json = format_diagnostics_json(&path, CompileTarget::Wasm, &diags);
    assert_eq!(json["target"], "wasm");
    assert_eq!(json["ok"], false);
    assert_eq!(json["errors"], 2);
    assert_eq!(json["diagnostics"][0]["code"], "WC001");
    assert_eq!(json["diagnostics"][0]["node_uid"], "n_04");
}

// --- the plan itself ---------------------------------------------------------

#[test]
fn the_plan_names_the_artifact_and_its_kind() {
    let tmp = TempDir::new("names");
    let path = tmp.write("my_graph.weave", &sum_graph().mirror("n_show").text());
    let plan: CompilePlan = analyze(&options(&path, CompileTarget::Exe)).expect("a graph compiles");
    assert_eq!(plan.artifact_name, "my-graph");
    assert_eq!(plan.kind_name, "MyGraph");
    assert_eq!(plan.target, CompileTarget::Exe);
    assert!(plan.is_buildable());

    let named = CompileOptions { name: Some("Cool Sum".into()), ..options(&path, CompileTarget::Exe) };
    let plan = analyze(&named).expect("a named graph compiles");
    assert_eq!(plan.artifact_name, "cool-sum");
    assert_eq!(plan.kind_name, "CoolSum");
}

#[test]
fn a_graph_that_is_not_json_is_refused_as_a_parse() {
    let tmp = TempDir::new("parse");
    let path = tmp.write("broken.weave", "{ not json");
    let diags = refusal(&options(&path, CompileTarget::Exe));
    assert_eq!(codes(&diags), ["WC_PARSE"], "{diags:#?}");
}

#[test]
fn a_missing_graph_is_an_io_error() {
    let opts = options(Path::new("no-such-graph.weave"), CompileTarget::Exe);
    match analyze(&opts) {
        Err(AnalyzeError::Io(why)) => assert!(why.contains("no-such-graph.weave"), "{why}"),
        other => panic!("expected an io error, got {other:?}"),
    }
}

// --- M7.1: Silk in a compiled `exe` -----------------------------------------

/// `prompt_agent_chat.weave` as a test graph: endpoint -> model -> agent,
/// a prompt pulsing the agent's `run`, and the agent's `events` feeding a
/// chat display and a hook monitor. No panels: an `exe` infers its boundary.
fn silk_graph() -> Graph {
    Graph::new()
        .node(
            Node::new("n_endpoint", "silk.endpoint")
                .titled("Endpoint")
                .ports(
                    &[("provider", "string"), ("base_url", "string"), ("credential", "string")],
                    &[("endpoint", "endpoint")],
                )
                .param("provider", json!("lmstudio"))
                .param("base_url", json!("http://127.0.0.1:1234/v1"))
                .param("credential", json!("LMSTUDIO_API_KEY")),
        )
        .node(
            Node::new("n_model", "silk.model")
                .titled("Model")
                .ports(
                    &[
                        ("endpoint", "endpoint"),
                        ("model", "string"),
                        ("context_max", "int"),
                        ("context_length", "int"),
                        ("supports_tools", "bool"),
                    ],
                    &[("model_obj", "model_handle")],
                )
                .param("model", json!("qwen3-8b"))
                .param("context_max", json!(131072))
                .param("context_length", json!(8192))
                .param("supports_tools", json!(true)),
        )
        .node(
            Node::new("n_agent", "silk.agent")
                .titled("Agent")
                .ports(
                    &[
                        ("model_obj", "model_handle"),
                        ("toolset", "silk_toolset"),
                        ("role", "silk_role"),
                        ("system_prompt", "string"),
                        ("user_prompt", "string"),
                        ("inbox", "agent_message"),
                        ("run", "exec"),
                        ("permissions", "file_permissions"),
                        ("budget", "string"),
                        ("classifier", "silk_classifier"),
                    ],
                    &[
                        ("response", "string"),
                        ("outbox", "agent_message"),
                        ("events", "events"),
                        ("done", "exec"),
                    ],
                )
                .param("budget", json!("")),
        )
        .node(
            Node::new("n_prompt", "silk.prompt")
                .titled("Prompt")
                .ports(&[], &[("prompt", "string"), ("chat", "exec")]),
        )
        .node(Node::new("n_chat", "silk.chat_display").titled("Chat").ports(&[("event", "events")], &[]))
        .node(
            Node::new("n_hooks", "silk.hook_monitor")
                .titled("Hooks")
                .ports(&[("event", "events")], &[("counts", "dict")]),
        )
        .wire("n_endpoint", "endpoint", "n_model", "endpoint")
        .wire("n_model", "model_obj", "n_agent", "model_obj")
        .wire("n_prompt", "chat", "n_agent", "run")
        .wire("n_agent", "events", "n_chat", "event")
        .wire("n_agent", "events", "n_hooks", "event")
}

fn silk_options(graph: &Path, policy: &str) -> CompileOptions {
    CompileOptions {
        features: vec!["silk".into()],
        policy: Some(policy.into()),
        ..options(graph, CompileTarget::Exe)
    }
}

#[test]
fn a_prompt_agent_chat_graph_compiles_with_silk() {
    let tmp = TempDir::new("silk-graph");
    let path = tmp.write("prompt_agent_chat.weave", &silk_graph().text());
    let plan = analyze(&silk_options(&path, "deny-all")).expect("the fixture compiles with Silk");

    assert!(plan.suites.contains(&Suite::Silk), "{:?}", plan.suites);
    assert_eq!(plan.silk_policy, Some(DecisionPolicy::DenyAll));
    assert!(plan.is_buildable(), "{:?}", plan.diagnostics);
    let license =
        plan.diagnostics.iter().find(|d| d.code == "WC_LICENSE").expect("the AGPL notice is emitted");
    assert_eq!(license.severity, DiagSeverity::Info);
    assert!(license.message.contains("AGPL-3.0-only"), "{}", license.message);

    // Every node of the fixture survives: nothing is dead code.
    let uids: Vec<&str> = plan.graph.nodes.iter().map(|n| n.uid.as_str()).collect();
    assert_eq!(uids, ["n_endpoint", "n_model", "n_agent", "n_prompt", "n_chat", "n_hooks"]);
    for node in &plan.graph.nodes {
        assert_eq!(node.class, KernelClass::Silk, "{}", node.uid);
        assert_eq!(node.suite, Some(Suite::Silk), "{}", node.uid);
    }

    // The boundary is inferred: the endpoint's and model's parameters are
    // inputs, the agent's response and a monitor's counts are outputs.
    let inputs: Vec<&str> = plan.graph.inputs.iter().map(|p| p.name.as_str()).collect();
    for wanted in ["provider", "base_url", "credential", "model"] {
        assert!(inputs.contains(&wanted), "{wanted} in {inputs:?}");
    }
    let outputs: Vec<&str> = plan.graph.outputs.iter().map(|p| p.name.as_str()).collect();
    assert!(outputs.contains(&"response"), "{outputs:?}");
    assert!(outputs.contains(&"counts"), "{outputs:?}");

    // The schedule runs the config nodes before the agent that reads them.
    let level = |uid: &str| plan.schedule.level_of(uid).unwrap_or_else(|| panic!("{uid} scheduled"));
    assert!(level("n_endpoint") < level("n_model"), "{:?}", plan.schedule.levels);
    assert!(level("n_model") < level("n_agent"), "{:?}", plan.schedule.levels);
}

#[test]
fn the_real_prompt_agent_chat_fixture_compiles_with_silk() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../weave-silk/tests/fixtures/v7/prompt_agent_chat.weave");
    assert!(fixture.is_file(), "{}: the in-repo v7 fixture", fixture.display());
    let opts = silk_options(&fixture, "deny-all");
    let plan = analyze(&opts).expect("the real fixture compiles with Silk");
    assert!(plan.suites.contains(&Suite::Silk));
    assert!(plan.diagnostics.iter().any(|d| d.code == "WC_LICENSE"));
    let classes: Vec<&str> = plan.graph.nodes.iter().map(|n| n.class_name.as_str()).collect();
    for wanted in
        ["silk.endpoint", "silk.model", "silk.agent", "silk.prompt", "silk.chat_display", "silk.hook_monitor"]
    {
        assert!(classes.contains(&wanted), "{wanted} survives: {classes:?}");
    }
}

#[test]
fn silk_policy_modes_parse_and_the_others_are_refused() {
    let tmp = TempDir::new("silk-policy");
    let path = tmp.write("prompt_agent_chat.weave", &silk_graph().text());

    let grants = analyze(&silk_options(&path, "grants-file:grants.json")).expect("a grants file");
    assert_eq!(grants.silk_policy, Some(DecisionPolicy::GrantsFile(PathBuf::from("grants.json"))));

    let stdio = analyze(&silk_options(&path, "stdio")).expect("stdio is a policy");
    assert_eq!(stdio.silk_policy, Some(DecisionPolicy::Stdio));

    let diags = refusal(&silk_options(&path, "foo"));
    assert_eq!(codes(&diags), ["WC001"], "{diags:#?}");
    assert!(diags[0].message.contains("deny-all"), "{}", diags[0].message);

    let diags = refusal(&silk_options(&path, "grants-file:  "));
    assert_eq!(codes(&diags), ["WC001"], "a grants file needs a path: {diags:#?}");

    // The plan serializes its policy the way `--policy` spells it.
    assert_eq!(DecisionPolicy::DenyAll.as_str(), "deny-all");
    assert_eq!(DecisionPolicy::GrantsFile(PathBuf::from("g.json")).as_str(), "grants-file:g.json");
    assert_eq!(DecisionPolicy::parse("STDIO"), Ok(DecisionPolicy::Stdio));
}

#[test]
fn v6_silk_classes_stay_refused_with_silk_features() {
    let tmp = TempDir::new("silk-v6");
    let graph = Graph::new()
        .node(Node::new("n_agent", "SilkAgentNode"))
        .node(Node::new("n_gguf", "GGUFLNode"))
        .node(Node::new("n_prompt", "silk.prompt").ports(&[], &[("prompt", "string")]));
    let path = tmp.write("v6.weave", &graph.text());
    let diags = refusal(&silk_options(&path, "deny-all"));
    assert_eq!(codes(&diags), ["WC006", "WC006"], "V6 Silk stays refused: {diags:#?}");
    assert_eq!(diags[0].node_uid.as_deref(), Some("n_agent"));
    assert!(diags[0].message.contains("silk.agent"), "{}", diags[0].message);
    assert!(diags[1].message.contains("silk.gguf_loader"), "{}", diags[1].message);
}

#[test]
fn an_m7_1_project_links_weave_silk_and_tokio() {
    let tmp = TempDir::new("silk-manifest");
    let path = tmp.write("prompt_agent_chat.weave", &silk_graph().text());
    let opts = silk_options(&path, "deny-all");
    let plan = analyze(&opts).expect("the fixture compiles");
    let out = tmp.path().join("silk-proj");
    let emitted =
        weave_dev::compile::codegen::emit_project(&plan, &out, &opts).expect("the project is emitted");
    assert!(emitted.files.iter().any(|f| f.ends_with("src/main.rs")));

    let manifest = fs::read_to_string(out.join("Cargo.toml")).expect("the manifest");
    assert!(manifest.contains("weave-silk = { path = "), "{manifest}");
    let silk_line = manifest
        .lines()
        .find(|line| line.starts_with("weave-silk"))
        .unwrap_or_else(|| panic!("a `weave-silk` dependency:\n{manifest}"));
    assert!(!silk_line.contains("features"), "headless: no feature set is asked for:\n{silk_line}");
    assert!(manifest.contains("tokio = { version = \"1.53\""), "{manifest}");
    for absent in ["gpui", "lace", "silk-gpui", "weave-gpui-ext"] {
        assert!(!manifest.contains(absent), "`{absent}` is not a dependency:\n{manifest}");
    }

    let spec: J =
        serde_json::from_str(&fs::read_to_string(out.join("src/graph_spec.json")).expect("the spec"))
            .expect("the spec is JSON");
    assert_eq!(spec["silk_policy"], json!("deny-all"));
    assert_eq!(spec["nodes"].as_array().map(|n| n.len()), Some(6));

    let main = fs::read_to_string(out.join("src/main.rs")).expect("the entry point");
    for wanted in ["--prompt", "--policy", "--stream", "AGPL-3.0-only", "excluded_tools"] {
        assert!(main.contains(wanted), "{wanted} in the Silk CLI:\n{main}");
    }

    // A pure-compute compile is untouched: no `weave-silk`, no `tokio`.
    let plain_path = tmp.write("sum.weave", &sum_graph().text());
    let plain_opts = options(&plain_path, CompileTarget::Exe);
    let plain = analyze(&plain_opts).expect("a pure-compute graph compiles");
    let plain_out = tmp.path().join("plain-proj");
    weave_dev::compile::codegen::emit_project(&plain, &plain_out, &plain_opts).expect("the project");
    let manifest = fs::read_to_string(plain_out.join("Cargo.toml")).expect("the manifest");
    for absent in ["weave-silk", "tokio", "silk"] {
        assert!(!manifest.contains(absent), "`{absent}` is not in a pure-compute build:\n{manifest}");
    }
}

// --- M7.2: `--target app` ----------------------------------------------------

/// A graph holding every class a headless target refuses or prunes: a file
/// reader, a display a person watches, an `Action` saver and a timer.
fn interactive_graph() -> Graph {
    Graph::new()
        .node(Node::new("n_in", "FloatInputNode").titled("Value").param("internal_value", json!(2.0)))
        .node(Node::new("n_folder", "FolderListNode").titled("Folder"))
        .node(Node::new("n_show", "GenericDisplayNode").titled("Shown"))
        .node(Node::new("n_save", "TextFileSaveNode").titled("Saved"))
        .node(Node::new("n_timer", "CountdownTimerNode").titled("Timer"))
        .wire("n_in", "value", "n_show", "data")
        .mirror("n_in")
        .mirror("n_show")
}

#[test]
fn an_app_takes_every_class_a_headless_target_refuses_or_prunes() {
    let tmp = TempDir::new("app-matrix");
    let path = tmp.write("interactive.weave", &interactive_graph().text());
    let plan = analyze(&options(&path, CompileTarget::App)).expect("an app takes the interactive classes");

    // §3 row 4: no `WC003` on `app` -- the window is where a person clicks.
    assert!(
        !plan.diagnostics.iter().any(|d| d.code == "WC003"),
        "no interactive refusal: {:#?}",
        plan.diagnostics
    );
    // Row 3: a display is what a person watches, so it is never pruned.
    assert!(!plan.diagnostics.iter().any(|d| d.code == "WC_PRUNED"), "{:#?}", plan.diagnostics);
    let uids: Vec<&str> = plan.graph.nodes.iter().map(|n| n.uid.as_str()).collect();
    assert_eq!(uids, ["n_in", "n_folder", "n_show", "n_save", "n_timer"], "the whole graph travels");

    let class = |uid: &str| plan.graph.nodes.iter().find(|n| n.uid == uid).map(|n| n.class);
    assert_eq!(class("n_folder"), Some(KernelClass::FilesystemIo));
    assert_eq!(class("n_show"), Some(KernelClass::DisplaySink));
    assert_eq!(class("n_save"), Some(KernelClass::InteractiveAction));
    assert_eq!(class("n_timer"), Some(KernelClass::InteractiveTimer));
    // Nothing fires on the person's behalf: the mirrored button is the trigger.
    assert!(plan.graph.nodes.iter().all(|n| n.action_to_fire.is_none()));
    assert!(plan.needs_fs, "the saver writes a file");
    assert_eq!(plan.target, CompileTarget::App);
}

#[test]
fn an_app_without_mirrors_is_refused_with_the_empty_mirror_rule() {
    let tmp = TempDir::new("app-empty-mirror");
    let path = tmp.write("sum.weave", &sum_graph().text());
    let opts = options(&path, CompileTarget::App);
    // The declaration table is built once per process: the refusal itself is
    // what has to be quick, not a cold start in another test's wake.
    let _ = analyze(&opts);
    let started = Instant::now();
    let diags = refusal(&opts);
    let elapsed = started.elapsed();

    assert_eq!(codes(&diags), ["WC005"], "{diags:#?}");
    assert_eq!(diags[0].severity, DiagSeverity::Error);
    assert!(diags[0].message.contains("no mirrored controls or displays"), "{}", diags[0].message);
    let fix = diags[0].fix.as_deref().unwrap_or_default();
    assert!(fix.contains("mirror at least one"), "an actionable hint: {fix}");
    assert!(fix.contains("--auto-surface"), "an actionable hint: {fix}");
    // §6: a refusal is a parse, not a build.
    assert!(elapsed.as_millis() < 100, "the refusal costs no build: {elapsed:?}");
    assert_eq!(AnalyzeError::Unsupported { diagnostics: diags }.exit_code(), EX_UNSUPPORTED);

    // An empty graph has nothing to surface, `--auto-surface` or not.
    let empty = tmp.write("empty.weave", &Graph::new().text());
    let diags = refusal(&CompileOptions { auto_surface: true, ..options(&empty, CompileTarget::App) });
    assert_eq!(codes(&diags), ["WC005"], "{diags:#?}");
    assert!(diags[0].message.contains("holds no nodes"), "{}", diags[0].message);
}

#[test]
fn auto_surface_synthesizes_a_deterministic_two_pane_form() {
    let tmp = TempDir::new("app-auto-surface");
    let path = tmp.write("sum.weave", &sum_graph().text());
    let opts = CompileOptions { auto_surface: true, ..options(&path, CompileTarget::App) };
    let plan = analyze(&opts).expect("the synthesized surfaces compile");

    let form: Vec<(&str, &str, i32)> = plan
        .graph
        .app_surfaces
        .iter()
        .map(|s| (s.uid.as_str(), s.section.as_deref().unwrap_or(""), s.order))
        .collect();
    // The two top-level inputs are the `inputs` pane; the display the graph
    // ends on is the `outputs` pane, a thousand places later.
    assert_eq!(form, [("n_a", "inputs", 0), ("n_b", "inputs", 1), ("n_show", "outputs", 1000)], "{form:?}");
    // The same graph twice: the same form, in the same order.
    let again = analyze(&opts).expect("the same graph again");
    assert_eq!(plan.graph.app_surfaces, again.graph.app_surfaces, "deterministic");

    // A compute node nothing consumes is a surface of its own.
    let open = Graph::new()
        .node(Node::new("n_in", "FloatInputNode").titled("Value").param("internal_value", json!(2.0)))
        .node(Node::new("n_sum", "PythonArithmeticNode").titled("Result"))
        .wire("n_in", "value", "n_sum", "A");
    let open_path = tmp.write("open.weave", &open.text());
    let plan = analyze(&CompileOptions { auto_surface: true, ..options(&open_path, CompileTarget::App) })
        .expect("a graph with no display still opens a window");
    let form: Vec<(&str, &str, i32)> = plan
        .graph
        .app_surfaces
        .iter()
        .map(|s| (s.uid.as_str(), s.section.as_deref().unwrap_or(""), s.order))
        .collect();
    assert_eq!(form, [("n_in", "inputs", 0), ("n_sum", "outputs", 1000)], "{form:?}");
}

#[test]
fn an_app_surface_keeps_the_section_and_order_a_mirror_asked_for() {
    let tmp = TempDir::new("app-surface-hints");
    let graph =
        sum_graph().surface("n_sum", "results", 7).surface("n_a", "controls", 2).hidden_mirror("n_show");
    let path = tmp.write("ordered.weave", &graph.text());
    let plan = analyze(&options(&path, CompileTarget::App)).expect("the layout compiles");

    let form: Vec<(&str, &str, Option<&str>, i32)> = plan
        .graph
        .app_surfaces
        .iter()
        .map(|s| (s.uid.as_str(), s.title.as_str(), s.section.as_deref(), s.order))
        .collect();
    assert_eq!(
        form,
        [("n_sum", "n_sum surface", Some("results"), 7), ("n_a", "n_a surface", Some("controls"), 2)],
        "the mirror's own title, section and order, in file order"
    );
    assert!(
        !plan.graph.app_surfaces.iter().any(|s| s.uid == "n_show"),
        "a closed dock shows nothing: {:?}",
        plan.graph.app_surfaces
    );

    // A mirror without hints keeps its own title and its place in the list.
    let plain = tmp.write("plain.weave", &sum_graph().mirror("n_sum").text());
    let plan = analyze(&options(&plain, CompileTarget::App)).expect("a plain mirror compiles");
    assert_eq!(plan.graph.app_surfaces.len(), 1);
    let surface = &plan.graph.app_surfaces[0];
    assert_eq!(surface.uid, "n_sum");
    assert_eq!(surface.title, "n_sum", "the title the fixture's mirror saved");
    assert_eq!(surface.section, None);
    assert_eq!(surface.order, 0, "its index in the static list");

    // A mirror whose node the file no longer holds shows nothing, and the
    // mirrors the graph does hold are still what it renders.
    let dangling = tmp.write("dangling.weave", &sum_graph().mirror("n_gone").mirror("n_sum").text());
    let plan = analyze(&options(&dangling, CompileTarget::App)).expect("an unknown uid is ignored");
    let uids: Vec<&str> = plan.graph.app_surfaces.iter().map(|s| s.uid.as_str()).collect();
    assert_eq!(uids, ["n_sum"], "the unknown uid is dropped");
}

#[test]
fn an_app_links_silk_only_with_the_feature_and_never_takes_a_policy() {
    let tmp = TempDir::new("app-silk");
    let path = tmp.write("prompt_agent_chat.weave", &silk_graph().mirror("n_chat").text());

    // Without the feature the Silk nodes are refused, with the app's own fix.
    let diags = refusal(&options(&path, CompileTarget::App));
    assert!(diags.iter().all(|d| d.code == "WC001"), "{diags:#?}");
    let fix = diags[0].fix.as_deref().unwrap_or_default();
    assert!(fix.contains("--target app --features silk"), "{fix}");

    // With it, the graph compiles and says what the licence is (§8.1).
    let with = CompileOptions { features: vec!["silk".into()], ..options(&path, CompileTarget::App) };
    let plan = analyze(&with).expect("a Silk graph compiles into an app");
    assert!(plan.suites.contains(&Suite::Silk), "{:?}", plan.suites);
    let license =
        plan.diagnostics.iter().find(|d| d.code == "WC_LICENSE").expect("the AGPL notice is emitted");
    assert_eq!(license.severity, DiagSeverity::Info);
    assert!(license.message.contains("AGPL-3.0-only"), "{}", license.message);
    assert!(plan.graph.app_surfaces.iter().any(|s| s.uid == "n_chat"), "{:?}", plan.graph.app_surfaces);
    assert!(plan.silk_policy.is_none(), "a window bakes in no decision policy");

    // `--policy` is the headless build's: a window answers its own decisions.
    for policy in ["deny-all", "stdio"] {
        let opts = CompileOptions {
            features: vec!["silk".into()],
            policy: Some(policy.into()),
            ..options(&path, CompileTarget::App)
        };
        let diags = refusal(&opts);
        assert_eq!(codes(&diags), ["WC001"], "{policy}: {diags:#?}");
        assert!(diags[0].message.contains("--policy"), "{}", diags[0].message);
        assert!(diags[0].message.contains("--target exe"), "{}", diags[0].message);
    }

    // V6 Silk stays refused, feature or not.
    let v6 = Graph::new()
        .node(Node::new("n_agent", "SilkAgentNode"))
        .node(Node::new("n_prompt", "silk.prompt").ports(&[], &[("prompt", "string")]))
        .mirror("n_prompt");
    let v6_path = tmp.write("v6.weave", &v6.text());
    let opts = CompileOptions { features: vec!["silk".into()], ..options(&v6_path, CompileTarget::App) };
    let diags = refusal(&opts);
    assert_eq!(codes(&diags), ["WC006"], "{diags:#?}");
}

#[test]
fn an_app_project_renders_the_surfaces_it_was_compiled_with() {
    let tmp = TempDir::new("app-project");
    let graph = sum_graph().surface("n_a", "controls", 0).surface("n_show", "outputs", 1000);
    let path = tmp.write("sum.weave", &graph.text());
    let opts = CompileOptions {
        emit_project: Some(tmp.path().join("project")),
        ..options(&path, CompileTarget::App)
    };
    let plan = analyze(&opts).expect("the app compiles");
    let out = tmp.path().join("project");
    let emitted =
        weave_dev::compile::codegen::emit_project(&plan, &out, &opts).expect("the project is emitted");

    // The spec carries the mirror contract the window renders.
    let spec: J =
        serde_json::from_str(&fs::read_to_string(out.join("src/graph_spec.json")).expect("the spec"))
            .expect("the spec is JSON");
    assert_eq!(spec["target"], json!("app"));
    assert_eq!(spec["silk"], json!(false));
    let surfaces: Vec<&str> = spec["surfaces"]
        .as_array()
        .expect("the surfaces")
        .iter()
        .map(|s| s["uid"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(surfaces, ["n_a", "n_show"]);
    assert_eq!(spec["surfaces"][0]["section"], json!("controls"));
    assert_eq!(spec["surfaces"][1]["order"], json!(1000));

    // The document the window loads is one `session.load` takes as it is.
    let document: J =
        serde_json::from_str(&fs::read_to_string(out.join("src/graph_document.json")).expect("the document"))
            .expect("the document is JSON");
    assert_eq!(document["format"], json!("weave-document-1"));
    assert_eq!(document["nodes"].as_array().map(|n| n.len()), Some(4), "{document}");
    assert_eq!(document["connections"].as_array().map(|n| n.len()), Some(3));

    let manifest = fs::read_to_string(out.join("Cargo.toml")).expect("the manifest");
    assert!(manifest.contains("[[bin]]"), "{manifest}");
    assert!(manifest.contains("weave-gpui = { path = "), "{manifest}");
    assert!(!manifest.contains("weave-silk"), "a pure-compute window links no Silk: {manifest}");
    let entry = fs::read_to_string(out.join("src/main.rs")).expect("the entry point");
    for wanted in ["--theme", "--describe", "run_app", "engine_run::app_config"] {
        assert!(entry.contains(wanted), "`{wanted}` in the app's main:\n{entry}");
    }
    let runtime = fs::read_to_string(out.join("src/engine_run.rs")).expect("the runtime");
    for wanted in ["build_app_session", ".load(GRAPH_DOCUMENT)", "AppShellConfig", "GRAPH_DOCUMENT"] {
        assert!(runtime.contains(wanted), "`{wanted}` in the runtime:\n{runtime}");
    }
    assert!(emitted.files.iter().any(|f| f.ends_with("src/graph_document.json")));
}
