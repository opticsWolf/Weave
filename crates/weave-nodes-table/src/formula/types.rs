// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Static type checker for the Calculate Column formula language.
//!
//! Types are resolved once against the table schema before reading any row.
//! The result type depends only on the formula and the column types, never on
//! cell data. A formula that is only `missing` has no concrete type and is an
//! error.

use weave_core::table::ColumnType;

use super::FormulaError;
use super::parser::{BinOp, Expr, ExprKind, UnaryOp};
use super::tokens::Span;

/// Static type of an expression during type checking.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExprType {
    Typed(ColumnType),
    Missing,
}

impl ExprType {
    pub fn label(self) -> &'static str {
        match self {
            ExprType::Typed(t) => t.label(),
            ExprType::Missing => "missing",
        }
    }
}

/// Static hint so `Date + days(n)` stays `Date` while `Date + hours(n)` (or a
/// general `Duration` column) becomes `Date and time`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DurUnit {
    None,
    Days,
}

/// Built-in functions recognized by the formula language.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Builtin {
    If,
    IsMissing,
    IsNan,
    Coalesce,
    Abs,
    Round,
    Floor,
    Ceil,
    Min,
    Max,
    Concat,
    Lower,
    Upper,
    Trim,
    Len,
    Contains,
    Replace,
    Date,
    Year,
    Month,
    Day,
    Days,
    Hours,
    Minutes,
    Seconds,
}

impl Builtin {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "if" => Builtin::If,
            "is_missing" => Builtin::IsMissing,
            "is_nan" => Builtin::IsNan,
            "coalesce" => Builtin::Coalesce,
            "abs" => Builtin::Abs,
            "round" => Builtin::Round,
            "floor" => Builtin::Floor,
            "ceil" => Builtin::Ceil,
            "min" => Builtin::Min,
            "max" => Builtin::Max,
            "concat" => Builtin::Concat,
            "lower" => Builtin::Lower,
            "upper" => Builtin::Upper,
            "trim" => Builtin::Trim,
            "len" => Builtin::Len,
            "contains" => Builtin::Contains,
            "replace" => Builtin::Replace,
            "date" => Builtin::Date,
            "year" => Builtin::Year,
            "month" => Builtin::Month,
            "day" => Builtin::Day,
            "days" => Builtin::Days,
            "hours" => Builtin::Hours,
            "minutes" => Builtin::Minutes,
            "seconds" => Builtin::Seconds,
            _ => return None,
        })
    }
}

