// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Reshaping operations over [`Table`]: append tables, take rows, pivot, and
//! unpivot.
//!
//! Pivot reuses [`crate::group::GroupIndex`] and [`crate::group::aggregate`]
//! directly so all calculation rules stay in one place.

use std::collections::HashSet;
use std::sync::Arc;

use weave_core::table::{Column, Table, normalize_column_names};

use crate::group::{
    AggKind, GroupIndex, aggregate, build_group_index, build_group_index_limited, check_cancel,
    friendly_dtype, validate_agg,
};
use crate::join::exact_i64_to_f64;

/// Default limit on new columns created by [`pivot`].
pub const DEFAULT_MAX_PIVOT_COLS: usize = 1_000;
/// Default limit on result cells (`rows * new_cols`) created by [`pivot`].
pub const DEFAULT_MAX_PIVOT_CELLS: usize = 50_000_000;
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

    /// Unbiased uniform index in `0..bound` (`bound > 0`) via rejection sampling.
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

#[derive(Clone, Copy, Eq, PartialEq)]
enum MergedType {
    Int,
    Float,
    Bool,
    Str,
    Date,
    Datetime,
}

impl MergedType {
    fn of(col: &Column) -> Self {
        match col {
            Column::Int(_) => MergedType::Int,
            Column::Float(_) => MergedType::Float,
            Column::Bool(_) => MergedType::Bool,
            Column::Str(_) => MergedType::Str,
            Column::Date(_) => MergedType::Date,
            Column::Datetime(_) => MergedType::Datetime,
        }
    }

    fn label(self) -> &'static str {
        match self {
            MergedType::Int => "Integer",
            MergedType::Float => "Float",
            MergedType::Bool => "True/False",
            MergedType::Str => "Text",
            MergedType::Date => "Date",
            MergedType::Datetime => "Date and time",
        }
    }

    fn merge(self, other: Self, col_name: &str, table_num: usize, context: &str) -> Result<Self, String> {
        if self == other {
            return Ok(self);
        }
        match (self, other) {
            (MergedType::Int, MergedType::Float) | (MergedType::Float, MergedType::Int) => {
                Ok(MergedType::Float)
            }
            _ => Err(format!(
                "Column {col_name:?} has type {} in table {table_num}, which does not match {} ({context}).",
                other.label(),
                self.label()
            )),
        }
    }
}

fn push_column_into(
    target: &mut Column,
    src: &Column,
    col_name: &str,
    table_num: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    match (target, src) {
        (Column::Int(dst), Column::Int(s)) | (Column::Datetime(dst), Column::Datetime(s)) => {
            for (i, x) in s.iter().enumerate() {
                check_cancel(i, cancelled)?;
                dst.push(*x);
            }
        }
        (Column::Float(dst), Column::Float(s)) => {
            for (i, x) in s.iter().enumerate() {
                check_cancel(i, cancelled)?;
                dst.push(*x);
            }
        }
        (Column::Float(dst), Column::Int(s)) => {
            for (i, x) in s.iter().enumerate() {
                check_cancel(i, cancelled)?;
                match x {
                    None => dst.push(None),
                    Some(v) => {
                        let f = exact_i64_to_f64(*v).ok_or_else(|| {
                            format!(
                                "Column {col_name:?} in table {table_num} has integer {v}, which cannot be represented exactly as Float."
                            )
                        })?;
                        dst.push(Some(f));
                    }
                }
            }
        }
        (Column::Bool(dst), Column::Bool(s)) => {
            for (i, x) in s.iter().enumerate() {
                check_cancel(i, cancelled)?;
                dst.push(*x);
            }
        }
        (Column::Str(dst), Column::Str(s)) => {
            for (i, x) in s.iter().enumerate() {
                check_cancel(i, cancelled)?;
                dst.push(x.clone());
            }
        }
        (Column::Date(dst), Column::Date(s)) => {
            for (i, x) in s.iter().enumerate() {
                check_cancel(i, cancelled)?;
                dst.push(*x);
            }
        }
        (t, s) => {
            return Err(format!(
                "Column {col_name:?} in table {table_num} has type {}, expected {}.",
                friendly_dtype(s),
                friendly_dtype(t)
            ));
        }
    }
    Ok(())
}

