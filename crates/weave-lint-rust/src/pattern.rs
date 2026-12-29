// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Shared pattern and format-text helpers used by the tier-3 rules and walker.

use crate::{ends_with, path_text};

pub(crate) fn unwrap_expr(mut expr: &syn::Expr) -> &syn::Expr {
    loop {
        match expr {
            syn::Expr::Paren(p) => expr = &p.expr,
            syn::Expr::Group(g) => expr = &g.expr,
            syn::Expr::Reference(r) => expr = &r.expr,
            _ => return expr,
        }
    }
}

/// Turn a Rust format template into the text a person sees by replacing
/// `{...}` placeholders with `...` and unescaping `{{` / `}}`.
pub(crate) fn humanize_format(fmt: &str) -> String {
    let mut out = String::with_capacity(fmt.len());
    let mut chars = fmt.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' => {
                if chars.peek() == Some(&'{') {
                    chars.next();
                    out.push('{');
                } else {
                    let mut depth = 1usize;
                    for inner in chars.by_ref() {
                        if inner == '{' {
                            depth += 1;
                        } else if inner == '}' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                    }
                    out.push_str("...");
                }
            }
            '}' => {
                if chars.peek() == Some(&'}') {
                    chars.next();
                }
                out.push('}');
            }
            other => out.push(other),
        }
    }
    out
}

pub(crate) fn is_err_pattern(pat: &syn::Pat) -> bool {
    match pat {
        syn::Pat::TupleStruct(ts) => ends_with(&path_text(&ts.path), "Err"),
        syn::Pat::Path(p) => ends_with(&path_text(&p.path), "Err"),
        syn::Pat::Paren(p) => is_err_pattern(&p.pat),
        syn::Pat::Reference(r) => is_err_pattern(&r.pat),
        _ => false,
    }
}

pub(crate) fn cond_has_err_let(cond: &syn::Expr) -> bool {
    match unwrap_expr(cond) {
        syn::Expr::Let(l) => is_err_pattern(&l.pat),
        syn::Expr::Binary(b) if matches!(b.op, syn::BinOp::And(_)) => {
            cond_has_err_let(&b.left) || cond_has_err_let(&b.right)
        }
        _ => false,
    }
}

pub(crate) fn cond_err_let_var(cond: &syn::Expr) -> Option<String> {
    match unwrap_expr(cond) {
        syn::Expr::Let(l) if is_err_pattern(&l.pat) => {
            if let syn::Expr::Path(p) = unwrap_expr(&l.expr) {
                return p.path.get_ident().map(ToString::to_string);
            }
            None
        }
        syn::Expr::Binary(b) if matches!(b.op, syn::BinOp::And(_)) => {
            cond_err_let_var(&b.left).or_else(|| cond_err_let_var(&b.right))
        }
        _ => None,
    }
}
