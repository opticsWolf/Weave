// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Filter Rows node: filter rows by up to eight typed tests joined with
//! "all" or "any", splitting every row into `matched` and `not_matched`.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::Arc;

use serde_json::{Value as Json, json};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Shape, Ui};
use weave_core::table::{
    Column, Table, canonical_float_bits, parse_iso_date, parse_iso_datetime, publish_columns,
};
use weave_core::value::{Value, ValueMap};
use weave_stdlib::py;

use crate::{borrowed_or_converted_table, declaration, entry, out};

pub const FILTER_MIN: i64 = 1;
pub const FILTER_MAX: i64 = 8;
pub const FILTER_INITIAL: i64 = 1;
const CANCEL_STEP: usize = 65_536;

/// Dynamic structure JSON for `FilterRows`.
pub(crate) fn filter_structure(facts: &Json) -> Json {
    let n = facts.get("count").and_then(Json::as_i64).unwrap_or(FILTER_INITIAL).clamp(FILTER_MIN, FILTER_MAX);
    let mut controls = Vec::new();
    let value_ops = json!([
        "eq",
        "ne",
        "gt",
        "ge",
        "lt",
        "le",
        "between",
        "contains",
        "starts_with",
        "ends_with",
        "one_of"
    ]);
    for i in 0..n {
        let num = i + 1;
        if i > 0 {
            controls.push(json!({"kind": "separator"}));
        }
        controls.push(json!({
            "kind": "text",
            "name": format!("col_{i}"),
            "label": format!("Column {num}"),
            "role": "INTERNAL",
            "datatype": "string",
            "default": "",
            "columns_of": "table",
            "persisted": true,
            "description": format!("Column tested by condition {num}.")
        }));
        controls.push(json!({
            "kind": "choice",
            "name": format!("op_{i}"),
            "label": format!("Test {num}"),
            "role": "INTERNAL",
            "datatype": "string",
            "default": "eq",
            "persisted": true,
            "description": format!("Comparison used by condition {num}."),
            "options": [
                {"label": "Equal to", "value": "eq", "doc": "Cell equals the value."},
                {"label": "Not equal to", "value": "ne", "doc": "Cell does not equal the value (missing and NaN never match)."},
                {"label": "Larger than", "value": "gt", "doc": "Cell is greater than the value."},
                {"label": "Larger or equal to", "value": "ge", "doc": "Cell is greater than or equal to the value."},
                {"label": "Smaller than", "value": "lt", "doc": "Cell is less than the value."},
                {"label": "Smaller or equal to", "value": "le", "doc": "Cell is less than or equal to the value."},
                {"label": "Between (inclusive)", "value": "between", "doc": "Cell is between both values, inclusive."},
                {"label": "Contains", "value": "contains", "doc": "Text cell contains the value."},
                {"label": "Starts with", "value": "starts_with", "doc": "Text cell starts with the value."},
                {"label": "Ends with", "value": "ends_with", "doc": "Text cell ends with the value."},
                {"label": "One of a list", "value": "one_of", "doc": "Cell matches one of the comma-separated values."},
                {"label": "Is missing", "value": "is_missing", "doc": "Cell is missing (NaN is not missing)."},
                {"label": "Is not missing", "value": "is_not_missing", "doc": "Cell is present (includes NaN)."},
                {"label": "Is NaN", "value": "is_nan", "doc": "Float cell is NaN."}
            ]
        }));
        controls.push(json!({
            "kind": "text",
            "name": format!("val_{i}"),
            "label": format!("Value {num}"),
            "role": "INTERNAL",
            "datatype": "string",
            "default": "",
            "placeholder": "Value",
            "persisted": true,
            "show_when": {"control": format!("op_{i}"), "values": value_ops},
            "description": format!("Value compared in condition {num} (parsed using the column type).")
        }));
        controls.push(json!({
            "kind": "text",
            "name": format!("val_hi_{i}"),
            "label": format!("And {num}"),
            "role": "INTERNAL",
            "datatype": "string",
            "default": "",
            "placeholder": "Upper value",
            "persisted": true,
            "show_when": {"control": format!("op_{i}"), "values": ["between"]},
            "description": format!("Upper bound (inclusive) for Between in condition {num}.")
        }));
    }
    json!({"inputs": [], "outputs": [], "controls": controls})
}

