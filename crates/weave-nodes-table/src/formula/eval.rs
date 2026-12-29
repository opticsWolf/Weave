// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Vectorized evaluator for the Calculate Column formula language.
//!
//! Works column-by-column over the active row selection so unused branches of
//! `if`, `coalesce`, and short-circuited `and`/`or` never evaluate (and never
//! raise runtime errors such as division by zero). Table columns are borrowed
//! without copying when evaluating over all rows, and constants stay scalar
//! wherever possible.

use std::cmp::Ordering;
use std::sync::Arc;

use weave_core::table::{
    Column, ColumnType, Table, civil, cmp_floats, days_from_civil, format_duration_ms, is_valid_date,
};
use weave_core::types::format_float;

use super::FormulaError;
use super::parser::{BinOp, UnaryOp};
use super::tokens::Span;
use super::types::{Builtin, ExprType, TExpr, TExprKind};

const CANCEL_MASK: usize = 0xFFFF;
const MS_PER_DAY: i64 = 86_400_000;
const MS_PER_DAY_I128: i128 = 86_400_000;
const MS_PER_HOUR_I128: i128 = 3_600_000;
const MS_PER_MIN_I128: i128 = 60_000;
const MS_PER_SEC_I128: i128 = 1_000;
/// Minimum and maximum valid `Column::Date` days (`0001-01-01` ..= `9999-12-31`).
const MIN_DATE_DAY: i64 = -719_162; // days_from_civil(1, 1, 1)
const MAX_DATE_DAY: i64 = 2_932_896; // days_from_civil(9999, 12, 31)
const MIN_DT_MS: i128 = MIN_DATE_DAY as i128 * MS_PER_DAY_I128;
const MAX_DT_MS: i128 = MAX_DATE_DAY as i128 * MS_PER_DAY_I128 + MS_PER_DAY_I128 - 1;

#[inline]
fn check_cancel(idx: usize, cancelled: &dyn Fn() -> bool, span: Span) -> Result<(), FormulaError> {
    if idx & CANCEL_MASK == 0 && cancelled() {
        return Err(FormulaError::new(span, "Calculation cancelled."));
    }
    Ok(())
}

#[derive(Clone, Debug)]
enum Scalar {
    Missing,
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(Arc<str>),
    Duration(i64),
}

impl Scalar {
    fn to_display_text(&self) -> Option<String> {
        match self {
            Scalar::Missing => None,
            Scalar::Int(i) => Some(i.to_string()),
            Scalar::Float(f) => Some(format_float(*f)),
            Scalar::Bool(b) => Some(if *b { "true" } else { "false" }.to_string()),
            Scalar::Str(s) => Some(s.to_string()),
            Scalar::Duration(ms) => Some(format_duration_ms(*ms)),
        }
    }

    fn materialize(&self, ty: ColumnType, n: usize) -> Column {
        match (self, ty) {
            (Scalar::Missing, t) => make_all_missing(t, n),
            (Scalar::Int(v), ColumnType::Int) => Column::Int(vec![Some(*v); n]),
            (Scalar::Int(v), ColumnType::Float) => Column::Float(vec![Some(*v as f64); n]),
            (Scalar::Float(v), ColumnType::Float) => Column::Float(vec![Some(*v); n]),
            (Scalar::Bool(v), ColumnType::Bool) => Column::Bool(vec![Some(*v); n]),
            (Scalar::Str(v), ColumnType::Str) => Column::Str(vec![Some(v.clone()); n]),
            (Scalar::Duration(v), ColumnType::Duration) => Column::Duration(vec![Some(*v); n]),
            _ => unreachable!("type-checked scalar materialization"),
        }
    }
}

enum Val<'a> {
    Scalar(Scalar),
    Borrowed(&'a Column),
    Owned(Column),
}

impl<'a> Val<'a> {
    fn as_col(&self) -> Option<&Column> {
        match self {
            Val::Borrowed(c) => Some(c),
            Val::Owned(c) => Some(c),
            Val::Scalar(_) => None,
        }
    }

    /// The type of the value, `None` for `missing`.
    fn column_type(&self) -> Option<ColumnType> {
        Some(match self {
            Val::Scalar(Scalar::Missing) => return None,
            Val::Scalar(Scalar::Int(_)) => ColumnType::Int,
            Val::Scalar(Scalar::Float(_)) => ColumnType::Float,
            Val::Scalar(Scalar::Bool(_)) => ColumnType::Bool,
            Val::Scalar(Scalar::Str(_)) => ColumnType::Str,
            Val::Scalar(Scalar::Duration(_)) => ColumnType::Duration,
            Val::Borrowed(c) => c.column_type(),
            Val::Owned(c) => c.column_type(),
        })
    }

    fn into_column(self, ty: ColumnType, n: usize) -> Column {
        let col = match self {
            Val::Scalar(s) => return s.materialize(ty, n),
            Val::Borrowed(c) => c.clone(),
            Val::Owned(c) => c,
        };
        if ty == ColumnType::Float
            && let Column::Int(xs) = col
        {
            return Column::Float(xs.into_iter().map(|x| x.map(|i| i as f64)).collect());
        }
        col
    }
}

#[derive(Clone, Copy)]
enum Mask<'a> {
    All(usize),
    Rows(&'a [usize]),
}

impl<'a> Mask<'a> {
    #[inline]
    fn len(self) -> usize {
        match self {
            Mask::All(n) => n,
            Mask::Rows(r) => r.len(),
        }
    }

    #[inline]
    fn is_empty(self) -> bool {
        self.len() == 0
    }

    #[inline]
    fn row_at(self, slot: usize) -> usize {
        match self {
            Mask::All(_) => slot,
            Mask::Rows(r) => r[slot],
        }
    }
}

struct Env<'a> {
    src: &'a str,
    table: &'a Table,
    cancelled: &'a dyn Fn() -> bool,
}

impl<'a> Env<'a> {
    fn col_or_slice(&self, expr: &TExpr) -> String {
        match &expr.kind {
            TExprKind::Col { name, .. } => format!("column \"{name}\""),
            _ => format!("\"{}\"", expr.span.slice(self.src)),
        }
    }

    fn div_zero_err(&self, right: &TExpr, row: usize) -> FormulaError {
        let label = self.col_or_slice(right);
        FormulaError::new(right.span, format!("Division by zero in {label} at row {}.", row + 1))
    }

    fn overflow_err(&self, expr: &TExpr, row: usize, what: &str) -> FormulaError {
        let label = self.col_or_slice(expr);
        FormulaError::new(expr.span, format!("Integer overflow {what} in {label} at row {}.", row + 1))
    }

    fn date_range_err(&self, span: Span, row: usize, detail: &str) -> FormulaError {
        FormulaError::new(span, format!("Date out of range ({detail}) at row {}.", row + 1))
    }
}

fn make_all_missing(ty: ColumnType, n: usize) -> Column {
    match ty {
        ColumnType::Int => Column::Int(vec![None; n]),
        ColumnType::Float => Column::Float(vec![None; n]),
        ColumnType::Bool => Column::Bool(vec![None; n]),
        ColumnType::Str => Column::Str(vec![None; n]),
        ColumnType::Date => Column::Date(vec![None; n]),
        ColumnType::Datetime => Column::Datetime(vec![None; n]),
        ColumnType::Duration => Column::Duration(vec![None; n]),
    }
}

pub fn eval(
    expr: &TExpr,
    out_type: ColumnType,
    src: &str,
    table: &Table,
    cancelled: &dyn Fn() -> bool,
) -> Result<Column, FormulaError> {
    let env = Env { src, table, cancelled };
    let n = table.height();
    let val = eval_expr(&env, expr, Mask::All(n))?;
    Ok(val.into_column(out_type, n))
}

fn gather_col(
    col: &Column,
    rows: &[usize],
    cancelled: &dyn Fn() -> bool,
    span: Span,
) -> Result<Column, FormulaError> {
    macro_rules! g {
        ($v:expr, $wrap:ident) => {{
            let mut out = Vec::with_capacity(rows.len());
            for (i, &r) in rows.iter().enumerate() {
                check_cancel(i, cancelled, span)?;
                out.push($v[r].clone());
            }
            Ok(Column::$wrap(out))
        }};
    }
    match col {
        Column::Int(v) => g!(v, Int),
        Column::Float(v) => g!(v, Float),
        Column::Bool(v) => g!(v, Bool),
        Column::Str(v) => g!(v, Str),
        Column::Date(v) => g!(v, Date),
        Column::Datetime(v) => g!(v, Datetime),
        Column::Duration(v) => g!(v, Duration),
    }
}

