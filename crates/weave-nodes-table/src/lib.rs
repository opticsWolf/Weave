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
//! A table is [`weave_core::table::Table`], carried as an opaque value of
//! port type `"dataframe"` (shown as "Table") that a table display reads a
//! window at a time through the core's `TableSource` hook. The polars crate
//! itself is not used: these nodes read, show and write tables directly.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use indexmap::IndexMap;
use weave_core::declaration::Declaration;
use weave_core::kernels::{Catalog, Entry};
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::table::{
    Column, Table, normalize_column_names, parse_iso_date, parse_iso_datetime, shape_text, table_from_array,
};
use weave_core::value::{Value, ValueMap};
use weave_stdlib::py;

pub mod append_tables;
pub mod array_table;
pub mod calculate_column;
pub mod change_column_type;
pub mod clean;
pub mod csv_io;
pub mod describe;
pub mod describe_table;
pub mod excel;
pub mod filter_rows;
pub mod formula;
pub mod group;
pub mod group_node;
pub mod join;
pub mod join_node;
pub mod missing_values;
pub mod pivot;
pub mod remove_duplicates;
pub mod rename_columns;
pub mod reshape;
pub mod select_columns;
pub mod sort_rows;
pub(crate) mod table_node;
pub mod take_rows;
pub mod transpose_table;
pub mod unpivot;

const DECLARATIONS: &[&str] = &[
    include_str!("../declarations/append_tables.json"),
    include_str!("../declarations/calculate_column.json"),
    include_str!("../declarations/change_column_type.json"),
    include_str!("../declarations/csv.json"),
    include_str!("../declarations/describe_table.json"),
    include_str!("../declarations/excel.json"),
    include_str!("../declarations/filter_rows.json"),
    include_str!("../declarations/missing_values.json"),
    include_str!("../declarations/pivot.json"),
    include_str!("../declarations/remove_duplicates.json"),
    include_str!("../declarations/rename_columns.json"),
    include_str!("../declarations/group.json"),
    include_str!("../declarations/join_tables.json"),
    include_str!("../declarations/select_columns.json"),
    include_str!("../declarations/sort_rows.json"),
    include_str!("../declarations/table_array.json"),
    include_str!("../declarations/tableview.json"),
    include_str!("../declarations/take_rows.json"),
    include_str!("../declarations/transpose_table.json"),
    include_str!("../declarations/unpivot.json"),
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
    out.extend(select_columns::entries());
    out.extend(calculate_column::entries());
    out.extend(filter_rows::entries());
    out.extend(group_node::entries());
    out.extend(join_node::entries());
    out.extend(sort_rows::entries());
    out.extend(rename_columns::entries());
    out.extend(change_column_type::entries());
    out.extend(missing_values::entries());
    out.extend(remove_duplicates::entries());
    out.extend(describe_table::entries());
    out.extend(append_tables::entries());
    out.extend(take_rows::entries());
    out.extend(pivot::entries());
    out.extend(unpivot::entries());
    out.extend(transpose_table::entries());
    out.extend(array_table::entries());
    out.push(entry::<TableView>("TableView"));
    out
}

/// Dynamic structure JSON for a table node (*kind*) with *facts*.
pub fn structure(kind: &str, facts: &serde_json::Value) -> serde_json::Value {
    match kind {
        "FilterRows" => filter_rows::filter_structure(facts),
        "Group" => group_node::group_structure(facts),
        "JoinTables" => join_node::join_structure(facts),
        "SortRows" => sort_rows::sort_structure(facts),
        "RenameColumns" => rename_columns::rename_structure(facts),
        "AppendTables" => append_tables::append_structure(facts),
        _ => serde_json::json!({"inputs": [], "outputs": [], "controls": []}),
    }
}

/// The Polars suite's kernels added to *catalog*.
pub fn register(catalog: &mut Catalog) {
    for e in entries() {
        catalog.add(e);
    }
}

/// Return a borrowed [`Table`] when *v* already holds one, or convert any
/// other [`weave_core::value::TableSource`] through [`Table::from_source`].
fn borrowed_or_converted_table(v: &Value) -> Option<Cow<'_, Table>> {
    match v {
        Value::Opaque(o) => {
            if let Some(t) = Table::of(v) {
                Some(Cow::Borrowed(t))
            } else {
                o.as_table().map(|src| Cow::Owned(Table::from_source(src)))
            }
        }
        _ => None,
    }
}

