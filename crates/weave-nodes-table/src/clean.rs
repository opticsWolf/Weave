// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Cleaning operations over [`Table`]: change column type, handle missing
//! values, remove duplicates, and strict column rename.
//!
//! Type conversion matrix (all 49 pairs across the 7 column types):
//!
//! | From \ To   | Int       | Float     | Bool      | Text      | Date      | Datetime  | Duration  |
//! |-------------|-----------|-----------|-----------|-----------|-----------|-----------|-----------|
//! | **Int**     | identity  | exact     | 0/1 only  | format    | error     | error     | error     |
//! | **Float**   | whole/fit | identity  | 0/1 only  | format    | error     | error     | error     |
//! | **Bool**    | 0 / 1     | 0.0 / 1.0 | identity  | format    | error     | error     | error     |
//! | **Text**    | strict    | dec sign  | words     | identity  | ISO date  | ISO naive | written   |
//! | **Date**    | error     | error     | error     | format    | identity  | midnight  | error     |
//! | **Datetime**| error     | error     | error     | format    | midnight  | identity  | error     |
//! | **Duration**| error     | error     | error     | format    | error     | error     | identity  |
//!
//! Pairs marked `error` return an error naming both types immediately.
//! For the other pairs, cells that do not fit either return an error (naming
//! column, 1-based row, and cell text) or become missing, per [`CastOnError`].

use std::collections::HashSet;
use std::sync::Arc;

use weave_core::table::{Column, ColumnType, Table, parse_duration_ms, parse_iso_date, parse_iso_datetime};

use crate::csv_io::DecimalSign;
use crate::group::{build_group_index, check_cancel, gather_rows, with_col};
use crate::join::{exact_f64_to_i64, exact_i64_to_f64};

const MS_PER_DAY: i64 = 86_400_000;

/// How [`change_column_type`] handles cells that do not fit the target type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CastOnError {
    Error,
    Missing,
}

/// Options for [`change_column_type`].
#[derive(Clone, Debug)]
pub struct CastOptions {
    pub decimal: DecimalSign,
    pub true_words: Vec<String>,
    pub false_words: Vec<String>,
    pub on_error: CastOnError,
}

impl Default for CastOptions {
    fn default() -> Self {
        Self {
            decimal: DecimalSign::Point,
            true_words: Vec::new(),
            false_words: Vec::new(),
            on_error: CastOnError::Error,
        }
    }
}

/// Result of [`change_column_type`].
#[derive(Clone, Debug, PartialEq)]
pub struct CastResult {
    pub table: Table,
    pub became_missing: usize,
}

/// How [`handle_missing`] repairs or removes missing cells.
#[derive(Clone, Debug, PartialEq)]
pub enum MissingAction {
    /// Fill missing cells with a text value parsed by each column's type.
    FillValue { text: String, decimal: DecimalSign },
    /// Fill missing cells with the nearest non-missing cell above.
    FillAbove,
    /// Fill missing cells with the nearest non-missing cell below.
    FillBelow,
    /// Fill missing cells with the column mean (numeric columns only).
    FillMean,
    /// Drop rows where any of the selected columns is missing.
    DropAny,
    /// Drop rows where all of the selected columns are missing.
    DropAll,
}

/// Result of [`handle_missing`].
#[derive(Clone, Debug, PartialEq)]
pub struct MissingResult {
    pub table: Table,
    /// Number of cells filled or rows dropped.
    pub changed: usize,
    /// Names of columns that still have missing cells because they were skipped
    /// (for example non-numeric columns during `FillMean` without a column list).
    pub skipped: Vec<String>,
}

/// Which row to keep when duplicates exist in [`remove_duplicates`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeepDuplicate {
    First,
    Last,
    None,
}

/// Result of [`remove_duplicates`].
#[derive(Clone, Debug, PartialEq)]
pub struct DedupeResult {
    pub table: Table,
    pub removed: usize,
}

fn parse_text_int(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() { None } else { s.parse::<i64>().ok() }
}

fn parse_text_float(raw: &str, decimal: DecimalSign) -> Option<f64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    match s.to_ascii_lowercase().as_str() {
        "nan" => return Some(f64::NAN),
        "inf" | "+inf" | "infinity" | "+infinity" => return Some(f64::INFINITY),
        "-inf" | "-infinity" => return Some(f64::NEG_INFINITY),
        _ => {}
    }
    let normalized = match decimal {
        DecimalSign::Point if !s.contains(',') => std::borrow::Cow::Borrowed(s),
        DecimalSign::Comma if !s.contains('.') => std::borrow::Cow::Owned(s.replace(',', ".")),
        _ => return None,
    };
    normalized.parse::<f64>().ok()
}