fn clamp_count(value: Option<&Value>) -> i64 {
    let raw = match value {
        Some(Value::Int(i)) => *i,
        Some(Value::Float(f)) => *f as i64,
        _ => FILTER_INITIAL,
    };
    raw.clamp(FILTER_MIN, FILTER_MAX)
}

struct FilterHooks;
impl Hooks for FilterHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        Ok(Value::from_json(&json!({"count": clamp_count(values.get("count"))})))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        weave_stdlib::shape(
            &declaration("FilterRows"),
            &filter_structure(&facts.to_json().unwrap_or(Json::Null)),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterOp {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
    Between,
    Contains,
    StartsWith,
    EndsWith,
    OneOf,
    IsMissing,
    IsNotMissing,
    IsNan,
}

impl FilterOp {
    fn parse(raw: &str, rule_num: usize) -> Result<Self, String> {
        match raw {
            "eq" => Ok(Self::Eq),
            "ne" => Ok(Self::Ne),
            "gt" => Ok(Self::Gt),
            "ge" => Ok(Self::Ge),
            "lt" => Ok(Self::Lt),
            "le" => Ok(Self::Le),
            "between" => Ok(Self::Between),
            "contains" => Ok(Self::Contains),
            "starts_with" => Ok(Self::StartsWith),
            "ends_with" => Ok(Self::EndsWith),
            "one_of" => Ok(Self::OneOf),
            "is_missing" => Ok(Self::IsMissing),
            "is_not_missing" => Ok(Self::IsNotMissing),
            "is_nan" => Ok(Self::IsNan),
            other => Err(format!("Test {rule_num}: unknown comparison {other:?}.")),
        }
    }
}

/// Exact comparison bound for an Integer column: either an exact `i64` (no
/// precision loss above 2^53) or a finite `f64` (handles values like `2.5`).
#[derive(Clone, Copy, Debug)]
enum IntBound {
    Int(i64),
    Float(f64),
}

impl IntBound {
    fn parse(raw: &str) -> Result<Self, &'static str> {
        let s = raw.trim();
        if s.is_empty() {
            return Err("empty value");
        }
        if let Ok(i) = s.parse::<i64>() {
            return Ok(Self::Int(i));
        }
        if let Ok(f) = s.parse::<f64>()
            && f.is_finite()
        {
            return Ok(Self::Float(f));
        }
        Err("not a valid number")
    }

    fn cmp_i64(self, x: i64) -> Ordering {
        match self {
            IntBound::Int(y) => x.cmp(&y),
            IntBound::Float(f) => cmp_i64_f64(x, f),
        }
    }
}

/// Compare an exact `i64` against a finite `f64`.
fn cmp_i64_f64(x: i64, f: f64) -> Ordering {
    // 2^63 is exact in f64 and strictly greater than every i64.
    const TWO_63: f64 = 9_223_372_036_854_775_808.0;
    if f < -TWO_63 {
        Ordering::Greater
    } else if f >= TWO_63 {
        Ordering::Less
    } else {
        let whole = f.trunc() as i128;
        let frac = f - f.trunc();
        match i128::from(x).cmp(&whole) {
            Ordering::Equal => {
                if frac > 0.0 {
                    Ordering::Less
                } else if frac < 0.0 {
                    Ordering::Greater
                } else {
                    Ordering::Equal
                }
            }
            ord => ord,
        }
    }
}

/// Parse a comma-separated list with RFC 4180 quotes (`"a,b",c,"d""e"`).
pub fn parse_csv_list(raw: &str) -> Result<Vec<String>, String> {
    let mut items = Vec::new();
    let mut cur = String::new();
    let mut chars = raw.chars().peekable();
    let mut in_quotes = false;
    let mut saw_quote = false;

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else {
            match c {
                ',' => {
                    items.push(if saw_quote { cur.clone() } else { cur.trim().to_string() });
                    cur.clear();
                    saw_quote = false;
                }
                '"' if cur.trim().is_empty() && !saw_quote => {
                    cur.clear();
                    in_quotes = true;
                    saw_quote = true;
                }
                _ => cur.push(c),
            }
        }
    }
    if in_quotes {
        return Err("Unclosed quote in value list.".into());
    }
    if !cur.is_empty() || saw_quote || !items.is_empty() {
        items.push(if saw_quote { cur } else { cur.trim().to_string() });
    }
    Ok(items)
}

fn parse_float_value(raw: &str) -> Result<f64, &'static str> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("empty value");
    }
    let f = s.parse::<f64>().map_err(|_| "not a valid float")?;
    if f.is_nan() {
        return Err("NaN cannot be compared (use \"Is NaN\" instead)");
    }
    Ok(if f == 0.0 { 0.0 } else { f })
}

