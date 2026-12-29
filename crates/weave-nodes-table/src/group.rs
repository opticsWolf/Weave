// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Grouping and aggregation calculations over [`Table`].
//!
//! Calculations (`AggKind`, `validate_agg`, `GroupIndex`, `aggregate`) are kept
//! separate from grouping so Pivot can assign its own group numbers and reuse
//! them directly. Rules follow `docs/TABLES_PLAN.md` section 2:
//! - Missing keys form their own group; all NaN keys form one group;
//!   `-0.0` equals `+0.0`.
//! - Groups appear in the order in which they first occur.
//! - Without grouping columns, the whole table is one group (even when empty).
//! - Calculations leave missing cells out, except `First` and `Last`.
//! - A group with only missing cells (or no rows) gives `0` for `Count` and
//!   `CountDistinct`, and missing for everything else.
//! - `Std` is the sample standard deviation (`N - 1`), missing for `< 2` values.
//! - Integer sums accumulate in `i128`; overflow is an error only when the
//!   final sum does not fit in `i64`.
//! - `NaN` counts as a number in sums, averages, and standard deviations
//!   (making them `NaN`); `Min`, `Max`, and `Median` follow the sort order.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::Arc;

use weave_core::table::{Column, Table, canonical_float_bits, cmp_floats, normalize_column_names};

pub(crate) const CANCEL_MASK: usize = 65_536 - 1;
pub(crate) const CANCELLED_MSG: &str = "Operation was cancelled.";

/// Fast non-cryptographic hasher for in-memory table keys.
///
/// `finish` applies an avalanche mixer so high bits reach the low bits; whole
/// numbers stored as `f64` and integers that are multiples of large powers of
/// two spread evenly across power-of-two hash tables.
#[derive(Clone, Copy, Default)]
pub(crate) struct FastBuildHasher;

impl BuildHasher for FastBuildHasher {
    type Hasher = FastHasher;

    #[inline]
    fn build_hasher(&self) -> Self::Hasher {
        FastHasher(0)
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct FastHasher(u64);

const FX_SEED: u64 = 0x517c_c1b7_2722_0a95;

impl FastHasher {
    #[inline]
    fn add_word(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(FX_SEED);
    }
}

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        // SplitMix64 finalizer: mixes high bits into low bits cheaply.
        let mut h = self.0;
        h ^= h >> 30;
        h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        h ^= h >> 27;
        h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
        h ^ (h >> 31)
    }

    #[inline]
    fn write(&mut self, mut bytes: &[u8]) {
        while bytes.len() >= 8 {
            let w = u64::from_ne_bytes(bytes[..8].try_into().expect("8 bytes"));
            self.add_word(w);
            bytes = &bytes[8..];
        }
        if bytes.len() >= 4 {
            let w = u32::from_ne_bytes(bytes[..4].try_into().expect("4 bytes"));
            self.add_word(u64::from(w));
            bytes = &bytes[4..];
        }
        if bytes.len() >= 2 {
            let w = u16::from_ne_bytes(bytes[..2].try_into().expect("2 bytes"));
            self.add_word(u64::from(w));
            bytes = &bytes[2..];
        }
        if let Some(&b) = bytes.first() {
            self.add_word(u64::from(b));
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add_word(u64::from(i));
    }

    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.add_word(u64::from(i));
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add_word(u64::from(i));
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add_word(i);
    }

    #[inline]
    fn write_i32(&mut self, i: i32) {
        self.add_word(i as u32 as u64);
    }

    #[inline]
    fn write_i64(&mut self, i: i64) {
        self.add_word(i as u64);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add_word(i as u64);
    }
}

/// Apply an expression `$body` binding `$vec` (the inner `Vec<Option<T>>`) and
/// `$wrap` (the `Column` constructor) for whichever variant `$col` holds.
macro_rules! with_col {
    ($col:expr, |$vec:ident, $wrap:ident| $body:expr) => {
        match $col {
            Column::Int($vec) => {
                #[allow(unused_imports)]
                use Column::Int as $wrap;
                $body
            }
            Column::Float($vec) => {
                #[allow(unused_imports)]
                use Column::Float as $wrap;
                $body
            }
            Column::Bool($vec) => {
                #[allow(unused_imports)]
                use Column::Bool as $wrap;
                $body
            }
            Column::Str($vec) => {
                #[allow(unused_imports)]
                use Column::Str as $wrap;
                $body
            }
            Column::Date($vec) => {
                #[allow(unused_imports)]
                use Column::Date as $wrap;
                $body
            }
            Column::Datetime($vec) => {
                #[allow(unused_imports)]
                use Column::Datetime as $wrap;
                $body
            }
            Column::Duration($vec) => {
                #[allow(unused_imports)]
                use Column::Duration as $wrap;
                $body
            }
        }
    };
}
pub(crate) use with_col;

/// Whether every cell in *col* is missing (always `true` for a 0-row column).
pub(crate) fn is_all_missing(col: &Column) -> bool {
    with_col!(col, |v, _wrap| v.iter().all(Option::is_none))
}

fn gather_vec<T: Clone>(
    v: &[Option<T>],
    indices: &[usize],
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<Option<T>>, String> {
    let mut out = Vec::with_capacity(indices.len());
    for (i, &idx) in indices.iter().enumerate() {
        check_cancel(i, cancelled)?;
        out.push(if idx == usize::MAX { None } else { v[idx].clone() });
    }
    Ok(out)
}

/// Single shared gather helper: `usize::MAX` produces a missing cell.
pub(crate) fn gather_rows(
    col: &Column,
    indices: &[usize],
    cancelled: &dyn Fn() -> bool,
) -> Result<Column, String> {
    with_col!(col, |v, wrap| Ok(wrap(gather_vec(v, indices, cancelled)?)))
}

/// Gather using `Option<usize>` row indices (`None` produces a missing cell).
pub(crate) fn gather_opt_rows(
    col: &Column,
    indices: &[Option<usize>],
    cancelled: &dyn Fn() -> bool,
) -> Result<Column, String> {
    let raw: Vec<usize> = indices.iter().map(|i| i.unwrap_or(usize::MAX)).collect();
    gather_rows(col, &raw, cancelled)
}

/// Aggregation calculations supported by Group (and later Pivot).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum AggKind {
    /// Count of non-missing cells, or total rows when no column is given.
    Count,
    /// Count of distinct non-missing values (`NaN` counts as one, `-0.0 == +0.0`).
    CountDistinct,
    /// Sum (`Integer` for Integer/True-False, `Float` for Float).
    Sum,
    /// Arithmetic mean (`Float`).
    Mean,
    /// Median following sort order (`Float`).
    Median,
    /// Smallest non-missing value (keeps column type).
    Min,
    /// Largest non-missing value (keeps column type).
    Max,
    /// First row's cell in the group, even if missing (keeps column type).
    First,
    /// Last row's cell in the group, even if missing (keeps column type).
    Last,
    /// Sample standard deviation with `N - 1` (`Float`).
    Std,
    /// Non-missing cells formatted as table text and joined by a separator (`Text`).
    JoinText,
}

impl AggKind {
    /// Short name used when generating default result column names.
    pub fn label(self) -> &'static str {
        match self {
            AggKind::Count => "count",
            AggKind::CountDistinct => "different values",
            AggKind::Sum => "sum",
            AggKind::Mean => "average",
            AggKind::Median => "median",
            AggKind::Min => "smallest",
            AggKind::Max => "largest",
            AggKind::First => "first",
            AggKind::Last => "last",
            AggKind::Std => "standard deviation",
            AggKind::JoinText => "joined text",
        }
    }
}

/// Specification of one aggregated result column.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Agg {
    /// Source column name, or `None` for row count (`AggKind::Count` only).
    pub column: Option<String>,
    pub kind: AggKind,
    /// Optional output column name. When `None` or blank, defaults to
    /// `"<calculation> of <column>"` (or `"count of rows"`).
    pub name: Option<String>,
    /// Separator used by [`AggKind::JoinText`].
    pub separator: String,
}

impl Agg {
    pub fn new(column: impl Into<String>, kind: AggKind) -> Self {
        Self { column: Some(column.into()), kind, name: None, separator: ", ".into() }
    }

    pub fn count_rows() -> Self {
        Self { column: None, kind: AggKind::Count, name: None, separator: String::new() }
    }

