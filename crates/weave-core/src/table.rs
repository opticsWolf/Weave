// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The shared [`Table`]: named, typed columns of equal length, carried on a
//! wire as an opaque value of type `"DataFrame"` (port type identifier
//! `dataframe`, shown to people as "Table").
//!
//! Columns are stored behind [`Arc`] so cloning a table, picking, dropping,
//! reordering, or renaming columns shares the underlying vectors instead of
//! copying them.
//!
//! Key equality and sort order follow `docs/TABLES_PLAN.md` section 2:
//! - Missing cells are equal to each other in groups and Remove Duplicates,
//!   never match in joins, and sort last in both ascending and descending order.
//! - NaN values form one key in groups and Remove Duplicates, never match in
//!   joins, and sort after all other numbers (not as missing).
//! - `-0.0` and `+0.0` are equal everywhere: groups, joins, Remove Duplicates,
//!   and sorting.
//! - Text sorts by Unicode scalar value, with an option to ignore case.

use std::any::Any;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use indexmap::IndexMap;

use crate::array::{Array, DType};
use crate::types::format_float;
use crate::value::{Opaque, TableSource, Value};

/// Maximum number of column names listed in a missing-column error before
/// summarizing the remainder as `"and N more"`.
pub const MAX_LISTED_COLUMNS: usize = 20;

/// Canonical quiet-NaN bit pattern used for float keys so every NaN shares
/// one key in grouping and duplicate removal.
pub const CANONICAL_NAN_BITS: u64 = 0x7ff8_0000_0000_0000;

/// Canonicalize a float to bits for hashing and key equality:
/// `-0.0` becomes `+0.0`, and every NaN maps to [`CANONICAL_NAN_BITS`].
#[inline]
pub fn canonical_float_bits(f: f64) -> u64 {
    if f.is_nan() {
        CANONICAL_NAN_BITS
    } else if f == 0.0 {
        0.0_f64.to_bits()
    } else {
        f.to_bits()
    }
}

/// Compare two non-null floats using Weave's sort order:
/// `-0.0 == +0.0`, NaN equals NaN and sorts after all numbers (including `+inf`).
#[inline]
pub fn cmp_floats(a: f64, b: f64) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => {
            if a == 0.0 && b == 0.0 {
                Ordering::Equal
            } else {
                a.partial_cmp(&b).unwrap_or(Ordering::Equal)
            }
        }
    }
}

/// A hashable key cell for grouping, duplicate removal, and joining.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum KeyCell {
    Null,
    Int(i64),
    /// Canonicalized float bits ([`canonical_float_bits`]).
    Float(u64),
    Bool(bool),
    Str(Arc<str>),
    Date(i32),
    Datetime(i64),
    Duration(i64),
}

/// One column's cells, `None` where the cell is missing.
#[derive(Clone, Debug, PartialEq)]
pub enum Column {
    Int(Vec<Option<i64>>),
    Float(Vec<Option<f64>>),
    Bool(Vec<Option<bool>>),
    Str(Vec<Option<Arc<str>>>),
    /// Milliseconds since 1970-01-01 (no time zone).
    Datetime(Vec<Option<i64>>),
    /// Days since 1970-01-01.
    Date(Vec<Option<i32>>),
    /// Time span in milliseconds (may be negative).
    Duration(Vec<Option<i64>>),
}

/// The type of a [`Column`], without its cells.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ColumnType {
    Int,
    Float,
    Bool,
    Str,
    Datetime,
    Date,
    Duration,
}

impl ColumnType {
    /// The name shown to people.
    pub fn label(self) -> &'static str {
        match self {
            ColumnType::Int => "Integer",
            ColumnType::Float => "Float",
            ColumnType::Bool => "True/False",
            ColumnType::Str => "Text",
            ColumnType::Datetime => "Date and time",
            ColumnType::Date => "Date",
            ColumnType::Duration => "Duration",
        }
    }

    /// Parse a display label produced by [`ColumnType::label`].
    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "Integer" => Some(ColumnType::Int),
            "Float" => Some(ColumnType::Float),
            "True/False" => Some(ColumnType::Bool),
            "Text" => Some(ColumnType::Str),
            "Date and time" => Some(ColumnType::Datetime),
            "Date" => Some(ColumnType::Date),
            "Duration" => Some(ColumnType::Duration),
            _ => None,
        }
    }

    /// An empty column of this type with room for *cap* cells.
    pub fn empty_with_capacity(self, cap: usize) -> Column {
        match self {
            ColumnType::Int => Column::Int(Vec::with_capacity(cap)),
            ColumnType::Float => Column::Float(Vec::with_capacity(cap)),
            ColumnType::Bool => Column::Bool(Vec::with_capacity(cap)),
            ColumnType::Str => Column::Str(Vec::with_capacity(cap)),
            ColumnType::Datetime => Column::Datetime(Vec::with_capacity(cap)),
            ColumnType::Date => Column::Date(Vec::with_capacity(cap)),
            ColumnType::Duration => Column::Duration(Vec::with_capacity(cap)),
        }
    }
}

