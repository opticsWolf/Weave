// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Reshaping operations over [`Table`]: append tables, take rows, pivot, and
//! unpivot.
//!
//! Pivot reuses [`crate::group::GroupIndex`] and [`crate::group::aggregate`]
//! directly, compacting populated cells so large sparse pivots do not allocate
//! per-cell state for empty cells.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use weave_core::table::{Column, ColumnType, Table, normalize_column_names};

use crate::group::{
    AggKind, FastBuildHasher, GroupIndex, aggregate, build_group_index, build_group_index_limited,
    check_cancel, gather_opt_rows, gather_rows, is_all_missing, validate_agg, with_col,
};
use crate::join::exact_i64_to_f64;

/// Default limit on new columns created by [`pivot`].
pub const DEFAULT_MAX_PIVOT_COLS: usize = 1_000;
/// Default limit on result cells (`rows * new_cols`) created by [`pivot`].
pub const DEFAULT_MAX_PIVOT_CELLS: usize = 10_000_000;
/// Default limit on rows created by [`unpivot`].
pub const DEFAULT_MAX_UNPIVOT_ROWS: usize = 10_000_000;

/// How [`append_tables`] handles columns that do not appear in every table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppendColumns {
    FillMissing,
    Error,
    CommonOnly,
}

/// Optional source column added by [`append_tables`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SourceColumn {
    /// 1-based table number (`Integer`).
    Number(String),
    /// Table name (`Text`).
    Name { column: String, names: Vec<String> },
}

/// Which rows [`take_rows`] keeps.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TakeMode {
    First(usize),
    Last(usize),
    /// 1-based inclusive range (`start..=end`).
    Range {
        start: usize,
        end: usize,
    },
    /// Keep row 0, n, 2n, ...
    EveryNth(usize),
    /// Deterministic uniform sample without replacement using SplitMix64 with
    /// rejection-sampled bounds, returned in the original row order.
    Random {
        count: usize,
        seed: u64,
    },
}

/// Portable, deterministic SplitMix64 PRNG (zero extra dependencies).
struct SplitMix64(u64);

impl SplitMix64 {
    #[inline]
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    #[inline]
    fn next_below(&mut self, bound: usize) -> usize {
        let b = bound as u64;
        let threshold = b.wrapping_neg() % b;
        loop {
            let r = self.next_u64();
            if r >= threshold {
                return (r % b) as usize;
            }
        }
    }
}

fn push_nulls(target: &mut Column, count: usize, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    with_col!(target, |v, _wrap| {
        for i in 0..count {
            check_cancel(i, cancelled)?;
            v.push(None);
        }
    });
    Ok(())
}

fn push_same_vec<T: Clone>(
    d: &mut Vec<Option<T>>,
    s: &[Option<T>],
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    for x in s {
        check_cancel(d.len(), cancelled)?;
        d.push(x.clone());
    }
    Ok(())
}

fn push_column_into(
    target: &mut Column,
    src: &Column,
    col_name: &str,
    table_num: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    if is_all_missing(src) {
        return push_nulls(target, src.len(), cancelled);
    }
    match (target, src) {
        (Column::Int(d), Column::Int(s))
        | (Column::Datetime(d), Column::Datetime(s))
        | (Column::Duration(d), Column::Duration(s)) => {
            push_same_vec(d, s, cancelled)?;
        }
        (Column::Float(d), Column::Float(s)) => push_same_vec(d, s, cancelled)?,
        (Column::Bool(d), Column::Bool(s)) => push_same_vec(d, s, cancelled)?,
        (Column::Str(d), Column::Str(s)) => push_same_vec(d, s, cancelled)?,
        (Column::Date(d), Column::Date(s)) => push_same_vec(d, s, cancelled)?,
        (Column::Float(d), Column::Int(s)) => {
            for x in s {
                check_cancel(d.len(), cancelled)?;
                match x {
                    None => d.push(None),
                    Some(v) => {
                        let f = exact_i64_to_f64(*v).ok_or_else(|| {
                            format!(
                                "Column {col_name:?} in table {table_num} has integer {v}, which cannot be represented exactly as Float."
                            )
                        })?;
                        d.push(Some(f));
                    }
                }
            }
        }
        (t, s) => {
            return Err(format!(
                "Column {col_name:?} is {} in table {table_num}, expected {}.",
                s.type_label(),
                t.type_label()
            ));
        }
    }
    Ok(())
}

