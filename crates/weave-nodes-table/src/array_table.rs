// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Table to Array and Array to Table conversion nodes (`Table / Convert`).

use std::sync::Arc;

use weave_core::array::{Array, DType};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::table::{Column, Table, normalize_column_names, table_from_array};
use weave_core::value::{Value, ValueMap};
use weave_stdlib::py;

use crate::group::{CANCELLED_MSG, check_cancel};
use crate::join::exact_i64_to_f64;
use crate::table_node::{column_list, str_param, take_table_input};
use crate::{entry, out};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MissingMode {
    Error,
    Nan,
    Value,
}

fn parse_missing_mode(raw: &str) -> Result<MissingMode, KernelError> {
    match raw {
        "" | "error" => Ok(MissingMode::Error),
        "nan" => Ok(MissingMode::Nan),
        "value" => Ok(MissingMode::Value),
        other => Err(KernelError::new(format!("Unknown missing-cell mode {other:?}."))),
    }
}

fn parse_bool_fill(raw: &str) -> Result<bool, KernelError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(KernelError::new(format!(
            "Replacement value {raw:?} is invalid for a True/False column (expected \"true\" or \"false\")."
        ))),
    }
}

fn parse_float_fill(raw: &str) -> Result<f64, KernelError> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(KernelError::new("Replacement value is empty. Enter a number or choose NaN."));
    }
    s.parse::<f64>().map_err(|_| {
        KernelError::new(format!(
            "Replacement value {raw:?} is invalid for a Float array (expected a number)."
        ))
    })
}

fn missing_err(col_name: &str, row: usize) -> KernelError {
    KernelError::new(format!(
        "Column {col_name:?} has a missing cell at row {row}. Choose \"Replace with NaN\" or \"Replace with a value\"."
    ))
}

fn exact_int_err(col_name: &str, row: usize, val: i64) -> KernelError {
    KernelError::new(format!(
        "Column {col_name:?} has integer {val} at row {row}, which cannot be held exactly as a Float."
    ))
}

/// Convert a table (or selected columns) into a 1-D or 2-D array.
#[derive(Default)]
pub struct TableToArray;

impl Kernel for TableToArray {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let Some(table) = take_table_input(inputs, "table", &["columns"], ctx)? else {
            return Ok(KernelOutput::Map(ValueMap::new()));
        };

        let missing_mode = parse_missing_mode(&str_param(inputs, "missing"))?;
        let fill_raw = str_param(inputs, "fill_value");
        let chosen = column_list(inputs.get("columns"), "Columns")?;
        let use_all = chosen.is_empty();

        let indices: Vec<usize> = if use_all {
            (0..table.width()).collect()
        } else {
            let mut out = Vec::with_capacity(chosen.len());
            for name in &chosen {
                out.push(table.column_index(name).map_err(KernelError::new)?);
            }
            out
        };

        let rows = table.height();
        let cols = indices.len();
        let shape = if cols == 1 { vec![rows] } else { vec![rows, cols] };

        if cols == 0 {
            let arr = Array::from_vec(Vec::<f64>::new(), vec![rows, 0])
                .map_err(|e| KernelError::new(e.to_string()))?;
            ctx.display("status", Value::str(format!("{rows} rows × 0 cols → empty array (all columns)")));
            return out([("array", Value::Array(Arc::new(arr)))]);
        }

        // Reject unsupported column types before allocating output storage.
        let mut has_bool = false;
        let mut has_int = false;
        let mut has_float = false;
        let mut first_bool: Option<&str> = None;
        let mut first_num: Option<&str> = None;
        for &idx in &indices {
            let name = &table.names()[idx];
            let col = &table.columns()[idx];
            match col.as_ref() {
                Column::Bool(_) => {
                    has_bool = true;
                    first_bool.get_or_insert(name.as_str());
                }
                Column::Int(_) => {
                    has_int = true;
                    first_num.get_or_insert(name.as_str());
                }
                Column::Float(_) => {
                    has_float = true;
                    first_num.get_or_insert(name.as_str());
                }
                Column::Str(_) | Column::Date(_) | Column::Datetime(_) => {
                    return Err(KernelError::new(format!(
                        "Cannot convert column {name:?} ({}) to an array. Only Integer, Float, and True/False columns are supported.",
                        col.type_label()
                    )));
                }
            }
        }
        if has_bool && (has_int || has_float) {
            return Err(KernelError::new(format!(
                "Cannot mix True/False column {:?} with numeric column {:?} in one array.",
                first_bool.unwrap_or(""),
                first_num.unwrap_or("")
            )));
        }

