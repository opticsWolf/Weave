// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Unpivot node: melt selected columns into `(name, value)` rows while
//! keeping the chosen stay columns.

use weave_core::kernels::Entry;
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};

use crate::reshape::{DEFAULT_MAX_UNPIVOT_ROWS, unpivot};
use crate::table_node::{
    cancel_flag, column_list, int_param_clamped, map_calc_err, plural, str_param, take_table_input,
};
use crate::{entry, out};

const MAX_LIMIT_ROWS: i64 = 100_000_000;

/// Unpivot (melt) a table into long form.
#[derive(Default)]
pub struct Unpivot;

impl Kernel for Unpivot {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let Some(table) = take_table_input(inputs, "table", &["stay_columns", "value_columns"], ctx)? else {
            return Ok(KernelOutput::Map(ValueMap::new()));
        };

        let stay = column_list(inputs.get("stay_columns"), "Columns that stay")?;
        let values = column_list(inputs.get("value_columns"), "Columns to turn into rows")?;
        let name_col_raw = str_param(inputs, "name_column");
        let name_col = if name_col_raw.trim().is_empty() { "name" } else { name_col_raw.as_str() };
        let value_col_raw = str_param(inputs, "value_column");
        let value_col = if value_col_raw.trim().is_empty() { "value" } else { value_col_raw.as_str() };
        let max_rows = int_param_clamped(
            inputs,
            "max_rows",
            1,
            MAX_LIMIT_ROWS,
            DEFAULT_MAX_UNPIVOT_ROWS as i64,
            "Maximum rows",
        )? as usize;

        let stay_refs: Vec<&str> = stay.iter().map(String::as_str).collect();
        let val_refs: Vec<&str> = values.iter().map(String::as_str).collect();
        let rows_in = table.height();
        let result = unpivot(&table, &stay_refs, &val_refs, name_col, value_col, max_rows, &cancel_flag(ctx))
            .map_err(map_calc_err)?;

        ctx.display(
            "status",
            Value::str(format!("{} (from {rows_in})", plural(result.height(), "row", "rows"))),
        );
        out([("table", result.into_value())])
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    vec![entry::<Unpivot>("Unpivot")]
}
