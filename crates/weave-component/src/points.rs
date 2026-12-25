// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The points of a graph a person edits: rows of a table control, each a
//! handle. What a drag, a double click or a key makes of the table is worked
//! out here, so every front end keeps the same limits and the same order.

use serde_json::{Value as J, json};

use crate::env::{member, number};

/// Points to drag, add and remove, one for each row of a table control.
#[derive(Clone, Debug, PartialEq)]
pub struct PointList {
    /// The table control that holds them.
    pub list: String,
    pub x: Span,
    pub y: Span,
    /// They stay in order of x: a point stops at its neighbours, and a new
    /// one goes between them.
    pub sorted: bool,
    /// The first and last point keep their x, and stay.
    pub lock_ends: bool,
    pub add: bool,
    pub remove: bool,
    /// The fewest and most points a person can leave.
    pub min: usize,
    pub max: usize,
}

/// One column of the table, and where its values are in the drawing.
#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    /// The row's member: a column's number, or a name when rows are objects.
    pub item: String,
    /// The value at each end of `to`; no point goes beyond them.
    pub from: (f64, f64),
    /// Those ends in the drawing's own coordinates.
    pub to: (f64, f64),
    /// What values are rounded to.
    pub step: f64,
}

impl Span {
    fn limits(&self) -> (f64, f64) {
        (self.from.0.min(self.from.1), self.from.0.max(self.from.1))
    }

    /// Value *v* in the drawing, kept inside it.
    fn place(&self, v: f64) -> f64 {
        let share = (v - self.from.0) / (self.from.1 - self.from.0);
        self.to.0 + share.clamp(0.0, 1.0) * (self.to.1 - self.to.0)
    }

    /// How much a value changes for each unit moved in the drawing.
    fn per_unit(&self) -> f64 {
        (self.from.1 - self.from.0) / (self.to.1 - self.to.0)
    }

    /// *v* inside the limits and on the steps; the ends are always reached.
    fn snap(&self, v: f64) -> f64 {
        let (lo, hi) = self.limits();
        if v <= lo || v >= hi {
            return v.clamp(lo, hi);
        }
        let v = (lo + ((v - lo) / self.step).round() * self.step).min(hi);
        // 0.3, not 0.30000000000000004.
        let digits = 10f64.powi((9 - (hi - lo).log10().ceil() as i32).clamp(0, 15));
        (v * digits).round() / digits
    }

    fn of(&self, row: &J) -> Option<f64> {
        number(member(row, &self.item)?)
    }

    fn set(&self, row: &mut J, v: f64) {
        match row {
            J::Array(cells) => {
                let Ok(i) = self.item.parse::<usize>() else { return };
                if cells.len() <= i {
                    cells.resize(i + 1, J::Null);
                }
                cells[i] = json!(v);
            }
            J::Object(o) => {
                o.insert(self.item.clone(), json!(v));
            }
            _ => {}
        }
    }
}

impl PointList {
    /// The values of the point *row* is; none when it holds no two numbers.
    pub fn values(&self, row: &J) -> Option<(f64, f64)> {
        Some((self.x.of(row)?, self.y.of(row)?))
    }

    /// Where values *v* are in the drawing.
    pub fn place(&self, v: (f64, f64)) -> (f64, f64) {
        (self.x.place(v.0), self.y.place(v.1))
    }

    /// The values *units* of the drawing away from *start*.
    pub fn moved(&self, start: (f64, f64), units: (f64, f64)) -> (f64, f64) {
        (start.0 + units.0 * self.x.per_unit(), start.1 + units.1 * self.y.per_unit())
    }

    /// The values one step (*x*, *y*: how many) from *at*, to the right and
    /// up as it is on the screen.
    pub fn stepped(&self, at: (f64, f64), x: f64, y: f64) -> (f64, f64) {
        (
            at.0 + x * self.x.step * self.x.per_unit().signum(),
            at.1 - y * self.y.step * self.y.per_unit().signum(),
        )
    }

    fn is_end(&self, rows: &[J], i: usize) -> bool {
        self.lock_ends && (i == 0 || i + 1 == rows.len())
    }

    /// The table with point *i* moved to *to*, as far as it may go.
    pub fn with_moved(&self, rows: &[J], i: usize, to: (f64, f64)) -> Option<J> {
        let mut out = rows.to_vec();
        let row = out.get_mut(i)?;
        if !self.is_end(rows, i) {
            self.x.set(row, self.between(rows, i.checked_sub(1), i + 1, self.x.snap(to.0)));
        }
        self.y.set(row, self.y.snap(to.1));
        Some(J::Array(out))
    }

    /// *x* no further than the points at *before* and *after*, when the
    /// points are in order.
    fn between(&self, rows: &[J], before: Option<usize>, after: usize, x: f64) -> f64 {
        if !self.sorted {
            return x;
        }
        let at = |i: usize| rows.get(i).and_then(|r| self.x.of(r));
        let lo = before.and_then(at).unwrap_or(f64::NEG_INFINITY);
        let hi = at(after).unwrap_or(f64::INFINITY);
        // Rows that came in out of order hold nothing back.
        if lo <= hi { x.clamp(lo, hi) } else { x }
    }

    /// The table with a new point at *at* (the drawing's coordinates), and
    /// which row it is. None when no more may be added.
    pub fn with_added(&self, rows: &[J], at: (f64, f64)) -> Option<(J, usize)> {
        if !self.add || rows.len() >= self.max {
            return None;
        }
        let x = self.x.snap(self.x.from.0 + (at.0 - self.x.to.0) * self.x.per_unit());
        let y = self.y.snap(self.y.from.0 + (at.1 - self.y.to.0) * self.y.per_unit());
        let mut i = rows.len();
        if self.sorted {
            i = rows.iter().position(|r| self.x.of(r).is_some_and(|v| v > x)).unwrap_or(i);
        }
        if self.lock_ends && rows.len() >= 2 {
            i = i.clamp(1, rows.len() - 1);
        }
        // Like the point beside it in every other column.
        let numbered = self.x.item.parse::<usize>().is_ok();
        let mut row = rows
            .get(i.saturating_sub(1))
            .cloned()
            .unwrap_or_else(|| if numbered { json!([]) } else { json!({}) });
        self.x.set(&mut row, self.between(rows, i.checked_sub(1), i, x));
        self.y.set(&mut row, y);
        let mut out = rows.to_vec();
        out.insert(i, row);
        Some((J::Array(out), i))
    }

    /// The table with a new point halfway from point *i* to the next (the
    /// one before, for the last), for the keyboard.
    pub fn with_split(&self, rows: &[J], i: usize) -> Option<(J, usize)> {
        let j = if i + 1 < rows.len() { i + 1 } else { i.checked_sub(1)? };
        let (a, b) = (self.place(self.values(rows.get(i)?)?), self.place(self.values(rows.get(j)?)?));
        self.with_added(rows, ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0))
    }

    /// The table without point *i*; none when it has to stay.
    pub fn without(&self, rows: &[J], i: usize) -> Option<J> {
        if !self.remove || i >= rows.len() || rows.len() <= self.min || self.is_end(rows, i) {
            return None;
        }
        let mut out = rows.to_vec();
        out.remove(i);
        Some(J::Array(out))
    }
}