        let cancelled = || ctx.is_cancelled();
        let all_note = if use_all { " (all columns)" } else { "" };

        if has_bool {
            if missing_mode == MissingMode::Nan {
                return Err(KernelError::new(
                    "Cannot replace missing cells with NaN in a True/False array. Choose \"Stop with an error\" or \"Replace with a value\".",
                ));
            }
            let fill_val =
                if missing_mode == MissingMode::Value { Some(parse_bool_fill(&fill_raw)?) } else { None };
            let mut data = Vec::with_capacity(rows * cols);
            for r in 0..rows {
                check_cancel(r, &cancelled).map_err(|_| KernelError::cancelled(CANCELLED_MSG))?;
                for &ci in &indices {
                    let Column::Bool(vs) = table.columns()[ci].as_ref() else { unreachable!() };
                    match vs[r] {
                        Some(b) => data.push(b),
                        None => match fill_val {
                            Some(v) => data.push(v),
                            None => return Err(missing_err(&table.names()[ci], r)),
                        },
                    }
                }
            }
            let arr = Array::from_vec(data, shape.clone()).map_err(|e| KernelError::new(e.to_string()))?;
            let shape_str = if shape.len() == 1 {
                format!("[{}]", shape[0])
            } else {
                format!("[{}, {}]", shape[0], shape[1])
            };
            ctx.display(
                "status",
                Value::str(format!("{rows} rows × {cols} cols → {shape_str} True/False array{all_note}")),
            );
            return out([("array", Value::Array(Arc::new(arr)))]);
        }

        // Determine numeric output dtype: Integer stays i64 unless mixed with Float,
        // replaced with NaN, or replaced with a non-integer number.
        let int_fill = if has_int && !has_float && missing_mode == MissingMode::Value {
            let trimmed = fill_raw.trim();
            if trimmed.is_empty() {
                return Err(KernelError::new("Replacement value is empty. Enter a number or choose NaN."));
            }
            trimmed.parse::<i64>().ok()
        } else {
            None
        };
        let as_int = has_int
            && !has_float
            && (missing_mode == MissingMode::Error
                || (missing_mode == MissingMode::Value && int_fill.is_some()));

        let shape_str = if shape.len() == 1 {
            format!("[{}]", shape[0])
        } else {
            format!("[{}, {}]", shape[0], shape[1])
        };

        if as_int {
            let mut data = Vec::with_capacity(rows * cols);
            for r in 0..rows {
                check_cancel(r, &cancelled).map_err(|_| KernelError::cancelled(CANCELLED_MSG))?;
                for &ci in &indices {
                    let Column::Int(vs) = table.columns()[ci].as_ref() else { unreachable!() };
                    match vs[r] {
                        Some(i) => data.push(i),
                        None => match int_fill {
                            Some(v) => data.push(v),
                            None => return Err(missing_err(&table.names()[ci], r)),
                        },
                    }
                }
            }
            let arr = Array::from_vec(data, shape).map_err(|e| KernelError::new(e.to_string()))?;
            ctx.display(
                "status",
                Value::str(format!("{rows} rows × {cols} cols → {shape_str} Integer array{all_note}")),
            );
            return out([("array", Value::Array(Arc::new(arr)))]);
        }

