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
use super::parser::{BinOp, Expr, ExprKind, UnaryOp, lower_case_hint};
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

/// The functions by the names people write.
const FUNCTIONS: [(&str, Builtin); 25] = [
    ("if", Builtin::If),
    ("is_missing", Builtin::IsMissing),
    ("is_nan", Builtin::IsNan),
    ("coalesce", Builtin::Coalesce),
    ("abs", Builtin::Abs),
    ("round", Builtin::Round),
    ("floor", Builtin::Floor),
    ("ceil", Builtin::Ceil),
    ("min", Builtin::Min),
    ("max", Builtin::Max),
    ("concat", Builtin::Concat),
    ("lower", Builtin::Lower),
    ("upper", Builtin::Upper),
    ("trim", Builtin::Trim),
    ("len", Builtin::Len),
    ("contains", Builtin::Contains),
    ("replace", Builtin::Replace),
    ("date", Builtin::Date),
    ("year", Builtin::Year),
    ("month", Builtin::Month),
    ("day", Builtin::Day),
    ("days", Builtin::Days),
    ("hours", Builtin::Hours),
    ("minutes", Builtin::Minutes),
    ("seconds", Builtin::Seconds),
];

impl Builtin {
    pub fn from_name(name: &str) -> Option<Self> {
        FUNCTIONS.iter().find(|(n, _)| *n == name).map(|(_, f)| *f)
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

/// What the check knows: the text of the formula and the columns of the table.
#[derive(Clone, Copy)]
struct Scope<'a> {
    src: &'a str,
    schema: &'a [(String, ColumnType)],
}

pub fn check(
    expr: &Expr,
    src: &str,
    schema: &[(String, ColumnType)],
) -> Result<(TExpr, ColumnType), FormulaError> {
    let checked = check_expr(expr, Scope { src, schema })?;
    match checked.ty {
        ExprType::Typed(ty) => Ok((checked, ty)),
        ExprType::Missing => Err(FormulaError::new(
            checked.span,
            "A formula that is only missing has no type. Use a typed value such as if(...) or coalesce(...).",
        )),
    }
}

/// Longest piece of the formula repeated in a message, in characters.
const SHOWN_CHARS: usize = 30;

/// `"price" is Float` for a column, `round(x) is Integer` for anything else.
fn describe_operand(expr: &TExpr, src: &str) -> String {
    if let TExprKind::Col { name, .. } = &expr.kind {
        return format!("\"{name}\" is {}", expr.ty.label());
    }
    let text = expr.span.slice(src);
    if text.chars().count() > SHOWN_CHARS {
        let start: String = text.chars().take(SHOWN_CHARS - 1).collect();
        format!("{start}\u{2026} is {}", expr.ty.label())
    } else {
        format!("{text} is {}", expr.ty.label())
    }
}

/// The unit of a value that is one of *args*: days only if all are. `missing` fits every unit.
fn common_unit<'a>(args: impl IntoIterator<Item = &'a TExpr>) -> DurUnit {
    let mut typed = args.into_iter().filter(|a| a.ty != ExprType::Missing).peekable();
    if typed.peek().is_some() && typed.all(|a| a.unit == DurUnit::Days) {
        DurUnit::Days
    } else {
        DurUnit::None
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
    if let Some(hint) = lower_case_hint(name) {
        msg.push_str(&hint);
    } else if !scored.is_empty() {
        let did = scored.iter().map(|(_, n)| format!("\"{n}\"")).collect::<Vec<_>>().join(", ");
        msg.push_str(&format!(" Did you mean {did}?"));
    }
    msg.push_str(&format!(" Columns: {avail}."));
    FormulaError::new(span, msg)
}

fn unknown_function_error(name: &str, span: Span) -> FormulaError {
    let max_dist = if name.chars().count() <= 3 { 1 } else { 2 };
    let near = FUNCTIONS
        .iter()
        .map(|(n, _)| (edit_distance(name, n), *n))
        .filter(|(d, _)| *d <= max_dist)
        .min_by_key(|(d, _)| *d);
    let hint = match near {
        Some((_, n)) => format!("Did you mean \"{n}\"?"),
        None => {
            format!("Functions: {}.", FUNCTIONS.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", "))
        }
    };
    FormulaError::new(span, format!("Unknown function \"{name}\". {hint}"))
}

