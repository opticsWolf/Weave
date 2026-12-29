// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The compiler frontend's own tables and helpers: plugin-set kinds, the
//! class table the suites build, the plugin-manifest reader and the port
//! naming the boundary uses. The stages themselves are exercised through
//! `analyze` in `tests/compile.rs`.

use serde_json::json;

use super::*;

/// A node of class *class*, as a file saved it.
fn raw_node(class: &str) -> LoadedNode {
    LoadedNode {
        uid: "n_1".into(),
        class_name: class.into(),
        title: "Node".into(),
        state: "NORMAL".into(),
        params: IndexMap::new(),
        kernel_state: Json::Null,
        facts: Json::Null,
        inputs: Vec::new(),
        outputs: Vec::new(),
    }
}

fn options_for(target: CompileTarget) -> CompileOptions {
    CompileOptions { graph_path: PathBuf::from("graph.weave"), target, ..CompileOptions::default() }
}

#[test]
fn an_old_v6_class_name_is_an_unknown_kind() {
    // No V6 table, no hint: a V6 class name is a kind nobody declares, on
    // every target, the window's included.
    for target in [CompileTarget::Exe, CompileTarget::App] {
        let mut plugins = PluginRoots::new(&[]);
        let mut diags = Vec::new();
        let verdict =
            classify_node(&raw_node("SilkAgentNode"), None, &options_for(target), &mut plugins, &mut diags);
        assert_eq!(verdict.class, KernelClass::ExternalDynamic);
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].code, WC_EXTERNAL);
        assert!(diags[0].message.contains("unknown node class"), "{:?}", diags[0]);
        assert!(!diags[0].message.contains("silk."), "no replacement is named: {:?}", diags[0]);
    }
}

#[test]
fn the_class_table_covers_the_plans_suites() {
    let classes = classes();
    let suite = |class: &str| classes.get(class).map(|info| info.suite);
    // Core (§ Stage 2, suite ownership).
    for class in ["Constant", "BusyWork", "SlowTask", "ScalarMath", "ScalarFunction"] {
        assert_eq!(suite(class), Some(Suite::Core), "{class}");
    }
    assert_eq!(classes.get("Constant").map(|i| i.kind), Some("weave.core.constant"));
    assert_eq!(classes.get("ScalarMath").map(|i| i.kind), Some("weave.math.arithmetic"));
    // Veil answers to its class and to its kind.
    assert_eq!(suite("VeilSolve"), Some(Suite::Veil));
    assert_eq!(suite("veil.solve"), Some(Suite::Veil));
    // One class from each other suite.
    assert_eq!(suite("FloatInput"), Some(Suite::Stdlib));
    assert_eq!(suite("ArrayMath"), Some(Suite::Array));
    assert_eq!(suite("ExcelReader"), Some(Suite::Table));
    assert_eq!(suite("DocumentSearch"), Some(Suite::Search));
    // No plugin set's kind is in the table: those resolve from `--plugin-root`.
    assert!(!classes.keys().any(|class| class.starts_with("silk.")));
    assert!(classes.get("SilkAgentNode").is_none());
}

#[test]
fn every_dynamic_class_has_a_shape_builder() {
    for info in classes().values() {
        if !info.dynamic {
            continue;
        }
        let known = match info.suite {
            Suite::Stdlib => STDLIB_SHAPE_KINDS,
            Suite::Array => ARRAY_SHAPE_KINDS,
            Suite::Table => TABLE_SHAPE_KINDS,
            other => panic!("{} is dynamic in {other:?}, which has no shape builder", info.kind),
        };
        assert!(known.contains(&info.kind), "{} is missing from its shape list", info.kind);
    }
    // ... and the lists hold nothing stale.
    for (suite, known) in [
        (Suite::Stdlib, STDLIB_SHAPE_KINDS),
        (Suite::Array, ARRAY_SHAPE_KINDS),
        (Suite::Table, TABLE_SHAPE_KINDS),
    ] {
        for kind in known {
            let info =
                classes().get(*kind).unwrap_or_else(|| panic!("{kind} is listed but no suite declares it"));
            assert_eq!(info.suite, suite, "{kind}");
            assert!(info.dynamic, "{kind} is listed but is not a dynamic class");
        }
    }
}

