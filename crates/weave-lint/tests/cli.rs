// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The `weave-lint` binary: files in, findings out, exit status.

use std::process::Command;

fn weave_lint(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_weave-lint")).args(args).output().expect("runs");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into(),
        String::from_utf8_lossy(&out.stderr).into(),
    )
}

fn temp(name: &str, text: &str) -> String {
    let path = std::env::temp_dir().join(format!("weave-lint-{}-{name}", std::process::id()));
    std::fs::write(&path, text).unwrap();
    path.to_string_lossy().into_owned()
}

const BAD: &str = r#"{"format": "weave-declaration-2", "kind": "Bad", "execution": "active",
  "meta": {"name": "Bad", "class": "Test", "description": "x"},
  "ports": {"inputs": [], "outputs": []},
  "controls": [{"kind": "choice", "name": "mode", "role": "INTERNAL", "datatype": "string",
                "default": "z", "options": [{"label": "A", "value": "a"}]}],
  "state": {"api": 2, "signature": ""}}"#;

#[test]
fn findings_and_exit_status() {
    let (code, stdout, _) = weave_lint(&["--native"]);
    assert_eq!(code, 0, "native kernels have no errors: {stdout}");
    let bad = temp("bad.json", BAD);
    let (code, stdout, _) = weave_lint(&["--format", "json", &bad]);
    assert_eq!(code, 1, "an error finding fails the run");
    let findings: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(findings[0]["rule"], "WL122");
    let (_, sarif, _) = weave_lint(&["--format", "sarif", "--plugin", "test", &bad]);
    let sarif: serde_json::Value = serde_json::from_str(&sarif).unwrap();
    assert_eq!(sarif["runs"][0]["results"][0]["ruleId"], "WL122");
    let (code, _, stderr) = weave_lint(&["--nonsense"]);
    assert_eq!(code, 2, "{stderr}");
}

#[test]
fn a_manifest_is_checked_and_updated() {
    let good = BAD.replace("\"z\"", "\"a\"");
    let decl = temp("good.json", &good);
    let manifest = temp("manifest.json", r#"{"version": 2, "classes": {"Bad": {"state_api": 2}}}"#);
    let (code, stdout, _) = weave_lint(&["--manifest", &manifest, &decl]);
    assert_eq!(code, 0);
    assert!(stdout.contains("WL504"), "{stdout}");
    let (code, _, _) = weave_lint(&["--manifest", &manifest, "--update-manifest", &decl]);
    assert_eq!(code, 0);
    let recorded: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest).unwrap()).unwrap();
    assert!(recorded["classes"]["Bad"]["declaration_signature"].as_str().unwrap().starts_with("sha256:"));
    // Rename the saved control without a bump: caught.
    let renamed = temp("renamed.json", &good.replace("\"mode\"", "\"mood\""));
    let (code, stdout, _) = weave_lint(&["--manifest", &manifest, &renamed]);
    assert_eq!(code, 1);
    assert!(stdout.contains("WL502"), "{stdout}");
}

const DOCS_DECL: &str = r#"{"format": "weave-declaration-2", "kind": "DocKind",
  "execution": "active",
  "meta": {"name": "Doc", "class": "Test", "description": "A documented kind.", "aliases": ["doc"]},
  "ports": {"inputs": [], "outputs": []}, "controls": [],
  "capabilities": [], "examples": [], "state": {"api": 2, "signature": ""}}"#;

#[test]
fn the_docs_ratchet_reports_new_and_stale_entries() {
    let decl = temp("docs.json", DOCS_DECL);
    let baseline =
        temp("docs-baseline.json", r#"{"version": 1, "undocumented": {"DocKind": ["meta.summary"]}}"#);
    let (code, stdout, _) = weave_lint(&["--require-docs", "--docs-baseline", &baseline, &decl]);
    assert_eq!(code, 0, "{stdout}");
    let missing = temp("docs-missing.json", r#"{"version": 1, "undocumented": {"DocKind": []}}"#);
    let (code, stdout, _) = weave_lint(&["--require-docs", "--docs-baseline", &missing, &decl]);
    assert_eq!(code, 1);
    assert!(stdout.contains("WL195"), "{stdout}");
    let stale = temp(
        "docs-stale.json",
        r#"{"version": 1, "undocumented": {"DocKind": ["meta.summary", "meta.name"]}}"#,
    );
    let (code, stdout, _) = weave_lint(&["--require-docs", "--docs-baseline", &stale, &decl]);
    assert_eq!(code, 1);
    assert!(stdout.contains("WL196"), "{stdout}");
}

#[test]
fn run_examples_executes_the_native_kernel() {
    let decl = r#"{"format": "weave-declaration-2", "kind": "IntegerInput",
      "execution": "native",
      "meta": {"name": "Int Input", "class": "Test", "description": "Emits an int."},
      "ports": {"inputs": [], "outputs": [{"name": "value", "type": "int", "description": ""}]},
      "controls": [{"kind": "int", "name": "internal_value", "role": "INTERNAL",
                    "datatype": "int", "default": 1}],
      "capabilities": [],
      "examples": [{"title": "emit 7", "facts": {}, "inputs": {},
                    "params": {"internal_value": 7}, "outputs": {"value": 7}, "tolerance": 1e-9}],
      "state": {"api": 2, "signature": ""}}"#;
    let good = temp("examples-good.json", decl);
    let (code, stdout, _) = weave_lint(&["--run-examples", "--format", "json", &good]);
    assert_eq!(code, 0, "{stdout}");
    let bad = temp("examples-bad.json", &decl.replace("\"value\": 7", "\"value\": 8"));
    let (code, stdout, _) = weave_lint(&["--run-examples", "--format", "json", &bad]);
    assert_eq!(code, 1);
    assert!(stdout.contains("WL202"), "{stdout}");
}

#[test]
fn classes_option_enables_wl151_and_wl153_as_warnings() {
    let classes = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../weave_lint/node_classes.json")
        .to_string_lossy()
        .into_owned();
    let decl = temp(
        "classes-bad.json",
        &BAD.replace("\"z\"", "\"a\"")
            .replace("\"Bad\"", "\"NumpyBadNode\"")
            .replace("\"Test\"", "\"Python\""),
    );
    let (code, stdout, _) = weave_lint(&["--classes", &classes, "--format", "json", &decl]);
    assert_eq!(code, 0, "warnings do not fail weave-lint: {stdout}");
    assert!(stdout.contains("WL151"), "{stdout}");
    assert!(stdout.contains("WL153"), "{stdout}");
}