fn parse_bool_value(raw: &str) -> Result<bool, &'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err("expected \"true\" or \"false\""),
    }
}

fn cmp_f64(a: f64, b: f64) -> Ordering {
    if a == 0.0 && b == 0.0 { Ordering::Equal } else { a.partial_cmp(&b).unwrap_or(Ordering::Equal) }
}

fn fold_cmp(a: &str, b_lower: &str) -> Ordering {
    if a.is_ascii() && b_lower.is_ascii() {
        a.bytes().map(|b| b.to_ascii_lowercase()).cmp(b_lower.bytes())
    } else {
        a.chars().flat_map(char::to_lowercase).cmp(b_lower.chars())
    }
}

fn str_eq(cell: &str, target: &str, ignore_case: bool) -> bool {
    if ignore_case {
        if cell.is_ascii() && target.is_ascii() {
            cell.eq_ignore_ascii_case(target)
        } else {
            cell.chars().flat_map(char::to_lowercase).eq(target.chars())
        }
    } else {
        cell == target
    }
}

fn str_contains(cell: &str, needle: &str, ignore_case: bool) -> bool {
    if !ignore_case {
        return cell.contains(needle);
    }
    if cell.is_ascii() && needle.is_ascii() {
        let nb = needle.as_bytes();
        if nb.is_empty() {
            return true;
        }
        cell.as_bytes().windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb))
    } else {
        cell.to_lowercase().contains(needle)
    }
}

fn str_starts_with(cell: &str, prefix: &str, ignore_case: bool) -> bool {
    if !ignore_case {
        return cell.starts_with(prefix);
    }
    if cell.is_ascii() && prefix.is_ascii() {
        cell.len() >= prefix.len() && cell.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
    } else {
        cell.to_lowercase().starts_with(prefix)
    }
}