#[inline]
fn round_half_away_f64_to_i64(f: f64, span: Span, row: usize) -> Result<i64, FormulaError> {
    let r = f.round();
    if !r.is_finite() || r < (i64::MIN as f64) || r >= 9_223_372_036_854_775_808.0 {
        return Err(FormulaError::new(
            span,
            format!("Result {f} does not fit in a 64-bit integer at row {}.", row + 1),
        ));
    }
    Ok(r as i64)
}

#[inline]
fn checked_float_to_i64(f: f64, span: Span, row: usize) -> Result<i64, FormulaError> {
    if !f.is_finite() || f < (i64::MIN as f64) || f >= 9_223_372_036_854_775_808.0 {
        return Err(FormulaError::new(
            span,
            format!("Result {f} does not fit in a 64-bit integer at row {}.", row + 1),
        ));
    }
    Ok(f as i64)
}

#[inline]
fn exact_cmp_int_float(i: i64, f: f64) -> Option<Ordering> {
    if f.is_nan() {
        return None;
    }
    if f == f64::INFINITY {
        return Some(Ordering::Less);
    }
    if f == f64::NEG_INFINITY {
        return Some(Ordering::Greater);
    }
    if f >= 9_223_372_036_854_775_808.0 {
        return Some(Ordering::Less);
    }
    if f < (i64::MIN as f64) {
        return Some(Ordering::Greater);
    }
    let trunc = f.trunc();
    let ti = trunc as i64;
    match i.cmp(&ti) {
        Ordering::Equal => {
            if f > trunc {
                Some(Ordering::Less)
            } else if f < trunc {
                Some(Ordering::Greater)
            } else {
                Some(Ordering::Equal)
            }
        }
        ord => Some(ord),
    }
}

#[inline]
fn ord_matches(op: BinOp, ord: Ordering) -> bool {
    match op {
        BinOp::Eq => ord == Ordering::Equal,
        BinOp::NotEq => ord != Ordering::Equal,
        BinOp::Lt => ord == Ordering::Less,
        BinOp::LtEq => ord != Ordering::Greater,
        BinOp::Gt => ord == Ordering::Greater,
        BinOp::GtEq => ord != Ordering::Less,
        _ => unreachable!(),
    }
}

#[inline]
fn check_date_day(day: i128, span: Span, row: usize) -> Result<i32, FormulaError> {
    if !(MIN_DATE_DAY as i128..=MAX_DATE_DAY as i128).contains(&day) {
        return Err(FormulaError::new(
            span,
            format!(
                "Date is outside the valid calendar range (0001-01-01 to 9999-12-31) at row {}.",
                row + 1
            ),
        ));
    }
    Ok(day as i32)
}

#[inline]
fn check_dt_ms(ms: i128, span: Span, row: usize) -> Result<i64, FormulaError> {
    if !(MIN_DT_MS..=MAX_DT_MS).contains(&ms) {
        return Err(FormulaError::new(
            span,
            format!(
                "Date and time is outside the valid calendar range (0001-01-01 to 9999-12-31) at row {}.",
                row + 1
            ),
        ));
    }
    Ok(ms as i64)
}

#[inline]
fn check_dur_i128(ms: i128, span: Span, row: usize) -> Result<i64, FormulaError> {
    i64::try_from(ms).map_err(|_| {
        FormulaError::new(
            span,
            format!("Duration overflowed the 64-bit millisecond range at row {}.", row + 1),
        )
    })
}

fn eval_expr<'a>(env: &Env<'a>, expr: &TExpr, sel: Mask<'_>) -> Result<Val<'a>, FormulaError> {
    if sel.is_empty() {
        return Ok(Val::Scalar(Scalar::Missing));
    }
    let val = match &expr.kind {
        TExprKind::Unary { op, expr: inner } => {
            let v = eval_expr(env, inner, sel)?;
            eval_unary(env, *op, v, expr, sel)?
        }
        TExprKind::Binary { .. } => return eval_chain(env, expr, sel),
        TExprKind::Call { func: Builtin::If, args } => eval_if(env, args, expr, sel)?,
        TExprKind::Call { func: Builtin::Coalesce, args } => eval_coalesce(env, args, expr, sel)?,
        TExprKind::Call { func, args } => {
            let mut vals = Vec::with_capacity(args.len());
            for arg in args {
                vals.push(eval_expr(env, arg, sel)?);
            }
            eval_call(env, *func, vals.into_iter(), args, expr, sel)?
        }
        _ => eval_value(env, expr, sel)?,
    };
    Ok(fit(val, expr.ty))
}

/// `a + b + c` is `(a + b) + c`: go down the left side in a loop, then
/// calculate from the first value on.
fn eval_chain<'a>(env: &Env<'a>, expr: &TExpr, sel: Mask<'_>) -> Result<Val<'a>, FormulaError> {
    let mut steps = Vec::new();
    let mut first = expr;
    while let TExprKind::Binary { op, left, right } = &first.kind {
        steps.push((*op, left, right, first));
        first = left;
    }
    let mut acc = eval_expr(env, first, sel)?;
    for (op, left, right, whole) in steps.into_iter().rev() {
        let val = if matches!(op, BinOp::And | BinOp::Or) {
            eval_short_circuit(env, op, acc, right, whole, sel)?
        } else {
            let rv = eval_expr(env, right, sel)?;
            eval_binary(env, op, (left, acc), (right, rv), whole, sel)?
        };
        acc = fit(val, whole.ty);
    }
    Ok(acc)
}

/// Give *val* exactly the type the check promised: an Integer where `if` or
/// `coalesce` may also give a Float becomes a Float.
fn fit(val: Val<'_>, ty: ExprType) -> Val<'_> {
    let val = match val {
        Val::Scalar(Scalar::Int(i)) if ty == ExprType::Typed(ColumnType::Float) => {
            Val::Scalar(Scalar::Float(i as f64))
        }
        v @ (Val::Borrowed(Column::Int(_)) | Val::Owned(Column::Int(_)))
            if ty == ExprType::Typed(ColumnType::Float) =>
        {
            Val::Owned(v.into_column(ColumnType::Float, 0))
        }
        v => v,
    };
    debug_assert!(
        val.column_type().is_none_or(|t| ExprType::Typed(t) == ty),
        "the value is {:?}, the check said {ty:?}",
        val.column_type()
    );
    val
}

/// A constant, `missing` or a column.
fn eval_value<'a>(env: &Env<'a>, expr: &TExpr, sel: Mask<'_>) -> Result<Val<'a>, FormulaError> {
    Ok(match &expr.kind {
        TExprKind::Int(v) => Val::Scalar(Scalar::Int(*v)),
        TExprKind::Float(v) => Val::Scalar(Scalar::Float(*v)),
        TExprKind::Bool(v) => Val::Scalar(Scalar::Bool(*v)),
        TExprKind::Str(s) => Val::Scalar(Scalar::Str(Arc::from(s.as_str()))),
        TExprKind::Missing => Val::Scalar(Scalar::Missing),
        TExprKind::Col { index, .. } => {
            let col = env.table.columns()[*index].as_ref();
            match sel {
                Mask::All(_) => Val::Borrowed(col),
                Mask::Rows(rows) => Val::Owned(gather_col(col, rows, env.cancelled, expr.span)?),
            }
        }
        TExprKind::Unary { .. } | TExprKind::Binary { .. } | TExprKind::Call { .. } => {
            unreachable!("not a plain value")
        }
    })
}

fn eval_unary<'a>(
    env: &Env<'a>,
    op: UnaryOp,
    val: Val<'a>,
    whole: &TExpr,
    sel: Mask<'_>,
) -> Result<Val<'a>, FormulaError> {
    let n = sel.len();
    match (op, val) {
        (_, Val::Scalar(Scalar::Missing)) => Ok(Val::Scalar(Scalar::Missing)),
        (UnaryOp::Neg, Val::Scalar(Scalar::Int(i))) => i
            .checked_neg()
            .map(|r| Val::Scalar(Scalar::Int(r)))
            .ok_or_else(|| env.overflow_err(whole, sel.row_at(0), "negating value")),
        (UnaryOp::Neg, Val::Scalar(Scalar::Float(f))) => Ok(Val::Scalar(Scalar::Float(-f))),
        (UnaryOp::Neg, Val::Scalar(Scalar::Duration(d))) => d
            .checked_neg()
            .map(|r| Val::Scalar(Scalar::Duration(r)))
            .ok_or_else(|| env.overflow_err(whole, sel.row_at(0), "negating duration")),
        (UnaryOp::Not, Val::Scalar(Scalar::Bool(b))) => Ok(Val::Scalar(Scalar::Bool(!b))),
        (UnaryOp::Neg, v) => match v.as_col().expect("col") {
            Column::Int(xs) => {
                let mut out = Vec::with_capacity(n);
                for (i, &x) in xs.iter().enumerate() {
                    check_cancel(i, env.cancelled, whole.span)?;
                    match x {
                        None => out.push(None),
                        Some(a) => out.push(Some(
                            a.checked_neg()
                                .ok_or_else(|| env.overflow_err(whole, sel.row_at(i), "negating value"))?,
                        )),
                    }
                }
                Ok(Val::Owned(Column::Int(out)))
            }
            Column::Float(xs) => {
                let mut out = Vec::with_capacity(n);
                for (i, &x) in xs.iter().enumerate() {
                    check_cancel(i, env.cancelled, whole.span)?;
                    out.push(x.map(|a| -a));
                }
                Ok(Val::Owned(Column::Float(out)))
            }
            Column::Duration(xs) => {
                let mut out = Vec::with_capacity(n);
                for (i, &x) in xs.iter().enumerate() {
                    check_cancel(i, env.cancelled, whole.span)?;
                    match x {
                        None => out.push(None),
                        Some(a) => out
                            .push(Some(a.checked_neg().ok_or_else(|| {
                                env.overflow_err(whole, sel.row_at(i), "negating duration")
                            })?)),
                    }
                }
                Ok(Val::Owned(Column::Duration(out)))
            }
            _ => unreachable!("type-checked unary neg"),
        },
        (UnaryOp::Not, v) => match v.as_col().expect("col") {
            Column::Bool(xs) => {
                let mut out = Vec::with_capacity(n);
                for (i, &x) in xs.iter().enumerate() {
                    check_cancel(i, env.cancelled, whole.span)?;
                    out.push(x.map(|b| !b));
                }
                Ok(Val::Owned(Column::Bool(out)))
            }
            _ => unreachable!("type-checked unary not"),
        },
    }
}

