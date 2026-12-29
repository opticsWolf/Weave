// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The native standard library against V6: saved state (the state
//! manifest), the registered kinds, and the dynamic nodes' facts and
//! structures (`declarations/structures.json`, recorded from V6).

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde_json::Value as Json;
use weave_core::node::{Context, KernelOutput};
use weave_core::value::{Value, ValueMap};
use weave_lint::{Options, Severity, check_manifest};

const MANIFEST: &str = include_str!("../../../weave_lint/node_state_manifest.json");

#[test]
fn saved_state_matches_the_v6_manifest() {
    let manifest: Json = serde_json::from_str(MANIFEST).unwrap();
    let decls: Vec<_> =
        weave_stdlib::kinds().iter().map(|k| (*weave_stdlib::declaration(k)).clone()).collect();
    for d in &decls {
        let recorded = manifest["classes"][&d.kind]["declaration_signature"].as_str();
        assert_eq!(recorded, Some(d.signature().as_str()), "{}: declaration signature", d.kind);
        assert_eq!(d.state.signature, d.signature(), "{}: the exported signature is V6's", d.kind);
    }
    let findings = check_manifest(&manifest, &decls, &Options::default()).unwrap();
    let ours: Vec<_> = findings
        .iter()
        .filter(|f| decls.iter().any(|d| d.kind == f.kind) && f.severity != Severity::Info)
        .collect();
    assert!(ours.is_empty(), "{ours:#?}");
}

#[test]
fn every_kind_is_in_the_catalog() {
    let catalog = weave_stdlib::catalog();
    for kind in weave_stdlib::kinds() {
        let e = catalog.get(kind).unwrap_or_else(|| panic!("{kind} is not in the catalog"));
        assert_eq!(e.spec.class_name, kind);
        assert_eq!(catalog.for_class(kind).map(|e| e.kind), Some(kind));
        assert_eq!(e.declaration.provider, "native");
        assert!(e.declaration.validate().is_ok(), "{kind}: {:?}", e.declaration.validate());
    }
    // The core's own kernels are still there.
    assert!(catalog.kinds().len() > weave_stdlib::kinds().len());
}

#[test]
fn dynamic_nodes_build_the_v6_facts_and_structures() {
    let samples: Json = serde_json::from_str(weave_stdlib::STRUCTURES).unwrap();
    let catalog = weave_stdlib::catalog();
    let mut checked = 0;
    for (kind, rows) in samples.as_object().unwrap() {
        let Some(entry) = catalog.get(kind) else { continue };
        let hooks = (entry.make)().hooks().unwrap_or_else(|| panic!("{kind} has no hooks"));
        for row in rows.as_array().unwrap() {
            let values: ValueMap = row["values"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), Value::from_json(v)))
                .collect();
            let facts = hooks.facts(&values).unwrap();
            assert_eq!(facts.to_json(), Some(row["facts"].clone()), "{kind} facts of {}", row["values"]);
            assert_eq!(
                weave_stdlib::structure(kind, &row["facts"]),
                row["structure"],
                "{kind} structure of {}",
                row["facts"]
            );
            let shape = hooks.shape(&facts).unwrap();
            let outputs: Vec<&str> = shape.outputs.iter().map(|p| p.name.as_str()).collect();
            let want: Vec<&str> = row["structure"]["outputs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["name"].as_str().unwrap())
                .collect();
            assert!(outputs.ends_with(&want), "{kind}: {outputs:?}");
            checked += 1;
        }
        // The entry's spec is the shape for its initial facts.
        assert!(!entry.spec.facts.is_none(), "{kind} has no initial facts");
        assert_eq!(entry.spec.structure_keys, entry.declaration.structure.keys);
    }
    assert!(checked > 0);
}

