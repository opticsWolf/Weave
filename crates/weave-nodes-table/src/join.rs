// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Join calculations over [`Table`].
//!
//! Rules follow `docs/TABLES_PLAN.md` section 2:
//! - Missing keys never match missing keys; `NaN` never matches `NaN`;
//!   `-0.0` matches `+0.0`.
//! - Both columns of a key pair must have the same type, except `Integer`
//!   with `Float`, which compares exact mathematical values (an integer above
//!   `2^53` never matches a rounded float).
//! - Result row count is computed with overflow-free `u128` arithmetic before
//!   allocating output memory; exceeding `max_rows` returns an error with the
//!   exact count and a hint.
//! - Order: `Inner`, `Left`, `Full`, and `Anti` follow the left table (right
//!   matches in right table order), with `Full` appending unmatched right rows
//!   in right table order. `Right` follows the right table (left matches in
//!   left table order).
//! - Columns: `Anti` returns only the left columns. All other kinds return
//!   left columns first, then non-key right columns with `suffix` on collisions,
//!   normalized with [`normalize_column_names`].
//! - Key column type does not depend on data: `Inner`, `Left`, and `Anti` keep
//!   the left column's type and values; `Right` keeps the right column's type
//!   and values under the left name; `Full` with `Integer` and `Float` is
//!   always `Float` (erroring if an output integer does not fit losslessly).

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use weave_core::table::{Column, Table, canonical_float_bits, normalize_column_names};

use crate::group::{FastBuildHasher, FastHasher, check_cancel, friendly_dtype};

/// Default maximum number of rows a join may produce.
pub const DEFAULT_MAX_JOIN_ROWS: usize = 10_000_000;

/// Supported join kinds.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum JoinKind {
    /// Only rows with a matching key on both sides.
    Inner,
    /// All left rows, matched with right rows where present.
    Left,
    /// All right rows in right table order, matched with left rows where present.
    Right,
    /// All left rows (with matches), then unmatched right rows.
    Full,
    /// Left rows that have no match on the right (left columns only).
    Anti,
}

/// Output table plus match statistics for status display.
#[derive(Clone, Debug, PartialEq)]
pub struct JoinResult {
    pub table: Table,
    pub left_matched: usize,
    pub left_unmatched: usize,
    pub right_matched: usize,
    pub right_unmatched: usize,
}

/// Convert an `f64` to an exact `i64` if it is a finite whole number within
/// `i64` range. `-0.0` converts to `0`.
#[inline]
pub fn exact_f64_to_i64(f: f64) -> Option<i64> {
    if !f.is_finite() || f.fract() != 0.0 {
        return None;
    }
    // -2^63 is exact in f64; +2^63 is one past i64::MAX.
    const MIN: f64 = -9_223_372_036_854_775_808.0;
    const MAX_EXCL: f64 = 9_223_372_036_854_775_808.0;
    if (MIN..MAX_EXCL).contains(&f) {
        let i = f as i64;
        Some(if i == 0 { 0 } else { i })
    } else {
        None
    }
}

/// Convert an `i64` to an exact `f64` if and only if the round-trip is lossless.
#[inline]
pub fn exact_i64_to_f64(i: i64) -> Option<f64> {
    const MAX_EXCL: f64 = 9_223_372_036_854_775_808.0;
    let f = i as f64;
    // i64::MAX as f64 rounds up to +2^63, which saturates back to i64::MAX on
    // `as i64`, so check `f < MAX_EXCL` first.
    if f < MAX_EXCL && f as i64 == i { Some(if f == 0.0 { 0.0 } else { f }) } else { None }
}

/// Canonical exact numeric key used when joining an `Integer` column with a
/// `Float` column.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum NumJoinKey {
    Int(i64),
    /// Non-NaN float bits (canonicalized) that cannot equal any `i64`.
    Float(u64),
}

impl NumJoinKey {
    #[inline]
    fn from_i64(i: i64) -> Self {
        NumJoinKey::Int(i)
    }

    #[inline]
    fn from_f64(f: f64) -> Option<Self> {
        if f.is_nan() {
            return None;
        }
        match exact_f64_to_i64(f) {
            Some(i) => Some(NumJoinKey::Int(i)),
            None => Some(NumJoinKey::Float(canonical_float_bits(f))),
        }
    }
}

/// Intrusive linked-list entry for one distinct join key on the build side.
/// Uses the high bit of `count_and_matched` to record whether any probe row
/// matched this key, keeping each map entry 16 bytes instead of 24.
#[derive(Clone, Copy)]
struct Bucket {
    head: usize,
    count_and_matched: usize,
}

const MATCHED_BIT: usize = 1_usize << (usize::BITS - 1);

impl Bucket {
    #[inline]
    fn new(head: usize) -> Self {
        Self { head, count_and_matched: 1 }
    }

    #[inline]
    fn count(self) -> usize {
        self.count_and_matched & !MATCHED_BIT
    }

    #[inline]
    fn matched(self) -> bool {
        (self.count_and_matched & MATCHED_BIT) != 0
    }

    #[inline]
    fn mark_matched(&mut self) -> bool {
        let was = self.matched();
        self.count_and_matched |= MATCHED_BIT;
        !was
    }

