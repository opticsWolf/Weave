// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Recursive-descent parser for the Calculate Column formula language.

use super::tokens::{Span, Token, TokenKind};
use super::{FormulaError, MAX_NESTING_DEPTH, MAX_OPEN_OPERANDS, MAX_STEPS};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    And,
    Or,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::Eq => "==",
            BinOp::NotEq => "!=",
            BinOp::Lt => "<",
            BinOp::LtEq => "<=",
            BinOp::Gt => ">",
            BinOp::GtEq => ">=",
            BinOp::And => "and",
            BinOp::Or => "or",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Missing,
    Col(String),
    Unary { op: UnaryOp, expr: Box<Expr> },
    Binary { op: BinOp, left: Box<Expr>, right: Box<Expr> },
    Call { name: String, args: Vec<Expr> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
    /// Steps from here down to the deepest value.
    steps: usize,
}

impl Expr {
    fn new(kind: ExprKind, span: Span) -> Self {
        let steps = 1 + match &kind {
            ExprKind::Unary { expr, .. } => expr.steps,
            ExprKind::Binary { left, right, .. } => left.steps.max(right.steps),
            ExprKind::Call { args, .. } => args.iter().map(|a| a.steps).max().unwrap_or(0),
            _ => 0,
        };
        Self { kind, span, steps }
    }
}

/// How strongly the operators bind, the weakest first (`docs/TABLES_PLAN.md` §3.6).
const OR: u8 = 1;
const AND: u8 = 2;
const NOT: u8 = 3;
const COMPARE: u8 = 4;
const ADD: u8 = 5;
const MULTIPLY: u8 = 6;

fn binary_op(kind: &TokenKind) -> Option<(BinOp, u8)> {
    Some(match kind {
        TokenKind::Or => (BinOp::Or, OR),
        TokenKind::And => (BinOp::And, AND),
        TokenKind::EqEq => (BinOp::Eq, COMPARE),
        TokenKind::NotEq => (BinOp::NotEq, COMPARE),
        TokenKind::Lt => (BinOp::Lt, COMPARE),
        TokenKind::LtEq => (BinOp::LtEq, COMPARE),
        TokenKind::Gt => (BinOp::Gt, COMPARE),
        TokenKind::GtEq => (BinOp::GtEq, COMPARE),
        TokenKind::Plus => (BinOp::Add, ADD),
        TokenKind::Minus => (BinOp::Sub, ADD),
        TokenKind::Star => (BinOp::Mul, MULTIPLY),
        TokenKind::Slash => (BinOp::Div, MULTIPLY),
        TokenKind::Percent => (BinOp::Rem, MULTIPLY),
        _ => return None,
    })
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    depth: usize,
    open: usize,
}

pub fn parse(tokens: &[Token]) -> Result<Expr, FormulaError> {
    let mut p = Parser { tokens, pos: 0, depth: 0, open: 0 };
    if matches!(p.peek().kind, TokenKind::Eof) {
        return Err(FormulaError::new(Span::new(0, 0), "Formula is empty."));
    }
    let expr = p.parse_from(OR)?;
    let tok = p.peek();
    if !matches!(tok.kind, TokenKind::Eof) {
        let hint = match &tok.kind {
            TokenKind::Ident(word) => lower_case_hint(word).unwrap_or_default(),
            _ => String::new(),
        };
        return Err(FormulaError::new(
            tok.span,
            format!("Unexpected {} after a complete formula.{hint}", describe_token(&tok.kind)),
        ));
    }
    Ok(expr)
}

/// ` Write "and" in lower case.` when *word* is a word of the language in capitals.
pub(super) fn lower_case_hint(word: &str) -> Option<String> {
    let lower = word.to_lowercase();
    (lower != word && matches!(lower.as_str(), "and" | "or" | "not" | "true" | "false" | "missing"))
        .then(|| format!(" Write \"{lower}\" in lower case."))
}