fn try_run(
    kind: &str,
    inputs: &[(&str, Value)],
) -> Result<(ValueMap, ValueMap), weave_core::node::KernelError> {
    let entry = weave_stdlib::catalog().get(kind).unwrap().clone();
    let mut kernel = (entry.make)();
    let mut ctx = Context::new(
        Arc::new(AtomicBool::new(false)),
        entry.spec.outputs.iter().map(|p| p.name.clone()).collect(),
    );
    let inputs: ValueMap = inputs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    let out = match kernel.compute(&inputs, &mut ctx)? {
        KernelOutput::Map(m) => m,
        other => panic!("{kind}: {other:?}"),
    };
    Ok((out, ctx.displays().iter().cloned().collect()))
}

fn run(kind: &str, inputs: &[(&str, Value)]) -> (ValueMap, ValueMap) {
    try_run(kind, inputs).unwrap()
}

#[test]
fn basic_nodes_compute_as_v6() {
    let (o, _) = run("IntegerInput", &[("internal_value", Value::Float(3.9))]);
    assert_eq!(o["value"], Value::Int(3));
    let (o, _) = run("TextList", &[("raw_text", Value::str(" a \n\n b\r\n"))]);
    assert_eq!(o["list"], Value::list(vec![Value::str("a"), Value::str("b")]));
    let (o, _) =
        run("IntegerRange", &[("start", Value::Int(5)), ("stop", Value::Int(0)), ("step", Value::Int(-2))]);
    assert_eq!(o["list"], Value::list(vec![Value::Int(5), Value::Int(3), Value::Int(1)]));
    let (o, _) = run(
        "FloatRange",
        &[("start", Value::Float(0.0)), ("stop", Value::Float(1.0)), ("step", Value::Float(0.5))],
    );
    assert_eq!(o["list"], Value::list(vec![Value::Float(0.0), Value::Float(0.5)]));
    let (o, _) = run("MultiText", &[("count", Value::Int(3)), ("internal_text_1", Value::Int(7))]);
    assert_eq!(o.keys().collect::<Vec<_>>(), ["text_0", "text_1", "text_2"]);
    assert_eq!(o["text_1"], Value::str("7"));
}

#[test]
fn text_files_save_and_load_as_v6() {
    use weave_core::node::{Ui, UiEffect};
    let dir = std::env::temp_dir().join(format!("weave-stdlib-{}", std::process::id()));
    let file = dir.join("sub").join("note.txt");
    let file_s = file.to_string_lossy().into_owned();

    // Save writes only after the button.
    let entry = weave_stdlib::catalog().get("SimpleTextWriter").unwrap().clone();
    let mut saver = (entry.make)();
    let hooks = saver.hooks().unwrap();
    let inputs: ValueMap =
        [("text".to_string(), Value::str("a\nb")), ("filepath".to_string(), Value::str(&file_s))]
            .into_iter()
            .collect();
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), vec!["saved_path".into()]);
    let KernelOutput::Map(o) = saver.compute(&inputs, &mut ctx).unwrap() else { panic!() };
    assert_eq!(o["saved_path"], Value::None);
    assert!(!file.exists());
    let mut ui = Ui::new(ValueMap::new(), ValueMap::new());
    hooks.on_action("btn_save", &mut ui).unwrap();
    assert!(ui.effects().iter().any(|e| matches!(e, UiEffect::Execute)));
    let KernelOutput::Map(o) = saver.compute(&inputs, &mut ctx).unwrap() else { panic!() };
    assert_eq!(o["saved_path"], Value::str(&file_s));
    assert_eq!(ctx.displays().last().unwrap().1, Value::str("Saved 3 chars."));

    // The loader reads it back with universal newlines.
    let (o, d) = run("SimpleTextReader", &[("internal_path", Value::str(&file_s))]);
    assert_eq!(o["text"], Value::str("a\nb"));
    assert_eq!(d["status"], Value::str("Loaded 3 chars."));
    let err = run_err("TextFileReader", &[("filepath", Value::str(dir.join("none.txt").to_string_lossy()))]);
    assert!(err.contains("File not found"), "{err}");
    std::fs::write(&file, b"caf\xe9").unwrap();
    let err = run_err("SimpleTextReader", &[("internal_path", Value::str(&file_s))]);
    assert!(err.contains("Could not decode") && err.contains("utf-8"), "{err}");

    // Writers fail with a real error when the destination is an existing directory.
    let dir_s = dir.to_string_lossy().into_owned();
    let mut saver = (entry.make)();
    let hooks = saver.hooks().unwrap();
    let mut ui = Ui::new(ValueMap::new(), ValueMap::new());
    hooks.on_action("btn_save", &mut ui).unwrap();
    let bad_inputs: ValueMap =
        [("text".to_string(), Value::str("hi")), ("filepath".to_string(), Value::str(&dir_s))]
            .into_iter()
            .collect();
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), vec!["saved_path".into()]);
    let err = saver.compute(&bad_inputs, &mut ctx).unwrap_err();
    assert!(!err.message.is_empty());
    assert!(ctx.displays().iter().all(|(k, _)| k != "status"), "{:?}", ctx.displays());

    let adv_entry = weave_stdlib::catalog().get("TextFileWriter").unwrap().clone();
    let mut adv_saver = (adv_entry.make)();
    let adv_hooks = adv_saver.hooks().unwrap();
    let mut ui = Ui::new(ValueMap::new(), ValueMap::new());
    adv_hooks.on_action("btn_save", &mut ui).unwrap();
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), vec!["saved_path".into()]);
    let err = adv_saver.compute(&bad_inputs, &mut ctx).unwrap_err();
    assert!(!err.message.is_empty());
    assert!(ctx.displays().iter().all(|(k, _)| k != "status"), "{:?}", ctx.displays());

    let _ = std::fs::remove_dir_all(&dir);
}