#[test]
fn a_dynamic_nodes_ports_follow_its_facts() {
    let classes = classes();
    // Three float outputs, not the two a fresh node starts with.
    let multi = classes.get("MultiFloat").expect("a stdlib class");
    let (_, outputs) = dynamic_ports(multi, &json!({"count": 3})).expect("a multi's shape");
    assert_eq!(outputs.len(), 3);
    assert_eq!(outputs[0].0, "float_0");
    assert_eq!(canonical_datatype(&outputs[0].1), "float");
    assert_eq!(outputs[2].0, "float_2");

    // The adapter's output takes the type its facts recorded.
    let adapter = classes.get("DetectType").expect("a stdlib class");
    let (_, outputs) = dynamic_ports(adapter, &json!({"type": "string"})).expect("an adapter's shape");
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].0, "data_out");
    assert_eq!(canonical_datatype(&outputs[0].1), "string");

    // A class with no shape builder answers none rather than guessing.
    let constant = classes.get("Constant").expect("a core class");
    assert!(dynamic_ports(constant, &json!({})).is_none());
}

#[test]
fn the_class_table_carries_what_a_class_declares() {
    let saver = classes().get("TextFileWriter").expect("a stdlib class");
    assert_eq!(saver.action_control().as_deref(), Some("btn_save"));
    assert_eq!(saver.kind, "TextFileWriter");
    assert!(saver.inputs.iter().any(|(name, _)| name == "text"));
    assert!(saver.params.iter().any(|p| p.name == "filepath" && p.persisted));

    let timer = classes().get("CountdownTimer").expect("a stdlib class");
    assert_eq!(timer.action_control().as_deref(), Some("btn_start_pause"), "the first `Action` control");
}

#[test]
fn port_names_are_sanitized_and_deduplicated() {
    let mut taken = Vec::new();
    assert_eq!(unique_name(&mut taken, "Value", "A"), "value");
    assert_eq!(unique_name(&mut taken, "value", "B"), "b_value", "a duplicate is qualified");
    assert_eq!(unique_name(&mut taken, "value", "B"), "b_value_2", "and numbered past that");
    assert_eq!(sanitize_ident("  Value (A+B) "), "value_a_b");
    assert_eq!(sanitize_ident(""), "port");
    assert_eq!(sanitize_ident("4th"), "n_4th");
    assert_eq!(sanitize_ident("veil.solve"), "veil_solve");
}

#[test]
fn datatypes_are_canonical() {
    assert_eq!(canonical_datatype("Float"), "float");
    assert_eq!(canonical_datatype("str"), "string");
    assert_eq!(canonical_datatype("String"), "string");
    assert_eq!(canonical_datatype("boolean"), "bool");
    assert_eq!(canonical_datatype("table"), "dataframe");
    assert_eq!(canonical_datatype("ndarray"), "ndarray");
    assert_eq!(canonical_datatype(""), "any");
    assert_eq!(canonical_datatype("filepath"), "filepath");
}

// --- the manifest reader -----------------------------------------------------

/// A set manifest as this binary writes one: its `weave` range comes from
/// `weave_version_range`, so the fixture cannot name another Weave (N13).
fn manifest_text() -> String {
    format!(
        r#"format = "weave-plugin 1.1"

[plugin]
publisher = "acme"   # a comment
id = "acme"
version = "0.1.0"
weave = "{}"

[capabilities]
fs = ["$PROJECT"]

[[component]]
id = "acme.kernels"
provider = "native"
crate = "acme-kernels"
contract = "weave-node 2.0"
nodes = ["AcmeGainNode", "AcmeOffsetNode"]

[[component]]
id = "acme.ui"
provider = "python"
module = "acme"
contract = "weave-node 2.0"

[build.static]
path = "kernels"
crate = "acme-kernels"
"#,
        crate::weave_version_range()
    )
}

/// A set served by a host process (the shape of the `silk` service set).
fn hosted_set_text(id: &str, nodes: &[&str], requires: &[&str]) -> String {
    let list = |items: &[&str]| items.iter().map(|s| format!("{s:?}")).collect::<Vec<_>>().join(", ");
    format!(
        r#"format = "weave-plugin 1.1"

[plugin]
publisher = "opticswolf"
id = "{id}"
version = "0.7.0"
weave = "{}"
requires = [{}]

[[component]]
id = "{id}.service"
provider = "process"
path = "bin/{id}-weave-plugin"
contract = "weave-node 2.0"
nodes = [{}]
"#,
        crate::weave_version_range(),
        list(requires),
        list(nodes),
    )
}

/// A scratch root of set folders, removed when it drops.
struct SetRoot(PathBuf);