        // Float output: every Integer cell is checked for exactness in f64.
        let float_fill = match missing_mode {
            MissingMode::Nan => f64::NAN,
            MissingMode::Value => parse_float_fill(&fill_raw)?,
            MissingMode::Error => 0.0,
        };
        let mut data = Vec::with_capacity(rows * cols);
        for r in 0..rows {
            check_cancel(r, &cancelled).map_err(|_| KernelError::cancelled(CANCELLED_MSG))?;
            for &ci in &indices {
                let col_name = &table.names()[ci];
                match table.columns()[ci].as_ref() {
                    Column::Int(vs) => match vs[r] {
                        Some(i) => {
                            let f = exact_i64_to_f64(i).ok_or_else(|| exact_int_err(col_name, r, i))?;
                            data.push(f);
                        }
                        None => match missing_mode {
                            MissingMode::Error => return Err(missing_err(col_name, r)),
                            MissingMode::Nan | MissingMode::Value => data.push(float_fill),
                        },
                    },
                    Column::Float(vs) => match vs[r] {
                        Some(f) => data.push(f),
                        None => match missing_mode {
                            MissingMode::Error => return Err(missing_err(col_name, r)),
                            MissingMode::Nan | MissingMode::Value => data.push(float_fill),
                        },
                    },
                    _ => unreachable!("checked above"),
                }
            }
        }
        let arr = Array::from_vec(data, shape).map_err(|e| KernelError::new(e.to_string()))?;
        ctx.display(
            "status",
            Value::str(format!("{rows} rows × {cols} cols → {shape_str} Float array{all_note}")),
        );
        out([("array", Value::Array(Arc::new(arr)))])
    }
}

fn dtype_label(dtype: DType) -> &'static str {
    match dtype {
        DType::Bool => "True/False",
        DType::I8
        | DType::I16
        | DType::I32
        | DType::I64
        | DType::U8
        | DType::U16
        | DType::U32
        | DType::U64 => "Integer",
        DType::F32 | DType::F64 => "Float",
        DType::C64 | DType::C128 => "Complex",
    }
}

/// Convert a 1-D or 2-D array into a table using [`table_from_array`].
#[derive(Default)]
pub struct ArrayToTable;

impl Kernel for ArrayToTable {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let Some(raw) = inputs.get("array") else {
            ctx.display("status", Value::str("Waiting for an array"));
            return Ok(KernelOutput::Map(ValueMap::new()));
        };
        if matches!(raw, Value::None) {
            ctx.display("status", Value::str("Waiting for an array"));
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let Value::Array(arr) = raw else {
            return Err(KernelError::new(format!(
                "Input must be an array, got {}.",
                py::type_with_article(raw)
            )));
        };

        if !matches!(arr.shape().len(), 1 | 2) {
            return Err(KernelError::new(format!(
                "Cannot make a table from a {}-D array with shape {:?}; expected a 1-D or 2-D array.",
                arr.shape().len(),
                arr.shape()
            )));
        }

        let base = table_from_array(arr).map_err(KernelError::new)?;
        let cols = base.width();
        let rows = base.height();
        let given = column_list(inputs.get("names"), "Column names")?;
        if given.len() > cols {
            return Err(KernelError::new(format!(
                "Too many column names: got {}, but the array has only {cols} {}.",
                given.len(),
                if cols == 1 { "column" } else { "columns" }
            )));
        }

        let filled_up = given.len() < cols;
        let table = if given.is_empty() {
            base
        } else {
            let mut raw_names = given;
            raw_names.resize(cols, String::new());
            let (norm, _, _) = normalize_column_names(raw_names);
            Table::from_columns(norm, base.columns().to_vec()).map_err(KernelError::new)?
        };

        let dt = dtype_label(arr.dtype());
        let status = if filled_up && !matches!(inputs.get("names"), Some(Value::List(l)) if l.is_empty()) {
            format!("{rows} rows × {cols} cols ({dt}; missing names filled in)")
        } else {
            format!("{rows} rows × {cols} cols ({dt})")
        };
        ctx.display("status", Value::str(status));
        out([("table", table.into_value())])
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    vec![entry::<TableToArray>("TableToArray"), entry::<ArrayToTable>("ArrayToTable")]
}