fn run_err(kind: &str, inputs: &[(&str, Value)]) -> String {
    let entry = weave_stdlib::catalog().get(kind).unwrap().clone();
    let mut kernel = (entry.make)();
    let mut ctx = Context::new(
        Arc::new(AtomicBool::new(false)),
        entry.spec.outputs.iter().map(|p| p.name.clone()).collect(),
    );
    let inputs: ValueMap = inputs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    let err = kernel.compute(&inputs, &mut ctx).unwrap_err();
    assert!(
        ctx.displays().iter().all(|(k, _)| k != "status"),
        "{kind} should not display an error status: {:?}",
        ctx.displays()
    );
    err.message
}

/// A sample value from `display_samples.json` (NaN and infinities spelled
/// as strings there).
fn sample_value(v: &Json) -> Value {
    match v.as_str() {
        Some("__nan__") => Value::Float(f64::NAN),
        Some("__inf__") => Value::Float(f64::INFINITY),
        Some("__-inf__") => Value::Float(f64::NEG_INFINITY),
        _ => Value::from_json(v),
    }
}

fn sample_array(spec: &Json) -> Value {
    use weave_array::Array;
    let shape: Vec<usize> =
        spec["shape"].as_array().unwrap().iter().map(|d| d.as_u64().unwrap() as usize).collect();
    let data = spec["data"].as_array().unwrap();
    let floats = || {
        data.iter()
            .map(|x| match sample_value(x) {
                Value::Float(f) => f,
                v => v.as_f64().unwrap(),
            })
            .collect::<Vec<f64>>()
    };
    let a = match spec["dtype"].as_str().unwrap() {
        "float64" => Array::from_vec(floats(), shape),
        "int64" => Array::from_vec(data.iter().map(|x| x.as_i64().unwrap()).collect::<Vec<i64>>(), shape),
        "int32" => {
            Array::from_vec(data.iter().map(|x| x.as_i64().unwrap() as i32).collect::<Vec<i32>>(), shape)
        }
        "bool" => Array::from_vec(data.iter().map(|x| x.as_bool().unwrap()).collect::<Vec<bool>>(), shape),
        other => panic!("no sample arrays of {other}"),
    };
    Value::from(a.unwrap())
}