fn build_bool_sets(opts: &CastOptions) -> Result<(HashSet<String>, HashSet<String>), String> {
    let mut trues = HashSet::from(["true".to_string()]);
    let mut falses = HashSet::from(["false".to_string()]);
    for w in &opts.true_words {
        let k = w.trim().to_lowercase();
        if !k.is_empty() {
            if falses.contains(&k) {
                return Err(format!("Word {k:?} cannot mean both true and false."));
            }
            trues.insert(k);
        }
    }
    for w in &opts.false_words {
        let k = w.trim().to_lowercase();
        if !k.is_empty() {
            if trues.contains(&k) {
                return Err(format!("Word {k:?} cannot mean both true and false."));
            }
            falses.insert(k);
        }
    }
    Ok((trues, falses))
}

fn parse_text_bool(raw: &str, trues: &HashSet<String>, falses: &HashSet<String>) -> Option<bool> {
    let s = raw.trim().to_lowercase();
    if trues.contains(&s) {
        Some(true)
    } else if falses.contains(&s) {
        Some(false)
    } else {
        None
    }
}

fn parse_text_datetime(raw: &str) -> Option<i64> {
    let (ms, has_z) = parse_iso_datetime(raw)?;
    if has_z { None } else { Some(ms) }
}

/// Shared cell-by-cell mapping loop for [`change_column_type`].
/// `f` returns `Some(converted)` when the cell fits, or `None` when it does not.
fn map_cells<T, U, F, D>(
    col_name: &str,
    vals: &[Option<T>],
    target: ColumnType,
    on_error: CastOnError,
    cancelled: &dyn Fn() -> bool,
    mut f: F,
    mut display: D,
) -> Result<(Vec<Option<U>>, usize), String>
where
    F: FnMut(&T) -> Option<U>,
    D: FnMut(usize, &T) -> String,
{
    let mut out = Vec::with_capacity(vals.len());
    let mut became_missing = 0_usize;
    for (r, item) in vals.iter().enumerate() {
        check_cancel(r, cancelled)?;
        match item {
            None => out.push(None),
            Some(v) => match f(v) {
                Some(u) => out.push(Some(u)),
                None => match on_error {
                    CastOnError::Error => {
                        let text = display(r, v);
                        return Err(format!(
                            "Column {col_name:?} row {}: value {text:?} does not fit as {}.",
                            r + 1,
                            target.label()
                        ));
                    }
                    CastOnError::Missing => {
                        became_missing += 1;
                        out.push(None);
                    }
                },
            },
        }
    }
    Ok((out, became_missing))
}

fn cast_column(
    col_name: &str,
    col: &Column,
    target: ColumnType,
    opts: &CastOptions,
    cancelled: &dyn Fn() -> bool,
) -> Result<(Column, usize), String> {
    let src = col.column_type();
    if src == target {
        return Ok((col.clone(), 0));
    }
    if matches!(
        (src, target),
        (
            ColumnType::Int | ColumnType::Float | ColumnType::Bool,
            ColumnType::Date | ColumnType::Datetime | ColumnType::Duration
        ) | (
            ColumnType::Date | ColumnType::Datetime | ColumnType::Duration,
            ColumnType::Int | ColumnType::Float | ColumnType::Bool
        ) | (ColumnType::Duration, ColumnType::Date | ColumnType::Datetime)
            | (ColumnType::Date | ColumnType::Datetime, ColumnType::Duration)
    ) {
        return Err(format!("Cannot change column {col_name:?} from {} to {}.", src.label(), target.label()));
    }

    if target == ColumnType::Str {
        let mut out = Vec::with_capacity(col.len());
        for r in 0..col.len() {
            check_cancel(r, cancelled)?;
            out.push(col.text(r).map(Arc::from));
        }
        return Ok((Column::Str(out), 0));
    }

    let on_err = opts.on_error;
    let col_text = |r: usize| col.text(r).unwrap_or_default();
    macro_rules! cast {
        ($v:expr, $out:ident, $conv:expr, $disp:expr) => {{
            let (d, m) = map_cells(col_name, $v, target, on_err, cancelled, $conv, $disp)?;
            (Column::$out(d), m)
        }};
    }

    let (next, missed) = match (col, target) {
        (Column::Int(v), ColumnType::Float) => {
            cast!(v, Float, |&i| exact_i64_to_f64(i), |_, i| i.to_string())
        }
        (Column::Int(v), ColumnType::Bool) => {
            cast!(v, Bool, |&i| (i == 0 || i == 1).then_some(i == 1), |_, i| i.to_string())
        }
        (Column::Float(v), ColumnType::Int) => {
            cast!(v, Int, |&f| exact_f64_to_i64(f), |r, _| col_text(r))
        }
        (Column::Float(v), ColumnType::Bool) => {
            cast!(v, Bool, |&f| (f == 0.0 || f == 1.0).then_some(f == 1.0), |r, _| col_text(r))
        }
        (Column::Bool(v), ColumnType::Int) => {
            cast!(v, Int, |&b| Some(i64::from(b)), |r, _| col_text(r))
        }
        (Column::Bool(v), ColumnType::Float) => {
            cast!(v, Float, |&b| Some(if b { 1.0 } else { 0.0 }), |r, _| col_text(r))
        }
        (Column::Date(v), ColumnType::Datetime) => {
            cast!(v, Datetime, |&d| Some(i64::from(d) * MS_PER_DAY), |r, _| col_text(r))
        }
        (Column::Datetime(v), ColumnType::Date) => {
            cast!(
                v,
                Date,
                |&ms| (ms.rem_euclid(MS_PER_DAY) == 0)
                    .then(|| i32::try_from(ms.div_euclid(MS_PER_DAY)).ok())
                    .flatten(),
                |r, _| col_text(r)
            )
        }
        (Column::Str(v), ColumnType::Int) => cast!(v, Int, |s| parse_text_int(s), |_, s| s.to_string()),
        (Column::Str(v), ColumnType::Float) => {
            let dec = opts.decimal;
            cast!(v, Float, |s| parse_text_float(s, dec), |_, s| s.to_string())
        }
        (Column::Str(v), ColumnType::Bool) => {
            let (trues, falses) = build_bool_sets(opts)?;
            cast!(v, Bool, |s| parse_text_bool(s, &trues, &falses), |_, s| s.to_string())
        }
        (Column::Str(v), ColumnType::Date) => cast!(v, Date, |s| parse_iso_date(s), |_, s| s.to_string()),
        (Column::Str(v), ColumnType::Datetime) => {
            cast!(v, Datetime, |s| parse_text_datetime(s), |_, s| s.to_string())
        }
        (Column::Str(v), ColumnType::Duration) => {
            cast!(v, Duration, |s| parse_duration_ms(s), |_, s| s.to_string())
        }
        _ => {
            return Err(format!(
                "Cannot change column {col_name:?} from {} to {}.",
                src.label(),
                target.label()
            ));
        }
    };
    Ok((next, missed))
}

