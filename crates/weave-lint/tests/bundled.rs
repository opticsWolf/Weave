// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Every bundled declaration passes tier 1, tier 2 (`--run-examples`) and
//! the documentation ratchet against the committed baseline.

use std::path::PathBuf;

use weave_lint::{Options, Severity, check_docs, lint_all, parse_classes, parse_declarations, run_examples};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().and_then(|p| p.parent()).unwrap().to_path_buf()
}

fn declaration_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    for dir in [
        "crates/weave-nodes-array/declarations",
        "crates/weave-stdlib/declarations",
        "crates/weave-nodes-table/declarations",
        "crates/weave-nodes-search/declarations",
    ] {
        for entry in std::fs::read_dir(root().join(dir)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if matches!(name, "samples.json" | "structures.json" | "display_samples.json") {
                continue;
            }
            files.push(path);
        }
    }
    files.sort();
    files
}

#[test]
fn bundled_declarations_pass_tier1_tier2_and_the_docs_ratchet() {
    let mut decls = Vec::new();
    for path in declaration_files() {
        let text = std::fs::read_to_string(&path).unwrap();
        decls.extend(parse_declarations(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display())));
    }
    assert_eq!(decls.len(), 117, "the bundled declaration set");
    let classes_text = std::fs::read_to_string(root().join("weave_lint/node_classes.json")).unwrap();
    let classes_value: serde_json::Value = serde_json::from_str(&classes_text).unwrap();
    let classes = parse_classes(&classes_value).unwrap();
    let opts = Options { plugin: "weave".into(), classes: Some(classes), ..Default::default() };

    let mut findings = lint_all(&decls, &opts);
    findings.extend(run_examples(&decls, &opts));
    let baseline_text = std::fs::read_to_string(root().join("weave_lint/node_docs_baseline.json")).unwrap();
    let baseline: serde_json::Value = serde_json::from_str(&baseline_text).unwrap();
    findings.extend(check_docs(&decls, &baseline, &opts).unwrap());

    let bad: Vec<_> = findings.iter().filter(|f| f.severity != Severity::Info).collect();
    assert!(bad.is_empty(), "{bad:#?}");
}