    pub fn join_text(column: impl Into<String>, separator: impl Into<String>) -> Self {
        Self { column: Some(column.into()), kind: AggKind::JoinText, name: None, separator: separator.into() }
    }

    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn default_name(&self) -> String {
        match &self.column {
            Some(c) => format!("{} of {c}", self.kind.label()),
            None => "count of rows".into(),
        }
    }

    fn output_name(&self) -> String {
        match self.name.as_deref() {
            Some(n) if !n.trim().is_empty() => n.to_string(),
            _ => self.default_name(),
        }
    }
}

/// Check that *kind* is valid for *col* (or for no column in the case of row
/// count). Returns an error naming the column and type when invalid.
pub fn validate_agg(kind: AggKind, col_name: Option<&str>, col: Option<&Column>) -> Result<(), String> {
    let Some(col) = col else {
        if kind == AggKind::Count {
            return Ok(());
        }
        return Err(format!("Calculation \"{}\" needs a column.", kind.label()));
    };
    let name = col_name.unwrap_or("<unnamed>");
    if matches!(kind, AggKind::Sum | AggKind::Mean | AggKind::Median)
        && !matches!(col, Column::Int(_) | Column::Float(_) | Column::Bool(_) | Column::Duration(_))
    {
        return Err(format!(
            "Cannot calculate {} of column {name:?} because its type is {}.",
            kind.label(),
            col.type_label()
        ));
    }
    if kind == AggKind::Std && !matches!(col, Column::Int(_) | Column::Float(_) | Column::Bool(_)) {
        return Err(format!(
            "Cannot calculate {} of column {name:?} because its type is {}.",
            kind.label(),
            col.type_label()
        ));
    }
    Ok(())
}

/// Row-to-group assignment used by [`aggregate`], [`group_by`], and Pivot.
///
/// Groups are numbered `0..n_groups`. When `single_group` is `true`, every row
/// belongs to group `0` and `row_group` may be empty. Empty groups (for example
/// missing cells in a pivot table) have `None` in `first_row` and `last_row`
/// and `0` in `counts`.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupIndex {
    pub n_groups: usize,
    pub row_group: Vec<usize>,
    pub single_group: bool,
    pub first_row: Vec<Option<usize>>,
    pub last_row: Vec<Option<usize>>,
    pub counts: Vec<usize>,
}

impl GroupIndex {
    /// Build a [`GroupIndex`] from per-row group ids in `0..n_groups`.
    pub fn from_row_groups(n_groups: usize, row_group: Vec<usize>) -> Result<Self, String> {
        let mut first_row = vec![None; n_groups];
        let mut last_row = vec![None; n_groups];
        let mut counts = vec![0_usize; n_groups];
        for (r, &gid) in row_group.iter().enumerate() {
            if gid >= n_groups {
                return Err(format!("Group id {gid} is out of range for {n_groups} groups."));
            }
            if first_row[gid].is_none() {
                first_row[gid] = Some(r);
            }
            last_row[gid] = Some(r);
            counts[gid] += 1;
        }
        Ok(Self { n_groups, row_group, single_group: false, first_row, last_row, counts })
    }

    #[inline]
    pub fn group_of(&self, row: usize) -> usize {
        if self.single_group { 0 } else { self.row_group[row] }
    }
}

/// A borrowed multi-column key referencing row *row* of *cols*.
pub(crate) struct RowKey<'a> {
    pub(crate) cols: &'a [&'a Column],
    pub(crate) row: usize,
}

impl PartialEq for RowKey<'_> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        let a = self.row;
        let b = other.row;
        for col in self.cols {
            let same = match col {
                Column::Int(v) | Column::Datetime(v) | Column::Duration(v) => v[a] == v[b],
                Column::Float(v) => v[a].map(canonical_float_bits) == v[b].map(canonical_float_bits),
                Column::Bool(v) => v[a] == v[b],
                Column::Str(v) => v[a].as_deref() == v[b].as_deref(),
                Column::Date(v) => v[a] == v[b],
            };
            if !same {
                return false;
            }
        }
        true
    }
}

impl Eq for RowKey<'_> {}

impl Hash for RowKey<'_> {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        let r = self.row;
        for col in self.cols {
            match col {
                Column::Int(v) | Column::Datetime(v) | Column::Duration(v) => v[r].hash(state),
                Column::Float(v) => v[r].map(canonical_float_bits).hash(state),
                Column::Bool(v) => v[r].hash(state),
                Column::Str(v) => v[r].as_deref().hash(state),
                Column::Date(v) => v[r].hash(state),
            }
        }
    }
}

#[inline]
pub(crate) fn check_cancel(idx: usize, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    if idx & CANCEL_MASK == 0 && cancelled() {
        return Err(CANCELLED_MSG.into());
    }
    Ok(())
}

pub(crate) fn build_group_index(
    n_rows: usize,
    key_cols: &[&Column],
    cancelled: &dyn Fn() -> bool,
) -> Result<GroupIndex, String> {
    Ok(build_group_index_limited(n_rows, key_cols, usize::MAX, cancelled)?
        .expect("unlimited group build never hits limit"))
}