impl SetRoot {
    fn new(name: &str, sets: &[(&str, String)]) -> SetRoot {
        let root = std::env::temp_dir().join(format!("weave-dev-sets-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (folder, text) in sets {
            fs::create_dir_all(root.join(folder)).unwrap();
            fs::write(root.join(folder).join(weave_plugin::FILE_NAME), text).unwrap();
        }
        SetRoot(root)
    }
}

impl Drop for SetRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_hosted_plugin_kind_is_carried_by_an_app_and_refused_elsewhere() {
    let root = SetRoot::new(
        "hosted",
        &[("silk", hosted_set_text("silk", &["silk.agent", "brocart.knowledge_graph"], &[]))],
    );
    let roots = [root.0.clone()];

    // `--target app`: the set travels with the window.
    let mut plugins = PluginRoots::new(&roots);
    let mut diags = Vec::new();
    let verdict = classify_node(
        &raw_node("brocart.knowledge_graph"),
        None,
        &options_for(CompileTarget::App),
        &mut plugins,
        &mut diags,
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(verdict.class, KernelClass::PluginSet);
    let set = verdict.plugin_set.expect("the set is carried");
    assert_eq!(set.id, "opticswolf/silk");
    assert_eq!(set.root, root.0.join("silk"));
    assert_eq!(set.kinds, ["brocart.knowledge_graph"]);
    assert_eq!(set.folder(), "opticswolf__silk");

    // Every headless target refuses it, naming the set and the way out.
    for target in [CompileTarget::Exe, CompileTarget::Lib, CompileTarget::Node, CompileTarget::Wasm] {
        let mut diags = Vec::new();
        let verdict =
            classify_node(&raw_node("silk.agent"), None, &options_for(target), &mut plugins, &mut diags);
        assert_eq!(verdict.class, KernelClass::ExternalDynamic, "{target:?}");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].code, WC_EXTERNAL);
        assert!(diags[0].message.contains("opticswolf/silk"), "{:?}", diags[0]);
        assert!(diags[0].fix.as_deref().is_some_and(|fix| fix.contains("--target app")), "{:?}", diags[0]);
    }

    // Without the root the kind is simply unknown: nothing is compiled in.
    let mut none = PluginRoots::new(&[]);
    let mut diags = Vec::new();
    classify_node(&raw_node("silk.agent"), None, &options_for(CompileTarget::App), &mut none, &mut diags);
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert!(diags[0].message.contains("unknown node class"), "{:?}", diags[0]);
}

/// A surviving node of a carried set.
fn hosted_node(uid: &str, class: &str) -> GraphNode {
    GraphNode {
        uid: uid.into(),
        class_name: class.into(),
        canonical_kind: class.into(),
        title: class.into(),
        params: IndexMap::new(),
        kernel_state: Json::Null,
        facts: Json::Null,
        inputs: Vec::new(),
        outputs: Vec::new(),
        state: "NORMAL".into(),
        class: KernelClass::PluginSet,
        suite: None,
        action_to_fire: None,
    }
}

