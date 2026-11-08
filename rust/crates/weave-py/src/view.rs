// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The toolkit-free front end's pure parts (`weave-view`), for the
//! parity tests that hold them to the Qt renderer and Python's groups.

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use serde_json::Value as J;
use weave_view::form::Form;
use weave_view::group::{build_spec, Bounds, Member};

fn parse(text: &str, what: &str) -> PyResult<J> {
    serde_json::from_str(text).map_err(|e| PyValueError::new_err(format!("{what}: not JSON: {e}")))
}

/// What `weave-view` builds for control-schema *rows* (JSON text): one
/// record per row, as `Form::render_json` gives it (JSON text).
#[pyfunction]
pub fn view_form(rows: &str) -> PyResult<String> {
    let rows = parse(rows, "rows")?;
    let rows = rows.as_array().ok_or_else(|| PyValueError::new_err("rows must be a list"))?;
    Ok(Form::from_rows(rows).render_json().to_string())
}

/// The `show_when` rules of *rows*, as `[[trigger, [[value, [names]]]]]`.
#[pyfunction]
pub fn view_form_rules(rows: &str) -> PyResult<String> {
    let rows = parse(rows, "rows")?;
    let rows = rows.as_array().ok_or_else(|| PyValueError::new_err("rows must be a list"))?;
    let rules: Vec<J> = Form::from_rows(rows)
        .rules()
        .into_iter()
        .map(|(t, m)| {
            serde_json::json!([t, m.into_iter().map(|(v, n)| serde_json::json!([v, n])).collect::<Vec<_>>()])
        })
        .collect();
    Ok(J::Array(rules).to_string())
}

/// A new group's spec (`GroupSpec.to_dict()` as JSON text). *members* is
/// `[{"uid", "rect": [x, y, w, h], "title", "ports": [[name, is_output]]}]`,
/// *wires* `[[src, output, dst, input]]`.
#[pyfunction]
#[pyo3(signature = (uuid, members, wires, header_color_index=None))]
pub fn view_group_spec(
    uuid: &str,
    members: &str,
    wires: &str,
    header_color_index: Option<i64>,
) -> PyResult<String> {
    let members = parse(members, "members")?;
    let wires = parse(wires, "wires")?;
    let members: Vec<Member> = members
        .as_array()
        .ok_or_else(|| PyValueError::new_err("members must be a list"))?
        .iter()
        .map(|m| {
            let r = |i: usize| m["rect"][i].as_f64().unwrap_or(0.0);
            Member {
                uid: m["uid"].as_str().unwrap_or_default().to_string(),
                bounds: Bounds { x: r(0), y: r(1), w: r(2), h: r(3) },
                title: m["title"].as_str().unwrap_or_default().to_string(),
                ports: m["ports"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|p| (p[0].as_str().unwrap_or_default().to_string(), p[1].as_bool().unwrap_or(false)))
                    .collect(),
            }
        })
        .collect();
    let wires: Vec<(String, String, String, String)> = wires
        .as_array()
        .into_iter()
        .flatten()
        .map(|w| {
            let s = |i: usize| w[i].as_str().unwrap_or_default().to_string();
            (s(0), s(1), s(2), s(3))
        })
        .collect();
    build_spec(uuid, &members, &wires, header_color_index)
        .map(|j| j.to_string())
        .map_err(PyValueError::new_err)
}
