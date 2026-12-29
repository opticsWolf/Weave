// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Transpose Table node: rows become columns and columns become rows.

use weave_core::kernels::Entry;
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::value::ValueMap;

use crate::reshape::{DEFAULT_MAX_PIVOT_COLS, transpose};
use crate::table_node::{cancel_flag, int_param_clamped, map_calc_err, plural, str_param, take_table_input};
use crate::{entry, out};

const MAX_LIMIT_COLS: i64 = 100_000;

/// Swap the rows and columns of a table.
#[derive(Default)]
pub struct TransposeTable;

impl Kernel for TransposeTable {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let Some(table) = take_table_input(inputs, "table", &["names_from"], ctx)? else {
            return Ok(KernelOutput::Map(ValueMap::new()));
        };
        let names_from = str_param(inputs, "names_from");
        let name_column = str_param(inputs, "name_column");
        let name_column = if name_column.trim().is_empty() { "name" } else { name_column.as_str() };
        let mixed_as_text = match str_param(inputs, "mixed").as_str() {
            "" | "text" => true,
            "error" => false,
            other => return Err(KernelError::new(format!("Unknown choice {other:?} for Mixed types."))),
        };
        let max_columns = int_param_clamped(
            inputs,
            "max_columns",
            1,
            MAX_LIMIT_COLS,
            DEFAULT_MAX_PIVOT_COLS as i64,
            "Maximum columns",
        )? as usize;

        let names_from = (!names_from.is_empty()).then_some(names_from.as_str());
        let done = transpose(&table, names_from, name_column, mixed_as_text, max_columns, &cancel_flag(ctx))
            .map_err(map_calc_err)?;
        let (rows, columns) = (done.table.height(), done.table.width());
        let note = if done.as_text { " · mixed types became text" } else { "" };
        ctx.display(
            "status",
            format!("{} · {}{note}", plural(rows, "row", "rows"), plural(columns, "column", "columns")),
        );
        out([("table", done.table.into_value())])
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    vec![entry::<TransposeTable>("TransposeTable")]
}