fn expect_arity(name: &str, args: &[TExpr], exact: usize, span: Span) -> Result<(), FormulaError> {
    if args.len() != exact {
        let noun = if exact == 1 { "argument" } else { "arguments" };
        return Err(FormulaError::new(span, format!("{name} needs {exact} {noun}, got {}.", args.len())));
    }
    Ok(())
}

fn expect_min_arity(name: &str, args: &[TExpr], min: usize, span: Span) -> Result<(), FormulaError> {
    if args.len() < min {
        return Err(FormulaError::new(
            span,
            format!("{name} needs at least {min} arguments, got {}.", args.len()),
        ));
    }
    Ok(())
}

fn check_expr(expr: &Expr, scope: Scope<'_>) -> Result<TExpr, FormulaError> {
    match &expr.kind {
        ExprKind::Unary { op, expr: inner } => {
            let te = check_expr(inner, scope)?;
            check_unary(*op, te, expr.span, scope.src)
        }
        ExprKind::Binary { .. } => check_chain(expr, scope),
        ExprKind::Call { name, args } => {
            let mut checked = Vec::with_capacity(args.len());
            for arg in args {
                checked.push(check_expr(arg, scope)?);
            }
            check_call(name, checked, expr.span, scope.src)
        }
        _ => check_value(expr, scope),
    }
}

/// `a + b + c` is `(a + b) + c`: go down the left side in a loop, then check
/// from the first value on.
fn check_chain(expr: &Expr, scope: Scope<'_>) -> Result<TExpr, FormulaError> {
    let mut steps = Vec::new();
    let mut first = expr;
    while let ExprKind::Binary { op, left, right } = &first.kind {
        steps.push((*op, right, first.span));
        first = left;
    }
    let mut left = check_expr(first, scope)?;
    for (op, right, span) in steps.into_iter().rev() {
        let right = check_expr(right, scope)?;
        let (ty, unit) = check_binop(op, &left, &right, span, scope.src)?;
        left = TExpr {
            kind: TExprKind::Binary { op, left: Box::new(left), right: Box::new(right) },
            ty,
            unit,
            span,
        };
    }
    Ok(left)
}

/// A constant, `missing` or a column.
fn check_value(expr: &Expr, scope: Scope<'_>) -> Result<TExpr, FormulaError> {
    let (kind, ty) = match &expr.kind {
        ExprKind::Int(v) => (TExprKind::Int(*v), ExprType::Typed(ColumnType::Int)),
        ExprKind::Float(v) => (TExprKind::Float(*v), ExprType::Typed(ColumnType::Float)),
        ExprKind::Bool(v) => (TExprKind::Bool(*v), ExprType::Typed(ColumnType::Bool)),
        ExprKind::Str(s) => (TExprKind::Str(s.clone()), ExprType::Typed(ColumnType::Str)),
        ExprKind::Missing => (TExprKind::Missing, ExprType::Missing),
        ExprKind::Col(name) => match scope.schema.iter().position(|(n, _)| n == name) {
            Some(index) => {
                (TExprKind::Col { index, name: name.clone() }, ExprType::Typed(scope.schema[index].1))
            }
            None => return Err(unknown_column_error(name, expr.span, scope.schema)),
        },
        ExprKind::Unary { .. } | ExprKind::Binary { .. } | ExprKind::Call { .. } => {
            unreachable!("not a plain value")
        }
    };
    Ok(TExpr { kind, ty, unit: DurUnit::None, span: expr.span })
}

