// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Rename Columns node: rename up to eight columns strictly, allowing swaps
//! and refusing duplicates or empty target names.

use std::sync::Arc;

use serde_json::{Value as Json, json};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Shape, Ui};
use weave_core::value::{Value, ValueMap};

use crate::clean::rename_columns_strict;
use crate::table_node::{clamped_count, plural, str_param, take_table_input};
use crate::{declaration, entry, out};

pub const RENAME_MIN: i64 = 1;
pub const RENAME_MAX: i64 = 8;
pub const RENAME_INITIAL: i64 = 1;

/// Dynamic structure JSON for `RenameColumns`.
pub(crate) fn rename_structure(facts: &Json) -> Json {
    let n = facts.get("count").and_then(Json::as_i64).unwrap_or(RENAME_INITIAL).clamp(RENAME_MIN, RENAME_MAX);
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
            "description": format!("Column to rename in pair {num}.")
        }));
        controls.push(json!({
            "kind": "text",
            "name": format!("new_{i}"),
            "label": format!("New name {num}"),
            "role": "INTERNAL",
            "datatype": "string",
            "default": "",
            "placeholder": "New name",
            "persisted": true,
            "description": format!("New name for column {num}. Leave empty while editing to skip this pair.")
        }));
    }
    json!({"inputs": [], "outputs": [], "controls": controls})
}

struct RenameHooks;
impl Hooks for RenameHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        Ok(Value::from_json(&json!({
            "count": clamped_count(values, "count", RENAME_MIN, RENAME_MAX, RENAME_INITIAL)
        })))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        weave_stdlib::shape(
            &declaration("RenameColumns"),
            &rename_structure(&facts.to_json().unwrap_or(Json::Null)),
        )
    }
}

/// Rename one to eight columns strictly. Swaps are allowed; duplicate names
/// return an error. Pairs without a column or without a new name are skipped
/// as unfinished.
#[derive(Default)]
pub struct RenameColumns;

impl Kernel for RenameColumns {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let count = clamped_count(inputs, "count", RENAME_MIN, RENAME_MAX, RENAME_INITIAL) as usize;
        let col_controls: Vec<String> = (0..count).map(|i| format!("col_{i}")).collect();

        let Some(table) = take_table_input(inputs, "table", &col_controls, ctx)? else {
            return Ok(KernelOutput::Map(ValueMap::new()));
        };

        let mut pairs = Vec::with_capacity(count);
        let mut unfinished = 0usize;
        for i in 0..count {
            let old = str_param(inputs, &format!("col_{i}"));
            let new_name = str_param(inputs, &format!("new_{i}"));
            if old.is_empty() {
                unfinished += 1;
                continue;
            }
            // Validate saved column existence even when the new name is still blank.
            table.column_index(&old).map_err(KernelError::new)?;
            if new_name.trim().is_empty() {
                unfinished += 1;
                continue;
            }
            pairs.push((old, new_name));
        }

        if pairs.is_empty() {
            let status = if unfinished == 1 {
                "No columns renamed (1 unfinished pair ignored)".into()
            } else {
                format!("No columns renamed ({unfinished} unfinished pairs ignored)")
            };
            ctx.display("status", Value::str(status));
            return out([("table", table.into_owned().into_value())]);
        }

        let refs: Vec<(&str, &str)> = pairs.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let renamed = rename_columns_strict(&table, &refs).map_err(KernelError::new)?;
        let done = plural(pairs.len(), "column", "columns");
        let status = match unfinished {
            0 => format!("{done} renamed"),
            1 => format!("{done} renamed (1 unfinished pair ignored)"),
            k => format!("{done} renamed ({k} unfinished pairs ignored)"),
        };
        ctx.display("status", Value::str(status));
        out([("table", renamed.into_value())])
    }

    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(RenameHooks))
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    let mut e = entry::<RenameColumns>("RenameColumns");
    let facts = json!({"count": RENAME_INITIAL});
    let s = weave_stdlib::shape(&declaration("RenameColumns"), &rename_structure(&facts))
        .expect("initial RenameColumns shape builds");
    e.spec.inputs = s.inputs;
    e.spec.outputs = s.outputs;
    e.spec.params = s.params;
    e.spec.facts = Value::from_json(&facts);
    vec![e]
}
