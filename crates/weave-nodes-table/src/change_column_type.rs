// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Change Column Type node: convert one column to another table type with
//! explicit options for decimal sign, boolean words, and non-fitting cells.

use weave_core::kernels::Entry;
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::table::ColumnType;
use weave_core::value::{Value, ValueMap};

use crate::clean::{CastOnError, CastOptions, change_column_type};
use crate::csv_io::DecimalSign;
use crate::filter_rows::parse_csv_list;
use crate::table_node::{cancel_flag, map_calc_err, plural, str_param, take_table_input};
use crate::{entry, out};

fn parse_target_type(raw: &str) -> Result<ColumnType, KernelError> {
    match raw {
        "" | "int" => Ok(ColumnType::Int),
        "float" => Ok(ColumnType::Float),
        "bool" => Ok(ColumnType::Bool),
        "str" => Ok(ColumnType::Str),
        "date" => Ok(ColumnType::Date),
        "datetime" => Ok(ColumnType::Datetime),
        other => Err(KernelError::new(format!("Unknown target type {other:?}."))),
    }
}

fn parse_on_error(raw: &str) -> Result<CastOnError, KernelError> {
    match raw {
        "" | "error" => Ok(CastOnError::Error),
        "missing" => Ok(CastOnError::Missing),
        other => Err(KernelError::new(format!(
            "Unknown error handling {other:?}; expected \"error\" or \"missing\"."
        ))),
    }
}

pub(crate) fn parse_decimal(raw: &str) -> Result<DecimalSign, KernelError> {
    match raw {
        "" | "point" => Ok(DecimalSign::Point),
        "comma" => Ok(DecimalSign::Comma),
        other => {
            Err(KernelError::new(format!("Unknown decimal sign {other:?}; expected \"point\" or \"comma\".")))
        }
    }
}

fn parse_word_list(raw: &str, label: &str) -> Result<Vec<String>, KernelError> {
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    parse_csv_list(raw).map_err(|e| KernelError::new(format!("{label}: {e}")))
}

/// Convert one column to Integer, Float, True/False, Text, Date, or Date and time.
#[derive(Default)]
pub struct ChangeColumnType;

impl Kernel for ChangeColumnType {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let Some(table) = take_table_input(inputs, "table", &["column"], ctx)? else {
            return Ok(KernelOutput::Map(ValueMap::new()));
        };

        let column = str_param(inputs, "column");
        if column.is_empty() {
            ctx.display("status", Value::str("No column selected"));
            return out([("table", table.into_owned().into_value())]);
        }

        let target = parse_target_type(&str_param(inputs, "target_type"))?;
        let on_error = parse_on_error(&str_param(inputs, "on_error"))?;
        let decimal = parse_decimal(&str_param(inputs, "decimal"))?;
        let true_words = parse_word_list(&str_param(inputs, "true_words"), "True words")?;
        let false_words = parse_word_list(&str_param(inputs, "false_words"), "False words")?;
        let opts = CastOptions { decimal, true_words, false_words, on_error };

        let result =
            change_column_type(&table, &column, target, &opts, &cancel_flag(ctx)).map_err(map_calc_err)?;
        let status = if result.became_missing == 0 {
            format!("Changed \"{column}\" to {}", target.label())
        } else {
            format!(
                "Changed \"{column}\" to {} ({} became missing)",
                target.label(),
                plural(result.became_missing, "cell", "cells")
            )
        };
        ctx.display("status", Value::str(status));
        out([("table", result.table.into_value())])
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    vec![entry::<ChangeColumnType>("ChangeColumnType")]
}
