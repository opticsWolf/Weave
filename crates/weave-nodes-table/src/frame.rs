// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The native DataFrame: named, typed columns of equal length, carried on
//! a wire as an opaque value of type `"DataFrame"` (the port type V6's
//! polars nodes declare). A table display reads it a window at a time
//! through [`Table`]; a cell reads as V6's Polars Table shows it, Python's
//! `str` of `df.item(row, col)`, and a missing cell as `null`.

use std::any::Any;
use std::sync::Arc;

use indexmap::IndexMap;
use weave_core::value::{Opaque, Table, Value};
use weave_stdlib::py;

/// One column's cells, `None` where the cell is missing.
#[derive(Clone, Debug, PartialEq)]
pub enum Column {
    Int(Vec<Option<i64>>),
    Float(Vec<Option<f64>>),
    Bool(Vec<Option<bool>>),
    Str(Vec<Option<Arc<str>>>),
    /// Milliseconds since 1970-01-01 (polars' `Datetime("ms")`).
    Datetime(Vec<Option<i64>>),
    /// Days since 1970-01-01.
    Date(Vec<Option<i32>>),
}

impl Column {
    pub fn len(&self) -> usize {
        match self {
            Column::Int(v) | Column::Datetime(v) => v.len(),
            Column::Float(v) => v.len(),
            Column::Bool(v) => v.len(),
            Column::Str(v) => v.len(),
            Column::Date(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The type as polars prints it.
    pub fn dtype(&self) -> &'static str {
        match self {
            Column::Int(_) => "Int64",
            Column::Float(_) => "Float64",
            Column::Bool(_) => "Boolean",
            Column::Str(_) => "String",
            Column::Datetime(_) => "Datetime(time_unit='ms', time_zone=None)",
            Column::Date(_) => "Date",
        }
    }

    pub fn is_null(&self, row: usize) -> bool {
        match self {
            Column::Int(v) | Column::Datetime(v) => v[row].is_none(),
            Column::Float(v) => v[row].is_none(),
            Column::Bool(v) => v[row].is_none(),
            Column::Str(v) => v[row].is_none(),
            Column::Date(v) => v[row].is_none(),
        }
    }

    /// Python's `str` of the cell, `None` when it is missing.
    pub fn text(&self, row: usize) -> Option<String> {
        match self {
            Column::Int(v) => v[row].map(|i| i.to_string()),
            Column::Float(v) => v[row].map(py::float_repr),
            Column::Bool(v) => v[row].map(|b| (if b { "True" } else { "False" }).to_string()),
            Column::Str(v) => v[row].as_ref().map(|s| s.to_string()),
            Column::Datetime(v) => v[row].map(datetime_text),
            Column::Date(v) => v[row].map(date_text),
        }
    }

    /// The cell as a native value (a datetime or date as its text).
    pub fn value(&self, row: usize) -> Value {
        match self {
            Column::Int(v) => v[row].map_or(Value::None, Value::Int),
            Column::Float(v) => v[row].map_or(Value::None, Value::Float),
            Column::Bool(v) => v[row].map_or(Value::None, Value::Bool),
            Column::Str(v) => v[row].as_ref().map_or(Value::None, |s| Value::Str(s.clone())),
            Column::Datetime(_) | Column::Date(_) => self.text(row).map_or(Value::None, Value::str),
        }
    }

    /// The column keeping only the rows where *keep* is true.
    fn filtered(&self, keep: &[bool]) -> Column {
        fn pick<T: Clone>(v: &[T], keep: &[bool]) -> Vec<T> {
            v.iter().zip(keep).filter(|(_, k)| **k).map(|(x, _)| x.clone()).collect()
        }
        match self {
            Column::Int(v) => Column::Int(pick(v, keep)),
            Column::Float(v) => Column::Float(pick(v, keep)),
            Column::Bool(v) => Column::Bool(pick(v, keep)),
            Column::Str(v) => Column::Str(pick(v, keep)),
            Column::Datetime(v) => Column::Datetime(pick(v, keep)),
            Column::Date(v) => Column::Date(pick(v, keep)),
        }
    }
}

/// A DataFrame: named columns of one length.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
    names: Vec<String>,
    columns: Vec<Column>,
}

impl Frame {
    /// A frame of *columns*. Errors when the names and columns do not pair
    /// up or the columns differ in length.
    pub fn new(names: Vec<String>, columns: Vec<Column>) -> Result<Frame, String> {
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
        Ok(Frame { names, columns })
    }