fn describe_token(kind: &TokenKind) -> String {
    match kind {
        TokenKind::Ident(s) => format!("{s:?}"),
        TokenKind::BracketCol(s) => format!("[{s}]"),
        TokenKind::Int(i) => i.to_string(),
        TokenKind::IntMinMag => "9223372036854775808".into(),
        TokenKind::Float(f) => f.to_string(),
        TokenKind::Str(s) => format!("{s:?}"),
        TokenKind::True => "\"true\"".into(),
        TokenKind::False => "\"false\"".into(),
        TokenKind::Missing => "\"missing\"".into(),
        TokenKind::Not => "\"not\"".into(),
        TokenKind::And => "\"and\"".into(),
        TokenKind::Or => "\"or\"".into(),
        TokenKind::LParen => "\"(\"".into(),
        TokenKind::RParen => "\")\"".into(),
        TokenKind::Comma => "\",\"".into(),
        TokenKind::Plus => "\"+\"".into(),
        TokenKind::Minus => "\"-\"".into(),
        TokenKind::Star => "\"*\"".into(),
        TokenKind::Slash => "\"/\"".into(),
        TokenKind::Percent => "\"%\"".into(),
        TokenKind::EqEq => "\"==\"".into(),
        TokenKind::NotEq => "\"!=\"".into(),
        TokenKind::Lt => "\"<\"".into(),
        TokenKind::LtEq => "\"<=\"".into(),
        TokenKind::Gt => "\">\"".into(),
        TokenKind::GtEq => "\">=\"".into(),
        TokenKind::Eof => "end of formula".into(),
    }
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &'a Token {
        self.tokens.get(self.pos).unwrap_or_else(|| self.tokens.last().expect("EOF token"))
    }

    fn advance(&mut self) -> &'a Token {
        let tok = self.peek();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn enter_depth(&mut self, span: Span) -> Result<(), FormulaError> {
        self.depth += 1;
        if self.depth > MAX_NESTING_DEPTH { Err(too_deep(span)) } else { Ok(()) }
    }

    fn exit_depth(&mut self) {
        self.depth -= 1;
    }

    /// Everything that binds at least as strongly as *least*. A chain of one
    /// strength is read in this loop, not one level deeper for every term.
    ///
    /// This function, [`Self::parse_unary`] and [`Self::parse_primary`] call
    /// each other once per level of nesting. Whatever builds a value or a
    /// message is in functions of its own, to keep one level small.
    fn parse_from(&mut self, least: u8) -> Result<Expr, FormulaError> {
        self.open += 1;
        if self.open > MAX_OPEN_OPERANDS {
            return Err(too_deep(self.peek().span));
        }
        let mut left = if least <= NOT && matches!(self.peek().kind, TokenKind::Not) {
            self.parse_prefix(UnaryOp::Not)?
        } else {
            self.parse_unary()?
        };
        while let Some((op, strength)) = binary_op(&self.peek().kind) {
            if strength < least {
                break;
            }
            self.advance();
            let right = self.parse_from(strength + 1)?;
            left = join(op, left, right)?;
        }
        self.open -= 1;
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, FormulaError> {
        if !matches!(self.peek().kind, TokenKind::Minus) {
            return self.parse_primary();
        }
        // The smallest integer has no positive counterpart to negate.
        if matches!(self.tokens.get(self.pos + 1).map(|t| &t.kind), Some(TokenKind::IntMinMag)) {
            let span = self.advance().span.merge(self.advance().span);
            return Ok(Expr::new(ExprKind::Int(i64::MIN), span));
        }
        self.parse_prefix(UnaryOp::Neg)
    }

    /// `-x` or `not x`, with the sign next.
    fn parse_prefix(&mut self, op: UnaryOp) -> Result<Expr, FormulaError> {
        let start = self.advance().span;
        self.enter_depth(start)?;
        let expr = match op {
            UnaryOp::Neg => self.parse_unary()?,
            UnaryOp::Not => self.parse_from(NOT)?,
        };
        self.exit_depth();
        let span = start.merge(expr.span);
        Ok(Expr::new(ExprKind::Unary { op, expr: Box::new(expr) }, span))
    }

    fn parse_primary(&mut self) -> Result<Expr, FormulaError> {
        let tok = self.advance();
        match &tok.kind {
            TokenKind::LParen => self.parse_group(tok.span),
            TokenKind::Ident(name) if matches!(self.peek().kind, TokenKind::LParen) => {
                self.parse_call(name, tok.span)
            }
            _ => plain_value(tok),
        }
    }

    /// The rest of `( ... )`, after the opening bracket at *start*.
    fn parse_group(&mut self, start: Span) -> Result<Expr, FormulaError> {
        self.enter_depth(start)?;
        let mut expr = self.parse_from(OR)?;
        self.exit_depth();
        expr.span = start.merge(self.close("closing \")\"", "")?);
        Ok(expr)
    }

    /// The arguments of *name*, which is at *start*.
    fn parse_call(&mut self, name: &str, start: Span) -> Result<Expr, FormulaError> {
        let open = self.advance().span;
        self.enter_depth(open)?;
        let mut args = Vec::new();
        if !matches!(self.peek().kind, TokenKind::RParen) {
            loop {
                args.push(self.parse_from(OR)?);
                if !matches!(self.peek().kind, TokenKind::Comma) {
                    break;
                }
                self.advance();
            }
        }
        self.exit_depth();
        let end = self.close("\")\" or \",\" in call to ", name)?;
        Ok(Expr::new(ExprKind::Call { name: name.to_string(), args }, start.merge(end)))
    }

    /// Take a `)`, or say what was *expected*.
    fn close(&mut self, expected: &str, name: &str) -> Result<Span, FormulaError> {
        let tok = self.peek();
        if !matches!(tok.kind, TokenKind::RParen) {
            let found = describe_token(&tok.kind);
            return Err(FormulaError::new(tok.span, format!("Expected {expected}{name}, found {found}.")));
        }
        Ok(self.advance().span)
    }
}