#[test]
fn a_carried_set_brings_what_it_requires() {
    let root = SetRoot::new(
        "requires",
        &[
            ("silk", hosted_set_text("silk", &["silk.agent", "silk.prompt"], &["opticswolf/craie >=0.1"])),
            ("craie", hosted_set_text("craie", &["craie.search"], &[])),
            ("unused", hosted_set_text("unused", &["unused.node"], &[])),
        ],
    );
    let roots = [root.0.clone()];
    let mut plugins = PluginRoots::new(&roots);
    let mut set_of: HashMap<String, PluginSetSpec> = HashMap::new();
    let mut diags = Vec::new();
    let nodes = [hosted_node("n_agent", "silk.agent"), hosted_node("n_prompt", "silk.prompt")];
    for node in &nodes {
        let verdict = classify_node(
            &raw_node(&node.class_name),
            None,
            &options_for(CompileTarget::App),
            &mut plugins,
            &mut diags,
        );
        set_of.insert(node.uid.clone(), verdict.plugin_set.unwrap());
    }
    let sets = plugin_sets(&nodes, &set_of, &plugins, &mut diags);
    assert!(diags.is_empty(), "{diags:?}");
    let ids: Vec<&str> = sets.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["opticswolf/silk", "opticswolf/craie"], "one entry per set, requirements after");
    assert_eq!(sets[0].kinds, ["silk.agent", "silk.prompt"]);
    assert!(sets[1].kinds.is_empty(), "carried for its dependant, not for a node");

    // A requirement no root holds is refused before any build.
    let lonely = SetRoot::new(
        "missing",
        &[("silk", hosted_set_text("silk", &["silk.agent"], &["opticswolf/craie >=0.1"]))],
    );
    let roots = [lonely.0.clone()];
    let mut plugins = PluginRoots::new(&roots);
    let mut diags = Vec::new();
    let verdict = classify_node(
        &raw_node("silk.agent"),
        None,
        &options_for(CompileTarget::App),
        &mut plugins,
        &mut diags,
    );
    let set_of = HashMap::from([("n_agent".to_string(), verdict.plugin_set.unwrap())]);
    plugin_sets(&nodes[..1], &set_of, &plugins, &mut diags);
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(diags[0].code, WC_EXTERNAL);
    assert!(diags[0].message.contains("opticswolf/craie"), "{:?}", diags[0]);

    // An incompatible semver version is refused before any build.
    let old_craie = SetRoot::new(
        "old-craie",
        &[
            ("silk", hosted_set_text("silk", &["silk.agent"], &["opticswolf/craie >=2.0"])),
            ("craie", hosted_set_text("craie", &["craie.search"], &[])),
        ],
    );
    let roots = [old_craie.0.clone()];
    let mut plugins = PluginRoots::new(&roots);
    let mut diags = Vec::new();
    let verdict = classify_node(
        &raw_node("silk.agent"),
        None,
        &options_for(CompileTarget::App),
        &mut plugins,
        &mut diags,
    );
    let set_of = HashMap::from([("n_agent".to_string(), verdict.plugin_set.unwrap())]);
    plugin_sets(&nodes[..1], &set_of, &plugins, &mut diags);
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(diags[0].code, WC_EXTERNAL);
    assert!(diags[0].message.contains("version"), "{:?}", diags[0]);
}

#[test]
fn the_manifest_reader_reads_what_a_compile_asks() {
    let tmp = std::env::temp_dir().join(format!("weave-dev-manifest-{}", std::process::id()));
    let dir = tmp.join("acme");
    let kernels = dir.join("kernels");
    fs::create_dir_all(&kernels).unwrap();
    fs::write(kernels.join("Cargo.toml"), "[package]\nname = \"acme-kernels\"\n").unwrap();

    let text = manifest_text();
    let manifest = parse_manifest(&dir, &text).expect("valid manifest parses");
    assert_eq!(manifest.set_id, "acme");
    assert_eq!(manifest.components.len(), 2);
    assert_eq!(manifest.components[0].provider, weave_plugin::ProviderKind::Native);
    assert_eq!(manifest.components[0].nodes, ["AcmeGainNode", "AcmeOffsetNode"]);
    assert_eq!(manifest.components[0].crate_name.as_deref(), Some("acme-kernels"));
    assert_eq!(manifest.components[1].provider, weave_plugin::ProviderKind::Python);
    assert_eq!(manifest.static_crate.as_deref(), Some(kernels.as_path()));
    assert_eq!(manifest.static_crate_name.as_deref(), Some("acme-kernels"));

    // Inline `[build] static = { path = ... }` works through `weave_plugin::parse`.
    let inline = text.replace(
        "[build.static]\npath = \"kernels\"\ncrate = \"acme-kernels\"",
        "[build]\nstatic = { path = \"kernels\" }",
    );
    let parsed = parse_manifest(&dir, &inline).expect("inline table parses");
    assert_eq!(parsed.static_crate.as_deref(), Some(kernels.as_path()));
    assert_eq!(parsed.static_crate_name, None);

    // A path that names the manifest itself resolves to its folder.
    let direct = text.replace("path = \"kernels\"", "path = \"kernels/Cargo.toml\"");
    assert_eq!(parse_manifest(&dir, &direct).unwrap().static_crate.as_deref(), Some(kernels.as_path()));

    // A path with no `Cargo.toml` behind it is no crate: nothing to link.
    let missing = text.replace("path = \"kernels\"", "path = \"elsewhere\"");
    assert!(parse_manifest(&dir, &missing).unwrap().static_crate.is_none());

    // A broken manifest returns Err with its lint diagnostics rather than being silently dropped.
    let err = parse_manifest(Path::new("sets/acme"), "[component]\nprovider = \"native\"\n")
        .err()
        .expect("broken manifest must return Err");
    assert!(!err.is_empty(), "broken manifest must surface error diagnostics");

    let _ = fs::remove_dir_all(&tmp);
}
