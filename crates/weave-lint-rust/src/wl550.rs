// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! WL550: `compute` shows a "Waiting ..." or "Connect ..." text and returns an
//! empty array, list, dictionary, text or 0 instead of `Value::None`.
//!
//! Uses the unified [`crate::walk::Walker`].

use std::collections::HashMap;

use syn::spanned::Spanned;

use crate::pattern::humanize_format;
use crate::walk::{Scope, Walker};
use crate::{ends_with, path_text};

fn is_waiting_text(text: &str) -> bool {
    let lower = text.trim_start().to_ascii_lowercase();
    for prefix in ["waiting", "connect"] {
        if let Some(rest) = lower.strip_prefix(prefix)
            && rest.chars().next().is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_')
        {
            return true;
        }
    }
    false
}

pub(crate) fn extract_waiting_text(expr: &syn::Expr) -> Option<String> {
    match expr {
        syn::Expr::Reference(r) => extract_waiting_text(&r.expr),
        syn::Expr::Paren(p) => extract_waiting_text(&p.expr),
        syn::Expr::Group(g) => extract_waiting_text(&g.expr),
        syn::Expr::MethodCall(m)
            if matches!(m.method.to_string().as_str(), "into" | "to_string" | "to_owned" | "as_str")
                && m.args.is_empty() =>
        {
            extract_waiting_text(&m.receiver)
        }
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = &*c.func {
                let text = path_text(&p.path);
                if (ends_with(&text, "Value::str") || ends_with(&text, "String::from"))
                    && let Some(arg) = c.args.first()
                {
                    return extract_waiting_text(arg);
                }
            }
            None
        }
        syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(s), .. }) => {
            let val = s.value();
            is_waiting_text(&val).then_some(val)
        }
        syn::Expr::Macro(m) => {
            if ends_with(&path_text(&m.mac.path), "format")
                && let Ok(lit) = syn::parse2::<syn::LitStr>(
                    m.mac.tokens.clone().into_iter().take(1).collect::<proc_macro2::TokenStream>(),
                )
            {
                let val = lit.value();
                if is_waiting_text(&val) {
                    return Some(humanize_format(&val));
                }
            }
            None
        }
        _ => None,
    }
}

fn is_zero_lit(expr: &syn::Expr) -> bool {
    match expr {
        syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Int(i), .. }) => {
            i.base10_parse::<i128>().ok() == Some(0)
        }
        syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Float(f), .. }) => {
            f.base10_parse::<f64>().ok() == Some(0.0)
        }
        syn::Expr::Unary(syn::ExprUnary { op: syn::UnOp::Neg(_), expr, .. }) => is_zero_lit(expr),
        _ => false,
    }
}

fn is_empty_str_lit(expr: &syn::Expr) -> bool {
    matches!(expr, syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(s), .. }) if s.value().is_empty())
}

fn is_empty_vec_expr(expr: &syn::Expr) -> bool {
    match expr {
        syn::Expr::Array(a) => a.elems.is_empty(),
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = &*c.func {
                ends_with(&path_text(&p.path), "Vec::new") && c.args.is_empty()
            } else {
                false
            }
        }
        syn::Expr::Macro(m) => ends_with(&path_text(&m.mac.path), "vec") && m.mac.tokens.is_empty(),
        _ => false,
    }
}

fn is_empty_map_expr(expr: &syn::Expr) -> bool {
    match expr {
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = &*c.func {
                let text = path_text(&p.path);
                c.args.is_empty()
                    && (ends_with(&text, "BTreeMap::new")
                        || ends_with(&text, "HashMap::new")
                        || ends_with(&text, "Map::new")
                        || ends_with(&text, "Default::default")
                        || ends_with(&text, "ValueMap::new"))
            } else {
                false
            }
        }
        syn::Expr::Macro(m) => {
            ends_with(&path_text(&m.mac.path), "json") && m.mac.tokens.to_string().trim() == "{}"
        }
        _ => false,
    }
}

/// If *expr* constructs an empty value (empty array, list, dictionary, text,
/// or 0), return a short human-readable label for it.
pub(crate) fn empty_value_kind(expr: &syn::Expr) -> Option<&'static str> {
    match expr {
        syn::Expr::Paren(p) => empty_value_kind(&p.expr),
        syn::Expr::Group(g) => empty_value_kind(&g.expr),
        syn::Expr::Reference(r) => empty_value_kind(&r.expr),
        syn::Expr::MethodCall(m)
            if matches!(m.method.to_string().as_str(), "into" | "to_string" | "to_owned" | "to_value")
                && m.args.is_empty() =>
        {
            empty_value_kind(&m.receiver)
        }
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = &*c.func {
                let text = path_text(&p.path);
                if ends_with(&text, "Value::None") || ends_with(&text, "V::None") {
                    return None;
                }
                if ends_with(&text, "Value::Int") || ends_with(&text, "V::Int") {
                    return c.args.first().is_some_and(is_zero_lit).then_some("0");
                }
                if ends_with(&text, "Value::Float") || ends_with(&text, "V::Float") {
                    return c.args.first().is_some_and(is_zero_lit).then_some("0.0");
                }
                if ends_with(&text, "Value::str")
                    || ends_with(&text, "V::str")
                    || ends_with(&text, "Value::Str")
                    || ends_with(&text, "V::Str")
                    || ends_with(&text, "String::from")
                {
                    if let Some(arg) = c.args.first()
                        && (is_empty_str_lit(arg) || empty_value_kind(arg) == Some("an empty text"))
                    {
                        return Some("an empty text");
                    }
                    return None;
                }
                if ends_with(&text, "String::new") && c.args.is_empty() {
                    return Some("an empty text");
                }
                if ends_with(&text, "Value::list")
                    || ends_with(&text, "V::list")
                    || ends_with(&text, "Value::List")
                    || ends_with(&text, "V::List")
                {
                    if let Some(arg) = c.args.first()
                        && is_empty_vec_expr(arg)
                    {
                        return Some("an empty list");
                    }
                    return None;
                }
                if ends_with(&text, "Value::map")
                    || ends_with(&text, "V::map")
                    || ends_with(&text, "Value::Map")
                    || ends_with(&text, "V::Map")
                {
                    if let Some(arg) = c.args.first()
                        && is_empty_map_expr(arg)
                    {
                        return Some("an empty dictionary");
                    }
                    return None;
                }
                if ends_with(&text, "empty")
                    || ends_with(&text, "Nd::empty")
                    || ends_with(&text, "Array::empty")
                    || ends_with(&text, "Array::zeros")
                {
                    return Some("an empty array");
                }
                if ends_with(&text, "Ok")
                    || ends_with(&text, "KernelOutput::Scalar")
                    || ends_with(&text, "done")
                    || ends_with(&text, "out")
                {
                    for arg in &c.args {
                        if let Some(kind) = find_empty_output(arg, None) {
                            return Some(kind);
                        }
                    }
                }
            }
            None
        }
        _ => None,
    }
}

