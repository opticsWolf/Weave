// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Missing Values node: fill missing cells with a value, neighbor, or
//! average, or drop rows with missing cells.

use weave_core::kernels::Entry;
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};

use crate::change_column_type::parse_decimal;
use crate::clean::{MissingAction, handle_missing};
use crate::table_node::{
    cancel_flag, column_list, format_skipped_names, map_calc_err, plural, str_param, take_table_input,
};
use crate::{entry, out};

/// Fill missing cells or drop rows containing missing cells. `NaN` is never
/// treated as missing.
#[derive(Default)]
pub struct MissingValues;

impl Kernel for MissingValues {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let Some(table) = take_table_input(inputs, "table", &["columns"], ctx)? else {
            return Ok(KernelOutput::Map(ValueMap::new()));
        };

        let cols = column_list(inputs.get("columns"), "Columns")?;
        let action_raw = str_param(inputs, "action");
        let is_drop = matches!(action_raw.as_str(), "drop_any" | "drop_all");
        let action = match action_raw.as_str() {
            "" | "fill_value" => MissingAction::FillValue {
                text: str_param(inputs, "value"),
                decimal: parse_decimal(&str_param(inputs, "decimal"))?,
            },
            "fill_above" => MissingAction::FillAbove,
            "fill_below" => MissingAction::FillBelow,
            "fill_mean" => MissingAction::FillMean,
            "drop_any" => MissingAction::DropAny,
            "drop_all" => MissingAction::DropAll,
            other => return Err(KernelError::new(format!("Unknown action {other:?}."))),
        };

        let refs: Vec<&str> = cols.iter().map(String::as_str).collect();
        let result = handle_missing(&table, &refs, &action, &cancel_flag(ctx)).map_err(map_calc_err)?;

        let mut status = if is_drop {
            if result.changed == 0 {
                format!("No rows dropped ({} kept)", plural(result.table.height(), "row", "rows"))
            } else {
                format!(
                    "{} dropped ({} kept)",
                    plural(result.changed, "row", "rows"),
                    plural(result.table.height(), "row", "rows")
                )
            }
        } else if result.changed == 0 {
            "No cells filled".into()
        } else {
            format!("{} filled", plural(result.changed, "cell", "cells"))
        };

        if !result.skipped.is_empty() {
            let names = format_skipped_names(&result.skipped);
            status.push_str(&format!(" · skipped: {names}"));
        }

        ctx.display("status", Value::str(status));
        out([("table", result.table.into_value())])
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    vec![entry::<MissingValues>("MissingValues")]
}
