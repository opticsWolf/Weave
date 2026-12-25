// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The lab's declarations are what the linter wants, but for the one node
//! that is there to be wrong.

use weave_core::declaration::Declaration;
use weave_lint::{Options, Severity, lint};

#[test]
fn every_view_is_fine_but_the_broken_one() {
    let mut seen = 0;
    for raw in component_lab::WEAVE_NODES.declarations() {
        let decl: Declaration = serde_json_from(raw);
        let found: Vec<_> = lint(&decl, &Options::default())
            .into_iter()
            .filter(|f| f.severity != Severity::Info)
            .map(|f| f.rule)
            .collect();
        let component = decl.controls.iter().filter(|c| c.view.is_some()).count();
        assert!(component > 0, "{} has no component", decl.kind);
        if decl.kind == "LabBroken" {
            assert_eq!(found, ["WL131"], "{}", decl.kind);
        } else {
            assert!(found.is_empty(), "{}: {found:?}", decl.kind);
        }
        seen += 1;
    }
    assert_eq!(seen, 9);
}

fn serde_json_from(raw: weave_node::Json) -> Declaration {
    weave_node::serde_json::from_value(raw).expect("a declaration")
}