impl Column {
    pub fn len(&self) -> usize {
        match self {
            Column::Int(v) | Column::Datetime(v) | Column::Duration(v) => v.len(),
            Column::Float(v) => v.len(),
            Column::Bool(v) => v.len(),
            Column::Str(v) => v.len(),
            Column::Date(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The column type name.
    pub fn dtype(&self) -> &'static str {
        match self {
            Column::Int(_) => "Int64",
            Column::Float(_) => "Float64",
            Column::Bool(_) => "Boolean",
            Column::Str(_) => "String",
            Column::Datetime(_) => "Datetime(time_unit='ms', time_zone=None)",
            Column::Date(_) => "Date",
            Column::Duration(_) => "Duration(time_unit='ms')",
        }
    }

    /// The type of the cells.
    pub fn column_type(&self) -> ColumnType {
        match self {
            Column::Int(_) => ColumnType::Int,
            Column::Float(_) => ColumnType::Float,
            Column::Bool(_) => ColumnType::Bool,
            Column::Str(_) => ColumnType::Str,
            Column::Datetime(_) => ColumnType::Datetime,
            Column::Date(_) => ColumnType::Date,
            Column::Duration(_) => ColumnType::Duration,
        }
    }

    /// The friendly column type name shown to people.
    pub fn type_label(&self) -> &'static str {
        self.column_type().label()
    }

    pub fn is_null(&self, row: usize) -> bool {
        match self {
            Column::Int(v) | Column::Datetime(v) | Column::Duration(v) => v[row].is_none(),
            Column::Float(v) => v[row].is_none(),
            Column::Bool(v) => v[row].is_none(),
            Column::Str(v) => v[row].is_none(),
            Column::Date(v) => v[row].is_none(),
        }
    }

    /// Cell text for display, `None` when the cell is missing.
    /// Booleans read as `"true"` and `"false"`.
    pub fn text(&self, row: usize) -> Option<String> {
        match self {
            Column::Int(v) => v[row].map(|i| i.to_string()),
            Column::Float(v) => v[row].map(format_float),
            Column::Bool(v) => v[row].map(|b| if b { "true" } else { "false" }.to_string()),
            Column::Str(v) => v[row].as_ref().map(|s| s.to_string()),
            Column::Datetime(v) => v[row].map(datetime_text),
            Column::Date(v) => v[row].map(date_text),
            Column::Duration(v) => v[row].map(format_duration_ms),
        }
    }

    /// The cell as a native value (a date, datetime, or duration as text).
    pub fn value(&self, row: usize) -> Value {
        match self {
            Column::Int(v) => v[row].map_or(Value::None, Value::Int),
            Column::Float(v) => v[row].map_or(Value::None, Value::Float),
            Column::Bool(v) => v[row].map_or(Value::None, Value::Bool),
            Column::Str(v) => v[row].as_ref().map_or(Value::None, |s| Value::Str(s.clone())),
            Column::Datetime(_) | Column::Date(_) | Column::Duration(_) => {
                self.text(row).map_or(Value::None, Value::str)
            }
        }
    }

    /// A column containing the cells at *indices*. Errors when an index is
    /// out of bounds.
    pub fn take(&self, indices: &[usize]) -> Result<Column, String> {
        let len = self.len();
        fn gather<T: Clone>(v: &[T], indices: &[usize], len: usize) -> Result<Vec<T>, String> {
            let mut out = Vec::with_capacity(indices.len());
            for &i in indices {
                if i >= len {
                    return Err(format!("Row index {i} is out of range for a column with {len} rows."));
                }
                out.push(v[i].clone());
            }
            Ok(out)
        }
        Ok(match self {
            Column::Int(v) => Column::Int(gather(v, indices, len)?),
            Column::Float(v) => Column::Float(gather(v, indices, len)?),
            Column::Bool(v) => Column::Bool(gather(v, indices, len)?),
            Column::Str(v) => Column::Str(gather(v, indices, len)?),
            Column::Datetime(v) => Column::Datetime(gather(v, indices, len)?),
            Column::Date(v) => Column::Date(gather(v, indices, len)?),
            Column::Duration(v) => Column::Duration(gather(v, indices, len)?),
        })
    }

    /// A column keeping only the rows where *keep* is `true`. Errors when
    /// `keep.len()` differs from the column length.
    pub fn filtered(&self, keep: &[bool]) -> Result<Column, String> {
        if keep.len() != self.len() {
            return Err(format!(
                "Filter mask has {} values for a column with {} rows.",
                keep.len(),
                self.len()
            ));
        }
        fn pick<T: Clone>(v: &[T], keep: &[bool]) -> Vec<T> {
            v.iter().zip(keep).filter(|(_, k)| **k).map(|(x, _)| x.clone()).collect()
        }
        Ok(match self {
            Column::Int(v) => Column::Int(pick(v, keep)),
            Column::Float(v) => Column::Float(pick(v, keep)),
            Column::Bool(v) => Column::Bool(pick(v, keep)),
            Column::Str(v) => Column::Str(pick(v, keep)),
            Column::Datetime(v) => Column::Datetime(pick(v, keep)),
            Column::Date(v) => Column::Date(pick(v, keep)),
            Column::Duration(v) => Column::Duration(pick(v, keep)),
        })
    }

    /// Grouping and Remove Duplicates key for *row*:
    /// missing equals missing, all NaN share one key, `-0.0` equals `+0.0`.
    pub fn group_key(&self, row: usize) -> KeyCell {
        match self {
            Column::Int(v) => v[row].map_or(KeyCell::Null, KeyCell::Int),
            Column::Float(v) => v[row].map_or(KeyCell::Null, |f| KeyCell::Float(canonical_float_bits(f))),
            Column::Bool(v) => v[row].map_or(KeyCell::Null, KeyCell::Bool),
            Column::Str(v) => v[row].as_ref().map_or(KeyCell::Null, |s| KeyCell::Str(s.clone())),
            Column::Datetime(v) => v[row].map_or(KeyCell::Null, KeyCell::Datetime),
            Column::Date(v) => v[row].map_or(KeyCell::Null, KeyCell::Date),
            Column::Duration(v) => v[row].map_or(KeyCell::Null, KeyCell::Duration),
        }
    }

    /// Join key for *row*: `None` for missing cells and NaN (never matches),
    /// with `-0.0` equal to `+0.0`.
    pub fn join_key(&self, row: usize) -> Option<KeyCell> {
        match self {
            Column::Int(v) => v[row].map(KeyCell::Int),
            Column::Float(v) => {
                v[row].filter(|f| !f.is_nan()).map(|f| KeyCell::Float(canonical_float_bits(f)))
            }
            Column::Bool(v) => v[row].map(KeyCell::Bool),
            Column::Str(v) => v[row].as_ref().map(|s| KeyCell::Str(s.clone())),
            Column::Datetime(v) => v[row].map(KeyCell::Datetime),
            Column::Date(v) => v[row].map(KeyCell::Date),
            Column::Duration(v) => v[row].map(KeyCell::Duration),
        }
    }

    /// Compare two rows for sorting. Missing cells come last in both
    /// directions; NaN sorts after all numbers (before missing when
    /// ascending, first when descending); `-0.0` equals `+0.0`; text compares
    /// by Unicode scalar value unless *ignore_case* is `true`.
    pub fn cmp_rows(&self, a: usize, b: usize, descending: bool, ignore_case: bool) -> Ordering {
        let ord = match self {
            Column::Int(v) => match (v[a], v[b]) {
                (None, None) => return Ordering::Equal,
                (None, Some(_)) => return Ordering::Greater,
                (Some(_), None) => return Ordering::Less,
                (Some(x), Some(y)) => x.cmp(&y),
            },
            Column::Float(v) => match (v[a], v[b]) {
                (None, None) => return Ordering::Equal,
                (None, Some(_)) => return Ordering::Greater,
                (Some(_), None) => return Ordering::Less,
                (Some(x), Some(y)) => cmp_floats(x, y),
            },
            Column::Bool(v) => match (v[a], v[b]) {
                (None, None) => return Ordering::Equal,
                (None, Some(_)) => return Ordering::Greater,
                (Some(_), None) => return Ordering::Less,
                (Some(x), Some(y)) => x.cmp(&y),
            },
            Column::Str(v) => match (&v[a], &v[b]) {
                (None, None) => return Ordering::Equal,
                (None, Some(_)) => return Ordering::Greater,
                (Some(_), None) => return Ordering::Less,
                (Some(x), Some(y)) => {
                    if ignore_case {
                        cmp_str_ignore_case(x, y)
                    } else {
                        x.cmp(y)
                    }
                }
            },
            Column::Datetime(v) | Column::Duration(v) => match (v[a], v[b]) {
                (None, None) => return Ordering::Equal,
                (None, Some(_)) => return Ordering::Greater,
                (Some(_), None) => return Ordering::Less,
                (Some(x), Some(y)) => x.cmp(&y),
            },
            Column::Date(v) => match (v[a], v[b]) {
                (None, None) => return Ordering::Equal,
                (None, Some(_)) => return Ordering::Greater,
                (Some(_), None) => return Ordering::Less,
                (Some(x), Some(y)) => x.cmp(&y),
            },
        };
        if descending { ord.reverse() } else { ord }
    }
}

/// Case-fold *s* consistently across Sort, Filter, and column search.
/// Uses `str::to_lowercase` so context-sensitive characters such as Greek
/// final sigma (`"ΟΔΟΣ"` / `"οδος"`) compare equal.
pub fn fold_case(s: &str) -> String {
    s.to_lowercase()
}

/// Compare two strings ignoring case using the same folding as [`fold_case`].
pub fn cmp_str_ignore_case(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        return a.bytes().map(|x| x.to_ascii_lowercase()).cmp(b.bytes().map(|x| x.to_ascii_lowercase()));
    }
    fold_case(a).cmp(&fold_case(b))
}

/// A table: named, typed columns of equal length, with columns shared via
/// [`Arc`] so cloning and column-level transforms avoid copying cell data.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table {
    names: Vec<String>,
    columns: Vec<Arc<Column>>,
}

impl Table {
    /// Build a table from owned columns. Errors when names and columns do not
    /// match in count or when columns differ in length.
    pub fn new(names: Vec<String>, columns: Vec<Column>) -> Result<Table, String> {
        let shared = columns.into_iter().map(Arc::new).collect();
        Table::from_columns(names, shared)
    }

    /// Build a table from shared columns. Errors when names and columns do not
    /// match in count or when columns differ in length.
    pub fn from_columns(names: Vec<String>, columns: Vec<Arc<Column>>) -> Result<Table, String> {
        if names.len() != columns.len() {
            return Err(format!("{} names for {} columns", names.len(), columns.len()));
        }
        if let Some(first) = columns.first()
            && let Some(c) = columns.iter().position(|c| c.len() != first.len())
        {
            return Err(format!(
                "column {:?} has {} rows, column {:?} {}",
                names[c],
                columns[c].len(),
                names[0],
                first.len()
            ));
        }
        Ok(Table { names, columns })
    }

