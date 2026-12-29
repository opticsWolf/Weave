// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-nodes-table`: Weave's table nodes as native kernels: the Excel
//! Reader, the Excel Writer and the Table View.
//!
//! Each node is a port of a V6 `weave.plugins.polars` node: the same class
//! name, ports, controls and saved state, so a `.weave` file saved by V6
//! loads onto it. The declarations are V6's own (`declarations/*.json`,
//! written by `export_declarations.py`).
//!
//! A DataFrame is [`frame::Frame`], carried as an opaque value of type
//! `"DataFrame"` that a table display reads a window at a time through the
//! core's `Table` hook. The polars crate itself is not used: the three
//! nodes only read, show and write frames, and polars has no Excel reader
//! of its own (V6's comes from fastexcel, which is calamine).

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use indexmap::IndexMap;
use weave_core::declaration::Declaration;
use weave_core::kernels::{Catalog, Entry};
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};
use weave_stdlib::py;

pub mod csv_io;
pub mod excel;
pub mod frame;

use frame::{Column, Frame};

const DECLARATIONS: &[&str] = &[
    include_str!("../declarations/csv.json"),
    include_str!("../declarations/excel.json"),
    include_str!("../declarations/tableview.json"),
];

fn table() -> &'static HashMap<String, Arc<Declaration>> {
    static TABLE: OnceLock<HashMap<String, Arc<Declaration>>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut out = HashMap::new();
        for text in DECLARATIONS {
            let list: Vec<Declaration> =
                serde_json::from_str(text).expect("an embedded declaration file parses");
            for mut d in list {
                d.language = "rust".into();
                d.provider = "native".into();
                d.native_kernel = Some(d.kind.clone());
                out.insert(d.kind.clone(), Arc::new(d));
            }
        }
        out
    })
}

/// The declaration of class *kind*. Panics on a kind this crate does not
/// carry: a kernel only asks for its own.
pub fn declaration(kind: &str) -> Arc<Declaration> {
    table().get(kind).cloned().unwrap_or_else(|| panic!("weave-nodes-table has no declaration of {kind}"))
}

/// Every class this crate ports, sorted.
pub fn kinds() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = entries().iter().map(|e| e.kind).collect();
    out.sort_unstable();
    out
}

fn make<K: Kernel + Default + 'static>() -> Box<dyn Kernel> {
    Box::<K>::default()
}

pub(crate) fn entry<K: Kernel + Default + 'static>(kind: &'static str) -> Entry {
    let mut e = Entry::new(kind, (*declaration(kind)).clone(), make::<K>);
    for p in e.spec.inputs.iter_mut().chain(e.spec.outputs.iter_mut()) {
        p.datatype = weave_stdlib::canonical_type(&p.datatype);
    }
    e
}

/// Every native kernel of the Table suite.
pub fn entries() -> Vec<Entry> {
    let mut out = csv_io::entries();
    out.extend(excel::entries());
    out.push(entry::<TableView>("TableView"));
    out
}

/// The Polars suite's kernels added to *catalog*.
pub fn register(catalog: &mut Catalog) {
    for e in entries() {
        catalog.add(e);
    }
}

fn to_frame_cast(v: &Value, expected: &str) -> Result<Value, String> {
    as_frame(v).map(|f| Value::Opaque(Arc::new(f))).ok_or_else(|| format!("Cannot make a table: {expected}"))
}

fn list_to_df(v: &Value) -> Result<Value, String> {
    to_frame_cast(v, "expected a list of dictionaries or a list of column lists.")
}

fn dict_to_df(v: &Value) -> Result<Value, String> {
    to_frame_cast(v, "expected a dictionary of column lists.")
}

fn json_to_df(v: &Value) -> Result<Value, String> {
    to_frame_cast(v, "expected a dictionary of column lists or a list of row dictionaries.")
}