/// Change the type of *column* in *table* to *target*.
pub fn change_column_type(
    table: &Table,
    column: &str,
    target: ColumnType,
    opts: &CastOptions,
    cancelled: &dyn Fn() -> bool,
) -> Result<CastResult, String> {
    let idx = table.column_index(column)?;
    let (new_col, became_missing) = cast_column(column, &table.columns()[idx], target, opts, cancelled)?;
    let mut cols = table.columns().to_vec();
    cols[idx] = Arc::new(new_col);
    Ok(CastResult { table: Table::from_columns(table.names().to_vec(), cols)?, became_missing })
}

fn resolve_target_columns(table: &Table, cols: &[&str]) -> Result<Vec<usize>, String> {
    if cols.is_empty() {
        return Ok((0..table.width()).collect());
    }
    let mut seen = HashSet::with_capacity(cols.len());
    let mut indices = Vec::with_capacity(cols.len());
    for &name in cols {
        if !seen.insert(name) {
            return Err(format!("Column {name:?} is listed more than once."));
        }
        indices.push(table.column_index(name)?);
    }
    Ok(indices)
}

fn has_any_null(col: &Column) -> bool {
    with_col!(col, |v, _wrap| v.iter().any(Option::is_none))
}

fn fill_forward_vec<T: Clone>(
    v: &[Option<T>],
    cancelled: &dyn Fn() -> bool,
) -> Result<(Vec<Option<T>>, usize), String> {
    let mut out = Vec::with_capacity(v.len());
    let mut last: Option<T> = None;
    let mut filled = 0_usize;
    for (r, item) in v.iter().enumerate() {
        check_cancel(r, cancelled)?;
        match item {
            Some(x) => {
                last = Some(x.clone());
                out.push(Some(x.clone()));
            }
            None => {
                if let Some(x) = &last {
                    filled += 1;
                    out.push(Some(x.clone()));
                } else {
                    out.push(None);
                }
            }
        }
    }
    Ok((out, filled))
}

fn fill_backward_vec<T: Clone>(
    v: &[Option<T>],
    cancelled: &dyn Fn() -> bool,
) -> Result<(Vec<Option<T>>, usize), String> {
    let mut out = vec![None; v.len()];
    let mut next: Option<T> = None;
    let mut filled = 0_usize;
    for (i, item) in v.iter().enumerate().rev() {
        check_cancel(v.len() - 1 - i, cancelled)?;
        match item {
            Some(x) => {
                next = Some(x.clone());
                out[i] = Some(x.clone());
            }
            None => {
                if let Some(x) = &next {
                    filled += 1;
                    out[i] = Some(x.clone());
                }
            }
        }
    }
    Ok((out, filled))
}