/// Append *tables* one below another, matching columns by name.
pub fn append_tables(
    tables: &[&Table],
    on_missing: AppendColumns,
    source_col: Option<&SourceColumn>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Table, String> {
    let numbered: Vec<(usize, &Table)> = tables.iter().enumerate().map(|(i, &t)| (i + 1, t)).collect();
    append_tables_numbered(&numbered, on_missing, source_col, cancelled)
}

/// Append *(table_number, table)* pairs one below another, matching columns by
/// name and preserving the caller's 1-based table numbers in error messages and
/// the optional numeric source column (for example when an unconnected input
/// slot is skipped).
pub fn append_tables_numbered(
    tables: &[(usize, &Table)],
    on_missing: AppendColumns,
    source_col: Option<&SourceColumn>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Table, String> {
    if tables.is_empty() {
        return Ok(Table::default());
    }
    if let Some(SourceColumn::Name { names, .. }) = source_col
        && names.len() != tables.len()
    {
        return Err(format!("Got {} table names for {} tables.", names.len(), tables.len()));
    }

    let (first_num, first) = tables[0];
    let out_names: Vec<String> = match on_missing {
        AppendColumns::CommonOnly => {
            let common: Vec<String> = first
                .names()
                .iter()
                .filter(|n| tables[1..].iter().all(|(_, t)| t.column_index(n).is_ok()))
                .cloned()
                .collect();
            if common.is_empty() {
                return Err("No common columns found across the tables to append.".into());
            }
            common
        }
        AppendColumns::Error => {
            let first_set: HashSet<&str> = first.names().iter().map(String::as_str).collect();
            for &(tnum, tbl) in &tables[1..] {
                if tbl.width() != first.width() || tbl.names().iter().any(|n| !first_set.contains(n.as_str()))
                {
                    return Err(format!("Table {tnum} does not have the same columns as table {first_num}."));
                }
            }
            first.names().to_vec()
        }
        AppendColumns::FillMissing => {
            let mut names = first.names().to_vec();
            let mut seen: HashSet<String> = names.iter().cloned().collect();
            for &(_, tbl) in &tables[1..] {
                for n in tbl.names() {
                    if seen.insert(n.clone()) {
                        names.push(n.clone());
                    }
                }
            }
            names
        }
    };

    // Determine merged type per column. All-missing columns adapt to any other type;
    // if every occurrence is all-missing, the first table's type wins.
    let mut merged_types = Vec::with_capacity(out_names.len());
    for name in &out_names {
        let mut first_type: Option<ColumnType> = None;
        let mut chosen: Option<(ColumnType, usize)> = None;
        for &(tnum, tbl) in tables {
            if let Some(ci) = tbl.names().iter().position(|n| n == name) {
                let col = tbl.columns()[ci].as_ref();
                let ty = col.column_type();
                if first_type.is_none() {
                    first_type = Some(ty);
                }
                if is_all_missing(col) {
                    continue;
                }
                chosen = match chosen {
                    None => Some((ty, tnum)),
                    Some((prev_ty, prev_t)) if prev_ty == ty => Some((prev_ty, prev_t)),
                    Some((ColumnType::Int, _)) if ty == ColumnType::Float => Some((ColumnType::Float, tnum)),
                    Some((ColumnType::Float, prev_t)) if ty == ColumnType::Int => {
                        Some((ColumnType::Float, prev_t))
                    }
                    Some((prev_ty, prev_t)) => {
                        return Err(format!(
                            "Column {name:?} is {} in table {prev_t} and {} in table {tnum}.",
                            prev_ty.label(),
                            ty.label(),
                        ));
                    }
                };
            }
        }
        merged_types.push(chosen.map(|(t, _)| t).or(first_type).unwrap_or(ColumnType::Str));
    }

    let total_rows: usize = tables
        .iter()
        .try_fold(0_usize, |acc, (_, t)| acc.checked_add(t.height()))
        .ok_or_else(|| "Total row count overflows usize.".to_string())?;

    let mut out_cols: Vec<Column> =
        merged_types.iter().map(|&ty| ty.empty_with_capacity(total_rows)).collect();

    for &(tnum, tbl) in tables {
        for (ci, col_name) in out_names.iter().enumerate() {
            match tbl.column_index(col_name) {
                Ok(src_ci) => {
                    push_column_into(&mut out_cols[ci], &tbl.columns()[src_ci], col_name, tnum, cancelled)?;
                }
                Err(_) => {
                    push_nulls(&mut out_cols[ci], tbl.height(), cancelled)?;
                }
            }
        }
    }

    let mut raw_names = out_names;
    let mut final_cols: Vec<Arc<Column>> = out_cols.into_iter().map(Arc::new).collect();

    if let Some(src) = source_col {
        match src {
            SourceColumn::Number(name) => {
                let mut v = Vec::with_capacity(total_rows);
                for &(tnum, tbl) in tables {
                    let num = tnum as i64;
                    for _ in 0..tbl.height() {
                        check_cancel(v.len(), cancelled)?;
                        v.push(Some(num));
                    }
                }
                raw_names.push(name.clone());
                final_cols.push(Arc::new(Column::Int(v)));
            }
            SourceColumn::Name { column, names } => {
                let mut v = Vec::with_capacity(total_rows);
                for (ti, &(_, tbl)) in tables.iter().enumerate() {
                    let label: Arc<str> = Arc::from(names[ti].as_str());
                    for _ in 0..tbl.height() {
                        check_cancel(v.len(), cancelled)?;
                        v.push(Some(label.clone()));
                    }
                }
                raw_names.push(column.clone());
                final_cols.push(Arc::new(Column::Str(v)));
            }
        }
    }

    let (names, _, _) = normalize_column_names(raw_names);
    Table::from_columns(names, final_cols)
}

/// Take a subset of rows from *table* in original row order.
pub fn take_rows(table: &Table, mode: TakeMode, cancelled: &dyn Fn() -> bool) -> Result<Table, String> {
    let h = table.height();
    let indices: Vec<usize> = match mode {
        TakeMode::First(n) => (0..n.min(h)).collect(),
        TakeMode::Last(n) => (h.saturating_sub(n)..h).collect(),
        TakeMode::Range { start, end } => {
            if start == 0 {
                return Err("Row range starts at 1, not 0.".into());
            }
            if end < start {
                return Err(format!("Row range end ({end}) is smaller than start ({start})."));
            }
            if start > h { Vec::new() } else { ((start - 1)..end.min(h)).collect() }
        }
        TakeMode::EveryNth(n) => {
            if n == 0 {
                return Err("Step for \"every n-th\" must be at least 1.".into());
            }
            (0..h).step_by(n).collect()
        }
        TakeMode::Random { count, seed } => {
            if count >= h {
                (0..h).collect()
            } else if count == 0 {
                Vec::new()
            } else {
                let mut rng = SplitMix64(seed);
                if count.saturating_mul(4) < h {
                    // Floyd's algorithm: O(count) time and memory, unbiased without replacement.
                    let mut chosen = HashSet::with_capacity(count);
                    for j in (h - count)..h {
                        check_cancel(j, cancelled)?;
                        let t = rng.next_below(j + 1);
                        if !chosen.insert(t) {
                            chosen.insert(j);
                        }
                    }
                    let mut out: Vec<usize> = chosen.into_iter().collect();
                    out.sort_unstable();
                    out
                } else {
                    // Partial Fisher-Yates shuffle.
                    let mut pool: Vec<usize> = (0..h).collect();
                    for i in 0..count {
                        check_cancel(i, cancelled)?;
                        let j = i + rng.next_below(h - i);
                        pool.swap(i, j);
                    }
                    pool.truncate(count);
                    pool.sort_unstable();
                    pool
                }
            }
        }
    };

    let out_cols = table
        .columns()
        .iter()
        .map(|col| gather_rows(col, &indices, cancelled).map(Arc::new))
        .collect::<Result<Vec<_>, _>>()?;
    Table::from_columns(table.names().to_vec(), out_cols)
}

fn pivot_col_label(col: &Column, row: Option<usize>) -> String {
    let Some(r) = row else {
        return "missing".into();
    };
    if let Column::Float(v) = col
        && let Some(f) = v[r]
    {
        if f.is_nan() {
            return "NaN".into();
        }
        if f == 0.0 {
            return "0.0".into();
        }
    }
    col.text(r).unwrap_or_else(|| "missing".into())
}

fn empty_pivot_column(kind: AggKind, val_col: &Column, n_rows: usize) -> Column {
    match kind {
        AggKind::Count | AggKind::CountDistinct => Column::Int(vec![Some(0); n_rows]),
        AggKind::Sum | AggKind::Mean | AggKind::Median => match val_col {
            Column::Float(_) => Column::Float(vec![None; n_rows]),
            Column::Duration(_) => Column::Duration(vec![None; n_rows]),
            _ if kind == AggKind::Sum => Column::Int(vec![None; n_rows]),
            _ => Column::Float(vec![None; n_rows]),
        },
        AggKind::Std => Column::Float(vec![None; n_rows]),
        AggKind::JoinText => Column::Str(vec![None; n_rows]),
        AggKind::Min | AggKind::Max | AggKind::First | AggKind::Last => {
            with_col!(val_col, |_v, wrap| wrap(vec![None; n_rows]))
        }
    }
}

fn scatter_pivot_column(dst: &mut Column, src: &Column, cell_pos: &[(usize, usize)], src_idx: usize) {
    match (dst, src) {
        (Column::Int(d), Column::Int(s))
        | (Column::Datetime(d), Column::Datetime(s))
        | (Column::Duration(d), Column::Duration(s)) => {
            d[cell_pos[src_idx].1] = s[src_idx];
        }
        (Column::Float(d), Column::Float(s)) => d[cell_pos[src_idx].1] = s[src_idx],
        (Column::Bool(d), Column::Bool(s)) => d[cell_pos[src_idx].1] = s[src_idx],
        (Column::Str(d), Column::Str(s)) => d[cell_pos[src_idx].1] = s[src_idx].clone(),
        (Column::Date(d), Column::Date(s)) => d[cell_pos[src_idx].1] = s[src_idx],
        _ => unreachable!("matching pivot column types"),
    }
}

/// Pivot *table* by row columns *index*, turning unique values of *columns*
/// into new columns populated from *values* using *agg* (or erroring on
/// duplicates when *agg* is `None`).
///
/// Aggregates only over populated `(row, column)` cells so sparse pivots up to
/// `DEFAULT_MAX_PIVOT_CELLS` do not allocate per-cell state for empty cells.
#[allow(clippy::too_many_arguments)]
pub fn pivot(
    table: &Table,
    index: &[&str],
    columns: &str,
    values: &str,
    agg: Option<AggKind>,
    separator: &str,
    max_new_cols: usize,
    max_cells: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<Table, String> {
    let mut seen_idx = HashSet::with_capacity(index.len());
    let mut idx_cols = Vec::with_capacity(index.len());
    for &name in index {
        if !seen_idx.insert(name) {
            return Err(format!("Column that stays {name:?} is listed more than once."));
        }
        idx_cols.push(table.column_index(name)?);
    }
    let col_idx = table.column_index(columns)?;
    let val_idx = table.column_index(values)?;

    let effective_agg = agg.unwrap_or(AggKind::First);
    validate_agg(effective_agg, Some(values), Some(table.columns()[val_idx].as_ref()))?;

    let col_col = table.columns()[col_idx].as_ref();
    let val_col = table.columns()[val_idx].as_ref();
    let row_key_cols: Vec<&Column> = idx_cols.iter().map(|&i| table.columns()[i].as_ref()).collect();

    // Count new columns first and enforce `max_new_cols` before reserving cell memory.
    let col_groups = build_group_index_limited(table.height(), &[col_col], max_new_cols, cancelled)?
        .ok_or_else(|| {
            format!("Pivot would create more than {max_new_cols} new columns from {columns:?}.")
        })?;
    let row_groups = build_group_index(table.height(), &row_key_cols, cancelled)?;

    let n_rows = row_groups.n_groups;
    let n_cols = col_groups.n_groups;
    let n_cells = (n_rows as u128) * (n_cols as u128);
    if n_cells > max_cells as u128 {
        return Err(format!(
            "Pivot would create {n_cells} cells ({n_rows} rows x {n_cols} new columns), which exceeds the limit of {max_cells} cells."
        ));
    }

    // Compact only populated `(col_gid, row_gid)` cells into dense ids `0..cell_pos.len()`.
    let mut dense_map: HashMap<u128, usize, FastBuildHasher> = HashMap::with_hasher(FastBuildHasher);
    let mut cell_pos: Vec<(usize, usize)> = Vec::new();
    let mut cell_row_group = Vec::with_capacity(table.height());
    for r in 0..table.height() {
        check_cancel(r, cancelled)?;
        let cg = col_groups.group_of(r);
        let rg = row_groups.group_of(r);
        let key = (cg as u128) * (n_rows as u128) + (rg as u128);
        let cid = *dense_map.entry(key).or_insert_with(|| {
            let id = cell_pos.len();
            cell_pos.push((cg, rg));
            id
        });
        cell_row_group.push(cid);
    }
    drop(dense_map);
    let cell_index = GroupIndex::from_row_groups(cell_pos.len(), cell_row_group)?;

    if agg.is_none() {
        for r in 0..table.height() {
            check_cancel(r, cancelled)?;
            let cid = cell_index.group_of(r);
            if cell_index.counts[cid] > 1 {
                let row_desc = if idx_cols.is_empty() {
                    "(whole table)".to_string()
                } else {
                    idx_cols
                        .iter()
                        .map(|&i| {
                            format!(
                                "{}={}",
                                table.names()[i],
                                table.columns()[i].text(r).unwrap_or_else(|| "missing".into())
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                let col_desc = pivot_col_label(col_col, Some(r));
                return Err(format!(
                    "Multiple rows fall into pivot cell ({row_desc}; {columns}={col_desc}); choose a calculation."
                ));
            }
        }
    }

    let dense_vals =
        aggregate(effective_agg, Some(values), Some(val_col), &cell_index, separator, cancelled)?;

    let mut raw_names = Vec::with_capacity(idx_cols.len() + n_cols);
    let mut out_cols = Vec::with_capacity(idx_cols.len() + n_cols);

    for &i in &idx_cols {
        raw_names.push(table.names()[i].clone());
        out_cols.push(Arc::new(gather_opt_rows(&table.columns()[i], &row_groups.first_row, cancelled)?));
    }

    let mut pivot_cols: Vec<Column> =
        (0..n_cols).map(|_| empty_pivot_column(effective_agg, val_col, n_rows)).collect();
    for (src_idx, &(cg, _rg)) in cell_pos.iter().enumerate() {
        check_cancel(src_idx, cancelled)?;
        scatter_pivot_column(&mut pivot_cols[cg], &dense_vals, &cell_pos, src_idx);
    }
    for (first_r, col) in col_groups.first_row.iter().zip(pivot_cols) {
        raw_names.push(pivot_col_label(col_col, *first_r));
        out_cols.push(Arc::new(col));
    }

    let (names, _, _) = normalize_column_names(raw_names);
    Table::from_columns(names, out_cols)
}

/// The type that holds every cell of the columns at *indices*: theirs, or
/// Float for Integer beside Float. All-missing columns adapt to any other
/// type; if every column is all-missing, the first one's type wins.
fn common_type(table: &Table, indices: &[usize]) -> Result<ColumnType, String> {
    let mut chosen: Option<(ColumnType, &str)> = None;
    for &vi in indices {
        let col = table.columns()[vi].as_ref();
        if is_all_missing(col) {
            continue;
        }
        let ty = col.column_type();
        let cname = table.names()[vi].as_str();
        chosen = match chosen {
            None => Some((ty, cname)),
            Some((prev_ty, prev_name)) if prev_ty == ty => Some((prev_ty, prev_name)),
            Some((ColumnType::Int, _)) if ty == ColumnType::Float => Some((ColumnType::Float, cname)),
            Some((ColumnType::Float, prev_name)) if ty == ColumnType::Int => {
                Some((ColumnType::Float, prev_name))
            }
            Some((prev_ty, prev_name)) => {
                return Err(format!(
                    "Column {prev_name:?} is {} and column {cname:?} is {}. Use Change Column Type first.",
                    prev_ty.label(),
                    ty.label()
                ));
            }
        };
    }
    Ok(chosen.map_or_else(|| table.columns()[indices[0]].column_type(), |(t, _)| t))
}

/// That no integer of the columns at *indices* changes when they become *ty*.
fn check_exact(
    table: &Table,
    indices: &[usize],
    ty: ColumnType,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    if ty != ColumnType::Float {
        return Ok(());
    }
    for &vi in indices {
        let Column::Int(ints) = table.columns()[vi].as_ref() else { continue };
        for (r, item) in ints.iter().enumerate() {
            check_cancel(r, cancelled)?;
            if let Some(i) = item
                && exact_i64_to_f64(*i).is_none()
            {
                return Err(format!(
                    "Column {:?} row {} has integer {i}, which cannot be represented exactly as Float.",
                    table.names()[vi],
                    r + 1
                ));
            }
        }
    }
    Ok(())
}

/// A transposed table, and whether its cells had to become text.
#[derive(Debug)]
pub struct Transposed {
    pub table: Table,
    pub as_text: bool,
}

/// Swap rows and columns: each row of *table* becomes a column, named by its
/// cell in *names_from* (else `row_1`, `row_2`, ...), and each other column a
/// row, its name in the first column, *name_col*. Cells of types that have no
/// common one become text with *mixed_as_text*, else they are an error.
pub fn transpose(
    table: &Table,
    names_from: Option<&str>,
    name_col: &str,
    mixed_as_text: bool,
    max_cols: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<Transposed, String> {
    let names_at = names_from.map(|n| table.column_index(n)).transpose()?;
    let turned: Vec<usize> = (0..table.width()).filter(|i| Some(*i) != names_at).collect();
    let (h, k) = (table.height(), turned.len());
    if h > max_cols {
        return Err(format!(
            "Transpose Table would make {h} columns, one for each row, which exceeds the limit of {max_cols}."
        ));
    }

    let mut raw_names = Vec::with_capacity(h + 1);
    raw_names.push(name_col.to_string());
    for r in 0..h {
        raw_names.push(match names_at {
            Some(i) => pivot_col_label(&table.columns()[i], Some(r)),
            None => format!("row_{}", r + 1),
        });
    }
    let mut out_cols = Vec::with_capacity(h + 1);
    let old = turned.iter().map(|&i| Some(Arc::from(table.names()[i].as_str()))).collect();
    out_cols.push(Arc::new(Column::Str(old)));

    let mut as_text = false;
    if k > 0 {
        let fits = common_type(table, &turned)
            .and_then(|ty| check_exact(table, &turned, ty, cancelled).map(|()| ty));
        check_cancel(0, cancelled)?;
        let ty = match fits {
            Ok(ty) => ty,
            Err(_) if mixed_as_text => {
                as_text = true;
                ColumnType::Str
            }
            Err(e) => return Err(e),
        };
        // Every cell in one column, a source column after the other; a row of
        // the table is then every h-th cell of it.
        let mut cells = ty.empty_with_capacity(h * k);
        for &i in &turned {
            let col = table.columns()[i].as_ref();
            if let (true, Column::Str(d)) = (as_text, &mut cells) {
                for r in 0..h {
                    check_cancel(d.len(), cancelled)?;
                    d.push(col.text(r).map(Arc::from));
                }
            } else {
                push_column_into(&mut cells, col, &table.names()[i], 1, cancelled)?;
            }
        }
        for r in 0..h {
            let row: Vec<usize> = (0..k).map(|c| c * h + r).collect();
            out_cols.push(Arc::new(gather_rows(&cells, &row, cancelled)?));
        }
    } else {
        for _ in 0..h {
            out_cols.push(Arc::new(Column::Str(Vec::new())));
        }
    }
    let (names, _, _) = normalize_column_names(raw_names);
    Ok(Transposed { table: Table::from_columns(names, out_cols)?, as_text })
}

/// Unpivot (melt) *table*: keep *stay_cols* and turn *value_cols* (all other
/// columns when empty) into rows of `(name_col, value_col)`.
pub fn unpivot(
    table: &Table,
    stay_cols: &[&str],
    value_cols: &[&str],
    name_col: &str,
    value_col: &str,
    max_rows: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<Table, String> {
    let mut seen_stay = HashSet::with_capacity(stay_cols.len());
    let mut stay_indices = Vec::with_capacity(stay_cols.len());
    for &name in stay_cols {
        if !seen_stay.insert(name) {
            return Err(format!("Column that stays {name:?} is listed more than once."));
        }
        stay_indices.push(table.column_index(name)?);
    }

    let val_indices: Vec<usize> = if value_cols.is_empty() {
        (0..table.width()).filter(|i| !stay_indices.contains(i)).collect()
    } else {
        let mut seen_v = HashSet::with_capacity(value_cols.len());
        let mut out = Vec::with_capacity(value_cols.len());
        for &name in value_cols {
            if !seen_v.insert(name) {
                return Err(format!("Value column {name:?} is listed more than once."));
            }
            out.push(table.column_index(name)?);
        }
        out
    };

    if val_indices.is_empty() {
        return Err("Unpivot needs at least one value column.".into());
    }

    let merged = common_type(table, &val_indices)?;

    // Overflow-free pre-count before allocating output memory.
    let h = table.height();
    let k = val_indices.len();
    let total_rows = (h as u128) * (k as u128);
    if total_rows > max_rows as u128 {
        return Err(format!(
            "Unpivot would produce {total_rows} rows, which exceeds the limit of {max_rows} rows."
        ));
    }
    let cap = total_rows as usize;

    // Validate exactness for Int -> Float before building output.
    check_exact(table, &val_indices, merged, cancelled)?;

    let mut raw_names = Vec::with_capacity(stay_indices.len() + 2);
    let mut out_cols: Vec<Arc<Column>> = Vec::with_capacity(stay_indices.len() + 2);

    // Repeat each staying column k times per row using the shared gather helper.
    let mut repeat_indices = Vec::with_capacity(cap);
    let mut written = 0_usize;
    for r in 0..h {
        for _ in 0..k {
            check_cancel(written, cancelled)?;
            written += 1;
            repeat_indices.push(r);
        }
    }
    for &ii in &stay_indices {
        raw_names.push(table.names()[ii].clone());
        out_cols.push(Arc::new(gather_rows(&table.columns()[ii], &repeat_indices, cancelled)?));
    }

    let val_names: Vec<Arc<str>> =
        val_indices.iter().map(|&i| Arc::from(table.names()[i].as_str())).collect();
    let mut names_vec = Vec::with_capacity(cap);
    let mut written = 0_usize;
    for _ in 0..h {
        for vn in &val_names {
            check_cancel(written, cancelled)?;
            written += 1;
            names_vec.push(Some(vn.clone()));
        }
    }
    raw_names.push(name_col.to_string());
    out_cols.push(Arc::new(Column::Str(names_vec)));

    let val_refs: Vec<(&Column, bool)> = val_indices
        .iter()
        .map(|&i| {
            let c = table.columns()[i].as_ref();
            (c, is_all_missing(c))
        })
        .collect();
    let mut vals_col = merged.empty_with_capacity(cap);
    let mut written = 0_usize;
    for r in 0..h {
        for &(col, all_miss) in &val_refs {
            check_cancel(written, cancelled)?;
            written += 1;
            if all_miss {
                with_col!(&mut vals_col, |d, _wrap| d.push(None));
            } else {
                match (&mut vals_col, col) {
                    (Column::Int(d), Column::Int(s))
                    | (Column::Datetime(d), Column::Datetime(s))
                    | (Column::Duration(d), Column::Duration(s)) => d.push(s[r]),
                    (Column::Float(d), Column::Float(s)) => d.push(s[r]),
                    (Column::Float(d), Column::Int(s)) => d.push(s[r].map(|i| i as f64)),
                    (Column::Bool(d), Column::Bool(s)) => d.push(s[r]),
                    (Column::Str(d), Column::Str(s)) => d.push(s[r].clone()),
                    (Column::Date(d), Column::Date(s)) => d.push(s[r]),
                    _ => unreachable!("types validated"),
                }
            }
        }
    }
    raw_names.push(value_col.to_string());
    out_cols.push(Arc::new(vals_col));

    let (names, _, _) = normalize_column_names(raw_names);
    Table::from_columns(names, out_cols)
}

#[cfg(test)]
mod tests {
    use super::*;
    use weave_core::value::Value;

    fn never() -> bool {
        false
    }

    #[test]
    fn append_tables_rules_and_all_missing_and_errors() {
        let t1 = Table::new(
            vec!["a".into(), "b".into()],
            vec![Column::Int(vec![Some(1), Some(2)]), Column::Str(vec![Some("x".into()), None])],
        )
        .unwrap();
        let t2 = Table::new(
            vec!["b".into(), "a".into(), "c".into()],
            vec![
                Column::Str(vec![Some("y".into())]),
                Column::Float(vec![Some(3.5)]),
                Column::Bool(vec![Some(true)]),
            ],
        )
        .unwrap();

        let filled = append_tables(
            &[&t1, &t2],
            AppendColumns::FillMissing,
            Some(&SourceColumn::Number("src".into())),
            &never,
        )
        .unwrap();
        assert_eq!(filled.names(), ["a", "b", "c", "src"]);
        assert_eq!(filled.height(), 3);
        assert_eq!(filled.columns()[0].dtype(), "Float64");
        assert_eq!(filled.columns()[0].value(2), Value::Float(3.5));
        assert!(filled.columns()[2].is_null(0));
        assert_eq!(filled.columns()[2].value(2), Value::Bool(true));
        assert_eq!(filled.columns()[3].value(0), Value::Int(1));
        assert_eq!(filled.columns()[3].value(2), Value::Int(2));

        let common = append_tables(&[&t1, &t2], AppendColumns::CommonOnly, None, &never).unwrap();
        assert_eq!(common.names(), ["a", "b"]);

        // CommonOnly with no common columns errors.
        let disjoint = Table::new(vec!["z".into()], vec![Column::Int(vec![Some(1)])]).unwrap();
        assert!(append_tables(&[&t1, &disjoint], AppendColumns::CommonOnly, None, &never).is_err());

        // All-missing Text column (e.g. empty CSV column) fits Integer column.
        let empty_csv = Table::new(vec!["a".into()], vec![Column::Str(vec![None, None])]).unwrap();
        let merged = append_tables(&[&empty_csv, &t1], AppendColumns::FillMissing, None, &never).unwrap();
        assert_eq!(merged.columns()[0].dtype(), "Int64");
        assert!(merged.columns()[0].is_null(0));
        assert_eq!(merged.columns()[0].value(2), Value::Int(1));

        // All-missing everywhere keeps the first table's type.
        let empty_int = Table::new(vec!["a".into()], vec![Column::Int(vec![])]).unwrap();
        let both_empty =
            append_tables(&[&empty_csv, &empty_int], AppendColumns::FillMissing, None, &never).unwrap();
        assert_eq!(both_empty.columns()[0].dtype(), "String");

        assert!(append_tables(&[&t1, &t2], AppendColumns::Error, None, &never).is_err());

        // Type mismatch names column, both types, and both table numbers.
        let t_str = Table::new(vec!["x".into()], vec![Column::Str(vec![Some("hi".into())])]).unwrap();
        let t_empty = Table::new(vec!["x".into()], vec![Column::Bool(vec![None])]).unwrap();
        let t_int = Table::new(vec!["x".into()], vec![Column::Int(vec![Some(1)])]).unwrap();
        let err =
            append_tables(&[&t_str, &t_empty, &t_int], AppendColumns::FillMissing, None, &never).unwrap_err();
        assert_eq!(err, "Column \"x\" is Text in table 1 and Integer in table 3.");
    }

    #[test]
    fn take_rows_modes_and_deterministic_random() {
        let t = Table::new(vec!["id".into()], vec![Column::Int((0..10).map(Some).collect())]).unwrap();

        assert_eq!(take_rows(&t, TakeMode::First(3), &never).unwrap().height(), 3);
        assert_eq!(take_rows(&t, TakeMode::First(99), &never).unwrap().height(), 10);
        assert_eq!(take_rows(&t, TakeMode::Last(2), &never).unwrap().columns()[0].value(0), Value::Int(8));
        let rng_out = take_rows(&t, TakeMode::Range { start: 3, end: 5 }, &never).unwrap();
        assert_eq!(
            (0..rng_out.height()).map(|r| rng_out.columns()[0].value(r)).collect::<Vec<_>>(),
            vec![Value::Int(2), Value::Int(3), Value::Int(4)]
        );
        let nth = take_rows(&t, TakeMode::EveryNth(4), &never).unwrap();
        assert_eq!(
            (0..nth.height()).map(|r| nth.columns()[0].value(r)).collect::<Vec<_>>(),
            vec![Value::Int(0), Value::Int(4), Value::Int(8)]
        );
        assert!(take_rows(&t, TakeMode::EveryNth(0), &never).is_err());
        assert!(take_rows(&t, TakeMode::Range { start: 0, end: 2 }, &never).is_err());

        let r1 = take_rows(&t, TakeMode::Random { count: 4, seed: 42 }, &never).unwrap();
        let r2 = take_rows(&t, TakeMode::Random { count: 4, seed: 42 }, &never).unwrap();
        assert_eq!(r1, r2);
        let vals: Vec<i64> = (0..4)
            .map(|r| match r1.columns()[0].value(r) {
                Value::Int(i) => i,
                _ => unreachable!(),
            })
            .collect();
        assert!(vals.windows(2).all(|w| w[0] < w[1]), "not strictly ascending: {vals:?}");
    }

    #[test]
    fn pivot_rules_limits_and_special_column_names() {
        let t = Table::new(
            vec!["r".into(), "c".into(), "v".into()],
            vec![
                Column::Str(vec![Some("r1".into()), Some("r1".into()), Some("r2".into()), Some("r1".into())]),
                Column::Float(vec![Some(1.0), None, Some(f64::NAN), Some(1.0)]),
                Column::Int(vec![Some(10), Some(20), Some(30), Some(5)]),
            ],
        )
        .unwrap();

        let err = pivot(&t, &["r"], "c", "v", None, ",", 1000, DEFAULT_MAX_PIVOT_CELLS, &never).unwrap_err();
        assert!(err.contains("r1") && err.contains("1.0"), "{err}");

        let p = pivot(&t, &["r"], "c", "v", Some(AggKind::Sum), ",", 1000, DEFAULT_MAX_PIVOT_CELLS, &never)
            .unwrap();
        assert_eq!(p.names(), ["r", "1.0", "missing", "NaN"]);
        assert_eq!(p.height(), 2);
        assert_eq!(p.columns()[1].value(0), Value::Int(15));
        assert_eq!(p.columns()[2].value(0), Value::Int(20));
        assert!(p.columns()[3].is_null(0));
        assert!(p.columns()[1].is_null(1));
        assert_eq!(p.columns()[3].value(1), Value::Int(30));

        // Empty cells give 0 for Count / CountDistinct.
        let pc =
            pivot(&t, &["r"], "c", "v", Some(AggKind::Count), ",", 1000, DEFAULT_MAX_PIVOT_CELLS, &never)
                .unwrap();
        assert_eq!(pc.columns()[3].value(0), Value::Int(0));
        assert_eq!(pc.columns()[1].value(1), Value::Int(0));

        let err_cols =
            pivot(&t, &["r"], "c", "v", Some(AggKind::Sum), ",", 2, DEFAULT_MAX_PIVOT_CELLS, &never)
                .unwrap_err();
        assert!(err_cols.contains("Pivot") && err_cols.contains("2"), "{err_cols}");

        let err_cells = pivot(&t, &["r"], "c", "v", Some(AggKind::Sum), ",", 1000, 5, &never).unwrap_err();
        assert!(err_cells.contains("6") && err_cells.contains("5"), "{err_cells}");
    }

    #[test]
    fn unpivot_rules_all_missing_and_limits() {
        let t = Table::new(
            vec!["id".into(), "q1".into(), "q2".into(), "q_empty".into()],
            vec![
                Column::Str(vec![Some("a".into()), Some("b".into())]),
                Column::Int(vec![Some(10), Some(20)]),
                Column::Float(vec![Some(1.5), None]),
                Column::Str(vec![None, None]),
            ],
        )
        .unwrap();
        let u = unpivot(&t, &["id"], &[], "name", "value", 10_000_000, &never).unwrap();
        assert_eq!(u.names(), ["id", "name", "value"]);
        assert_eq!(u.height(), 6);
        assert_eq!(u.columns()[2].dtype(), "Float64");
        assert_eq!(u.columns()[2].value(0), Value::Float(10.0));
        assert_eq!(u.columns()[2].value(1), Value::Float(1.5));
        assert!(u.columns()[2].is_null(2));

        let err_lim = unpivot(&t, &["id"], &[], "name", "value", 5, &never).unwrap_err();
        assert!(err_lim.contains("6") && err_lim.contains("5"), "{err_lim}");

        let err_dup = unpivot(&t, &["id", "id"], &[], "name", "value", 10_000_000, &never).unwrap_err();
        assert!(err_dup.contains("Column that stays"), "{err_dup}");

        let bad = Table::new(
            vec!["id".into(), "a".into(), "b".into()],
            vec![
                Column::Int(vec![Some(1)]),
                Column::Int(vec![Some(1)]),
                Column::Str(vec![Some("hi".into())]),
            ],
        )
        .unwrap();
        let err_ty = unpivot(&bad, &["id"], &[], "name", "value", 10_000_000, &never).unwrap_err();
        assert_eq!(err_ty, "Column \"a\" is Integer and column \"b\" is Text. Use Change Column Type first.");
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
    fn random_pivot_and_unpivot_match_reference() {
        let mut rng = Rng(0x55AA_1234_9876_CAFE);
        for trial in 0..30 {
            let n = 1 + rng.pick(30);
            let rs: Vec<Option<Arc<str>>> = (0..n)
                .map(|_| match rng.pick(4) {
                    0 => None,
                    1 => Some(Arc::from("r1")),
                    2 => Some(Arc::from("r2")),
                    _ => Some(Arc::from("r3")),
                })
                .collect();
            let cs: Vec<Option<Arc<str>>> = (0..n)
                .map(|_| match rng.pick(4) {
                    0 => None,
                    1 => Some(Arc::from("c1")),
                    2 => Some(Arc::from("c2")),
                    _ => Some(Arc::from("c3")),
                })
                .collect();
            let vs: Vec<Option<i64>> = (0..n)
                .map(|_| if rng.pick(5) == 0 { None } else { Some((rng.next_u64() % 50) as i64 - 25) })
                .collect();
            let t = Table::new(
                vec!["r".into(), "c".into(), "v".into()],
                vec![Column::Str(rs.clone()), Column::Str(cs.clone()), Column::Int(vs.clone())],
            )
            .unwrap();

            let p = pivot(&t, &["r"], "c", "v", Some(AggKind::Sum), ",", 100, 10_000, &never).unwrap();
            let mut r_order: Vec<Option<Arc<str>>> = Vec::new();
            let mut c_order: Vec<Option<Arc<str>>> = Vec::new();
            type CellKey = (Option<Arc<str>>, Option<Arc<str>>);
            let mut sums: HashMap<CellKey, i128> = HashMap::new();
            for i in 0..n {
                if !r_order.contains(&rs[i]) {
                    r_order.push(rs[i].clone());
                }
                if !c_order.contains(&cs[i]) {
                    c_order.push(cs[i].clone());
                }
                if let Some(x) = vs[i] {
                    *sums.entry((rs[i].clone(), cs[i].clone())).or_insert(0) += i128::from(x);
                }
            }
            assert_eq!(p.height(), r_order.len(), "trial {trial}");
            assert_eq!(p.width(), 1 + c_order.len(), "trial {trial}");
            for (ri, rk) in r_order.iter().enumerate() {
                for (ci, ck) in c_order.iter().enumerate() {
                    let expected = sums
                        .get(&(rk.clone(), ck.clone()))
                        .map(|&s| Value::Int(s as i64))
                        .unwrap_or(Value::None);
                    assert_eq!(p.columns()[1 + ci].value(ri), expected, "trial {trial} r={ri} c={ci}");
                }
            }

            let t2 = Table::new(
                vec!["id".into(), "x".into(), "y".into()],
                vec![
                    Column::Int((0..n).map(|i| Some(i as i64)).collect()),
                    Column::Int(vs.clone()),
                    Column::Int((0..n).map(|_| Some(7)).collect()),
                ],
            )
            .unwrap();
            let u = unpivot(&t2, &["id"], &["x", "y"], "name", "value", 10_000, &never).unwrap();
            assert_eq!(u.height(), n * 2);
            for i in 0..n {
                assert_eq!(u.columns()[0].value(i * 2), Value::Int(i as i64));
                assert_eq!(u.columns()[1].value(i * 2), Value::str("x"));
                assert_eq!(u.columns()[2].value(i * 2), t2.columns()[1].value(i));
                assert_eq!(u.columns()[0].value(i * 2 + 1), Value::Int(i as i64));
                assert_eq!(u.columns()[1].value(i * 2 + 1), Value::str("y"));
                assert_eq!(u.columns()[2].value(i * 2 + 1), Value::Int(7));
            }
        }
    }

    #[test]
    fn cancellation_stops_unpivot_and_append() {
        let n = 100_000;
        let t = Table::new(
            vec!["id".into(), "a".into(), "b".into()],
            vec![
                Column::Int((0..n).map(Some).collect()),
                Column::Int((0..n).map(Some).collect()),
                Column::Int((0..n).map(Some).collect()),
            ],
        )
        .unwrap();
        let calls = std::cell::Cell::new(0usize);
        let err = unpivot(&t, &["id"], &[], "name", "value", 10_000_000, &|| {
            let c = calls.get() + 1;
            calls.set(c);
            c >= 2
        })
        .unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(calls.get(), 2);

        let calls2 = std::cell::Cell::new(0usize);
        let err2 = append_tables(&[&t, &t], AppendColumns::Error, None, &|| {
            let c = calls2.get() + 1;
            calls2.set(c);
            c >= 2
        })
        .unwrap_err();
        assert!(err2.contains("cancelled"), "{err2}");
        assert_eq!(calls2.get(), 2);
    }
}
