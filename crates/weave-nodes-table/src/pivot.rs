// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Pivot node: turn unique values of one column into new columns populated
//! from a value column, with an optional aggregation calculation.

use weave_core::kernels::Entry;
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};

use crate::group::AggKind;
use crate::reshape::{DEFAULT_MAX_PIVOT_CELLS, DEFAULT_MAX_PIVOT_COLS, pivot};
use crate::table_node::{
    cancel_flag, column_list, int_param_clamped, map_calc_err, plural, str_param, take_table_input,
};
use crate::{entry, out};

const MAX_LIMIT_COLS: i64 = 100_000;
const MAX_LIMIT_CELLS: i64 = 100_000_000;

fn parse_agg(raw: &str) -> Result<Option<AggKind>, KernelError> {
    match raw {
        "" | "none" => Ok(None),
        "count" => Ok(Some(AggKind::Count)),
        "count_distinct" => Ok(Some(AggKind::CountDistinct)),
        "sum" => Ok(Some(AggKind::Sum)),
        "mean" => Ok(Some(AggKind::Mean)),
        "median" => Ok(Some(AggKind::Median)),
        "min" => Ok(Some(AggKind::Min)),
        "max" => Ok(Some(AggKind::Max)),
        "first" => Ok(Some(AggKind::First)),
        "last" => Ok(Some(AggKind::Last)),
        "std" => Ok(Some(AggKind::Std)),
        "join_text" => Ok(Some(AggKind::JoinText)),
        other => Err(KernelError::new(format!("Unknown calculation {other:?}."))),
    }
}

/// Pivot a table: rows stay grouped by `stay_columns`, unique values of
/// `column_names` become new columns, and cells come from `values`.
#[derive(Default)]
pub struct Pivot;

impl Kernel for Pivot {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let Some(table) =
            take_table_input(inputs, "table", &["stay_columns", "column_names", "values"], ctx)?
        else {
            return Ok(KernelOutput::Map(ValueMap::new()));
        };

        let stay = column_list(inputs.get("stay_columns"), "Rows (stay as columns)")?;
        let col_names = str_param(inputs, "column_names");
        let values = str_param(inputs, "values");

        if col_names.is_empty() && values.is_empty() {
            ctx.display("status", Value::str("Choose new columns and values"));
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        if col_names.is_empty() {
            ctx.display("status", Value::str("Choose the column with the new names"));
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        if values.is_empty() {
            ctx.display("status", Value::str("Choose a value column"));
            return Ok(KernelOutput::Map(ValueMap::new()));
        }

        let agg = parse_agg(&str_param(inputs, "calculation"))?;
        let separator = str_param(inputs, "separator");
        let max_new_cols = int_param_clamped(
            inputs,
            "max_new_cols",
            1,
            MAX_LIMIT_COLS,
            DEFAULT_MAX_PIVOT_COLS as i64,
            "Maximum new columns",
        )? as usize;
        let max_cells = int_param_clamped(
            inputs,
            "max_cells",
            1,
            MAX_LIMIT_CELLS,
            DEFAULT_MAX_PIVOT_CELLS as i64,
            "Maximum cells",
        )? as usize;

        let stay_refs: Vec<&str> = stay.iter().map(String::as_str).collect();
        let result = pivot(
            &table,
            &stay_refs,
            &col_names,
            &values,
            agg,
            &separator,
            max_new_cols,
            max_cells,
            &cancel_flag(ctx),
        )
        .map_err(map_calc_err)?;

        ctx.display(
            "status",
            Value::str(format!(
                "{} · {}",
                plural(result.height(), "row", "rows"),
                plural(result.width(), "column", "columns")
            )),
        );
        out([("table", result.into_value())])
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    vec![entry::<Pivot>("Pivot")]
}
