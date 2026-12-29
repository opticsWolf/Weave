// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Sort Rows node: stable multi-column sort (up to four columns) following
//! `docs/TABLES_PLAN.md` section 2 via `Column::cmp_rows`.

use std::cmp::Ordering;
use std::sync::Arc;

use serde_json::{Value as Json, json};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Shape, Ui};
use weave_core::table::publish_columns;
use weave_core::value::{Value, ValueMap};
use weave_stdlib::py;

use crate::{borrowed_or_converted_table, declaration, entry, out};

pub const SORT_MIN: i64 = 1;
pub const SORT_MAX: i64 = 4;
pub const SORT_INITIAL: i64 = 1;

/// Dynamic structure JSON for `SortRows`.
pub(crate) fn sort_structure(facts: &Json) -> Json {
    let n = facts.get("count").and_then(Json::as_i64).unwrap_or(SORT_INITIAL).clamp(SORT_MIN, SORT_MAX);
    let mut controls = Vec::new();
    for i in 0..n {
        let num = i + 1;
        if i > 0 {
            controls.push(json!({"kind": "separator"}));
        }
        controls.push(json!({
            "kind": "text",
            "name": format!("col_{i}"),
            "label": format!("Column {num}"),
            "role": "INTERNAL",
            "datatype": "string",
            "default": "",
            "columns_of": "table",
            "persisted": true,
            "description": format!("Column to sort by (priority {num}).")
        }));
        controls.push(json!({
            "kind": "choice",
            "name": format!("dir_{i}"),
            "label": format!("Order {num}"),
            "role": "INTERNAL",
            "datatype": "string",
            "default": "asc",
            "persisted": true,
            "description": format!("Sort direction for column {num}."),
            "options": [
                {"label": "Ascending (small to large)", "value": "asc", "doc": "Sort from smallest to largest; missing cells come last."},
                {"label": "Descending (large to small)", "value": "desc", "doc": "Sort from largest to smallest; missing cells come last."}
            ]
        }));
    }
    json!({"inputs": [], "outputs": [], "controls": controls})
}

fn clamp_count(value: Option<&Value>) -> i64 {
    let raw = match value {
        Some(Value::Int(i)) => *i,
        Some(Value::Float(f)) => *f as i64,
        _ => SORT_INITIAL,
    };
    raw.clamp(SORT_MIN, SORT_MAX)
}

struct SortHooks;
impl Hooks for SortHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        Ok(Value::from_json(&json!({"count": clamp_count(values.get("count"))})))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        weave_stdlib::shape(&declaration("SortRows"), &sort_structure(&facts.to_json().unwrap_or(Json::Null)))
    }
}

fn str_param(inputs: &ValueMap, name: &str) -> String {
    match inputs.get(name) {
        None | Some(Value::None) => String::new(),
        Some(Value::Str(s)) => s.to_string(),
        Some(other) => py::str(other),
    }
}

/// Sort table rows stably by up to four columns. Missing cells always sort
/// last; NaN sorts after all finite/infinite numbers; `-0.0` equals `+0.0`.
#[derive(Default)]
pub struct SortRows;

impl Kernel for SortRows {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let count = clamp_count(inputs.get("count")) as usize;
        let col_controls: Vec<String> = (0..count).map(|i| format!("col_{i}")).collect();

        let table = match inputs.get("table") {
            None | Some(Value::None) => {
                publish_columns(ctx, &col_controls, None);
                ctx.display("status", Value::str("Waiting for a table"));
                return Ok(KernelOutput::Map(ValueMap::new()));
            }
            Some(v) => match borrowed_or_converted_table(v) {
                Some(t) => t,
                None => {
                    publish_columns(ctx, &col_controls, None);
                    return Err(KernelError::new(format!(
                        "Input must be a table, got {}.",
                        py::type_with_article(v)
                    )));
                }
            },
        };

        // Publish columns before validating settings so errors still update the UI.
        publish_columns(ctx, &col_controls, Some(&table));

        let ignore_case = matches!(inputs.get("ignore_case"), Some(Value::Bool(true)));
        let mut keys = Vec::with_capacity(count);
        let mut ignored = 0usize;
        for i in 0..count {
            let name = str_param(inputs, &format!("col_{i}"));
            if name.trim().is_empty() {
                ignored += 1;
                continue;
            }
            let dir = str_param(inputs, &format!("dir_{i}"));
            let descending = match dir.as_str() {
                "" | "asc" => false,
                "desc" => true,
                other => {
                    return Err(KernelError::new(format!(
                        "Sort {num}: unknown direction {other:?}; expected \"asc\" or \"desc\".",
                        num = i + 1
                    )));
                }
            };
            let idx = table.column_index(&name).map_err(KernelError::new)?;
            keys.push((idx, descending));
        }

        let rows = table.height();
        if keys.is_empty() {
            let status = if ignored == 1 {
                format!("{rows} rows in · {rows} rows out (no sort column selected)")
            } else {
                format!("{rows} rows in · {rows} rows out ({ignored} empty sort slots ignored)")
            };
            ctx.display("status", Value::str(status));
            return out([("table", table.into_owned().into_value())]);
        }

        if ctx.is_cancelled() {
            return Err(KernelError::cancelled("Cancelled"));
        }

        let cols = table.columns();
        let mut indices: Vec<usize> = (0..rows).collect();
        // Rust's slice::sort_by is stable, keeping equal rows in original order.
        if keys.len() == 1 {
            let (col_idx, desc) = keys[0];
            let col = &cols[col_idx];
            indices.sort_by(|&a, &b| col.cmp_rows(a, b, desc, ignore_case));
        } else {
            indices.sort_by(|&a, &b| {
                for &(col_idx, desc) in &keys {
                    let ord = cols[col_idx].cmp_rows(a, b, desc, ignore_case);
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                Ordering::Equal
            });
        }

        if ctx.is_cancelled() {
            return Err(KernelError::cancelled("Cancelled"));
        }

        let sorted = table.take_rows(&indices).map_err(KernelError::new)?;
        let status = match ignored {
            0 => format!("{rows} rows in · {} rows out", sorted.height()),
            1 => format!("{rows} rows in · {} rows out (1 empty slot ignored)", sorted.height()),
            k => format!("{rows} rows in · {} rows out ({k} empty slots ignored)", sorted.height()),
        };
        ctx.display("status", Value::str(status));
        out([("table", sorted.into_value())])
    }

    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(SortHooks))
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    let mut e = entry::<SortRows>("SortRows");
    let facts = json!({"count": SORT_INITIAL});
    let s = weave_stdlib::shape(&declaration("SortRows"), &sort_structure(&facts))
        .expect("initial SortRows shape builds");
    e.spec.inputs = s.inputs;
    e.spec.outputs = s.outputs;
    e.spec.params = s.params;
    e.spec.facts = Value::from_json(&facts);
    vec![e]
}