#[test]
fn the_display_writes_what_v6_wrote() {
    let rows: Json = serde_json::from_str(include_str!("../declarations/display_samples.json")).unwrap();
    for row in rows.as_array().unwrap() {
        let value = match row.get("array") {
            Some(spec) => sample_array(spec),
            None => sample_value(&row["value"]),
        };
        let (_, d) = run("GenericDisplay", &[("data", value)]);
        assert_eq!(d["display"], Value::str(row["text"].as_str().unwrap()), "{row}");
    }
}

#[test]
fn code_nodes_follow_v6() {
    let (o, _) = run(
        "CodeDiff",
        &[("old", Value::str("a\nb\n")), ("new", Value::str("a\nc\n")), ("language", Value::str("x.rs"))],
    );
    assert_eq!(o["diff"], Value::str("--- before\n+++ after\n@@ -1,2 +1,2 @@\n a\n-b\n+c"));
    assert_eq!(o["language"], Value::str("rust"));

    // Upstream text overwrites the editor once; then local edits go out.
    use weave_core::node::{Ui, UiEffect};
    let entry = weave_stdlib::catalog().get("CodeEdit").unwrap().clone();
    let mut k = (entry.make)();
    let hooks = k.hooks().unwrap();
    assert!(hooks.wants_finished());
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), vec![]);
    let inputs = |up: &str, local: &str| -> ValueMap {
        [("code_in".to_string(), Value::str(up)), ("internal_code".to_string(), Value::str(local))]
            .into_iter()
            .collect()
    };
    let KernelOutput::Map(o) = k.compute(&inputs("up", "local"), &mut ctx).unwrap() else { panic!() };
    assert_eq!(o["code_out"], Value::str("up"));
    let mut ui = Ui::new(ValueMap::new(), ValueMap::new());
    hooks.on_finished(&mut ui).unwrap();
    assert!(ui.effects().iter().any(|e| matches!(e, UiEffect::Set { .. })), "{:?}", ui.effects());
    let KernelOutput::Map(o) = k.compute(&inputs("up", "edited"), &mut ctx).unwrap() else { panic!() };
    assert_eq!(o["code_out"], Value::str("edited"));

    let (o, d) = run("DetectType", &[("data_in", Value::Bool(true))]);
    assert_eq!((o["data_out"].clone(), d["type"].clone()), (Value::Bool(true), Value::str("float")));
    let (o, _) = run("MarkdownDisplay", &[]);
    assert_eq!(o["html"], Value::str("<p style='color:#888;'>Waiting for Markdown data...</p>"));
}

#[test]
fn the_converter_reports_as_v6() {
    let cases =
        [("floor", 2.5, 2), ("ceil", 2.1, 3), ("round", 2.5, 2), ("round", 3.5, 4), ("trunc", -2.7, -2)];
    for (method, x, want) in cases {
        let (o, d) = run("FloatToInteger", &[("val", Value::Float(x)), ("method", Value::str(method))]);
        assert_eq!(o["result"], Value::Int(want), "{method} of {x}");
        assert_eq!(d["status"], Value::str(format!("Converted: {want}")));
    }
    let (o, d) = run("FloatToInteger", &[]);
    assert_eq!(o["result"], Value::None);
    assert_eq!(d["status"], Value::str("Waiting for input"));
    let err = try_run("FloatToInteger", &[("val", Value::Float(f64::INFINITY))]).unwrap_err();
    assert!(err.message.contains("infinity"), "{}", err.message);
    let err = try_run("FloatToInteger", &[("val", Value::Float(f64::NAN))]).unwrap_err();
    assert!(err.message.contains("NaN"), "{}", err.message);
    let err = try_run("FloatToInteger", &[("val", Value::Float(1e30))]).unwrap_err();
    assert!(err.message.contains("64-bit integer"), "{}", err.message);
    let err =
        try_run("FloatToInteger", &[("val", Value::Float(1.0)), ("method", Value::str("x"))]).unwrap_err();
    assert_eq!(err.message, "Unknown method: x");
    let big = (1_i64 << 53) + 1;
    let (o, d) = run("FloatToInteger", &[("val", Value::Int(big)), ("method", Value::str("floor"))]);
    assert!(matches!(o["result"], Value::Int(x) if x == big));
    assert_eq!(d["status"], Value::str("Converted: 9007199254740993"));
    let err = try_run("FloatToInteger", &[("val", Value::str("9223372036854775808"))]).unwrap_err();
    assert!(err.message.contains("64-bit integer"), "{}", err.message);
    let err = try_run("FloatToInteger", &[("val", Value::Int(5)), ("method", Value::str("x"))]).unwrap_err();
    assert_eq!(err.message, "Unknown method: x");
}