fn fill_const_vec<T: Clone>(
    v: &[Option<T>],
    val: T,
    cancelled: &dyn Fn() -> bool,
) -> Result<(Vec<Option<T>>, usize), String> {
    let mut out = Vec::with_capacity(v.len());
    let mut filled = 0_usize;
    for (r, item) in v.iter().enumerate() {
        check_cancel(r, cancelled)?;
        match item {
            Some(x) => out.push(Some(x.clone())),
            None => {
                filled += 1;
                out.push(Some(val.clone()));
            }
        }
    }
    Ok((out, filled))
}

/// Fill or drop missing values in the listed columns (all columns when empty).
/// `NaN` is never treated as missing. A column without missing cells is never
/// an error and is left untouched. For `FillMean` without a column list,
/// non-numeric columns with missing cells are skipped and reported in
/// [`MissingResult::skipped`].
pub fn handle_missing(
    table: &Table,
    cols: &[&str],
    action: &MissingAction,
    cancelled: &dyn Fn() -> bool,
) -> Result<MissingResult, String> {
    let all_columns = cols.is_empty();
    let targets = resolve_target_columns(table, cols)?;
    let h = table.height();

    if matches!(action, MissingAction::DropAny | MissingAction::DropAll) {
        let drop_any = matches!(action, MissingAction::DropAny);
        let mut keep_idx = Vec::with_capacity(h);
        for r in 0..h {
            check_cancel(r, cancelled)?;
            let should_drop = if targets.is_empty() {
                false
            } else if drop_any {
                targets.iter().any(|&c| table.columns()[c].is_null(r))
            } else {
                targets.iter().all(|&c| table.columns()[c].is_null(r))
            };
            if !should_drop {
                keep_idx.push(r);
            }
        }
        let dropped = h - keep_idx.len();
        if dropped == 0 {
            return Ok(MissingResult { table: table.clone(), changed: 0, skipped: Vec::new() });
        }
        let out_cols = table
            .columns()
            .iter()
            .map(|c| gather_rows(c, &keep_idx, cancelled).map(Arc::new))
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(MissingResult {
            table: Table::from_columns(table.names().to_vec(), out_cols)?,
            changed: dropped,
            skipped: Vec::new(),
        });
    }

    let mut out_cols = table.columns().to_vec();
    let mut total_filled = 0_usize;
    let mut skipped = Vec::new();
    let trues = HashSet::from(["true".to_string()]);
    let falses = HashSet::from(["false".to_string()]);

    for &ci in &targets {
        let col_name = &table.names()[ci];
        let col = table.columns()[ci].as_ref();
        // A column with no missing cells is never an error and is left untouched.
        if !has_any_null(col) {
            continue;
        }
        let (next_col, filled) = match action {
            MissingAction::FillValue { text, decimal } => {
                macro_rules! fill_parsed {
                    ($v:expr, $out:ident, $parsed:expr, $msg:expr) => {{
                        let val = $parsed.ok_or_else(|| format!($msg))?;
                        let (d, f) = fill_const_vec($v, val, cancelled)?;
                        (Column::$out(d), f)
                    }};
                }
                match col {
                    Column::Int(v) => fill_parsed!(
                        v,
                        Int,
                        parse_text_int(text),
                        "Cannot fill column {col_name:?} (Integer): value {text:?} is not a valid integer."
                    ),
                    Column::Float(v) => fill_parsed!(
                        v,
                        Float,
                        parse_text_float(text, *decimal),
                        "Cannot fill column {col_name:?} (Float): value {text:?} is not a valid float."
                    ),
                    Column::Bool(v) => fill_parsed!(
                        v,
                        Bool,
                        parse_text_bool(text, &trues, &falses),
                        "Cannot fill column {col_name:?} (True/False): value {text:?} must be \"true\" or \"false\"."
                    ),
                    Column::Str(v) => {
                        let (d, f) = fill_const_vec(v, Arc::from(text.as_str()), cancelled)?;
                        (Column::Str(d), f)
                    }
                    Column::Date(v) => fill_parsed!(
                        v,
                        Date,
                        parse_iso_date(text),
                        "Cannot fill column {col_name:?} (Date): value {text:?} is not an ISO date (YYYY-MM-DD)."
                    ),
                    Column::Datetime(v) => fill_parsed!(
                        v,
                        Datetime,
                        parse_text_datetime(text),
                        "Cannot fill column {col_name:?} (Date and time): value {text:?} is not an ISO date and time."
                    ),
                    Column::Duration(v) => fill_parsed!(
                        v,
                        Duration,
                        parse_duration_ms(text),
                        "Cannot fill column {col_name:?} (Duration): value {text:?} is not a duration (for example \"1 d 02:03:04.5\" or \"00:05:00\")."
                    ),
                }
            }
            MissingAction::FillAbove => with_col!(col, |v, wrap| {
                let (d, f) = fill_forward_vec(v, cancelled)?;
                (wrap(d), f)
            }),
            MissingAction::FillBelow => with_col!(col, |v, wrap| {
                let (d, f) = fill_backward_vec(v, cancelled)?;
                (wrap(d), f)
            }),
            MissingAction::FillMean => match col {
                Column::Int(v) => {
                    let mut sum = 0_i128;
                    let mut count = 0_usize;
                    for (r, item) in v.iter().enumerate() {
                        check_cancel(r, cancelled)?;
                        if let Some(x) = item {
                            sum += i128::from(*x);
                            count += 1;
                        }
                    }
                    if count == 0 {
                        (col.clone(), 0)
                    } else if sum % (count as i128) != 0 {
                        let avg = sum as f64 / count as f64;
                        return Err(format!(
                            "Average of Integer column {col_name:?} is {avg}, which is not a whole number. \
                             Change the column type to Float first."
                        ));
                    } else {
                        let avg_i = i64::try_from(sum / (count as i128)).map_err(|_| {
                            format!("Average of column {col_name:?} overflowed the 64-bit integer range.")
                        })?;
                        let (d, f) = fill_const_vec(v, avg_i, cancelled)?;
                        (Column::Int(d), f)
                    }
                }
                Column::Float(v) => {
                    let mut sum = 0.0_f64;
                    let mut count = 0_usize;
                    for (r, item) in v.iter().enumerate() {
                        check_cancel(r, cancelled)?;
                        if let Some(x) = item {
                            sum = if count == 0 { *x } else { sum + *x };
                            count += 1;
                        }
                    }
                    if count == 0 {
                        (col.clone(), 0)
                    } else {
                        let (d, f) = fill_const_vec(v, sum / count as f64, cancelled)?;
                        (Column::Float(d), f)
                    }
                }
                other => {
                    if all_columns {
                        skipped.push(col_name.clone());
                        continue;
                    }
                    return Err(format!(
                        "Cannot fill missing values with the average for column {col_name:?} because its type is {}.",
                        other.type_label()
                    ));
                }
            },
            MissingAction::DropAny | MissingAction::DropAll => unreachable!("handled above"),
        };
        out_cols[ci] = Arc::new(next_col);
        total_filled += filled;
    }

    Ok(MissingResult {
        table: Table::from_columns(table.names().to_vec(), out_cols)?,
        changed: total_filled,
        skipped,
    })
}