fn array_to_df(v: &Value) -> Result<Value, String> {
    to_frame_cast(v, "expected a 1-D or 2-D array.")
}

fn df_to_dict(v: &Value) -> Result<Value, String> {
    let Some(f) = Frame::of(v) else {
        return Err("Expected a table.".into());
    };
    Ok(Value::map(columns_map(f)))
}

fn df_to_list(v: &Value) -> Result<Value, String> {
    let Some(f) = Frame::of(v) else {
        return Err("Expected a table.".into());
    };
    let h = f.height();
    let names = f.names();
    let cols = f.columns();
    let mut rows = Vec::with_capacity(h);
    for r in 0..h {
        let mut row = IndexMap::with_capacity(cols.len());
        for (name, col) in names.iter().zip(cols.iter()) {
            row.insert(name.clone(), col.value(r));
        }
        rows.push(Value::map(row));
    }
    Ok(Value::list(rows))
}

fn validate_json(v: &Value) -> Result<(), String> {
    match v {
        Value::None | Value::Bool(_) | Value::Int(_) | Value::Str(_) => Ok(()),
        Value::Float(f) if f.is_finite() => Ok(()),
        Value::Float(_) => Err("JSON does not support NaN or infinity.".into()),
        Value::List(items) => items.iter().try_for_each(validate_json),
        Value::Map(map) => map.values().try_for_each(validate_json),
        other => Err(format!("Cannot use {} as JSON.", py::type_with_article(other))),
    }
}

fn df_to_json(v: &Value) -> Result<Value, String> {
    let out = df_to_dict(v)?;
    validate_json(&out)?;
    Ok(out)
}

fn df_to_array(v: &Value) -> Result<Value, String> {
    use weave_core::array::Array;
    let Some(f) = Frame::of(v) else {
        return Err("Expected a table.".into());
    };
    let h = f.height();
    let w = f.width();
    let cols = f.columns();
    let names = f.names();
    if h == 0 || w == 0 {
        return Array::from_vec(Vec::<f64>::new(), vec![h, w])
            .map(|a| Value::Array(Arc::new(a)))
            .map_err(|e| e.to_string());
    }
    let all_bool = cols.iter().all(|c| matches!(c, Column::Bool(vs) if vs.iter().all(Option::is_some)));
    let all_int = cols.iter().all(|c| matches!(c, Column::Int(vs) if vs.iter().all(Option::is_some)));
    if all_bool {
        let mut data = Vec::with_capacity(h * w);
        for r in 0..h {
            for col in cols {
                if let Column::Bool(vs) = col {
                    data.push(vs[r].unwrap_or(false));
                }
            }
        }
        return Array::from_vec(data, vec![h, w])
            .map(|a| Value::Array(Arc::new(a)))
            .map_err(|e| e.to_string());
    }
    if all_int {
        let mut data = Vec::with_capacity(h * w);
        for r in 0..h {
            for col in cols {
                if let Column::Int(vs) = col {
                    data.push(vs[r].unwrap_or(0));
                }
            }
        }
        return Array::from_vec(data, vec![h, w])
            .map(|a| Value::Array(Arc::new(a)))
            .map_err(|e| e.to_string());
    }
    for (name, col) in names.iter().zip(cols.iter()) {
        if !matches!(col, Column::Int(_) | Column::Float(_)) {
            return Err(format!(
                "Cannot turn table into an array because column {name:?} is not numeric ({}).",
                col.dtype()
            ));
        }
    }
    let mut data = Vec::with_capacity(h * w);
    for r in 0..h {
        for col in cols {
            let cell = match col {
                Column::Int(vs) => vs[r].map(|i| i as f64).unwrap_or(f64::NAN),
                Column::Float(vs) => vs[r].unwrap_or(f64::NAN),
                _ => f64::NAN,
            };
            data.push(cell);
        }
    }
    Array::from_vec(data, vec![h, w]).map(|a| Value::Array(Arc::new(a))).map_err(|e| e.to_string())
}