fn str_ends_with(cell: &str, suffix: &str, ignore_case: bool) -> bool {
    if !ignore_case {
        return cell.ends_with(suffix);
    }
    if cell.is_ascii() && suffix.is_ascii() {
        cell.len() >= suffix.len()
            && cell.as_bytes()[cell.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
    } else {
        cell.to_lowercase().ends_with(suffix)
    }
}

fn bad_value_err(rule_num: usize, col_name: &str, col_type: &str, raw: &str, why: &str) -> String {
    format!("Test {rule_num} on column {col_name:?} ({col_type}): value {raw:?} is invalid ({why}).")
}

/// Apply one compiled rule into *mask* using `and` (`match_all`) or `or`.
#[allow(clippy::too_many_arguments)]
fn apply_rule(
    col: &Column,
    col_name: &str,
    rule_num: usize,
    op: FilterOp,
    val_raw: &str,
    val_hi_raw: &str,
    ignore_case: bool,
    match_all: bool,
    mask: &mut [bool],
    ctx: &Context,
) -> Result<(), String> {
    let col_type = col.type_label();
    let combine = |slot: &mut bool, hit: bool| {
        if match_all {
            *slot &= hit;
        } else {
            *slot |= hit;
        }
    };

    // Unary tests work on every column type.
    match op {
        FilterOp::IsMissing => {
            for (r, slot) in mask.iter_mut().enumerate() {
                if r % CANCEL_STEP == 0 && ctx.is_cancelled() {
                    return Err("Cancelled".into());
                }
                combine(slot, col.is_null(r));
            }
            return Ok(());
        }
        FilterOp::IsNotMissing => {
            for (r, slot) in mask.iter_mut().enumerate() {
                if r % CANCEL_STEP == 0 && ctx.is_cancelled() {
                    return Err("Cancelled".into());
                }
                combine(slot, !col.is_null(r));
            }
            return Ok(());
        }
        FilterOp::IsNan => {
            match col {
                Column::Float(vs) => {
                    for (r, (cell, slot)) in vs.iter().zip(mask.iter_mut()).enumerate() {
                        if r % CANCEL_STEP == 0 && ctx.is_cancelled() {
                            return Err("Cancelled".into());
                        }
                        combine(slot, matches!(cell, Some(f) if f.is_nan()));
                    }
                }
                _ => {
                    if match_all {
                        mask.fill(false);
                    }
                }
            }
            return Ok(());
        }
        FilterOp::Contains | FilterOp::StartsWith | FilterOp::EndsWith if !matches!(col, Column::Str(_)) => {
            return Err(format!(
                "Test {rule_num} on column {col_name:?} ({col_type}): text matching is only supported for Text columns."
            ));
        }
        _ => {}
    }

    match col {
        Column::Int(vs) => {
            apply_int_rule(vs, col_name, rule_num, op, val_raw, val_hi_raw, match_all, mask, ctx)
        }
        Column::Float(vs) => {
            apply_float_rule(vs, col_name, rule_num, op, val_raw, val_hi_raw, match_all, mask, ctx)
        }
        Column::Bool(vs) => {
            apply_bool_rule(vs, col_name, rule_num, op, val_raw, val_hi_raw, match_all, mask, ctx)
        }
        Column::Date(vs) => {
            apply_date_rule(vs, col_name, rule_num, op, val_raw, val_hi_raw, match_all, mask, ctx)
        }
        Column::Datetime(vs) => {
            apply_datetime_rule(vs, col_name, rule_num, op, val_raw, val_hi_raw, match_all, mask, ctx)
        }
        Column::Str(vs) => {
            apply_str_rule(vs, col_name, rule_num, op, val_raw, val_hi_raw, ignore_case, match_all, mask, ctx)
        }
    }
}

macro_rules! eval_loop {
    ($vs:expr, $mask:expr, $match_all:expr, $ctx:expr, |$cell:ident| $pred:expr) => {{
        for (r, ($cell, slot)) in $vs.iter().zip($mask.iter_mut()).enumerate() {
            if r % CANCEL_STEP == 0 && $ctx.is_cancelled() {
                return Err("Cancelled".into());
            }
            if ($match_all && !*slot) || (!$match_all && *slot) {
                continue;
            }
            let hit = match $cell {
                None => false,
                Some($cell) => $pred,
            };
            if $match_all {
                *slot &= hit;
            } else {
                *slot |= hit;
            }
        }
        Ok(())
    }};
}

#[allow(clippy::too_many_arguments)]
fn apply_int_rule(
    vs: &[Option<i64>],
    col_name: &str,
    rule_num: usize,
    op: FilterOp,
    val_raw: &str,
    val_hi_raw: &str,
    match_all: bool,
    mask: &mut [bool],
    ctx: &Context,
) -> Result<(), String> {
    let parse = |s: &str| IntBound::parse(s).map_err(|w| bad_value_err(rule_num, col_name, "Integer", s, w));
    match op {
        FilterOp::Eq => {
            let b = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| b.cmp_i64(*x) == Ordering::Equal)
        }
        FilterOp::Ne => {
            let b = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| b.cmp_i64(*x) != Ordering::Equal)
        }
        FilterOp::Gt => {
            let b = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| b.cmp_i64(*x) == Ordering::Greater)
        }
        FilterOp::Ge => {
            let b = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| b.cmp_i64(*x) != Ordering::Less)
        }
        FilterOp::Lt => {
            let b = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| b.cmp_i64(*x) == Ordering::Less)
        }
        FilterOp::Le => {
            let b = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| b.cmp_i64(*x) != Ordering::Greater)
        }
        FilterOp::Between => {
            let lo = parse(val_raw)?;
            let hi = parse(val_hi_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| lo.cmp_i64(*x) != Ordering::Less
                && hi.cmp_i64(*x) != Ordering::Greater)
        }
        FilterOp::OneOf => {
            let parts = parse_csv_list(val_raw)
                .map_err(|w| bad_value_err(rule_num, col_name, "Integer", val_raw, &w))?;
            let mut ints = HashSet::new();
            let mut floats = Vec::new();
            for p in &parts {
                match parse(p)? {
                    IntBound::Int(i) => {
                        ints.insert(i);
                    }
                    IntBound::Float(f) => floats.push(IntBound::Float(f)),
                }
            }
            if floats.is_empty() {
                eval_loop!(vs, mask, match_all, ctx, |x| ints.contains(x))
            } else {
                eval_loop!(vs, mask, match_all, ctx, |x| ints.contains(x)
                    || floats.iter().any(|b| b.cmp_i64(*x) == Ordering::Equal))
            }
        }
        _ => unreachable!("handled above"),
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_float_rule(
    vs: &[Option<f64>],
    col_name: &str,
    rule_num: usize,
    op: FilterOp,
    val_raw: &str,
    val_hi_raw: &str,
    match_all: bool,
    mask: &mut [bool],
    ctx: &Context,
) -> Result<(), String> {
    let parse = |s: &str| parse_float_value(s).map_err(|w| bad_value_err(rule_num, col_name, "Float", s, w));
    match op {
        FilterOp::Eq => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| !x.is_nan() && cmp_f64(*x, t) == Ordering::Equal)
        }
        FilterOp::Ne => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| !x.is_nan() && cmp_f64(*x, t) != Ordering::Equal)
        }
        FilterOp::Gt => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| !x.is_nan() && cmp_f64(*x, t) == Ordering::Greater)
        }
        FilterOp::Ge => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| !x.is_nan() && cmp_f64(*x, t) != Ordering::Less)
        }
        FilterOp::Lt => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| !x.is_nan() && cmp_f64(*x, t) == Ordering::Less)
        }
        FilterOp::Le => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| !x.is_nan() && cmp_f64(*x, t) != Ordering::Greater)
        }
        FilterOp::Between => {
            let lo = parse(val_raw)?;
            let hi = parse(val_hi_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| !x.is_nan()
                && cmp_f64(*x, lo) != Ordering::Less
                && cmp_f64(*x, hi) != Ordering::Greater)
        }
        FilterOp::OneOf => {
            let parts = parse_csv_list(val_raw)
                .map_err(|w| bad_value_err(rule_num, col_name, "Float", val_raw, &w))?;
            let mut set = HashSet::with_capacity(parts.len());
            for p in &parts {
                set.insert(canonical_float_bits(parse(p)?));
            }
            eval_loop!(vs, mask, match_all, ctx, |x| !x.is_nan() && set.contains(&canonical_float_bits(*x)))
        }
        _ => unreachable!("handled above"),
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_bool_rule(
    vs: &[Option<bool>],
    col_name: &str,
    rule_num: usize,
    op: FilterOp,
    val_raw: &str,
    val_hi_raw: &str,
    match_all: bool,
    mask: &mut [bool],
    ctx: &Context,
) -> Result<(), String> {
    let parse =
        |s: &str| parse_bool_value(s).map_err(|w| bad_value_err(rule_num, col_name, "True/False", s, w));
    match op {
        FilterOp::Eq => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x == t)
        }
        FilterOp::Ne => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x != t)
        }
        FilterOp::Gt => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x && !t)
        }
        FilterOp::Ge => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x >= t)
        }
        FilterOp::Lt => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| !*x && t)
        }
        FilterOp::Le => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x <= t)
        }
        FilterOp::Between => {
            let lo = parse(val_raw)?;
            let hi = parse(val_hi_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x >= lo && *x <= hi)
        }
        FilterOp::OneOf => {
            let parts = parse_csv_list(val_raw)
                .map_err(|w| bad_value_err(rule_num, col_name, "True/False", val_raw, &w))?;
            let mut has_t = false;
            let mut has_f = false;
            for p in &parts {
                if parse(p)? {
                    has_t = true;
                } else {
                    has_f = true;
                }
            }
            eval_loop!(vs, mask, match_all, ctx, |x| if *x { has_t } else { has_f })
        }
        _ => unreachable!("handled above"),
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_date_rule(
    vs: &[Option<i32>],
    col_name: &str,
    rule_num: usize,
    op: FilterOp,
    val_raw: &str,
    val_hi_raw: &str,
    match_all: bool,
    mask: &mut [bool],
    ctx: &Context,
) -> Result<(), String> {
    let parse = |s: &str| {
        parse_iso_date(s).ok_or_else(|| bad_value_err(rule_num, col_name, "Date", s, "expected YYYY-MM-DD"))
    };
    match op {
        FilterOp::Eq => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x == t)
        }
        FilterOp::Ne => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x != t)
        }
        FilterOp::Gt => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x > t)
        }
        FilterOp::Ge => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x >= t)
        }
        FilterOp::Lt => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x < t)
        }
        FilterOp::Le => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x <= t)
        }
        FilterOp::Between => {
            let lo = parse(val_raw)?;
            let hi = parse(val_hi_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x >= lo && *x <= hi)
        }
        FilterOp::OneOf => {
            let parts = parse_csv_list(val_raw)
                .map_err(|w| bad_value_err(rule_num, col_name, "Date", val_raw, &w))?;
            let mut set = HashSet::with_capacity(parts.len());
            for p in &parts {
                set.insert(parse(p)?);
            }
            eval_loop!(vs, mask, match_all, ctx, |x| set.contains(x))
        }
        _ => unreachable!("handled above"),
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_datetime_rule(
    vs: &[Option<i64>],
    col_name: &str,
    rule_num: usize,
    op: FilterOp,
    val_raw: &str,
    val_hi_raw: &str,
    match_all: bool,
    mask: &mut [bool],
    ctx: &Context,
) -> Result<(), String> {
    let parse = |s: &str| match parse_iso_datetime(s) {
        Some((ms, false)) => Ok(ms),
        Some((_, true)) => {
            Err(bad_value_err(rule_num, col_name, "Date and time", s, "time zones are not supported"))
        }
        None => {
            Err(bad_value_err(rule_num, col_name, "Date and time", s, "expected YYYY-MM-DD HH:MM[:SS[.mmm]]"))
        }
    };
    match op {
        FilterOp::Eq => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x == t)
        }
        FilterOp::Ne => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x != t)
        }
        FilterOp::Gt => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x > t)
        }
        FilterOp::Ge => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x >= t)
        }
        FilterOp::Lt => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x < t)
        }
        FilterOp::Le => {
            let t = parse(val_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x <= t)
        }
        FilterOp::Between => {
            let lo = parse(val_raw)?;
            let hi = parse(val_hi_raw)?;
            eval_loop!(vs, mask, match_all, ctx, |x| *x >= lo && *x <= hi)
        }
        FilterOp::OneOf => {
            let parts = parse_csv_list(val_raw)
                .map_err(|w| bad_value_err(rule_num, col_name, "Date and time", val_raw, &w))?;
            let mut set = HashSet::with_capacity(parts.len());
            for p in &parts {
                set.insert(parse(p)?);
            }
            eval_loop!(vs, mask, match_all, ctx, |x| set.contains(x))
        }
        _ => unreachable!("handled above"),
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_str_rule(
    vs: &[Option<Arc<str>>],
    col_name: &str,
    rule_num: usize,
    op: FilterOp,
    val_raw: &str,
    val_hi_raw: &str,
    ignore_case: bool,
    match_all: bool,
    mask: &mut [bool],
    ctx: &Context,
) -> Result<(), String> {
    let norm = |s: &str| if ignore_case { s.to_lowercase() } else { s.to_string() };
    let target = norm(val_raw);
    match op {
        FilterOp::Eq => eval_loop!(vs, mask, match_all, ctx, |s| str_eq(s, &target, ignore_case)),
        FilterOp::Ne => eval_loop!(vs, mask, match_all, ctx, |s| !str_eq(s, &target, ignore_case)),
        FilterOp::Gt => {
            if ignore_case {
                eval_loop!(vs, mask, match_all, ctx, |s| fold_cmp(s, &target) == Ordering::Greater)
            } else {
                eval_loop!(vs, mask, match_all, ctx, |s| s.as_ref() > target.as_str())
            }
        }
        FilterOp::Ge => {
            if ignore_case {
                eval_loop!(vs, mask, match_all, ctx, |s| fold_cmp(s, &target) != Ordering::Less)
            } else {
                eval_loop!(vs, mask, match_all, ctx, |s| s.as_ref() >= target.as_str())
            }
        }
        FilterOp::Lt => {
            if ignore_case {
                eval_loop!(vs, mask, match_all, ctx, |s| fold_cmp(s, &target) == Ordering::Less)
            } else {
                eval_loop!(vs, mask, match_all, ctx, |s| s.as_ref() < target.as_str())
            }
        }
        FilterOp::Le => {
            if ignore_case {
                eval_loop!(vs, mask, match_all, ctx, |s| fold_cmp(s, &target) != Ordering::Greater)
            } else {
                eval_loop!(vs, mask, match_all, ctx, |s| s.as_ref() <= target.as_str())
            }
        }
        FilterOp::Between => {
            let hi = norm(val_hi_raw);
            if ignore_case {
                eval_loop!(vs, mask, match_all, ctx, |s| fold_cmp(s, &target) != Ordering::Less
                    && fold_cmp(s, &hi) != Ordering::Greater)
            } else {
                eval_loop!(vs, mask, match_all, ctx, |s| s.as_ref() >= target.as_str()
                    && s.as_ref() <= hi.as_str())
            }
        }
        FilterOp::Contains => eval_loop!(vs, mask, match_all, ctx, |s| str_contains(s, &target, ignore_case)),
        FilterOp::StartsWith => {
            eval_loop!(vs, mask, match_all, ctx, |s| str_starts_with(s, &target, ignore_case))
        }
        FilterOp::EndsWith => {
            eval_loop!(vs, mask, match_all, ctx, |s| str_ends_with(s, &target, ignore_case))
        }
        FilterOp::OneOf => {
            let parts = parse_csv_list(val_raw)
                .map_err(|w| bad_value_err(rule_num, col_name, "Text", val_raw, &w))?;
            let set: HashSet<String> = parts.into_iter().map(|p| norm(&p)).collect();
            if ignore_case {
                eval_loop!(vs, mask, match_all, ctx, |s| set.contains(&s.to_lowercase()))
            } else {
                eval_loop!(vs, mask, match_all, ctx, |s| set.contains(s.as_ref()))
            }
        }
        _ => unreachable!("handled above"),
    }
}

