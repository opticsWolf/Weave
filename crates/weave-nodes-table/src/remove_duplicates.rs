// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Remove Duplicates node: keep the first, last, or no copy of repeated
//! rows using the shared Group key rules.

use weave_core::kernels::Entry;
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};

use crate::clean::{KeepDuplicate, remove_duplicates};
use crate::table_node::{cancel_flag, column_list, map_calc_err, plural, str_param, take_table_input};
use crate::{entry, out};

/// Remove duplicate rows by the chosen columns (all columns when empty).
#[derive(Default)]
pub struct RemoveDuplicates;

impl Kernel for RemoveDuplicates {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let Some(table) = take_table_input(inputs, "table", &["columns"], ctx)? else {
            return Ok(KernelOutput::Map(ValueMap::new()));
        };

        let cols = column_list(inputs.get("columns"), "Columns")?;
        let keep = match str_param(inputs, "keep").as_str() {
            "" | "first" => KeepDuplicate::First,
            "last" => KeepDuplicate::Last,
            "none" => KeepDuplicate::None,
            other => {
                return Err(KernelError::new(format!(
                    "Unknown keep choice {other:?}; expected \"first\", \"last\", or \"none\"."
                )));
            }
        };

        let refs: Vec<&str> = cols.iter().map(String::as_str).collect();
        let result = remove_duplicates(&table, &refs, keep, &cancel_flag(ctx)).map_err(map_calc_err)?;
        let status = if result.removed == 0 {
            format!("No duplicate rows found ({})", plural(result.table.height(), "row", "rows"))
        } else {
            format!(
                "{} removed ({} kept)",
                plural(result.removed, "row", "rows"),
                plural(result.table.height(), "row", "rows")
            )
        };
        ctx.display("status", Value::str(status));
        out([("table", result.table.into_value())])
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    vec![entry::<RemoveDuplicates>("RemoveDuplicates")]
}