fn to_frame_cast(v: &Value, expected: &str) -> Result<Value, String> {
    if let Value::Array(a) = v {
        return table_from_array(a).map(Table::into_value);
    }
    as_frame(v).map(Table::into_value).ok_or_else(|| format!("Cannot make a table: {expected}"))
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
    match v {
        Value::Array(a) => table_from_array(a).map(Table::into_value),
        _ => to_frame_cast(v, "expected a 1-D or 2-D array."),
    }
}

fn df_to_dict(v: &Value) -> Result<Value, String> {
    let Some(f) = borrowed_or_converted_table(v) else {
        return Err("Expected a table.".into());
    };
    Ok(Value::map(f.to_columns_map()))
}

fn df_to_list(v: &Value) -> Result<Value, String> {
    let Some(f) = borrowed_or_converted_table(v) else {
        return Err("Expected a table.".into());
    };
    Ok(f.to_rows_list())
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
    let Some(f) = borrowed_or_converted_table(v) else {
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
    let all_bool =
        cols.iter().all(|c| matches!(c.as_ref(), Column::Bool(vs) if vs.iter().all(Option::is_some)));
    let all_int =
        cols.iter().all(|c| matches!(c.as_ref(), Column::Int(vs) if vs.iter().all(Option::is_some)));
    if all_bool {
        let mut data = Vec::with_capacity(h * w);
        for r in 0..h {
            for col in cols {
                if let Column::Bool(vs) = col.as_ref() {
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
                if let Column::Int(vs) = col.as_ref() {
                    data.push(vs[r].unwrap_or(0));
                }
            }
        }
        return Array::from_vec(data, vec![h, w])
            .map(|a| Value::Array(Arc::new(a)))
            .map_err(|e| e.to_string());
    }
    for (name, col) in names.iter().zip(cols.iter()) {
        if !matches!(col.as_ref(), Column::Int(_) | Column::Float(_)) {
            return Err(format!(
                "Cannot turn table into an array because column {name:?} is not numeric ({}).",
                col.dtype()
            ));
        }
    }
    let mut data = Vec::with_capacity(h * w);
    for r in 0..h {
        for col in cols {
            let cell = match col.as_ref() {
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

// --- values as tables -------------------------------------------------------

/// Anything shaped like a table as a [`Table`]; junk as `None`:
/// a [`Table`] as it is, any other [`weave_core::value::TableSource`]
/// converted via [`Table::from_source`], a 1-D or 2-D array as columns
/// `column_1..`, a dict of lists as its columns, a list of dicts as rows and
/// a list of lists as columns. Column names follow [`normalize_column_names`].
/// A string, bytes or a scalar is never a table.
pub fn as_frame(v: &Value) -> Option<Table> {
    match v {
        Value::Opaque(_) => match borrowed_or_converted_table(v) {
            Some(t) => Some(t.into_owned()),
            None => match v.native() {
                Value::Opaque(_) => None,
                native => as_frame(&native),
            },
        },
        Value::Array(a) => table_from_array(a).ok(),
        Value::Map(m) => {
            let (names, _, _) = normalize_column_names(m.keys().cloned());
            let columns = m
                .values()
                .map(|c| match c {
                    Value::List(l) => list_column(l),
                    Value::Array(a) if a.ndim() == 1 => {
                        table_from_array(a).ok().and_then(|t| t.columns().first().map(|c| (**c).clone()))
                    }
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()?;
            Table::new(names, columns).ok()
        }
        Value::List(rows) if rows.iter().all(|r| matches!(r, Value::Map(_))) && !rows.is_empty() => {
            let mut raw_names: Vec<String> = Vec::new();
            for r in rows.iter() {
                if let Value::Map(m) = r {
                    for k in m.keys() {
                        if !raw_names.contains(k) {
                            raw_names.push(k.clone());
                        }
                    }
                }
            }
            let columns = raw_names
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
            let (names, _, _) = normalize_column_names(raw_names);
            Table::new(names, columns).ok()
        }
        Value::List(cols) => {
            let (names, _, _) = normalize_column_names((0..cols.len()).map(|_| String::new()));
            let columns = cols
                .iter()
                .map(|c| match c {
                    Value::List(l) => list_column(l),
                    Value::Array(a) if a.ndim() == 1 => {
                        table_from_array(a).ok().and_then(|t| t.columns().first().map(|c| (**c).clone()))
                    }
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()?;
            Table::new(names, columns).ok()
        }
        _ => None,
    }
}

fn items(v: &Value) -> Option<Vec<Value>> {
    match v {
        Value::List(l) => Some(l.to_vec()),
        Value::Array(a) if a.ndim() == 1 => {
            let t = table_from_array(a).ok()?;
            let col = t.columns().first()?;
            Some((0..col.len()).map(|r| col.value(r)).collect())
        }
        _ => None,
    }
}

fn try_parse_all_dates(cells: &[Value]) -> Option<Vec<Option<i32>>> {
    let mut out = Vec::with_capacity(cells.len());
    for c in cells {
        match c {
            Value::None => out.push(None),
            Value::Str(s) => out.push(Some(parse_iso_date(s)?)),
            _ => return None,
        }
    }
    Some(out)
}

fn try_parse_all_datetimes(cells: &[Value]) -> Option<Vec<Option<i64>>> {
    let mut out = Vec::with_capacity(cells.len());
    for c in cells {
        match c {
            Value::None => out.push(None),
            Value::Str(s) => {
                let (ms, has_z) = parse_iso_datetime(s)?;
                if has_z {
                    return None;
                }
                out.push(Some(ms));
            }
            _ => return None,
        }
    }
    Some(out)
}

/// A list of cells as one typed column: all booleans, all ints, ints and
/// floats (keeping ints > 2^53 exact as text if mixed with floats), all ISO
/// dates, all ISO naive datetimes, or text.
fn list_column(cells: &[Value]) -> Option<Column> {
    const MAX_EXACT_FLOAT_INT: u64 = 1_u64 << 53;
    let mut saw_non_null = false;
    let mut all_bool = true;
    let mut all_int = true;
    let mut all_num_exact = true;
    let mut all_str = true;
    let mut first_str: Option<&str> = None;

    for c in cells {
        match c {
            Value::None => {}
            Value::Bool(_) => {
                saw_non_null = true;
                all_int = false;
                all_num_exact = false;
                all_str = false;
            }
            Value::Int(i) => {
                saw_non_null = true;
                all_bool = false;
                all_str = false;
                if i.unsigned_abs() > MAX_EXACT_FLOAT_INT {
                    all_num_exact = false;
                }
            }
            Value::Float(_) => {
                saw_non_null = true;
                all_bool = false;
                all_int = false;
                all_str = false;
            }
            Value::Str(s) => {
                saw_non_null = true;
                all_bool = false;
                all_int = false;
                all_num_exact = false;
                if first_str.is_none() {
                    first_str = Some(s.as_ref());
                }
            }
            _ => {
                saw_non_null = true;
                all_bool = false;
                all_int = false;
                all_num_exact = false;
                all_str = false;
            }
        }
    }

    if saw_non_null && all_bool {
        return Some(Column::Bool(
            cells.iter().map(|c| if let Value::Bool(b) = c { Some(*b) } else { None }).collect(),
        ));
    }
    if saw_non_null && all_int {
        return Some(Column::Int(
            cells.iter().map(|c| if let Value::Int(i) = c { Some(*i) } else { None }).collect(),
        ));
    }
    if saw_non_null && all_num_exact {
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
    if saw_non_null && all_str {
        if let Some(first) = first_str {
            if parse_iso_date(first).is_some()
                && let Some(days) = try_parse_all_dates(cells)
            {
                return Some(Column::Date(days));
            }
            if parse_iso_datetime(first).is_some_and(|(_, has_z)| !has_z)
                && let Some(ms) = try_parse_all_datetimes(cells)
            {
                return Some(Column::Datetime(ms));
            }
        }
        return Some(Column::Str(
            cells.iter().map(|c| if let Value::Str(s) = c { Some(s.clone()) } else { None }).collect(),
        ));
    }
    Some(Column::Str(
        cells
            .iter()
            .map(|c| match c {
                Value::None => None,
                Value::Str(s) => Some(s.clone()),
                other => Some(Arc::from(py::str(other))),
            })
            .collect(),
    ))
}

/// A table as `{column: [cells]}`.
pub fn columns_map(f: &Table) -> IndexMap<String, Value> {
    f.to_columns_map()
}

// --- the Table View ---------------------------------------------------------

fn array_shape_text(a: &weave_core::array::Array) -> String {
    let (rows, cols) = a.grid();
    let base =
        format!("{} × {}", table_node::plural(rows, "row", "rows"), table_node::plural(cols, "col", "cols"));
    match a.shape() {
        [] => format!("scalar ({base})"),
        [_] | [_, _] => base,
        shape => {
            let dims = shape.iter().map(usize::to_string).collect::<Vec<_>>().join("×");
            format!("{base} (shape {dims})")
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

/// A list of cells as one typed column for `TableView`, reusing [`list_column`].
fn table_view_column(cells: &[Value]) -> Column {
    list_column(cells).expect("list_column always succeeds")
}

/// Pad *cells* with `Value::None` up to *len*.
fn pad_cells(mut cells: Vec<Value>, len: usize) -> Vec<Value> {
    cells.resize(len, Value::None);
    cells
}

/// Convert a value to a [`Table`] specifically for `TableView`, without changing
/// what [`as_frame`] accepts for writers.
fn table_view_frame(v: &Value) -> Option<Table> {
    match v {
        Value::List(rows) => {
            if rows.is_empty() {
                return Table::new(vec![], vec![]).ok();
            }
            if rows.iter().all(|r| matches!(r, Value::Map(_))) {
                return as_frame(v);
            }
            if let Some(cols) = rows.iter().map(items).collect::<Option<Vec<_>>>() {
                let max_len = cols.iter().map(Vec::len).max().unwrap_or(0);
                let (names, _, _) = normalize_column_names((0..cols.len()).map(|_| String::new()));
                let columns = cols.into_iter().map(|c| table_view_column(&pad_cells(c, max_len))).collect();
                return Table::new(names, columns).ok();
            }
            Table::new(vec!["column_1".into()], vec![table_view_column(rows)]).ok()
        }
        Value::Map(m) => {
            if m.is_empty() {
                return Table::new(vec![], vec![]).ok();
            }
            if let Some(cols) = m.values().map(items).collect::<Option<Vec<_>>>() {
                let max_len = cols.iter().map(Vec::len).max().unwrap_or(0);
                let (names, _, _) = normalize_column_names(m.keys().cloned());
                let columns = cols.into_iter().map(|c| table_view_column(&pad_cells(c, max_len))).collect();
                return Table::new(names, columns).ok();
            }
            let keys = m.keys().map(|k| Some(Arc::from(k.as_str()))).collect();
            let vals: Vec<Value> = m.values().cloned().collect();
            Table::new(vec!["key".into(), "value".into()], vec![Column::Str(keys), table_view_column(&vals)])
                .ok()
        }
        other => as_frame(other),
    }
}

/// `TableView`: displays a table (Table, dict of lists, dict of single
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
                if let Some(f) = Table::of(v) {
                    (shape_text(Some(f)), v.clone())
                } else if let Some(a) = scalar_array(v) {
                    (array_shape_text(&a), Value::Array(Arc::new(a)))
                } else if let Value::Opaque(o) = v
                    && let Some(src) = o.as_table()
                {
                    (
                        format!(
                            "{} × {}",
                            table_node::plural(src.rows(), "row", "rows"),
                            table_node::plural(src.columns().len(), "col", "cols")
                        ),
                        v.clone(),
                    )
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
                                (shape_text(Some(&f)), f.into_value())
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
        assert_eq!(Table::of(&table3), Table::of(&table));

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

        // Date and naive datetime columns round-trip through list, dict, and json.
        let days = weave_core::table::days_from_civil(2024, 5, 6) as i32;
        let ms = i64::from(days) * 86_400_000 + ((3 * 60 + 4) * 60 + 5) * 1000 + 250;
        let date_tbl = Table::new(
            vec!["day".into(), "when".into(), "mixed".into(), "z_time".into()],
            vec![
                Column::Date(vec![Some(days), None, Some(days + 1)]),
                Column::Datetime(vec![Some(ms), None, Some(ms + 1000)]),
                Column::Str(vec![Some("2024-05-06".into()), Some("not-a-date".into()), None]),
                Column::Str(vec![Some("2024-05-06T03:04:05Z".into()), None, None]),
            ],
        )
        .unwrap()
        .into_value();
        let d_dict = cast(df, dict, date_tbl.clone()).unwrap();
        let d_back = cast(dict, df, d_dict.clone()).unwrap();
        assert_eq!(Table::of(&d_back), Table::of(&date_tbl));
        let d_list = cast(df, list, date_tbl.clone()).unwrap();
        let l_back = cast(list, df, d_list).unwrap();
        assert_eq!(Table::of(&l_back), Table::of(&date_tbl));
        let j_back = cast(json, df, cast(df, json, date_tbl.clone()).unwrap()).unwrap();
        assert_eq!(Table::of(&j_back), Table::of(&date_tbl));

        // Large integer arrays > 2^53 stay exact in array -> table -> array.
        let huge = 9_007_199_254_740_993_i64;
        let int_arr = Value::from(Array::from_vec(vec![i64::MIN, huge, i64::MAX], vec![3, 1]).unwrap());
        let int_tbl = cast(nd, df, int_arr).unwrap();
        assert_eq!(Table::of(&int_tbl).unwrap().names(), ["column_1"]);
        let Value::Array(int_back) = cast(df, nd, int_tbl).unwrap() else { panic!("expected int array") };
        assert_eq!(int_back.as_slice::<i64>().unwrap(), &[i64::MIN, huge, i64::MAX]);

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

    #[test]
    fn duration_column_across_operations() {
        use weave_core::node::{Context, Kernel};
        use weave_core::table::{ColumnType, format_duration_ms};

        let never = || false;
        let d1 = 86_400_000 + (2 * 3600 + 3 * 60 + 4) * 1000 + 500; // 1 d 02:03:04.5
        let d2 = 3_600_000; // 01:00:00
        let d3 = -500_i64; // -00:00:00.5

        let tbl = Table::new(
            vec!["g".into(), "d".into()],
            vec![
                Column::Str(vec![Some("a".into()), Some("a".into()), Some("b".into()), Some("a".into())]),
                Column::Duration(vec![Some(d1), Some(d2), Some(d3), None]),
            ],
        )
        .unwrap();

        // Display text, list/dict/json text representation.
        assert_eq!(tbl.columns()[1].text(0).as_deref(), Some("1 d 02:03:04.5"));
        assert_eq!(tbl.columns()[1].value(0), Value::str("1 d 02:03:04.5"));
        assert_eq!(tbl.columns()[1].type_label(), "Duration");
        assert!(tbl.columns()[1].value(3).is_none());

        // Sort (missing last, ascending).
        let mut s_order: Vec<usize> = (0..tbl.height()).collect();
        s_order.sort_by(|&a, &b| tbl.columns()[1].cmp_rows(a, b, false, false));
        let sorted = tbl.take_rows(&s_order).unwrap();
        assert_eq!(sorted.columns()[1].text(0).as_deref(), Some("-00:00:00.5"));
        assert_eq!(sorted.columns()[1].text(1).as_deref(), Some("01:00:00"));
        assert_eq!(sorted.columns()[1].text(2).as_deref(), Some("1 d 02:03:04.5"));
        assert!(sorted.columns()[1].is_null(3));

        // Group: count, count_distinct, sum, mean, median, min, max, first, last; std refused.
        let agg = |col: &str, kind: group::AggKind| group::Agg {
            column: Some(col.into()),
            kind,
            name: None,
            separator: ", ".into(),
        };
        let aggs = vec![
            agg("d", group::AggKind::Count),
            agg("d", group::AggKind::CountDistinct),
            agg("d", group::AggKind::Sum),
            agg("d", group::AggKind::Mean),
            agg("d", group::AggKind::Median),
            agg("d", group::AggKind::Min),
            agg("d", group::AggKind::Max),
            agg("d", group::AggKind::First),
            agg("d", group::AggKind::Last),
        ];
        let g = group::group_by(&tbl, &["g"], &aggs, &never).unwrap();
        assert_eq!(g.columns()[1].value(0), Value::Int(2));
        assert_eq!(g.columns()[2].value(0), Value::Int(2));
        assert_eq!(g.columns()[3].text(0).as_deref(), Some(format_duration_ms(d1 + d2).as_str()));
        assert_eq!(g.columns()[4].text(0).as_deref(), Some(format_duration_ms((d1 + d2) / 2).as_str()));
        assert_eq!(g.columns()[5].text(0).as_deref(), Some(format_duration_ms((d1 + d2) / 2).as_str()));
        assert_eq!(g.columns()[6].text(0).as_deref(), Some("01:00:00"));
        assert_eq!(g.columns()[7].text(0).as_deref(), Some("1 d 02:03:04.5"));
        assert_eq!(g.columns()[8].text(0).as_deref(), Some("1 d 02:03:04.5"));
        assert!(g.columns()[9].is_null(0));
        let std_err = group::group_by(&tbl, &["g"], &[agg("d", group::AggKind::Std)], &never).unwrap_err();
        assert!(std_err.contains("Duration"), "{std_err}");

        // Sum overflow errors naming the column.
        let ovf =
            Table::new(vec!["dur".into()], vec![Column::Duration(vec![Some(i64::MAX), Some(1)])]).unwrap();
        let ovf_err = group::group_by(&ovf, &[], &[agg("dur", group::AggKind::Sum)], &never).unwrap_err();
        assert!(ovf_err.contains("dur") && ovf_err.contains("overflow"), "{ovf_err}");

        // Join on Duration key.
        let right = Table::new(
            vec!["d".into(), "tag".into()],
            vec![Column::Duration(vec![Some(d2)]), Column::Str(vec![Some("hour".into())])],
        )
        .unwrap();
        let j = join::join_tables(
            &tbl,
            &right,
            &[("d", "d")],
            join::JoinKind::Inner,
            "_r",
            join::DEFAULT_MAX_JOIN_ROWS,
            &never,
        )
        .unwrap();
        assert_eq!(j.table.height(), 1);
        assert_eq!(j.table.columns()[2].text(0).as_deref(), Some("hour"));

        // Change Column Type: Duration <-> Text, and incompatible refused.
        let as_text =
            clean::change_column_type(&tbl, "d", ColumnType::Str, &clean::CastOptions::default(), &never)
                .unwrap();
        assert_eq!(as_text.table.columns()[1].column_type(), ColumnType::Str);
        let back = clean::change_column_type(
            &as_text.table,
            "d",
            ColumnType::Duration,
            &clean::CastOptions::default(),
            &never,
        )
        .unwrap();
        assert_eq!(back.table.columns()[1], tbl.columns()[1]);
        let bad_cast =
            clean::change_column_type(&tbl, "d", ColumnType::Int, &clean::CastOptions::default(), &never)
                .unwrap_err();
        assert!(bad_cast.contains("Duration") && bad_cast.contains("Integer"), "{bad_cast}");

        // Missing Values: fill with typed duration.
        let filled = clean::handle_missing(
            &tbl,
            &["d"],
            &clean::MissingAction::FillValue { text: "00:05:00".into(), decimal: csv_io::DecimalSign::Point },
            &never,
        )
        .unwrap();
        assert_eq!(filled.table.columns()[1].text(3).as_deref(), Some("00:05:00"));
        assert_eq!(filled.changed, 1);

        // Remove duplicates on Duration.
        let dup_tbl =
            Table::new(vec!["d".into()], vec![Column::Duration(vec![Some(d2), Some(d2), None, None])])
                .unwrap();
        let dedup = clean::remove_duplicates(&dup_tbl, &["d"], clean::KeepDuplicate::First, &never).unwrap();
        assert_eq!(dedup.table.height(), 2);

        // Append, Pivot, Unpivot.
        let app =
            reshape::append_tables(&[&tbl, &tbl], reshape::AppendColumns::FillMissing, None, &never).unwrap();
        assert_eq!(app.height(), 8);
        let piv = reshape::pivot(
            &Table::new(
                vec!["k".into(), "c".into(), "v".into()],
                vec![
                    Column::Str(vec![Some("r1".into())]),
                    Column::Str(vec![Some("c1".into())]),
                    Column::Duration(vec![Some(d1)]),
                ],
            )
            .unwrap(),
            &["k"],
            "c",
            "v",
            Some(group::AggKind::Sum),
            ", ",
            10,
            100,
            &never,
        )
        .unwrap();
        assert_eq!(piv.columns()[1].text(0).as_deref(), Some("1 d 02:03:04.5"));
        let unpiv = reshape::unpivot(
            &Table::new(
                vec!["k".into(), "a".into(), "b".into()],
                vec![
                    Column::Str(vec![Some("x".into())]),
                    Column::Duration(vec![Some(d2)]),
                    Column::Duration(vec![Some(d3)]),
                ],
            )
            .unwrap(),
            &["k"],
            &["a", "b"],
            "name",
            "val",
            100,
            &never,
        )
        .unwrap();
        assert_eq!(unpiv.height(), 2);
        assert_eq!(unpiv.columns()[2].column_type(), ColumnType::Duration);

        // Describe Table.
        let desc = describe::describe(&tbl, &never).unwrap();
        assert_eq!(desc.columns()[1].text(1).as_deref(), Some("Duration"));
        assert_eq!(desc.columns()[6].text(1).as_deref(), Some("-00:00:00.5"));
        assert_eq!(desc.columns()[7].text(1).as_deref(), Some("1 d 02:03:04.5"));
        assert!(desc.columns()[8].is_null(1));

        // Filter Rows compares Duration against text or HH:MM:SS.
        let mut fin: ValueMap = ValueMap::new();
        fin.insert("table".into(), tbl.clone().into_value());
        fin.insert("count".into(), Value::Int(1));
        fin.insert("col_0".into(), Value::str("d"));
        fin.insert("op_0".into(), Value::str("gt"));
        fin.insert("val_0".into(), Value::str("00:30:00"));
        let mut fctx = Context::new(Arc::new(std::sync::atomic::AtomicBool::new(false)), vec![]);
        let fout = filter_rows::FilterRows.compute(&fin, &mut fctx).unwrap();
        let weave_core::node::KernelOutput::Map(fmap) = fout else { panic!("expected map output") };
        let matched = Table::of(fmap.get("matched").unwrap()).unwrap();
        assert_eq!(matched.height(), 2);

        fin.insert("op_0".into(), Value::str("eq"));
        fin.insert("val_0".into(), Value::str("1 d 02:03:04.5"));
        let fout_eq = filter_rows::FilterRows.compute(&fin, &mut fctx).unwrap();
        let weave_core::node::KernelOutput::Map(fmap_eq) = fout_eq else { panic!("expected map output") };
        assert_eq!(Table::of(fmap_eq.get("matched").unwrap()).unwrap().height(), 1);

        // Table to Array refuses Duration.
        let mut ain: ValueMap = ValueMap::new();
        ain.insert("table".into(), tbl.clone().into_value());
        ain.insert("columns".into(), Value::list(vec![Value::str("d")]));
        let mut actx = Context::new(Arc::new(std::sync::atomic::AtomicBool::new(false)), vec![]);
        let arr_err = array_table::TableToArray.compute(&ain, &mut actx).unwrap_err();
        assert!(arr_err.message.contains("Duration"), "{}", arr_err.message);

        // CSV Writer & Excel Writer write Duration without errors.
        let dir = std::env::temp_dir().join(format!("weave_dur_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let csv_path = dir.join("dur.csv");
        let wopts = csv_io::WriteOptions {
            separator: csv_io::Separator::Comma,
            encoding: csv_io::WriteEncoding::Utf8,
            decimal: csv_io::DecimalSign::Point,
            has_header: true,
            quoting: csv_io::Quoting::Minimal,
            line_ending: csv_io::LineEnding::Unix,
        };
        csv_io::write_csv(&tbl, &csv_path, &wopts, None).unwrap();
        let csv_text = std::fs::read_to_string(&csv_path).unwrap();
        assert!(csv_text.contains("1 d 02:03:04.5"), "{csv_text}");
        let xlsx_path = dir.join("dur.xlsx");
        excel::write_excel(&tbl, "Sheet1", &xlsx_path, false).unwrap();
        assert!(xlsx_path.metadata().unwrap().len() > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