    #[inline]
    fn inc(&mut self) {
        self.count_and_matched += 1;
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum PairKind {
    Int,
    Float,
    Bool,
    Str,
    Date,
    Datetime,
    IntFloat,
}

fn check_pair_types(l_name: &str, l_col: &Column, r_name: &str, r_col: &Column) -> Result<PairKind, String> {
    match (l_col, r_col) {
        (Column::Int(_), Column::Int(_)) => Ok(PairKind::Int),
        (Column::Float(_), Column::Float(_)) => Ok(PairKind::Float),
        (Column::Bool(_), Column::Bool(_)) => Ok(PairKind::Bool),
        (Column::Str(_), Column::Str(_)) => Ok(PairKind::Str),
        (Column::Date(_), Column::Date(_)) => Ok(PairKind::Date),
        (Column::Datetime(_), Column::Datetime(_)) => Ok(PairKind::Datetime),
        (Column::Int(_), Column::Float(_)) | (Column::Float(_), Column::Int(_)) => Ok(PairKind::IntFloat),
        _ => Err(format!(
            "Cannot join column {l_name:?} ({}) with column {r_name:?} ({}): types do not match.",
            friendly_dtype(l_col),
            friendly_dtype(r_col)
        )),
    }
}

/// Shared overflow-free counter used by all three probe strategies.
struct JoinCounter {
    include_matches: bool,
    include_unmatched_probe: bool,
    total_rows: u128,
    probe_matched: usize,
    probe_unmatched: usize,
    build_matched: usize,
    probe_heads: Vec<usize>,
}

impl JoinCounter {
    fn new(kind: JoinKind, probe_len: usize) -> Self {
        Self {
            include_matches: kind != JoinKind::Anti,
            include_unmatched_probe: matches!(
                kind,
                JoinKind::Left | JoinKind::Right | JoinKind::Full | JoinKind::Anti
            ),
            total_rows: 0,
            probe_matched: 0,
            probe_unmatched: 0,
            build_matched: 0,
            probe_heads: Vec::with_capacity(probe_len),
        }
    }

    #[inline]
    fn record(&mut self, hit: Option<&mut Bucket>) {
        match hit {
            Some(b) => {
                self.probe_heads.push(b.head);
                self.probe_matched += 1;
                let cnt = b.count();
                if b.mark_matched() {
                    self.build_matched += cnt;
                }
                if self.include_matches {
                    self.total_rows += cnt as u128;
                }
            }
            None => {
                self.probe_heads.push(usize::MAX);
                self.probe_unmatched += 1;
                if self.include_unmatched_probe {
                    self.total_rows += 1;
                }
            }
        }
    }
}

/// Pair of matched indices produced by the join pass (`usize::MAX` means missing).
struct JoinPlan {
    left_rows: Vec<usize>,
    right_rows: Vec<usize>,
    left_matched: usize,
    left_unmatched: usize,
    right_matched: usize,
    right_unmatched: usize,
}

fn exceeds_limit_error(total: u128, max_rows: usize) -> String {
    format!(
        "Join would produce {total} rows, which exceeds the limit of {max_rows} rows. \
         Check whether the join key repeats on both sides."
    )
}

/// Single shared finalizer that enforces `max_rows` and materializes row pairs
/// from the cached probe chain heads produced by any lookup strategy.
fn emit_join_plan(
    counter: JoinCounter,
    next: Vec<usize>,
    probe_is_left: bool,
    kind: JoinKind,
    max_rows: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<JoinPlan, String> {
    let build_len = next.len();
    let build_unmatched = build_len - counter.build_matched;
    let total_rows = if kind == JoinKind::Full {
        counter.total_rows + build_unmatched as u128
    } else {
        counter.total_rows
    };

    if total_rows > max_rows as u128 {
        return Err(exceeds_limit_error(total_rows, max_rows));
    }

    let cap = total_rows as usize;
    let mut left_rows = Vec::with_capacity(cap);
    let mut right_rows = Vec::with_capacity(cap);
    let mut build_seen = if kind == JoinKind::Full { vec![false; build_len] } else { Vec::new() };
    let mut written = 0_usize;

    for (p, head) in counter.probe_heads.into_iter().enumerate() {
        check_cancel(p, cancelled)?;
        if head != usize::MAX {
            if counter.include_matches {
                let mut cur = head;
                while cur != usize::MAX {
                    check_cancel(written, cancelled)?;
                    written += 1;
                    if kind == JoinKind::Full {
                        build_seen[cur] = true;
                    }
                    if probe_is_left {
                        left_rows.push(p);
                        right_rows.push(cur);
                    } else {
                        left_rows.push(cur);
                        right_rows.push(p);
                    }
                    cur = next[cur];
                }
            }
        } else if counter.include_unmatched_probe {
            check_cancel(written, cancelled)?;
            written += 1;
            if probe_is_left {
                left_rows.push(p);
                right_rows.push(usize::MAX);
            } else {
                left_rows.push(usize::MAX);
                right_rows.push(p);
            }
        }
    }

    if kind == JoinKind::Full {
        for (r, seen) in build_seen.into_iter().enumerate() {
            check_cancel(r, cancelled)?;
            if !seen {
                check_cancel(written, cancelled)?;
                written += 1;
                left_rows.push(usize::MAX);
                right_rows.push(r);
            }
        }
    }

    let (left_matched, left_unmatched, right_matched, right_unmatched) = if probe_is_left {
        (counter.probe_matched, counter.probe_unmatched, counter.build_matched, build_unmatched)
    } else {
        (counter.build_matched, build_unmatched, counter.probe_matched, counter.probe_unmatched)
    };

    Ok(JoinPlan { left_rows, right_rows, left_matched, left_unmatched, right_matched, right_unmatched })
}

/// Strategy 1: single-column hash map lookup.
#[allow(clippy::too_many_arguments)]
fn probe_single_map<K, FBuild, FProbe>(
    build_len: usize,
    probe_len: usize,
    kind: JoinKind,
    cancelled: &dyn Fn() -> bool,
    mut build_key: FBuild,
    mut probe_key: FProbe,
) -> Result<(JoinCounter, Vec<usize>), String>
where
    K: Eq + Hash,
    FBuild: FnMut(usize) -> Option<K>,
    FProbe: FnMut(usize) -> Option<K>,
{
    let mut next = vec![usize::MAX; build_len];
    let mut map: HashMap<K, Bucket, FastBuildHasher> =
        HashMap::with_capacity_and_hasher(build_len, FastBuildHasher);

    // Insert in reverse so walking head -> next visits build rows in ascending order.
    for r in (0..build_len).rev() {
        check_cancel(r, cancelled)?;
        if let Some(k) = build_key(r) {
            map.entry(k)
                .and_modify(|b| {
                    next[r] = b.head;
                    b.head = r;
                    b.inc();
                })
                .or_insert(Bucket::new(r));
        }
    }

    let mut counter = JoinCounter::new(kind, probe_len);
    for p in 0..probe_len {
        check_cancel(p, cancelled)?;
        counter.record(probe_key(p).and_then(|k| map.get_mut(&k)));
    }
    Ok((counter, next))
}

/// Strategy 2: two-slot lookup for boolean keys.
fn probe_bool(
    build_col: &[Option<bool>],
    probe_col: &[Option<bool>],
    kind: JoinKind,
    cancelled: &dyn Fn() -> bool,
) -> Result<(JoinCounter, Vec<usize>), String> {
    let build_len = build_col.len();
    let mut next = vec![usize::MAX; build_len];
    let mut slots: [Option<Bucket>; 2] = [None, None];

    for r in (0..build_len).rev() {
        check_cancel(r, cancelled)?;
        if let Some(b) = build_col[r] {
            let s = usize::from(b);
            match &mut slots[s] {
                Some(entry) => {
                    next[r] = entry.head;
                    entry.head = r;
                    entry.inc();
                }
                None => slots[s] = Some(Bucket::new(r)),
            }
        }
    }

    let mut counter = JoinCounter::new(kind, probe_col.len());
    for (p, item) in probe_col.iter().enumerate() {
        check_cancel(p, cancelled)?;
        counter.record(item.and_then(|b| slots[usize::from(b)].as_mut()));
    }
    Ok((counter, next))
}

/// Small open-addressing hash table for multi-column join keys with zero
/// per-row heap allocation. Uses [`FastHasher`] so high bits are mixed into
/// the low bits before masking. Empty slots use `head == usize::MAX` so each
/// slot is 24 bytes instead of 32.
struct MultiKeyIndex {
    slots: Vec<(u64, Bucket)>,
    mask: usize,
    len: usize,
    next: Vec<usize>,
}

const EMPTY_BUCKET: (u64, Bucket) = (0, Bucket { head: usize::MAX, count_and_matched: 0 });

impl MultiKeyIndex {
    fn new(build_len: usize) -> Self {
        let cap = (build_len.saturating_mul(2).max(16)).next_power_of_two();
        Self { slots: vec![EMPTY_BUCKET; cap], mask: cap - 1, len: 0, next: vec![usize::MAX; build_len] }
    }

    fn grow(&mut self) {
        let new_cap = self.slots.len() * 2;
        let new_mask = new_cap - 1;
        let mut new_slots = vec![EMPTY_BUCKET; new_cap];
        for entry in self.slots.drain(..).filter(|e| e.1.head != usize::MAX) {
            let mut idx = (entry.0 as usize) & new_mask;
            while new_slots[idx].1.head != usize::MAX {
                idx = (idx + 1) & new_mask;
            }
            new_slots[idx] = entry;
        }
        self.slots = new_slots;
        self.mask = new_mask;
    }

    #[inline]
    fn insert(&mut self, build_cols: &[&Column], row: usize, hash: u64) {
        if self.len * 4 >= self.slots.len() * 3 {
            self.grow();
        }
        let mut idx = (hash as usize) & self.mask;
        loop {
            let (h, b) = &mut self.slots[idx];
            if b.head == usize::MAX {
                *h = hash;
                *b = Bucket::new(row);
                self.len += 1;
                return;
            }
            if *h == hash && rows_equal(build_cols, b.head, build_cols, row) {
                self.next[row] = b.head;
                b.head = row;
                b.inc();
                return;
            }
            idx = (idx + 1) & self.mask;
        }
    }

    #[inline]
    fn get_mut(
        &mut self,
        build_cols: &[&Column],
        probe_cols: &[&Column],
        row: usize,
        hash: u64,
    ) -> Option<&mut Bucket> {
        let mut idx = (hash as usize) & self.mask;
        loop {
            let (h, b) = &self.slots[idx];
            if b.head == usize::MAX {
                return None;
            }
            if *h == hash && rows_equal(build_cols, b.head, probe_cols, row) {
                return Some(&mut self.slots[idx].1);
            }
            idx = (idx + 1) & self.mask;
        }
    }
}

/// Hash a composite join key row. Returns `None` if any key cell is missing or `NaN`.
#[inline]
fn hash_join_row(cols: &[&Column], row: usize) -> Option<u64> {
    let mut hasher = FastHasher::default();
    for col in cols {
        match col {
            Column::Int(v) => NumJoinKey::from_i64(v[row]?).hash(&mut hasher),
            Column::Float(v) => NumJoinKey::from_f64(v[row]?)?.hash(&mut hasher),
            Column::Bool(v) => v[row]?.hash(&mut hasher),
            Column::Str(v) => v[row].as_deref()?.hash(&mut hasher),
            Column::Date(v) => v[row]?.hash(&mut hasher),
            Column::Datetime(v) => v[row]?.hash(&mut hasher),
        }
    }
    Some(hasher.finish())
}

#[inline]
fn rows_equal(cols_a: &[&Column], ra: usize, cols_b: &[&Column], rb: usize) -> bool {
    for (ca, cb) in cols_a.iter().zip(cols_b.iter()) {
        let eq = match (ca, cb) {
            (Column::Int(a), Column::Int(b)) | (Column::Datetime(a), Column::Datetime(b)) => {
                matches!((a[ra], b[rb]), (Some(x), Some(y)) if x == y)
            }
            (Column::Float(a), Column::Float(b)) => match (a[ra], b[rb]) {
                (Some(x), Some(y)) => {
                    !x.is_nan() && !y.is_nan() && canonical_float_bits(x) == canonical_float_bits(y)
                }
                _ => false,
            },
            (Column::Bool(a), Column::Bool(b)) => {
                matches!((a[ra], b[rb]), (Some(x), Some(y)) if x == y)
            }
            (Column::Str(a), Column::Str(b)) => {
                matches!((a[ra].as_deref(), b[rb].as_deref()), (Some(x), Some(y)) if x == y)
            }
            (Column::Date(a), Column::Date(b)) => {
                matches!((a[ra], b[rb]), (Some(x), Some(y)) if x == y)
            }
            (Column::Int(a), Column::Float(b)) => match (a[ra], b[rb]) {
                (Some(i), Some(f)) => exact_f64_to_i64(f) == Some(i),
                _ => false,
            },
            (Column::Float(a), Column::Int(b)) => match (a[ra], b[rb]) {
                (Some(f), Some(i)) => exact_f64_to_i64(f) == Some(i),
                _ => false,
            },
            _ => false,
        };
        if !eq {
            return false;
        }
    }
    true
}

/// Strategy 3: open-addressing multi-column lookup.
fn probe_multi(
    build_cols: &[&Column],
    probe_cols: &[&Column],
    kind: JoinKind,
    cancelled: &dyn Fn() -> bool,
) -> Result<(JoinCounter, Vec<usize>), String> {
    let build_len = build_cols[0].len();
    let probe_len = probe_cols[0].len();
    let mut index = MultiKeyIndex::new(build_len);
    for r in (0..build_len).rev() {
        check_cancel(r, cancelled)?;
        if let Some(h) = hash_join_row(build_cols, r) {
            index.insert(build_cols, r, h);
        }
    }

    let mut counter = JoinCounter::new(kind, probe_len);
    for p in 0..probe_len {
        check_cancel(p, cancelled)?;
        let hit = hash_join_row(probe_cols, p).and_then(|h| index.get_mut(build_cols, probe_cols, p, h));
        counter.record(hit);
    }
    Ok((counter, index.next))
}

fn gather_optional(col: &Column, indices: &[usize], cancelled: &dyn Fn() -> bool) -> Result<Column, String> {
    macro_rules! go {
        ($v:expr, $wrap:expr) => {{
            let mut out = Vec::with_capacity(indices.len());
            for (i, &idx) in indices.iter().enumerate() {
                check_cancel(i, cancelled)?;
                out.push(if idx == usize::MAX { None } else { $v[idx].clone() });
            }
            Ok($wrap(out))
        }};
    }
    match col {
        Column::Int(v) => go!(v, Column::Int),
        Column::Float(v) => go!(v, Column::Float),
        Column::Bool(v) => go!(v, Column::Bool),
        Column::Str(v) => go!(v, Column::Str),
        Column::Date(v) => go!(v, Column::Date),
        Column::Datetime(v) => go!(v, Column::Datetime),
    }
}

fn coalesce_same_type(
    left_col: &Column,
    right_col: &Column,
    left_rows: &[usize],
    right_rows: &[usize],
    cancelled: &dyn Fn() -> bool,
) -> Result<Column, String> {
    macro_rules! go {
        ($lv:expr, $rv:expr, $wrap:expr) => {{
            let mut out = Vec::with_capacity(left_rows.len());
            for (i, (&lr, &rr)) in left_rows.iter().zip(right_rows.iter()).enumerate() {
                check_cancel(i, cancelled)?;
                let cell = if lr != usize::MAX {
                    $lv[lr].clone()
                } else if rr != usize::MAX {
                    $rv[rr].clone()
                } else {
                    None
                };
                out.push(cell);
            }
            Ok($wrap(out))
        }};
    }
    match (left_col, right_col) {
        (Column::Int(l), Column::Int(r)) => go!(l, r, Column::Int),
        (Column::Float(l), Column::Float(r)) => go!(l, r, Column::Float),
        (Column::Bool(l), Column::Bool(r)) => go!(l, r, Column::Bool),
        (Column::Str(l), Column::Str(r)) => go!(l, r, Column::Str),
        (Column::Date(l), Column::Date(r)) => go!(l, r, Column::Date),
        (Column::Datetime(l), Column::Datetime(r)) => go!(l, r, Column::Datetime),
        _ => unreachable!("types validated"),
    }
}

/// Merge an `Integer` and a `Float` key column for a `Full` join. Always
/// produces `Float`; returns an error naming both columns if any output integer
/// cannot be represented exactly in `f64`.
fn coalesce_full_int_float(
    l_name: &str,
    r_name: &str,
    left_col: &Column,
    right_col: &Column,
    left_rows: &[usize],
    right_rows: &[usize],
    cancelled: &dyn Fn() -> bool,
) -> Result<Column, String> {
    let mut out = Vec::with_capacity(left_rows.len());
    for (idx, (&lr, &rr)) in left_rows.iter().zip(right_rows.iter()).enumerate() {
        check_cancel(idx, cancelled)?;
        let val = if lr != usize::MAX {
            match left_col {
                Column::Int(li) => match li[lr] {
                    Some(i) => Some(exact_i64_to_f64(i).ok_or_else(|| {
                        format!(
                            "Cannot combine key columns {l_name:?} ({}) and {r_name:?} ({}) as Float: \
                             integer {i} cannot be represented exactly as a float.",
                            friendly_dtype(left_col),
                            friendly_dtype(right_col)
                        )
                    })?),
                    None => None,
                },
                Column::Float(lf) => lf[lr],
                _ => unreachable!("types validated"),
            }
        } else if rr != usize::MAX {
            match right_col {
                Column::Int(ri) => match ri[rr] {
                    Some(i) => Some(exact_i64_to_f64(i).ok_or_else(|| {
                        format!(
                            "Cannot combine key columns {l_name:?} ({}) and {r_name:?} ({}) as Float: \
                             integer {i} cannot be represented exactly as a float.",
                            friendly_dtype(left_col),
                            friendly_dtype(right_col)
                        )
                    })?),
                    None => None,
                },
                Column::Float(rf) => rf[rr],
                _ => unreachable!("types validated"),
            }
        } else {
            None
        };
        out.push(val);
    }
    Ok(Column::Float(out))
}

/// Join *left* and *right* on *keys* (pairs of `(left_column, right_column)`).
pub fn join_tables(
    left: &Table,
    right: &Table,
    keys: &[(&str, &str)],
    kind: JoinKind,
    suffix: &str,
    max_rows: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<JoinResult, String> {
    if keys.is_empty() {
        return Err("Join needs at least one pair of key columns.".into());
    }

    let mut seen_left = HashSet::with_capacity(keys.len());
    let mut seen_right = HashSet::with_capacity(keys.len());
    let mut key_pairs = Vec::with_capacity(keys.len());

    for &(l_name, r_name) in keys {
        if !seen_left.insert(l_name) {
            return Err(format!("Left join key column {l_name:?} is listed more than once."));
        }
        if !seen_right.insert(r_name) {
            return Err(format!("Right join key column {r_name:?} is listed more than once."));
        }
        let l_idx = left.column_index(l_name)?;
        let r_idx = right.column_index(r_name)?;
        let pair_kind = check_pair_types(l_name, &left.columns()[l_idx], r_name, &right.columns()[r_idx])?;
        key_pairs.push((l_idx, r_idx, pair_kind));
    }

    let probe_is_left = kind != JoinKind::Right;
    let (counter, next) = if key_pairs.len() == 1 {
        let (li, ri, pk) = key_pairs[0];
        let (build_col, probe_col) = if probe_is_left {
            (right.columns()[ri].as_ref(), left.columns()[li].as_ref())
        } else {
            (left.columns()[li].as_ref(), right.columns()[ri].as_ref())
        };
        match pk {
            PairKind::Int => {
                let (Column::Int(b), Column::Int(p)) = (build_col, probe_col) else { unreachable!() };
                probe_single_map(b.len(), p.len(), kind, cancelled, |r| b[r], |r| p[r])?
            }
            PairKind::Datetime => {
                let (Column::Datetime(b), Column::Datetime(p)) = (build_col, probe_col) else {
                    unreachable!()
                };
                probe_single_map(b.len(), p.len(), kind, cancelled, |r| b[r], |r| p[r])?
            }
            PairKind::Date => {
                let (Column::Date(b), Column::Date(p)) = (build_col, probe_col) else { unreachable!() };
                probe_single_map(b.len(), p.len(), kind, cancelled, |r| b[r], |r| p[r])?
            }
            PairKind::Float => {
                let (Column::Float(b), Column::Float(p)) = (build_col, probe_col) else { unreachable!() };
                probe_single_map(
                    b.len(),
                    p.len(),
                    kind,
                    cancelled,
                    |r| b[r].filter(|f| !f.is_nan()).map(canonical_float_bits),
                    |r| p[r].filter(|f| !f.is_nan()).map(canonical_float_bits),
                )?
            }
            PairKind::Str => {
                let (Column::Str(b), Column::Str(p)) = (build_col, probe_col) else { unreachable!() };
                probe_single_map(b.len(), p.len(), kind, cancelled, |r| b[r].as_deref(), |r| p[r].as_deref())?
            }
            PairKind::Bool => {
                let (Column::Bool(b), Column::Bool(p)) = (build_col, probe_col) else { unreachable!() };
                probe_bool(b, p, kind, cancelled)?
            }
            PairKind::IntFloat => match (build_col, probe_col) {
                (Column::Int(b), Column::Float(p)) => probe_single_map(
                    b.len(),
                    p.len(),
                    kind,
                    cancelled,
                    |r| b[r].map(NumJoinKey::from_i64),
                    |r| p[r].and_then(NumJoinKey::from_f64),
                )?,
                (Column::Float(b), Column::Int(p)) => probe_single_map(
                    b.len(),
                    p.len(),
                    kind,
                    cancelled,
                    |r| b[r].and_then(NumJoinKey::from_f64),
                    |r| p[r].map(NumJoinKey::from_i64),
                )?,
                _ => unreachable!(),
            },
        }
    } else {
        let l_cols: Vec<&Column> = key_pairs.iter().map(|&(li, _, _)| left.columns()[li].as_ref()).collect();
        let r_cols: Vec<&Column> = key_pairs.iter().map(|&(_, ri, _)| right.columns()[ri].as_ref()).collect();
        let (build_cols, probe_cols) = if probe_is_left {
            (r_cols.as_slice(), l_cols.as_slice())
        } else {
            (l_cols.as_slice(), r_cols.as_slice())
        };
        probe_multi(build_cols, probe_cols, kind, cancelled)?
    };

    let plan = emit_join_plan(counter, next, probe_is_left, kind, max_rows, cancelled)?;

    if kind == JoinKind::Anti {
        let mut out_cols = Vec::with_capacity(left.width());
        for l_col in left.columns() {
            out_cols.push(Arc::new(gather_optional(l_col, &plan.left_rows, cancelled)?));
        }
        let table = Table::from_columns(left.names().to_vec(), out_cols)?;
        return Ok(JoinResult {
            table,
            left_matched: plan.left_matched,
            left_unmatched: plan.left_unmatched,
            right_matched: plan.right_matched,
            right_unmatched: plan.right_unmatched,
        });
    }

    let left_to_right_key: HashMap<usize, (usize, PairKind)> =
        key_pairs.iter().map(|&(li, ri, pk)| (li, (ri, pk))).collect();
    let right_key_set: HashSet<usize> = key_pairs.iter().map(|&(_, ri, _)| ri).collect();
    let left_names_set: HashSet<&str> = left.names().iter().map(String::as_str).collect();

    let mut raw_names = Vec::with_capacity(left.width() + right.width() - key_pairs.len());
    let mut out_cols = Vec::with_capacity(left.width() + right.width() - key_pairs.len());

    for (li, (l_name, l_col)) in left.names().iter().zip(left.columns()).enumerate() {
        raw_names.push(l_name.clone());
        let col = if let Some(&(ri, pk)) = left_to_right_key.get(&li) {
            let r_col = right.columns()[ri].as_ref();
            let r_name = &right.names()[ri];
            match kind {
                JoinKind::Inner | JoinKind::Left | JoinKind::Anti => {
                    gather_optional(l_col, &plan.left_rows, cancelled)?
                }
                JoinKind::Right => gather_optional(r_col, &plan.right_rows, cancelled)?,
                JoinKind::Full => {
                    if pk == PairKind::IntFloat {
                        coalesce_full_int_float(
                            l_name,
                            r_name,
                            l_col,
                            r_col,
                            &plan.left_rows,
                            &plan.right_rows,
                            cancelled,
                        )?
                    } else {
                        coalesce_same_type(l_col, r_col, &plan.left_rows, &plan.right_rows, cancelled)?
                    }
                }
            }
        } else {
            gather_optional(l_col, &plan.left_rows, cancelled)?
        };
        out_cols.push(Arc::new(col));
    }

    for (ri, (r_name, r_col)) in right.names().iter().zip(right.columns()).enumerate() {
        if right_key_set.contains(&ri) {
            continue;
        }
        let name = if left_names_set.contains(r_name.as_str()) {
            format!("{r_name}{suffix}")
        } else {
            r_name.clone()
        };
        raw_names.push(name);
        out_cols.push(Arc::new(gather_optional(r_col, &plan.right_rows, cancelled)?));
    }

    let (names, _, _) = normalize_column_names(raw_names);
    let table = Table::from_columns(names, out_cols)?;
    Ok(JoinResult {
        table,
        left_matched: plan.left_matched,
        left_unmatched: plan.left_unmatched,
        right_matched: plan.right_matched,
        right_unmatched: plan.right_unmatched,
    })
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

    fn key_cell_eq_exact(a: &Column, ra: usize, b: &Column, rb: usize) -> bool {
        rows_equal(&[a], ra, &[b], rb)
    }

    /// Simple O(L * R) reference implementation for property-testing against the hash join.
    fn ref_join(
        left: &Table,
        right: &Table,
        keys: &[(&str, &str)],
        kind: JoinKind,
        suffix: &str,
    ) -> JoinResult {
        let pairs: Vec<(usize, usize)> = keys
            .iter()
            .map(|&(ln, rn)| (left.column_index(ln).unwrap(), right.column_index(rn).unwrap()))
            .collect();
        let matches = |lr: usize, rr: usize| {
            pairs.iter().all(|&(li, ri)| key_cell_eq_exact(&left.columns()[li], lr, &right.columns()[ri], rr))
        };

        let mut left_rows = Vec::new();
        let mut right_rows = Vec::new();
        let mut l_seen = vec![false; left.height()];
        let mut r_seen = vec![false; right.height()];

        if kind == JoinKind::Right {
            for (r, r_flag) in r_seen.iter_mut().enumerate() {
                let mut any = false;
                for (l, l_flag) in l_seen.iter_mut().enumerate() {
                    if matches(l, r) {
                        any = true;
                        *l_flag = true;
                        *r_flag = true;
                        left_rows.push(l);
                        right_rows.push(r);
                    }
                }
                if !any {
                    left_rows.push(usize::MAX);
                    right_rows.push(r);
                }
            }
        } else {
            for (l, l_flag) in l_seen.iter_mut().enumerate() {
                let mut any = false;
                for (r, r_flag) in r_seen.iter_mut().enumerate() {
                    if matches(l, r) {
                        any = true;
                        *l_flag = true;
                        *r_flag = true;
                        if kind != JoinKind::Anti {
                            left_rows.push(l);
                            right_rows.push(r);
                        }
                    }
                }
                if !any && matches!(kind, JoinKind::Left | JoinKind::Full | JoinKind::Anti) {
                    left_rows.push(l);
                    right_rows.push(usize::MAX);
                }
            }
            if kind == JoinKind::Full {
                for (r, &matched) in r_seen.iter().enumerate() {
                    if !matched {
                        left_rows.push(usize::MAX);
                        right_rows.push(r);
                    }
                }
            }
        }

        let left_matched = l_seen.iter().filter(|&&x| x).count();
        let right_matched = r_seen.iter().filter(|&&x| x).count();

        if kind == JoinKind::Anti {
            let cols = left
                .columns()
                .iter()
                .map(|c| Arc::new(gather_optional(c, &left_rows, &never_cancelled).unwrap()))
                .collect();
            return JoinResult {
                table: Table::from_columns(left.names().to_vec(), cols).unwrap(),
                left_matched,
                left_unmatched: left.height() - left_matched,
                right_matched,
                right_unmatched: right.height() - right_matched,
            };
        }

        let l_to_r: HashMap<usize, usize> = pairs.iter().copied().collect();
        let r_set: HashSet<usize> = pairs.iter().map(|&(_, ri)| ri).collect();
        let l_names: HashSet<&str> = left.names().iter().map(String::as_str).collect();
        let mut raw_names = Vec::new();
        let mut cols = Vec::new();
        for (li, (ln, lc)) in left.names().iter().zip(left.columns()).enumerate() {
            raw_names.push(ln.clone());
            let c = if let Some(&ri) = l_to_r.get(&li) {
                let rc = &right.columns()[ri];
                match kind {
                    JoinKind::Inner | JoinKind::Left | JoinKind::Anti => {
                        gather_optional(lc, &left_rows, &never_cancelled).unwrap()
                    }
                    JoinKind::Right => gather_optional(rc, &right_rows, &never_cancelled).unwrap(),
                    JoinKind::Full => {
                        if matches!(
                            (lc.as_ref(), rc.as_ref()),
                            (Column::Int(_), Column::Float(_)) | (Column::Float(_), Column::Int(_))
                        ) {
                            coalesce_full_int_float(
                                ln,
                                &right.names()[ri],
                                lc,
                                rc,
                                &left_rows,
                                &right_rows,
                                &never_cancelled,
                            )
                            .unwrap()
                        } else {
                            coalesce_same_type(lc, rc, &left_rows, &right_rows, &never_cancelled).unwrap()
                        }
                    }
                }
            } else {
                gather_optional(lc, &left_rows, &never_cancelled).unwrap()
            };
            cols.push(Arc::new(c));
        }
        for (ri, (rn, rc)) in right.names().iter().zip(right.columns()).enumerate() {
            if r_set.contains(&ri) {
                continue;
            }
            raw_names.push(if l_names.contains(rn.as_str()) { format!("{rn}{suffix}") } else { rn.clone() });
            cols.push(Arc::new(gather_optional(rc, &right_rows, &never_cancelled).unwrap()));
        }
        let (names, _, _) = normalize_column_names(raw_names);
        JoinResult {
            table: Table::from_columns(names, cols).unwrap(),
            left_matched,
            left_unmatched: left.height() - left_matched,
            right_matched,
            right_unmatched: right.height() - right_matched,
        }
    }

    #[test]
    fn missing_nan_and_signed_zero_rules() {
        let left = Table::new(
            vec!["k".into(), "lv".into()],
            vec![
                Column::Float(vec![None, Some(f64::NAN), Some(-0.0), Some(1.0)]),
                Column::Int(vec![Some(10), Some(20), Some(30), Some(40)]),
            ],
        )
        .unwrap();
        let right = Table::new(
            vec!["rk".into(), "rv".into()],
            vec![
                Column::Float(vec![None, Some(f64::NAN), Some(0.0), Some(2.0)]),
                Column::Int(vec![Some(100), Some(200), Some(300), Some(400)]),
            ],
        )
        .unwrap();

        let inner = join_tables(
            &left,
            &right,
            &[("k", "rk")],
            JoinKind::Inner,
            "_right",
            DEFAULT_MAX_JOIN_ROWS,
            &never_cancelled,
        )
        .unwrap();
        assert_eq!(inner.table.names(), ["k", "lv", "rv"]);
        assert_eq!(inner.table.height(), 1);
        assert_eq!(inner.table.columns()[1].value(0), Value::Int(30));
        assert_eq!(inner.table.columns()[2].value(0), Value::Int(300));
        assert_eq!((inner.left_matched, inner.left_unmatched), (1, 3));
        assert_eq!((inner.right_matched, inner.right_unmatched), (1, 3));

        // Anti join returns only left columns.
        let anti = join_tables(
            &left,
            &right,
            &[("k", "rk")],
            JoinKind::Anti,
            "_right",
            DEFAULT_MAX_JOIN_ROWS,
            &never_cancelled,
        )
        .unwrap();
        assert_eq!(anti.table.names(), ["k", "lv"]);
        assert_eq!(anti.table.height(), 3);
    }

    #[test]
    fn int_float_exact_matching_and_fixed_output_types() {
        let big_exact = 1_i64 << 53; // 9007199254740992
        let big_odd = big_exact + 1; // 9007199254740993 (rounds to big_exact in f64)
        let left =
            Table::new(vec!["id".into()], vec![Column::Int(vec![Some(big_exact), Some(big_odd), Some(0)])])
                .unwrap();
        let right = Table::new(
            vec!["rid".into()],
            vec![Column::Float(vec![Some(big_exact as f64), Some(-0.0), Some(1.5)])],
        )
        .unwrap();

        // Inner: keeps left type (Int64) and values; big_odd must not match.
        let inner = join_tables(
            &left,
            &right,
            &[("id", "rid")],
            JoinKind::Inner,
            "_right",
            DEFAULT_MAX_JOIN_ROWS,
            &never_cancelled,
        )
        .unwrap();
        assert_eq!(inner.table.height(), 2);
        assert_eq!(inner.table.columns()[0].dtype(), "Int64");
        assert_eq!(inner.table.columns()[0].value(0), Value::Int(big_exact));
        assert_eq!(inner.table.columns()[0].value(1), Value::Int(0));

        // Left: keeps left type (Int64) and values.
        let ljoin = join_tables(
            &left,
            &right,
            &[("id", "rid")],
            JoinKind::Left,
            "_right",
            DEFAULT_MAX_JOIN_ROWS,
            &never_cancelled,
        )
        .unwrap();
        assert_eq!(ljoin.table.height(), 3);
        assert_eq!(ljoin.table.columns()[0].dtype(), "Int64");
        assert_eq!(ljoin.table.columns()[0].value(1), Value::Int(big_odd));

        // Right: keeps right type (Float64) and values under left name.
        let rjoin = join_tables(
            &left,
            &right,
            &[("id", "rid")],
            JoinKind::Right,
            "_right",
            DEFAULT_MAX_JOIN_ROWS,
            &never_cancelled,
        )
        .unwrap();
        assert_eq!(rjoin.table.names(), ["id"]);
        assert_eq!(rjoin.table.height(), 3);
        assert_eq!(rjoin.table.columns()[0].dtype(), "Float64");
        assert_eq!(rjoin.table.columns()[0].value(0), Value::Float(big_exact as f64));
        assert_eq!(rjoin.table.columns()[0].value(1), Value::Float(-0.0));
        assert_eq!(rjoin.table.columns()[0].value(2), Value::Float(1.5));

        // Anti: keeps left type (Int64) and values.
        let anti = join_tables(
            &left,
            &right,
            &[("id", "rid")],
            JoinKind::Anti,
            "_right",
            DEFAULT_MAX_JOIN_ROWS,
            &never_cancelled,
        )
        .unwrap();
        assert_eq!(anti.table.columns()[0].dtype(), "Int64");
        assert_eq!(anti.table.columns()[0].value(0), Value::Int(big_odd));

        // Full: always Float64; big_odd does not fit losslessly in f64 -> error even if right is all whole numbers!
        let right_whole =
            Table::new(vec!["rid".into()], vec![Column::Float(vec![Some(big_exact as f64), Some(-0.0)])])
                .unwrap();
        let err = join_tables(
            &left,
            &right_whole,
            &[("id", "rid")],
            JoinKind::Full,
            "_right",
            DEFAULT_MAX_JOIN_ROWS,
            &never_cancelled,
        )
        .unwrap_err();
        assert!(err.contains("id") && err.contains("rid"), "{err}");

        // Full when all integers fit losslessly -> Float64.
        let left_exact =
            Table::new(vec!["id".into()], vec![Column::Int(vec![Some(big_exact), Some(0)])]).unwrap();
        let full = join_tables(
            &left_exact,
            &right,
            &[("id", "rid")],
            JoinKind::Full,
            "_right",
            DEFAULT_MAX_JOIN_ROWS,
            &never_cancelled,
        )
        .unwrap();
        assert_eq!(full.table.columns()[0].dtype(), "Float64");
        assert_eq!(full.table.height(), 3);
    }

    #[test]
    fn type_mismatch_error_names_both_columns_and_types() {
        let d = days_from_civil(2024, 1, 1) as i32;
        let l = Table::new(vec!["id".into()], vec![Column::Int(vec![Some(1)])]).unwrap();
        let r = Table::new(vec!["day".into()], vec![Column::Date(vec![Some(d)])]).unwrap();
        let err = join_tables(
            &l,
            &r,
            &[("id", "day")],
            JoinKind::Inner,
            "_right",
            DEFAULT_MAX_JOIN_ROWS,
            &never_cancelled,
        )
        .unwrap_err();
        assert!(
            err.contains("id") && err.contains("Integer") && err.contains("day") && err.contains("Date"),
            "{err}"
        );
    }

    #[test]
    fn pre_count_enforces_limit_with_exact_count() {
        let l = Table::new(vec!["k".into()], vec![Column::Int(vec![Some(1); 10_000])]).unwrap();
        let r = Table::new(vec!["k".into()], vec![Column::Int(vec![Some(1); 10_000])]).unwrap();
        let err = join_tables(
            &l,
            &r,
            &[("k", "k")],
            JoinKind::Inner,
            "_right",
            DEFAULT_MAX_JOIN_ROWS,
            &never_cancelled,
        )
        .unwrap_err();
        assert!(err.contains("100000000"), "expected exact count: {err}");
        assert!(err.contains("10000000"), "expected limit: {err}");
        assert!(err.contains("repeat"), "expected hint: {err}");
    }

    #[test]
    fn order_and_duplicate_column_suffix_rules() {
        let left = Table::new(
            vec!["k".into(), "v".into(), "v_right".into()],
            vec![
                Column::Int(vec![Some(2), Some(1), Some(2)]),
                Column::Str(vec![Some("l0".into()), Some("l1".into()), Some("l2".into())]),
                Column::Str(vec![Some("lr0".into()), Some("lr1".into()), Some("lr2".into())]),
            ],
        )
        .unwrap();
        let right = Table::new(
            vec!["k".into(), "v".into()],
            vec![
                Column::Int(vec![Some(1), Some(2), Some(3), Some(2)]),
                Column::Str(vec![Some("r0".into()), Some("r1".into()), Some("r2".into()), Some("r3".into())]),
            ],
        )
        .unwrap();

        let full = join_tables(
            &left,
            &right,
            &[("k", "k")],
            JoinKind::Full,
            "_right",
            DEFAULT_MAX_JOIN_ROWS,
            &never_cancelled,
        )
        .unwrap();
        assert_eq!(full.table.names(), ["k", "v", "v_right", "v_right_1"]);
        let ks: Vec<_> = (0..full.table.height()).map(|r| full.table.columns()[0].value(r)).collect();
        assert_eq!(
            ks,
            vec![Value::Int(2), Value::Int(2), Value::Int(1), Value::Int(2), Value::Int(2), Value::Int(3)]
        );
        let rvs: Vec<_> = (0..full.table.height()).map(|r| full.table.columns()[3].value(r)).collect();
        assert_eq!(
            rvs,
            vec![
                Value::str("r1"),
                Value::str("r3"),
                Value::str("r0"),
                Value::str("r1"),
                Value::str("r3"),
                Value::str("r2")
            ]
        );

        let rjoin = join_tables(
            &left,
            &right,
            &[("k", "k")],
            JoinKind::Right,
            "_right",
            DEFAULT_MAX_JOIN_ROWS,
            &never_cancelled,
        )
        .unwrap();
        let rks: Vec<_> = (0..rjoin.table.height()).map(|r| rjoin.table.columns()[0].value(r)).collect();
        assert_eq!(
            rks,
            vec![Value::Int(1), Value::Int(2), Value::Int(2), Value::Int(3), Value::Int(2), Value::Int(2)]
        );
        let lvs: Vec<_> = (0..rjoin.table.height()).map(|r| rjoin.table.columns()[1].value(r)).collect();
        assert_eq!(
            lvs,
            vec![
                Value::str("l1"),
                Value::str("l0"),
                Value::str("l2"),
                Value::None,
                Value::str("l0"),
                Value::str("l2")
            ]
        );
    }

    #[test]
    fn cancellation_is_checked_once_per_stride_not_per_row() {
        let n = 10_000;
        let l = Table::new(vec!["k".into()], vec![Column::Int((0..n).map(Some).collect())]).unwrap();
        let r = Table::new(vec!["k".into()], vec![Column::Int((0..n).map(Some).collect())]).unwrap();
        let calls = Cell::new(0usize);
        let _ = join_tables(&l, &r, &[("k", "k")], JoinKind::Inner, "_right", DEFAULT_MAX_JOIN_ROWS, &|| {
            calls.set(calls.get() + 1);
            false
        })
        .unwrap();
        // With 10k rows (less than one 65,536 stride), the callback should only run a handful
        // of times (once at index 0 of each phase), never once per row.
        assert!(calls.get() < 20, "cancelled called too often: {}", calls.get());

        // Large input cancels within two strides.
        let n2 = 150_000;
        let l2 = Table::new(vec!["k".into()], vec![Column::Int((0..n2).map(Some).collect())]).unwrap();
        let r2 = Table::new(vec!["k".into()], vec![Column::Int((0..n2).map(Some).collect())]).unwrap();
        let calls2 = Cell::new(0usize);
        let err =
            join_tables(&l2, &r2, &[("k", "k")], JoinKind::Inner, "_right", DEFAULT_MAX_JOIN_ROWS, &|| {
                let c = calls2.get() + 1;
                calls2.set(c);
                c >= 2
            })
            .unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(calls2.get(), 2);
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
    fn random_tables_match_reference_for_all_kinds() {
        let mut rng = Rng(0x1234_5678_9ABC_DEF0);
        let kinds = [JoinKind::Inner, JoinKind::Left, JoinKind::Right, JoinKind::Full, JoinKind::Anti];
        for trial in 0..40 {
            let nl = rng.pick(20);
            let nr = rng.pick(20);
            let make_tbl = |rng: &mut Rng, n: usize, prefix: &str| {
                let ki = (0..n)
                    .map(|_| match rng.pick(5) {
                        0 => None,
                        x => Some(x as i64 - 2),
                    })
                    .collect();
                let kf = (0..n)
                    .map(|_| match rng.pick(7) {
                        0 => None,
                        1 => Some(f64::NAN),
                        2 => Some(-0.0),
                        3 => Some(0.0),
                        4 => Some(1.0),
                        5 => Some(2.0),
                        _ => Some(-1.0),
                    })
                    .collect();
                let ks = (0..n)
                    .map(|_| match rng.pick(4) {
                        0 => None,
                        1 => Some(Arc::from("a")),
                        2 => Some(Arc::from("b")),
                        _ => Some(Arc::from("")),
                    })
                    .collect();
                let kb = (0..n)
                    .map(|_| match rng.pick(3) {
                        0 => None,
                        1 => Some(false),
                        _ => Some(true),
                    })
                    .collect();
                let v = (0..n).map(|i| Some(Arc::from(format!("{prefix}{i}")))).collect();
                Table::new(
                    vec!["ki".into(), "kf".into(), "ks".into(), "kb".into(), "v".into()],
                    vec![
                        Column::Int(ki),
                        Column::Float(kf),
                        Column::Str(ks),
                        Column::Bool(kb),
                        Column::Str(v),
                    ],
                )
                .unwrap()
            };
            let left = make_tbl(&mut rng, nl, "L");
            let right = make_tbl(&mut rng, nr, "R");
            let key_sets: &[&[(&str, &str)]] = &[
                &[("ki", "ki")],
                &[("kf", "kf")],
                &[("ks", "ks")],
                &[("kb", "kb")],
                &[("ki", "kf")],
                &[("ki", "ki"), ("kf", "kf")],
                &[("ks", "ks"), ("ki", "kf")],
            ];
            let keys = key_sets[trial % key_sets.len()];
            for &kind in &kinds {
                let actual =
                    join_tables(&left, &right, keys, kind, "_r", DEFAULT_MAX_JOIN_ROWS, &never_cancelled)
                        .unwrap();
                let expected = ref_join(&left, &right, keys, kind, "_r");
                assert_eq!(actual.left_matched, expected.left_matched, "trial {trial} {kind:?}");
                assert_eq!(actual.left_unmatched, expected.left_unmatched, "trial {trial} {kind:?}");
                assert_eq!(actual.right_matched, expected.right_matched, "trial {trial} {kind:?}");
                assert_eq!(actual.right_unmatched, expected.right_unmatched, "trial {trial} {kind:?}");
                assert_eq!(actual.table.names(), expected.table.names(), "trial {trial} {kind:?}");
                assert_eq!(actual.table.height(), expected.table.height(), "trial {trial} {kind:?}");
                for c in 0..actual.table.width() {
                    assert_eq!(
                        actual.table.columns()[c].dtype(),
                        expected.table.columns()[c].dtype(),
                        "trial {trial} {kind:?} col {c}"
                    );
                    for r in 0..actual.table.height() {
                        let av = actual.table.columns()[c].value(r);
                        let ev = expected.table.columns()[c].value(r);
                        match (av, ev) {
                            (Value::Float(a), Value::Float(b)) if a.is_nan() && b.is_nan() => {}
                            (Value::Float(a), Value::Float(b)) if a == 0.0 && b == 0.0 => {}
                            (a, b) => assert_eq!(a, b, "trial {trial} {kind:?} col {c} row {r}"),
                        }
                    }
                }
            }
        }
    }
}
