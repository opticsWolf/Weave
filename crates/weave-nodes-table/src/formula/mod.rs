// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Calculate Column formula language (`docs/TABLES_PLAN.md` §3.6).
//!
//! This module has no imports from node implementations so it can be tested
//! and called independently (for example by the window for live formula checks).

pub mod eval;
pub mod parser;
pub mod tokens;
pub mod types;

#[cfg(test)]
mod tests;

use weave_core::table::{Column, ColumnType, Table};

pub use tokens::Span;

/// Maximum formula length in characters.
pub const MAX_FORMULA_LEN: usize = 10_000;

/// Maximum nesting depth of parentheses, unary operators, and function calls.
pub const MAX_NESTING_DEPTH: usize = 100;

/// Error returned by lexing, parsing, type checking, or evaluating a formula.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FormulaError {
    pub span: Span,
    pub message: String,
}

impl FormulaError {
    pub fn new(span: Span, message: impl Into<String>) -> Self {
        Self { span, message: message.into() }
    }
}

impl std::fmt::Display for FormulaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for FormulaError {}

/// Parse and type-check *src* against *schema*. Used both by the node before
/// evaluating and by the window while typing.
pub fn check_formula(src: &str, schema: &[(String, ColumnType)]) -> Result<ColumnType, FormulaError> {
    if src.chars().count() > MAX_FORMULA_LEN {
        return Err(FormulaError::new(
            Span::new(0, MAX_FORMULA_LEN),
            format!("Formula is too long (limit is {MAX_FORMULA_LEN} characters)."),
        ));
    }
    let toks = tokens::tokenize(src)?;
    let ast = parser::parse(&toks)?;
    let checked = types::check(&ast, schema)?;
    match checked.ty {
        types::ExprType::Typed(t) => Ok(t),
        types::ExprType::Missing => Err(FormulaError::new(
            checked.span,
            "A formula that is only missing has no type. Use a typed value such as if(...) or coalesce(...).",
        )),
    }
}

/// Parse and type-check *src* against `(name, type_label)` pairs reported by
/// a table display. Unknown type labels are treated as `Text`.
pub fn check_formula_labels(src: &str, schema: &[(&str, &str)]) -> Result<(), FormulaError> {
    let typed: Vec<(String, ColumnType)> = schema
        .iter()
        .map(|(n, ty)| (n.to_string(), ColumnType::from_label(ty).unwrap_or(ColumnType::Str)))
        .collect();
    check_formula(src, &typed).map(|_| ())
}

/// Evaluate *src* against *table*, returning the resulting [`Column`] and its
/// static [`ColumnType`].
pub fn eval_formula(
    src: &str,
    table: &Table,
    cancelled: &dyn Fn() -> bool,
) -> Result<(Column, ColumnType), FormulaError> {
    if src.chars().count() > MAX_FORMULA_LEN {
        return Err(FormulaError::new(
            Span::new(0, MAX_FORMULA_LEN),
            format!("Formula is too long (limit is {MAX_FORMULA_LEN} characters)."),
        ));
    }
    let schema: Vec<(String, ColumnType)> =
        table.names().iter().zip(table.columns()).map(|(n, c)| (n.clone(), c.column_type())).collect();
    let toks = tokens::tokenize(src)?;
    let ast = parser::parse(&toks)?;
    let checked = types::check(&ast, &schema)?;
    let out_type = match checked.ty {
        types::ExprType::Typed(t) => t,
        types::ExprType::Missing => {
            return Err(FormulaError::new(
                checked.span,
                "A formula that is only missing has no type. Use a typed value such as if(...) or coalesce(...).",
            ));
        }
    };
    let col = eval::eval(&checked, out_type, src, table, cancelled)?;
    Ok((col, out_type))
}