fn eval_short_circuit<'a>(
    env: &Env<'a>,
    op: BinOp,
    lv: Val<'a>,
    right: &TExpr,
    whole: &TExpr,
    sel: Mask<'_>,
) -> Result<Val<'a>, FormulaError> {
    let short_val = op == BinOp::Or; // true short-circuits `or`, false short-circuits `and`
    let n = sel.len();

    match lv {
        Val::Scalar(Scalar::Bool(b)) if b == short_val => Ok(Val::Scalar(Scalar::Bool(short_val))),
        Val::Scalar(Scalar::Bool(_)) => eval_expr(env, right, sel),
        Val::Scalar(Scalar::Missing) => {
            let rv = eval_expr(env, right, sel)?;
            match rv {
                Val::Scalar(Scalar::Bool(b)) if b == short_val => Ok(Val::Scalar(Scalar::Bool(short_val))),
                Val::Scalar(_) => Ok(Val::Scalar(Scalar::Missing)),
                other => {
                    let Column::Bool(rs) = other.as_col().expect("bool col") else { unreachable!() };
                    let mut out = Vec::with_capacity(n);
                    for (i, &r) in rs.iter().enumerate() {
                        check_cancel(i, env.cancelled, whole.span)?;
                        out.push(if r == Some(short_val) { Some(short_val) } else { None });
                    }
                    Ok(Val::Owned(Column::Bool(out)))
                }
            }
        }
        other => {
            let Column::Bool(ls) = other.as_col().expect("bool col") else { unreachable!() };
            let mut need_slots = Vec::new();
            let mut need_rows = Vec::new();
            for (i, &l) in ls.iter().enumerate() {
                check_cancel(i, env.cancelled, whole.span)?;
                if l != Some(short_val) {
                    need_slots.push(i);
                    need_rows.push(sel.row_at(i));
                }
            }
            if need_rows.is_empty() {
                return Ok(Val::Owned(Column::Bool(vec![Some(short_val); n])));
            }
            let rv = eval_expr(env, right, Mask::Rows(&need_rows))?;
            let mut out = vec![Some(short_val); n];
            match rv {
                Val::Scalar(Scalar::Bool(rb)) => {
                    for &slot in &need_slots {
                        out[slot] = if rb == short_val { Some(short_val) } else { ls[slot] };
                    }
                }
                Val::Scalar(Scalar::Missing) => {
                    for &slot in &need_slots {
                        out[slot] = None;
                    }
                }
                r_col => {
                    let Column::Bool(rs) = r_col.as_col().expect("bool col") else { unreachable!() };
                    for (k, &slot) in need_slots.iter().enumerate() {
                        out[slot] = match (ls[slot], rs[k]) {
                            (Some(a), _) if a == short_val => Some(short_val),
                            (_, Some(b)) if b == short_val => Some(short_val),
                            (Some(a), Some(b)) => Some(if op == BinOp::Or { a || b } else { a && b }),
                            _ => None,
                        };
                    }
                }
            }
            Ok(Val::Owned(Column::Bool(out)))
        }
    }
}

fn eval_binary<'a>(
    env: &Env<'a>,
    op: BinOp,
    (left, lv): (&TExpr, Val<'a>),
    (right, rv): (&TExpr, Val<'a>),
    whole: &TExpr,
    sel: Mask<'_>,
) -> Result<Val<'a>, FormulaError> {
    let n = sel.len();

    if matches!(lv, Val::Scalar(Scalar::Missing)) || matches!(rv, Val::Scalar(Scalar::Missing)) {
        return Ok(Val::Scalar(Scalar::Missing));
    }

    if matches!(op, BinOp::Eq | BinOp::NotEq | BinOp::Lt | BinOp::LtEq | BinOp::Gt | BinOp::GtEq) {
        return eval_cmp(env, op, &lv, &rv, whole.span, n);
    }

    match (op, left.ty, right.ty) {
        (
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Rem,
            ExprType::Typed(ColumnType::Int),
            ExprType::Typed(ColumnType::Int),
        ) => eval_int_arith(env, op, &lv, &rv, right, whole, sel),
        (
            BinOp::Div,
            ExprType::Typed(ColumnType::Int | ColumnType::Float),
            ExprType::Typed(ColumnType::Int | ColumnType::Float),
        )
        | (
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Rem,
            ExprType::Typed(ColumnType::Int | ColumnType::Float),
            ExprType::Typed(ColumnType::Int | ColumnType::Float),
        ) => eval_float_arith(env, op, &lv, &rv, right, whole.span, sel),
        _ => eval_temporal_arith(env, whole, &lv, &rv, sel),
    }
}

/// Helper to read element `i` from an `Int`/`Float` column or scalar.
#[inline]
fn get_opt_i64(v: &Val<'_>, i: usize) -> Option<i64> {
    match v {
        Val::Scalar(Scalar::Int(x)) => Some(*x),
        Val::Scalar(Scalar::Missing) => None,
        Val::Borrowed(Column::Int(xs)) | Val::Owned(Column::Int(xs)) => xs[i],
        _ => unreachable!("expected int"),
    }
}

#[inline]
fn get_opt_f64(v: &Val<'_>, i: usize) -> Option<f64> {
    match v {
        Val::Scalar(Scalar::Float(x)) => Some(*x),
        Val::Scalar(Scalar::Int(x)) => Some(*x as f64),
        Val::Scalar(Scalar::Missing) => None,
        Val::Borrowed(Column::Float(xs)) | Val::Owned(Column::Float(xs)) => xs[i],
        Val::Borrowed(Column::Int(xs)) | Val::Owned(Column::Int(xs)) => xs[i].map(|x| x as f64),
        _ => unreachable!("expected numeric"),
    }
}

#[inline]
fn get_opt_i32(v: &Val<'_>, i: usize) -> Option<i32> {
    match v {
        Val::Scalar(Scalar::Missing) => None,
        Val::Borrowed(Column::Date(xs)) | Val::Owned(Column::Date(xs)) => xs[i],
        _ => unreachable!("expected date"),
    }
}

#[inline]
fn get_opt_i64_temporal(v: &Val<'_>, i: usize) -> Option<i64> {
    match v {
        Val::Scalar(Scalar::Duration(x)) => Some(*x),
        Val::Scalar(Scalar::Missing) => None,
        Val::Borrowed(Column::Datetime(xs) | Column::Duration(xs))
        | Val::Owned(Column::Datetime(xs) | Column::Duration(xs)) => xs[i],
        _ => unreachable!("expected datetime/duration"),
    }
}