/// Split a column into `(matched, not_matched)` in a single linear pass.
fn split_vec<T: Clone>(src: &[T], mask: &[bool], matched_cap: usize) -> (Vec<T>, Vec<T>) {
    let mut yes = Vec::with_capacity(matched_cap);
    let mut no = Vec::with_capacity(src.len().saturating_sub(matched_cap));
    for (item, &keep) in src.iter().zip(mask) {
        if keep {
            yes.push(item.clone());
        } else {
            no.push(item.clone());
        }
    }
    (yes, no)
}

/// Split *table* into `(matched, not_matched)` so every row goes to exactly one output.
pub(crate) fn split_table(
    table: &Table,
    mask: &[bool],
    ctx: &Context,
) -> Result<(Table, Table), KernelError> {
    let matched_count = mask.iter().filter(|&&k| k).count();
    let names = table.names().to_vec();
    let mut yes_cols = Vec::with_capacity(table.width());
    let mut no_cols = Vec::with_capacity(table.width());
    for col in table.columns() {
        if ctx.is_cancelled() {
            return Err(KernelError::cancelled("Cancelled"));
        }
        let (y, n) = match col.as_ref() {
            Column::Int(v) => {
                let (a, b) = split_vec(v, mask, matched_count);
                (Column::Int(a), Column::Int(b))
            }
            Column::Float(v) => {
                let (a, b) = split_vec(v, mask, matched_count);
                (Column::Float(a), Column::Float(b))
            }
            Column::Bool(v) => {
                let (a, b) = split_vec(v, mask, matched_count);
                (Column::Bool(a), Column::Bool(b))
            }
            Column::Str(v) => {
                let (a, b) = split_vec(v, mask, matched_count);
                (Column::Str(a), Column::Str(b))
            }
            Column::Datetime(v) => {
                let (a, b) = split_vec(v, mask, matched_count);
                (Column::Datetime(a), Column::Datetime(b))
            }
            Column::Date(v) => {
                let (a, b) = split_vec(v, mask, matched_count);
                (Column::Date(a), Column::Date(b))
            }
        };
        yes_cols.push(Arc::new(y));
        no_cols.push(Arc::new(n));
    }
    let matched = Table::from_columns(names.clone(), yes_cols).map_err(KernelError::new)?;
    let not_matched = Table::from_columns(names, no_cols).map_err(KernelError::new)?;
    Ok((matched, not_matched))
}