/// Remove duplicate rows comparing the listed columns (all columns when empty).
/// Uses the same key rules as Group: missing equals missing, all NaN are one
/// key, and `-0.0` equals `+0.0`. Preserves row order.
pub fn remove_duplicates(
    table: &Table,
    by: &[&str],
    keep: KeepDuplicate,
    cancelled: &dyn Fn() -> bool,
) -> Result<DedupeResult, String> {
    let key_indices = resolve_target_columns(table, by)?;
    let h = table.height();
    if h == 0 || key_indices.is_empty() {
        return Ok(DedupeResult { table: table.clone(), removed: 0 });
    }
    let key_cols: Vec<&Column> = key_indices.iter().map(|&i| table.columns()[i].as_ref()).collect();
    let groups = build_group_index(h, &key_cols, cancelled)?;

    let mut indices = Vec::with_capacity(h);
    for r in 0..h {
        check_cancel(r, cancelled)?;
        let gid = groups.group_of(r);
        let take = match keep {
            KeepDuplicate::First => groups.first_row[gid] == Some(r),
            KeepDuplicate::Last => groups.last_row[gid] == Some(r),
            KeepDuplicate::None => groups.counts[gid] == 1,
        };
        if take {
            indices.push(r);
        }
    }

    let removed = h - indices.len();
    if removed == 0 {
        return Ok(DedupeResult { table: table.clone(), removed: 0 });
    }

    let out_cols = table
        .columns()
        .iter()
        .map(|col| gather_rows(col, &indices, cancelled).map(Arc::new))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(DedupeResult { table: Table::from_columns(table.names().to_vec(), out_cols)?, removed })
}

/// Strictly rename columns on top of [`Table::rename_columns`].
/// Swaps (such as `[("a", "b"), ("b", "a")]`) are allowed, while blank names
/// and any resulting name collisions return an error instead of appending `_1`.
pub fn rename_columns_strict(table: &Table, renames: &[(&str, &str)]) -> Result<Table, String> {
    let mut next = table.names().to_vec();
    let mut seen_old = HashSet::with_capacity(renames.len());
    for &(old, new_name) in renames {
        if !seen_old.insert(old) {
            return Err(format!("Column {old:?} is renamed more than once."));
        }
        if new_name.trim().is_empty() {
            return Err(format!("New name for column {old:?} cannot be empty."));
        }
        let idx = table.column_index(old)?;
        next[idx] = new_name.to_string();
    }

    let mut seen_new = HashSet::with_capacity(next.len());
    for name in &next {
        if !seen_new.insert(name.as_str()) {
            return Err(format!("Column name {name:?} already exists after renaming."));
        }
    }

    table.rename_columns(renames)
}

