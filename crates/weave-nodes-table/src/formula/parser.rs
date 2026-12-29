// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Recursive-descent parser for the Calculate Column formula language.

use super::tokens::{Span, Token, TokenKind};
use super::{FormulaError, MAX_NESTING_DEPTH};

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
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    depth: usize,
}

pub fn parse(tokens: &[Token]) -> Result<Expr, FormulaError> {
    let mut p = Parser { tokens, pos: 0, depth: 0 };
    if matches!(p.peek().kind, TokenKind::Eof) {
        return Err(FormulaError::new(Span::new(0, 0), "Formula is empty."));
    }
    let expr = p.parse_or()?;
    let tok = p.peek();
    if !matches!(tok.kind, TokenKind::Eof) {
        return Err(FormulaError::new(
            tok.span,
            format!("Unexpected {} after expression.", describe_token(&tok.kind)),
        ));
    }
    Ok(expr)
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
        if self.depth > MAX_NESTING_DEPTH {
            return Err(FormulaError::new(
                span,
                format!("Formula is nested too deeply (limit is {MAX_NESTING_DEPTH} levels)."),
            ));
        }
        Ok(())
    }

    fn exit_depth(&mut self) {
        self.depth -= 1;
    }

    // 8. or
    fn parse_or(&mut self) -> Result<Expr, FormulaError> {
        let mut left = self.parse_and()?;
        while matches!(self.peek().kind, TokenKind::Or) {
            self.advance();
            let right = self.parse_and()?;
            let span = left.span.merge(right.span);
            left = Expr {
                kind: ExprKind::Binary { op: BinOp::Or, left: Box::new(left), right: Box::new(right) },
                span,
            };
        }
        Ok(left)
    }

    // 7. and
    fn parse_and(&mut self) -> Result<Expr, FormulaError> {
        let mut left = self.parse_not()?;
        while matches!(self.peek().kind, TokenKind::And) {
            self.advance();
            let right = self.parse_not()?;
            let span = left.span.merge(right.span);
            left = Expr {
                kind: ExprKind::Binary { op: BinOp::And, left: Box::new(left), right: Box::new(right) },
                span,
            };
        }
        Ok(left)
    }

    // 6. not
    fn parse_not(&mut self) -> Result<Expr, FormulaError> {
        if matches!(self.peek().kind, TokenKind::Not) {
            let tok = self.advance();
            self.enter_depth(tok.span)?;
            let expr = self.parse_not()?;
            self.exit_depth();
            let span = tok.span.merge(expr.span);
            return Ok(Expr { kind: ExprKind::Unary { op: UnaryOp::Not, expr: Box::new(expr) }, span });
        }
        self.parse_cmp()
    }

    // 5. == != < <= > >=
    fn parse_cmp(&mut self) -> Result<Expr, FormulaError> {
        let mut left = self.parse_add()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::EqEq => BinOp::Eq,
                TokenKind::NotEq => BinOp::NotEq,
                TokenKind::Lt => BinOp::Lt,
                TokenKind::LtEq => BinOp::LtEq,
                TokenKind::Gt => BinOp::Gt,
                TokenKind::GtEq => BinOp::GtEq,
                _ => break,
            };
            self.advance();
            let right = self.parse_add()?;
            let span = left.span.merge(right.span);
            left = Expr { kind: ExprKind::Binary { op, left: Box::new(left), right: Box::new(right) }, span };
        }
        Ok(left)
    }

    // 4. + -
    fn parse_add(&mut self) -> Result<Expr, FormulaError> {
        let mut left = self.parse_mul()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Plus => BinOp::Add,
                TokenKind::Minus => BinOp::Sub,
                _ => break,
            };
            self.advance();
            let right = self.parse_mul()?;
            let span = left.span.merge(right.span);
            left = Expr { kind: ExprKind::Binary { op, left: Box::new(left), right: Box::new(right) }, span };
        }
        Ok(left)
    }

    // 3. * / %
    fn parse_mul(&mut self) -> Result<Expr, FormulaError> {
        let mut left = self.parse_unary()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Star => BinOp::Mul,
                TokenKind::Slash => BinOp::Div,
                TokenKind::Percent => BinOp::Rem,
                _ => break,
            };
            self.advance();
            let right = self.parse_unary()?;
            let span = left.span.merge(right.span);
            left = Expr { kind: ExprKind::Binary { op, left: Box::new(left), right: Box::new(right) }, span };
        }
        Ok(left)
    }

    // 2. unary -x
    fn parse_unary(&mut self) -> Result<Expr, FormulaError> {
        if matches!(self.peek().kind, TokenKind::Minus) {
            let tok = self.advance();
            if matches!(self.peek().kind, TokenKind::IntMinMag) {
                let mag = self.advance();
                return Ok(Expr { kind: ExprKind::Int(i64::MIN), span: tok.span.merge(mag.span) });
            }
            self.enter_depth(tok.span)?;
            let expr = self.parse_unary()?;
            self.exit_depth();
            let span = tok.span.merge(expr.span);
            return Ok(Expr { kind: ExprKind::Unary { op: UnaryOp::Neg, expr: Box::new(expr) }, span });
        }
        self.parse_primary()
    }

    // 1. primary: (), literals, column refs, function calls
    fn parse_primary(&mut self) -> Result<Expr, FormulaError> {
        let tok = self.advance();
        match &tok.kind {
            TokenKind::Int(v) => Ok(Expr { kind: ExprKind::Int(*v), span: tok.span }),
            TokenKind::IntMinMag => Err(FormulaError::new(
                tok.span,
                "Integer 9223372036854775808 is outside the 64-bit integer range.",
            )),
            TokenKind::Float(v) => Ok(Expr { kind: ExprKind::Float(*v), span: tok.span }),
            TokenKind::Str(s) => Ok(Expr { kind: ExprKind::Str(s.clone()), span: tok.span }),
            TokenKind::True => Ok(Expr { kind: ExprKind::Bool(true), span: tok.span }),
            TokenKind::False => Ok(Expr { kind: ExprKind::Bool(false), span: tok.span }),
            TokenKind::Missing => Ok(Expr { kind: ExprKind::Missing, span: tok.span }),
            TokenKind::BracketCol(name) => Ok(Expr { kind: ExprKind::Col(name.clone()), span: tok.span }),
            TokenKind::Ident(name) => {
                if matches!(self.peek().kind, TokenKind::LParen) {
                    let lparen = self.advance();
                    self.enter_depth(lparen.span)?;
                    let mut args = Vec::new();
                    if !matches!(self.peek().kind, TokenKind::RParen) {
                        loop {
                            args.push(self.parse_or()?);
                            if matches!(self.peek().kind, TokenKind::Comma) {
                                self.advance();
                            } else {
                                break;
                            }
                        }
                    }
                    let close = self.peek();
                    if !matches!(close.kind, TokenKind::RParen) {
                        self.exit_depth();
                        return Err(FormulaError::new(
                            close.span,
                            format!(
                                "Expected \")\" or \",\" in call to {name}, found {}.",
                                describe_token(&close.kind)
                            ),
                        ));
                    }
                    let close = self.advance();
                    self.exit_depth();
                    Ok(Expr {
                        kind: ExprKind::Call { name: name.clone(), args },
                        span: tok.span.merge(close.span),
                    })
                } else {
                    Ok(Expr { kind: ExprKind::Col(name.clone()), span: tok.span })
                }
            }
            TokenKind::LParen => {
                self.enter_depth(tok.span)?;
                let expr = self.parse_or()?;
                let close = self.peek();
                if !matches!(close.kind, TokenKind::RParen) {
                    self.exit_depth();
                    return Err(FormulaError::new(
                        close.span,
                        format!("Expected closing \")\", found {}.", describe_token(&close.kind)),
                    ));
                }
                let close = self.advance();
                self.exit_depth();
                Ok(Expr { kind: expr.kind, span: tok.span.merge(close.span) })
            }
            other => Err(FormulaError::new(
                tok.span,
                format!("Expected a value, column name, or \"(\", found {}.", describe_token(other)),
            )),
        }
    }
}