fn push_nulls(target: &mut Column, count: usize, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    macro_rules! go {
        ($v:expr) => {{
            for i in 0..count {
                check_cancel(i, cancelled)?;
                $v.push(None);
            }
        }};
    }
    match target {
        Column::Int(v) | Column::Datetime(v) => go!(v),
        Column::Float(v) => go!(v),
        Column::Bool(v) => go!(v),
        Column::Str(v) => go!(v),
        Column::Date(v) => go!(v),
    }
    Ok(())
}

fn empty_column_of(ty: MergedType, cap: usize) -> Column {
    match ty {
        MergedType::Int => Column::Int(Vec::with_capacity(cap)),
        MergedType::Float => Column::Float(Vec::with_capacity(cap)),
        MergedType::Bool => Column::Bool(Vec::with_capacity(cap)),
        MergedType::Str => Column::Str(Vec::with_capacity(cap)),
        MergedType::Date => Column::Date(Vec::with_capacity(cap)),
        MergedType::Datetime => Column::Datetime(Vec::with_capacity(cap)),
    }
}

/// Append *tables* one below another, matching columns by name.
pub fn append_tables(
    tables: &[&Table],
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

    let first = tables[0];
    let out_names: Vec<String> = match on_missing {
        AppendColumns::CommonOnly => first
            .names()
            .iter()
            .filter(|n| tables[1..].iter().all(|t| t.column_index(n).is_ok()))
            .cloned()
            .collect(),
        AppendColumns::Error => {
            let first_set: HashSet<&str> = first.names().iter().map(String::as_str).collect();
            for (ti, tbl) in tables.iter().enumerate().skip(1) {
                if tbl.width() != first.width() || tbl.names().iter().any(|n| !first_set.contains(n.as_str()))
                {
                    return Err(format!("Table {} does not have the same columns as table 1.", ti + 1));
                }
            }
            first.names().to_vec()
        }
        AppendColumns::FillMissing => {
            let mut names = first.names().to_vec();
            let mut seen: HashSet<String> = names.iter().cloned().collect();
            for tbl in &tables[1..] {
                for n in tbl.names() {
                    if seen.insert(n.clone()) {
                        names.push(n.clone());
                    }
                }
            }
            names
        }
    };

    // Determine merged type for each output column and verify Int->Float exactness before allocating output.
    let mut merged_types = Vec::with_capacity(out_names.len());
    for name in &out_names {
        let mut cur: Option<MergedType> = None;
        for (ti, tbl) in tables.iter().enumerate() {
            if let Ok(ci) = tbl.column_index(name) {
                let ty = MergedType::of(&tbl.columns()[ci]);
                cur = Some(match cur {
                    None => ty,
                    Some(prev) => prev.merge(ty, name, ti + 1, "previous table")?,
                });
            }
        }
        merged_types.push(cur.unwrap_or(MergedType::Str));
    }

    let total_rows: usize = tables
        .iter()
        .try_fold(0_usize, |acc, t| acc.checked_add(t.height()))
        .ok_or_else(|| "Total row count overflows usize.".to_string())?;

    let mut out_cols: Vec<Column> = merged_types.iter().map(|&ty| empty_column_of(ty, total_rows)).collect();

    for (ti, tbl) in tables.iter().enumerate() {
        for (ci, col_name) in out_names.iter().enumerate() {
            match tbl.column_index(col_name) {
                Ok(src_ci) => {
                    push_column_into(&mut out_cols[ci], &tbl.columns()[src_ci], col_name, ti + 1, cancelled)?;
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
                for (ti, tbl) in tables.iter().enumerate() {
                    let num = (ti + 1) as i64;
                    for r in 0..tbl.height() {
                        check_cancel(r, cancelled)?;
                        v.push(Some(num));
                    }
                }
                raw_names.push(name.clone());
                final_cols.push(Arc::new(Column::Int(v)));
            }
            SourceColumn::Name { column, names } => {
                let mut v = Vec::with_capacity(total_rows);
                for (ti, tbl) in tables.iter().enumerate() {
                    let label: Arc<str> = Arc::from(names[ti].as_str());
                    for r in 0..tbl.height() {
                        check_cancel(r, cancelled)?;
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
        TakeMode::Last(n) => {
            let start = h.saturating_sub(n);
            (start..h).collect()
        }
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

    let mut out_cols = Vec::with_capacity(table.width());
    for col in table.columns() {
        let mut next = empty_column_of(MergedType::of(col), indices.len());
        macro_rules! gather_checked {
            ($dst:expr, $src:expr) => {{
                for (i, &r) in indices.iter().enumerate() {
                    check_cancel(i, cancelled)?;
                    $dst.push($src[r].clone());
                }
            }};
        }
        match (&mut next, col.as_ref()) {
            (Column::Int(d), Column::Int(s)) | (Column::Datetime(d), Column::Datetime(s)) => {
                gather_checked!(d, s)
            }
            (Column::Float(d), Column::Float(s)) => gather_checked!(d, s),
            (Column::Bool(d), Column::Bool(s)) => gather_checked!(d, s),
            (Column::Str(d), Column::Str(s)) => gather_checked!(d, s),
            (Column::Date(d), Column::Date(s)) => gather_checked!(d, s),
            _ => unreachable!("matching column types"),
        }
        out_cols.push(Arc::new(next));
    }

    Table::from_columns(table.names().to_vec(), out_cols)
}

fn pivot_col_label(col: &Column, row: Option<usize>) -> String {
    let Some(r) = row else {
        return "missing".into();
    };
    if let Column::Float(v) = col
        && let Some(f) = v[r]
        && f.is_nan()
    {
        return "NaN".into();
    }
    col.text(r).unwrap_or_else(|| "missing".into())
}

fn slice_column(col: &Column, start: usize, end: usize) -> Column {
    match col {
        Column::Int(v) => Column::Int(v[start..end].to_vec()),
        Column::Float(v) => Column::Float(v[start..end].to_vec()),
        Column::Bool(v) => Column::Bool(v[start..end].to_vec()),
        Column::Str(v) => Column::Str(v[start..end].to_vec()),
        Column::Date(v) => Column::Date(v[start..end].to_vec()),
        Column::Datetime(v) => Column::Datetime(v[start..end].to_vec()),
    }
}

/// Pivot *table* by row columns *index*, turning unique values of *columns*
/// into new columns populated from *values* using *agg* (or erroring on
/// duplicates when *agg* is `None`).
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
            return Err(format!("Pivot row column {name:?} is listed more than once."));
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
    let col_groups =
        build_group_index_limited(table.height(), &[col_col], Some((columns, max_new_cols)), cancelled)?;
    let row_groups = build_group_index(table.height(), &row_key_cols, cancelled)?;

    let n_rows = row_groups.n_groups;
    let n_cols = col_groups.n_groups;
    let n_cells = (n_rows as u128) * (n_cols as u128);
    if n_cells > max_cells as u128 {
        return Err(format!(
            "Pivot would create {n_cells} cells ({n_rows} rows x {n_cols} new columns), which exceeds the limit of {max_cells} cells."
        ));
    }

    // Column-major group id: `col_gid * n_rows + row_gid` so each output column is one contiguous slice.
    let mut cell_row_group = Vec::with_capacity(table.height());
    for r in 0..table.height() {
        check_cancel(r, cancelled)?;
        cell_row_group.push(col_groups.group_of(r) * n_rows + row_groups.group_of(r));
    }
    let cell_index = GroupIndex::from_row_groups(n_cells as usize, cell_row_group)?;

    if agg.is_none() {
        for r in 0..table.height() {
            check_cancel(r, cancelled)?;
            let cg = col_groups.group_of(r);
            let rg = row_groups.group_of(r);
            let cid = cg * n_rows + rg;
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

    let flat = aggregate(effective_agg, Some(values), Some(val_col), &cell_index, separator, cancelled)?;

    let mut raw_names = Vec::with_capacity(idx_cols.len() + n_cols);
    let mut out_cols = Vec::with_capacity(idx_cols.len() + n_cols);

    for &i in &idx_cols {
        raw_names.push(table.names()[i].clone());
        let idxs: Vec<usize> = row_groups.first_row.iter().filter_map(|&x| x).collect();
        out_cols.push(Arc::new(table.columns()[i].take(&idxs)?));
    }

    for (c, &first_r) in col_groups.first_row.iter().enumerate() {
        raw_names.push(pivot_col_label(col_col, first_r));
        let start = c * n_rows;
        let end = start + n_rows;
        out_cols.push(Arc::new(slice_column(&flat, start, end)));
    }

    let (names, _, _) = normalize_column_names(raw_names);
    Table::from_columns(names, out_cols)
}

/// Unpivot (melt) *table*: keep *id_cols* and turn *value_cols* (all other
/// columns when empty) into rows of `(name_col, value_col)`.
pub fn unpivot(
    table: &Table,
    id_cols: &[&str],
    value_cols: &[&str],
    name_col: &str,
    value_col: &str,
    max_rows: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<Table, String> {
    let mut seen_id = HashSet::with_capacity(id_cols.len());
    let mut id_indices = Vec::with_capacity(id_cols.len());
    for &name in id_cols {
        if !seen_id.insert(name) {
            return Err(format!("Unpivot id column {name:?} is listed more than once."));
        }
        id_indices.push(table.column_index(name)?);
    }

    let val_indices: Vec<usize> = if value_cols.is_empty() {
        (0..table.width()).filter(|i| !id_indices.contains(i)).collect()
    } else {
        let mut seen_v = HashSet::with_capacity(value_cols.len());
        let mut out = Vec::with_capacity(value_cols.len());
        for &name in value_cols {
            if !seen_v.insert(name) {
                return Err(format!("Unpivot value column {name:?} is listed more than once."));
            }
            out.push(table.column_index(name)?);
        }
        out
    };

    if val_indices.is_empty() {
        return Err("Unpivot needs at least one value column.".into());
    }

    // Check types across value columns (Int + Float allowed if all ints are exact).
    let mut merged = MergedType::of(&table.columns()[val_indices[0]]);
    for &vi in &val_indices[1..] {
        let ty = MergedType::of(&table.columns()[vi]);
        if ty != merged
            && !matches!(
                (merged, ty),
                (MergedType::Int, MergedType::Float) | (MergedType::Float, MergedType::Int)
            )
        {
            return Err(format!(
                "Cannot unpivot columns with different types: {:?} ({}) and {:?} ({}). \
                 Use Change Column Type first.",
                table.names()[val_indices[0]],
                merged.label(),
                table.names()[vi],
                ty.label()
            ));
        }
        merged =
            if merged == MergedType::Float || ty == MergedType::Float { MergedType::Float } else { merged };
    }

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
    if merged == MergedType::Float {
        for &vi in &val_indices {
            if let Column::Int(ints) = table.columns()[vi].as_ref() {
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
        }
    }

    let mut raw_names = Vec::with_capacity(id_indices.len() + 2);
    let mut out_cols: Vec<Arc<Column>> = Vec::with_capacity(id_indices.len() + 2);

    // Repeat each id column k times per row (for each old row, its unpivoted columns in order).
    for &ii in &id_indices {
        raw_names.push(table.names()[ii].clone());
        let src = table.columns()[ii].as_ref();
        let mut dst = empty_column_of(MergedType::of(src), cap);
        let mut written = 0_usize;
        macro_rules! repeat_rows {
            ($d:expr, $s:expr) => {{
                for item in $s {
                    for _ in 0..k {
                        check_cancel(written, cancelled)?;
                        written += 1;
                        $d.push(item.clone());
                    }
                }
            }};
        }
        match (&mut dst, src) {
            (Column::Int(d), Column::Int(s)) | (Column::Datetime(d), Column::Datetime(s)) => {
                repeat_rows!(d, s)
            }
            (Column::Float(d), Column::Float(s)) => repeat_rows!(d, s),
            (Column::Bool(d), Column::Bool(s)) => repeat_rows!(d, s),
            (Column::Str(d), Column::Str(s)) => repeat_rows!(d, s),
            (Column::Date(d), Column::Date(s)) => repeat_rows!(d, s),
            _ => unreachable!("matching types"),
        }
        out_cols.push(Arc::new(dst));
    }

    // Build `name` column.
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

    // Build `value` column.
    let val_refs: Vec<&Column> = val_indices.iter().map(|&i| table.columns()[i].as_ref()).collect();
    let mut vals_col = empty_column_of(merged, cap);
    let mut written = 0_usize;
    for r in 0..h {
        for col in &val_refs {
            check_cancel(written, cancelled)?;
            written += 1;
            match (&mut vals_col, *col) {
                (Column::Int(d), Column::Int(s)) | (Column::Datetime(d), Column::Datetime(s)) => d.push(s[r]),
                (Column::Float(d), Column::Float(s)) => d.push(s[r]),
                (Column::Float(d), Column::Int(s)) => d.push(s[r].map(|i| i as f64)),
                (Column::Bool(d), Column::Bool(s)) => d.push(s[r]),
                (Column::Str(d), Column::Str(s)) => d.push(s[r].clone()),
                (Column::Date(d), Column::Date(s)) => d.push(s[r]),
                _ => unreachable!("types validated"),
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
    use std::collections::HashMap;
    use weave_core::value::Value;

    fn never() -> bool {
        false
    }

    #[test]
    fn append_tables_rules_and_errors() {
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

        assert!(append_tables(&[&t1, &t2], AppendColumns::Error, None, &never).is_err());

        // Type mismatch names column, both types, and table number.
        let t_bad = Table::new(vec!["a".into()], vec![Column::Str(vec![Some("no".into())])]).unwrap();
        let err = append_tables(&[&t1, &t_bad], AppendColumns::FillMissing, None, &never).unwrap_err();
        assert!(
            err.contains("a") && err.contains("Integer") && err.contains("Text") && err.contains("table 2"),
            "{err}"
        );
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
        // Preserves ascending original order and has no duplicates.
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

        // Duplicate cell without agg errors and names row and column.
        let err = pivot(&t, &["r"], "c", "v", None, ",", 1000, 50_000_000, &never).unwrap_err();
        assert!(err.contains("r1") && err.contains("1.0"), "{err}");

        // With Sum aggregation, missing col -> "missing", NaN col -> "NaN", empty cells -> missing.
        let p = pivot(&t, &["r"], "c", "v", Some(AggKind::Sum), ",", 1000, 50_000_000, &never).unwrap();
        assert_eq!(p.names(), ["r", "1.0", "missing", "NaN"]);
        assert_eq!(p.height(), 2);
        assert_eq!(p.columns()[1].value(0), Value::Int(15));
        assert_eq!(p.columns()[2].value(0), Value::Int(20));
        assert!(p.columns()[3].is_null(0));
        assert!(p.columns()[1].is_null(1));
        assert_eq!(p.columns()[3].value(1), Value::Int(30));

        // Column limit enforced.
        let err_cols =
            pivot(&t, &["r"], "c", "v", Some(AggKind::Sum), ",", 2, 50_000_000, &never).unwrap_err();
        assert!(err_cols.contains("2"), "{err_cols}");

        // Cell limit enforced.
        let err_cells = pivot(&t, &["r"], "c", "v", Some(AggKind::Sum), ",", 1000, 5, &never).unwrap_err();
        assert!(err_cells.contains("6") && err_cells.contains("5"), "{err_cells}");
    }

    #[test]
    fn unpivot_rules_and_limits() {
        let t = Table::new(
            vec!["id".into(), "q1".into(), "q2".into()],
            vec![
                Column::Str(vec![Some("a".into()), Some("b".into())]),
                Column::Int(vec![Some(10), Some(20)]),
                Column::Float(vec![Some(1.5), None]),
            ],
        )
        .unwrap();
        let u = unpivot(&t, &["id"], &[], "name", "value", 10_000_000, &never).unwrap();
        assert_eq!(u.names(), ["id", "name", "value"]);
        assert_eq!(u.height(), 4);
        assert_eq!(u.columns()[0].value(0), Value::str("a"));
        assert_eq!(u.columns()[1].value(0), Value::str("q1"));
        assert_eq!(u.columns()[2].value(0), Value::Float(10.0));
        assert_eq!(u.columns()[1].value(1), Value::str("q2"));
        assert_eq!(u.columns()[2].value(1), Value::Float(1.5));
        assert!(u.columns()[2].is_null(3));

        // Limit enforced.
        let err_lim = unpivot(&t, &["id"], &[], "name", "value", 3, &never).unwrap_err();
        assert!(err_lim.contains("4") && err_lim.contains("3"), "{err_lim}");

        // Incompatible types propose Change Column Type.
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
        assert!(err_ty.contains("Change Column Type"), "{err_ty}");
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

            // Random unpivot round-trip order check.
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
