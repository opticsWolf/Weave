// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Group node: group rows by zero or more columns and compute up to eight
//! aggregations using [`crate::group::group_by`].

use std::sync::Arc;

use serde_json::{Value as Json, json};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Shape, Ui};
use weave_core::value::{Value, ValueMap};

use crate::group::{Agg, AggKind, group_by};
use crate::table_node::{clamped_count, column_list, str_param, take_table_input};
use crate::{declaration, entry, out};

pub const GROUP_MIN: i64 = 1;
pub const GROUP_MAX: i64 = 8;
pub const GROUP_INITIAL: i64 = 1;

fn parse_agg_kind(raw: &str, result_num: usize) -> Result<AggKind, KernelError> {
    match raw {
        "" | "count" => Ok(AggKind::Count),
        "count_distinct" => Ok(AggKind::CountDistinct),
        "sum" => Ok(AggKind::Sum),
        "mean" => Ok(AggKind::Mean),
        "median" => Ok(AggKind::Median),
        "min" => Ok(AggKind::Min),
        "max" => Ok(AggKind::Max),
        "first" => Ok(AggKind::First),
        "last" => Ok(AggKind::Last),
        "std" => Ok(AggKind::Std),
        "join_text" => Ok(AggKind::JoinText),
        other => Err(KernelError::new(format!("Result {result_num}: unknown calculation {other:?}."))),
    }
}

/// Dynamic structure JSON for `Group`.
pub(crate) fn group_structure(facts: &Json) -> Json {
    let n = facts.get("count").and_then(Json::as_i64).unwrap_or(GROUP_INITIAL).clamp(GROUP_MIN, GROUP_MAX);
    let mut controls = Vec::new();
    for i in 0..n {
        let num = i + 1;
        if i > 0 {
            controls.push(json!({"kind": "separator"}));
        }
        controls.push(json!({
            "kind": "choice",
            "name": format!("agg_{i}"),
            "label": format!("Calculation {num}"),
            "role": "INTERNAL",
            "datatype": "string",
            "default": "count",
            "persisted": true,
            "description": format!("Calculation for result {num}."),
            "options": [
                {"label": "Count", "value": "count", "doc": "Count non-missing cells, or total rows when no column is chosen."},
                {"label": "Count of different values", "value": "count_distinct", "doc": "Count distinct non-missing values."},
                {"label": "Sum", "value": "sum", "doc": "Add values together (error on Integer overflow)."},
                {"label": "Average", "value": "mean", "doc": "Arithmetic mean of non-missing values."},
                {"label": "Median", "value": "median", "doc": "Middle value following sort order."},
                {"label": "Smallest", "value": "min", "doc": "Smallest non-missing value."},
                {"label": "Largest", "value": "max", "doc": "Largest non-missing value (NaN wins for Float)."},
                {"label": "First", "value": "first", "doc": "First row cell in the group, even if missing."},
                {"label": "Last", "value": "last", "doc": "Last row cell in the group, even if missing."},
                {"label": "Standard deviation", "value": "std", "doc": "Sample standard deviation (N - 1); missing for fewer than two values."},
                {"label": "Joined text", "value": "join_text", "doc": "Non-missing cells formatted as text and joined with the separator."}
            ]
        }));
        controls.push(json!({
            "kind": "text",
            "name": format!("col_{i}"),
            "label": format!("Column {num}"),
            "role": "INTERNAL",
            "datatype": "string",
            "default": "",
            "placeholder": "Column (blank = rows for Count)",
            "columns_of": "table",
            "persisted": true,
            "description": format!("Column to calculate for result {num}. For Count, leaving this blank counts all rows in each group.")
        }));
        controls.push(json!({
            "kind": "text",
            "name": format!("sep_{i}"),
            "label": format!("Separator {num}"),
            "role": "INTERNAL",
            "datatype": "string",
            "default": ", ",
            "placeholder": ", ",
            "persisted": true,
            "show_when": {"control": format!("agg_{i}"), "values": ["join_text"]},
            "description": format!("Text placed between values when joining text in result {num}.")
        }));
        controls.push(json!({
            "kind": "text",
            "name": format!("name_{i}"),
            "label": format!("Result name {num}"),
            "role": "INTERNAL",
            "datatype": "string",
            "default": "",
            "placeholder": "Automatic name",
            "persisted": true,
            "description": format!("Name for result column {num}. When blank, a readable name such as \"sum of price\" is used. Duplicate names get a number suffix.")
        }));
    }
    json!({"inputs": [], "outputs": [], "controls": controls})
}

