// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `--legacy`: the window on a Qt canvas host of its own
//! (`python -m weave.control serve --canvas`), for Qt node classes.
//!
//! Needs a Python with PySide6, `weave_rs` and Weave (`$WEAVE_PYTHON`, else
//! `python`); without one the test says so and does nothing.

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use serde_json::json;
use weave_gpui::legacy::{HostOptions, QtHost};
use weave_gpui::WeaveWindow;
use weave_view::{Client, LineClient};

/// The checkout's root, where `python -m weave.control` finds this Weave.
fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().expect("the checkout")
}

fn python() -> Option<std::ffi::OsString> {
    let python = HostOptions::python_from(None);
    let ok = Command::new(&python)
        .current_dir(repo())
        .args(["-c", "import PySide6.QtWidgets, weave_rs, weave.control"])
        .output()
        .is_ok_and(|o| o.status.success());
    if !ok {
        eprintln!("skipped: {} cannot import PySide6, weave_rs and weave (set WEAVE_PYTHON)", python.to_string_lossy());
    }
    ok.then_some(python)
}

#[test]
fn the_window_opens_qt_node_classes_on_a_canvas_host_of_its_own() {
    let Some(python) = python() else { return };
    let mut host = QtHost::start(&HostOptions { python, dir: Some(repo()), ..HostOptions::default() }).expect("the host listens");
    let mut client = LineClient::connect(&host.addr).expect("connects");

    // Its kinds are the canvas's node classes.
    let kinds = client.call("graph.kinds", json!({})).unwrap();
    let names: Vec<String> = kinds["kinds"]
        .as_array()
        .or(kinds.as_array())
        .into_iter()
        .flatten()
        .filter_map(|k| k["kind"].as_str().or(k.as_str()).map(String::from))
        .collect();
    assert!(names.iter().any(|k| k == "PythonArithmeticNode"), "a Qt node class among {} kinds", names.len());

    // A session with one opens in the window, which reads it from the host.
    client.call("node.add", json!({"kind": "PythonArithmeticNode", "pos": [10, 20]})).unwrap();
    let text = client.call("session.save", json!({})).unwrap()["text"].as_str().unwrap().to_string();
    client.call("session.load", json!({"text": text})).unwrap();
    let window = WeaveWindow::open(Box::new(client)).expect("the window reads the host's graph");
    let nodes: Vec<String> = window.canvas.graph.nodes.values().map(|n| n.kind.clone()).collect();
    assert_eq!(nodes, ["PythonArithmeticNode"]);

    // The window gone, the host stops by itself.
    drop(window);
    assert!(host.wait_exit(Duration::from_secs(15)), "the host stops once its last client has gone");
}
