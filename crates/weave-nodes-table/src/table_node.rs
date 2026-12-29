// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Shared input and parameter helpers for table transform nodes.

use std::borrow::Cow;

use weave_core::node::{Context, KernelError};
use weave_core::table::{Table, publish_columns};
use weave_core::value::{Value, ValueMap};
use weave_stdlib::py;

use crate::borrowed_or_converted_table;

/// Read a table input on *port* and publish its columns to every control in
/// *col_controls* (or clear them when absent or invalid), without touching the
/// `status` display. Useful for multi-input nodes like Join Tables.
pub(crate) fn take_table_port<'a>(
    inputs: &'a ValueMap,
    port: &str,
    col_controls: &[impl AsRef<str>],
    ctx: &mut Context,
) -> Result<Option<Cow<'a, Table>>, KernelError> {
    match inputs.get(port) {
        None | Some(Value::None) => {
            publish_columns(ctx, col_controls, None);
            Ok(None)
        }
        Some(v) => match borrowed_or_converted_table(v) {
            Some(t) => {
                publish_columns(ctx, col_controls, Some(&t));
                Ok(Some(t))
            }
            None => {
                publish_columns(ctx, col_controls, None);
                Err(KernelError::new(format!(
                    "Input {port:?} must be a table, got {}.",
                    py::type_with_article(v)
                )))
            }
        },
    }
}

/// Read a table input, publish its columns to every control in *col_controls*
/// before any setting validation runs, or clear them and set a calm
/// `"Waiting for a table"` status when unconnected.
pub(crate) fn take_table_input<'a>(
    inputs: &'a ValueMap,
    port: &str,
    col_controls: &[impl AsRef<str>],
    ctx: &mut Context,
) -> Result<Option<Cow<'a, Table>>, KernelError> {
    let table = take_table_port(inputs, port, col_controls, ctx)?;
    if table.is_none() {
        ctx.display("status", Value::str("Waiting for a table"));
    }
    Ok(table)
}

/// Read a text parameter as-is (preserving leading/trailing spaces).
pub(crate) fn str_param(inputs: &ValueMap, name: &str) -> String {
    match inputs.get(name) {
        None | Some(Value::None) => String::new(),
        Some(Value::Str(s)) => s.to_string(),
        Some(other) => py::str(other),
    }
}

/// Read an integer count parameter clamped to `[min, max]`.
pub(crate) fn clamped_count(inputs: &ValueMap, name: &str, min: i64, max: i64, initial: i64) -> i64 {
    let raw = match inputs.get(name) {
        Some(Value::Int(i)) => *i,
        Some(Value::Float(f)) if f.is_finite() => (*f).clamp(min as f64, max as f64) as i64,
        _ => initial,
    };
    raw.clamp(min, max)
}

/// Read an integer parameter, rejecting wrong types or non-finite values with a
/// clear message and clamping out-of-range finite integers into `[min, max]`.
pub(crate) fn int_param_clamped(
    inputs: &ValueMap,
    name: &str,
    min: i64,
    max: i64,
    default: i64,
    label: &str,
) -> Result<i64, KernelError> {
    let raw = match inputs.get(name) {
        None | Some(Value::None) => return Ok(default.clamp(min, max)),
        Some(Value::Int(i)) => *i,
        Some(Value::Float(f)) if f.is_finite() && f.fract() == 0.0 => {
            if *f < min as f64 {
                min
            } else if *f > max as f64 {
                max
            } else {
                *f as i64
            }
        }
        Some(other) => {
            return Err(KernelError::new(format!(
                "{label} must be a whole number, got {}.",
                py::type_with_article(other)
            )));
        }
    };
    Ok(raw.clamp(min, max))
}

/// Read a boolean flag parameter, defaulting to `false`.
pub(crate) fn bool_param(inputs: &ValueMap, name: &str) -> bool {
    matches!(inputs.get(name), Some(Value::Bool(true)))
}

/// Extract column names from a `list` parameter, preserving exact spelling and order.
pub(crate) fn column_list(value: Option<&Value>, label: &str) -> Result<Vec<String>, KernelError> {
    match value {
        None | Some(Value::None) => Ok(Vec::new()),
        Some(Value::List(items)) => {
            let mut names = Vec::with_capacity(items.len());
            for item in items.iter() {
                match item {
                    Value::Str(s) => names.push(s.to_string()),
                    other => {
                        return Err(KernelError::new(format!(
                            "{label} must be a list of column names, got {}.",
                            py::type_with_article(other)
                        )));
                    }
                }
            }
            Ok(names)
        }
        Some(other) => Err(KernelError::new(format!(
            "{label} must be a list of column names, got {}.",
            py::type_with_article(other)
        ))),
    }
}

/// Map a cancelled calculation error to [`KernelError::cancelled`].
pub(crate) fn map_calc_err(err: String) -> KernelError {
    if err == "Cancelled" { KernelError::cancelled(err) } else { KernelError::new(err) }
}

/// Format a count with singular/plural noun (`"1 row"`, `"2 rows"`).
pub(crate) fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

/// Format a list of skipped column names, showing at most five before summarizing.
pub(crate) fn format_skipped_names(skipped: &[String]) -> String {
    const LIMIT: usize = 5;
    if skipped.len() <= LIMIT {
        skipped.join(", ")
    } else {
        let shown = skipped[..LIMIT].join(", ");
        format!("{shown}, and {} more", skipped.len() - LIMIT)
    }
}

/// Check a cancellation flag as a plain closure suitable for the calculation helpers.
pub(crate) fn cancel_flag(ctx: &Context) -> impl Fn() -> bool + '_ {
    || ctx.is_cancelled()
}
