// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A view against the controls of its node.

use serde_json::Value as J;

use crate::model::{Problem, UseKind, View};

/// Kinds that hold a value a person edits.
const DISPLAYS: &[&str] = &["display", "progress"];
const LAYOUT: &[&str] = &["separator", "heading", "dynamic"];

/// What is wrong between control *owner*'s *view* and the node's *controls*
/// (the declaration's rows): a binding to nothing or to the wrong kind, a
/// control owned twice, a box typed into twice, an owned value never shown.
pub fn check(view: &View, owner: &str, controls: &[J]) -> Vec<Problem> {
    let mut out = Vec::new();
    let named = |name: &str| controls.iter().find(|c| c["name"].as_str() == Some(name));
    let mut add = |rule, fatal, path: &str, message: String| {
        out.push(Problem { rule, fatal, path: path.to_string(), message });
    };

    for u in &view.uses {
        let Some(row) = named(&u.name) else {
            add("WL132", true, &u.path, format!("the node has no control {:?}", u.name));
            continue;
        };
        let kind = row["kind"].as_str().unwrap_or_default();
        let wants = match u.kind {
            UseKind::Read | UseKind::Set => {
                let bad = if u.kind == UseKind::Set { DISPLAYS.contains(&kind) } else { false };
                (bad || LAYOUT.contains(&kind) || kind == "action").then_some("a control with a value")
            }
            UseKind::Number => (!matches!(kind, "float" | "int")).then_some("a float or int"),
            UseKind::Bool => (kind != "bool").then_some("a bool"),
            UseKind::Choice => (kind != "choice").then_some("a choice"),
            UseKind::Text => (kind != "text").then_some("a text"),
            UseKind::Points => (kind != "table").then_some("a table"),
            UseKind::Press => (kind != "action").then_some("an action"),
            UseKind::Field => {
                (kind.starts_with("x-") || LAYOUT.contains(&kind)).then_some("an ordinary control")
            }
        };
        if let Some(wants) = wants {
            add("WL132", true, &u.path, format!("{:?} is a {kind}, and this needs {wants}", u.name));
        }
    }

    // Two boxes for one text or number would share a cursor.
    let types = |name: &str| {
        named(name).is_some_and(|c| {
            matches!(
                c["kind"].as_str(),
                Some("float" | "int" | "text" | "path" | "code" | "markdown" | "list")
            )
        })
    };
    for (i, u) in view.uses.iter().enumerate().filter(|(_, u)| u.typed && types(&u.name)) {
        if view.uses[..i].iter().any(|o| o.typed && o.name == u.name) {
            add("WL135", true, &u.path, format!("{:?} is typed into twice in this view", u.name));
        }
    }

    for name in owned(controls, owner) {
        let path = "owns";
        if name == owner {
            add("WL133", true, path, "a component cannot own itself".into());
            continue;
        }
        let Some(row) = named(&name) else {
            add("WL133", true, path, format!("the node has no control {name:?}"));
            continue;
        };
        // The first component that names a control has it.
        let first = controls.iter().find(|c| owned_by(c).contains(&name)).and_then(|c| c["name"].as_str());
        if first != Some(owner) {
            let by = first.unwrap_or_default();
            add("WL133", true, path, format!("{name:?} already belongs to {by:?}"));
        }
        let kind = row["kind"].as_str().unwrap_or_default();
        let shown = if DISPLAYS.contains(&kind) {
            view.uses.iter().any(|u| u.name == name)
        } else {
            view.edits(&name)
        };
        if !shown {
            add("WL134", false, path, format!("{name:?} is not in the view, so it keeps its own row"));
        }
    }
    out
}

fn owned_by(row: &J) -> Vec<String> {
    let names = row["owns"].as_array().map(Vec::as_slice).unwrap_or_default();
    names.iter().filter_map(J::as_str).map(str::to_string).collect()
}

/// The controls control *owner* owns.
fn owned(controls: &[J], owner: &str) -> Vec<String> {
    controls.iter().find(|c| c["name"].as_str() == Some(owner)).map(owned_by).unwrap_or_default()
}
