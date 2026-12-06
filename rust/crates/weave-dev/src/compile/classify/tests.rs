// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The compiler frontend's own tables and helpers: the V6 Silk list, the
//! class table the suites build, the plugin-manifest reader and the port
//! naming the boundary uses. The stages themselves are exercised through
//! `analyze` in `tests/compile.rs`.

use serde_json::json;

use super::*;

#[test]
fn the_v6_silk_table_holds_forty_distinct_classes() {
    assert_eq!(LEGACY_V6_SILK_CLASSES.len(), 40);
    let mut classes: Vec<&str> = LEGACY_V6_SILK_CLASSES.iter().map(|(class, _)| *class).collect();
    classes.sort_unstable();
    classes.dedup();
    assert_eq!(classes.len(), 40, "every class appears once");
    for (class, replacement) in LEGACY_V6_SILK_CLASSES {
        assert!(replacement.starts_with("silk."), "{class} -> {replacement}");
        assert!(!class.starts_with("silk."), "{class} is a V6 class name, not a kind");
    }
    // The replacements the plan names by example, and the two the same kind
    // replaces.
    let replacement = |class: &str| LEGACY_V6_SILK_CLASSES.iter().find(|(c, _)| *c == class).map(|(_, r)| *r);
    assert_eq!(replacement("SilkAgentNode"), Some("silk.agent"));
    assert_eq!(replacement("GGUFLNode"), Some("silk.gguf_loader"));
    assert_eq!(replacement("SilkOnnxEmbedderNode"), Some("silk.onnx_loader"));
}