fn too_deep(span: Span) -> FormulaError {
    let message = format!(
        "Formula is nested too deeply (limit is {MAX_NESTING_DEPTH} levels). Split it into several columns."
    );
    FormulaError::new(span, message)
}

fn join(op: BinOp, left: Expr, right: Expr) -> Result<Expr, FormulaError> {
    let span = left.span.merge(right.span);
    let expr = Expr::new(ExprKind::Binary { op, left: Box::new(left), right: Box::new(right) }, span);
    if expr.steps > MAX_STEPS {
        return Err(FormulaError::new(
            span,
            format!(
                "Formula has too many steps in a row (limit is {MAX_STEPS}). Split it into several columns."
            ),
        ));
    }
    Ok(expr)
}

/// A constant, `missing` or a column.
fn plain_value(tok: &Token) -> Result<Expr, FormulaError> {
    let kind = match &tok.kind {
        TokenKind::Int(v) => ExprKind::Int(*v),
        TokenKind::Float(v) => ExprKind::Float(*v),
        TokenKind::Str(s) => ExprKind::Str(s.clone()),
        TokenKind::True => ExprKind::Bool(true),
        TokenKind::False => ExprKind::Bool(false),
        TokenKind::Missing => ExprKind::Missing,
        TokenKind::Ident(name) | TokenKind::BracketCol(name) => ExprKind::Col(name.clone()),
        TokenKind::IntMinMag => {
            return Err(FormulaError::new(
                tok.span,
                "Integer 9223372036854775808 is outside the 64-bit integer range.",
            ));
        }
        other => {
            return Err(FormulaError::new(
                tok.span,
                format!("Expected a value, column name, or \"(\", found {}.", describe_token(other)),
            ));
        }
    };
    Ok(Expr::new(kind, tok.span))
}