/// Register native table (`DataFrame`) wire conversions on *types*;
/// idempotent.
pub fn register_types(types: &mut weave_core::types::TypeRegistry) {
    use weave_core::types::Cast;
    let (Some(df), Some(list), Some(dict), Some(json), Some(nd)) = (
        types.lookup("dataframe"),
        types.lookup("list"),
        types.lookup("dict"),
        types.lookup("json"),
        types.lookup("ndarray"),
    ) else {
        return;
    };
    types.set_cast(list, df, Cast::Native(list_to_df));
    types.set_cast(dict, df, Cast::Native(dict_to_df));
    types.set_cast(json, df, Cast::Native(json_to_df));
    types.set_cast(nd, df, Cast::Native(array_to_df));
    types.set_cast(df, list, Cast::Native(df_to_list));
    types.set_cast(df, dict, Cast::Native(df_to_dict));
    types.set_cast(df, json, Cast::Native(df_to_json));
    types.set_cast(df, nd, Cast::Native(df_to_array));
}

pub(crate) fn out<const N: usize>(items: [(&str, Value); N]) -> Result<KernelOutput, KernelError> {
    Ok(KernelOutput::Map(items.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<ValueMap>()))
}

// --- values as frames -------------------------------------------------------

/// Anything shaped like a table as a frame; junk as `None` (V6's
/// `as_frame`, with the conversions its wire makes into a DataFrame port):
/// a frame as it is, a 1-D or 2-D array as columns `column_0..`, a dict of
/// lists as its columns, a list of dicts as rows and a list of lists as
/// columns. A string, bytes or a scalar is never a table.
pub fn as_frame(v: &Value) -> Option<Frame> {
    match v {
        Value::Opaque(_) => match Frame::of(v) {
            Some(f) => Some(f.clone()),
            None => match v.native() {
                Value::Opaque(_) => None,
                native => as_frame(&native),
            },
        },
        Value::Array(a) => array_frame(a),
        Value::Map(m) => {
            let names = m.keys().cloned().collect();
            let columns = m.values().map(|c| list_column(&items(c)?)).collect::<Option<Vec<_>>>()?;
            Frame::new(names, columns).ok()
        }
        Value::List(rows) if rows.iter().all(|r| matches!(r, Value::Map(_))) && !rows.is_empty() => {
            let mut names: Vec<String> = Vec::new();
            for r in rows.iter() {
                if let Value::Map(m) = r {
                    for k in m.keys() {
                        if !names.contains(k) {
                            names.push(k.clone());
                        }
                    }
                }
            }
            let columns = names
                .iter()
                .map(|n| {
                    let cells: Vec<Value> = rows
                        .iter()
                        .map(|r| match r {
                            Value::Map(m) => m.get(n).cloned().unwrap_or(Value::None),
                            _ => Value::None,
                        })
                        .collect();
                    list_column(&cells)
                })
                .collect::<Option<Vec<_>>>()?;
            Frame::new(names, columns).ok()
        }
        Value::List(cols) => {
            let names = (0..cols.len()).map(|i| format!("column_{i}")).collect();
            let columns = cols.iter().map(|c| list_column(&items(c)?)).collect::<Option<Vec<_>>>()?;
            Frame::new(names, columns).ok()
        }
        _ => None,
    }
}

fn items(v: &Value) -> Option<Vec<Value>> {
    match v {
        Value::List(l) => Some(l.to_vec()),
        Value::Array(a) if a.ndim() == 1 => Some(array_cells(a)),
        _ => None,
    }
}