fn eval_int_arith<'a>(
    env: &Env<'a>,
    op: BinOp,
    lv: &Val<'_>,
    rv: &Val<'_>,
    right: &TExpr,
    whole: &TExpr,
    sel: Mask<'_>,
) -> Result<Val<'a>, FormulaError> {
    let n = sel.len();
    let calc = |a: i64, b: i64, row: usize| -> Result<i64, FormulaError> {
        match op {
            BinOp::Add => a.checked_add(b).ok_or_else(|| env.overflow_err(whole, row, "in +")),
            BinOp::Sub => a.checked_sub(b).ok_or_else(|| env.overflow_err(whole, row, "in -")),
            BinOp::Mul => a.checked_mul(b).ok_or_else(|| env.overflow_err(whole, row, "in *")),
            BinOp::Rem => {
                if b == 0 {
                    return Err(env.div_zero_err(right, row));
                }
                a.checked_rem(b).ok_or_else(|| env.overflow_err(whole, row, "in %"))
            }
            _ => unreachable!(),
        }
    };

    if let (Val::Scalar(Scalar::Int(a)), Val::Scalar(Scalar::Int(b))) = (lv, rv) {
        return Ok(Val::Scalar(Scalar::Int(calc(*a, *b, sel.row_at(0))?)));
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        check_cancel(i, env.cancelled, whole.span)?;
        match (get_opt_i64(lv, i), get_opt_i64(rv, i)) {
            (Some(a), Some(b)) => out.push(Some(calc(a, b, sel.row_at(i))?)),
            _ => out.push(None),
        }
    }
    Ok(Val::Owned(Column::Int(out)))
}

fn eval_float_arith<'a>(
    env: &Env<'a>,
    op: BinOp,
    lv: &Val<'_>,
    rv: &Val<'_>,
    right: &TExpr,
    span: Span,
    sel: Mask<'_>,
) -> Result<Val<'a>, FormulaError> {
    let n = sel.len();
    let calc = |a: f64, b: f64, row: usize| -> Result<f64, FormulaError> {
        match op {
            BinOp::Add => Ok(a + b),
            BinOp::Sub => Ok(a - b),
            BinOp::Mul => Ok(a * b),
            BinOp::Div => {
                if b == 0.0 {
                    return Err(env.div_zero_err(right, row));
                }
                Ok(a / b)
            }
            BinOp::Rem => {
                if b == 0.0 {
                    return Err(env.div_zero_err(right, row));
                }
                Ok(a % b)
            }
            _ => unreachable!(),
        }
    };

    // Fast path for scalar-scalar.
    if let (Val::Scalar(ls), Val::Scalar(rs)) = (lv, rv) {
        let a = match ls {
            Scalar::Float(f) => *f,
            Scalar::Int(i) => *i as f64,
            _ => unreachable!(),
        };
        let b = match rs {
            Scalar::Float(f) => *f,
            Scalar::Int(i) => *i as f64,
            _ => unreachable!(),
        };
        return Ok(Val::Scalar(Scalar::Float(calc(a, b, sel.row_at(0))?)));
    }

    // Tight fast path for common `col * scalar` without per-row match.
    if op == BinOp::Mul
        && let (
            Val::Borrowed(Column::Float(xs)) | Val::Owned(Column::Float(xs)),
            Val::Scalar(Scalar::Float(k)),
        ) = (lv, rv)
    {
        let k = *k;
        let mut out = Vec::with_capacity(n);
        for (i, &x) in xs.iter().enumerate() {
            check_cancel(i, env.cancelled, span)?;
            out.push(x.map(|a| a * k));
        }
        return Ok(Val::Owned(Column::Float(out)));
    }

    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        check_cancel(i, env.cancelled, span)?;
        match (get_opt_f64(lv, i), get_opt_f64(rv, i)) {
            (Some(a), Some(b)) => out.push(Some(calc(a, b, sel.row_at(i))?)),
            _ => out.push(None),
        }
    }
    Ok(Val::Owned(Column::Float(out)))
}

fn eval_temporal_arith<'a>(
    env: &Env<'a>,
    whole: &TExpr,
    lv: &Val<'_>,
    rv: &Val<'_>,
    sel: Mask<'_>,
) -> Result<Val<'a>, FormulaError> {
    use ColumnType::*;
    use ExprType::Typed;
    let TExprKind::Binary { op, left, right } = &whole.kind else { unreachable!("binary expr") };
    let op = *op;
    let n = sel.len();

    match (op, left.ty, right.ty) {
        // Duration + / - Duration -> Duration
        (BinOp::Add | BinOp::Sub, Typed(Duration), Typed(Duration)) => {
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                check_cancel(i, env.cancelled, whole.span)?;
                match (get_opt_i64_temporal(lv, i), get_opt_i64_temporal(rv, i)) {
                    (Some(a), Some(b)) => {
                        let res = if op == BinOp::Add {
                            i128::from(a) + i128::from(b)
                        } else {
                            i128::from(a) - i128::from(b)
                        };
                        out.push(Some(check_dur_i128(res, whole.span, sel.row_at(i))?));
                    }
                    _ => out.push(None),
                }
            }
            Ok(Val::Owned(Column::Duration(out)))
        }
        // Date - Date -> Duration
        (BinOp::Sub, Typed(Date), Typed(Date)) => {
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                check_cancel(i, env.cancelled, whole.span)?;
                match (get_opt_i32(lv, i), get_opt_i32(rv, i)) {
                    (Some(a), Some(b)) => {
                        let diff = (i128::from(a) - i128::from(b)) * MS_PER_DAY_I128;
                        out.push(Some(check_dur_i128(diff, whole.span, sel.row_at(i))?));
                    }
                    _ => out.push(None),
                }
            }
            Ok(Val::Owned(Column::Duration(out)))
        }
        // Datetime - Datetime -> Duration
        (BinOp::Sub, Typed(Datetime), Typed(Datetime)) => {
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                check_cancel(i, env.cancelled, whole.span)?;
                match (get_opt_i64_temporal(lv, i), get_opt_i64_temporal(rv, i)) {
                    (Some(a), Some(b)) => {
                        let diff = i128::from(a) - i128::from(b);
                        out.push(Some(check_dur_i128(diff, whole.span, sel.row_at(i))?));
                    }
                    _ => out.push(None),
                }
            }
            Ok(Val::Owned(Column::Duration(out)))
        }
        // Date ± days -> Date; Date ± other Duration -> Datetime
        (BinOp::Add | BinOp::Sub, Typed(Date), Typed(Duration))
        | (BinOp::Add, Typed(Duration), Typed(Date)) => {
            let date_is_left = left.ty == Typed(Date);
            let stay_date = whole.ty == Typed(Date);
            if stay_date {
                let mut out = Vec::with_capacity(n);
                for i in 0..n {
                    check_cancel(i, env.cancelled, whole.span)?;
                    let (d, dur) = if date_is_left {
                        (get_opt_i32(lv, i), get_opt_i64_temporal(rv, i))
                    } else {
                        (get_opt_i32(rv, i), get_opt_i64_temporal(lv, i))
                    };
                    match (d, dur) {
                        (Some(day), Some(ms)) => {
                            let dd = i128::from(ms) / MS_PER_DAY_I128;
                            let next =
                                if op == BinOp::Add { i128::from(day) + dd } else { i128::from(day) - dd };
                            out.push(Some(check_date_day(next, whole.span, sel.row_at(i))?));
                        }
                        _ => out.push(None),
                    }
                }
                Ok(Val::Owned(Column::Date(out)))
            } else {
                let mut out = Vec::with_capacity(n);
                for i in 0..n {
                    check_cancel(i, env.cancelled, whole.span)?;
                    let (d, dur) = if date_is_left {
                        (get_opt_i32(lv, i), get_opt_i64_temporal(rv, i))
                    } else {
                        (get_opt_i32(rv, i), get_opt_i64_temporal(lv, i))
                    };
                    match (d, dur) {
                        (Some(day), Some(ms)) => {
                            let base = i128::from(day) * MS_PER_DAY_I128;
                            let next =
                                if op == BinOp::Add { base + i128::from(ms) } else { base - i128::from(ms) };
                            out.push(Some(check_dt_ms(next, whole.span, sel.row_at(i))?));
                        }
                        _ => out.push(None),
                    }
                }
                Ok(Val::Owned(Column::Datetime(out)))
            }
        }
        // Datetime ± Duration -> Datetime
        (BinOp::Add | BinOp::Sub, Typed(Datetime), Typed(Duration))
        | (BinOp::Add, Typed(Duration), Typed(Datetime)) => {
            let dt_is_left = left.ty == Typed(Datetime);
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                check_cancel(i, env.cancelled, whole.span)?;
                let (dt, dur) = if dt_is_left {
                    (get_opt_i64_temporal(lv, i), get_opt_i64_temporal(rv, i))
                } else {
                    (get_opt_i64_temporal(rv, i), get_opt_i64_temporal(lv, i))
                };
                match (dt, dur) {
                    (Some(ms), Some(d)) => {
                        let next = if op == BinOp::Add {
                            i128::from(ms) + i128::from(d)
                        } else {
                            i128::from(ms) - i128::from(d)
                        };
                        out.push(Some(check_dt_ms(next, whole.span, sel.row_at(i))?));
                    }
                    _ => out.push(None),
                }
            }
            Ok(Val::Owned(Column::Datetime(out)))
        }
        // Duration * Int/Float -> Duration
        (BinOp::Mul, Typed(Duration), Typed(Int)) | (BinOp::Mul, Typed(Int), Typed(Duration)) => {
            let dur_is_left = left.ty == Typed(Duration);
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                check_cancel(i, env.cancelled, whole.span)?;
                let (dur, k) = if dur_is_left {
                    (get_opt_i64_temporal(lv, i), get_opt_i64(rv, i))
                } else {
                    (get_opt_i64_temporal(rv, i), get_opt_i64(lv, i))
                };
                match (dur, k) {
                    (Some(d), Some(factor)) => {
                        let res = i128::from(d) * i128::from(factor);
                        out.push(Some(check_dur_i128(res, whole.span, sel.row_at(i))?));
                    }
                    _ => out.push(None),
                }
            }
            Ok(Val::Owned(Column::Duration(out)))
        }
        (BinOp::Mul, Typed(Duration), Typed(Float)) | (BinOp::Mul, Typed(Float), Typed(Duration)) => {
            let dur_is_left = left.ty == Typed(Duration);
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                check_cancel(i, env.cancelled, whole.span)?;
                let (dur, k) = if dur_is_left {
                    (get_opt_i64_temporal(lv, i), get_opt_f64(rv, i))
                } else {
                    (get_opt_i64_temporal(rv, i), get_opt_f64(lv, i))
                };
                match (dur, k) {
                    (Some(d), Some(factor)) => {
                        let prod = d as f64 * factor;
                        out.push(Some(round_half_away_f64_to_i64(prod, whole.span, sel.row_at(i))?));
                    }
                    _ => out.push(None),
                }
            }
            Ok(Val::Owned(Column::Duration(out)))
        }
        // Duration / Int/Float -> Duration
        (BinOp::Div, Typed(Duration), Typed(Int | Float)) => {
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                check_cancel(i, env.cancelled, whole.span)?;
                match (get_opt_i64_temporal(lv, i), get_opt_f64(rv, i)) {
                    (Some(d), Some(div)) => {
                        if div == 0.0 {
                            return Err(env.div_zero_err(right, sel.row_at(i)));
                        }
                        let q = d as f64 / div;
                        out.push(Some(round_half_away_f64_to_i64(q, whole.span, sel.row_at(i))?));
                    }
                    _ => out.push(None),
                }
            }
            Ok(Val::Owned(Column::Duration(out)))
        }
        // Duration / Duration -> Float
        (BinOp::Div, Typed(Duration), Typed(Duration)) => {
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                check_cancel(i, env.cancelled, whole.span)?;
                match (get_opt_i64_temporal(lv, i), get_opt_i64_temporal(rv, i)) {
                    (Some(a), Some(b)) => {
                        if b == 0 {
                            return Err(env.div_zero_err(right, sel.row_at(i)));
                        }
                        out.push(Some(a as f64 / b as f64));
                    }
                    _ => out.push(None),
                }
            }
            Ok(Val::Owned(Column::Float(out)))
        }
        _ => unreachable!("type-checked temporal arithmetic"),
    }
}