fn check_unary(op: UnaryOp, te: TExpr, span: Span, src: &str) -> Result<TExpr, FormulaError> {
    use ColumnType::{Bool, Duration, Float, Int};
    let needs = match (op, te.ty) {
        (_, ExprType::Missing)
        | (UnaryOp::Neg, ExprType::Typed(Int | Float | Duration))
        | (UnaryOp::Not, ExprType::Typed(Bool)) => None,
        (UnaryOp::Neg, _) => Some("- needs a number or duration"),
        (UnaryOp::Not, _) => Some("not needs True/False"),
    };
    if let Some(needs) = needs {
        return Err(FormulaError::new(span, format!("{}; {needs}.", describe_operand(&te, src))));
    }
    let (ty, unit) = (te.ty, te.unit);
    Ok(TExpr { kind: TExprKind::Unary { op, expr: Box::new(te) }, ty, unit, span })
}

/// The side of `tl op tr` that *fits* refuses, or both when only the pair is wrong.
fn operand_error(
    op: BinOp,
    tl: &TExpr,
    tr: &TExpr,
    fits: impl Fn(ExprType) -> bool,
    needs: &str,
    span: Span,
    src: &str,
) -> FormulaError {
    let message = match [tl, tr].into_iter().find(|t| !fits(t.ty)) {
        Some(bad) => format!("{}; {} needs {needs}.", describe_operand(bad, src), op.symbol()),
        None => format!("Cannot use {} with {} and {}.", op.symbol(), tl.ty.label(), tr.ty.label()),
    };
    FormulaError::new(span, message)
}

fn check_binop(
    op: BinOp,
    tl: &TExpr,
    tr: &TExpr,
    span: Span,
    src: &str,
) -> Result<(ExprType, DurUnit), FormulaError> {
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
            (Missing, Typed(Duration)) | (Typed(Duration), Missing) => {
                Ok((Typed(Duration), common_unit([tl, tr])))
            }
            (Typed(Int), Typed(Int)) => Ok((Typed(Int), DurUnit::None)),
            (Typed(Int | Float), Typed(Int | Float)) => Ok((Typed(Float), DurUnit::None)),
            (Typed(Duration), Typed(Duration)) => Ok((Typed(Duration), common_unit([tl, tr]))),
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
                let fits = |ty| matches!(ty, Missing | Typed(Int | Float | Date | Datetime | Duration));
                let mut err = operand_error(op, tl, tr, fits, "numbers, dates or durations", span, src);
                if tl.ty == Typed(Str) || tr.ty == Typed(Str) {
                    err.message.push_str(" Use concat(...) to join text.");
                }
                Err(err)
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
            (Missing, Typed(Duration)) | (Typed(Duration), Missing) => {
                Ok((Typed(Duration), common_unit([tl, tr])))
            }
            (Typed(Int), Typed(Int)) => Ok((Typed(Int), DurUnit::None)),
            (Typed(Int | Float), Typed(Int | Float)) => Ok((Typed(Float), DurUnit::None)),
            (Typed(Date), Typed(Date)) | (Typed(Datetime), Typed(Datetime)) => {
                Ok((Typed(Duration), DurUnit::None))
            }
            (Typed(Duration), Typed(Duration)) => Ok((Typed(Duration), common_unit([tl, tr]))),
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
                let fits = |ty| matches!(ty, Missing | Typed(Int | Float | Duration));
                Err(operand_error(op, tl, tr, fits, "numbers or a duration and a number", span, src))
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
                let fits = |ty| matches!(ty, Missing | Typed(Int | Float | Duration));
                Err(operand_error(op, tl, tr, fits, "numbers or durations", span, src))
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
                let fits = |ty| matches!(ty, Missing | Typed(Int | Float));
                Err(operand_error(op, tl, tr, fits, "numbers", span, src))
            }
        },
        BinOp::Eq | BinOp::NotEq | BinOp::Lt | BinOp::LtEq | BinOp::Gt | BinOp::GtEq => {
            if [tl, tr].iter().any(|t| matches!(t.kind, TExprKind::Missing)) {
                return Err(FormulaError::new(
                    span,
                    "A comparison with missing is always missing. Use is_missing(x).",
                ));
            }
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
                    format!("{}; {} needs True/False.", describe_operand(tl, src), op.symbol()),
                ));
            }
            if !matches!(tr.ty, Missing | Typed(Bool)) {
                return Err(FormulaError::new(
                    tr.span,
                    format!("{}; {} needs True/False.", describe_operand(tr, src), op.symbol()),
                ));
            }
            Ok((Typed(Bool), DurUnit::None))
        }
    }
}

