// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Describe Table node: one summary row per column with counts, range, and
//! numeric statistics.

use weave_core::kernels::Entry;
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};

use crate::describe::describe;
use crate::table_node::{cancel_flag, map_calc_err, plural, take_table_input};
use crate::{entry, out};

/// Describe every column of a table (type, counts, missing, NaN, distinct
/// values, smallest, largest, average, median, and standard deviation).
#[derive(Default)]
pub struct DescribeTable;

impl Kernel for DescribeTable {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let no_controls: [&str; 0] = [];
        let Some(table) = take_table_input(inputs, "table", &no_controls, ctx)? else {
            return Ok(KernelOutput::Map(ValueMap::new()));
        };

        let summary = describe(&table, &cancel_flag(ctx)).map_err(map_calc_err)?;
        ctx.display(
            "status",
            Value::str(format!(
                "{} · {}",
                plural(table.width(), "column", "columns"),
                plural(table.height(), "row", "rows")
            )),
        );
        out([("table", summary.into_value())])
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    vec![entry::<DescribeTable>("DescribeTable")]
}