fn eval_cmp<'a>(
    env: &Env<'a>,
    op: BinOp,
    lv: &Val<'_>,
    rv: &Val<'_>,
    span: Span,
    n: usize,
) -> Result<Val<'a>, FormulaError> {
    let mut out = Vec::with_capacity(n);

    let (Some(lt), Some(rt)) = (lv.column_type(), rv.column_type()) else {
        return Ok(Val::Scalar(Scalar::Missing));
    };

    match (lt, rt) {
        (ColumnType::Int, ColumnType::Int) => {
            for i in 0..n {
                check_cancel(i, env.cancelled, span)?;
                out.push(match (get_opt_i64(lv, i), get_opt_i64(rv, i)) {
                    (Some(a), Some(b)) => Some(ord_matches(op, a.cmp(&b))),
                    _ => None,
                });
            }
        }
        (ColumnType::Float, ColumnType::Float) => {
            for i in 0..n {
                check_cancel(i, env.cancelled, span)?;
                out.push(match (get_opt_f64(lv, i), get_opt_f64(rv, i)) {
                    (Some(a), Some(b)) => {
                        if a.is_nan() || b.is_nan() {
                            Some(false)
                        } else if a == 0.0 && b == 0.0 {
                            Some(ord_matches(op, Ordering::Equal))
                        } else {
                            Some(ord_matches(op, a.partial_cmp(&b).unwrap_or(Ordering::Equal)))
                        }
                    }
                    _ => None,
                });
            }
        }
        (ColumnType::Int, ColumnType::Float) => {
            for i in 0..n {
                check_cancel(i, env.cancelled, span)?;
                out.push(match (get_opt_i64(lv, i), get_opt_f64(rv, i)) {
                    (Some(a), Some(b)) => Some(exact_cmp_int_float(a, b).is_some_and(|o| ord_matches(op, o))),
                    _ => None,
                });
            }
        }
        (ColumnType::Float, ColumnType::Int) => {
            for i in 0..n {
                check_cancel(i, env.cancelled, span)?;
                out.push(match (get_opt_f64(lv, i), get_opt_i64(rv, i)) {
                    (Some(a), Some(b)) => {
                        Some(exact_cmp_int_float(b, a).is_some_and(|o| ord_matches(op, o.reverse())))
                    }
                    _ => None,
                });
            }
        }
        (ColumnType::Bool, ColumnType::Bool) => {
            let get = |v: &Val<'_>, i: usize| match v {
                Val::Scalar(Scalar::Bool(b)) => Some(*b),
                Val::Borrowed(Column::Bool(xs)) | Val::Owned(Column::Bool(xs)) => xs[i],
                _ => None,
            };
            for i in 0..n {
                check_cancel(i, env.cancelled, span)?;
                out.push(match (get(lv, i), get(rv, i)) {
                    (Some(a), Some(b)) => Some(ord_matches(op, a.cmp(&b))),
                    _ => None,
                });
            }
        }
        (ColumnType::Str, ColumnType::Str) => {
            for i in 0..n {
                check_cancel(i, env.cancelled, span)?;
                out.push(match (eval_opt_str(lv, i), eval_opt_str(rv, i)) {
                    (Some(a), Some(b)) => Some(ord_matches(op, a.cmp(b))),
                    _ => None,
                });
            }
        }
        (ColumnType::Date, ColumnType::Date) => {
            for i in 0..n {
                check_cancel(i, env.cancelled, span)?;
                out.push(match (get_opt_i32(lv, i), get_opt_i32(rv, i)) {
                    (Some(a), Some(b)) => Some(ord_matches(op, a.cmp(&b))),
                    _ => None,
                });
            }
        }
        (ColumnType::Datetime, ColumnType::Datetime) | (ColumnType::Duration, ColumnType::Duration) => {
            for i in 0..n {
                check_cancel(i, env.cancelled, span)?;
                out.push(match (get_opt_i64_temporal(lv, i), get_opt_i64_temporal(rv, i)) {
                    (Some(a), Some(b)) => Some(ord_matches(op, a.cmp(&b))),
                    _ => None,
                });
            }
        }
        _ => unreachable!("type-checked comparison"),
    }
    Ok(Val::Owned(Column::Bool(out)))
}

fn eval_cell_as_text(v: &Val<'_>, i: usize) -> Option<String> {
    match v {
        Val::Scalar(s) => s.to_display_text(),
        Val::Borrowed(c) => c.text(i),
        Val::Owned(c) => c.text(i),
    }
}

