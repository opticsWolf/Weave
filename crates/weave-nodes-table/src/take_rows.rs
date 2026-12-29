// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Take Rows node: keep the first, last, range (1-based inclusive), every
//! n-th, or deterministic random subset of rows.

use weave_core::kernels::Entry;
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};

use crate::reshape::{TakeMode, take_rows};
use crate::table_node::{cancel_flag, int_param_clamped, map_calc_err, plural, str_param, take_table_input};
use crate::{entry, out};

const MAX_COUNT: i64 = 100_000_000;
const MAX_SEED: i64 = 9_007_199_254_740_991;

/// Take a subset of rows from a table in their original row order.
#[derive(Default)]
pub struct TakeRows;

impl Kernel for TakeRows {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let no_controls: [&str; 0] = [];
        let Some(table) = take_table_input(inputs, "table", &no_controls, ctx)? else {
            return Ok(KernelOutput::Map(ValueMap::new()));
        };

        let mode = match str_param(inputs, "mode").as_str() {
            "" | "first" => {
                let n = int_param_clamped(inputs, "count", 0, MAX_COUNT, 10, "Rows")?;
                TakeMode::First(n as usize)
            }
            "last" => {
                let n = int_param_clamped(inputs, "count", 0, MAX_COUNT, 10, "Rows")?;
                TakeMode::Last(n as usize)
            }
            "range" => {
                let start = int_param_clamped(inputs, "start", 1, MAX_COUNT, 1, "Start row")?;
                let end = int_param_clamped(inputs, "end", 1, MAX_COUNT, 10, "End row")?;
                TakeMode::Range { start: start as usize, end: end as usize }
            }
            "every_nth" => {
                let step = int_param_clamped(inputs, "step", 1, MAX_COUNT, 2, "Step")?;
                TakeMode::EveryNth(step as usize)
            }
            "random" => {
                let n = int_param_clamped(inputs, "count", 0, MAX_COUNT, 10, "Rows")?;
                let seed = int_param_clamped(inputs, "seed", 0, MAX_SEED, 0, "Seed")?;
                TakeMode::Random { count: n as usize, seed: seed as u64 }
            }
            other => {
                return Err(KernelError::new(format!(
                    "Unknown mode {other:?}; expected \"first\", \"last\", \"range\", \"every_nth\", or \"random\"."
                )));
            }
        };

        let rows_in = table.height();
        let result = take_rows(&table, mode, &cancel_flag(ctx)).map_err(map_calc_err)?;
        let rows_out = result.height();
        ctx.display(
            "status",
            Value::str(format!(
                "{} in · {} out",
                plural(rows_in, "row", "rows"),
                plural(rows_out, "row", "rows")
            )),
        );
        out([("table", result.into_value())])
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    vec![entry::<TakeRows>("TakeRows")]
}
