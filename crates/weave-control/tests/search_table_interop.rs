// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Checks that `DocumentSearch`'s `results` output uses the shared
//! `weave_core::table::Table`: works when wired directly into `TableView`,
//! `ExcelWriter`, and `CsvWriter`, and converts over real `Engine` wires into
//! `CsvWriter` and a `list` input. Also checks that a non-`Table`
//! `TableSource` (e.g. from a plugin or host) converts instead of failing.

use std::any::Any;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use weave_control::native::host_catalog;
use weave_core::engine::Engine;
use weave_core::node::{Context, FnKernel, KernelOutput, NodeSpec};
use weave_core::table::Table;
use weave_core::types::{Cast, Conversion, TypeRegistry};
use weave_core::value::{Opaque, TableSource, Value, ValueMap};

fn run_node(kind: &str, inputs: ValueMap) -> Result<ValueMap, String> {
    let catalog = host_catalog();
    let entry = catalog.get(kind).unwrap_or_else(|| panic!("missing {kind}")).clone();
    let mut kernel = (entry.make)();
    let outs = entry.spec.outputs.iter().map(|p| p.name.clone()).collect();
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), outs);
    kernel
        .compute(&inputs, &mut ctx)
        .map(|o| match o {
            KernelOutput::Map(m) => m,
            _ => ValueMap::new(),
        })
        .map_err(|e| e.to_string())
}

#[derive(Debug)]
struct ExternalTable;

impl TableSource for ExternalTable {
    fn rows(&self) -> usize {
        2
    }
    fn columns(&self) -> Vec<String> {
        vec!["id".into(), "label".into(), "ok".into()]
    }
    fn dtypes(&self) -> Vec<String> {
        vec!["Int64".into(), "String".into(), "Boolean".into()]
    }
    fn cell_text(&self, row: usize, col: usize) -> String {
        match (row, col) {
            (0, 0) => "1".into(),
            (0, 1) => "alpha".into(),
            (0, 2) => "true".into(),
            (1, 0) => "2".into(),
            (1, 1) => "".into(),
            (1, 2) => "false".into(),
            _ => String::new(),
        }
    }
    fn is_null(&self, row: usize, col: usize) -> bool {
        (row, col) == (1, 1)
    }
}