    /// Convert any [`TableSource`] (for example from a plugin or host) into a
    /// shared [`Table`], keeping typed columns where all non-null cells parse
    /// cleanly and falling back to text otherwise.
    pub fn from_source(source: &dyn TableSource) -> Table {
        let raw_names = source.columns();
        let (names, _, _) = normalize_column_names(raw_names);
        let dtypes = source.dtypes();
        let n_rows = source.rows();
        let mut columns = Vec::with_capacity(names.len());
        for c in 0..names.len() {
            let dtype = dtypes.get(c).map(String::as_str).unwrap_or("");
            let col = column_from_source(source, n_rows, c, dtype);
            columns.push(Arc::new(col));
        }
        Table { names, columns }
    }

    /// Number of rows.
    pub fn height(&self) -> usize {
        self.columns.first().map_or(0, |c| c.len())
    }

    /// Number of columns.
    pub fn width(&self) -> usize {
        self.columns.len()
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn columns(&self) -> &[Arc<Column>] {
        &self.columns
    }

    /// The index of column *name*, or [`missing_column_error`].
    pub fn column_index(&self, name: &str) -> Result<usize, String> {
        self.names.iter().position(|n| n == name).ok_or_else(|| missing_column_error(name, &self.names))
    }

    /// The column named *name*, or [`missing_column_error`].
    pub fn column(&self, name: &str) -> Result<&Arc<Column>, String> {
        let idx = self.column_index(name)?;
        Ok(&self.columns[idx])
    }

    /// Select rows by index, in the given order.
    pub fn take_rows(&self, indices: &[usize]) -> Result<Table, String> {
        let h = self.height();
        if let Some(&bad) = indices.iter().find(|&&i| i >= h) {
            return Err(format!("Row index {bad} is out of range for a table with {h} rows."));
        }
        let mut columns = Vec::with_capacity(self.columns.len());
        for col in &self.columns {
            columns.push(Arc::new(col.take(indices)?));
        }
        Ok(Table { names: self.names.clone(), columns })
    }

    /// Keep rows where *mask* is `true`.
    pub fn filter_mask(&self, mask: &[bool]) -> Result<Table, String> {
        let h = self.height();
        if mask.len() != h {
            return Err(format!("Filter mask has {} values for a table with {h} rows.", mask.len()));
        }
        let mut columns = Vec::with_capacity(self.columns.len());
        for col in &self.columns {
            columns.push(Arc::new(col.filtered(mask)?));
        }
        Ok(Table { names: self.names.clone(), columns })
    }

    /// The table without rows where every cell is missing.
    pub fn without_empty_rows(&self) -> Table {
        let h = self.height();
        let keep: Vec<bool> = (0..h).map(|r| self.columns.iter().any(|c| !c.is_null(r))).collect();
        if keep.iter().all(|k| *k) {
            return self.clone();
        }
        self.filter_mask(&keep).expect("keep matches height")
    }

    /// Take and order the listed columns without copying cell data.
    pub fn select_columns(&self, names: &[&str]) -> Result<Table, String> {
        let mut seen = HashSet::with_capacity(names.len());
        let mut out_names = Vec::with_capacity(names.len());
        let mut out_cols = Vec::with_capacity(names.len());
        for &name in names {
            if !seen.insert(name) {
                return Err(format!("Column {name:?} is listed more than once."));
            }
            let idx = self.column_index(name)?;
            out_names.push(self.names[idx].clone());
            out_cols.push(self.columns[idx].clone());
        }
        Ok(Table { names: out_names, columns: out_cols })
    }

    /// Drop the listed columns without copying the remaining cell data.
    pub fn drop_columns(&self, names: &[&str]) -> Result<Table, String> {
        let mut drop_idx = HashSet::with_capacity(names.len());
        for &name in names {
            drop_idx.insert(self.column_index(name)?);
        }
        let mut out_names = Vec::with_capacity(self.names.len() - drop_idx.len());
        let mut out_cols = Vec::with_capacity(self.columns.len() - drop_idx.len());
        for (i, (name, col)) in self.names.iter().zip(&self.columns).enumerate() {
            if !drop_idx.contains(&i) {
                out_names.push(name.clone());
                out_cols.push(col.clone());
            }
        }
        Ok(Table { names: out_names, columns: out_cols })
    }

    /// Reorder columns without copying cell data. Every existing column must
    /// appear once.
    pub fn reorder_columns(&self, names: &[&str]) -> Result<Table, String> {
        let out = self.select_columns(names)?;
        if out.width() != self.width() {
            let missing: Vec<&str> =
                self.names.iter().filter(|n| !names.contains(&n.as_str())).map(String::as_str).collect();
            return Err(format!(
                "Cannot reorder columns: missing {} from the new order.",
                missing.iter().map(|n| format!("{n:?}")).collect::<Vec<_>>().join(", ")
            ));
        }
        Ok(out)
    }

    /// Rename columns in one pass without copying cell data. Applies
    /// [`normalize_column_names`] to the resulting names so blanks and
    /// collisions obey the naming rule.
    pub fn rename_columns(&self, renames: &[(&str, &str)]) -> Result<Table, String> {
        let mut next = self.names.clone();
        let mut seen = HashSet::with_capacity(renames.len());
        for &(old, new_name) in renames {
            if !seen.insert(old) {
                return Err(format!("Column {old:?} is renamed more than once."));
            }
            let idx = self.column_index(old)?;
            next[idx] = new_name.to_string();
        }
        let (names, _, _) = normalize_column_names(next);
        Ok(Table { names, columns: self.columns.clone() })
    }

    /// Composite grouping and Remove Duplicates key for *row*.
    pub fn group_key(&self, col_indices: &[usize], row: usize) -> Vec<KeyCell> {
        col_indices.iter().map(|&c| self.columns[c].group_key(row)).collect()
    }

    /// Composite join key for *row*. Returns `None` if any key cell is
    /// missing or NaN.
    pub fn join_key(&self, col_indices: &[usize], row: usize) -> Option<Vec<KeyCell>> {
        let mut key = Vec::with_capacity(col_indices.len());
        for &c in col_indices {
            key.push(self.columns[c].join_key(row)?);
        }
        Some(key)
    }

    /// Convert the table into `{column: [cells]}`.
    pub fn to_columns_map(&self) -> IndexMap<String, Value> {
        let h = self.height();
        let mut m = IndexMap::with_capacity(self.names.len());
        for (name, c) in self.names.iter().zip(&self.columns) {
            m.insert(name.clone(), Value::list((0..h).map(|r| c.value(r)).collect()));
        }
        m
    }

    /// Convert the table into `[{column: cell}, ...]`.
    pub fn to_rows_list(&self) -> Value {
        let h = self.height();
        let w = self.width();
        let mut rows = Vec::with_capacity(h);
        for r in 0..h {
            let mut row = IndexMap::with_capacity(w);
            for (name, col) in self.names.iter().zip(&self.columns) {
                row.insert(name.clone(), col.value(r));
            }
            rows.push(Value::map(row));
        }
        Value::list(rows)
    }

    /// Put the table on a wire as a `Value::Opaque`.
    pub fn into_value(self) -> Value {
        Value::Opaque(Arc::new(self))
    }

    /// Borrow the [`Table`] inside *v*, if *v* holds one directly.
    pub fn of(v: &Value) -> Option<&Table> {
        match v {
            Value::Opaque(o) => o.as_any().downcast_ref::<Table>(),
            _ => None,
        }
    }
}

impl Opaque for Table {
    fn type_name(&self) -> String {
        "DataFrame".into()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    /// `{column: [cells]}`, keeping `Value::None` for missing and ISO text for dates.
    fn to_native(&self) -> Option<Value> {
        Some(Value::map(self.to_columns_map()))
    }
    fn as_table(&self) -> Option<&dyn TableSource> {
        Some(self)
    }
}

impl TableSource for Table {
    fn rows(&self) -> usize {
        self.height()
    }
    fn columns(&self) -> Vec<String> {
        self.names.clone()
    }
    fn dtypes(&self) -> Vec<String> {
        self.columns.iter().map(|c| c.dtype().to_string()).collect()
    }
    fn cell_text(&self, row: usize, col: usize) -> String {
        if row >= self.height() || col >= self.width() {
            return String::new();
        }
        self.columns[col].text(row).unwrap_or_default()
    }
    fn is_null(&self, row: usize, col: usize) -> bool {
        if row >= self.height() || col >= self.width() {
            return true;
        }
        self.columns[col].is_null(row)
    }
}

/// `"{h} rows × {w} cols"`, or `"empty"` without a table.
pub fn shape_text(table: Option<&Table>) -> String {
    match table {
        None => "empty".into(),
        Some(t) => {
            let r = t.height();
            let c = t.width();
            format!(
                "{r} {} × {c} {}",
                if r == 1 { "row" } else { "rows" },
                if c == 1 { "col" } else { "cols" }
            )
        }
    }
}

/// The display payload describing *table*'s columns (`[{"name", "type"}]`),
/// or `Value::None` when no table is connected.
pub fn columns_display(table: Option<&Table>) -> Value {
    let Some(t) = table else {
        return Value::None;
    };
    let mut items = Vec::with_capacity(t.width());
    for (name, col) in t.names().iter().zip(t.columns()) {
        let mut entry = IndexMap::with_capacity(2);
        entry.insert("name".into(), Value::str(name.as_str()));
        entry.insert("type".into(), Value::str(col.type_label()));
        items.push(Value::Map(Arc::new(entry)));
    }
    Value::list(items)
}

/// Send column names and types as displays for all column-chooser controls in
/// *control_names*. Pass `None` to clear them when no table is connected.
/// Call this before validating node settings so columns still arrive when a
/// run ends in an error.
pub fn publish_columns(
    ctx: &mut crate::node::Context,
    control_names: &[impl AsRef<str>],
    table: Option<&Table>,
) {
    let payload = columns_display(table);
    for name in control_names {
        ctx.display(name.as_ref(), payload.clone());
    }
}

/// Apply the column naming rule from `docs/TABLES_PLAN.md` section 2:
/// - Blank/whitespace-only names become `column_{i}` with the 1-based position.
/// - The first column with a given non-blank name always keeps it.
/// - Duplicates and blanks pick `_1`, `_2`, ... using the next free number
///   that is neither already assigned nor present anywhere in the input.
///
/// Tracks the next candidate suffix per base name so many equal names run in
/// linear time. Returns `(names, empty_count, duplicate_count)`.
pub fn normalize_column_names(raw: impl IntoIterator<Item = String>) -> (Vec<String>, usize, usize) {
    let raw: Vec<String> = raw.into_iter().collect();
    let mut reserved: HashSet<String> = HashSet::with_capacity(raw.len());
    for given in &raw {
        if !given.trim().is_empty() {
            reserved.insert(given.clone());
        }
    }

    let mut used: HashSet<String> = HashSet::with_capacity(raw.len());
    let mut next_suffix: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::with_capacity(raw.len());
    let mut empty_count = 0usize;
    let mut dup_count = 0usize;

    let pick_free = |base: &str,
                     reserved: &HashSet<String>,
                     used: &HashSet<String>,
                     next_suffix: &mut HashMap<String, usize>|
     -> String {
        let mut k = next_suffix.get(base).copied().unwrap_or(1);
        loop {
            let candidate = format!("{base}_{k}");
            k += 1;
            if !reserved.contains(&candidate) && !used.contains(&candidate) {
                next_suffix.insert(base.to_string(), k);
                return candidate;
            }
        }
    };

    for (i, given) in raw.into_iter().enumerate() {
        let name = if given.trim().is_empty() {
            empty_count += 1;
            let base = format!("column_{}", i + 1);
            if !reserved.contains(&base) && !used.contains(&base) {
                base
            } else {
                pick_free(&base, &reserved, &used, &mut next_suffix)
            }
        } else if !used.contains(&given) {
            given
        } else {
            dup_count += 1;
            pick_free(&given, &reserved, &used, &mut next_suffix)
        };
        used.insert(name.clone());
        out.push(name);
    }
    (out, empty_count, dup_count)
}

/// Standard error message for a column name that does not exist in *available*.
/// Lists up to [`MAX_LISTED_COLUMNS`] columns, then `"and N more"`.
pub fn missing_column_error(name: &str, available: &[String]) -> String {
    if available.is_empty() {
        return format!("Column {name:?} does not exist. The table has no columns.");
    }
    if available.len() <= MAX_LISTED_COLUMNS {
        return format!("Column {name:?} does not exist. Available columns: {}.", available.join(", "));
    }
    let shown = available[..MAX_LISTED_COLUMNS].join(", ");
    let extra = available.len() - MAX_LISTED_COLUMNS;
    format!("Column {name:?} does not exist. Available columns: {shown}, and {extra} more.")
}

/// Build a [`Table`] from a 1-D or 2-D [`Array`] without routing integers
/// through `f64`. Returns an error naming the column if a `u64` value exceeds
/// `i64::MAX`.
pub fn table_from_array(a: &Array) -> Result<Table, String> {
    let (rows, cols) = match a.shape() {
        [n] => (*n, 1),
        [r, c] => (*r, *c),
        other => {
            return Err(format!(
                "Cannot make a table from a {}-D array; expected a 1-D or 2-D array.",
                other.len()
            ));
        }
    };
    let (names, _, _) = normalize_column_names((0..cols).map(|_| String::new()));
    let mut columns = Vec::with_capacity(cols);
    let has_validity = a.validity().is_some();

    macro_rules! int_col {
        ($t:ty, $col:expr) => {{
            let slice = a.as_slice::<$t>().expect("dtype matched");
            let mut v = Vec::with_capacity(rows);
            for r in 0..rows {
                if has_validity && !a.is_valid(r) {
                    v.push(None);
                } else {
                    v.push(Some(i64::from(slice[r * cols + $col])));
                }
            }
            Column::Int(v)
        }};
    }

    for (c, col_name) in names.iter().enumerate() {
        let col = match a.dtype() {
            DType::Bool => {
                let slice = a.as_slice::<bool>().expect("dtype matched");
                let mut v = Vec::with_capacity(rows);
                for r in 0..rows {
                    if has_validity && !a.is_valid(r) {
                        v.push(None);
                    } else {
                        v.push(Some(slice[r * cols + c]));
                    }
                }
                Column::Bool(v)
            }
            DType::I8 => int_col!(i8, c),
            DType::I16 => int_col!(i16, c),
            DType::I32 => int_col!(i32, c),
            DType::I64 => int_col!(i64, c),
            DType::U8 => int_col!(u8, c),
            DType::U16 => int_col!(u16, c),
            DType::U32 => int_col!(u32, c),
            DType::U64 => {
                let slice = a.as_slice::<u64>().expect("dtype matched");
                let mut v = Vec::with_capacity(rows);
                for r in 0..rows {
                    if has_validity && !a.is_valid(r) {
                        v.push(None);
                    } else {
                        let x = slice[r * cols + c];
                        let i = i64::try_from(x).map_err(|_| {
                            format!(
                                "Column {col_name:?} has integer {x} at row {r}, which exceeds the 64-bit signed integer limit."
                            )
                        })?;
                        v.push(Some(i));
                    }
                }
                Column::Int(v)
            }
            DType::F32 => {
                let slice = a.as_slice::<f32>().expect("dtype matched");
                let mut v = Vec::with_capacity(rows);
                for r in 0..rows {
                    if has_validity && !a.is_valid(r) {
                        v.push(None);
                    } else {
                        v.push(Some(f64::from(slice[r * cols + c])));
                    }
                }
                Column::Float(v)
            }
            DType::F64 => {
                let slice = a.as_slice::<f64>().expect("dtype matched");
                let mut v = Vec::with_capacity(rows);
                for r in 0..rows {
                    if has_validity && !a.is_valid(r) {
                        v.push(None);
                    } else {
                        v.push(Some(slice[r * cols + c]));
                    }
                }
                Column::Float(v)
            }
            DType::C64 | DType::C128 => {
                let mut v = Vec::with_capacity(rows);
                for r in 0..rows {
                    if has_validity && !a.is_valid(r) {
                        v.push(None);
                    } else {
                        v.push(Some(Arc::from(a.cell_text(r, c))));
                    }
                }
                Column::Str(v)
            }
        };
        columns.push(Arc::new(col));
    }
    Table::from_columns(names, columns)
}

/// Convert one column of a [`TableSource`] into a typed [`Column`], falling
/// back to text if any non-null cell does not parse as the declared dtype.
fn column_from_source(source: &dyn TableSource, rows: usize, col: usize, dtype: &str) -> Column {
    if dtype.starts_with("Int") || dtype.starts_with("UInt") {
        let mut out = Vec::with_capacity(rows);
        let mut ok = true;
        for r in 0..rows {
            if source.is_null(r, col) {
                out.push(None);
            } else if let Ok(i) = source.cell_text(r, col).parse::<i64>() {
                out.push(Some(i));
            } else {
                ok = false;
                break;
            }
        }
        if ok {
            return Column::Int(out);
        }
    } else if dtype.starts_with("Float") {
        let mut out = Vec::with_capacity(rows);
        let mut ok = true;
        for r in 0..rows {
            if source.is_null(r, col) {
                out.push(None);
            } else if let Ok(f) = source.cell_text(r, col).parse::<f64>() {
                out.push(Some(f));
            } else {
                ok = false;
                break;
            }
        }
        if ok {
            return Column::Float(out);
        }
    } else if dtype == "Boolean" || dtype == "Bool" {
        let mut out = Vec::with_capacity(rows);
        let mut ok = true;
        for r in 0..rows {
            if source.is_null(r, col) {
                out.push(None);
            } else {
                match source.cell_text(r, col).as_str() {
                    "true" | "True" => out.push(Some(true)),
                    "false" | "False" => out.push(Some(false)),
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
        }
        if ok {
            return Column::Bool(out);
        }
    } else if dtype == "Date" {
        let mut out = Vec::with_capacity(rows);
        let mut ok = true;
        for r in 0..rows {
            if source.is_null(r, col) {
                out.push(None);
            } else if let Some(d) = parse_iso_date(&source.cell_text(r, col)) {
                out.push(Some(d));
            } else {
                ok = false;
                break;
            }
        }
        if ok {
            return Column::Date(out);
        }
    } else if dtype.starts_with("Datetime") {
        let mut out = Vec::with_capacity(rows);
        let mut ok = true;
        for r in 0..rows {
            if source.is_null(r, col) {
                out.push(None);
            } else if let Some((ms, false)) = parse_iso_datetime(&source.cell_text(r, col)) {
                out.push(Some(ms));
            } else {
                ok = false;
                break;
            }
        }
        if ok {
            return Column::Datetime(out);
        }
    } else if dtype.starts_with("Duration") {
        let mut out = Vec::with_capacity(rows);
        let mut ok = true;
        for r in 0..rows {
            if source.is_null(r, col) {
                out.push(None);
            } else if let Some(ms) = parse_duration_ms(&source.cell_text(r, col)) {
                out.push(Some(ms));
            } else {
                ok = false;
                break;
            }
        }
        if ok {
            return Column::Duration(out);
        }
    }

    let mut text = Vec::with_capacity(rows);
    for r in 0..rows {
        if source.is_null(r, col) {
            text.push(None);
        } else {
            text.push(Some(Arc::from(source.cell_text(r, col))));
        }
    }
    Column::Str(text)
}

// --- dates ------------------------------------------------------------------

/// The civil date of *days* since 1970-01-01 (Howard Hinnant's algorithm).
pub fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// Days since 1970-01-01 of a civil date.
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (i64::from(m) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Whether `(y, m, d)` is a valid Gregorian calendar date.
pub fn is_valid_date(y: i64, m: u32, d: u32) -> bool {
    if !(1..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return false;
    }
    let days = days_from_civil(y, m, d);
    civil(days) == (y, m, d)
}

/// Parse an ISO calendar date (`YYYY-MM-DD`) into days since 1970-01-01.
pub fn parse_iso_date(raw: &str) -> Option<i32> {
    let s = raw.trim();
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    if !b[0..4].iter().all(u8::is_ascii_digit)
        || !b[5..7].iter().all(u8::is_ascii_digit)
        || !b[8..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let y: i64 = s[0..4].parse().ok()?;
    let m: u32 = s[5..7].parse().ok()?;
    let d: u32 = s[8..10].parse().ok()?;
    if !is_valid_date(y, m, d) {
        return None;
    }
    i32::try_from(days_from_civil(y, m, d)).ok()
}

/// Parse an ISO date and time (`YYYY-MM-DD[ Tt]HH:MM[:SS[.frac]][Zz]`) into
/// `(milliseconds since 1970-01-01, has_z)`. Only accepts fractional seconds
/// that fit losslessly in milliseconds.
pub fn parse_iso_datetime(raw: &str) -> Option<(i64, bool)> {
    let s = raw.trim();
    let b = s.as_bytes();
    if b.len() < 16 {
        return None;
    }
    if b[10] != b' ' && b[10] != b'T' && b[10] != b't' {
        return None;
    }
    let days = parse_iso_date(&s[..10])?;
    let mut time_str = &s[11..];
    let has_z = if let Some(stripped) = time_str.strip_suffix(['Z', 'z']) {
        time_str = stripped;
        true
    } else {
        false
    };
    let (hms, frac) = match time_str.split_once('.') {
        Some((h, f)) => (h, Some(f)),
        None => (time_str, None),
    };
    let hb = hms.as_bytes();
    let (h, mi, sec): (i64, i64, i64) = if hb.len() == 5 && hb[2] == b':' {
        if !hb[0..2].iter().all(u8::is_ascii_digit) || !hb[3..5].iter().all(u8::is_ascii_digit) {
            return None;
        }
        (hms[0..2].parse().ok()?, hms[3..5].parse().ok()?, 0)
    } else if hb.len() == 8 && hb[2] == b':' && hb[5] == b':' {
        if !hb[0..2].iter().all(u8::is_ascii_digit)
            || !hb[3..5].iter().all(u8::is_ascii_digit)
            || !hb[6..8].iter().all(u8::is_ascii_digit)
        {
            return None;
        }
        (hms[0..2].parse().ok()?, hms[3..5].parse().ok()?, hms[6..8].parse().ok()?)
    } else {
        return None;
    };
    if !(0..=23).contains(&h) || !(0..=59).contains(&mi) || !(0..=59).contains(&sec) {
        return None;
    }
    let mut ms: i64 = 0;
    if let Some(f) = frac {
        if f.is_empty() || !f.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        // Only accept fractional seconds that fit losslessly in milliseconds (trailing zeros OK).
        if f.len() > 3 && !f[3..].bytes().all(|c| c == b'0') {
            return None;
        }
        let fb = f.as_bytes();
        let d0 = i64::from(fb[0] - b'0');
        let d1 = i64::from(fb.get(1).copied().unwrap_or(b'0') - b'0');
        let d2 = i64::from(fb.get(2).copied().unwrap_or(b'0') - b'0');
        ms = d0 * 100 + d1 * 10 + d2;
    }
    Some((i64::from(days) * 86_400_000 + ((h * 60 + mi) * 60 + sec) * 1000 + ms, has_z))
}

/// ISO text of a `datetime` (`2024-01-02 03:04:05`, microseconds shown when
/// there are milliseconds).
pub fn datetime_text(ms: i64) -> String {
    let (days, rem) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    let (y, m, d) = civil(days);
    let (h, mi, s, milli) = (rem / 3_600_000, rem / 60_000 % 60, rem / 1000 % 60, rem % 1000);
    let mut out = format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}");
    if milli != 0 {
        out.push_str(&format!(".{:06}", milli * 1000));
    }
    out
}

/// ISO text of a `date` (`2024-01-02`).
pub fn date_text(days: i32) -> String {
    let (y, m, d) = civil(i64::from(days));
    format!("{y:04}-{m:02}-{d:02}")
}

/// Format a duration in milliseconds as `1 d 02:03:04.5`:
/// days only when non-zero, fractional seconds only when non-zero (trailing
/// zeros trimmed), and a leading `-` when negative.
pub fn format_duration_ms(ms: i64) -> String {
    let neg = ms < 0;
    let abs = ms.unsigned_abs();
    let total_s = abs / 1000;
    let milli = abs % 1000;
    let days = total_s / 86_400;
    let rem_s = total_s % 86_400;
    let h = rem_s / 3600;
    let m = (rem_s / 60) % 60;
    let s = rem_s % 60;

    let mut out = String::new();
    if neg {
        out.push('-');
    }
    if days > 0 {
        out.push_str(&format!("{days} d "));
    }
    out.push_str(&format!("{h:02}:{m:02}:{s:02}"));
    if milli != 0 {
        if milli.is_multiple_of(100) {
            out.push_str(&format!(".{}", milli / 100));
        } else if milli.is_multiple_of(10) {
            out.push_str(&format!(".{:02}", milli / 10));
        } else {
            out.push_str(&format!(".{milli:03}"));
        }
    }
    out
}

/// Parse a duration string written as `1 d 02:03:04.5`, `-00:05:00`, or
/// `HH:MM:SS[.frac]` into milliseconds. Fractional seconds beyond
/// milliseconds are accepted only when all extra digits are `'0'`.
pub fn parse_duration_ms(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    if rest.is_empty() {
        return None;
    }

    let (days, time_str): (u128, &str) = if let Some((d_part, t_part)) = rest.split_once('d') {
        let d_trim = d_part.trim_end();
        if d_trim.is_empty() || !d_trim.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let d_val: u128 = d_trim.parse().ok()?;
        let t_trim = t_part.trim_start();
        if t_trim.is_empty() {
            return None;
        }
        (d_val, t_trim)
    } else {
        (0, rest)
    };

    let (hms, frac) = match time_str.split_once('.') {
        Some((h, f)) => (h, Some(f)),
        None => (time_str, None),
    };
    let mut parts = hms.split(':');
    let h_str = parts.next()?;
    let m_str = parts.next()?;
    let s_str = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if h_str.is_empty()
        || !h_str.bytes().all(|b| b.is_ascii_digit())
        || m_str.len() != 2
        || !m_str.bytes().all(|b| b.is_ascii_digit())
        || s_str.len() != 2
        || !s_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let h: u128 = h_str.parse().ok()?;
    let mi: u128 = m_str.parse().ok()?;
    let sec: u128 = s_str.parse().ok()?;
    if mi >= 60 || sec >= 60 {
        return None;
    }
    if days > 0 && h >= 24 {
        return None;
    }

    let mut ms_frac: u128 = 0;
    if let Some(f) = frac {
        if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        if f.len() > 3 && !f[3..].bytes().all(|b| b == b'0') {
            return None;
        }
        let fb = f.as_bytes();
        let d0 = u128::from(fb[0] - b'0');
        let d1 = u128::from(fb.get(1).copied().unwrap_or(b'0') - b'0');
        let d2 = u128::from(fb.get(2).copied().unwrap_or(b'0') - b'0');
        ms_frac = d0 * 100 + d1 * 10 + d2;
    }

    let total_ms = days
        .checked_mul(86_400_000)?
        .checked_add(h.checked_mul(3_600_000)?)?
        .checked_add(mi.checked_mul(60_000)?)?
        .checked_add(sec.checked_mul(1000)?)?
        .checked_add(ms_frac)?;

    if neg {
        if total_ms == (i64::MAX as u128) + 1 {
            Some(i64::MIN)
        } else {
            i64::try_from(total_ms).ok().map(|v| -v)
        }
    } else {
        i64::try_from(total_ms).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn dates_round_trip_and_format() {
        let days = days_from_civil(2024, 1, 2);
        assert_eq!(civil(days), (2024, 1, 2));
        assert_eq!(date_text(days as i32), "2024-01-02");
        assert_eq!(parse_iso_date("2024-01-02"), Some(days as i32));
        assert_eq!(parse_iso_date("2024-02-30"), None);

        let ms = days * 86_400_000 + ((3 * 60 + 4) * 60 + 5) * 1000;
        assert_eq!(datetime_text(ms), "2024-01-02 03:04:05");
        assert_eq!(datetime_text(ms + 250), "2024-01-02 03:04:05.250000");
        assert_eq!(datetime_text(-1), "1969-12-31 23:59:59.999000");
        assert_eq!(parse_iso_datetime("2024-01-02 03:04:05.250000"), Some((ms + 250, false)));
        assert_eq!(parse_iso_datetime("2024-01-02T03:04:05Z"), Some((ms, true)));
        assert_eq!(parse_iso_datetime("2024-01-02 03:04:05.123456"), None);
    }

    #[test]
    fn table_reads_through_trait_and_distinguishes_null_from_text() {
        let t = Table::new(
            vec!["n".into(), "flag".into(), "s".into()],
            vec![
                Column::Int(vec![Some(1), None]),
                Column::Bool(vec![Some(true), Some(false)]),
                Column::Str(vec![Some("null".into()), Some("".into())]),
            ],
        )
        .unwrap();
        let v = t.into_value();
        let src = match &v {
            Value::Opaque(o) => o.as_table().unwrap(),
            _ => unreachable!(),
        };
        assert_eq!((src.rows(), src.columns()), (2, vec!["n".to_string(), "flag".into(), "s".into()]));
        assert!(!src.is_null(0, 0));
        assert!(src.is_null(1, 0));
        assert_eq!(src.cell_text(1, 0), "");
        assert_eq!([src.cell_text(0, 1), src.cell_text(1, 1)], ["true", "false"]);
        assert!(!src.is_null(0, 2), "literal text 'null' is not missing");
        assert_eq!(src.cell_text(0, 2), "null");
        assert!(!src.is_null(1, 2), "empty text is not missing");
        assert_eq!(src.cell_text(1, 2), "");
        assert_eq!(shape_text(Table::of(&v)), "2 rows × 3 cols");
        assert!(Table::new(vec!["a".into()], vec![]).is_err());
        assert!(
            Table::new(vec!["a".into(), "b".into()], vec![Column::Int(vec![Some(1)]), Column::Int(vec![])])
                .is_err()
        );
    }

    #[test]
    fn column_name_rule_handles_blanks_and_duplicates() {
        let (names, empty, dups) = normalize_column_names(
            ["name", "name", "", "name_1", "name", "   ", "column_7", ""].into_iter().map(String::from),
        );
        assert_eq!(empty, 3);
        assert_eq!(dups, 2);
        assert_eq!(
            names,
            ["name", "name_2", "column_3", "name_1", "name_3", "column_6", "column_7", "column_8"]
        );

        let (names2, empty2, dups2) =
            normalize_column_names(["name_1", "name", "name"].into_iter().map(String::from));
        assert_eq!(empty2, 0);
        assert_eq!(dups2, 1);
        assert_eq!(names2, ["name_1", "name", "name_2"]);

        let (names3, empty3, dups3) =
            normalize_column_names(["name", "name", "name_1"].into_iter().map(String::from));
        assert_eq!(empty3, 0);
        assert_eq!(dups3, 1);
        assert_eq!(names3, ["name", "name_2", "name_1"]);

        let (names4, empty4, dups4) = normalize_column_names(["", "column_1"].into_iter().map(String::from));
        assert_eq!(empty4, 1);
        assert_eq!(dups4, 0);
        assert_eq!(names4, ["column_1_1", "column_1"]);

        let (names5, _, _) = normalize_column_names(["column_2", ""].into_iter().map(String::from));
        assert_eq!(names5, ["column_2", "column_2_1"]);

        let (names6, _, _) =
            normalize_column_names(["", "column_1", "column_1_1"].into_iter().map(String::from));
        assert_eq!(names6, ["column_1_2", "column_1", "column_1_1"]);

        // 10,000 identical names finish cleanly and uniquely in linear time.
        let (many, many_empty, many_dups) =
            normalize_column_names(std::iter::repeat_n("x".to_string(), 10_000));
        assert_eq!(many_empty, 0);
        assert_eq!(many_dups, 9_999);
        assert_eq!(many[0], "x");
        assert_eq!(many[1], "x_1");
        assert_eq!(many[9_999], "x_9999");
    }

    #[test]
    fn missing_column_error_caps_at_twenty() {
        let none = missing_column_error("x", &[]);
        assert_eq!(none, "Column \"x\" does not exist. The table has no columns.");

        let three: Vec<String> = (1..=3).map(|i| format!("c{i}")).collect();
        let err3 = missing_column_error("z", &three);
        assert_eq!(err3, "Column \"z\" does not exist. Available columns: c1, c2, c3.");

        let thirty_four: Vec<String> = (1..=34).map(|i| format!("c{i}")).collect();
        let err34 = missing_column_error("missing", &thirty_four);
        assert!(err34.contains("Column \"missing\" does not exist."));
        assert!(err34.contains("c20, and 14 more."));
        assert!(!err34.contains("c21"));
    }

    #[test]
    fn row_and_column_operations_share_columns() {
        let t = Table::new(
            vec!["a".into(), "b".into(), "c".into()],
            vec![
                Column::Int(vec![Some(10), Some(20), Some(30)]),
                Column::Str(vec![Some("x".into()), Some("y".into()), Some("z".into())]),
                Column::Bool(vec![Some(true), None, Some(false)]),
            ],
        )
        .unwrap();

        let sel = t.select_columns(&["c", "a"]).unwrap();
        assert_eq!(sel.names(), ["c", "a"]);
        assert!(Arc::ptr_eq(&sel.columns()[0], &t.columns()[2]));
        assert!(Arc::ptr_eq(&sel.columns()[1], &t.columns()[0]));
        assert!(t.select_columns(&["nope"]).unwrap_err().contains("Available columns: a, b, c."));
        assert!(t.select_columns(&["a", "a"]).is_err());

        let dropped = t.drop_columns(&["b"]).unwrap();
        assert_eq!(dropped.names(), ["a", "c"]);
        assert!(Arc::ptr_eq(&dropped.columns()[0], &t.columns()[0]));
        assert!(Arc::ptr_eq(&dropped.columns()[1], &t.columns()[2]));
        assert!(t.drop_columns(&["missing"]).unwrap_err().contains("Column \"missing\""));

        let reordered = t.reorder_columns(&["c", "a", "b"]).unwrap();
        assert_eq!(reordered.names(), ["c", "a", "b"]);
        assert!(t.reorder_columns(&["a", "b"]).is_err());

        let renamed = t.rename_columns(&[("a", "b"), ("b", "a")]).unwrap();
        assert_eq!(renamed.names(), ["b", "a", "c"]);
        assert!(Arc::ptr_eq(&renamed.columns()[0], &t.columns()[0]));

        let renamed_dup = t.rename_columns(&[("a", "b"), ("c", "")]).unwrap();
        assert_eq!(renamed_dup.names(), ["b", "b_1", "column_3"]);

        let renamed_reserve = Table::new(
            vec!["name".into(), "a".into(), "name_1".into()],
            t.columns().iter().map(|c| (**c).clone()).collect(),
        )
        .unwrap()
        .rename_columns(&[("a", "name")])
        .unwrap();
        assert_eq!(renamed_reserve.names(), ["name", "name_2", "name_1"]);

        let taken = t.take_rows(&[2, 0, 2]).unwrap();
        assert_eq!(taken.height(), 3);
        assert_eq!(taken.columns()[0].value(0), Value::Int(30));
        assert_eq!(taken.columns()[0].value(1), Value::Int(10));
        assert_eq!(taken.columns()[0].value(2), Value::Int(30));
        assert!(t.take_rows(&[3]).is_err());

        let masked = t.filter_mask(&[false, true, false]).unwrap();
        assert_eq!(masked.height(), 1);
        assert_eq!(masked.columns()[0].value(0), Value::Int(20));
        assert!(t.filter_mask(&[true]).is_err());
    }

    #[test]
    fn group_and_join_keys_follow_plan_rules() {
        let nan1 = f64::from_bits(0x7ff8_0000_0000_0001);
        let nan2 = f64::from_bits(0x7ff8_0000_0000_0042);
        let col = Column::Float(vec![Some(-0.0), Some(0.0), Some(nan1), Some(nan2), None, None, Some(1.5)]);

        // Group / Remove Duplicates keys: -0.0 == +0.0, all NaN equal, missing == missing.
        assert_eq!(col.group_key(0), col.group_key(1));
        assert_eq!(col.group_key(2), col.group_key(3));
        assert_eq!(col.group_key(4), col.group_key(5));
        assert_ne!(col.group_key(2), col.group_key(4));
        assert_ne!(col.group_key(0), col.group_key(6));

        let mut map = HashMap::new();
        for r in 0..col.len() {
            *map.entry(col.group_key(r)).or_insert(0usize) += 1;
        }
        assert_eq!(map.len(), 4);
        assert_eq!(map[&col.group_key(0)], 2);
        assert_eq!(map[&col.group_key(2)], 2);
        assert_eq!(map[&col.group_key(4)], 2);
        assert_eq!(map[&col.group_key(6)], 1);

        // Join keys: -0.0 == +0.0, NaN never matches, missing never matches.
        assert_eq!(col.join_key(0), col.join_key(1));
        assert!(col.join_key(0).is_some());
        assert!(col.join_key(2).is_none());
        assert!(col.join_key(3).is_none());
        assert!(col.join_key(4).is_none());
        assert!(col.join_key(5).is_none());
        assert!(col.join_key(6).is_some());

        // Composite join key fails if any column is missing or NaN.
        let t = Table::new(
            vec!["k1".into(), "k2".into()],
            vec![
                Column::Int(vec![Some(1), Some(1), None]),
                Column::Float(vec![Some(2.0), Some(f64::NAN), Some(2.0)]),
            ],
        )
        .unwrap();
        assert!(t.join_key(&[0, 1], 0).is_some());
        assert!(t.join_key(&[0, 1], 1).is_none());
        assert!(t.join_key(&[0, 1], 2).is_none());
        assert_eq!(t.group_key(&[0, 1], 1).len(), 2);
    }

    #[test]
    fn sort_order_follows_plan_rules() {
        let col = Column::Float(vec![
            None,
            Some(f64::NAN),
            Some(f64::INFINITY),
            Some(2.0),
            Some(-0.0),
            Some(0.0),
            Some(-1.0),
            Some(f64::NEG_INFINITY),
            None,
        ]);

        let mut asc: Vec<usize> = (0..col.len()).collect();
        asc.sort_by(|&a, &b| col.cmp_rows(a, b, false, false));
        let asc_vals: Vec<String> =
            asc.iter().map(|&r| col.text(r).unwrap_or_else(|| "MISS".into())).collect();
        assert_eq!(asc_vals, ["-inf", "-1.0", "-0.0", "0.0", "2.0", "inf", "nan", "MISS", "MISS"]);
        // Equal -0.0 and +0.0 keep their original order (stable sort).
        assert_eq!(col.cmp_rows(4, 5, false, false), Ordering::Equal);
        assert_eq!(col.cmp_rows(4, 5, true, false), Ordering::Equal);

        let mut desc: Vec<usize> = (0..col.len()).collect();
        desc.sort_by(|&a, &b| col.cmp_rows(a, b, true, false));
        let desc_vals: Vec<String> =
            desc.iter().map(|&r| col.text(r).unwrap_or_else(|| "MISS".into())).collect();
        assert_eq!(desc_vals, ["nan", "inf", "2.0", "-0.0", "0.0", "-1.0", "-inf", "MISS", "MISS"]);

        // Text sort: Unicode scalar value, and case-insensitive.
        let txt =
            Column::Str(vec![None, Some("b".into()), Some("A".into()), Some("a".into()), Some("é".into())]);
        let mut t_asc: Vec<usize> = (0..txt.len()).collect();
        t_asc.sort_by(|&a, &b| txt.cmp_rows(a, b, false, false));
        let t_asc_vals: Vec<Option<String>> = t_asc.iter().map(|&r| txt.text(r)).collect();
        assert_eq!(
            t_asc_vals,
            [Some("A".into()), Some("a".into()), Some("b".into()), Some("é".into()), None]
        );
        assert_eq!(txt.cmp_rows(2, 3, false, true), Ordering::Equal);
        assert_eq!(txt.cmp_rows(0, 1, false, true), Ordering::Greater);
        assert_eq!(txt.cmp_rows(0, 1, true, true), Ordering::Greater);
    }

    #[test]
    fn array_conversion_preserves_64bit_integers() {
        let big = 9_007_199_254_740_993_i64;
        let arr = Array::from_vec(vec![i64::MIN, big, i64::MAX], vec![3, 1]).unwrap();
        let t = table_from_array(&arr).unwrap();
        assert_eq!(t.names(), ["column_1"]);
        assert_eq!(t.columns()[0].value(0), Value::Int(i64::MIN));
        assert_eq!(t.columns()[0].value(1), Value::Int(big));
        assert_eq!(t.columns()[0].value(2), Value::Int(i64::MAX));

        let u_ok = Array::from_vec(vec![0_u64, big as u64, i64::MAX as u64], vec![3]).unwrap();
        let tu = table_from_array(&u_ok).unwrap();
        assert_eq!(tu.columns()[0].value(2), Value::Int(i64::MAX));

        let u_over = Array::from_vec(vec![(i64::MAX as u64) + 1], vec![1]).unwrap();
        assert!(table_from_array(&u_over).unwrap_err().contains("column_1"));
    }

    #[derive(Debug)]
    struct CustomSource;
    impl TableSource for CustomSource {
        fn rows(&self) -> usize {
            2
        }
        fn columns(&self) -> Vec<String> {
            vec!["id".into(), "id".into(), "".into(), "ok".into(), "day".into()]
        }
        fn dtypes(&self) -> Vec<String> {
            vec!["Int64".into(), "Float64".into(), "String".into(), "Boolean".into(), "Date".into()]
        }
        fn cell_text(&self, row: usize, col: usize) -> String {
            match (row, col) {
                (0, 0) => "10".into(),
                (0, 1) => "1.5".into(),
                (0, 2) => "null".into(),
                (0, 3) => "True".into(),
                (0, 4) => "2024-05-06".into(),
                (1, 0) => "20".into(),
                (1, 1) => "".into(),
                (1, 2) => "".into(),
                (1, 3) => "false".into(),
                (1, 4) => "".into(),
                _ => String::new(),
            }
        }
        fn is_null(&self, row: usize, col: usize) -> bool {
            matches!((row, col), (1, 1) | (1, 4))
        }
    }

    #[test]
    fn from_source_converts_external_tables_and_normalizes_names() {
        let t = Table::from_source(&CustomSource);
        assert_eq!(t.names(), ["id", "id_1", "column_3", "ok", "day"]);
        assert_eq!(t.columns()[0].dtype(), "Int64");
        assert_eq!(t.columns()[1].dtype(), "Float64");
        assert_eq!(t.columns()[2].dtype(), "String");
        assert_eq!(t.columns()[3].dtype(), "Boolean");
        assert_eq!(t.columns()[4].dtype(), "Date");
        assert_eq!(t.columns()[2].value(0), Value::str("null"));
        assert_eq!(t.columns()[2].value(1), Value::str(""));
        assert!(t.columns()[1].is_null(1));
        assert!(t.columns()[4].is_null(1));
    }

    #[test]
    fn durations_round_trip_and_format() {
        assert_eq!(format_duration_ms(0), "00:00:00");
        assert_eq!(format_duration_ms(5_000), "00:00:05");
        assert_eq!(format_duration_ms(1_500), "00:00:01.5");
        assert_eq!(format_duration_ms(1_050), "00:00:01.05");
        assert_eq!(format_duration_ms(1_005), "00:00:01.005");
        let one = 86_400_000 + (2 * 3600 + 3 * 60 + 4) * 1000 + 500;
        assert_eq!(format_duration_ms(one), "1 d 02:03:04.5");
        assert_eq!(format_duration_ms(-one), "-1 d 02:03:04.5");
        assert_eq!(format_duration_ms(-500), "-00:00:00.5");
        let min_txt = format_duration_ms(i64::MIN);
        assert_eq!(parse_duration_ms(&min_txt), Some(i64::MIN));

        assert_eq!(parse_duration_ms("1 d 02:03:04.5"), Some(one));
        assert_eq!(parse_duration_ms("-1 d 02:03:04.5"), Some(-one));
        assert_eq!(parse_duration_ms("02:03:04"), Some((2 * 3600 + 3 * 60 + 4) * 1000));
        assert_eq!(parse_duration_ms("25:00:00"), Some(25 * 3_600_000));
        assert_eq!(parse_duration_ms("1 d 25:00:00"), None);
        assert_eq!(parse_duration_ms("00:00:01.5000"), Some(1_500));
        assert_eq!(parse_duration_ms("00:00:01.1234"), None);
        assert_eq!(parse_duration_ms("00:60:00"), None);
        assert_eq!(parse_duration_ms(""), None);
        assert_eq!(parse_duration_ms("1 d"), None);
    }

    #[test]
    fn publish_columns_sends_names_and_labels_and_clears_when_none() {
        let t = Table::new(
            vec![
                "id".into(),
                "price".into(),
                "ok".into(),
                "name".into(),
                "day".into(),
                "when".into(),
                "span".into(),
            ],
            vec![
                Column::Int(vec![Some(1)]),
                Column::Float(vec![Some(2.5)]),
                Column::Bool(vec![Some(true)]),
                Column::Str(vec![Some("a".into())]),
                Column::Date(vec![Some(0)]),
                Column::Datetime(vec![Some(0)]),
                Column::Duration(vec![Some(1_500)]),
            ],
        )
        .unwrap();
        let mut ctx = crate::node::Context::new(Arc::new(std::sync::atomic::AtomicBool::new(false)), vec![]);
        publish_columns(&mut ctx, &["col", "cols"], Some(&t));
        let find = |c: &crate::node::Context, key: &str| {
            c.displays().iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.clone())
        };
        let Value::List(items) = find(&ctx, "col").unwrap() else {
            panic!("expected list display");
        };
        let got: Vec<(&str, &str)> = items
            .iter()
            .map(|v| match v {
                Value::Map(m) => (m["name"].as_str().unwrap(), m["type"].as_str().unwrap()),
                _ => panic!("expected map"),
            })
            .collect();
        assert_eq!(
            got,
            [
                ("id", "Integer"),
                ("price", "Float"),
                ("ok", "True/False"),
                ("name", "Text"),
                ("day", "Date"),
                ("when", "Date and time"),
                ("span", "Duration"),
            ]
        );
        assert_eq!(find(&ctx, "cols"), find(&ctx, "col"));

        publish_columns(&mut ctx, &["col"], None);
        assert_eq!(find(&ctx, "col"), Some(Value::None));
    }
}