fn array_cells(a: &weave_core::array::Array) -> Vec<Value> {
    use weave_core::array::DType;
    let n = a.len();
    if a.dtype().is_complex() {
        let (rows, cols) = a.grid();
        return (0..rows)
            .flat_map(|r| (0..cols).map(move |c| (r, c)))
            .map(|(r, c)| Value::str(a.cell_text(r, c)))
            .collect();
    }
    let xs = a.to_f64();
    (0..n)
        .map(|i| {
            if !a.is_valid(i) {
                return Value::None;
            }
            match a.dtype() {
                DType::Bool => Value::Bool(xs[i] != 0.0),
                DType::F32 | DType::F64 => Value::Float(xs[i]),
                _ => Value::Int(xs[i] as i64),
            }
        })
        .collect()
}

fn array_frame(a: &weave_core::array::Array) -> Option<Frame> {
    let cells = array_cells(a);
    let (rows, cols) = match a.shape() {
        [n] => (*n, 1),
        [r, c] => (*r, *c),
        _ => return None,
    };
    let names = (0..cols).map(|i| format!("column_{i}")).collect();
    let columns = (0..cols)
        .map(|c| list_column(&(0..rows).map(|r| cells[r * cols + c].clone()).collect::<Vec<_>>()))
        .collect::<Option<Vec<_>>>()?;
    Frame::new(names, columns).ok()
}

/// A list of cells as one typed column: all booleans, all ints, ints and
/// floats, or all text; anything else reads as text (`str` of the cell).
fn list_column(cells: &[Value]) -> Option<Column> {
    let some = || cells.iter().filter(|c| !matches!(c, Value::None));
    if some().all(|c| matches!(c, Value::Bool(_))) && some().next().is_some() {
        return Some(Column::Bool(
            cells.iter().map(|c| if let Value::Bool(b) = c { Some(*b) } else { None }).collect(),
        ));
    }
    if some().all(|c| matches!(c, Value::Int(_))) && some().next().is_some() {
        return Some(Column::Int(
            cells.iter().map(|c| if let Value::Int(i) = c { Some(*i) } else { None }).collect(),
        ));
    }
    if some().all(|c| matches!(c, Value::Int(_) | Value::Float(_))) && some().next().is_some() {
        return Some(Column::Float(
            cells
                .iter()
                .map(|c| match c {
                    Value::Int(i) => Some(*i as f64),
                    Value::Float(f) => Some(*f),
                    _ => None,
                })
                .collect(),
        ));
    }
    Some(Column::Str(
        cells
            .iter()
            .map(|c| if matches!(c, Value::None) { None } else { Some(Arc::from(py::str(c))) })
            .collect(),
    ))
}

/// A frame as `{column: [cells]}`.
pub fn columns_map(f: &Frame) -> IndexMap<String, Value> {
    match weave_core::value::Opaque::to_native(f) {
        Some(Value::Map(m)) => (*m).clone(),
        _ => IndexMap::new(),
    }
}

// --- the Table View ---------------------------------------------------------

fn array_shape_text(a: &weave_core::array::Array) -> String {
    let (rows, cols) = a.grid();
    match a.shape() {
        [] => "scalar (1 row × 1 col)".into(),
        [_] | [_, _] => format!("{rows} rows × {cols} cols"),
        shape => {
            let dims = shape.iter().map(usize::to_string).collect::<Vec<_>>().join("×");
            format!("{rows} rows × {cols} cols (shape {dims})")
        }
    }
}

fn scalar_array(v: &Value) -> Option<weave_core::array::Array> {
    use weave_core::array::Array;
    match v {
        Value::Int(i) => Array::from_vec(vec![*i], vec![]).ok(),
        Value::Float(f) => Array::from_vec(vec![*f], vec![]).ok(),
        Value::Bool(b) => Array::from_vec(vec![*b], vec![]).ok(),
        _ => None,
    }
}

