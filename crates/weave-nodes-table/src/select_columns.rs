// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Select Columns node: keep or remove columns and reorder them.

use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::table::{Table, publish_columns};
use weave_core::value::{Value, ValueMap};
use weave_stdlib::py;

use crate::{borrowed_or_converted_table, entry, out};

/// Extract column names from a `list` parameter, preserving order.
fn column_list(value: Option<&Value>) -> Result<Vec<String>, KernelError> {
    match value {
        None | Some(Value::None) => Ok(Vec::new()),
        Some(Value::List(items)) => {
            let mut names = Vec::with_capacity(items.len());
            for item in items.iter() {
                let s = match item {
                    Value::Str(s) => s.to_string(),
                    other => {
                        return Err(KernelError::new(format!(
                            "Columns must be a list of column names, got {}.",
                            py::type_with_article(other)
                        )));
                    }
                };
                names.push(s);
            }
            Ok(names)
        }
        Some(other) => Err(KernelError::new(format!(
            "Columns must be a list of column names, got {}.",
            py::type_with_article(other)
        ))),
    }
}

/// Select or remove columns from a table. Keeping also reorders columns to
/// match the chosen list order.
#[derive(Default)]
pub struct SelectColumns;

impl Kernel for SelectColumns {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let table = match inputs.get("table") {
            None | Some(Value::None) => {
                publish_columns(ctx, &["columns"], None);
                ctx.display("status", Value::str("Waiting for a table"));
                return Ok(KernelOutput::Map(ValueMap::new()));
            }
            Some(v) => match borrowed_or_converted_table(v) {
                Some(t) => t,
                None => {
                    publish_columns(ctx, &["columns"], None);
                    return Err(KernelError::new(format!(
                        "Input must be a table, got {}.",
                        py::type_with_article(v)
                    )));
                }
            },
        };

        // Always publish columns before validating settings so errors still refresh the UI.
        publish_columns(ctx, &["columns"], Some(&table));

        let mode = match inputs.get("mode") {
            None | Some(Value::None) => "keep",
            Some(Value::Str(s)) => match s.as_ref() {
                "keep" => "keep",
                "remove" => "remove",
                other => {
                    return Err(KernelError::new(format!(
                        "Unknown mode {other:?}; expected \"keep\" or \"remove\"."
                    )));
                }
            },
            Some(other) => {
                return Err(KernelError::new(format!(
                    "Mode must be text (\"keep\" or \"remove\"), got {}.",
                    py::type_with_article(other)
                )));
            }
        };

        let chosen = column_list(inputs.get("columns"))?;
        let rows = table.height();
        let total_cols = table.width();

        if chosen.is_empty() {
            let status = if mode == "keep" {
                format!("{rows} rows · all {total_cols} columns kept (no columns selected)")
            } else {
                format!("{rows} rows · all {total_cols} columns kept (none removed)")
            };
            ctx.display("status", Value::str(status));
            return out([("table", table.into_owned().into_value())]);
        }

        let refs: Vec<&str> = chosen.iter().map(String::as_str).collect();
        let result: Table = if mode == "keep" {
            table.select_columns(&refs).map_err(KernelError::new)?
        } else {
            table.drop_columns(&refs).map_err(KernelError::new)?
        };

        let out_cols = result.width();
        let status = if mode == "keep" {
            format!("{rows} rows · {out_cols} of {total_cols} columns kept")
        } else {
            let removed = total_cols.saturating_sub(out_cols);
            format!("{rows} rows · {removed} of {total_cols} columns removed ({out_cols} left)")
        };
        ctx.display("status", Value::str(status));
        out([("table", result.into_value())])
    }
}

pub(crate) fn entries() -> Vec<weave_core::kernels::Entry> {
    vec![entry::<SelectColumns>("SelectColumns")]
}