#[cfg(test)]
mod tests {
    use super::*;
    use weave_core::table::days_from_civil;
    use weave_core::value::Value;

    fn never() -> bool {
        false
    }

    #[test]
    fn change_type_covers_all_supported_and_error_pairs() {
        let day = days_from_civil(2024, 5, 6) as i32;
        let midnight = i64::from(day) * MS_PER_DAY;
        let t = Table::new(
            vec!["s_int".into(), "s_flt".into(), "s_bool".into(), "s_date".into(), "s_dt".into()],
            vec![
                Column::Str(vec![Some(" 42 ".into()), Some("-7".into()), None]),
                Column::Str(vec![Some(" 1,5 ".into()), Some("2".into()), Some("nan".into())]),
                Column::Str(vec![Some("YES".into()), Some("no".into()), Some("False".into())]),
                Column::Str(vec![Some("2024-05-06".into()), None, Some("2024-05-07".into())]),
                Column::Str(vec![
                    Some("2024-05-06 00:00:00".into()),
                    Some("2024-05-06 12:30:00".into()),
                    None,
                ]),
            ],
        )
        .unwrap();

        let r1 = change_column_type(&t, "s_int", ColumnType::Int, &CastOptions::default(), &never).unwrap();
        assert_eq!(r1.table.columns()[0].value(0), Value::Int(42));
        assert_eq!(r1.table.columns()[0].value(1), Value::Int(-7));

        let comma_opts = CastOptions { decimal: DecimalSign::Comma, ..CastOptions::default() };
        let r2 = change_column_type(&t, "s_flt", ColumnType::Float, &comma_opts, &never).unwrap();
        assert_eq!(r2.table.columns()[1].value(0), Value::Float(1.5));
        assert_eq!(r2.table.columns()[1].value(1), Value::Float(2.0));
        assert!(matches!(r2.table.columns()[1].value(2), Value::Float(f) if f.is_nan()));

        let guess_t = Table::new(vec!["x".into()], vec![Column::Str(vec![Some("1.234,56".into())])]).unwrap();
        let err = change_column_type(&guess_t, "x", ColumnType::Float, &comma_opts, &never).unwrap_err();
        assert!(err.contains("x") && err.contains("row 1") && err.contains("1.234,56"), "{err}");

        let bool_opts = CastOptions {
            true_words: vec!["yes".into()],
            false_words: vec!["no".into()],
            ..CastOptions::default()
        };
        let r3 = change_column_type(&t, "s_bool", ColumnType::Bool, &bool_opts, &never).unwrap();
        assert_eq!(r3.table.columns()[2].value(0), Value::Bool(true));
        assert_eq!(r3.table.columns()[2].value(1), Value::Bool(false));
        assert_eq!(r3.table.columns()[2].value(2), Value::Bool(false));

        let r4 = change_column_type(&t, "s_date", ColumnType::Date, &CastOptions::default(), &never).unwrap();
        let r4_dt =
            change_column_type(&r4.table, "s_date", ColumnType::Datetime, &CastOptions::default(), &never)
                .unwrap();
        assert_eq!(r4_dt.table.columns()[3].value(0), Value::str("2024-05-06 00:00:00"));

        let r5 =
            change_column_type(&t, "s_dt", ColumnType::Datetime, &CastOptions::default(), &never).unwrap();
        assert!(
            change_column_type(&r5.table, "s_dt", ColumnType::Date, &CastOptions::default(), &never)
                .unwrap_err()
                .contains("row 2")
        );
        let miss_opts = CastOptions { on_error: CastOnError::Missing, ..CastOptions::default() };
        let r5_miss = change_column_type(&r5.table, "s_dt", ColumnType::Date, &miss_opts, &never).unwrap();
        assert_eq!(r5_miss.became_missing, 1);
        assert_eq!(r5_miss.table.columns()[4].value(0), Value::str("2024-05-06"));
        assert!(r5_miss.table.columns()[4].is_null(1));

        let dt_tbl = Table::new(vec!["d".into()], vec![Column::Datetime(vec![Some(midnight)])]).unwrap();
        let bad =
            change_column_type(&dt_tbl, "d", ColumnType::Int, &CastOptions::default(), &never).unwrap_err();
        assert!(bad.contains("Date and time") && bad.contains("Integer"), "{bad}");

        let big = (1_i64 << 53) + 1;
        let big_t = Table::new(vec!["i".into()], vec![Column::Int(vec![Some(big)])]).unwrap();
        assert!(change_column_type(&big_t, "i", ColumnType::Float, &CastOptions::default(), &never).is_err());

        let frac_t = Table::new(vec!["f".into()], vec![Column::Float(vec![Some(1.5), Some(2.0)])]).unwrap();
        assert!(change_column_type(&frac_t, "f", ColumnType::Int, &CastOptions::default(), &never).is_err());

        let bt = Table::new(vec!["b".into()], vec![Column::Bool(vec![Some(true), Some(false)])]).unwrap();
        let bi = change_column_type(&bt, "b", ColumnType::Int, &CastOptions::default(), &never).unwrap();
        assert_eq!(bi.table.columns()[0].value(0), Value::Int(1));
        assert_eq!(bi.table.columns()[0].value(1), Value::Int(0));
        let bad_b = Table::new(vec!["n".into()], vec![Column::Int(vec![Some(2)])]).unwrap();
        assert!(change_column_type(&bad_b, "n", ColumnType::Bool, &CastOptions::default(), &never).is_err());
    }