fn eval_opt_str<'r>(v: &'r Val<'_>, i: usize) -> Option<&'r str> {
    match v {
        Val::Scalar(Scalar::Str(s)) => Some(s.as_ref()),
        Val::Scalar(Scalar::Missing) => None,
        Val::Borrowed(Column::Str(xs)) | Val::Owned(Column::Str(xs)) => xs[i].as_deref(),
        _ => unreachable!("expected str"),
    }
}

fn write_slot(dst: &mut Column, slot: usize, src: &Val<'_>, src_idx: usize) {
    match (dst, src) {
        (_, Val::Scalar(Scalar::Missing)) => {}
        (Column::Int(d), Val::Scalar(Scalar::Int(v))) => d[slot] = Some(*v),
        (Column::Int(d), Val::Borrowed(Column::Int(s)) | Val::Owned(Column::Int(s))) => d[slot] = s[src_idx],
        (Column::Float(d), Val::Scalar(Scalar::Float(v))) => d[slot] = Some(*v),
        (Column::Float(d), Val::Scalar(Scalar::Int(v))) => d[slot] = Some(*v as f64),
        (Column::Float(d), Val::Borrowed(Column::Float(s)) | Val::Owned(Column::Float(s))) => {
            d[slot] = s[src_idx]
        }
        (Column::Float(d), Val::Borrowed(Column::Int(s)) | Val::Owned(Column::Int(s))) => {
            d[slot] = s[src_idx].map(|x| x as f64);
        }
        (Column::Bool(d), Val::Scalar(Scalar::Bool(v))) => d[slot] = Some(*v),
        (Column::Bool(d), Val::Borrowed(Column::Bool(s)) | Val::Owned(Column::Bool(s))) => {
            d[slot] = s[src_idx]
        }
        (Column::Str(d), Val::Scalar(Scalar::Str(v))) => d[slot] = Some(v.clone()),
        (Column::Str(d), Val::Borrowed(Column::Str(s)) | Val::Owned(Column::Str(s))) => {
            d[slot] = s[src_idx].clone()
        }
        (Column::Date(d), Val::Borrowed(Column::Date(s)) | Val::Owned(Column::Date(s))) => {
            d[slot] = s[src_idx]
        }
        (Column::Datetime(d), Val::Borrowed(Column::Datetime(s)) | Val::Owned(Column::Datetime(s))) => {
            d[slot] = s[src_idx];
        }
        (Column::Duration(d), Val::Scalar(Scalar::Duration(v))) => d[slot] = Some(*v),
        (Column::Duration(d), Val::Borrowed(Column::Duration(s)) | Val::Owned(Column::Duration(s))) => {
            d[slot] = s[src_idx];
        }
        _ => unreachable!("type-checked scatter"),
    }
}

fn next_arg<'a>(vals: &mut std::vec::IntoIter<Val<'a>>) -> Val<'a> {
    vals.next().expect("the check counted the arguments")
}

fn eval_if<'a>(env: &Env<'a>, args: &[TExpr], whole: &TExpr, sel: Mask<'_>) -> Result<Val<'a>, FormulaError> {
    let n = sel.len();
    let out_ty = match whole.ty {
        ExprType::Typed(t) => Some(t),
        ExprType::Missing => None,
    };
    let cond = eval_expr(env, &args[0], sel)?;
    match cond {
        Val::Scalar(Scalar::Bool(true)) => eval_expr(env, &args[1], sel),
        Val::Scalar(Scalar::Bool(false)) => eval_expr(env, &args[2], sel),
        Val::Scalar(Scalar::Missing) => Ok(Val::Scalar(Scalar::Missing)),
        c_val => {
            let Column::Bool(cs) = c_val.as_col().expect("bool col") else { unreachable!() };
            let mut then_slots = Vec::new();
            let mut then_rows = Vec::new();
            let mut else_slots = Vec::new();
            let mut else_rows = Vec::new();
            for (i, &c) in cs.iter().enumerate() {
                check_cancel(i, env.cancelled, whole.span)?;
                match c {
                    Some(true) => {
                        then_slots.push(i);
                        then_rows.push(sel.row_at(i));
                    }
                    Some(false) => {
                        else_slots.push(i);
                        else_rows.push(sel.row_at(i));
                    }
                    None => {}
                }
            }
            let Some(ty) = out_ty else {
                return Ok(Val::Scalar(Scalar::Missing));
            };
            let mut out = make_all_missing(ty, n);
            if !then_rows.is_empty() {
                let tv = eval_expr(env, &args[1], Mask::Rows(&then_rows))?;
                for (k, &slot) in then_slots.iter().enumerate() {
                    write_slot(&mut out, slot, &tv, k);
                }
            }
            if !else_rows.is_empty() {
                let ev = eval_expr(env, &args[2], Mask::Rows(&else_rows))?;
                for (k, &slot) in else_slots.iter().enumerate() {
                    write_slot(&mut out, slot, &ev, k);
                }
            }
            Ok(Val::Owned(out))
        }
    }
}

fn eval_coalesce<'a>(
    env: &Env<'a>,
    args: &[TExpr],
    whole: &TExpr,
    sel: Mask<'_>,
) -> Result<Val<'a>, FormulaError> {
    let n = sel.len();
    let out_ty = match whole.ty {
        ExprType::Typed(t) => Some(t),
        ExprType::Missing => None,
    };
    let Some(ty) = out_ty else {
        return Ok(Val::Scalar(Scalar::Missing));
    };
    let first = eval_expr(env, &args[0], sel)?;
    if args.len() == 1 {
        return Ok(first);
    }
    if let Val::Scalar(ref s) = first
        && !matches!(s, Scalar::Missing)
    {
        return Ok(first);
    }
    let mut out = first.into_column(ty, n);
    for arg in &args[1..] {
        let mut miss_slots = Vec::new();
        let mut miss_rows = Vec::new();
        for i in 0..n {
            check_cancel(i, env.cancelled, whole.span)?;
            if out.is_null(i) {
                miss_slots.push(i);
                miss_rows.push(sel.row_at(i));
            }
        }
        if miss_rows.is_empty() {
            break;
        }
        let next_val = eval_expr(env, arg, Mask::Rows(&miss_rows))?;
        for (k, &slot) in miss_slots.iter().enumerate() {
            write_slot(&mut out, slot, &next_val, k);
        }
    }
    Ok(Val::Owned(out))
}

