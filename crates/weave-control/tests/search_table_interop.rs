// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Checks that `DocumentSearch`'s `results` table works when wired directly
//! into `TableView`, `ExcelWriter`, and `CsvWriter` (without a crate
//! dependency between `weave-nodes-search` and `weave-nodes-table`).

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use weave_control::native::host_catalog;
use weave_core::node::{Context, KernelOutput};
use weave_core::value::{Value, ValueMap};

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

        // Confirm the known B1 limitation: dataframe converter casts only recognise Frame.
        let mut types = weave_core::types::TypeRegistry::builtin();
        weave_nodes_table::register_types(&mut types);
        let df_ty = types.resolve("dataframe");
        let list_ty = types.resolve("list");
        let Some(weave_core::types::Conversion::Cast(weave_core::types::Cast::Native(cast_fn))) =
            types.conversion(df_ty, list_ty)
        else {
            panic!("expected native dataframe -> list cast");
        };
        let err = cast_fn(&results).unwrap_err();
        assert_eq!(err, "Expected a table.", "unexpected cast result: {err}");
    }

    let _ = fs::remove_dir_all(&dir);
}