fn check_call(name: &str, args: Vec<TExpr>, span: Span, src: &str) -> Result<TExpr, FormulaError> {
    let func = Builtin::from_name(name).ok_or_else(|| unknown_function_error(name, span))?;
    let (ty, unit) = check_args(func, name, &args, span, src)?;
    Ok(TExpr { kind: TExprKind::Call { func, args }, ty, unit, span })
}

fn check_args(
    func: Builtin,
    name: &str,
    args: &[TExpr],
    span: Span,
    src: &str,
) -> Result<(ExprType, DurUnit), FormulaError> {
    use ColumnType::*;
    use ExprType::{Missing, Typed};

    Ok(match func {
        Builtin::If => {
            expect_arity(name, args, 3, span)?;
            if !matches!(args[0].ty, Missing | Typed(Bool)) {
                return Err(FormulaError::new(
                    args[0].span,
                    format!("{}; if test needs True/False.", describe_operand(&args[0], src)),
                ));
            }
            let Some(ty) = unify(args[1].ty, args[2].ty) else {
                return Err(FormulaError::new(
                    span,
                    format!(
                        "Both branches of if must fit together; got {} and {}.",
                        args[1].ty.label(),
                        args[2].ty.label()
                    ),
                ));
            };
            (ty, common_unit(&args[1..]))
        }
        Builtin::IsMissing => {
            expect_arity(name, args, 1, span)?;
            (Typed(Bool), DurUnit::None)
        }
        Builtin::IsNan => {
            expect_arity(name, args, 1, span)?;
            if !matches!(args[0].ty, Missing | Typed(Float)) {
                return Err(FormulaError::new(
                    args[0].span,
                    format!("{}; is_nan needs Float.", describe_operand(&args[0], src)),
                ));
            }
            (Typed(Bool), DurUnit::None)
        }
        Builtin::Coalesce => {
            expect_min_arity(name, args, 1, span)?;
            let mut acc = Missing;
            for a in args {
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
                acc = next;
            }
            (acc, common_unit(args))
        }
        Builtin::Abs => {
            expect_arity(name, args, 1, span)?;
            match args[0].ty {
                Missing => (Missing, DurUnit::None),
                Typed(Int) => (Typed(Int), DurUnit::None),
                Typed(Float) => (Typed(Float), DurUnit::None),
                Typed(Duration) => (Typed(Duration), args[0].unit),
                _ => {
                    return Err(FormulaError::new(
                        args[0].span,
                        format!("{}; abs needs a number or duration.", describe_operand(&args[0], src)),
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
            if !matches!(args[0].ty, Missing | Typed(Int | Float)) {
                return Err(FormulaError::new(
                    args[0].span,
                    format!("{}; round needs a number.", describe_operand(&args[0], src)),
                ));
            }
            if args.len() == 2 {
                if !matches!(args[1].ty, Missing | Typed(Int)) {
                    return Err(FormulaError::new(
                        args[1].span,
                        format!("{}; round digits must be Integer.", describe_operand(&args[1], src)),
                    ));
                }
                if let TExprKind::Int(d) = args[1].kind
                    && !(0..=15).contains(&d)
                {
                    return Err(FormulaError::new(
                        args[1].span,
                        format!("round digits must be from 0 to 15, got {d}."),
                    ));
                }
                (Typed(Float), DurUnit::None)
            } else if args[0].ty == Missing {
                (Missing, DurUnit::None)
            } else {
                (Typed(Int), DurUnit::None)
            }
        }
        Builtin::Floor | Builtin::Ceil => {
            expect_arity(name, args, 1, span)?;
            if !matches!(args[0].ty, Missing | Typed(Int | Float)) {
                return Err(FormulaError::new(
                    args[0].span,
                    format!("{}; {name} needs a number.", describe_operand(&args[0], src)),
                ));
            }
            if args[0].ty == Missing { (Missing, DurUnit::None) } else { (Typed(Int), DurUnit::None) }
        }
        Builtin::Min | Builtin::Max => {
            expect_arity(name, args, 2, span)?;
            let Some(ty) = unify(args[0].ty, args[1].ty) else {
                return Err(FormulaError::new(
                    span,
                    format!(
                        "{name} needs two matching types; got {} and {}.",
                        args[0].ty.label(),
                        args[1].ty.label()
                    ),
                ));
            };
            (ty, common_unit(args))
        }
        Builtin::Concat => {
            expect_min_arity(name, args, 1, span)?;
            (Typed(Str), DurUnit::None)
        }
        Builtin::Lower | Builtin::Upper | Builtin::Trim => {
            expect_arity(name, args, 1, span)?;
            if !matches!(args[0].ty, Missing | Typed(Str)) {
                return Err(FormulaError::new(
                    args[0].span,
                    format!("{}; {name} needs Text.", describe_operand(&args[0], src)),
                ));
            }
            (Typed(Str), DurUnit::None)
        }
        Builtin::Len => {
            expect_arity(name, args, 1, span)?;
            if !matches!(args[0].ty, Missing | Typed(Str)) {
                return Err(FormulaError::new(
                    args[0].span,
                    format!("{}; len needs Text.", describe_operand(&args[0], src)),
                ));
            }
            (Typed(Int), DurUnit::None)
        }
        Builtin::Contains => {
            expect_arity(name, args, 2, span)?;
            for a in args {
                if !matches!(a.ty, Missing | Typed(Str)) {
                    return Err(FormulaError::new(
                        a.span,
                        format!("{}; contains needs Text.", describe_operand(a, src)),
                    ));
                }
            }
            (Typed(Bool), DurUnit::None)
        }
        Builtin::Replace => {
            expect_arity(name, args, 3, span)?;
            for a in args {
                if !matches!(a.ty, Missing | Typed(Str)) {
                    return Err(FormulaError::new(
                        a.span,
                        format!("{}; replace needs Text.", describe_operand(a, src)),
                    ));
                }
            }
            if let TExprKind::Str(old) = &args[1].kind
                && old.is_empty()
            {
                return Err(FormulaError::new(args[1].span, "replace old text must not be empty."));
            }
            (Typed(Str), DurUnit::None)
        }
        Builtin::Date => {
            expect_arity(name, args, 3, span)?;
            for a in args {
                if !matches!(a.ty, Missing | Typed(Int)) {
                    return Err(FormulaError::new(
                        a.span,
                        format!("{}; date needs Integer year, month, and day.", describe_operand(a, src)),
                    ));
                }
            }
            (Typed(Date), DurUnit::None)
        }
        Builtin::Year | Builtin::Month | Builtin::Day => {
            expect_arity(name, args, 1, span)?;
            if !matches!(args[0].ty, Missing | Typed(Date | Datetime)) {
                return Err(FormulaError::new(
                    args[0].span,
                    format!("{}; {name} needs Date or Date and time.", describe_operand(&args[0], src)),
                ));
            }
            (Typed(Int), DurUnit::None)
        }
        Builtin::Days | Builtin::Hours | Builtin::Minutes | Builtin::Seconds => {
            expect_arity(name, args, 1, span)?;
            if !matches!(args[0].ty, Missing | Typed(Int)) {
                return Err(FormulaError::new(
                    args[0].span,
                    format!("{}; {name} needs Integer.", describe_operand(&args[0], src)),
                ));
            }
            let u = if func == Builtin::Days { DurUnit::Days } else { DurUnit::None };
            (Typed(Duration), u)
        }
    })
}