fn eval_call<'a>(
    env: &Env<'a>,
    func: Builtin,
    mut vals: std::vec::IntoIter<Val<'a>>,
    args: &[TExpr],
    whole: &TExpr,
    sel: Mask<'_>,
) -> Result<Val<'a>, FormulaError> {
    let n = sel.len();
    let out_ty = match whole.ty {
        ExprType::Typed(t) => Some(t),
        ExprType::Missing => None,
    };

    match func {
        Builtin::If | Builtin::Coalesce => unreachable!("calculated branch by branch"),
        Builtin::IsMissing => {
            let v = next_arg(&mut vals);
            match v {
                Val::Scalar(Scalar::Missing) => Ok(Val::Scalar(Scalar::Bool(true))),
                Val::Scalar(_) => Ok(Val::Scalar(Scalar::Bool(false))),
                other => {
                    let c = other.as_col().expect("col");
                    let mut out = Vec::with_capacity(n);
                    for i in 0..n {
                        check_cancel(i, env.cancelled, whole.span)?;
                        out.push(Some(c.is_null(i)));
                    }
                    Ok(Val::Owned(Column::Bool(out)))
                }
            }
        }
        Builtin::IsNan => {
            let v = next_arg(&mut vals);
            match v {
                Val::Scalar(Scalar::Float(f)) => Ok(Val::Scalar(Scalar::Bool(f.is_nan()))),
                Val::Scalar(Scalar::Missing) => Ok(Val::Scalar(Scalar::Bool(false))),
                other => {
                    let Column::Float(fs) = other.as_col().expect("float col") else { unreachable!() };
                    let mut out = Vec::with_capacity(n);
                    for (i, &f) in fs.iter().enumerate() {
                        check_cancel(i, env.cancelled, whole.span)?;
                        out.push(Some(f.is_some_and(f64::is_nan)));
                    }
                    Ok(Val::Owned(Column::Bool(out)))
                }
            }
        }
        Builtin::Abs => {
            let v = next_arg(&mut vals);
            match v {
                Val::Scalar(Scalar::Missing) => Ok(Val::Scalar(Scalar::Missing)),
                Val::Scalar(Scalar::Int(i)) => i
                    .checked_abs()
                    .map(|r| Val::Scalar(Scalar::Int(r)))
                    .ok_or_else(|| env.overflow_err(whole, sel.row_at(0), "in abs")),
                Val::Scalar(Scalar::Float(f)) => Ok(Val::Scalar(Scalar::Float(f.abs()))),
                Val::Scalar(Scalar::Duration(d)) => d
                    .checked_abs()
                    .map(|r| Val::Scalar(Scalar::Duration(r)))
                    .ok_or_else(|| env.overflow_err(whole, sel.row_at(0), "in abs")),
                other => match other.as_col().expect("col") {
                    Column::Int(xs) => {
                        let mut out = Vec::with_capacity(n);
                        for (i, &x) in xs.iter().enumerate() {
                            check_cancel(i, env.cancelled, whole.span)?;
                            match x {
                                None => out.push(None),
                                Some(a) => out.push(Some(
                                    a.checked_abs()
                                        .ok_or_else(|| env.overflow_err(whole, sel.row_at(i), "in abs"))?,
                                )),
                            }
                        }
                        Ok(Val::Owned(Column::Int(out)))
                    }
                    Column::Float(xs) => {
                        let mut out = Vec::with_capacity(n);
                        for (i, &x) in xs.iter().enumerate() {
                            check_cancel(i, env.cancelled, whole.span)?;
                            out.push(x.map(f64::abs));
                        }
                        Ok(Val::Owned(Column::Float(out)))
                    }
                    Column::Duration(xs) => {
                        let mut out = Vec::with_capacity(n);
                        for (i, &x) in xs.iter().enumerate() {
                            check_cancel(i, env.cancelled, whole.span)?;
                            match x {
                                None => out.push(None),
                                Some(a) => out.push(Some(
                                    a.checked_abs()
                                        .ok_or_else(|| env.overflow_err(whole, sel.row_at(i), "in abs"))?,
                                )),
                            }
                        }
                        Ok(Val::Owned(Column::Duration(out)))
                    }
                    _ => unreachable!("type-checked abs"),
                },
            }
        }
        Builtin::Round => {
            let v = next_arg(&mut vals);
            if args.len() == 1 {
                if matches!(v, Val::Scalar(Scalar::Missing)) {
                    return Ok(Val::Scalar(Scalar::Missing));
                }
                match args[0].ty {
                    ExprType::Typed(ColumnType::Int) => Ok(v),
                    ExprType::Typed(ColumnType::Float) => {
                        let mut out = Vec::with_capacity(n);
                        for i in 0..n {
                            check_cancel(i, env.cancelled, whole.span)?;
                            match get_opt_f64(&v, i) {
                                Some(f) => {
                                    out.push(Some(round_half_away_f64_to_i64(f, whole.span, sel.row_at(i))?))
                                }
                                None => out.push(None),
                            }
                        }
                        Ok(Val::Owned(Column::Int(out)))
                    }
                    _ => unreachable!("type-checked round"),
                }
            } else {
                let d_val = next_arg(&mut vals);
                if matches!(v, Val::Scalar(Scalar::Missing)) || matches!(d_val, Val::Scalar(Scalar::Missing))
                {
                    return Ok(Val::Scalar(Scalar::Missing));
                }
                let mut out = Vec::with_capacity(n);
                for i in 0..n {
                    check_cancel(i, env.cancelled, whole.span)?;
                    match (get_opt_f64(&v, i), get_opt_i64(&d_val, i)) {
                        (Some(f), Some(d)) => {
                            if !(0..=15).contains(&d) {
                                return Err(FormulaError::new(
                                    args[1].span,
                                    format!(
                                        "round digits must be from 0 to 15, got {d} at row {}.",
                                        sel.row_at(i) + 1
                                    ),
                                ));
                            }
                            let res = if d == 0 {
                                f.round()
                            } else if !f.is_finite() || f.abs() >= 4_503_599_627_370_496.0 {
                                f
                            } else {
                                let scale = 10_f64.powi(d as i32);
                                let scaled = f * scale;
                                if !scaled.is_finite() { f } else { scaled.round() / scale }
                            };
                            out.push(Some(if res == 0.0 { 0.0 } else { res }));
                        }
                        _ => out.push(None),
                    }
                }
                Ok(Val::Owned(Column::Float(out)))
            }
        }
        Builtin::Floor | Builtin::Ceil => {
            let v = next_arg(&mut vals);
            if matches!(v, Val::Scalar(Scalar::Missing)) {
                return Ok(Val::Scalar(Scalar::Missing));
            }
            match args[0].ty {
                ExprType::Typed(ColumnType::Int) => Ok(v),
                ExprType::Typed(ColumnType::Float) => {
                    let mut out = Vec::with_capacity(n);
                    for i in 0..n {
                        check_cancel(i, env.cancelled, whole.span)?;
                        match get_opt_f64(&v, i) {
                            Some(f) => {
                                let r = if func == Builtin::Floor { f.floor() } else { f.ceil() };
                                out.push(Some(checked_float_to_i64(r, whole.span, sel.row_at(i))?));
                            }
                            None => out.push(None),
                        }
                    }
                    Ok(Val::Owned(Column::Int(out)))
                }
                _ => unreachable!("type-checked floor/ceil"),
            }
        }
        Builtin::Min | Builtin::Max => {
            let take_max = func == Builtin::Max;
            let lv = next_arg(&mut vals);
            let rv = next_arg(&mut vals);
            if matches!(lv, Val::Scalar(Scalar::Missing)) || matches!(rv, Val::Scalar(Scalar::Missing)) {
                return Ok(Val::Scalar(Scalar::Missing));
            }
            let Some(ty) = out_ty else {
                return Ok(Val::Scalar(Scalar::Missing));
            };
            match ty {
                ColumnType::Int => {
                    let mut out = Vec::with_capacity(n);
                    for i in 0..n {
                        check_cancel(i, env.cancelled, whole.span)?;
                        out.push(match (get_opt_i64(&lv, i), get_opt_i64(&rv, i)) {
                            (Some(a), Some(b)) => Some(if take_max { a.max(b) } else { a.min(b) }),
                            _ => None,
                        });
                    }
                    Ok(Val::Owned(Column::Int(out)))
                }
                ColumnType::Float => {
                    let mut out = Vec::with_capacity(n);
                    for i in 0..n {
                        check_cancel(i, env.cancelled, whole.span)?;
                        out.push(match (get_opt_f64(&lv, i), get_opt_f64(&rv, i)) {
                            (Some(a), Some(b)) => {
                                let ord = cmp_floats(a, b);
                                Some(
                                    if (take_max && ord == Ordering::Greater)
                                        || (!take_max && ord == Ordering::Less)
                                    {
                                        a
                                    } else {
                                        b
                                    },
                                )
                            }
                            _ => None,
                        });
                    }
                    Ok(Val::Owned(Column::Float(out)))
                }
                ColumnType::Bool => {
                    let get = |v: &Val<'_>, i: usize| match v {
                        Val::Scalar(Scalar::Bool(b)) => Some(*b),
                        Val::Borrowed(Column::Bool(xs)) | Val::Owned(Column::Bool(xs)) => xs[i],
                        _ => None,
                    };
                    let mut out = Vec::with_capacity(n);
                    for i in 0..n {
                        check_cancel(i, env.cancelled, whole.span)?;
                        out.push(match (get(&lv, i), get(&rv, i)) {
                            (Some(a), Some(b)) => Some(if take_max { a.max(b) } else { a.min(b) }),
                            _ => None,
                        });
                    }
                    Ok(Val::Owned(Column::Bool(out)))
                }
                ColumnType::Str => {
                    let mut out = Vec::with_capacity(n);
                    for i in 0..n {
                        check_cancel(i, env.cancelled, whole.span)?;
                        out.push(match (eval_opt_str(&lv, i), eval_opt_str(&rv, i)) {
                            (Some(a), Some(b)) => {
                                let pick = if take_max { a.max(b) } else { a.min(b) };
                                Some(Arc::from(pick))
                            }
                            _ => None,
                        });
                    }
                    Ok(Val::Owned(Column::Str(out)))
                }
                ColumnType::Date => {
                    let mut out = Vec::with_capacity(n);
                    for i in 0..n {
                        check_cancel(i, env.cancelled, whole.span)?;
                        out.push(match (get_opt_i32(&lv, i), get_opt_i32(&rv, i)) {
                            (Some(a), Some(b)) => Some(if take_max { a.max(b) } else { a.min(b) }),
                            _ => None,
                        });
                    }
                    Ok(Val::Owned(Column::Date(out)))
                }
                ColumnType::Datetime | ColumnType::Duration => {
                    let mut out = Vec::with_capacity(n);
                    for i in 0..n {
                        check_cancel(i, env.cancelled, whole.span)?;
                        out.push(match (get_opt_i64_temporal(&lv, i), get_opt_i64_temporal(&rv, i)) {
                            (Some(a), Some(b)) => Some(if take_max { a.max(b) } else { a.min(b) }),
                            _ => None,
                        });
                    }
                    Ok(Val::Owned(if ty == ColumnType::Datetime {
                        Column::Datetime(out)
                    } else {
                        Column::Duration(out)
                    }))
                }
            }
        }
        Builtin::Concat => {
            let vals: Vec<Val<'_>> = vals.collect();
            if vals.iter().any(|v| matches!(v, Val::Scalar(Scalar::Missing))) {
                return Ok(Val::Scalar(Scalar::Missing));
            }
            // Fast path for 2-arg concat(StrCol, StrScalar) like concat(City, "!")
            if vals.len() == 2
                && let (
                    Val::Borrowed(Column::Str(xs)) | Val::Owned(Column::Str(xs)),
                    Val::Scalar(Scalar::Str(suffix)),
                ) = (&vals[0], &vals[1])
            {
                let suf = suffix.as_ref();
                let mut out = Vec::with_capacity(n);
                for (i, item) in xs.iter().enumerate() {
                    check_cancel(i, env.cancelled, whole.span)?;
                    match item {
                        None => out.push(None),
                        Some(s) => {
                            let mut buf = String::with_capacity(s.len() + suf.len());
                            buf.push_str(s);
                            buf.push_str(suf);
                            out.push(Some(Arc::from(buf)));
                        }
                    }
                }
                return Ok(Val::Owned(Column::Str(out)));
            }
            let mut out = Vec::with_capacity(n);
            let mut buf = String::new();
            for i in 0..n {
                check_cancel(i, env.cancelled, whole.span)?;
                buf.clear();
                let mut missing = false;
                for v in &vals {
                    match eval_cell_as_text(v, i) {
                        Some(t) => buf.push_str(&t),
                        None => {
                            missing = true;
                            break;
                        }
                    }
                }
                out.push(if missing { None } else { Some(Arc::from(buf.as_str())) });
            }
            Ok(Val::Owned(Column::Str(out)))
        }
        Builtin::Lower | Builtin::Upper | Builtin::Trim => {
            let v = next_arg(&mut vals);
            if matches!(v, Val::Scalar(Scalar::Missing)) {
                return Ok(Val::Scalar(Scalar::Missing));
            }
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                check_cancel(i, env.cancelled, whole.span)?;
                out.push(eval_opt_str(&v, i).map(|s| match func {
                    Builtin::Lower => Arc::from(s.to_lowercase()),
                    Builtin::Upper => Arc::from(s.to_uppercase()),
                    Builtin::Trim => Arc::from(s.trim()),
                    _ => unreachable!(),
                }));
            }
            Ok(Val::Owned(Column::Str(out)))
        }
        Builtin::Len => {
            let v = next_arg(&mut vals);
            if matches!(v, Val::Scalar(Scalar::Missing)) {
                return Ok(Val::Scalar(Scalar::Missing));
            }
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                check_cancel(i, env.cancelled, whole.span)?;
                out.push(eval_opt_str(&v, i).map(|s| s.chars().count() as i64));
            }
            Ok(Val::Owned(Column::Int(out)))
        }
        Builtin::Contains => {
            let sv = next_arg(&mut vals);
            let pv = next_arg(&mut vals);
            if matches!(sv, Val::Scalar(Scalar::Missing)) || matches!(pv, Val::Scalar(Scalar::Missing)) {
                return Ok(Val::Scalar(Scalar::Missing));
            }
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                check_cancel(i, env.cancelled, whole.span)?;
                out.push(match (eval_opt_str(&sv, i), eval_opt_str(&pv, i)) {
                    (Some(s), Some(p)) => Some(s.contains(p)),
                    _ => None,
                });
            }
            Ok(Val::Owned(Column::Bool(out)))
        }
        Builtin::Replace => {
            let sv = next_arg(&mut vals);
            let ov = next_arg(&mut vals);
            let nv = next_arg(&mut vals);
            if matches!(sv, Val::Scalar(Scalar::Missing))
                || matches!(ov, Val::Scalar(Scalar::Missing))
                || matches!(nv, Val::Scalar(Scalar::Missing))
            {
                return Ok(Val::Scalar(Scalar::Missing));
            }
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                check_cancel(i, env.cancelled, whole.span)?;
                match (eval_opt_str(&sv, i), eval_opt_str(&ov, i), eval_opt_str(&nv, i)) {
                    (Some(s), Some(old), Some(new_s)) => {
                        if old.is_empty() {
                            return Err(FormulaError::new(
                                args[1].span,
                                format!("replace old text must not be empty at row {}.", sel.row_at(i) + 1),
                            ));
                        }
                        out.push(Some(Arc::from(s.replace(old, new_s))));
                    }
                    _ => out.push(None),
                }
            }
            Ok(Val::Owned(Column::Str(out)))
        }
        Builtin::Date => {
            let yv = next_arg(&mut vals);
            let mv = next_arg(&mut vals);
            let dv = next_arg(&mut vals);
            if matches!(yv, Val::Scalar(Scalar::Missing))
                || matches!(mv, Val::Scalar(Scalar::Missing))
                || matches!(dv, Val::Scalar(Scalar::Missing))
            {
                return Ok(Val::Scalar(Scalar::Missing));
            }
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                check_cancel(i, env.cancelled, whole.span)?;
                match (get_opt_i64(&yv, i), get_opt_i64(&mv, i), get_opt_i64(&dv, i)) {
                    (Some(y), Some(m), Some(d)) => {
                        let (Ok(mu), Ok(du)) = (u32::try_from(m), u32::try_from(d)) else {
                            return Err(env.date_range_err(
                                whole.span,
                                sel.row_at(i),
                                &format!("{y}-{m:02}-{d:02}"),
                            ));
                        };
                        if !is_valid_date(y, mu, du) {
                            return Err(env.date_range_err(
                                whole.span,
                                sel.row_at(i),
                                &format!("{y}-{m:02}-{d:02}"),
                            ));
                        }
                        out.push(Some(days_from_civil(y, mu, du) as i32));
                    }
                    _ => out.push(None),
                }
            }
            Ok(Val::Owned(Column::Date(out)))
        }
        Builtin::Year | Builtin::Month | Builtin::Day => {
            let v = next_arg(&mut vals);
            if matches!(v, Val::Scalar(Scalar::Missing)) {
                return Ok(Val::Scalar(Scalar::Missing));
            }
            let is_dt = args[0].ty == ExprType::Typed(ColumnType::Datetime);
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                check_cancel(i, env.cancelled, whole.span)?;
                let days = if is_dt {
                    get_opt_i64_temporal(&v, i).map(|ms| ms.div_euclid(MS_PER_DAY))
                } else {
                    get_opt_i32(&v, i).map(i64::from)
                };
                out.push(days.map(|d| {
                    let (y, m, day) = civil(d);
                    match func {
                        Builtin::Year => y,
                        Builtin::Month => i64::from(m),
                        Builtin::Day => i64::from(day),
                        _ => unreachable!(),
                    }
                }));
            }
            Ok(Val::Owned(Column::Int(out)))
        }
        Builtin::Days | Builtin::Hours | Builtin::Minutes | Builtin::Seconds => {
            let scale = match func {
                Builtin::Days => MS_PER_DAY_I128,
                Builtin::Hours => MS_PER_HOUR_I128,
                Builtin::Minutes => MS_PER_MIN_I128,
                Builtin::Seconds => MS_PER_SEC_I128,
                _ => unreachable!(),
            };
            let v = next_arg(&mut vals);
            if let Val::Scalar(Scalar::Int(k)) = v {
                let ms = check_dur_i128(i128::from(k) * scale, whole.span, sel.row_at(0))?;
                return Ok(Val::Scalar(Scalar::Duration(ms)));
            }
            if matches!(v, Val::Scalar(Scalar::Missing)) {
                return Ok(Val::Scalar(Scalar::Missing));
            }
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                check_cancel(i, env.cancelled, whole.span)?;
                match get_opt_i64(&v, i) {
                    Some(k) => {
                        out.push(Some(check_dur_i128(i128::from(k) * scale, whole.span, sel.row_at(i))?))
                    }
                    None => out.push(None),
                }
            }
            Ok(Val::Owned(Column::Duration(out)))
        }
    }
}
