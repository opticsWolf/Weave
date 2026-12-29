// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-lint-rust` on the SDK's demo crate: Weave's rules and Clippy's.

use std::path::Path;
use std::process::Command;

#[test]
fn the_demo_crate_lints_and_the_cli_exits_by_severity() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let demo = root.join("plugins/demo-kernels");
    let out = Command::new(env!("CARGO_BIN_EXE_weave-lint-rust"))
        .arg(&demo)
        .args(["--json", "--plugin", "demo", "--target-dir"])
        .arg(root.join("target/p4-guests"))
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    assert_eq!(report["tier"], 3);
    assert!(report["nodes"].as_u64().unwrap() >= 1);
    let findings = report["findings"].as_array().unwrap();
    assert!(findings.iter().all(|f| f["plugin"] == "demo"));
    // DemoSpin's `.into_inner().unwrap()` on a lock is ignored by WL516.
    assert!(!findings.iter().any(|f| f["kind"] == "DemoSpin" && f["rule"] == "WL516"), "{findings:#?}");
    assert!(!findings.iter().any(|f| f["severity"] == "error"), "{findings:#?}");
    assert!(matches!(out.status.code(), Some(0) | Some(1)));

    let dir = std::env::temp_dir().join(format!("weave-lint-rust-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/lib.rs"),
        "impl Compute for X { fn compute(&mut self) { println!(\"no\"); } }\n",
    )
    .unwrap();
    let bad =
        Command::new(env!("CARGO_BIN_EXE_weave-lint-rust")).arg(&dir).arg("--no-clippy").output().unwrap();
    assert_eq!(bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad.stdout).contains("WL511"));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("1 node(s)"));
    std::fs::remove_dir_all(dir).ok();

    let empty = std::env::temp_dir().join(format!("weave-lint-rust-cli-empty-{}", std::process::id()));
    std::fs::create_dir_all(empty.join("src")).unwrap();
    std::fs::write(empty.join("src/lib.rs"), "pub fn helper() {}\n").unwrap();
    let none =
        Command::new(env!("CARGO_BIN_EXE_weave-lint-rust")).arg(&empty).arg("--no-clippy").output().unwrap();
    assert_eq!(none.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&none.stdout).contains("WL509"));
    assert!(String::from_utf8_lossy(&none.stderr).contains("0 node(s)"));
    std::fs::remove_dir_all(empty).ok();
}
