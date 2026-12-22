// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A front end that draws the `weave-agent-ui/1` surfaces tells the plugin
//! host so (`Session::set_native_ui`): those surfaces are then not reported
//! as fallbacks (WL328), and an unknown surface still gets a named line.

#![cfg(feature = "plugins")]

use serde_json::{Value as J, json};
use std::path::{Path, PathBuf};
use weave_control::native::NativeSession;
use weave_control::{Control, Session};

const SCRIPT: &str = include_str!("../../weave-provider/tests/fixtures/m5-service.js");

fn agent_set(root: &Path) {
    let path = root.join("agent");
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("worker.js"), SCRIPT).unwrap();
    let manifest = r#"
format = "weave-plugin 1.2"
[plugin]
publisher = "fixture"
id = "agent"
rpc = "agent"
version = "1.0.0"
weave = ">=0.2, <0.3"

[ui]
contract = "weave-agent-ui/1"
surfaces = ["transcript", "composer", "new_panel"]

[[component]]
id = "agent.kernels"
provider = "process"
path = "worker.js"
contract = "weave-node 2.0"
mode = "service"
args = ["--rpc-only"]
"#;
    std::fs::write(path.join("weave-plugin.toml"), manifest).unwrap();
}

fn root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("weave-native-ui-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    agent_set(&root);
    root
}

/// Every WL328 message in a `plugins.load` answer.
fn fallbacks(report: &J) -> Vec<String> {
    fn walk(value: &J, out: &mut Vec<String>) {
        match value {
            J::Object(map) => {
                if map.get("rule").and_then(J::as_str) == Some("WL328") {
                    out.push(map.get("message").and_then(J::as_str).unwrap_or_default().to_string());
                }
                map.values().for_each(|v| walk(v, out));
            }
            J::Array(items) => items.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(report, &mut out);
    out
}

fn load(session: &mut NativeSession) -> J {
    let mut control = Control::new().with_drafts(true);
    control
        .call(session, "plugins.load", &json!({}))
        .unwrap_or_else(|e| panic!("plugins.load: {}", e.message))
}

#[test]
fn native_agent_surfaces_are_not_fallbacks_and_an_unknown_one_is_named() {
    let root = root("known");
    let mut session = NativeSession::with_plugins_policy(
        vec![root.clone()],
        None,
        true,
        None,
        weave_contracts::Policy { drafts: true },
        |_| {},
    )
    .unwrap();
    let native: Vec<String> = ["transcript", "composer", "decisions", "run_queue", "agent_body", "controls"]
        .map(String::from)
        .to_vec();
    session.set_native_ui(&native, &[]);
    let report = load(&mut session);
    assert_eq!(report["loaded"], json!(["fixture/agent"]), "{report}");
    let lines = fallbacks(&report);
    assert_eq!(lines.len(), 1, "only the unknown surface falls back: {lines:?}");
    assert!(lines[0].contains("\"new_panel\""), "{}", lines[0]);
    assert!(lines[0].contains("defines no such surface"), "{}", lines[0]);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn without_native_surfaces_every_declared_surface_falls_back() {
    let root = root("none");
    let mut session = NativeSession::with_plugins_policy(
        vec![root.clone()],
        None,
        true,
        None,
        weave_contracts::Policy { drafts: true },
        |_| {},
    )
    .unwrap();
    let report = load(&mut session);
    let lines = fallbacks(&report);
    for surface in ["\"transcript\"", "\"composer\"", "\"new_panel\""] {
        assert!(lines.iter().any(|l| l.contains(surface)), "{surface} in {lines:?}");
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn draft_ui_contract_is_refused_without_drafts_policy() {
    let root = root("no-drafts");
    let mut session = NativeSession::with_plugins_policy(
        vec![root.clone()],
        None,
        true,
        None,
        weave_contracts::Policy::default(),
        |_| {},
    )
    .unwrap();
    let report = load(&mut session);
    assert_eq!(report["loaded"], json!([]), "{report}");
    let text = report.to_string();
    assert!(text.contains("WL402"), "expected WL402 draft refusal: {report}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn bundled_plugin_allowlist_verifies_digests_and_rejects_tampering() {
    let root = root("bundled-pin");
    let set_dir = root.join("agent");
    let (manifest_sha, tree_sha) = weave_control::native::hash_plugin_dir(&set_dir, true).unwrap();
    let pinned = [("fixture/agent", "agent", manifest_sha.as_str(), tree_sha.as_str())];

    // Valid directory passes and loads under grant_new=false with the allowlist.
    let mut session = NativeSession::with_plugins_policy(
        vec![root.clone()],
        None,
        false,
        None,
        weave_contracts::Policy { drafts: true },
        |_| {},
    )
    .unwrap();
    session.allow_verified_plugins(&root, &pinned).unwrap();
    let report = load(&mut session);
    assert_eq!(report["loaded"], json!(["fixture/agent"]), "{report}");

    // Extra unexpected entry is refused.
    let extra = root.join("evil");
    std::fs::create_dir_all(&extra).unwrap();
    std::fs::write(extra.join("weave-plugin.toml"), "format = \"weave-plugin 1.2\"\n").unwrap();
    let err = weave_control::native::verify_bundled_plugins(&root, &pinned).unwrap_err();
    assert!(err.contains("unexpected entry `evil`"), "{err}");
    std::fs::remove_dir_all(&extra).unwrap();

    // Tampered artifact file is refused.
    std::fs::write(set_dir.join("worker.js"), "// tampered\n").unwrap();
    let err = weave_control::native::verify_bundled_plugins(&root, &pinned).unwrap_err();
    assert!(err.contains("contents digest mismatch"), "{err}");

    // Tampered manifest is refused.
    std::fs::write(set_dir.join("weave-plugin.toml"), "# tampered\n").unwrap();
    let err = weave_control::native::verify_bundled_plugins(&root, &pinned).unwrap_err();
    assert!(err.contains("manifest digest mismatch"), "{err}");

    // Missing expected directory is refused.
    std::fs::remove_dir_all(&set_dir).unwrap();
    let err = weave_control::native::verify_bundled_plugins(&root, &pinned).unwrap_err();
    assert!(err.contains("missing bundled plugin set"), "{err}");

    let _ = std::fs::remove_dir_all(root);
}