/// A list of cells as one typed column for `TableView`, keeping `i64` values
/// above `2^53` exact (not lossily cast to `f64`).
fn table_view_column(cells: &[Value]) -> Column {
    const MAX_EXACT_FLOAT_INT: u64 = 1_u64 << 53;
    let some = || cells.iter().filter(|c| !matches!(c, Value::None));
    if some().next().is_some() && some().all(|c| matches!(c, Value::Bool(_))) {
        return Column::Bool(
            cells.iter().map(|c| if let Value::Bool(b) = c { Some(*b) } else { None }).collect(),
        );
    }
    if some().next().is_some() && some().all(|c| matches!(c, Value::Int(_))) {
        return Column::Int(
            cells.iter().map(|c| if let Value::Int(i) = c { Some(*i) } else { None }).collect(),
        );
    }
    if some().next().is_some()
        && some().all(|c| match c {
            Value::Float(_) => true,
            Value::Int(i) => i.unsigned_abs() <= MAX_EXACT_FLOAT_INT,
            _ => false,
        })
    {
        return Column::Float(
            cells
                .iter()
                .map(|c| match c {
                    Value::Int(i) => Some(*i as f64),
                    Value::Float(f) => Some(*f),
                    _ => None,
                })
                .collect(),
        );
    }
    Column::Str(
        cells
            .iter()
            .map(|c| if matches!(c, Value::None) { None } else { Some(Arc::from(py::str(c))) })
            .collect(),
    )
}

/// Pad *cells* with `Value::None` up to *len*.
fn pad_cells(mut cells: Vec<Value>, len: usize) -> Vec<Value> {
    cells.resize(len, Value::None);
    cells
}

/// Convert a value to a `Frame` specifically for `TableView`, without changing
/// what [`as_frame`] accepts for writers.
fn table_view_frame(v: &Value) -> Option<Frame> {
    match v {
        Value::List(rows) => {
            if rows.is_empty() {
                return Frame::new(vec![], vec![]).ok();
            }
            if rows.iter().all(|r| matches!(r, Value::Map(_))) {
                return as_frame(v);
            }
            if let Some(cols) = rows.iter().map(items).collect::<Option<Vec<_>>>() {
                let max_len = cols.iter().map(Vec::len).max().unwrap_or(0);
                let names = (0..cols.len()).map(|i| format!("column_{i}")).collect();
                let columns = cols.into_iter().map(|c| table_view_column(&pad_cells(c, max_len))).collect();
                return Frame::new(names, columns).ok();
            }
            Frame::new(vec!["column_0".into()], vec![table_view_column(rows)]).ok()
        }
        Value::Map(m) => {
            if m.is_empty() {
                return Frame::new(vec![], vec![]).ok();
            }
            if let Some(cols) = m.values().map(items).collect::<Option<Vec<_>>>() {
                let max_len = cols.iter().map(Vec::len).max().unwrap_or(0);
                let names = m.keys().cloned().collect();
                let columns = cols.into_iter().map(|c| table_view_column(&pad_cells(c, max_len))).collect();
                return Frame::new(names, columns).ok();
            }
            let keys = m.keys().map(|k| Some(Arc::from(k.as_str()))).collect();
            let vals: Vec<Value> = m.values().cloned().collect();
            Frame::new(vec!["key".into(), "value".into()], vec![Column::Str(keys), table_view_column(&vals)])
                .ok()
        }
        other => as_frame(other),
    }
}

/// `TableView`: displays a table (DataFrame, dict of lists, dict of single
/// values, list of dicts, list of lists, or flat list) or an array (0-D, 1-D,
/// 2-D, N-D, complex) as a scrollable table, with its size under it.
#[derive(Default)]
pub struct TableView;

