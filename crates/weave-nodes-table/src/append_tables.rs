// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Append Tables node: stack two to eight tables vertically, matching
//! columns by name and preserving visible 1-based table numbers when an input
//! slot is unconnected.

use std::borrow::Cow;
use std::sync::Arc;

use serde_json::{Value as Json, json};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Shape, Ui};
use weave_core::table::Table;
use weave_core::value::{Value, ValueMap};
use weave_stdlib::py;

use crate::reshape::{AppendColumns, SourceColumn, append_tables_numbered};
use crate::table_node::{cancel_flag, clamped_count, map_calc_err, plural, str_param};
use crate::{borrowed_or_converted_table, declaration, entry, out};

pub const APPEND_MIN: i64 = 2;
pub const APPEND_MAX: i64 = 8;
pub const APPEND_INITIAL: i64 = 2;

/// Dynamic structure JSON for `AppendTables`.
pub(crate) fn append_structure(facts: &Json) -> Json {
    let n = facts.get("count").and_then(Json::as_i64).unwrap_or(APPEND_INITIAL).clamp(APPEND_MIN, APPEND_MAX);
    let inputs: Vec<Json> = (0..n)
        .map(|i| {
            let num = i + 1;
            json!({
                "name": format!("table_{i}"),
                "type": "dataframe",
                "required": false,
                "description": format!("Table {num} to append.")
            })
        })
        .collect();
    let controls: Vec<Json> = (0..n)
        .map(|i| {
            let num = i + 1;
            json!({
                "kind": "text",
                "name": format!("name_{i}"),
                "label": format!("Name for table {num}"),
                "role": "INTERNAL",
                "datatype": "string",
                "default": "",
                "placeholder": format!("table_{num}"),
                "persisted": true,
                "show_when": {"control": "source_mode", "values": ["name"]},
                "description": format!("Label written into the source column for rows from table {num}.")
            })
        })
        .collect();
    json!({"inputs": inputs, "outputs": [], "controls": controls})
}

struct AppendHooks;
impl Hooks for AppendHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        Ok(Value::from_json(&json!({
            "count": clamped_count(values, "count", APPEND_MIN, APPEND_MAX, APPEND_INITIAL)
        })))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        weave_stdlib::shape(
            &declaration("AppendTables"),
            &append_structure(&facts.to_json().unwrap_or(Json::Null)),
        )
    }
}

/// Append two to eight tables one below another, matching columns by name.
/// Unconnected inputs are skipped, keeping the visible 1-based input numbers
/// in error messages and the numeric source column.
#[derive(Default)]
pub struct AppendTables;

impl Kernel for AppendTables {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let count = clamped_count(inputs, "count", APPEND_MIN, APPEND_MAX, APPEND_INITIAL) as usize;

        let on_missing = match str_param(inputs, "missing_columns").as_str() {
            "" | "fill" => AppendColumns::FillMissing,
            "error" => AppendColumns::Error,
            "common" => AppendColumns::CommonOnly,
            other => {
                return Err(KernelError::new(format!(
                    "Unknown column handling {other:?}; expected \"fill\", \"error\", or \"common\"."
                )));
            }
        };

        let source_mode = str_param(inputs, "source_mode");
        let source_name_raw = str_param(inputs, "source_column");
        let source_name =
            if source_name_raw.trim().is_empty() { "source".to_string() } else { source_name_raw };

        let mut connected: Vec<(usize, Cow<'_, Table>)> = Vec::with_capacity(count);
        let mut table_labels: Vec<String> = Vec::with_capacity(count);

        for i in 0..count {
            let port = format!("table_{i}");
            let num = i + 1;
            match inputs.get(&port) {
                None | Some(Value::None) => continue,
                Some(v) => {
                    let tbl = borrowed_or_converted_table(v).ok_or_else(|| {
                        KernelError::new(format!(
                            "Table {num} must be a table, got {}.",
                            py::type_with_article(v)
                        ))
                    })?;
                    let label = str_param(inputs, &format!("name_{i}"));
                    table_labels.push(if label.trim().is_empty() { format!("table_{num}") } else { label });
                    connected.push((num, tbl));
                }
            }
        }

        if connected.is_empty() {
            ctx.display("status", Value::str("Waiting for a table"));
            return Ok(KernelOutput::Map(ValueMap::new()));
        }

        let source_col = match source_mode.as_str() {
            "" | "off" => None,
            "number" => Some(SourceColumn::Number(source_name)),
            "name" => Some(SourceColumn::Name { column: source_name, names: table_labels }),
            other => {
                return Err(KernelError::new(format!(
                    "Unknown source column mode {other:?}; expected \"off\", \"number\", or \"name\"."
                )));
            }
        };

        let refs: Vec<(usize, &Table)> = connected.iter().map(|(n, t)| (*n, t.as_ref())).collect();
        let result = append_tables_numbered(&refs, on_missing, source_col.as_ref(), &cancel_flag(ctx))
            .map_err(map_calc_err)?;

        ctx.display(
            "status",
            Value::str(format!(
                "Appended {} · {}",
                plural(connected.len(), "table", "tables"),
                plural(result.height(), "row", "rows")
            )),
        );
        out([("table", result.into_value())])
    }

    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(AppendHooks))
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    let mut e = entry::<AppendTables>("AppendTables");
    let facts = json!({"count": APPEND_INITIAL});
    let s = weave_stdlib::shape(&declaration("AppendTables"), &append_structure(&facts))
        .expect("initial AppendTables shape builds");
    e.spec.inputs = s.inputs;
    e.spec.outputs = s.outputs;
    e.spec.params = s.params;
    e.spec.facts = Value::from_json(&facts);
    vec![e]
}