#[test]
fn range_nodes_error_on_zero_step_and_keep_empty_ranges() {
    let err = try_run(
        "IntegerRange",
        &[("start", Value::Int(0)), ("stop", Value::Int(5)), ("step", Value::Int(0))],
    )
    .unwrap_err();
    assert!(err.message.contains("zero"), "{}", err.message);
    let (o, _) =
        run("IntegerRange", &[("start", Value::Int(5)), ("stop", Value::Int(5)), ("step", Value::Int(1))]);
    assert_eq!(o["list"], Value::list(vec![]));
    let (o, _) =
        run("IntegerRange", &[("start", Value::Int(5)), ("stop", Value::Int(1)), ("step", Value::Int(1))]);
    assert_eq!(o["list"], Value::list(vec![]));

    let err = try_run(
        "FloatRange",
        &[("start", Value::Float(0.0)), ("stop", Value::Float(5.0)), ("step", Value::Float(0.0))],
    )
    .unwrap_err();
    assert!(err.message.contains("zero"), "{}", err.message);
    let (o, _) = run(
        "FloatRange",
        &[("start", Value::Float(5.0)), ("stop", Value::Float(5.0)), ("step", Value::Float(1.0))],
    );
    assert_eq!(o["list"], Value::list(vec![]));
    let (o, _) = run(
        "FloatRange",
        &[("start", Value::Float(5.0)), ("stop", Value::Float(1.0)), ("step", Value::Float(1.0))],
    );
    assert_eq!(o["list"], Value::list(vec![]));
    assert!(
        try_run(
            "FloatRange",
            &[("start", Value::Float(0.0)), ("stop", Value::Float(1e9)), ("step", Value::Float(1.0))]
        )
        .is_err()
    );
}

