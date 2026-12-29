// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-lint-rust`: tier 3 for a Rust kernel crate.
//!
//! ```text
//! weave-lint-rust CRATE_DIR... [--plugin ID] [--json] [--no-clippy] [--deny RULE] [--node-trait NAME] [--target-dir DIR]
//! ```
//!
//! Weave's rules over each crate's source, then Clippy's findings (unless
//! `--no-clippy`), with one summary across all given folders. Lines as
//! `location: severity rule [kind]: message`, or
//! `{"tier": 3, "findings": [...]}` with `--json`. `--deny RULE` promotes
//! matching findings to errors (repeatable). `--node-trait NAME` treats a
//! custom trait like Weave's `Kernel` (repeatable). Exit status: 0 clean or
//! info only, 1 warnings, 2 errors.

use std::path::PathBuf;

use weave_lint_rust::{Options, clippy, lint_crates_report_with};

fn usage() -> ! {
    eprintln!(
        "usage: weave-lint-rust CRATE_DIR... [--plugin ID] [--json] [--no-clippy] [--deny RULE] [--node-trait NAME] [--target-dir DIR]"
    );
    std::process::exit(2)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut dirs, mut plugin, mut as_json, mut no_clippy, mut target) =
        (Vec::<PathBuf>::new(), String::new(), false, false, None);
    let mut denied: Vec<String> = Vec::new();
    let mut node_traits: Vec<String> = Vec::new();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--plugin" => plugin = args.next().unwrap_or_default(),
            "--json" => as_json = true,
            "--no-clippy" => no_clippy = true,
            "--deny" => {
                if let Some(rule) = args.next() {
                    denied.push(rule);
                }
            }
            "--node-trait" => {
                if let Some(name) = args.next() {
                    node_traits.push(name);
                }
            }
            "--target-dir" => target = args.next().map(PathBuf::from),
            "-h" | "--help" => {
                eprintln!(
                    "usage: weave-lint-rust CRATE_DIR... [--plugin ID] [--json] [--no-clippy] [--deny RULE] [--node-trait NAME] [--target-dir DIR]"
                );
                std::process::exit(0)
            }
            other => dirs.push(PathBuf::from(other)),
        }
    }
    if dirs.is_empty() {
        usage();
    }
    let opts = Options { plugin: plugin.clone(), node_traits };
    let report = lint_crates_report_with(&dirs, &opts);
    let mut found = report.findings;
    for f in &mut found {
        if denied.iter().any(|r| r == &f.rule) {
            f.severity = "error".into();
        }
    }
    if !no_clippy {
        for dir in &dirs {
            match clippy(&dir.join("Cargo.toml"), target.as_deref(), &plugin) {
                Some(more) => found.extend(more),
                None => {
                    eprintln!("weave-lint-rust: cargo clippy is not installed; Weave's rules only");
                    break;
                }
            }
        }
    }
    if as_json {
        let list: Vec<_> = found.iter().map(|f| f.to_json()).collect();
        println!(
            "{}",
            serde_json::json!({
                "tier": 3,
                "nodes": report.nodes,
                "allowed": report.allowed,
                "findings": list
            })
        );
    } else {
        for f in &found {
            let kind = f.kind.as_deref().map(|k| format!(" [{k}]")).unwrap_or_default();
            println!("{}: {} {}{kind}: {}", f.location, f.severity, f.rule, f.message);
        }
        let count = |s: &str| found.iter().filter(|f| f.severity == s).count();
        let allowed_part =
            if report.allowed > 0 { format!(", {} allowed", report.allowed) } else { String::new() };
        eprintln!(
            "weave-lint-rust: {} node(s), {} error(s), {} warning(s), {} note(s){allowed_part}",
            report.nodes,
            count("error"),
            count("warning"),
            count("info")
        );
    }
    let code = if found.iter().any(|f| f.severity == "error") {
        2
    } else if found.iter().any(|f| f.severity == "warning") {
        1
    } else {
        0
    };
    std::process::exit(code)
}