impl Opaque for ExternalTable {
    fn type_name(&self) -> String {
        "DataFrame".into()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_table(&self) -> Option<&dyn TableSource> {
        Some(self)
    }
}

#[test]
fn table_view_excel_writer_and_csv_writer_accept_document_search_results() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/tmp-search-interop")
        .join(format!("pid-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    for (label, query) in [("nonempty", "glass lenses"), ("empty", "")] {
        let mut search_in = ValueMap::new();
        search_in.insert("query".into(), Value::str(query));
        search_in
            .insert("documents".into(), Value::list(vec![Value::str("Glass lenses bend light cleanly.")]));
        let search_out = run_node("DocumentSearch", search_in).unwrap();
        let results = search_out["results"].clone();
        assert!(Table::of(&results).is_some(), "DocumentSearch must emit shared Table on {label}");

        // TableView accepts the results opaque directly.
        let mut tv_in = ValueMap::new();
        tv_in.insert("table".into(), results.clone());
        assert!(run_node("TableView", tv_in).is_ok(), "TableView failed on {label}");

        // CsvWriter accepts the results opaque directly.
        let csv_path = dir.join(format!("out-{label}.csv"));
        let mut csv_in = ValueMap::new();
        csv_in.insert("table".into(), results.clone());
        csv_in.insert("target".into(), Value::str(csv_path.to_string_lossy()));
        let csv_res = run_node("CsvWriter", csv_in);
        if label == "nonempty" {
            assert!(csv_res.is_ok(), "CsvWriter failed on {label}: {csv_res:?}");
            assert!(csv_path.exists());
            let csv_text = fs::read_to_string(&csv_path).unwrap();
            assert!(csv_text.contains("rank") && csv_text.contains("Glass lenses"), "{csv_text}");
        } else {
            assert!(csv_res.is_ok(), "CsvWriter failed on empty results: {csv_res:?}");
        }

        // ExcelWriter accepts the results opaque directly.
        let xlsx_path = dir.join(format!("out-{label}.xlsx"));
        let mut xl_in = ValueMap::new();
        xl_in.insert("table".into(), results.clone());
        xl_in.insert("target".into(), Value::str(xlsx_path.to_string_lossy()));
        let xl_res = run_node("ExcelWriter", xl_in);
        if label == "nonempty" {
            assert!(xl_res.is_ok(), "ExcelWriter failed on {label}: {xl_res:?}");
            assert!(xlsx_path.exists());
        } else {
            assert!(xl_res.is_ok(), "ExcelWriter failed on empty results: {xl_res:?}");
        }

        // dataframe -> list wire conversion works directly on DocumentSearch output.
        let mut types = TypeRegistry::builtin();
        weave_nodes_table::register_types(&mut types);
        let df_ty = types.resolve("dataframe");
        let list_ty = types.resolve("list");
        let Some(Conversion::Cast(Cast::Native(cast_fn))) = types.conversion(df_ty, list_ty) else {
            panic!("expected native dataframe -> list cast");
        };
        let list_val = cast_fn(&results).unwrap_or_else(|e| panic!("cast failed on {label}: {e}"));
        let Value::List(rows) = list_val else { panic!("expected list") };
        if label == "nonempty" {
            assert_eq!(rows.len(), 1);
            let Value::Map(row) = &rows[0] else { panic!("expected row map") };
            assert_eq!(row.get("rank"), Some(&Value::Int(1)));
            assert!(row.get("passage").and_then(Value::as_str).unwrap().contains("Glass lenses"));
        } else {
            assert!(rows.is_empty());
        }
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn real_wire_from_document_search_to_csv_writer_and_list() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/tmp-search-wire")
        .join(format!("pid-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let csv_path = dir.join("wired.csv");

    let catalog = host_catalog();
    let mut engine = Engine::new();
    weave_stdlib::register_types(&mut engine.types);
    weave_nodes_table::register_types(&mut engine.types);

    let docs_spec = NodeSpec::new("DocsSrc").output("docs", "list");
    let docs_node = engine.add_node(
        &docs_spec,
        Box::new(FnKernel(|_: &ValueMap, _: &mut Context| {
            let mut out = ValueMap::new();
            out.insert("docs".into(), Value::list(vec![Value::str("Glass lenses bend light cleanly.")]));
            Ok(KernelOutput::Map(out))
        })),
    );
    let search_entry = catalog.get("DocumentSearch").unwrap();
    let search = engine.add_node(&search_entry.spec, (search_entry.make)());
    engine.set_param(search, "query", Value::str("glass lenses")).unwrap();
    engine.connect(docs_node, "docs", search, "documents", true).unwrap();

    let csv_entry = catalog.get("CsvWriter").unwrap();
    let csv_node = engine.add_node(&csv_entry.spec, (csv_entry.make)());
    engine.set_param(csv_node, "target", Value::str(csv_path.to_string_lossy())).unwrap();
    engine.connect(search, "results", csv_node, "table", true).unwrap();

    let list_spec = NodeSpec::new("ListSink").input("items", "list").output("out", "list");
    let list_sink = engine.add_node(
        &list_spec,
        Box::new(FnKernel(|inputs: &ValueMap, _: &mut Context| {
            let mut out = ValueMap::new();
            out.insert("out".into(), inputs.get("items").cloned().unwrap_or(Value::None));
            Ok(KernelOutput::Map(out))
        })),
    );
    engine.connect(search, "results", list_sink, "items", true).unwrap();

    // DocumentSearch and CsvWriter are manual nodes: trigger each explicitly.
    engine.trigger(search).unwrap();
    let list_val = engine.request(list_sink, "out").unwrap();
    let Value::List(rows) = list_val else {
        panic!("expected list, got {list_val:?}");
    };
    assert_eq!(rows.len(), 1);
    let Value::Map(row) = &rows[0] else { panic!("expected row map") };
    assert_eq!(row.get("rank"), Some(&Value::Int(1)));

    engine.trigger(csv_node).unwrap();
    let csv_text = fs::read_to_string(&csv_path).unwrap();
    assert!(csv_text.contains("rank") && csv_text.contains("Glass lenses"), "{csv_text}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn external_table_source_converts_instead_of_failing() {
    let ext = Value::Opaque(Arc::new(ExternalTable));
    assert!(Table::of(&ext).is_none());

    let converted = weave_nodes_table::as_frame(&ext).expect("external TableSource must convert");
    assert_eq!(converted.names(), ["id", "label", "ok"]);
    assert_eq!(converted.height(), 2);
    assert!(converted.columns()[1].is_null(1));

    let mut types = TypeRegistry::builtin();
    weave_nodes_table::register_types(&mut types);
    let df_ty = types.resolve("dataframe");
    let list_ty = types.resolve("list");
    let dict_ty = types.resolve("dict");

    let cast = |s, t, v: &Value| match types.conversion(s, t) {
        Some(Conversion::Cast(Cast::Native(f))) => f(v).unwrap(),
        other => panic!("expected native cast {s}->{t}: {other:?}"),
    };

    let Value::List(rows) = cast(df_ty, list_ty, &ext) else { panic!("expected list") };
    assert_eq!(rows.len(), 2);
    let Value::Map(r1) = &rows[1] else { panic!("expected row map") };
    assert_eq!(r1.get("id"), Some(&Value::Int(2)));
    assert_eq!(r1.get("label"), Some(&Value::None));
    assert_eq!(r1.get("ok"), Some(&Value::Bool(false)));

    let Value::Map(cols) = cast(df_ty, dict_ty, &ext) else { panic!("expected dict") };
    assert_eq!(cols.get("id"), Some(&Value::list(vec![Value::Int(1), Value::Int(2)])));
}