fn find_empty_output(
    expr: &syn::Expr,
    empty_vars: Option<&HashMap<String, &'static str>>,
) -> Option<&'static str> {
    if let Some(kind) = empty_value_kind(expr) {
        return Some(kind);
    }
    if let Some(vars) = empty_vars
        && let syn::Expr::Path(p) = expr
        && let Some(id) = p.path.get_ident()
        && let Some(&kind) = vars.get(&id.to_string())
    {
        return Some(kind);
    }
    match expr {
        syn::Expr::Array(a) => {
            for elem in &a.elems {
                if let syn::Expr::Tuple(t) = elem
                    && let Some(val) = t.elems.iter().nth(1)
                    && let Some(kind) = find_empty_output(val, empty_vars)
                {
                    return Some(kind);
                }
            }
            None
        }
        syn::Expr::Tuple(t) => t.elems.iter().nth(1).and_then(|v| find_empty_output(v, empty_vars)),
        syn::Expr::Call(c) => c.args.iter().find_map(|a| find_empty_output(a, empty_vars)),
        syn::Expr::MethodCall(m) => {
            if matches!(m.method.to_string().as_str(), "into" | "to_vec") {
                find_empty_output(&m.receiver, empty_vars)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn find_empty_output_var(
    expr: &syn::Expr,
    empty_vars: &HashMap<String, &'static str>,
) -> Option<(String, &'static str)> {
    if let syn::Expr::Path(p) = expr
        && let Some(id) = p.path.get_ident()
    {
        let name = id.to_string();
        if let Some(&kind) = empty_vars.get(&name) {
            return Some((name, kind));
        }
    }
    match expr {
        syn::Expr::Array(a) => {
            for elem in &a.elems {
                if let syn::Expr::Tuple(t) = elem
                    && let Some(val) = t.elems.iter().nth(1)
                    && let Some(found) = find_empty_output_var(val, empty_vars)
                {
                    return Some(found);
                }
            }
            None
        }
        syn::Expr::Tuple(t) => t.elems.iter().nth(1).and_then(|v| find_empty_output_var(v, empty_vars)),
        syn::Expr::Call(c) => c.args.iter().find_map(|a| find_empty_output_var(a, empty_vars)),
        syn::Expr::MethodCall(m) => {
            if matches!(m.method.to_string().as_str(), "into" | "to_vec") {
                find_empty_output_var(&m.receiver, empty_vars)
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(crate) fn returned_empty_value(
    rest: &[syn::Stmt],
    empty_vars: &HashMap<String, &'static str>,
) -> Option<(&'static str, usize)> {
    if let Some(ret_stmt) = rest.iter().find_map(|s| match s {
        syn::Stmt::Expr(syn::Expr::Return(r), _) => Some(r),
        _ => None,
    }) {
        if let Some(expr) = ret_stmt.expr.as_deref()
            && let Some(kind) = find_empty_output(expr, Some(empty_vars))
        {
            return Some((kind, ret_stmt.span().start().line));
        }
        return None;
    }
    if let Some(syn::Stmt::Expr(tail, None)) = rest.last()
        && let Some(kind) = find_empty_output(tail, Some(empty_vars))
    {
        return Some((kind, tail.span().start().line));
    }
    None
}

pub(crate) fn block_return_empty_var(
    block: &syn::Block,
    empty_vars: &HashMap<String, &'static str>,
) -> Option<(String, &'static str, usize)> {
    let syn::Stmt::Expr(tail, None) = block.stmts.last()? else { return None };
    let (var, kind) = find_empty_output_var(tail, empty_vars)?;
    Some((var, kind, tail.span().start().line))
}

pub(crate) fn emit<'a>(
    walker: &mut Walker<'a>,
    scope: &Scope<'a>,
    span: proc_macro2::Span,
    text: &str,
    empty_what: &str,
    ret_line: usize,
) {
    let who = if scope.chain.is_empty() {
        "compute".to_string()
    } else {
        format!("helper {} called by compute", scope.chain.join(" -> "))
    };
    walker.emit(
        "WL550",
        "warning",
        scope,
        span,
        format!("{who} shows '{text}' and returns {empty_what} instead of Value::None (line {ret_line})."),
        "return Value::None while waiting so downstream nodes know there is no input yet".into(),
    );
}