/// Type-checked AST node.
#[derive(Clone, Debug)]
pub struct TExpr {
    pub kind: TExprKind,
    pub ty: ExprType,
    pub unit: DurUnit,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum TExprKind {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Missing,
    Col { index: usize, name: String },
    Unary { op: UnaryOp, expr: Box<TExpr> },
    Binary { op: BinOp, left: Box<TExpr>, right: Box<TExpr> },
    Call { func: Builtin, args: Vec<TExpr> },
}

pub fn check(expr: &Expr, schema: &[(String, ColumnType)]) -> Result<TExpr, FormulaError> {
    let checked = check_expr(expr, schema)?;
    match checked.ty {
        ExprType::Typed(_) => Ok(checked),
        ExprType::Missing => Err(FormulaError::new(
            checked.span,
            "A formula that is only missing has no type. Use a typed value such as if(...) or coalesce(...).",
        )),
    }
}

fn describe_operand(expr: &TExpr) -> String {
    match &expr.kind {
        TExprKind::Col { name, .. } => format!("\"{name}\" is {}", expr.ty.label()),
        _ => format!("this value is {}", expr.ty.label()),
    }
}

fn unify(a: ExprType, b: ExprType) -> Option<ExprType> {
    match (a, b) {
        (ExprType::Missing, x) | (x, ExprType::Missing) => Some(x),
        (ExprType::Typed(x), ExprType::Typed(y)) if x == y => Some(ExprType::Typed(x)),
        (ExprType::Typed(ColumnType::Int), ExprType::Typed(ColumnType::Float))
        | (ExprType::Typed(ColumnType::Float), ExprType::Typed(ColumnType::Int)) => {
            Some(ExprType::Typed(ColumnType::Float))
        }
        _ => None,
    }
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.to_lowercase().chars().collect();
    let b: Vec<char> = b.to_lowercase().chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

fn unknown_column_error(name: &str, span: Span, schema: &[(String, ColumnType)]) -> FormulaError {
    if schema.is_empty() {
        return FormulaError::new(span, format!("Unknown column \"{name}\". The table has no columns."));
    }
    let max_dist = (name.chars().count() / 3).max(2);
    let mut scored: Vec<(usize, &str)> = schema
        .iter()
        .map(|(n, _)| (edit_distance(name, n), n.as_str()))
        .filter(|(d, _)| *d <= max_dist)
        .collect();
    scored.sort_by_key(|(d, n)| (*d, *n));
    scored.truncate(3);

    let avail = if schema.len() <= 20 {
        schema.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ")
    } else {
        let head = schema[..20].iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ");
        format!("{head} and {} more", schema.len() - 20)
    };
    let mut msg = format!("Unknown column \"{name}\".");
    if !scored.is_empty() {
        let did = scored.iter().map(|(_, n)| format!("\"{n}\"")).collect::<Vec<_>>().join(", ");
        msg.push_str(&format!(" Did you mean {did}?"));
    }
    msg.push_str(&format!(" Columns: {avail}."));
    FormulaError::new(span, msg)
}

fn expect_arity(name: &str, args: &[Expr], exact: usize, span: Span) -> Result<(), FormulaError> {
    if args.len() != exact {
        let noun = if exact == 1 { "argument" } else { "arguments" };
        return Err(FormulaError::new(span, format!("{name} needs {exact} {noun}, got {}.", args.len())));
    }
    Ok(())
}

fn expect_min_arity(name: &str, args: &[Expr], min: usize, span: Span) -> Result<(), FormulaError> {
    if args.len() < min {
        return Err(FormulaError::new(
            span,
            format!("{name} needs at least {min} arguments, got {}.", args.len()),
        ));
    }
    Ok(())
}

fn check_expr(expr: &Expr, schema: &[(String, ColumnType)]) -> Result<TExpr, FormulaError> {
    match &expr.kind {
        ExprKind::Int(v) => Ok(TExpr {
            kind: TExprKind::Int(*v),
            ty: ExprType::Typed(ColumnType::Int),
            unit: DurUnit::None,
            span: expr.span,
        }),
        ExprKind::Float(v) => Ok(TExpr {
            kind: TExprKind::Float(*v),
            ty: ExprType::Typed(ColumnType::Float),
            unit: DurUnit::None,
            span: expr.span,
        }),
        ExprKind::Bool(v) => Ok(TExpr {
            kind: TExprKind::Bool(*v),
            ty: ExprType::Typed(ColumnType::Bool),
            unit: DurUnit::None,
            span: expr.span,
        }),
        ExprKind::Str(s) => Ok(TExpr {
            kind: TExprKind::Str(s.clone()),
            ty: ExprType::Typed(ColumnType::Str),
            unit: DurUnit::None,
            span: expr.span,
        }),
        ExprKind::Missing => Ok(TExpr {
            kind: TExprKind::Missing,
            ty: ExprType::Missing,
            unit: DurUnit::None,
            span: expr.span,
        }),
        ExprKind::Col(name) => {
            if let Some(index) = schema.iter().position(|(n, _)| n == name) {
                Ok(TExpr {
                    kind: TExprKind::Col { index, name: name.clone() },
                    ty: ExprType::Typed(schema[index].1),
                    unit: DurUnit::None,
                    span: expr.span,
                })
            } else {
                Err(unknown_column_error(name, expr.span, schema))
            }
        }
        ExprKind::Unary { op, expr: inner } => {
            let te = check_expr(inner, schema)?;
            let (ty, unit) = match op {
                UnaryOp::Neg => match te.ty {
                    ExprType::Missing => (ExprType::Missing, DurUnit::None),
                    ExprType::Typed(ColumnType::Int) => (ExprType::Typed(ColumnType::Int), DurUnit::None),
                    ExprType::Typed(ColumnType::Float) => (ExprType::Typed(ColumnType::Float), DurUnit::None),
                    ExprType::Typed(ColumnType::Duration) => (ExprType::Typed(ColumnType::Duration), te.unit),
                    _ => {
                        return Err(FormulaError::new(
                            expr.span,
                            format!("{}; unary - needs a number or duration.", describe_operand(&te)),
                        ));
                    }
                },
                UnaryOp::Not => match te.ty {
                    ExprType::Missing => (ExprType::Missing, DurUnit::None),
                    ExprType::Typed(ColumnType::Bool) => (ExprType::Typed(ColumnType::Bool), DurUnit::None),
                    _ => {
                        return Err(FormulaError::new(
                            expr.span,
                            format!("{}; not needs True/False.", describe_operand(&te)),
                        ));
                    }
                },
            };
            Ok(TExpr { kind: TExprKind::Unary { op: *op, expr: Box::new(te) }, ty, unit, span: expr.span })
        }
        ExprKind::Binary { op, left, right } => {
            let tl = check_expr(left, schema)?;
            let tr = check_expr(right, schema)?;
            let (ty, unit) = check_binop(*op, &tl, &tr, expr.span)?;
            Ok(TExpr {
                kind: TExprKind::Binary { op: *op, left: Box::new(tl), right: Box::new(tr) },
                ty,
                unit,
                span: expr.span,
            })
        }
        ExprKind::Call { name, args } => check_call(name, args, expr.span, schema),
    }
}

fn is_numeric(ty: ExprType) -> bool {
    matches!(ty, ExprType::Typed(ColumnType::Int | ColumnType::Float))
}

fn check_binop(op: BinOp, tl: &TExpr, tr: &TExpr, span: Span) -> Result<(ExprType, DurUnit), FormulaError> {
    use ColumnType::*;
    use ExprType::{Missing, Typed};

    match op {
        BinOp::Add => match (tl.ty, tr.ty) {
            (Missing, Missing) => Ok((Missing, DurUnit::None)),
            (Missing, Typed(Int | Float)) | (Typed(Int | Float), Missing) => {
                let other = if tl.ty == Missing { tr.ty } else { tl.ty };
                Ok((other, DurUnit::None))
            }
            (Missing, Typed(Date)) | (Typed(Date), Missing) => Ok((Typed(Date), DurUnit::None)),
            (Missing, Typed(Datetime)) | (Typed(Datetime), Missing) => Ok((Typed(Datetime), DurUnit::None)),
            (Missing, Typed(Duration)) | (Typed(Duration), Missing) => Ok((Typed(Duration), DurUnit::None)),
            (Typed(Int), Typed(Int)) => Ok((Typed(Int), DurUnit::None)),
            (Typed(Int | Float), Typed(Int | Float)) => Ok((Typed(Float), DurUnit::None)),
            (Typed(Duration), Typed(Duration)) => {
                let u = if tl.unit == DurUnit::Days && tr.unit == DurUnit::Days {
                    DurUnit::Days
                } else {
                    DurUnit::None
                };
                Ok((Typed(Duration), u))
            }
            (Typed(Date), Typed(Duration)) => {
                if tr.unit == DurUnit::Days {
                    Ok((Typed(Date), DurUnit::None))
                } else {
                    Ok((Typed(Datetime), DurUnit::None))
                }
            }
            (Typed(Duration), Typed(Date)) => {
                if tl.unit == DurUnit::Days {
                    Ok((Typed(Date), DurUnit::None))
                } else {
                    Ok((Typed(Datetime), DurUnit::None))
                }
            }
            (Typed(Datetime), Typed(Duration)) | (Typed(Duration), Typed(Datetime)) => {
                Ok((Typed(Datetime), DurUnit::None))
            }
            _ => {
                let bad = if !matches!(tl.ty, Missing | Typed(Int | Float | Date | Datetime | Duration)) {
                    tl
                } else {
                    tr
                };
                let hint = if tl.ty == Typed(Str) || tr.ty == Typed(Str) {
                    " Use concat(...) to join text."
                } else {
                    ""
                };
                Err(FormulaError::new(
                    span,
                    format!("{}; + needs numbers, dates or durations.{hint}", describe_operand(bad)),
                ))
            }
        },
        BinOp::Sub => match (tl.ty, tr.ty) {
            (Missing, Missing) => Ok((Missing, DurUnit::None)),
            (Missing, Typed(Int | Float)) | (Typed(Int | Float), Missing) => {
                let other = if tl.ty == Missing { tr.ty } else { tl.ty };
                Ok((other, DurUnit::None))
            }
            (Missing, Typed(Date | Datetime)) | (Typed(Date | Datetime), Missing) => {
                Ok((Typed(Duration), DurUnit::None))
            }
            (Missing, Typed(Duration)) | (Typed(Duration), Missing) => Ok((Typed(Duration), DurUnit::None)),
            (Typed(Int), Typed(Int)) => Ok((Typed(Int), DurUnit::None)),
            (Typed(Int | Float), Typed(Int | Float)) => Ok((Typed(Float), DurUnit::None)),
            (Typed(Date), Typed(Date)) | (Typed(Datetime), Typed(Datetime)) => {
                Ok((Typed(Duration), DurUnit::None))
            }
            (Typed(Duration), Typed(Duration)) => {
                let u = if tl.unit == DurUnit::Days && tr.unit == DurUnit::Days {
                    DurUnit::Days
                } else {
                    DurUnit::None
                };
                Ok((Typed(Duration), u))
            }
            (Typed(Date), Typed(Duration)) => {
                if tr.unit == DurUnit::Days {
                    Ok((Typed(Date), DurUnit::None))
                } else {
                    Ok((Typed(Datetime), DurUnit::None))
                }
            }
            (Typed(Datetime), Typed(Duration)) => Ok((Typed(Datetime), DurUnit::None)),
            _ => Err(FormulaError::new(
                span,
                format!("Cannot subtract {} from {}.", tr.ty.label(), tl.ty.label()),
            )),
        },
        BinOp::Mul => match (tl.ty, tr.ty) {
            (Missing, Missing) => Ok((Missing, DurUnit::None)),
            (Missing, Typed(Int | Float | Duration)) | (Typed(Int | Float | Duration), Missing) => {
                let other = if tl.ty == Missing { tr.ty } else { tl.ty };
                Ok((other, DurUnit::None))
            }
            (Typed(Int), Typed(Int)) => Ok((Typed(Int), DurUnit::None)),
            (Typed(Int | Float), Typed(Int | Float)) => Ok((Typed(Float), DurUnit::None)),
            (Typed(Duration), Typed(Int)) => Ok((Typed(Duration), tl.unit)),
            (Typed(Int), Typed(Duration)) => Ok((Typed(Duration), tr.unit)),
            (Typed(Duration), Typed(Float)) | (Typed(Float), Typed(Duration)) => {
                Ok((Typed(Duration), DurUnit::None))
            }
            _ => {
                let bad = if !matches!(tl.ty, Missing | Typed(Int | Float | Duration)) { tl } else { tr };
                Err(FormulaError::new(
                    span,
                    format!("{}; * needs numbers or a duration and a number.", describe_operand(bad)),
                ))
            }
        },
        BinOp::Div => match (tl.ty, tr.ty) {
            (Missing, Missing) => Ok((Missing, DurUnit::None)),
            (Missing, Typed(Int | Float)) | (Typed(Int | Float), Missing) => {
                Ok((Typed(Float), DurUnit::None))
            }
            (Typed(Duration), Missing) => Ok((Typed(Duration), DurUnit::None)),
            (Missing, Typed(Duration)) => Ok((Typed(Float), DurUnit::None)),
            (Typed(Int | Float), Typed(Int | Float)) => Ok((Typed(Float), DurUnit::None)),
            (Typed(Duration), Typed(Int | Float)) => Ok((Typed(Duration), DurUnit::None)),
            (Typed(Duration), Typed(Duration)) => Ok((Typed(Float), DurUnit::None)),
            _ => {
                let bad = if !matches!(tl.ty, Missing | Typed(Int | Float | Duration)) { tl } else { tr };
                Err(FormulaError::new(
                    span,
                    format!("{}; / needs numbers or durations.", describe_operand(bad)),
                ))
            }
        },
        BinOp::Rem => match (tl.ty, tr.ty) {
            (Missing, Missing) => Ok((Missing, DurUnit::None)),
            (Missing, Typed(Int | Float)) | (Typed(Int | Float), Missing) => {
                let other = if tl.ty == Missing { tr.ty } else { tl.ty };
                Ok((other, DurUnit::None))
            }
            (Typed(Int), Typed(Int)) => Ok((Typed(Int), DurUnit::None)),
            (Typed(Int | Float), Typed(Int | Float)) => Ok((Typed(Float), DurUnit::None)),
            _ => {
                let bad = if !is_numeric(tl.ty) && tl.ty != Missing { tl } else { tr };
                Err(FormulaError::new(span, format!("{}; % needs numbers.", describe_operand(bad))))
            }
        },
        BinOp::Eq | BinOp::NotEq | BinOp::Lt | BinOp::LtEq | BinOp::Gt | BinOp::GtEq => {
            if unify(tl.ty, tr.ty).is_some() {
                Ok((Typed(Bool), DurUnit::None))
            } else {
                Err(FormulaError::new(
                    span,
                    format!("Cannot compare {} with {} using {}.", tl.ty.label(), tr.ty.label(), op.symbol()),
                ))
            }
        }
        BinOp::And | BinOp::Or => {
            if !matches!(tl.ty, Missing | Typed(Bool)) {
                return Err(FormulaError::new(
                    tl.span,
                    format!("{}; {} needs True/False.", describe_operand(tl), op.symbol()),
                ));
            }
            if !matches!(tr.ty, Missing | Typed(Bool)) {
                return Err(FormulaError::new(
                    tr.span,
                    format!("{}; {} needs True/False.", describe_operand(tr), op.symbol()),
                ));
            }
            Ok((Typed(Bool), DurUnit::None))
        }
    }
}

fn check_call(
    name: &str,
    args: &[Expr],
    span: Span,
    schema: &[(String, ColumnType)],
) -> Result<TExpr, FormulaError> {
    use ColumnType::*;
    use ExprType::{Missing, Typed};

    let Some(func) = Builtin::from_name(name) else {
        return Err(FormulaError::new(span, format!("Unknown function \"{name}\".")));
    };

    let checked_args: Vec<TExpr> = args.iter().map(|a| check_expr(a, schema)).collect::<Result<_, _>>()?;

    let (ty, unit) = match func {
        Builtin::If => {
            expect_arity(name, args, 3, span)?;
            if !matches!(checked_args[0].ty, Missing | Typed(Bool)) {
                return Err(FormulaError::new(
                    checked_args[0].span,
                    format!("{}; if test needs True/False.", describe_operand(&checked_args[0])),
                ));
            }
            let Some(ty) = unify(checked_args[1].ty, checked_args[2].ty) else {
                return Err(FormulaError::new(
                    span,
                    format!(
                        "Both branches of if must fit together; got {} and {}.",
                        checked_args[1].ty.label(),
                        checked_args[2].ty.label()
                    ),
                ));
            };
            let u = if checked_args[1].unit == DurUnit::Days && checked_args[2].unit == DurUnit::Days {
                DurUnit::Days
            } else {
                DurUnit::None
            };
            (ty, u)
        }
        Builtin::IsMissing => {
            expect_arity(name, args, 1, span)?;
            (Typed(Bool), DurUnit::None)
        }
        Builtin::IsNan => {
            expect_arity(name, args, 1, span)?;
            if !matches!(checked_args[0].ty, Missing | Typed(Float)) {
                return Err(FormulaError::new(
                    checked_args[0].span,
                    format!("{}; is_nan needs Float.", describe_operand(&checked_args[0])),
                ));
            }
            (Typed(Bool), DurUnit::None)
        }
        Builtin::Coalesce => {
            expect_min_arity(name, args, 1, span)?;
            let mut acc = Missing;
            let mut unit = DurUnit::Days;
            for a in &checked_args {
                let Some(next) = unify(acc, a.ty) else {
                    return Err(FormulaError::new(
                        a.span,
                        format!(
                            "coalesce arguments must fit together; got {} and {}.",
                            acc.label(),
                            a.ty.label()
                        ),
                    ));
                };
                if a.ty != Missing && a.unit != DurUnit::Days {
                    unit = DurUnit::None;
                }
                acc = next;
            }
            (acc, if acc == Typed(Duration) { unit } else { DurUnit::None })
        }
        Builtin::Abs => {
            expect_arity(name, args, 1, span)?;
            match checked_args[0].ty {
                Missing => (Missing, DurUnit::None),
                Typed(Int) => (Typed(Int), DurUnit::None),
                Typed(Float) => (Typed(Float), DurUnit::None),
                Typed(Duration) => (Typed(Duration), checked_args[0].unit),
                _ => {
                    return Err(FormulaError::new(
                        checked_args[0].span,
                        format!("{}; abs needs a number or duration.", describe_operand(&checked_args[0])),
                    ));
                }
            }
        }
        Builtin::Round => {
            if args.is_empty() || args.len() > 2 {
                return Err(FormulaError::new(
                    span,
                    format!("round needs 1 or 2 arguments, got {}.", args.len()),
                ));
            }
            if !matches!(checked_args[0].ty, Missing | Typed(Int | Float)) {
                return Err(FormulaError::new(
                    checked_args[0].span,
                    format!("{}; round needs a number.", describe_operand(&checked_args[0])),
                ));
            }
            if args.len() == 2 {
                if !matches!(checked_args[1].ty, Missing | Typed(Int)) {
                    return Err(FormulaError::new(
                        checked_args[1].span,
                        format!("{}; round digits must be Integer.", describe_operand(&checked_args[1])),
                    ));
                }
                if let TExprKind::Int(d) = checked_args[1].kind
                    && !(0..=15).contains(&d)
                {
                    return Err(FormulaError::new(
                        checked_args[1].span,
                        format!("round digits must be from 0 to 15, got {d}."),
                    ));
                }
                (Typed(Float), DurUnit::None)
            } else if checked_args[0].ty == Missing {
                (Missing, DurUnit::None)
            } else {
                (Typed(Int), DurUnit::None)
            }
        }
        Builtin::Floor | Builtin::Ceil => {
            expect_arity(name, args, 1, span)?;
            if !matches!(checked_args[0].ty, Missing | Typed(Int | Float)) {
                return Err(FormulaError::new(
                    checked_args[0].span,
                    format!("{}; {name} needs a number.", describe_operand(&checked_args[0])),
                ));
            }
            if checked_args[0].ty == Missing { (Missing, DurUnit::None) } else { (Typed(Int), DurUnit::None) }
        }
        Builtin::Min | Builtin::Max => {
            expect_arity(name, args, 2, span)?;
            let Some(ty) = unify(checked_args[0].ty, checked_args[1].ty) else {
                return Err(FormulaError::new(
                    span,
                    format!(
                        "{name} needs two matching types; got {} and {}.",
                        checked_args[0].ty.label(),
                        checked_args[1].ty.label()
                    ),
                ));
            };
            let u = if checked_args[0].unit == DurUnit::Days && checked_args[1].unit == DurUnit::Days {
                DurUnit::Days
            } else {
                DurUnit::None
            };
            (ty, u)
        }
        Builtin::Concat => {
            expect_min_arity(name, args, 1, span)?;
            (Typed(Str), DurUnit::None)
        }
        Builtin::Lower | Builtin::Upper | Builtin::Trim => {
            expect_arity(name, args, 1, span)?;
            if !matches!(checked_args[0].ty, Missing | Typed(Str)) {
                return Err(FormulaError::new(
                    checked_args[0].span,
                    format!("{}; {name} needs Text.", describe_operand(&checked_args[0])),
                ));
            }
            (Typed(Str), DurUnit::None)
        }
        Builtin::Len => {
            expect_arity(name, args, 1, span)?;
            if !matches!(checked_args[0].ty, Missing | Typed(Str)) {
                return Err(FormulaError::new(
                    checked_args[0].span,
                    format!("{}; len needs Text.", describe_operand(&checked_args[0])),
                ));
            }
            (Typed(Int), DurUnit::None)
        }
        Builtin::Contains => {
            expect_arity(name, args, 2, span)?;
            for a in &checked_args {
                if !matches!(a.ty, Missing | Typed(Str)) {
                    return Err(FormulaError::new(
                        a.span,
                        format!("{}; contains needs Text.", describe_operand(a)),
                    ));
                }
            }
            (Typed(Bool), DurUnit::None)
        }
        Builtin::Replace => {
            expect_arity(name, args, 3, span)?;
            for a in &checked_args {
                if !matches!(a.ty, Missing | Typed(Str)) {
                    return Err(FormulaError::new(
                        a.span,
                        format!("{}; replace needs Text.", describe_operand(a)),
                    ));
                }
            }
            if let TExprKind::Str(old) = &checked_args[1].kind
                && old.is_empty()
            {
                return Err(FormulaError::new(checked_args[1].span, "replace old text must not be empty."));
            }
            (Typed(Str), DurUnit::None)
        }
        Builtin::Date => {
            expect_arity(name, args, 3, span)?;
            for a in &checked_args {
                if !matches!(a.ty, Missing | Typed(Int)) {
                    return Err(FormulaError::new(
                        a.span,
                        format!("{}; date needs Integer year, month, and day.", describe_operand(a)),
                    ));
                }
            }
            (Typed(Date), DurUnit::None)
        }
        Builtin::Year | Builtin::Month | Builtin::Day => {
            expect_arity(name, args, 1, span)?;
            if !matches!(checked_args[0].ty, Missing | Typed(Date | Datetime)) {
                return Err(FormulaError::new(
                    checked_args[0].span,
                    format!("{}; {name} needs Date or Date and time.", describe_operand(&checked_args[0])),
                ));
            }
            (Typed(Int), DurUnit::None)
        }
        Builtin::Days | Builtin::Hours | Builtin::Minutes | Builtin::Seconds => {
            expect_arity(name, args, 1, span)?;
            if !matches!(checked_args[0].ty, Missing | Typed(Int)) {
                return Err(FormulaError::new(
                    checked_args[0].span,
                    format!("{}; {name} needs Integer.", describe_operand(&checked_args[0])),
                ));
            }
            let u = if func == Builtin::Days { DurUnit::Days } else { DurUnit::None };
            (Typed(Duration), u)
        }
    };

    Ok(TExpr { kind: TExprKind::Call { func, args: checked_args }, ty, unit, span })
}
