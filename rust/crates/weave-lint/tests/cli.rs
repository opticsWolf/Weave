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

const BAD: &str = r#"{"format": "weave-declaration-1", "kind": "Bad", "execution": "active",
  "source": "definition", "meta": {"name": "Bad", "class": "Test", "description": "x"},
  "inputs": [], "outputs": [],
  "controls": [{"kind": "choice", "name": "mode", "role": "INTERNAL", "datatype": "string",
                "default": "z", "options": [{"label": "A", "value": "a"}]}],
  "state": {"api": 1, "signature": ""}}"#;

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
    let manifest = temp("manifest.json", r#"{"version": 2, "classes": {"Bad": {"state_api": 1}}}"#);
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
