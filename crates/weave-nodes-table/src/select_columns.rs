// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Select Columns node: keep or remove columns and reorder them.

use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::table::Table;
use weave_core::value::{Value, ValueMap};
use weave_stdlib::py;

use crate::table_node::{column_list, plural, take_table_input};
use crate::{entry, out};

/// Select or remove columns from a table. Keeping also reorders columns to
/// match the chosen list order.
#[derive(Default)]
pub struct SelectColumns;

impl Kernel for SelectColumns {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let Some(table) = take_table_input(inputs, "table", &["columns"], ctx)? else {
            return Ok(KernelOutput::Map(ValueMap::new()));
        };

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

        let chosen = column_list(inputs.get("columns"), "Columns")?;
        let rows = table.height();
        let total_cols = table.width();

        if chosen.is_empty() {
            let rows_t = plural(rows, "row", "rows");
            let cols_t = plural(total_cols, "col", "cols");
            let status = if mode == "keep" {
                format!("All {cols_t} ({rows_t})")
            } else {
                format!("All {cols_t} kept ({rows_t})")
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
        let rows_t = plural(rows, "row", "rows");
        let status = if mode == "keep" {
            format!("{out_cols} of {total_cols} cols ({rows_t})")
        } else {
            let removed = total_cols.saturating_sub(out_cols);
            format!("{removed} of {total_cols} cols removed ({rows_t})")
        };
        ctx.display("status", Value::str(status));
        out([("table", result.into_value())])
    }
}

pub(crate) fn entries() -> Vec<weave_core::kernels::Entry> {
    vec![entry::<SelectColumns>("SelectColumns")]
}