#[test]
fn the_class_table_covers_the_plans_suites() {
    let classes = classes();
    let suite = |class: &str| classes.get(class).map(|info| info.suite);
    // Core (§ Stage 2, suite ownership).
    for class in ["Constant", "BusyWork", "SlowTask", "PythonArithmeticNode", "PythonUnaryMathNode"] {
        assert_eq!(suite(class), Some(Suite::Core), "{class}");
    }
    assert_eq!(classes.get("Constant").map(|i| i.kind), Some("weave.core.constant"));
    assert_eq!(classes.get("PythonArithmeticNode").map(|i| i.kind), Some("weave.math.arithmetic"));
    // Veil answers to its class and to its kind.
    assert_eq!(suite("VeilSolve"), Some(Suite::Veil));
    assert_eq!(suite("veil.solve"), Some(Suite::Veil));
    // One class from each other suite.
    assert_eq!(suite("FloatInputNode"), Some(Suite::Stdlib));
    assert_eq!(suite("NumpyArithmeticNode"), Some(Suite::Numpy));
    assert_eq!(suite("PolarsExcelReaderNode"), Some(Suite::Polars));
    // Nothing from Silk, GPUI or Python is in the table: those are refusals.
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
            Suite::Numpy => NUMPY_SHAPE_KINDS,
            other => panic!("{} is dynamic in {other:?}, which has no shape builder", info.kind),
        };
        assert!(known.contains(&info.kind), "{} is missing from its shape list", info.kind);
    }
    // ... and the lists hold nothing stale.
    for (suite, known) in [(Suite::Stdlib, STDLIB_SHAPE_KINDS), (Suite::Numpy, NUMPY_SHAPE_KINDS)] {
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
    let multi = classes.get("MultiFloatOutputNode").expect("a stdlib class");
    let (_, outputs) = dynamic_ports(multi, &json!({"count": 3})).expect("a multi's shape");
    assert_eq!(outputs.len(), 3);
    assert_eq!(outputs[0].0, "float_0");
    assert_eq!(canonical_datatype(&outputs[0].1), "float");
    assert_eq!(outputs[2].0, "float_2");

    // The adapter's output takes the type its facts recorded.
    let adapter = classes.get("TypeAdapterNode").expect("a stdlib class");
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
    let saver = classes().get("TextFileSaveNode").expect("a stdlib class");
    assert_eq!(saver.action_control().as_deref(), Some("btn_save"));
    assert_eq!(saver.kind, "TextFileSaveNode");
    assert!(saver.inputs.iter().any(|(name, _)| name == "text"));
    assert!(saver.params.iter().any(|p| p.name == "filepath" && p.persisted));

    let timer = classes().get("CountdownTimerNode").expect("a stdlib class");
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

const MANIFEST: &str = r#"format = "weave-plugin 1.1"

[plugin]
publisher = "acme"   # a comment
id = "acme"
version = "0.1.0"

[capabilities]
fs = ["$PROJECT"]

[[component]]
id = "acme.kernels"
provider = "native"
crate = "acme-kernels"
nodes = ["AcmeGainNode", "AcmeOffsetNode"]

[[component]]
id = "acme.ui"
provider = "python"
module = "acme"

[build.static]
path = "kernels"
crate = "acme-kernels"
"#;

#[test]
fn the_manifest_reader_reads_what_a_compile_asks() {
    let tmp = std::env::temp_dir().join(format!("weave-dev-manifest-{}", std::process::id()));
    let dir = tmp.join("acme");
    let kernels = dir.join("kernels");
    fs::create_dir_all(&kernels).unwrap();
    fs::write(kernels.join("Cargo.toml"), "[package]\nname = \"acme-kernels\"\n").unwrap();

    let manifest = parse_manifest(&dir, MANIFEST);
    assert_eq!(manifest.set_id, "acme");
    assert_eq!(manifest.components.len(), 2);
    assert_eq!(manifest.components[0].provider, "native");
    assert_eq!(manifest.components[0].nodes, ["AcmeGainNode", "AcmeOffsetNode"]);
    assert_eq!(manifest.components[0].crate_name.as_deref(), Some("acme-kernels"));
    assert_eq!(manifest.components[1].provider, "python");
    assert_eq!(manifest.static_crate.as_deref(), Some(kernels.as_path()));
    assert_eq!(manifest.static_crate_name.as_deref(), Some("acme-kernels"));

    // A path that names the manifest itself resolves to its folder.
    let direct = MANIFEST.replace("path = \"kernels\"", "path = \"kernels/Cargo.toml\"");
    assert_eq!(parse_manifest(&dir, &direct).static_crate.as_deref(), Some(kernels.as_path()));

    // A path with no `Cargo.toml` behind it is no crate: nothing to link.
    let missing = MANIFEST.replace("path = \"kernels\"", "path = \"elsewhere\"");
    assert!(parse_manifest(&dir, &missing).static_crate.is_none());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn a_manifest_without_an_id_is_named_by_its_folder() {
    let manifest = parse_manifest(Path::new("sets/acme"), "[component]\nprovider = \"native\"\n");
    assert_eq!(manifest.set_id, "acme");
    assert_eq!(manifest.components[0].nodes.len(), 0);
    assert!(manifest.static_crate.is_none());
}

#[test]
fn the_toml_reader_keeps_sections_in_file_order() {
    let sections = scan_toml("a = \"1\"\n[one]\nb = [\"x\", \"y\"]\n[[two]]\nc = \"z\"\n[[two]]\nd = 3\n");
    let names: Vec<&str> = sections.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["", "one", "two", "two"]);
    assert_eq!(array_value(&sections[1].1, "b"), ["x", "y"]);
    assert_eq!(str_value(&sections[2].1, "c").as_deref(), Some("z"));
    assert_eq!(str_value(&sections[3].1, "d"), None, "a number is not a string");
    assert_eq!(str_value(&sections[0].1, "a").as_deref(), Some("1"));
}

#[test]
fn a_comment_inside_a_string_is_kept() {
    assert_eq!(strip_comment("key = \"a # b\" # gone"), "key = \"a # b\" ");
    assert_eq!(strip_comment("key = 1 # gone"), "key = 1 ");
    assert_eq!(strip_comment("no comment"), "no comment");
}
