// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The values of a view: what its names, sums, conditions and texts are now.

use std::collections::BTreeMap;

use serde_json::Value as J;

use crate::model::{Cond, Expr, Ref, Seg, Test, Text, View};

/// View state: open sections, current tabs.
pub type State = BTreeMap<String, J>;

/// Where a component is drawn (`ui:place`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Node,
    Panel,
}

/// The node a view reads from.
pub trait Source {
    /// The value control or display *name* has, as the node stores it.
    fn value(&self, name: &str) -> Option<J>;
    /// How it is written for a person: a choice's label, a number with its
    /// decimals.
    fn shown(&self, name: &str) -> Option<String>;
}

/// A view's values for one node, worked out once per drawing.
pub struct Env<'a> {
    source: &'a dyn Source,
    ui: &'a State,
    defaults: &'a State,
    place: Place,
    lets: Vec<f64>,
    item: Option<&'a J>,
}

/// What a missing value shows as.
const NOTHING: &str = "\u{2013}";

/// A stored value as a number: a switch is 0 or 1.
pub(crate) fn number(v: &J) -> Option<f64> {
    match v {
        J::Number(n) => n.as_f64(),
        J::Bool(b) => Some(f64::from(u8::from(*b))),
        J::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n| n.is_finite())
}

/// Member *item* of *row*: by name, or by number in a list.
pub(crate) fn member<'a>(row: &'a J, item: &str) -> Option<&'a J> {
    match row {
        J::Array(cells) => cells.get(item.parse::<usize>().ok()?),
        _ => row.get(item),
    }
}

fn same(a: &J, b: &J) -> bool {
    match (a, b) {
        (J::Number(a), J::Number(b)) => a.as_f64() == b.as_f64(),
        _ => a == b,
    }
}

/// A number as short as it can be written.
fn plain(n: f64) -> String {
    let s = format!("{n:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

impl<'a> Env<'a> {
    /// The values of *view* over *source*, with view state *ui*.
    pub fn new(view: &'a View, source: &'a dyn Source, ui: &'a State, place: Place) -> Self {
        let mut env = Env { source, ui, defaults: &view.ui, place, lets: Vec::new(), item: None };
        for (_, e) in &view.lets {
            let v = env.number(e);
            env.lets.push(v);
        }
        env
    }

    /// The same values, with *item* as the current one of a list.
    pub(crate) fn with_item<'b>(&self, item: &'b J) -> Env<'b>
    where
        'a: 'b,
    {
        Env {
            source: self.source,
            ui: self.ui,
            defaults: self.defaults,
            place: self.place,
            lets: self.lets.clone(),
            item: Some(item),
        }
    }

    /// What *of* is, as it is stored.
    pub fn value(&self, of: &Ref) -> Option<J> {
        match of {
            Ref::Control(name) | Ref::Display(name) => self.source.value(name),
            Ref::Ui(name) if name == "place" => {
                Some(J::from(if self.place == Place::Node { "node" } else { "panel" }))
            }
            Ref::Ui(name) => self.ui.get(name).or_else(|| self.defaults.get(name)).cloned(),
            Ref::Let(i) => self.lets.get(*i).map(|n| J::from(*n)),
            Ref::Item(name) if name.is_empty() => self.item.cloned(),
            Ref::Item(name) => self.item.and_then(|i| member(i, name)).cloned(),
        }
    }

    /// Whether view state *name* is on: a section open.
    pub fn is_on(&self, name: &str) -> bool {
        self.value(&Ref::Ui(name.into())).is_some_and(|v| v.as_bool().unwrap_or(false))
    }

    /// View state *name* as the number of a page.
    pub fn page(&self, name: &str) -> usize {
        self.value(&Ref::Ui(name.into())).and_then(|v| v.as_u64()).unwrap_or(0) as usize
    }

    /// *e* as a number; what is missing counts as 0, and so does a division
    /// by 0. It is always finite.
    pub fn number(&self, e: &Expr) -> f64 {
        let v = match e {
            Expr::Num(n) => *n,
            Expr::Ref(r) => self.value(r).as_ref().and_then(number).unwrap_or(0.0),
            Expr::Add(all) => all.iter().map(|e| self.number(e)).sum(),
            Expr::Mul(all) => all.iter().map(|e| self.number(e)).product(),
            Expr::Sub(two) => self.number(&two.0) - self.number(&two.1),
            Expr::Div(two) => self.number(&two.0) / self.number(&two.1),
            Expr::Min(all) => all.iter().map(|e| self.number(e)).fold(f64::INFINITY, f64::min),
            Expr::Max(all) => all.iter().map(|e| self.number(e)).fold(f64::NEG_INFINITY, f64::max),
            Expr::Map { v, from, to, log } => {
                let (mut v, mut a, mut b) = (self.number(v), from.0, from.1);
                if *log {
                    (v, a, b) = (v.max(f64::MIN_POSITIVE).ln(), a.ln(), b.ln());
                }
                let share = if a == b { 0.0 } else { ((v - a) / (b - a)).clamp(0.0, 1.0) };
                to.0 + share * (to.1 - to.0)
            }
        };
        if v.is_finite() { v } else { 0.0 }
    }

    /// Whether *c* holds; none always does.
    pub fn holds(&self, c: Option<&Cond>) -> bool {
        match c {
            None => true,
            Some(Cond::All(all)) => all.iter().all(|c| self.holds(Some(c))),
            Some(Cond::Any(any)) => any.iter().any(|c| self.holds(Some(c))),
            Some(Cond::Not(c)) => !self.holds(Some(c)),
            Some(Cond::Test(of, test)) => {
                let v = self.value(of).unwrap_or(J::Null);
                match test {
                    Test::Is(want) => same(&v, want),
                    Test::In(any) => any.iter().any(|w| same(&v, w)),
                    Test::Above(n) => number(&v).is_some_and(|v| v > *n),
                    Test::Below(n) => number(&v).is_some_and(|v| v < *n),
                }
            }
        }
    }

    /// *text* with its values in it.
    pub fn text(&self, text: &Text) -> String {
        let mut out = String::new();
        for seg in &text.0 {
            match seg {
                Seg::Lit(s) => out.push_str(s),
                Seg::Value(of, decimals) => out.push_str(&self.shown(of, *decimals)),
            }
        }
        out
    }

    fn shown(&self, of: &Ref, decimals: Option<usize>) -> String {
        let v = self.value(of);
        if let (Some(d), Some(n)) = (decimals, v.as_ref().and_then(number)) {
            return format!("{n:.d$}");
        }
        if let Ref::Control(name) | Ref::Display(name) = of
            && let Some(s) = self.source.shown(name).filter(|s| !s.is_empty())
        {
            return s;
        }
        match v {
            Some(J::String(s)) if !s.is_empty() => s,
            Some(J::Bool(b)) => if b { "on" } else { "off" }.into(),
            Some(v @ J::Number(_)) => number(&v).map_or_else(|| NOTHING.into(), plain),
            _ => NOTHING.into(),
        }
    }
}