    /// `df.height`.
    pub fn height(&self) -> usize {
        self.columns.first().map_or(0, Column::len)
    }

    /// `df.width`.
    pub fn width(&self) -> usize {
        self.columns.len()
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    /// The frame without the rows where every cell is missing (polars'
    /// `drop_empty_rows`).
    pub fn without_empty_rows(self) -> Frame {
        let h = self.height();
        let keep: Vec<bool> = (0..h).map(|r| self.columns.iter().any(|c| !c.is_null(r))).collect();
        if keep.iter().all(|k| *k) {
            return self;
        }
        let columns = self.columns.iter().map(|c| c.filtered(&keep)).collect();
        Frame { names: self.names, columns }
    }

    /// The frame on a wire.
    pub fn into_value(self) -> Value {
        Value::Opaque(Arc::new(self))
    }

    /// The frame a value carries, if it carries one.
    pub fn of(v: &Value) -> Option<&Frame> {
        match v {
            Value::Opaque(o) => o.as_any().downcast_ref::<Frame>(),
            _ => None,
        }
    }
}

impl Opaque for Frame {
    fn type_name(&self) -> String {
        "DataFrame".into()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    /// `{column: [cells]}`, which `pl.DataFrame` reads back.
    fn to_native(&self) -> Option<Value> {
        let h = self.height();
        let mut m = IndexMap::new();
        for (name, c) in self.names.iter().zip(&self.columns) {
            m.insert(name.clone(), Value::list((0..h).map(|r| c.value(r)).collect()));
        }
        Some(Value::map(m))
    }
    fn as_table(&self) -> Option<&dyn Table> {
        Some(self)
    }
}

impl Table for Frame {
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
        self.columns[col].text(row).unwrap_or_else(|| "null".into())
    }
    fn is_null(&self, row: usize, col: usize) -> bool {
        if row >= self.height() || col >= self.width() {
            return true;
        }
        self.columns[col].is_null(row)
    }
}

/// `"{h} rows × {w} cols"`, or `"empty"` without a frame: the footer of
/// V6's Polars Table.
pub fn shape_text(frame: Option<&Frame>) -> String {
    match frame {
        None => "empty".into(),
        Some(f) => format!("{} rows × {} cols", f.height(), f.width()),
    }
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

/// Python's `str` of a `datetime` (`2024-01-02 03:04:05`, microseconds
/// shown when there are any).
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

/// Python's `str` of a `date` (`2024-01-02`).
pub fn date_text(days: i32) -> String {
    let (y, m, d) = civil(i64::from(days));
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_read_as_python_prints_them() {
        let days = days_from_civil(2024, 1, 2);
        assert_eq!(civil(days), (2024, 1, 2));
        assert_eq!(date_text(days as i32), "2024-01-02");
        let ms = days * 86_400_000 + ((3 * 60 + 4) * 60 + 5) * 1000;
        assert_eq!(datetime_text(ms), "2024-01-02 03:04:05");
        assert_eq!(datetime_text(ms + 250), "2024-01-02 03:04:05.250000");
        assert_eq!(datetime_text(-1), "1969-12-31 23:59:59.999000");
    }

    #[test]
    fn a_frame_reads_as_a_table() {
        let f = Frame::new(
            vec!["n".into(), "x".into()],
            vec![Column::Int(vec![Some(1), None]), Column::Float(vec![Some(1.5), Some(2.0)])],
        )
        .unwrap();
        let v = f.clone().into_value();
        let t = match &v {
            Value::Opaque(o) => o.as_table().unwrap(),
            _ => unreachable!(),
        };
        assert_eq!((t.rows(), t.columns()), (2, vec!["n".to_string(), "x".to_string()]));
        assert_eq!([t.cell_text(0, 0), t.cell_text(1, 0), t.cell_text(1, 1)], ["1", "null", "2.0"]);
        assert_eq!(shape_text(Frame::of(&v)), "2 rows × 2 cols");
        assert!(Frame::new(vec!["a".into()], vec![]).is_err());
    }
}
