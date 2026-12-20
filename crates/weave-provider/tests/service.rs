// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

mod common;

use common::{host, load, scratch, Doc};
use std::path::Path;
use weave_core::Value;
use weave_plugin::{Always, Outcome};

fn manifest() -> &'static str {
    r#"
format = "weave-plugin 1.2"
[plugin]
publisher = "fixture"
id = "m5"
version = "1.0.0"
weave = ">=0.1, <0.2"
[[component]]
id = "m5.kernels"
provider = "process"
path = "service.js"
contract = "weave-node 1.4"
mode = "service"
args = ['--literal $HOME "with spaces"']
nodes = ["M5Counter", "M5Second"]
"#
}

fn fixture(root: &Path) {
    let set = root.join("m5");
    std::fs::create_dir(&set).unwrap();
    std::fs::write(set.join("service.js"), include_str!("fixtures/m5-service.js")).unwrap();
    std::fs::write(set.join("weave-plugin.toml"), manifest()).unwrap();
}

fn set_dirty(doc: &mut Doc, uid: &str) {
    let id = doc.id(uid);
    doc.engine.lock().unwrap().set_dirty(id);
}

#[test]
fn service_arguments_are_literal_process_arguments() {
    let (manifest, findings) = weave_plugin::manifest::parse(manifest(), weave_contracts::Policy::default());
    assert!(findings.is_empty(), "{findings:?}");
    let component = manifest.unwrap().components.remove(0);
    assert!(component.service);
    assert_eq!(component.args, [r#"--literal $HOME "with spaces""#]);
}

#[test]
fn service_restarts_and_unloaded_nodes_reattach_to_the_new_process() {
    let root = scratch("m5-service");
    fixture(&root);
    let mut plugin_host = host();
    let (mut components, report) = load(&mut plugin_host, std::slice::from_ref(&root));
    assert_eq!(report.get("fixture/m5").unwrap().outcome, Outcome::Loaded, "{report:?}");
    let mut doc = Doc::new(&components.registry);
    components.attach(doc.engine.clone());
    let first = doc.add("M5Counter");
    let second = doc.add("M5Second");
    let pid = doc.request(&first, "pid");
    assert!(matches!(pid, Value::Int(_)));
    assert_eq!(doc.request(&second, "pid"), pid);
    assert_eq!(doc.request(&first, "arg"), Value::str(r#"--literal $HOME "with spaces""#));
    assert_eq!(doc.request(&second, "count"), Value::Int(1));

    let id = doc.id(&first);
    let state = Value::from_json(&serde_json::json!({"api":1,"state":"crash"}));
    doc.engine.lock().unwrap().node_mut(id).unwrap().set_kernel_state(&state);
    set_dirty(&mut doc, &first);
    doc.request(&first, "pid");
    assert!(doc.error(&first).unwrap().contains("restarting"));

    set_dirty(&mut doc, &second);
    assert_ne!(doc.request(&second, "pid"), pid);
    assert_eq!(doc.request(&second, "count"), Value::Int(2), "restart restores saved state");

    plugin_host.unload("fixture/m5");
    components.forget("fixture/m5");
    set_dirty(&mut doc, &second);
    doc.request(&second, "pid");
    let error = doc.error(&second).unwrap();
    assert!(error.contains("fixture/m5") && error.contains("load"), "{error}");

    let report = plugin_host.load(&[root], &mut components, &mut Always(true));
    assert_eq!(report.get("fixture/m5").unwrap().outcome, Outcome::Loaded, "{report:?}");
    assert_eq!(doc.request(&second, "count"), Value::Int(3), "load reattaches the existing node");
}
