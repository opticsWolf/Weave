// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Table displays read by window (`node.table`, weave-control 1.1-draft).
//!
//! A `Display(format="table")` holds rows (a list, or `{"columns",
//! "rows"}`) or the data itself: an array, bare or as the `"rows"` of that
//! map. An array is never sent whole: `node.describe` reports it by its
//! size ([`summary`]), and a front end asks `node.table` for the cells it
//! is about to draw ([`array_window`]). Rows a node built by hand are
//! small and stay inline in `node.describe`; `node.table` reads them too
//! ([`rows_window`]), so a front end can read every table display one way.
//!
//! The layout and the text of a cell are the Qt view's
//! (V6 `table_source.py`): an array keeps its first axis as rows
//! and flattens the others into columns, an element reads as
//! `weave_array::text` writes it, and a hand-built cell as Python's
//! `str` (`true` / `false`, nothing empty).

use serde_json::{Value as J, json};
use std::sync::Arc;
use weave_core::array::Array;
use weave_core::value::{Opaque, TableSource, Value};

/// The array a table display holds, and the column names the value gives
/// with it (`{"columns": [...], "rows": <array>}`).
pub fn table_array(v: &Value) -> Option<(&Array, Vec<String>)> {
    match v {
        Value::Array(a) => Some((a, Vec::new())),
        Value::Map(m) => match m.get("rows") {
            Some(Value::Array(a)) => {
                let columns = match m.get("columns") {
                    Some(Value::List(items)) => items
                        .iter()
                        .map(|c| match c {
                            Value::Str(s) => s.to_string(),
                            other => other.to_json().map(|j| json_text(&j)).unwrap_or_default(),
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                Some((a, columns))
            }
            _ => None,
        },
        _ => None,
    }
}

/// Whether *v* may hold a host array (a NumPy array the engine carries as
/// an opaque object), bare or as the `"rows"` of a map. Asks nothing of
/// the host, so it is safe while the graph is held.
pub fn may_hold_host_array(v: &Value) -> bool {
    match v {
        Value::Opaque(_) => true,
        Value::Map(m) => matches!(m.get("rows"), Some(Value::Opaque(_))),
        _ => false,
    }
}

/// *v* with its host array read as a native one, when it holds one (see
/// [`may_hold_host_array`]); [`table_array`] then finds it. Only a NumPy
/// `ndarray` is read (zero-copy for the dtypes the core knows); any other
/// host object stays as it is. Calls into the host, so never while the
/// graph is held.
pub fn with_native_rows(v: &Value) -> Option<Value> {
    fn native(o: &Arc<dyn Opaque>) -> Option<Value> {
        if o.type_name() != "ndarray" {
            return None;
        }
        o.to_native().filter(|n| matches!(n, Value::Array(_)))
    }
    match v {
        Value::Opaque(o) => native(o),
        Value::Map(m) => match m.get("rows") {
            Some(Value::Opaque(o)) => {
                let rows = native(o)?;
                let mut m = (**m).clone();
                m.insert("rows".to_string(), rows);
                Some(Value::map(m))
            }
            _ => None,
        },
        _ => None,
    }
}

/// What `node.describe` says of an array table display:
/// `{"$table": {"rows", "cols", "shape", "dtype", "columns"}}`, with the
/// column names only when the value gives them.
pub fn summary(a: &Array, columns: &[String]) -> J {
    let (rows, cols) = a.grid();
    json!({"$table": {"rows": rows, "cols": cols, "shape": a.shape(), "dtype": a.dtype().name(),
                      "columns": columns}})
}

/// The native table a table display holds, if it holds one.
/// Asks nothing of a host, so it is safe while the graph is held.
pub fn native_table(v: &Value) -> Option<&dyn TableSource> {
    match v {
        Value::Opaque(o) => o.as_table(),
        _ => None,
    }
}

/// What `node.describe` says of a table display holding a native table:
/// as [`summary`], with `"dtype": "DataFrame"` and each column's type
/// under `"dtypes"`.
pub fn table_summary(t: &dyn TableSource) -> J {
    let (rows, columns) = (t.rows(), t.columns());
    json!({"$table": {"rows": rows, "cols": columns.len(), "shape": [rows, columns.len()],
                      "dtype": "DataFrame", "dtypes": t.dtypes(), "columns": columns}})
}

/// As [`array_window`], over a native table: its own column names head
/// the columns. Missing cells travel as JSON `null`, distinct from `""`.
pub fn table_window(
    t: &dyn TableSource,
    row: usize,
    rows: Option<usize>,
    col: usize,
    cols: Option<usize>,
) -> J {
    let names = t.columns();
    let (n_rows, n_cols) = (t.rows(), names.len());
    let (r0, c0) = (row.min(n_rows), col.min(n_cols));
    let r1 = rows.map_or(n_rows, |n| r0.saturating_add(n).min(n_rows));
    let c1 = cols.map_or(n_cols, |n| c0.saturating_add(n).min(n_cols));
    let cells: Vec<J> = (r0..r1)
        .map(|r| {
            J::Array(
                (c0..c1)
                    .map(|c| if t.is_null(r, c) { J::Null } else { J::String(t.cell_text(r, c)) })
                    .collect(),
            )
        })
        .collect();
    json!({"rows": n_rows, "cols": n_cols, "row": r0, "column": c0, "columns": names[c0..c1], "cells": cells})
}

/// One header: the value's name, else the declared one, else the index.
fn header(c: usize, given: &[String], declared: &[String]) -> String {
    given.get(c).or_else(|| declared.get(c)).cloned().unwrap_or_else(|| c.to_string())
}

/// The cells `row .. row+rows` × `col .. col+cols`, clipped to the table:
/// `{"rows", "cols", "row", "column", "columns", "cells"}`, where `rows` and
/// `cols` are the whole table's size and `columns` the window's headers.
pub fn array_window(
    a: &Array,
    given: &[String],
    declared: &[String],
    row: usize,
    rows: Option<usize>,
    col: usize,
    cols: Option<usize>,
) -> J {
    let (n_rows, n_cols) = a.grid();
    let (r0, c0) = (row.min(n_rows), col.min(n_cols));
    let r1 = rows.map_or(n_rows, |n| r0.saturating_add(n).min(n_rows));
    let c1 = cols.map_or(n_cols, |n| c0.saturating_add(n).min(n_cols));
    let cells: Vec<J> = (r0..r1)
        .map(|r| {
            let invalid = a.ndim() > 0 && !a.is_valid(r);
            J::Array((c0..c1).map(|c| if invalid { J::Null } else { J::String(a.cell_text(r, c)) }).collect())
        })
        .collect();
    let headers: Vec<String> = (c0..c1).map(|c| header(c, given, declared)).collect();
    json!({"rows": n_rows, "cols": n_cols, "row": r0, "column": c0, "columns": headers, "cells": cells})
}

/// A hand-built cell as text, as the Qt view shows it.
pub fn json_text(v: &J) -> String {
    match v {
        J::Null => String::new(),
        J::Bool(b) => (if *b { "true" } else { "false" }).into(),
        J::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// As [`array_window`], over rows a node built by hand (*value* as JSON:
/// a list of rows, or `{"columns", "rows"}`), padded to the widest row.
pub fn rows_window(
    value: &J,
    declared: &[String],
    row: usize,
    rows: Option<usize>,
    col: usize,
    cols: Option<usize>,
) -> J {
    let (given, body): (Vec<String>, &J) = match value {
        J::Object(o) => (
            o.get("columns")
                .and_then(J::as_array)
                .map(|c| c.iter().map(json_text).collect())
                .unwrap_or_default(),
            o.get("rows").unwrap_or(&J::Null),
        ),
        other => (Vec::new(), other),
    };
    let all: Vec<&J> = body.as_array().map(|r| r.iter().collect()).unwrap_or_default();
    let width_of = |r: &J| r.as_array().map_or(1, Vec::len);
    let names = if given.is_empty() { declared } else { &given[..] };
    let n_cols = all.iter().map(|r| width_of(r)).chain([names.len()]).max().unwrap_or(0);
    let n_rows = all.len();
    let (r0, c0) = (row.min(n_rows), col.min(n_cols));
    let r1 = rows.map_or(n_rows, |n| r0.saturating_add(n).min(n_rows));
    let c1 = cols.map_or(n_cols, |n| c0.saturating_add(n).min(n_cols));
    let cells: Vec<J> = all[r0..r1]
        .iter()
        .map(|r| {
            let cell = |c: usize| match r {
                J::Array(items) => match items.get(c) {
                    Some(J::Null) => J::Null,
                    Some(v) => J::String(json_text(v)),
                    None => J::String(String::new()),
                },
                J::Null if c == 0 => J::Null,
                one if c == 0 => J::String(json_text(one)),
                _ => J::String(String::new()),
            };
            J::Array((c0..c1).map(cell).collect())
        })
        .collect();
    let headers: Vec<String> = (c0..c1).map(|c| names.get(c).cloned().unwrap_or_default()).collect();
    json!({"rows": n_rows, "cols": n_cols, "row": r0, "column": c0, "columns": headers, "cells": cells})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_array_is_read_a_window_at_a_time() {
        let a = Array::from_vec((0..24i64).collect(), vec![4, 3, 2]).unwrap();
        let w = array_window(&a, &[], &["a".into()], 2, Some(10), 4, Some(1));
        assert_eq!(w["rows"], 4);
        assert_eq!(w["cols"], 6);
        assert_eq!((w["row"].clone(), w["column"].clone()), (json!(2), json!(4)));
        assert_eq!(w["columns"], json!(["4"]));
        assert_eq!(w["cells"], json!([["16"], ["22"]]));
        let head = array_window(&a, &["x".into()], &["a".into(), "b".into()], 0, Some(1), 0, Some(3));
        assert_eq!(
            head["columns"],
            json!(["x", "b", "2"]),
            "the value's names, then the declared, then the index"
        );
        assert_eq!(array_window(&a, &[], &[], 9, Some(5), 0, None)["cells"], json!([]));
    }

    #[test]
    fn a_table_display_holding_an_array_is_described_by_its_size() {
        let a = Array::from_vec(vec![0.5f64; 6], vec![3, 2]).unwrap();
        let v = Value::Array(std::sync::Arc::new(a.clone()));
        let (found, cols) = table_array(&v).unwrap();
        assert_eq!(
            summary(found, &cols)["$table"],
            json!({"rows": 3, "cols": 2, "shape": [3, 2], "dtype": "float64", "columns": []})
        );
        let mut m = indexmap::IndexMap::new();
        m.insert("columns".to_string(), Value::list(vec![Value::str("p"), Value::str("q")]));
        m.insert("rows".to_string(), v.clone());
        let (_, cols) = table_array(&Value::map(m)).unwrap();
        assert_eq!(cols, ["p", "q"]);
        assert!(table_array(&Value::list(vec![Value::Int(1)])).is_none(), "rows stay inline");
    }

    #[derive(Debug)]
    struct Host(&'static str, Option<Value>);

    impl weave_core::value::Opaque for Host {
        fn type_name(&self) -> String {
            self.0.into()
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn to_native(&self) -> Option<Value> {
            self.1.clone()
        }
    }

    #[test]
    fn a_numpy_array_the_host_carries_reads_as_a_table() {
        let a = Array::from_vec(vec![1.0f64; 6], vec![3, 2]).unwrap();
        let held = Value::Opaque(Arc::new(Host("ndarray", Some(Value::Array(Arc::new(a))))));
        assert!(may_hold_host_array(&held));
        let native = with_native_rows(&held).unwrap();
        assert_eq!(table_array(&native).unwrap().0.grid(), (3, 2));
        let mut m = indexmap::IndexMap::new();
        m.insert("columns".to_string(), Value::list(vec![Value::str("p")]));
        m.insert("rows".to_string(), held);
        let map = Value::map(m);
        assert!(may_hold_host_array(&map));
        let (_, cols) = table_array(&with_native_rows(&map).unwrap()).map(|(a, c)| (a.grid(), c)).unwrap();
        assert_eq!(cols, ["p"]);
        let other = Value::Opaque(Arc::new(Host("DataFrame", Some(Value::Int(1)))));
        assert!(with_native_rows(&other).is_none(), "only an ndarray is read");
        assert!(!may_hold_host_array(&Value::Int(1)));
    }

    /// A native table: `rows` rows of `"r,c"` under columns `a`, `b`, `c`.
    #[derive(Debug)]
    struct Grid(usize);
    impl TableSource for Grid {
        fn rows(&self) -> usize {
            self.0
        }
        fn columns(&self) -> Vec<String> {
            vec!["a".into(), "b".into(), "c".into()]
        }
        fn dtypes(&self) -> Vec<String> {
            vec!["Int64".into(); 3]
        }
        fn cell_text(&self, row: usize, col: usize) -> String {
            format!("{row},{col}")
        }
        fn is_null(&self, _row: usize, _col: usize) -> bool {
            false
        }
    }
    impl weave_core::value::Opaque for Grid {
        fn type_name(&self) -> String {
            "DataFrame".into()
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn as_table(&self) -> Option<&dyn TableSource> {
            Some(self)
        }
    }

    #[test]
    fn a_native_table_is_described_by_its_size_and_read_by_window() {
        let v = Value::Opaque(Arc::new(Grid(1000)));
        let t = native_table(&v).expect("a native table");
        let s = table_summary(t);
        assert_eq!(s["$table"]["rows"], json!(1000));
        assert_eq!(s["$table"]["cols"], json!(3));
        assert_eq!(s["$table"]["columns"], json!(["a", "b", "c"]));
        let w = table_window(t, 998, Some(5), 1, Some(1));
        assert_eq!(w["cells"], json!([["998,1"], ["999,1"]]));
        assert_eq!(
            (w["row"].clone(), w["column"].clone(), w["columns"].clone()),
            (json!(998), json!(1), json!(["b"]))
        );
        assert!(native_table(&Value::Opaque(Arc::new(Host("ndarray", None)))).is_none());

        // Missing cells travel as JSON null, distinct from "" and "null"; booleans are lowercase.
        use weave_core::table::{Column, Table};
        let tbl = Table::new(
            vec!["flag".into(), "text".into(), "num".into()],
            vec![
                Column::Bool(vec![Some(true), Some(false), None]),
                Column::Str(vec![Some("".into()), Some("null".into()), None]),
                Column::Int(vec![Some(1), None, Some(3)]),
            ],
        )
        .unwrap()
        .into_value();
        let src = native_table(&tbl).unwrap();
        let tw = table_window(src, 0, None, 0, None);
        assert_eq!(tw["cells"], json!([["true", "", "1"], ["false", "null", null], [null, null, "3"]]));
    }

    #[test]
    fn hand_built_rows_read_the_same_way() {
        let v = json!({"columns": ["a"], "rows": [[1, null, true], ["x"], 2.5]});
        let w = rows_window(&v, &[], 1, None, 0, None);
        assert_eq!((w["rows"].clone(), w["cols"].clone()), (json!(3), json!(3)));
        assert_eq!(w["columns"], json!(["a", "", ""]));
        assert_eq!(w["cells"], json!([["x", "", ""], ["2.5", "", ""]]));
        let w = rows_window(&json!([[1, null, true]]), &["n".into()], 0, Some(1), 1, Some(5));
        assert_eq!(w["cells"], json!([[null, "true"]]));
        assert_eq!(w["columns"], json!(["", ""]));
    }
}
