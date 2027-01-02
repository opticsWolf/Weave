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
weave = ">=0.3, <0.4"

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

fn ok(c: &mut Control, s: &mut NativeSession, method: &str, params: J) -> J {
    c.call(s, method, &params).unwrap_or_else(|e| panic!("{method}: {e}"))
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

/// A service that is told once at load and again after a reload (new
/// process) keeps the typed-answer capability after its in-memory flag is
/// gone. The window sets native surfaces before loading, as the app does.
#[test]
fn a_reloaded_agent_service_is_told_again_that_the_window_shows_typed_answers() {
    let root = std::env::temp_dir().join(format!("weave-native-ui-announce-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let path = root.join("agent");
    std::fs::create_dir_all(&path).unwrap();
    let record = root.join("announcements.log");
    let record_text = record.display().to_string().replace('\\', "/");
    let worker = path.join("worker.js");
    std::fs::write(&worker, SCRIPT).unwrap();
    let manifest = format!(
        r#"
format = "weave-plugin 1.2"
[plugin]
publisher = "fixture"
id = "agent"
rpc = "agent"
version = "1.0.0"
weave = ">=0.3, <0.4"

[ui]
contract = "weave-agent-ui/1"
surfaces = ["transcript", "composer", "decisions"]

[[component]]
id = "agent.kernels"
provider = "process"
path = "worker.js"
contract = "weave-node 2.0"
mode = "service"
args = ["--rpc-only", "--record={record_text}"]
"#
    );
    std::fs::write(path.join("weave-plugin.toml"), manifest).unwrap();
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
    let mut c = Control::new().with_drafts(true);
    let report = ok(&mut c, &mut session, "plugins.load", json!({}));
    assert_eq!(report["loaded"], json!(["fixture/agent"]), "{report}");
    let announcements = || -> Vec<J> {
        std::fs::read_to_string(&record)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<J>(line).ok())
            .collect()
    };
    let wait_lines = |count: usize| -> Vec<J> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        loop {
            let lines = announcements();
            if lines.len() >= count {
                return lines;
            }
            assert!(std::time::Instant::now() < deadline, "only {lines:?}");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };
    let first = wait_lines(1);
    assert_eq!(first[0]["method"], "agent.decision.list");
    assert_eq!(first[0]["params"], json!({"typed_answers": true}));
    let first_pid = first[0]["pid"].as_u64().expect("a pid");

    std::fs::write(&worker, format!("{SCRIPT}\n// rebuilt\n")).unwrap();
    let reloaded = ok(
        &mut c,
        &mut session,
        "plugins.reload",
        json!({"set": "fixture/agent", "component": "agent.kernels"}),
    );
    assert_eq!(reloaded["reports"][0]["outcome"], "loaded", "{reloaded}");
    let second = wait_lines(2);
    assert_eq!(second[1]["method"], "agent.decision.list");
    assert_eq!(second[1]["params"], json!({"typed_answers": true}));
    assert_ne!(second[1]["pid"].as_u64(), Some(first_pid), "the reloaded child announces again");
    let _ = std::fs::remove_dir_all(&root);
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