/// Like [`build_group_index`], returning `Ok(None)` without writing a
/// caller-specific error when distinct groups exceed `max_groups`.
pub(crate) fn build_group_index_limited(
    n_rows: usize,
    key_cols: &[&Column],
    max_groups: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<GroupIndex>, String> {
    if key_cols.is_empty() {
        // Without grouping columns, the whole table is one group even when empty.
        let (first_row, last_row) =
            if n_rows > 0 { (vec![Some(0)], vec![Some(n_rows - 1)]) } else { (vec![None], vec![None]) };
        return Ok(Some(GroupIndex {
            n_groups: 1,
            row_group: Vec::new(),
            single_group: true,
            first_row,
            last_row,
            counts: vec![n_rows],
        }));
    }

    if n_rows == 0 {
        return Ok(Some(GroupIndex {
            n_groups: 0,
            row_group: Vec::new(),
            single_group: false,
            first_row: Vec::new(),
            last_row: Vec::new(),
            counts: Vec::new(),
        }));
    }

    let mut row_group = Vec::with_capacity(n_rows);
    let mut first_row = Vec::new();
    let mut last_row = Vec::new();
    let mut counts = Vec::new();

    macro_rules! assign_single {
        ($slice:expr, $key_fn:expr) => {{
            let mut map = HashMap::with_hasher(FastBuildHasher);
            for (r, item) in $slice.iter().enumerate() {
                check_cancel(r, cancelled)?;
                let key = $key_fn(item);
                let gid = match map.get_mut(&key) {
                    Some(&mut id) => {
                        last_row[id] = Some(r);
                        counts[id] += 1;
                        id
                    }
                    None => {
                        let id = first_row.len();
                        if id + 1 > max_groups {
                            return Ok(None);
                        }
                        map.insert(key, id);
                        first_row.push(Some(r));
                        last_row.push(Some(r));
                        counts.push(1);
                        id
                    }
                };
                row_group.push(gid);
            }
        }};
    }

    if key_cols.len() == 1 {
        match key_cols[0] {
            Column::Int(v) | Column::Datetime(v) | Column::Duration(v) => {
                assign_single!(v, |x: &Option<i64>| *x)
            }
            Column::Float(v) => assign_single!(v, |x: &Option<f64>| x.map(canonical_float_bits)),
            Column::Date(v) => assign_single!(v, |x: &Option<i32>| *x),
            Column::Str(v) => {
                let mut map: HashMap<Option<&str>, usize, FastBuildHasher> =
                    HashMap::with_hasher(FastBuildHasher);
                for (r, item) in v.iter().enumerate() {
                    check_cancel(r, cancelled)?;
                    let key = item.as_deref();
                    let gid = match map.get_mut(&key) {
                        Some(&mut id) => {
                            last_row[id] = Some(r);
                            counts[id] += 1;
                            id
                        }
                        None => {
                            let id = first_row.len();
                            if id + 1 > max_groups {
                                return Ok(None);
                            }
                            map.insert(key, id);
                            first_row.push(Some(r));
                            last_row.push(Some(r));
                            counts.push(1);
                            id
                        }
                    };
                    row_group.push(gid);
                }
            }
            Column::Bool(v) => {
                // Only three possible keys: None (0), Some(false) (1), Some(true) (2).
                let mut slots = [usize::MAX; 3];
                for (r, item) in v.iter().enumerate() {
                    check_cancel(r, cancelled)?;
                    let slot = match item {
                        None => 0,
                        Some(false) => 1,
                        Some(true) => 2,
                    };
                    let gid = if slots[slot] != usize::MAX {
                        let id = slots[slot];
                        last_row[id] = Some(r);
                        counts[id] += 1;
                        id
                    } else {
                        let id = first_row.len();
                        if id + 1 > max_groups {
                            return Ok(None);
                        }
                        slots[slot] = id;
                        first_row.push(Some(r));
                        last_row.push(Some(r));
                        counts.push(1);
                        id
                    };
                    row_group.push(gid);
                }
            }
        }
    } else {
        let mut map: HashMap<RowKey<'_>, usize, FastBuildHasher> = HashMap::with_hasher(FastBuildHasher);
        for r in 0..n_rows {
            check_cancel(r, cancelled)?;
            let key = RowKey { cols: key_cols, row: r };
            let gid = match map.get_mut(&key) {
                Some(&mut id) => {
                    last_row[id] = Some(r);
                    counts[id] += 1;
                    id
                }
                None => {
                    let id = first_row.len();
                    if id + 1 > max_groups {
                        return Ok(None);
                    }
                    map.insert(key, id);
                    first_row.push(Some(r));
                    last_row.push(Some(r));
                    counts.push(1);
                    id
                }
            };
            row_group.push(gid);
        }
    }

    Ok(Some(GroupIndex {
        n_groups: first_row.len(),
        row_group,
        single_group: false,
        first_row,
        last_row,
        counts,
    }))
}

// --- shared numeric helpers -------------------------------------------------

#[derive(Clone, Copy, Default)]
struct Welford {
    n: usize,
    mean: f64,
    m2: f64,
    non_finite: bool,
}

impl Welford {
    #[inline]
    fn push(&mut self, x: f64) {
        self.n += 1;
        if !x.is_finite() {
            self.non_finite = true;
            return;
        }
        let delta = x - self.mean;
        self.mean += delta / (self.n as f64);
        let delta2 = x - self.mean;
        self.m2 += delta * delta2;
    }

    #[inline]
    fn finish(self) -> Option<f64> {
        if self.n < 2 {
            None
        } else if self.non_finite {
            Some(f64::NAN)
        } else {
            Some((self.m2 / ((self.n - 1) as f64)).sqrt())
        }
    }
}

#[derive(Clone, Copy, Default)]
struct IntWelford {
    offset: Option<i64>,
    w: Welford,
}

impl IntWelford {
    #[inline]
    fn push(&mut self, x: i64) {
        let base = *self.offset.get_or_insert(x);
        // Subtracting the group's first value in i128 avoids precision loss
        // for large closely spaced integers (for example near i64::MAX).
        let shifted = (i128::from(x) - i128::from(base)) as f64;
        self.w.push(shifted);
    }

    #[inline]
    fn finish(self) -> Option<f64> {
        self.w.finish()
    }
}

fn count_bool_ones(
    vals: &[Option<bool>],
    groups: &GroupIndex,
    cancelled: &dyn Fn() -> bool,
) -> Result<(Vec<usize>, Vec<usize>), String> {
    let mut ones = vec![0_usize; groups.n_groups];
    let mut counts = vec![0_usize; groups.n_groups];
    for (r, item) in vals.iter().enumerate() {
        check_cancel(r, cancelled)?;
        if let Some(b) = item {
            let gid = groups.group_of(r);
            if *b {
                ones[gid] += 1;
            }
            counts[gid] += 1;
        }
    }
    Ok((ones, counts))
}

#[inline]
fn bool_sample_std(count: usize, ones: usize) -> Option<f64> {
    if count < 2 {
        return None;
    }
    let zeros = count - ones;
    let n = count as f64;
    Some(((ones as f64 * zeros as f64) / (n * (n - 1.0))).sqrt())
}

#[inline]
fn finalize_int_sum(col_name: &str, sum: i128, has_val: bool) -> Result<Option<i64>, String> {
    if !has_val {
        return Ok(None);
    }
    i64::try_from(sum)
        .map(Some)
        .map_err(|_| format!("Sum of column {col_name:?} overflowed the 64-bit integer range ({sum})."))
}

fn div_round_i128(sum: i128, count: usize) -> i128 {
    let c = count as i128;
    let half = c / 2;
    if sum >= 0 { (sum + half) / c } else { (sum - half) / c }
}

fn median_i64(vals: &mut [i64]) -> Option<f64> {
    let n = vals.len();
    if n == 0 {
        return None;
    }
    let mid = n / 2;
    vals.select_nth_unstable(mid);
    let upper = vals[mid];
    if n % 2 == 1 {
        Some(upper as f64)
    } else {
        let lower = *vals[..mid].iter().max().expect("non-empty left half");
        Some((i128::from(lower) + i128::from(upper)) as f64 / 2.0)
    }
}

fn median_f64(vals: &mut [f64]) -> Option<f64> {
    let n = vals.len();
    if n == 0 {
        return None;
    }
    let mid = n / 2;
    vals.select_nth_unstable_by(mid, |&a, &b| cmp_floats(a, b));
    let upper = vals[mid];
    if n % 2 == 1 {
        Some(upper)
    } else {
        let lower =
            vals[..mid].iter().copied().max_by(|&a, &b| cmp_floats(a, b)).expect("non-empty left half");
        // Halve before adding so very large floats (e.g. f64::MAX) do not overflow to inf.
        if lower == upper { Some(lower) } else { Some(lower / 2.0 + upper / 2.0) }
    }
}

#[inline]
fn median_bool(count: usize, ones: usize) -> Option<f64> {
    if count == 0 {
        return None;
    }
    let zeros = count - ones;
    let mid = count / 2;
    if count % 2 == 1 {
        Some(if mid < zeros { 0.0 } else { 1.0 })
    } else {
        let a = if mid - 1 < zeros { 0.0 } else { 1.0 };
        let b = if mid < zeros { 0.0 } else { 1.0 };
        Some((a + b) / 2.0)
    }
}

fn empty_agg_column(kind: AggKind, col: Option<&Column>) -> Column {
    match kind {
        AggKind::Count | AggKind::CountDistinct => Column::Int(Vec::new()),
        AggKind::Sum => match col {
            Some(Column::Float(_)) => Column::Float(Vec::new()),
            Some(Column::Duration(_)) => Column::Duration(Vec::new()),
            _ => Column::Int(Vec::new()),
        },
        AggKind::Mean | AggKind::Median => match col {
            Some(Column::Duration(_)) => Column::Duration(Vec::new()),
            _ => Column::Float(Vec::new()),
        },
        AggKind::Std => Column::Float(Vec::new()),
        AggKind::JoinText => Column::Str(Vec::new()),
        AggKind::Min | AggKind::Max | AggKind::First | AggKind::Last => {
            col.expect("validated").column_type().empty_with_capacity(0)
        }
    }
}

/// Compute `kind` over `col` (or row count when `col` is `None`) using the
/// group numbering in `groups`. Groups with zero rows produce `0` for `Count`
/// and `CountDistinct` and missing for every other calculation.
pub fn aggregate(
    kind: AggKind,
    col_name: Option<&str>,
    col: Option<&Column>,
    groups: &GroupIndex,
    separator: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<Column, String> {
    validate_agg(kind, col_name, col)?;
    let ng = groups.n_groups;
    if ng == 0 {
        return Ok(empty_agg_column(kind, col));
    }
    let name = col_name.unwrap_or("<unnamed>");

    match kind {
        AggKind::Count => {
            let Some(col) = col else {
                let mut out = Vec::with_capacity(ng);
                for (gid, &c) in groups.counts.iter().enumerate() {
                    check_cancel(gid, cancelled)?;
                    out.push(Some(
                        i64::try_from(c)
                            .map_err(|_| format!("Row count overflowed the 64-bit integer range ({c})."))?,
                    ));
                }
                return Ok(Column::Int(out));
            };
            let mut counts = vec![0_i64; ng];
            for r in 0..col.len() {
                check_cancel(r, cancelled)?;
                if !col.is_null(r) {
                    counts[groups.group_of(r)] += 1;
                }
            }
            Ok(Column::Int(counts.into_iter().map(Some).collect()))
        }

        AggKind::CountDistinct => {
            let col = col.expect("validated");
            let mut out = Vec::with_capacity(ng);
            macro_rules! distinct_scan {
                ($vals:expr, $key_fn:expr) => {{
                    let mut sets = (0..ng).map(|_| HashSet::with_hasher(FastBuildHasher)).collect::<Vec<_>>();
                    for (r, item) in $vals.iter().enumerate() {
                        check_cancel(r, cancelled)?;
                        if let Some(x) = item {
                            sets[groups.group_of(r)].insert($key_fn(x));
                        }
                    }
                    for (gid, s) in sets.into_iter().enumerate() {
                        check_cancel(gid, cancelled)?;
                        out.push(Some(s.len() as i64));
                    }
                }};
            }
            match col {
                Column::Int(v) | Column::Datetime(v) | Column::Duration(v) => {
                    distinct_scan!(v, |x: &i64| *x)
                }
                Column::Float(v) => distinct_scan!(v, |x: &f64| canonical_float_bits(*x)),
                Column::Date(v) => distinct_scan!(v, |x: &i32| *x),
                Column::Str(v) => {
                    let mut sets: Vec<HashSet<&str, FastBuildHasher>> =
                        (0..ng).map(|_| HashSet::with_hasher(FastBuildHasher)).collect();
                    for (r, item) in v.iter().enumerate() {
                        check_cancel(r, cancelled)?;
                        if let Some(s) = item.as_deref() {
                            sets[groups.group_of(r)].insert(s);
                        }
                    }
                    for (gid, s) in sets.into_iter().enumerate() {
                        check_cancel(gid, cancelled)?;
                        out.push(Some(s.len() as i64));
                    }
                }
                Column::Bool(v) => {
                    let mut seen = vec![0_u8; ng];
                    for (r, item) in v.iter().enumerate() {
                        check_cancel(r, cancelled)?;
                        if let Some(b) = item {
                            seen[groups.group_of(r)] |= if *b { 2 } else { 1 };
                        }
                    }
                    for (gid, mask) in seen.into_iter().enumerate() {
                        check_cancel(gid, cancelled)?;
                        out.push(Some(i64::from(mask.count_ones())));
                    }
                }
            }
            Ok(Column::Int(out))
        }

        AggKind::Sum => match col.expect("validated") {
            Column::Int(v) => {
                let mut sums = vec![0_i128; ng];
                let mut has = vec![false; ng];
                for (r, item) in v.iter().enumerate() {
                    check_cancel(r, cancelled)?;
                    if let Some(x) = item {
                        let gid = groups.group_of(r);
                        sums[gid] += i128::from(*x);
                        has[gid] = true;
                    }
                }
                let mut out = Vec::with_capacity(ng);
                for gid in 0..ng {
                    check_cancel(gid, cancelled)?;
                    out.push(finalize_int_sum(name, sums[gid], has[gid])?);
                }
                Ok(Column::Int(out))
            }
            Column::Bool(v) => {
                let (ones, counts) = count_bool_ones(v, groups, cancelled)?;
                let mut out = Vec::with_capacity(ng);
                for (gid, (o, c)) in ones.into_iter().zip(counts).enumerate() {
                    check_cancel(gid, cancelled)?;
                    out.push(finalize_int_sum(name, o as i128, c > 0)?);
                }
                Ok(Column::Int(out))
            }
            Column::Float(v) => {
                let mut sums: Vec<Option<f64>> = vec![None; ng];
                for (r, item) in v.iter().enumerate() {
                    check_cancel(r, cancelled)?;
                    if let Some(x) = item {
                        let gid = groups.group_of(r);
                        match &mut sums[gid] {
                            Some(acc) => *acc += *x,
                            None => sums[gid] = Some(*x),
                        }
                    }
                }
                Ok(Column::Float(sums))
            }
            Column::Duration(v) => {
                let mut sums = vec![0_i128; ng];
                let mut has = vec![false; ng];
                for (r, item) in v.iter().enumerate() {
                    check_cancel(r, cancelled)?;
                    if let Some(x) = item {
                        let gid = groups.group_of(r);
                        sums[gid] += i128::from(*x);
                        has[gid] = true;
                    }
                }
                let mut out = Vec::with_capacity(ng);
                for gid in 0..ng {
                    check_cancel(gid, cancelled)?;
                    out.push(finalize_int_sum(name, sums[gid], has[gid])?);
                }
                Ok(Column::Duration(out))
            }
            _ => unreachable!("validated"),
        },

        AggKind::Mean => match col.expect("validated") {
            Column::Int(v) => {
                let mut sums = vec![0_i128; ng];
                let mut counts = vec![0_usize; ng];
                for (r, item) in v.iter().enumerate() {
                    check_cancel(r, cancelled)?;
                    if let Some(x) = item {
                        let gid = groups.group_of(r);
                        sums[gid] += i128::from(*x);
                        counts[gid] += 1;
                    }
                }
                let out = sums
                    .into_iter()
                    .zip(counts)
                    .map(|(s, c)| if c == 0 { None } else { Some(s as f64 / c as f64) })
                    .collect();
                Ok(Column::Float(out))
            }
            Column::Bool(v) => {
                let (ones, counts) = count_bool_ones(v, groups, cancelled)?;
                let out = ones
                    .into_iter()
                    .zip(counts)
                    .map(|(o, c)| if c == 0 { None } else { Some(o as f64 / c as f64) })
                    .collect();
                Ok(Column::Float(out))
            }
            Column::Float(v) => {
                let mut sums = vec![0.0_f64; ng];
                let mut counts = vec![0_usize; ng];
                for (r, item) in v.iter().enumerate() {
                    check_cancel(r, cancelled)?;
                    if let Some(x) = item {
                        let gid = groups.group_of(r);
                        if counts[gid] == 0 {
                            sums[gid] = *x;
                        } else {
                            sums[gid] += *x;
                        }
                        counts[gid] += 1;
                    }
                }
                let out = sums
                    .into_iter()
                    .zip(counts)
                    .map(|(s, c)| if c == 0 { None } else { Some(s / c as f64) })
                    .collect();
                Ok(Column::Float(out))
            }
            Column::Duration(v) => {
                let mut sums = vec![0_i128; ng];
                let mut counts = vec![0_usize; ng];
                for (r, item) in v.iter().enumerate() {
                    check_cancel(r, cancelled)?;
                    if let Some(x) = item {
                        let gid = groups.group_of(r);
                        sums[gid] += i128::from(*x);
                        counts[gid] += 1;
                    }
                }
                let out = sums
                    .into_iter()
                    .zip(counts)
                    .map(|(s, c)| if c == 0 { None } else { Some(div_round_i128(s, c) as i64) })
                    .collect();
                Ok(Column::Duration(out))
            }
            _ => unreachable!("validated"),
        },

        AggKind::Median => match col.expect("validated") {
            Column::Int(v) => {
                let mut buckets: Vec<Vec<i64>> = (0..ng).map(|_| Vec::new()).collect();
                for (r, item) in v.iter().enumerate() {
                    check_cancel(r, cancelled)?;
                    if let Some(x) = item {
                        buckets[groups.group_of(r)].push(*x);
                    }
                }
                let mut out = Vec::with_capacity(ng);
                for (gid, mut b) in buckets.into_iter().enumerate() {
                    check_cancel(gid, cancelled)?;
                    out.push(median_i64(&mut b));
                }
                Ok(Column::Float(out))
            }
            Column::Float(v) => {
                let mut buckets: Vec<Vec<f64>> = (0..ng).map(|_| Vec::new()).collect();
                for (r, item) in v.iter().enumerate() {
                    check_cancel(r, cancelled)?;
                    if let Some(x) = item {
                        buckets[groups.group_of(r)].push(*x);
                    }
                }
                let mut out = Vec::with_capacity(ng);
                for (gid, mut b) in buckets.into_iter().enumerate() {
                    check_cancel(gid, cancelled)?;
                    out.push(median_f64(&mut b));
                }
                Ok(Column::Float(out))
            }
            Column::Bool(v) => {
                let (ones, counts) = count_bool_ones(v, groups, cancelled)?;
                let out = ones.into_iter().zip(counts).map(|(o, c)| median_bool(c, o)).collect();
                Ok(Column::Float(out))
            }
            Column::Duration(v) => {
                let mut buckets: Vec<Vec<i64>> = (0..ng).map(|_| Vec::new()).collect();
                for (r, item) in v.iter().enumerate() {
                    check_cancel(r, cancelled)?;
                    if let Some(x) = item {
                        buckets[groups.group_of(r)].push(*x);
                    }
                }
                let mut out = Vec::with_capacity(ng);
                for (gid, mut b) in buckets.into_iter().enumerate() {
                    check_cancel(gid, cancelled)?;
                    out.push(if b.is_empty() {
                        None
                    } else {
                        let mid = b.len() / 2;
                        b.select_nth_unstable(mid);
                        let upper = b[mid];
                        if b.len() % 2 == 1 {
                            Some(upper)
                        } else {
                            let lower = *b[..mid].iter().max().expect("non-empty left half");
                            Some(div_round_i128(i128::from(lower) + i128::from(upper), 2) as i64)
                        }
                    });
                }
                Ok(Column::Duration(out))
            }
            _ => unreachable!("validated"),
        },

        AggKind::Std => match col.expect("validated") {
            Column::Int(v) => {
                let mut acc = vec![IntWelford::default(); ng];
                for (r, item) in v.iter().enumerate() {
                    check_cancel(r, cancelled)?;
                    if let Some(x) = item {
                        acc[groups.group_of(r)].push(*x);
                    }
                }
                Ok(Column::Float(acc.into_iter().map(IntWelford::finish).collect()))
            }
            Column::Bool(v) => {
                let (ones, counts) = count_bool_ones(v, groups, cancelled)?;
                Ok(Column::Float(ones.into_iter().zip(counts).map(|(o, c)| bool_sample_std(c, o)).collect()))
            }
            Column::Float(v) => {
                let mut acc = vec![Welford::default(); ng];
                for (r, item) in v.iter().enumerate() {
                    check_cancel(r, cancelled)?;
                    if let Some(x) = item {
                        acc[groups.group_of(r)].push(*x);
                    }
                }
                Ok(Column::Float(acc.into_iter().map(Welford::finish).collect()))
            }
            _ => unreachable!("validated"),
        },

        AggKind::Min | AggKind::Max => {
            let take_max = kind == AggKind::Max;
            macro_rules! extremum_ord {
                ($vals:expr, $wrap:expr) => {{
                    let mut out = vec![None; ng];
                    for (r, item) in $vals.iter().enumerate() {
                        check_cancel(r, cancelled)?;
                        if let Some(x) = item {
                            let gid = groups.group_of(r);
                            let replace = match &out[gid] {
                                None => true,
                                Some(cur) => {
                                    if take_max {
                                        x > cur
                                    } else {
                                        x < cur
                                    }
                                }
                            };
                            if replace {
                                out[gid] = Some(x.clone());
                            }
                        }
                    }
                    Ok($wrap(out))
                }};
            }
            match col.expect("validated") {
                Column::Int(v) => extremum_ord!(v, Column::Int),
                Column::Datetime(v) => extremum_ord!(v, Column::Datetime),
                Column::Duration(v) => extremum_ord!(v, Column::Duration),
                Column::Date(v) => extremum_ord!(v, Column::Date),
                Column::Bool(v) => extremum_ord!(v, Column::Bool),
                Column::Str(v) => extremum_ord!(v, Column::Str),
                Column::Float(v) => {
                    let mut out = vec![None; ng];
                    for (r, item) in v.iter().enumerate() {
                        check_cancel(r, cancelled)?;
                        if let Some(x) = item {
                            let gid = groups.group_of(r);
                            let replace = match out[gid] {
                                None => true,
                                Some(cur) => {
                                    let ord = cmp_floats(*x, cur);
                                    if take_max {
                                        ord == std::cmp::Ordering::Greater
                                    } else {
                                        ord == std::cmp::Ordering::Less
                                    }
                                }
                            };
                            if replace {
                                out[gid] = Some(*x);
                            }
                        }
                    }
                    Ok(Column::Float(out))
                }
            }
        }

        AggKind::First => gather_opt_rows(col.expect("validated"), &groups.first_row, cancelled),
        AggKind::Last => gather_opt_rows(col.expect("validated"), &groups.last_row, cancelled),

        AggKind::JoinText => {
            let col = col.expect("validated");
            let mut out: Vec<Option<String>> = vec![None; ng];
            for r in 0..col.len() {
                check_cancel(r, cancelled)?;
                if let Some(s) = col.text(r) {
                    let gid = groups.group_of(r);
                    match &mut out[gid] {
                        Some(buf) => {
                            buf.push_str(separator);
                            buf.push_str(&s);
                        }
                        None => out[gid] = Some(s),
                    }
                }
            }
            Ok(Column::Str(out.into_iter().map(|s| s.map(Arc::from)).collect()))
        }
    }
}

/// Group *table* by the columns listed in *by* (or treat the whole table as a
/// single group when *by* is empty, even with zero rows) and compute *aggs*.
pub fn group_by(
    table: &Table,
    by: &[&str],
    aggs: &[Agg],
    cancelled: &dyn Fn() -> bool,
) -> Result<Table, String> {
    let mut seen_by = HashSet::with_capacity(by.len());
    let mut key_indices = Vec::with_capacity(by.len());
    for &name in by {
        if !seen_by.insert(name) {
            return Err(format!("Group key column {name:?} is listed more than once."));
        }
        key_indices.push(table.column_index(name)?);
    }

    let mut resolved = Vec::with_capacity(aggs.len());
    for agg in aggs {
        let col_idx = match &agg.column {
            Some(name) => Some(table.column_index(name)?),
            None => None,
        };
        let col_ref = col_idx.map(|i| table.columns()[i].as_ref());
        validate_agg(agg.kind, agg.column.as_deref(), col_ref)?;
        resolved.push((agg, col_idx));
    }

    let key_cols: Vec<&Column> = key_indices.iter().map(|&i| table.columns()[i].as_ref()).collect();
    let groups = build_group_index(table.height(), &key_cols, cancelled)?;

    let mut raw_names = Vec::with_capacity(by.len() + aggs.len());
    let mut out_cols = Vec::with_capacity(by.len() + aggs.len());

    for &idx in &key_indices {
        raw_names.push(table.names()[idx].clone());
        out_cols.push(Arc::new(gather_opt_rows(&table.columns()[idx], &groups.first_row, cancelled)?));
    }

    for (agg, col_idx) in resolved {
        raw_names.push(agg.output_name());
        let col_ref = col_idx.map(|i| table.columns()[i].as_ref());
        let col = aggregate(agg.kind, agg.column.as_deref(), col_ref, &groups, &agg.separator, cancelled)?;
        out_cols.push(Arc::new(col));
    }

    let (names, _, _) = normalize_column_names(raw_names);
    Table::from_columns(names, out_cols)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use weave_core::table::days_from_civil;
    use weave_core::value::Value;

    fn never_cancelled() -> bool {
        false
    }

    fn hash_one<T: Hash>(value: T) -> u64 {
        FastBuildHasher.hash_one(&value)
    }

    /// Reference single-group calculation using simple loops directly over row slices.
    fn ref_agg(
        kind: AggKind,
        col_name: Option<&str>,
        col: Option<&Column>,
        rows: &[usize],
        sep: &str,
    ) -> Value {
        match kind {
            AggKind::Count => match col {
                None => Value::Int(rows.len() as i64),
                Some(c) => Value::Int(rows.iter().filter(|&&r| !c.is_null(r)).count() as i64),
            },
            AggKind::CountDistinct => {
                let c = col.unwrap();
                let mut set = HashSet::new();
                for &r in rows {
                    if !c.is_null(r) {
                        set.insert(c.group_key(r));
                    }
                }
                Value::Int(set.len() as i64)
            }
            AggKind::Sum => match col.unwrap() {
                Column::Int(v) => {
                    let vals: Vec<i64> = rows.iter().filter_map(|&r| v[r]).collect();
                    if vals.is_empty() {
                        Value::None
                    } else {
                        let s: i128 = vals.into_iter().map(i128::from).sum();
                        Value::Int(finalize_int_sum(col_name.unwrap_or(""), s, true).unwrap().unwrap())
                    }
                }
                Column::Bool(v) => {
                    let vals: Vec<bool> = rows.iter().filter_map(|&r| v[r]).collect();
                    if vals.is_empty() {
                        Value::None
                    } else {
                        Value::Int(vals.into_iter().filter(|&b| b).count() as i64)
                    }
                }
                Column::Float(v) => {
                    let mut acc: Option<f64> = None;
                    for &r in rows {
                        if let Some(x) = v[r] {
                            acc = Some(acc.map_or(x, |s| s + x));
                        }
                    }
                    acc.map_or(Value::None, Value::Float)
                }
                _ => unreachable!(),
            },
            AggKind::Mean => match col.unwrap() {
                Column::Int(v) => {
                    let vals: Vec<i128> = rows.iter().filter_map(|&r| v[r].map(i128::from)).collect();
                    if vals.is_empty() {
                        Value::None
                    } else {
                        Value::Float(vals.iter().sum::<i128>() as f64 / vals.len() as f64)
                    }
                }
                Column::Bool(v) => {
                    let vals: Vec<f64> =
                        rows.iter().filter_map(|&r| v[r].map(|b| if b { 1.0 } else { 0.0 })).collect();
                    if vals.is_empty() {
                        Value::None
                    } else {
                        Value::Float(vals.iter().sum::<f64>() / vals.len() as f64)
                    }
                }
                Column::Float(v) => {
                    let vals: Vec<f64> = rows.iter().filter_map(|&r| v[r]).collect();
                    if vals.is_empty() {
                        Value::None
                    } else {
                        Value::Float(vals.iter().sum::<f64>() / vals.len() as f64)
                    }
                }
                _ => unreachable!(),
            },
            AggKind::Median => match col.unwrap() {
                Column::Int(v) => {
                    let mut vals: Vec<i64> = rows.iter().filter_map(|&r| v[r]).collect();
                    vals.sort();
                    if vals.is_empty() {
                        Value::None
                    } else if vals.len() % 2 == 1 {
                        Value::Float(vals[vals.len() / 2] as f64)
                    } else {
                        let m = vals.len() / 2;
                        Value::Float((i128::from(vals[m - 1]) + i128::from(vals[m])) as f64 / 2.0)
                    }
                }
                Column::Float(v) => {
                    let mut vals: Vec<f64> = rows.iter().filter_map(|&r| v[r]).collect();
                    vals.sort_by(|&a, &b| cmp_floats(a, b));
                    if vals.is_empty() {
                        Value::None
                    } else if vals.len() % 2 == 1 {
                        Value::Float(vals[vals.len() / 2])
                    } else {
                        let m = vals.len() / 2;
                        let (lo, hi) = (vals[m - 1], vals[m]);
                        Value::Float(if lo == hi { lo } else { lo / 2.0 + hi / 2.0 })
                    }
                }
                Column::Bool(v) => {
                    let mut vals: Vec<u8> = rows.iter().filter_map(|&r| v[r].map(u8::from)).collect();
                    vals.sort();
                    if vals.is_empty() {
                        Value::None
                    } else if vals.len() % 2 == 1 {
                        Value::Float(f64::from(vals[vals.len() / 2]))
                    } else {
                        let m = vals.len() / 2;
                        Value::Float(f64::from(vals[m - 1] + vals[m]) / 2.0)
                    }
                }
                _ => unreachable!(),
            },
            AggKind::Std => {
                let vals: Vec<f64> = match col.unwrap() {
                    Column::Int(v) => rows.iter().filter_map(|&r| v[r].map(|x| x as f64)).collect(),
                    Column::Float(v) => rows.iter().filter_map(|&r| v[r]).collect(),
                    Column::Bool(v) => {
                        rows.iter().filter_map(|&r| v[r].map(|b| if b { 1.0 } else { 0.0 })).collect()
                    }
                    _ => unreachable!(),
                };
                if vals.len() < 2 {
                    Value::None
                } else {
                    let mean = vals.iter().sum::<f64>() / vals.len() as f64;
                    let var =
                        vals.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / (vals.len() - 1) as f64;
                    Value::Float(var.sqrt())
                }
            }
            AggKind::Min | AggKind::Max => {
                let c = col.unwrap();
                let mut best: Option<usize> = None;
                for &r in rows {
                    if c.is_null(r) {
                        continue;
                    }
                    best = Some(match best {
                        None => r,
                        Some(cur) => {
                            let ord = c.cmp_rows(r, cur, false, false);
                            if (kind == AggKind::Max && ord == std::cmp::Ordering::Greater)
                                || (kind == AggKind::Min && ord == std::cmp::Ordering::Less)
                            {
                                r
                            } else {
                                cur
                            }
                        }
                    });
                }
                best.map_or(Value::None, |r| c.value(r))
            }
            AggKind::First => rows.first().map_or(Value::None, |&r| col.unwrap().value(r)),
            AggKind::Last => rows.last().map_or(Value::None, |&r| col.unwrap().value(r)),
            AggKind::JoinText => {
                let c = col.unwrap();
                let parts: Vec<String> = rows.iter().filter_map(|&r| c.text(r)).collect();
                if parts.is_empty() { Value::None } else { Value::str(parts.join(sep)) }
            }
        }
    }

    fn assert_values_close(actual: &Value, expected: &Value, label: &str) {
        match (actual, expected) {
            (Value::Float(a), Value::Float(b)) => {
                if a.is_nan() && b.is_nan() {
                    return;
                }
                if *a == 0.0 && *b == 0.0 {
                    return;
                }
                let denom = a.abs().max(b.abs()).max(1e-12);
                assert!((a - b).abs() / denom <= 1e-12, "{label}: actual={a:?}, expected={b:?}");
            }
            (a, b) => assert_eq!(a, b, "{label}"),
        }
    }

    #[test]
    fn fast_hasher_mixes_float_integers_and_power_of_two_multiples() {
        let mut float_low16 = HashSet::new();
        let mut int_low16 = HashSet::new();
        for i in 0..100_000_i64 {
            let f_bits = canonical_float_bits(i as f64);
            float_low16.insert(hash_one(f_bits) & 0xFFFF);
            let big = i << 40;
            int_low16.insert(hash_one(big) & 0xFFFF);
        }
        // Ideal random draw of 100k into 65,536 buckets hits ~51,328 distinct values.
        assert!(
            float_low16.len() > 40_000,
            "poor low-16-bit distribution for Float whole numbers: {} distinct",
            float_low16.len()
        );
        assert!(
            int_low16.len() > 40_000,
            "poor low-16-bit distribution for multiples of 2^40: {} distinct",
            int_low16.len()
        );
    }

    #[test]
    fn median_of_large_floats_does_not_overflow() {
        let t =
            Table::new(vec!["x".into()], vec![Column::Float(vec![Some(f64::MAX), Some(f64::MAX)])]).unwrap();
        let out = group_by(&t, &[], &[Agg::new("x", AggKind::Median)], &never_cancelled).unwrap();
        assert_eq!(out.columns()[0].value(0), Value::Float(f64::MAX));
    }

    #[test]
    fn empty_group_in_group_index_returns_empty_group_values() {
        let col = Column::Int(vec![Some(10), Some(20)]);
        // Group 0 has rows [0, 1], group 1 has NO rows (for example an empty Pivot cell).
        let idx = GroupIndex::from_row_groups(2, vec![0, 0]).unwrap();
        assert_eq!(idx.first_row, vec![Some(0), None]);
        assert_eq!(idx.last_row, vec![Some(1), None]);
        assert_eq!(idx.counts, vec![2, 0]);
        assert_eq!(
            aggregate(AggKind::Count, None, None, &idx, "", &never_cancelled).unwrap().value(1),
            Value::Int(0)
        );
        assert_eq!(
            aggregate(AggKind::Count, Some("x"), Some(&col), &idx, "", &never_cancelled).unwrap().value(1),
            Value::Int(0)
        );
        assert_eq!(
            aggregate(AggKind::CountDistinct, Some("x"), Some(&col), &idx, "", &never_cancelled)
                .unwrap()
                .value(1),
            Value::Int(0)
        );
        for kind in [
            AggKind::Sum,
            AggKind::Mean,
            AggKind::Median,
            AggKind::Min,
            AggKind::Max,
            AggKind::First,
            AggKind::Last,
            AggKind::Std,
            AggKind::JoinText,
        ] {
            let res = aggregate(kind, Some("x"), Some(&col), &idx, ",", &never_cancelled).unwrap();
            assert!(res.is_null(1), "{kind:?} should be missing for empty group");
        }
    }

    #[test]
    fn missing_and_nan_and_signed_zero_keys() {
        let nan1 = f64::from_bits(0x7ff8_0000_0000_0001);
        let nan2 = f64::from_bits(0x7ff8_0000_0000_0099);
        let t = Table::new(
            vec!["k".into(), "v".into()],
            vec![
                Column::Float(vec![Some(-0.0), Some(nan1), None, Some(0.0), Some(nan2), None, Some(1.0)]),
                Column::Int(vec![Some(1), Some(2), Some(3), Some(4), Some(5), Some(6), Some(7)]),
            ],
        )
        .unwrap();
        let out = group_by(
            &t,
            &["k"],
            &[Agg::count_rows(), Agg::new("v", AggKind::Sum), Agg::new("v", AggKind::CountDistinct)],
            &never_cancelled,
        )
        .unwrap();
        assert_eq!(out.names(), ["k", "count of rows", "sum of v", "different values of v"]);
        assert_eq!(out.height(), 4);
        let Column::Float(ks) = out.columns()[0].as_ref() else { unreachable!() };
        assert_eq!(ks[0], Some(-0.0));
        assert!(ks[1].unwrap().is_nan());
        assert_eq!(ks[2], None);
        assert_eq!(ks[3], Some(1.0));
        let Column::Int(cnts) = out.columns()[1].as_ref() else { unreachable!() };
        assert_eq!(cnts, &[Some(2), Some(2), Some(2), Some(1)]);
        let Column::Int(sums) = out.columns()[2].as_ref() else { unreachable!() };
        assert_eq!(sums, &[Some(5), Some(7), Some(9), Some(7)]);
    }

    #[test]
    fn no_key_columns_on_empty_table_produces_one_row() {
        let t =
            Table::new(vec!["x".into(), "s".into()], vec![Column::Int(vec![]), Column::Str(vec![])]).unwrap();
        let out = group_by(
            &t,
            &[],
            &[
                Agg::count_rows(),
                Agg::new("x", AggKind::Count),
                Agg::new("x", AggKind::CountDistinct),
                Agg::new("x", AggKind::Sum),
                Agg::new("x", AggKind::Mean),
                Agg::new("x", AggKind::Median),
                Agg::new("x", AggKind::Min),
                Agg::new("x", AggKind::Max),
                Agg::new("x", AggKind::First),
                Agg::new("x", AggKind::Last),
                Agg::new("x", AggKind::Std),
                Agg::join_text("s", ","),
            ],
            &never_cancelled,
        )
        .unwrap();
        assert_eq!(out.height(), 1);
        assert_eq!(out.columns()[0].value(0), Value::Int(0));
        assert_eq!(out.columns()[1].value(0), Value::Int(0));
        assert_eq!(out.columns()[2].value(0), Value::Int(0));
        for c in 3..out.width() {
            assert!(out.columns()[c].is_null(0), "col {} ({})", c, out.names()[c]);
        }
        assert_eq!(out.columns()[3].dtype(), "Int64");
        assert_eq!(out.columns()[4].dtype(), "Float64");
        assert_eq!(out.columns()[11].dtype(), "String");
    }

    #[test]
    fn all_missing_group_rules() {
        let t = Table::new(
            vec!["g".into(), "x".into(), "s".into()],
            vec![
                Column::Str(vec![Some("a".into()), Some("a".into())]),
                Column::Float(vec![None, None]),
                Column::Str(vec![None, None]),
            ],
        )
        .unwrap();
        let out = group_by(
            &t,
            &["g"],
            &[
                Agg::count_rows(),
                Agg::new("x", AggKind::Count),
                Agg::new("x", AggKind::CountDistinct),
                Agg::new("x", AggKind::Sum),
                Agg::new("x", AggKind::Mean),
                Agg::new("x", AggKind::Median),
                Agg::new("x", AggKind::Min),
                Agg::new("x", AggKind::Max),
                Agg::new("x", AggKind::First),
                Agg::new("x", AggKind::Last),
                Agg::new("x", AggKind::Std),
                Agg::join_text("s", "|"),
            ],
            &never_cancelled,
        )
        .unwrap();
        assert_eq!(out.columns()[1].value(0), Value::Int(2));
        assert_eq!(out.columns()[2].value(0), Value::Int(0));
        assert_eq!(out.columns()[3].value(0), Value::Int(0));
        for c in 4..out.width() {
            assert!(out.columns()[c].is_null(0), "col {}", out.names()[c]);
        }
    }

    #[test]
    fn first_last_include_missing_cells_and_keep_type() {
        let d1 = days_from_civil(2024, 1, 1) as i32;
        let d2 = days_from_civil(2024, 12, 31) as i32;
        let t = Table::new(
            vec!["g".into(), "d".into(), "s".into()],
            vec![
                Column::Int(vec![Some(1), Some(1), Some(1), Some(2), Some(2)]),
                Column::Date(vec![None, Some(d1), None, Some(d2), Some(d1)]),
                Column::Str(vec![Some("hi".into()), None, Some("bye".into()), None, Some("ok".into())]),
            ],
        )
        .unwrap();
        let out = group_by(
            &t,
            &["g"],
            &[
                Agg::new("d", AggKind::First),
                Agg::new("d", AggKind::Last),
                Agg::new("d", AggKind::Min),
                Agg::new("d", AggKind::Max),
                Agg::new("s", AggKind::First),
                Agg::new("s", AggKind::Last),
                Agg::new("s", AggKind::Min),
                Agg::new("s", AggKind::Max),
            ],
            &never_cancelled,
        )
        .unwrap();
        assert_eq!(out.columns()[1].dtype(), "Date");
        assert!(out.columns()[1].is_null(0));
        assert!(out.columns()[2].is_null(0));
        assert_eq!(out.columns()[3].text(0), Some("2024-01-01".into()));
        assert_eq!(out.columns()[4].text(0), Some("2024-01-01".into()));
        assert_eq!(out.columns()[3].text(1), Some("2024-01-01".into()));
        assert_eq!(out.columns()[4].text(1), Some("2024-12-31".into()));
        assert_eq!(out.columns()[5].value(0), Value::str("hi"));
        assert_eq!(out.columns()[6].value(0), Value::str("bye"));
        assert!(out.columns()[5].is_null(1));
        assert_eq!(out.columns()[7].value(0), Value::str("bye"));
        assert_eq!(out.columns()[8].value(0), Value::str("hi"));
    }

    #[test]
    fn nan_in_calculations_and_sample_std() {
        let t = Table::new(
            vec!["g".into(), "x".into()],
            vec![
                Column::Int(vec![Some(1), Some(1), Some(1), Some(2), Some(2), Some(3)]),
                Column::Float(vec![
                    Some(1.0),
                    Some(f64::NAN),
                    Some(3.0),
                    Some(1.0),
                    Some(f64::NAN),
                    Some(5.0),
                ]),
            ],
        )
        .unwrap();
        let out = group_by(
            &t,
            &["g"],
            &[
                Agg::new("x", AggKind::Sum),
                Agg::new("x", AggKind::Mean),
                Agg::new("x", AggKind::Median),
                Agg::new("x", AggKind::Min),
                Agg::new("x", AggKind::Max),
                Agg::new("x", AggKind::Std),
                Agg::new("x", AggKind::CountDistinct),
            ],
            &never_cancelled,
        )
        .unwrap();
        assert!(matches!(out.columns()[1].value(0), Value::Float(f) if f.is_nan()));
        assert!(matches!(out.columns()[2].value(0), Value::Float(f) if f.is_nan()));
        assert_eq!(out.columns()[3].value(0), Value::Float(3.0));
        assert_eq!(out.columns()[4].value(0), Value::Float(1.0));
        assert!(matches!(out.columns()[5].value(0), Value::Float(f) if f.is_nan()));
        assert!(matches!(out.columns()[6].value(0), Value::Float(f) if f.is_nan()));
        assert_eq!(out.columns()[7].value(0), Value::Int(3));
        assert!(matches!(out.columns()[3].value(1), Value::Float(f) if f.is_nan()));
        assert!(out.columns()[6].is_null(2));

        let t2 = Table::new(
            vec!["x".into()],
            vec![Column::Int(vec![Some(2), Some(4), Some(4), Some(4), Some(5), Some(5), Some(7), Some(9)])],
        )
        .unwrap();
        let o2 = group_by(&t2, &[], &[Agg::new("x", AggKind::Std)], &never_cancelled).unwrap();
        let Value::Float(s) = o2.columns()[0].value(0) else { panic!("expected float") };
        assert!((s - (32.0_f64 / 7.0).sqrt()).abs() < 1e-12);
    }

    #[test]
    fn integer_sum_uses_i128_and_reports_final_overflow() {
        let partial_ok =
            Table::new(vec!["big".into()], vec![Column::Int(vec![Some(i64::MAX), Some(100), Some(-100)])])
                .unwrap();
        let out = group_by(&partial_ok, &[], &[Agg::new("big", AggKind::Sum)], &never_cancelled).unwrap();
        assert_eq!(out.columns()[0].value(0), Value::Int(i64::MAX));

        let overflow =
            Table::new(vec!["price".into()], vec![Column::Int(vec![Some(i64::MAX), Some(1)])]).unwrap();
        let err = group_by(&overflow, &[], &[Agg::new("price", AggKind::Sum)], &never_cancelled).unwrap_err();
        assert!(err.contains("price"), "error should name column: {err}");
    }

    #[test]
    fn bool_numeric_aggs_and_join_text_and_type_errors() {
        let d = days_from_civil(2024, 5, 6) as i32;
        let t = Table::new(
            vec!["b".into(), "s".into(), "d".into()],
            vec![
                Column::Bool(vec![Some(true), Some(false), Some(true), None]),
                Column::Str(vec![Some("a".into()), Some("".into()), None, Some("c".into())]),
                Column::Date(vec![Some(d), None, Some(d + 1), None]),
            ],
        )
        .unwrap();
        let out = group_by(
            &t,
            &[],
            &[
                Agg::new("b", AggKind::Sum),
                Agg::new("b", AggKind::Mean),
                Agg::new("b", AggKind::Median),
                Agg::new("b", AggKind::Std),
                Agg::join_text("b", ","),
                Agg::join_text("s", "|"),
                Agg::join_text("d", ";"),
            ],
            &never_cancelled,
        )
        .unwrap();
        assert_eq!(out.columns()[0].dtype(), "Int64");
        assert_eq!(out.columns()[0].value(0), Value::Int(2));
        let Value::Float(m) = out.columns()[1].value(0) else { panic!() };
        assert!((m - 2.0 / 3.0).abs() < 1e-12);
        assert_eq!(out.columns()[2].value(0), Value::Float(1.0));
        let Value::Float(sd) = out.columns()[3].value(0) else { panic!() };
        assert!((sd - (1.0_f64 / 3.0).sqrt()).abs() < 1e-12);
        assert_eq!(out.columns()[4].value(0), Value::str("true,false,true"));
        assert_eq!(out.columns()[5].value(0), Value::str("a||c"));
        assert_eq!(out.columns()[6].value(0), Value::str("2024-05-06;2024-05-07"));

        for kind in [AggKind::Sum, AggKind::Mean, AggKind::Median, AggKind::Std] {
            let e_str = group_by(&t, &[], &[Agg::new("s", kind)], &never_cancelled).unwrap_err();
            assert!(e_str.contains("s") && e_str.contains("Text"), "{e_str}");
            let e_date = group_by(&t, &[], &[Agg::new("d", kind)], &never_cancelled).unwrap_err();
            assert!(e_date.contains("d") && e_date.contains("Date"), "{e_date}");
        }
    }

    #[test]
    fn name_collision_rule_and_int_std_precision() {
        let t = Table::new(
            vec!["a".into(), "x".into()],
            vec![Column::Int(vec![Some(1), Some(1)]), Column::Int(vec![Some(i64::MAX), Some(i64::MAX - 2)])],
        )
        .unwrap();
        let out = group_by(
            &t,
            &["a"],
            &[
                Agg::new("x", AggKind::Std).with_name("a"),
                Agg::new("x", AggKind::Max).with_name("a"),
                Agg::new("x", AggKind::Count).with_name("   "),
            ],
            &never_cancelled,
        )
        .unwrap();
        assert_eq!(out.names(), ["a", "a_1", "a_2", "count of x"]);
        let Value::Float(sd) = out.columns()[1].value(0) else { panic!() };
        assert!((sd - 2.0_f64.sqrt()).abs() < 1e-12, "got {sd}");
    }

    #[test]
    fn cancellation_is_checked_within_stride() {
        let n = 150_000;
        let t =
            Table::new(vec!["k".into()], vec![Column::Int((0..n).map(|i| Some(i % 10)).collect())]).unwrap();
        let calls = Cell::new(0usize);
        let err = group_by(&t, &["k"], &[Agg::count_rows()], &|| {
            let c = calls.get() + 1;
            calls.set(c);
            c >= 2
        })
        .unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(calls.get(), 2);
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
    fn random_tables_match_reference_implementation() {
        let mut rng = Rng(0xDEAD_BEEF_CAFE_BABE);
        for trial in 0..80 {
            let n = rng.pick(40);
            let k_int = (0..n)
                .map(|_| match rng.pick(5) {
                    0 => None,
                    x => Some((x as i64) - 2),
                })
                .collect();
            let k_flt = (0..n)
                .map(|_| match rng.pick(7) {
                    0 => None,
                    1 => Some(f64::NAN),
                    2 => Some(-0.0),
                    3 => Some(0.0),
                    4 => Some(1.5),
                    5 => Some(f64::from_bits(0x7ff8_0000_0000_0007)),
                    _ => Some(-2.5),
                })
                .collect();
            let v_int = (0..n)
                .map(|_| match rng.pick(6) {
                    0 => None,
                    _ => Some((rng.next_u64() % 200) as i64 - 100),
                })
                .collect();
            let v_flt = (0..n)
                .map(|_| match rng.pick(8) {
                    0 => None,
                    1 => Some(f64::NAN),
                    2 => Some(-0.0),
                    3 => Some(0.0),
                    _ => Some(((rng.next_u64() % 200) as f64 - 100.0) / 4.0),
                })
                .collect();
            let v_bool = (0..n)
                .map(|_| match rng.pick(3) {
                    0 => None,
                    1 => Some(false),
                    _ => Some(true),
                })
                .collect();
            let v_str = (0..n)
                .map(|_| match rng.pick(5) {
                    0 => None,
                    1 => Some(Arc::from("")),
                    2 => Some(Arc::from("a")),
                    3 => Some(Arc::from("B")),
                    _ => Some(Arc::from("é")),
                })
                .collect();
            let t = Table::new(
                vec!["ki".into(), "kf".into(), "vi".into(), "vf".into(), "vb".into(), "vs".into()],
                vec![
                    Column::Int(k_int),
                    Column::Float(k_flt),
                    Column::Int(v_int),
                    Column::Float(v_flt),
                    Column::Bool(v_bool),
                    Column::Str(v_str),
                ],
            )
            .unwrap();
            let by_choice: &[&str] = match trial % 4 {
                0 => &[],
                1 => &["ki"],
                2 => &["kf"],
                _ => &["ki", "kf"],
            };
            let key_indices: Vec<usize> = by_choice.iter().map(|n| t.column_index(n).unwrap()).collect();
            let mut group_order: Vec<Vec<usize>> = Vec::new();
            if key_indices.is_empty() {
                group_order.push((0..t.height()).collect());
            } else {
                let mut map = HashMap::new();
                for r in 0..t.height() {
                    let k = t.group_key(&key_indices, r);
                    let gid = *map.entry(k).or_insert_with(|| {
                        let id = group_order.len();
                        group_order.push(Vec::new());
                        id
                    });
                    group_order[gid].push(r);
                }
            }
            let aggs = vec![
                Agg::count_rows(),
                Agg::new("vi", AggKind::Count),
                Agg::new("vf", AggKind::CountDistinct),
                Agg::new("vi", AggKind::Sum),
                Agg::new("vf", AggKind::Sum),
                Agg::new("vb", AggKind::Sum),
                Agg::new("vi", AggKind::Mean),
                Agg::new("vf", AggKind::Mean),
                Agg::new("vb", AggKind::Mean),
                Agg::new("vi", AggKind::Median),
                Agg::new("vf", AggKind::Median),
                Agg::new("vb", AggKind::Median),
                Agg::new("vi", AggKind::Min),
                Agg::new("vf", AggKind::Max),
                Agg::new("vs", AggKind::Min),
                Agg::new("vs", AggKind::Max),
                Agg::new("vf", AggKind::First),
                Agg::new("vi", AggKind::Last),
                Agg::new("vi", AggKind::Std),
                Agg::new("vf", AggKind::Std),
                Agg::new("vb", AggKind::Std),
                Agg::join_text("vf", ", "),
            ];
            let actual = group_by(&t, by_choice, &aggs, &never_cancelled).unwrap();
            assert_eq!(actual.height(), group_order.len(), "trial {trial}");
            for (ai, agg) in aggs.iter().enumerate() {
                let col_out = &actual.columns()[key_indices.len() + ai];
                let col_in = agg.column.as_deref().map(|n| t.column(n).unwrap().as_ref());
                for (gid, rows) in group_order.iter().enumerate() {
                    let exp = ref_agg(agg.kind, agg.column.as_deref(), col_in, rows, &agg.separator);
                    assert_values_close(
                        &col_out.value(gid),
                        &exp,
                        &format!("trial {trial} agg {} gid {gid}", actual.names()[key_indices.len() + ai]),
                    );
                }
            }
        }
    }
}
