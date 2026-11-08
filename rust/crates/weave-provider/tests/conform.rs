// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The conformance lint (tier 2): each rule caught on a component built to
//! break it, a clean kind kept clean, and the sandbox's file grant.

mod common;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use common::cguest::{build_c_guest, zig};
use common::*;
use weave_lint::Severity;
use weave_provider::conform::{conform_set, Options};

fn conform_wasm() -> Option<PathBuf> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| {
        zig()?;
        let out = scratch("conform").join("conform.wasm");
        build_c_guest(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/guests/conform.c"), 1, &out);
        Some(out)
    })
    .clone()
}

const KINDS: &[&str] = &["CBurn", "CFile", "CHog", "COk", "CRandom", "CTyped", "CWrong"];

fn rules_of(found: &[weave_lint::Finding], kind: &str) -> Vec<String> {
    let mut r: Vec<String> = found
        .iter()
        .filter(|f| f.kind == kind && f.severity != Severity::Info)
        .map(|f| f.rule.clone())
        .collect();
    r.sort();
    r.dedup();
    r
}

fn drafts() -> weave_contracts::Policy {
    weave_contracts::Policy { drafts: true }
}

#[test]
fn each_rule_is_caught_and_a_clean_kind_stays_clean() {
    let Some(wasm) = conform_wasm() else { return eprintln!("skipped: no zig") };
    let set = write_set(&scratch("conform-set"), "ct", "wasm", &wasm, "weave-node 1.1", KINDS);
    let opts = Options { memory: 32 << 20, fuel: Some(150_000_000), ..Options::default() };
    let found = conform_set(&set, None, &opts, drafts()).unwrap();
    for l in weave_provider::conform::lines(&found) {
        eprintln!("{l}");
    }
    assert_eq!(rules_of(&found, "COk"), Vec::<String>::new());
    assert!(found.iter().any(|f| f.kind == "COk" && f.rule == "WL210"), "its cost is reported");
    assert_eq!(rules_of(&found, "CWrong"), ["WL201"]);
    assert_eq!(rules_of(&found, "CTyped"), ["WL202"]);
    assert_eq!(rules_of(&found, "CRandom"), ["WL204"]);
    assert_eq!(rules_of(&found, "CHog"), ["WL206"]);
    assert_eq!(rules_of(&found, "CBurn"), ["WL207"]);
    let wrong = found.iter().find(|f| f.kind == "CWrong" && f.rule == "WL201").unwrap();
    assert!(wrong.message.contains("6.0") && wrong.message.contains("4.0"), "{}", wrong.message);
    assert!(found.iter().all(|f| f.plugin == "ct" && !f.location.is_empty()));

    // Without a fuel budget, the wall-clock one stops the burner instead,
    // and a cancelled WASM evaluation always stops (the host's deadline).
    let opts = Options { fuel: None, time: Duration::from_millis(300), ..Options::default() };
    let found = conform_set(&set, Some("ct.kernels"), &opts, drafts()).unwrap();
    assert_eq!(rules_of(&found, "CBurn"), ["WL205"]);
    assert!(!found.iter().any(|f| f.rule == "WL208"));
}

#[test]
fn a_native_kernel_that_ignores_cancellation_is_reported() {
    let set = write_set(&scratch("conform-lib"), "demo", "native", &demo_library(), "weave-node 1.1", DEMO_KINDS);
    let opts = Options { runs: 2, cancel_after: Duration::from_millis(30), cancel_grace: Duration::from_millis(30), ..Options::default() };
    let found = conform_set(&set, None, &opts, drafts()).unwrap();
    for l in weave_provider::conform::lines(&found) {
        eprintln!("{l}");
    }
    assert_eq!(rules_of(&found, "DemoGain"), Vec::<String>::new(), "its example holds");
    let spin = rules_of(&found, "DemoSpin");
    assert!(spin.contains(&"WL208".to_string()), "{spin:?}");
    assert!(found.iter().any(|f| f.kind == "DemoCounter" && f.rule == "WL211"));
    assert!(found.iter().any(|f| f.rule == "WL209" && f.severity == Severity::Info), "a library is not sandboxed");
}

#[test]
fn a_component_sees_the_files_its_set_was_granted_and_no_others() {
    let Some(wasm) = conform_wasm() else { return eprintln!("skipped: no zig") };
    let project = scratch("project");
    std::fs::write(project.join("probe.txt"), "here").unwrap();
    for (granted, expect) in [(false, false), (true, true)] {
        let root = scratch("grant");
        let set = write_set(&root, "ct", "wasm", &wasm, "weave-node 1.1", KINDS);
        if granted {
            let m = std::fs::read_to_string(set.join("weave-plugin.toml")).unwrap();
            std::fs::write(set.join("weave-plugin.toml"), m.replace("threads = true", "threads = true\nfs = [\"$PROJECT\"]")).unwrap();
        }
        let mut host = host();
        let mut c = weave_provider::Components::default();
        c.project = Some(project.clone());
        let report = host.load(&[root], &mut c, &mut weave_plugin::Always(true));
        assert_eq!(report.get("ct").unwrap().outcome, weave_plugin::Outcome::Loaded, "{:?}", report.summary());
        let mut doc = Doc::new(&c.registry);
        let f = doc.add("CFile");
        assert_eq!(doc.request(&f, "found"), weave_core::Value::Bool(expect), "granted: {granted}");
    }
}

#[test]
fn the_cli_reports_and_exits_by_severity() {
    let Some(wasm) = conform_wasm() else { return eprintln!("skipped: no zig") };
    let set = write_set(&scratch("conform-cli"), "ct", "wasm", &wasm, "weave-node 1.1", KINDS);
    let exe = env!("CARGO_BIN_EXE_weave-conform");
    let out = std::process::Command::new(exe)
        .arg(&set)
        .args(["--drafts", "--json", "--memory-mb", "32", "--fuel", "150000000"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", String::from_utf8_lossy(&out.stderr));
    let j: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(j["tier"], 2);
    assert!(j["findings"].as_array().unwrap().iter().any(|f| f["rule"] == "WL201"));
    let none = std::process::Command::new(exe).output().unwrap();
    assert_eq!(none.status.code(), Some(2));
}