fn empty_same_schema(table: &Table) -> Table {
    let cols = table
        .columns()
        .iter()
        .map(|c| {
            Arc::new(match c.as_ref() {
                Column::Int(_) => Column::Int(Vec::new()),
                Column::Float(_) => Column::Float(Vec::new()),
                Column::Bool(_) => Column::Bool(Vec::new()),
                Column::Str(_) => Column::Str(Vec::new()),
                Column::Datetime(_) => Column::Datetime(Vec::new()),
                Column::Date(_) => Column::Date(Vec::new()),
            })
        })
        .collect();
    Table::from_columns(table.names().to_vec(), cols).expect("empty columns share length 0")
}

fn str_param(inputs: &ValueMap, name: &str) -> String {
    match inputs.get(name) {
        None | Some(Value::None) => String::new(),
        Some(Value::Str(s)) => s.to_string(),
        Some(other) => py::str(other),
    }
}

/// Filter table rows using up to eight typed conditions joined by "all" or "any".
#[derive(Default)]
pub struct FilterRows;

impl Kernel for FilterRows {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let count = clamp_count(inputs.get("count")) as usize;
        let col_controls: Vec<String> = (0..count).map(|i| format!("col_{i}")).collect();

        let table = match inputs.get("table") {
            None | Some(Value::None) => {
                publish_columns(ctx, &col_controls, None);
                ctx.display("status", Value::str("Waiting for a table"));
                return Ok(KernelOutput::Map(ValueMap::new()));
            }
            Some(v) => match borrowed_or_converted_table(v) {
                Some(t) => t,
                None => {
                    publish_columns(ctx, &col_controls, None);
                    return Err(KernelError::new(format!(
                        "Input must be a table, got {}.",
                        py::type_with_article(v)
                    )));
                }
            },
        };