    #[test]
    fn missing_values_fill_and_drop_and_skip_rules() {
        let t = Table::new(
            vec!["i".into(), "f".into(), "s".into(), "s_full".into()],
            vec![
                Column::Int(vec![None, Some(2), None, Some(4)]),
                Column::Float(vec![Some(f64::NAN), None, Some(3.0), None]),
                Column::Str(vec![None, None, Some("hi".into()), None]),
                Column::Str(vec![Some("a".into()), Some("b".into()), Some("c".into()), Some("d".into())]),
            ],
        )
        .unwrap();

        // FillMean without column list fills Int/Float and skips Text with missing cells.
        let mean_all = handle_missing(&t, &[], &MissingAction::FillMean, &never).unwrap();
        assert_eq!(mean_all.table.columns()[0].value(0), Value::Int(3));
        assert_eq!(mean_all.skipped, vec!["s"]);

        // FillMean with explicit Text column that has missing cells errors.
        assert!(handle_missing(&t, &["s"], &MissingAction::FillMean, &never).is_err());
        // FillMean with explicit Text column that has NO missing cells succeeds untouched.
        let full_ok = handle_missing(&t, &["s_full"], &MissingAction::FillMean, &never).unwrap();
        assert_eq!(full_ok.changed, 0);
        assert!(full_ok.skipped.is_empty());
        // FillValue with invalid value on a column with NO missing cells succeeds untouched.
        let fv_ok = handle_missing(
            &Table::new(vec!["d".into()], vec![Column::Date(vec![Some(100)])]).unwrap(),
            &[],
            &MissingAction::FillValue { text: "0".into(), decimal: DecimalSign::Point },
            &never,
        )
        .unwrap();
        assert_eq!(fv_ok.changed, 0);

        // True/False stays an error for FillMean when it has missing cells.
        let bool_null = Table::new(vec!["b".into()], vec![Column::Bool(vec![Some(true), None])]).unwrap();
        assert!(handle_missing(&bool_null, &["b"], &MissingAction::FillMean, &never).is_err());

        let above = handle_missing(&t, &["i", "f"], &MissingAction::FillAbove, &never).unwrap();
        assert_eq!(above.changed, 3);
        assert!(above.table.columns()[0].is_null(0));
        assert_eq!(above.table.columns()[0].value(2), Value::Int(2));
        assert!(matches!(above.table.columns()[1].value(1), Value::Float(f) if f.is_nan()));
        assert_eq!(above.table.columns()[1].value(3), Value::Float(3.0));

        let below = handle_missing(&t, &["i"], &MissingAction::FillBelow, &never).unwrap();
        assert_eq!(below.changed, 2);
        assert_eq!(below.table.columns()[0].value(0), Value::Int(2));
        assert_eq!(below.table.columns()[0].value(2), Value::Int(4));

        let non_whole =
            Table::new(vec!["i".into()], vec![Column::Int(vec![Some(1), Some(2), None])]).unwrap();
        let err = handle_missing(&non_whole, &["i"], &MissingAction::FillMean, &never).unwrap_err();
        assert!(err.contains("Float"), "{err}");

        let dropped = handle_missing(&t, &["f"], &MissingAction::DropAny, &never).unwrap();
        assert_eq!(dropped.changed, 2);
        assert_eq!(dropped.table.height(), 2);
        assert!(matches!(dropped.table.columns()[1].value(0), Value::Float(f) if f.is_nan()));

        let drop_all = handle_missing(&t, &[], &MissingAction::DropAll, &never).unwrap();
        assert_eq!(drop_all.changed, 0);
        assert_eq!(drop_all.table.height(), 4);
    }