struct GroupHooks;
impl Hooks for GroupHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        Ok(Value::from_json(&json!({
            "count": clamped_count(values, "count", GROUP_MIN, GROUP_MAX, GROUP_INITIAL)
        })))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        weave_stdlib::shape(&declaration("Group"), &group_structure(&facts.to_json().unwrap_or(Json::Null)))
    }
}

/// Group rows by chosen columns and compute up to eight aggregations.
#[derive(Default)]
pub struct Group;

impl Kernel for Group {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let count = clamped_count(inputs, "count", GROUP_MIN, GROUP_MAX, GROUP_INITIAL) as usize;
        let mut col_controls = Vec::with_capacity(1 + count);
        col_controls.push("group_by".to_string());
        for i in 0..count {
            col_controls.push(format!("col_{i}"));
        }

        let Some(table) = take_table_input(inputs, "table", &col_controls, ctx)? else {
            return Ok(KernelOutput::Map(ValueMap::new()));
        };

        let by_owned = column_list(inputs.get("group_by"), "Group by")?;
        let by_refs: Vec<&str> = by_owned.iter().map(String::as_str).collect();

        let mut aggs = Vec::with_capacity(count);
        let mut notes = Vec::new();
        for i in 0..count {
            let num = i + 1;
            let kind = parse_agg_kind(&str_param(inputs, &format!("agg_{i}")), num)?;
            let col_name = str_param(inputs, &format!("col_{i}"));
            if col_name.is_empty() && kind != AggKind::Count {
                notes.push(format!("Result {num} has no column yet"));
                continue;
            }
            let out_name = str_param(inputs, &format!("name_{i}"));
            let sep = match inputs.get(&format!("sep_{i}")) {
                None | Some(Value::None) => ", ".to_string(),
                _ => str_param(inputs, &format!("sep_{i}")),
            };
            aggs.push(Agg {
                column: (!col_name.is_empty()).then_some(col_name),
                kind,
                name: (!out_name.is_empty()).then_some(out_name),
                separator: sep,
            });
        }

        let rows_in = table.height();
        let cancelled = || ctx.is_cancelled();
        let result = group_by(&table, &by_refs, &aggs, &cancelled).map_err(KernelError::new)?;
        // A 0-column Table reports height() == 0, even though empty group-by forms 1 logical group.
        let groups_out = if by_refs.is_empty() { 1 } else { result.height() };

        let mut details = Vec::new();
        if by_refs.is_empty() {
            details.push("no column to group by".to_string());
        }
        if aggs.is_empty() {
            details.push("no complete results".to_string());
        }
        details.extend(notes);

        let group_word = if groups_out == 1 { "group" } else { "groups" };
        let status = if details.is_empty() {
            format!("{rows_in} rows in · {groups_out} {group_word}")
        } else {
            format!("{rows_in} rows in · {groups_out} {group_word} ({})", details.join("; "))
        };
        ctx.display("status", Value::str(status));
        out([("table", result.into_value())])
    }

    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(GroupHooks))
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    let mut e = entry::<Group>("Group");
    let facts = json!({"count": GROUP_INITIAL});
    let s = weave_stdlib::shape(&declaration("Group"), &group_structure(&facts))
        .expect("initial Group shape builds");
    e.spec.inputs = s.inputs;
    e.spec.outputs = s.outputs;
    e.spec.params = s.params;
    e.spec.facts = Value::from_json(&facts);
    vec![e]
}