        // Publish columns before validating rules so errors still update the UI.
        publish_columns(ctx, &col_controls, Some(&table));

        let match_all = match inputs.get("match_mode") {
            None | Some(Value::None) => true,
            Some(Value::Str(s)) => match s.as_ref() {
                "all" => true,
                "any" => false,
                other => {
                    return Err(KernelError::new(format!(
                        "Unknown match mode {other:?}; expected \"all\" or \"any\"."
                    )));
                }
            },
            Some(other) => {
                return Err(KernelError::new(format!(
                    "Match must be \"all\" or \"any\", got {}.",
                    py::type_with_article(other)
                )));
            }
        };
        let ignore_case = matches!(inputs.get("ignore_case"), Some(Value::Bool(true)));

        let mut active = Vec::new();
        let mut ignored = 0usize;
        for i in 0..count {
            let col_name = str_param(inputs, &format!("col_{i}"));
            if col_name.trim().is_empty() {
                ignored += 1;
                continue;
            }
            let op_raw = str_param(inputs, &format!("op_{i}"));
            let op_raw = if op_raw.is_empty() { "eq" } else { op_raw.as_str() };
            let op = FilterOp::parse(op_raw, i + 1).map_err(KernelError::new)?;
            let col_idx = table.column_index(&col_name).map_err(KernelError::new)?;
            let val = str_param(inputs, &format!("val_{i}"));
            let val_hi = str_param(inputs, &format!("val_hi_{i}"));
            active.push((i + 1, col_idx, col_name, op, val, val_hi));
        }

