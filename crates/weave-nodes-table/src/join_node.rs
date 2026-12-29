// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Join Tables node: join two tables on one to four column pairs using
//! [`crate::join::join_tables`].

use std::sync::Arc;

use serde_json::{Value as Json, json};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Shape, Ui};
use weave_core::value::{Value, ValueMap};

use crate::join::{DEFAULT_MAX_JOIN_ROWS, JoinKind, join_tables};
use crate::table_node::{clamped_count, str_param, take_table_port};
use crate::{declaration, entry, out};

pub const JOIN_MIN: i64 = 1;
pub const JOIN_MAX: i64 = 4;
pub const JOIN_INITIAL: i64 = 1;

fn parse_join_kind(raw: &str) -> Result<JoinKind, KernelError> {
    match raw {
        "" | "inner" => Ok(JoinKind::Inner),
        "left" => Ok(JoinKind::Left),
        "right" => Ok(JoinKind::Right),
        "full" => Ok(JoinKind::Full),
        "anti" => Ok(JoinKind::Anti),
        other => Err(KernelError::new(format!("Unknown join kind {other:?}."))),
    }
}

/// Dynamic structure JSON for `JoinTables`.
pub(crate) fn join_structure(facts: &Json) -> Json {
    let n = facts.get("count").and_then(Json::as_i64).unwrap_or(JOIN_INITIAL).clamp(JOIN_MIN, JOIN_MAX);
    let mut controls = Vec::new();
    for i in 0..n {
        let num = i + 1;
        if i > 0 {
            controls.push(json!({"kind": "separator"}));
        }
        controls.push(json!({
            "kind": "text",
            "name": format!("left_{i}"),
            "label": format!("Left column {num}"),
            "role": "INTERNAL",
            "datatype": "string",
            "default": "",
            "columns_of": "left",
            "persisted": true,
            "description": format!("Column from the left table for matching pair {num}.")
        }));
        controls.push(json!({
            "kind": "text",
            "name": format!("right_{i}"),
            "label": format!("Right column {num}"),
            "role": "INTERNAL",
            "datatype": "string",
            "default": "",
            "placeholder": "Same as left",
            "columns_of": "right",
            "persisted": true,
            "description": format!("Column from the right table for matching pair {num}. Leave empty to match the same column name as on the left.")
        }));
    }
    json!({"inputs": [], "outputs": [], "controls": controls})
}

struct JoinHooks;
impl Hooks for JoinHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        Ok(Value::from_json(&json!({
            "count": clamped_count(values, "count", JOIN_MIN, JOIN_MAX, JOIN_INITIAL)
        })))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        weave_stdlib::shape(
            &declaration("JoinTables"),
            &join_structure(&facts.to_json().unwrap_or(Json::Null)),
        )
    }
}

/// Join two tables on up to four pairs of matching columns.
#[derive(Default)]
pub struct JoinTables;

impl Kernel for JoinTables {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let count = clamped_count(inputs, "count", JOIN_MIN, JOIN_MAX, JOIN_INITIAL) as usize;
        let left_controls: Vec<String> = (0..count).map(|i| format!("left_{i}")).collect();
        let right_controls: Vec<String> = (0..count).map(|i| format!("right_{i}")).collect();

        // Publish columns for both sides before validating settings or failing on either input.
        let left_res = take_table_port(inputs, "left", &left_controls, ctx);
        let right_res = take_table_port(inputs, "right", &right_controls, ctx);
        let left_opt = left_res?;
        let right_opt = right_res?;

        let (Some(left), Some(right)) = (left_opt, right_opt) else {
            let msg = match (inputs.get("left"), inputs.get("right")) {
                (None | Some(Value::None), None | Some(Value::None)) => "Waiting for left and right tables",
                (None | Some(Value::None), _) => "Waiting for the left table",
                _ => "Waiting for the right table",
            };
            ctx.display("status", Value::str(msg));
            return Ok(KernelOutput::Map(ValueMap::new()));
        };

        let kind = parse_join_kind(&str_param(inputs, "kind"))?;
        let suffix = match inputs.get("suffix") {
            None | Some(Value::None) => "_right".to_string(),
            _ => str_param(inputs, "suffix"),
        };
        let max_rows = match inputs.get("max_rows") {
            None | Some(Value::None) => DEFAULT_MAX_JOIN_ROWS,
            Some(Value::Int(i)) if *i >= 1 => *i as usize,
            Some(Value::Int(i)) => {
                return Err(KernelError::new(format!("Largest result must be at least 1, got {i}.")));
            }
            Some(other) => {
                return Err(KernelError::new(format!(
                    "Largest result must be a whole number, got {}.",
                    weave_stdlib::py::type_with_article(other)
                )));
            }
        };

        let mut pairs: Vec<(String, String)> = Vec::with_capacity(count);
        let mut notes = Vec::new();
        for i in 0..count {
            let num = i + 1;
            let l_name = str_param(inputs, &format!("left_{i}"));
            if l_name.is_empty() {
                notes.push(format!("Pair {num} has no left column yet"));
                continue;
            }
            let r_raw = str_param(inputs, &format!("right_{i}"));
            let r_name = if r_raw.is_empty() { l_name.clone() } else { r_raw };
            pairs.push((l_name, r_name));
        }

        if pairs.is_empty() {
            return Err(KernelError::new("Choose at least one pair of columns to match."));
        }

        let key_refs: Vec<(&str, &str)> = pairs.iter().map(|(l, r)| (l.as_str(), r.as_str())).collect();
        let cancelled = || ctx.is_cancelled();
        let res = join_tables(&left, &right, &key_refs, kind, &suffix, max_rows, &cancelled)
            .map_err(KernelError::new)?;

        let rows_out = res.table.height();
        let mut details = Vec::new();
        if res.left_matched == 0 && res.right_matched == 0 && left.height() > 0 && right.height() > 0 {
            details.push("no rows matched".to_string());
        }
        details.extend(notes);

        let base = format!(
            "{} left ({} matched), {} right ({} matched) · {rows_out} rows out",
            left.height(),
            res.left_matched,
            right.height(),
            res.right_matched
        );
        let status = if details.is_empty() { base } else { format!("{base} ({})", details.join("; ")) };
        ctx.display("status", Value::str(status));
        out([("table", res.table.into_value())])
    }

    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(JoinHooks))
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    let mut e = entry::<JoinTables>("JoinTables");
    let facts = json!({"count": JOIN_INITIAL});
    let s = weave_stdlib::shape(&declaration("JoinTables"), &join_structure(&facts))
        .expect("initial JoinTables shape builds");
    e.spec.inputs = s.inputs;
    e.spec.outputs = s.outputs;
    e.spec.params = s.params;
    e.spec.facts = Value::from_json(&facts);
    vec![e]
}
