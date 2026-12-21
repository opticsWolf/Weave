// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The control API and the op schema are the frozen revisions the table
//! records: `weave-control 1.0` is `methods.json`, `weave-ops 1.0` is
//! `kinds.json`. A change to either fails here, and is a new revision.
//!
//! `weave-control 1.1-draft` is 1.0's methods and the draft's, in
//! `1.1-draft/methods.json`.
//!
//! `WEAVE_BLESS=1` writes the files instead, for a revision that is still
//! a draft (`weave-contracts` holds a stable revision's digest, so a
//! blessed edit of a frozen one fails there).

use serde_json::{Value as J, json};
use weave_contracts::revisions;
use weave_control::{draft_event_specs, draft_method_specs, method_specs, ops::OP_KINDS};

fn check(contract: &str, minor: u32, file: &str, now: J) {
    let rev = revisions(contract).find(|r| r.major == 1 && r.minor == minor).expect("in the table");
    let path = format!(
        "{}/../weave-contracts/contracts/{contract}/{}/{file}",
        env!("CARGO_MANIFEST_DIR"),
        rev.revision()
    );
    let text = serde_json::to_string_pretty(&now).unwrap() + "\n";
    if std::env::var("WEAVE_BLESS").as_deref() == Ok("1") {
        std::fs::write(&path, &text).unwrap();
        return;
    }
    let frozen: J = serde_json::from_str(rev.file(file).expect("the file")).unwrap();
    assert!(
        frozen == now,
        "{} changed since it was frozen: a new revision, not an edit ({path})",
        rev.name()
    );
}

#[test]
fn the_method_table_is_weave_control_1_0() {
    let methods: Vec<J> = method_specs().iter().map(|m| m.to_json()).collect();
    check("weave-control", 0, "methods.json", json!({"contract": "weave-control 1.0", "methods": methods}));
}

#[test]
fn the_draft_method_table_is_weave_control_1_1_draft() {
    // 1.0's methods, then the draft's: a minor revision only adds.
    let methods: Vec<J> =
        method_specs().iter().chain(draft_method_specs().iter()).map(|m| m.to_json()).collect();
    let events: Vec<J> = draft_event_specs().iter().map(|e| e.to_json()).collect();
    check(
        "weave-control",
        1,
        "methods.json",
        json!({"contract": "weave-control 1.1-draft", "methods": methods, "events": events}),
    );
}

#[test]
fn the_op_kinds_are_weave_ops_1_0() {
    check("weave-ops", 0, "kinds.json", json!({"contract": "weave-ops 1.0", "kinds": OP_KINDS}));
}

#[test]
fn the_server_names_the_revision_the_table_calls_current() {
    let current = weave_contracts::current("weave-control").unwrap();
    assert_eq!(format!("{} {}", weave_control::CONTRACT, weave_control::REVISION), current.name());
}