#[test]
fn the_keyword_search_cuts_passages_as_v6() {
    use weave_stdlib::files::{extract_context, truncate_to_words};
    // Recorded from V6's `extract_context` and `truncate_to_words`.
    let prose = format!(
        "{}{}{}",
        "The first sentence is long enough to count as prose for sure. ".repeat(3),
        "Here the Keyword appears!  And then more text follows here. ",
        "Another sentence? Yes indeed. Final words with keyword again. ".repeat(2),
    );
    assert_eq!(
        extract_context(&prose, "keyword", 80),
        [
            "The first sentence is long enough to count as prose for sure. The first [...]",
            "Another sentence? Yes indeed. Final words with keyword again. Another sentence? [...]",
            "Another sentence? Yes indeed. Final words with keyword again. ",
        ]
    );
    let code = "import os\nx = 1\n\ndef keyword():\n    pass\ny = 2\nz = 3\nprint(keyword)\n";
    assert_eq!(
        extract_context(code, "KEYWORD", 2000),
        ["x = 1\n\ndef keyword():\n    pass\ny = 2", "y = 2\nz = 3\nprint(keyword)"]
    );
    assert_eq!(truncate_to_words("abcdefghij", 5), "abcde [...]");
    assert_eq!(truncate_to_words("ab cd ef", 6), "ab cd [...]");

    let dir = std::env::temp_dir().join(format!("weave-stdlib-kw-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (hit, miss, binary) = (dir.join("hit.txt"), dir.join("miss.txt"), dir.join("bin.dat"));
    std::fs::write(&hit, "alpha\r\nbeta needle\r\ngamma\r\n").unwrap();
    std::fs::write(&miss, "nothing here\n").unwrap();
    std::fs::write(&binary, b"needle\0\x01").unwrap();
    let files = Value::list(
        [&hit, &miss, &binary, &dir.join("gone.txt")]
            .iter()
            .map(|p| Value::str(p.display().to_string()))
            .collect(),
    );
    let (o, d) = run("FindInFiles", &[("files", files), ("keyword", Value::str(" Needle "))]);
    let Value::Map(results) = &o["results"] else { panic!("{:?}", o["results"]) };
    assert_eq!(results.keys().collect::<Vec<_>>(), [&hit.display().to_string()]);
    assert_eq!(results[0], Value::list(vec![Value::str("alpha\nbeta needle\ngamma")]));
    assert_eq!(d["status"], Value::str("Search complete."));
    assert_eq!(d["progress"], Value::Float(1.0));
    let (_, d) = run("FindInFiles", &[("keyword", Value::str("x"))]);
    assert_eq!(d["status"], Value::str("No files or keyword provided."));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn file_access_nodes_narrow_as_v6() {
    let rule = |p: &str, m: &str| {
        let mut e = ValueMap::new();
        e.insert("path".into(), Value::str(p));
        e.insert("mode".into(), Value::str(m));
        Value::Map(Arc::new(e))
    };
    let (o, d) = run(
        "FileTree",
        &[
            ("root_path", Value::str(" /data ")),
            (
                "path_modes",
                Value::list(vec![rule("/data/a", "read_write"), rule("/data/b", "blocked"), Value::Int(3)]),
            ),
        ],
    );
    assert_eq!(o["selected_files"], Value::list(vec![Value::str("/data/a")]));
    let Value::Map(perm) = &o["permissions"] else { panic!() };
    assert_eq!(perm["root"], Value::str("/data"));
    assert_eq!(perm["entries"], Value::list(vec![rule("/data/a", "read_write"), rule("/data/b", "blocked")]));
    let Value::Map(scope) = &d["path_modes"] else { panic!() };
    assert_eq!(scope["roots"], Value::list(vec![Value::str("/data")]));
    assert_eq!(scope["ceiling"], Value::None);

    let (o, _) = run(
        "LimitPermissions",
        &[
            ("permissions", o["permissions"].clone()),
            ("ui_state", Value::list(vec![rule("/data/a/x", "read_write"), rule("/data/b/y", "read")])),
        ],
    );
    let Value::Map(perm) = &o["permissions"] else { panic!() };
    assert_eq!(
        perm["entries"],
        Value::list(vec![
            rule("/data/a", "read_write"),
            rule("/data/a/x", "read_write"),
            rule("/data/b", "blocked"),
            rule("/data/b/y", "blocked"),
        ])
    );
    assert_eq!(o["selected_paths"], Value::list(vec![Value::str("/data/a"), Value::str("/data/a/x")]));
    let (o, d) = run("LimitPermissions", &[("permissions", Value::str("no"))]);
    assert_eq!(o["permissions"], Value::None);
    let Value::Map(scope) = &d["ui_state"] else { panic!() };
    assert_eq!(scope["ceiling"], Value::list(vec![]));

    let (o, _) = run(
        "FolderList",
        &[("folder_paths", Value::list(vec![Value::str(" a "), Value::str(""), Value::str("b")]))],
    );
    assert_eq!(o["folders"], Value::list(vec![Value::str("a"), Value::str("b")]));
}

#[test]
fn the_long_task_passes_its_input_through() {
    let (o, d) = run("LongRunningTask", &[("in", Value::Int(7)), ("duration_s", Value::Float(0.1))]);
    assert_eq!(o["out"], Value::Int(7));
    assert!(matches!(o["elapsed"], Value::Float(e) if e >= 0.1));
    assert_eq!(d["status_text"], Value::str("Done ✓"));
    assert_eq!(d["progress"], Value::Float(1.0));
    // An idle timer reports its duration and stops at once.
    let (o, _) = run("CountdownTimer", &[("duration", Value::Float(4.0))]);
    assert_eq!(o["remaining"], Value::Float(4.0));
    assert_eq!(o["finished"], Value::Bool(false));
}
