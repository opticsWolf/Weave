// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Calculate Column node: compute a new column (or replace an existing one
//! in place) using a formula over each row of the input table.

use std::sync::Arc;

use weave_core::kernels::Entry;
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::table::Table;
use weave_core::value::{Value, ValueMap};

use crate::formula::eval_formula;
use crate::table_node::{cancel_flag, str_param, take_table_input};
use crate::{entry, out};

/// Compute a calculated column from a row-wise formula.
#[derive(Default)]
pub struct CalculateColumn;

impl Kernel for CalculateColumn {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let Some(table) = take_table_input(inputs, "table", &["formula"], ctx)? else {
            return Ok(KernelOutput::Map(ValueMap::new()));
        };

        let name = str_param(inputs, "name");
        let name = name.trim();
        let formula = str_param(inputs, "formula");
        let formula_trimmed = formula.trim();

        match (name.is_empty(), formula_trimmed.is_empty()) {
            (true, true) => {
                ctx.display("status", Value::str("Enter a name and formula"));
                return out([("table", table.into_owned().into_value())]);
            }
            (true, false) => {
                ctx.display("status", Value::str("Enter a column name"));
                return out([("table", table.into_owned().into_value())]);
            }
            (false, true) => {
                ctx.display("status", Value::str("Enter a formula"));
                return out([("table", table.into_owned().into_value())]);
            }
            (false, false) => {}
        }

        let (col, col_type) = {
            let cancelled = cancel_flag(ctx);
            eval_formula(formula_trimmed, &table, &cancelled).map_err(|e| KernelError::new(e.message))?
        };

        let mut names = table.names().to_vec();
        let mut columns = table.columns().to_vec();
        let status = if let Some(idx) = names.iter().position(|n| n == name) {
            columns[idx] = Arc::new(col);
            format!("Replaced {name} ({})", col_type.label())
        } else {
            names.push(name.to_string());
            columns.push(Arc::new(col));
            format!("Added {name} ({})", col_type.label())
        };

        let result = Table::from_columns(names, columns).map_err(KernelError::new)?;
        ctx.display("status", Value::str(status));
        out([("table", result.into_value())])
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    vec![entry::<CalculateColumn>("CalculateColumn")]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use weave_core::table::Column;

    fn run(inputs: ValueMap) -> (Result<ValueMap, String>, Vec<(String, Value)>) {
        let mut k = CalculateColumn;
        let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), vec!["table".into()]);
        let res = k.compute(&inputs, &mut ctx).map_err(|e| e.message).map(|o| match o {
            KernelOutput::Map(m) => m,
            other => panic!("unexpected output: {other:?}"),
        });
        (res, ctx.displays().to_vec())
    }

    fn status(displays: &[(String, Value)]) -> String {
        displays
            .iter()
            .rev()
            .find(|(k, _)| k == "status")
            .and_then(|(_, v)| v.as_str())
            .unwrap_or("")
            .to_string()
    }

    fn sample() -> Table {
        Table::new(
            vec!["price".into(), "amount".into(), "city".into()],
            vec![
                Column::Float(vec![Some(10.0), Some(20.0), None]),
                Column::Int(vec![Some(2), Some(3), Some(4)]),
                Column::Str(vec![Some("Berlin".into()), Some("Paris".into()), None]),
            ],
        )
        .unwrap()
    }

    #[test]
    fn adds_replaces_passes_through_and_errors() {
        // No table connected
        let (res, disp) = run(ValueMap::new());
        assert!(res.unwrap().is_empty());
        assert_eq!(status(&disp), "Waiting for a table");

        // Unfinished inputs pass table through unchanged
        let mut inp = ValueMap::new();
        inp.insert("table".into(), sample().into_value());
        let (res, disp) = run(inp.clone());
        assert_eq!(Table::of(res.unwrap().get("table").unwrap()).unwrap().width(), 3);
        assert_eq!(status(&disp), "Enter a name and formula");

        inp.insert("name".into(), Value::str("total"));
        let (_, disp) = run(inp.clone());
        assert_eq!(status(&disp), "Enter a formula");

        // Add new column at end
        inp.insert("formula".into(), Value::str("price * amount"));
        let (res, disp) = run(inp.clone());
        let out_m = res.unwrap();
        let out_t = Table::of(out_m.get("table").unwrap()).unwrap();
        assert_eq!(out_t.names(), ["price", "amount", "city", "total"]);
        assert_eq!(out_t.columns()[3], Arc::new(Column::Float(vec![Some(20.0), Some(60.0), None])));
        assert_eq!(status(&disp), "Added total (Float)");

        // Replace existing column in place
        inp.insert("name".into(), Value::str("price"));
        inp.insert("formula".into(), Value::str("price * 1.19"));
        let (res, disp) = run(inp.clone());
        let out_m = res.unwrap();
        let out_t = Table::of(out_m.get("table").unwrap()).unwrap();
        assert_eq!(out_t.names(), ["price", "amount", "city"]);
        assert_eq!(status(&disp), "Replaced price (Float)");

        // Unknown column errors instead of writing status
        inp.insert("formula".into(), Value::str("pric * 2"));
        let (res, _) = run(inp);
        let err = res.unwrap_err();
        assert!(err.contains("Unknown column \"pric\"") && err.contains("price"), "{err}");
    }
}