impl Kernel for TableView {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let (shape, data) = match inputs.get("table") {
            None | Some(Value::None) => ("empty".into(), Value::None),
            Some(Value::Array(a)) => (array_shape_text(a), Value::Array(a.clone())),
            Some(v) => {
                if let Some(f) = Frame::of(v) {
                    (frame::shape_text(Some(f)), v.clone())
                } else if let Some(a) = scalar_array(v) {
                    (array_shape_text(&a), Value::Array(Arc::new(a)))
                } else {
                    let native = v.native();
                    match &native {
                        Value::Array(a) => (array_shape_text(a), Value::Array(a.clone())),
                        other => {
                            if let Some(a) = scalar_array(other) {
                                (array_shape_text(&a), Value::Array(Arc::new(a)))
                            } else if matches!(other, Value::Str(_) | Value::Bytes(_)) {
                                return Err(KernelError::new(format!(
                                    "Cannot show {} as a table.",
                                    py::type_with_article(other)
                                )));
                            } else if let Some(f) = table_view_frame(other) {
                                (frame::shape_text(Some(&f)), f.into_value())
                            } else {
                                return Err(KernelError::new(format!(
                                    "Cannot show {} as a table.",
                                    py::type_with_article(other)
                                )));
                            }
                        }
                    }
                }
            }
        };
        ctx.display("shape", Value::str(shape));
        ctx.display("table_data", data);
        Ok(KernelOutput::Map(ValueMap::new()))
    }
}

#[cfg(test)]
mod type_cast_tests {
    use super::*;
    use weave_core::array::Array;
    use weave_core::types::{Cast, Conversion, TypeRegistry};

    #[test]
    fn table_casts_round_trip_and_preserve_types() {
        let mut reg = TypeRegistry::builtin();
        register_types(&mut reg);
        let (df, list, dict, json, nd) = (
            reg.resolve("dataframe"),
            reg.resolve("list"),
            reg.resolve("dict"),
            reg.resolve("json"),
            reg.resolve("ndarray"),
        );

        let cast = |s, t, v: Value| match reg.conversion(s, t) {
            Some(Conversion::Cast(Cast::Native(f))) => f(&v),
            other => panic!("expected native cast for {s}->{t}, got {other:?}"),
        };

        let big = 9_007_199_254_740_993_i64;
        let rows = Value::list(vec![
            Value::map(
                [("a".to_string(), Value::Int(big)), ("b".to_string(), Value::Int(2))].into_iter().collect(),
            ),
            Value::map(
                [("a".to_string(), Value::Int(3)), ("b".to_string(), Value::Int(4))].into_iter().collect(),
            ),
        ]);
        let table = cast(list, df, rows.clone()).unwrap();
        assert_eq!(cast(df, list, table.clone()).unwrap(), rows);

        let dict_val = cast(df, dict, table.clone()).unwrap();
        let table2 = cast(dict, df, dict_val.clone()).unwrap();
        assert_eq!(cast(df, dict, table2).unwrap(), dict_val);
        assert_eq!(cast(df, json, table.clone()).unwrap(), dict_val);
        let table3 = cast(json, df, dict_val).unwrap();
        assert_eq!(Frame::of(&table3), Frame::of(&table));

        let Value::Array(arr) = cast(df, nd, table).unwrap() else { panic!("expected array") };
        assert_eq!(arr.shape(), &[2, 2]);
        assert_eq!(arr.as_slice::<i64>().unwrap(), &[big, 2, 3, 4]);

        let arr_val = Value::from(Array::from_vec(vec![true, false], vec![2]).unwrap());
        let bool_tbl = cast(nd, df, arr_val).unwrap();
        let Value::Array(back) = cast(df, nd, bool_tbl).unwrap() else { panic!("expected bool array") };
        assert_eq!(back.as_slice::<bool>().unwrap(), &[true, false]);

        let text_tbl = cast(
            dict,
            df,
            Value::map([("s".to_string(), Value::list(vec![Value::str("hi")]))].into_iter().collect()),
        )
        .unwrap();
        assert!(cast(df, nd, text_tbl).unwrap_err().contains("not numeric"));

        for src in reg.ids() {
            for dst in reg.ids() {
                assert!(
                    !matches!(reg.conversion(src, dst), Some(Conversion::Cast(Cast::Host))),
                    "{} -> {} still uses Cast::Host",
                    reg.name(src),
                    reg.name(dst)
                );
            }
        }
    }
}