        let rows_in = table.height();
        if active.is_empty() {
            let empty = empty_same_schema(&table);
            let status = if ignored == 1 {
                format!("{rows_in} rows in · {rows_in} matched (1 incomplete test ignored)")
            } else {
                format!("{rows_in} rows in · {rows_in} matched ({ignored} incomplete tests ignored)")
            };
            ctx.display("status", Value::str(status));
            return out([("matched", table.into_owned().into_value()), ("not_matched", empty.into_value())]);
        }

        let mut mask = vec![match_all; rows_in];
        for (rule_num, col_idx, col_name, op, val, val_hi) in active {
            if ctx.is_cancelled() {
                return Err(KernelError::cancelled("Cancelled"));
            }
            apply_rule(
                &table.columns()[col_idx],
                &col_name,
                rule_num,
                op,
                &val,
                &val_hi,
                ignore_case,
                match_all,
                &mut mask,
                ctx,
            )
            .map_err(|e| {
                if e == "Cancelled" { KernelError::cancelled("Cancelled") } else { KernelError::new(e) }
            })?;
        }

        let (matched, not_matched) = split_table(&table, &mask, ctx)?;
        let m_count = matched.height();
        let n_count = not_matched.height();
        let status = match ignored {
            0 => format!("{rows_in} rows in · {m_count} matched · {n_count} not matched"),
            1 => format!(
                "{rows_in} rows in · {m_count} matched · {n_count} not matched (1 incomplete test ignored)"
            ),
            k => format!(
                "{rows_in} rows in · {m_count} matched · {n_count} not matched ({k} incomplete tests ignored)"
            ),
        };
        ctx.display("status", Value::str(status));
        out([("matched", matched.into_value()), ("not_matched", not_matched.into_value())])
    }

    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(FilterHooks))
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    let mut e = entry::<FilterRows>("FilterRows");
    let facts = json!({"count": FILTER_INITIAL});
    let s = weave_stdlib::shape(&declaration("FilterRows"), &filter_structure(&facts))
        .expect("initial FilterRows shape builds");
    e.spec.inputs = s.inputs;
    e.spec.outputs = s.outputs;
    e.spec.params = s.params;
    e.spec.facts = Value::from_json(&facts);
    vec![e]
}