    #[test]
    fn remove_duplicates_and_strict_rename() {
        let t = Table::new(
            vec!["k".into(), "id".into()],
            vec![
                Column::Float(vec![Some(-0.0), Some(f64::NAN), None, Some(0.0), Some(f64::NAN), Some(1.0)]),
                Column::Int(vec![Some(0), Some(1), Some(2), Some(3), Some(4), Some(5)]),
            ],
        )
        .unwrap();

        let first = remove_duplicates(&t, &["k"], KeepDuplicate::First, &never).unwrap();
        assert_eq!(first.removed, 2);
        let ids_f: Vec<_> = (0..first.table.height()).map(|r| first.table.columns()[1].value(r)).collect();
        assert_eq!(ids_f, vec![Value::Int(0), Value::Int(1), Value::Int(2), Value::Int(5)]);

        let last = remove_duplicates(&t, &["k"], KeepDuplicate::Last, &never).unwrap();
        let ids_l: Vec<_> = (0..last.table.height()).map(|r| last.table.columns()[1].value(r)).collect();
        assert_eq!(ids_l, vec![Value::Int(2), Value::Int(3), Value::Int(4), Value::Int(5)]);

        let none = remove_duplicates(&t, &["k"], KeepDuplicate::None, &never).unwrap();
        let ids_n: Vec<_> = (0..none.table.height()).map(|r| none.table.columns()[1].value(r)).collect();
        assert_eq!(ids_n, vec![Value::Int(2), Value::Int(5)]);

        let swapped = rename_columns_strict(&t, &[("k", "id"), ("id", "k")]).unwrap();
        assert_eq!(swapped.names(), ["id", "k"]);
        assert!(rename_columns_strict(&t, &[("k", "id")]).unwrap_err().contains("already exists"));
        assert!(rename_columns_strict(&t, &[("k", "  ")]).unwrap_err().contains("empty"));
    }

    struct Rng(u64);
    impl Rng {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn pick(&mut self, n: usize) -> usize {
            (self.next_u64() as usize) % n
        }
    }

    #[test]
    fn random_remove_duplicates_and_fill_above_match_reference() {
        let mut rng = Rng(0xA1B2_C3D4_E5F6_0718);
        for trial in 0..40 {
            let n = rng.pick(35);
            let kf: Vec<Option<f64>> = (0..n)
                .map(|_| match rng.pick(6) {
                    0 => None,
                    1 => Some(f64::NAN),
                    2 => Some(-0.0),
                    3 => Some(0.0),
                    4 => Some(1.0),
                    _ => Some(2.0),
                })
                .collect();
            let v: Vec<Option<i64>> = (0..n)
                .map(|_| if rng.pick(3) == 0 { None } else { Some((rng.next_u64() % 20) as i64) })
                .collect();
            let t = Table::new(
                vec!["k".into(), "v".into()],
                vec![Column::Float(kf.clone()), Column::Int(v.clone())],
            )
            .unwrap();
            let keys: Vec<_> = kf.iter().map(|x| x.map(weave_core::table::canonical_float_bits)).collect();
            for (keep, mode_name) in [
                (KeepDuplicate::First, "first"),
                (KeepDuplicate::Last, "last"),
                (KeepDuplicate::None, "none"),
            ] {
                let mut counts = std::collections::HashMap::new();
                for &k in &keys {
                    *counts.entry(k).or_insert(0usize) += 1;
                }
                let mut seen = HashSet::new();
                let mut exp_rows = Vec::new();
                for (r, &k) in keys.iter().enumerate() {
                    let take = match keep {
                        KeepDuplicate::First => seen.insert(k),
                        KeepDuplicate::Last => !keys[r + 1..].contains(&k),
                        KeepDuplicate::None => counts[&k] == 1,
                    };
                    if take {
                        exp_rows.push(r);
                    }
                }
                let res = remove_duplicates(&t, &["k"], keep, &never).unwrap();
                assert_eq!(res.removed, n - exp_rows.len(), "trial {trial} {mode_name}");
                assert_eq!(res.table.height(), exp_rows.len(), "trial {trial} {mode_name}");
                for (out_r, &in_r) in exp_rows.iter().enumerate() {
                    assert_eq!(res.table.columns()[1].value(out_r), t.columns()[1].value(in_r));
                }
            }
            let above = handle_missing(&t, &["v"], &MissingAction::FillAbove, &never).unwrap();
            let mut last = None;
            let mut exp_filled = 0;
            for (r, &orig) in v.iter().enumerate() {
                if let Some(x) = orig {
                    last = Some(x);
                    assert_eq!(above.table.columns()[1].value(r), Value::Int(x));
                } else if let Some(x) = last {
                    exp_filled += 1;
                    assert_eq!(above.table.columns()[1].value(r), Value::Int(x));
                } else {
                    assert!(above.table.columns()[1].is_null(r));
                }
            }
            assert_eq!(above.changed, exp_filled);
        }
    }

    #[test]
    fn cancellation_stops_clean_operations() {
        let n = 150_000;
        let t = Table::new(vec!["s".into()], vec![Column::Str(vec![Some(Arc::from("42")); n])]).unwrap();
        let calls = std::cell::Cell::new(0usize);
        let err = change_column_type(&t, "s", ColumnType::Int, &CastOptions::default(), &|| {
            let c = calls.get() + 1;
            calls.set(c);
            c >= 2
        })
        .unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(calls.get(), 2);
    }
}
