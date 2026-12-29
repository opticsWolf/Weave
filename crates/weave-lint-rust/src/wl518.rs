// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! WL518: compute shows an error text in a display and still returns a normal
//! value instead of `Err(...)`.
//!
//! Uses the unified [`crate::walk::Walker`]. The word "error" or "failed"
//! counts only at the start of the text, after a full stop (`. `), or when
//! the value comes from an `Err` arm/branch. Statistics phrases such as
//! `"Standard error: 0.250"` are ignored.

use std::collections::BTreeMap;

use syn::spanned::Spanned;

use crate::ends_with;
use crate::first_str_lit;
use crate::index::path_segments;
use crate::path_text;
use crate::walk::{BlockSummary, Env, Scope, VoidDisplay, Walker};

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

fn is_word_boundary(s: &str) -> bool {
    s.chars().next().is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_')
}

fn remainder_reports_no_error(rest: &str) -> bool {
    let r = rest.trim_start();
    if r.is_empty() {
        return false;
    }
    for word in ["none", "zero", "ok", "clean", "clear"] {
        if let Some(after) = r.strip_prefix(word)
            && is_word_boundary(after)
        {
            return true;
        }
    }
    if let Some(after) = r.strip_prefix('0')
        && after.chars().next().is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '.')
    {
        return true;
    }
    for phrase in [
        "no error",
        "no errors",
        "no failure",
        "no failures",
        "no issue",
        "no issues",
        "no problem",
        "no problems",
    ] {
        if let Some(after) = r.strip_prefix(phrase)
            && is_word_boundary(after)
        {
            return true;
        }
    }
    false
}

/// Check if *text* contains `error:` or `failed:` reporting an error.
/// When `from_err` is false, the marker must sit at the start of the text or
/// immediately after a full stop (`. ` / `.\n`), so statistics text like
/// `"Standard error: 0.250"` is not flagged.
pub(crate) fn is_error_display_text(text: &str, from_err: bool) -> bool {
    let lower = text.trim_start().to_ascii_lowercase();
    for needle in ["error:", "failed:"] {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(needle) {
            let abs = from + pos;
            let at_start = abs == 0;
            let after_stop = lower[..abs].trim_end().ends_with('.');
            let preceded_by_space = abs > 0 && lower[..abs].ends_with(char::is_whitespace);
            let position_ok = at_start || after_stop || (from_err && preceded_by_space);
            if position_ok {
                let after = &lower[abs + needle.len()..];
                if !remainder_reports_no_error(after) {
                    return true;
                }
            }
            from = abs + needle.len();
        }
    }
    false
}

pub(crate) fn is_fallback_error_text(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    is_error_display_text(&lower, true)
        || [
            "conversion error",
            "parse error",
            "render error",
            "format error",
            "read error",
            "write error",
            "decode error",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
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

struct FormatArgs {
    fmt: String,
    args: Vec<syn::Expr>,
}

impl syn::parse::Parse for FormatArgs {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let lit: syn::LitStr = input.parse()?;
        let mut args = Vec::new();
        while input.peek(syn::Token![,]) {
            let _: syn::Token![,] = input.parse()?;
            if input.is_empty() {
                break;
            }
            if let Ok(expr) = input.parse::<syn::Expr>() {
                args.push(expr);
            } else {
                let _ = input.parse::<proc_macro2::TokenStream>()?;
                break;
            }
        }
        Ok(FormatArgs { fmt: lit.value(), args })
    }
}

fn first_str_in_if(expr: &syn::Expr) -> Option<String> {
    let syn::Expr::If(e) = expr else { return None };
    let then_val = match e.then_branch.stmts.last() {
        Some(syn::Stmt::Expr(ex, None)) => first_str_lit(ex),
        _ => None,
    };
    let else_val = e.else_branch.as_ref().and_then(|(_, ex)| first_str_lit(ex));
    for cand in [then_val, else_val].into_iter().flatten() {
        let lower = cand.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "error" | "failed") {
            return Some(cand);
        }
    }
    None
}

fn humanize_with_prefix(fmt: &str, prefix: &str) -> String {
    let replaced = if let Some(rest) = fmt.trim_start().strip_prefix("{}:") {
        format!("{prefix}:{rest}")
    } else {
        fmt.to_string()
    };
    humanize_format(&replaced)
}

fn extract_literal_error_text(expr: &syn::Expr, from_err: bool, fallback: bool) -> Option<String> {
    let matches =
        |s: &str| if fallback { is_fallback_error_text(s) } else { is_error_display_text(s, from_err) };
    match expr {
        syn::Expr::Reference(r) => extract_literal_error_text(&r.expr, from_err, fallback),
        syn::Expr::Paren(p) => extract_literal_error_text(&p.expr, from_err, fallback),
        syn::Expr::Group(g) => extract_literal_error_text(&g.expr, from_err, fallback),
        syn::Expr::MethodCall(m)
            if matches!(m.method.to_string().as_str(), "into" | "to_string" | "to_owned" | "as_str")
                && m.args.is_empty() =>
        {
            extract_literal_error_text(&m.receiver, from_err, fallback)
        }
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = &*c.func {
                let text = path_text(&p.path);
                if (ends_with(&text, "Value::str") || ends_with(&text, "String::from"))
                    && let Some(arg) = c.args.first()
                {
                    return extract_literal_error_text(arg, from_err, fallback);
                }
            }
            None
        }
        syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(s), .. }) => {
            let val = s.value();
            matches(&val).then_some(val)
        }
        syn::Expr::Macro(m) => {
            if ends_with(&path_text(&m.mac.path), "format") {
                let tokens = m.mac.tokens.clone();
                if let Ok(parsed) = syn::parse2::<FormatArgs>(tokens) {
                    if matches(&parsed.fmt) {
                        return Some(humanize_format(&parsed.fmt));
                    }
                    if parsed.fmt.trim_start().starts_with("{}:")
                        && let Some(first_arg) = parsed.args.first()
                        && let Some(prefix) = first_str_in_if(first_arg)
                    {
                        let check = format!("{prefix}:");
                        if matches(&check) {
                            return Some(humanize_with_prefix(&parsed.fmt, &prefix));
                        }
                    }
                }
            }
            None
        }
        _ => None,
    }
}

pub(crate) fn is_err_expr(expr: &syn::Expr) -> bool {
    match expr {
        syn::Expr::Paren(p) => is_err_expr(&p.expr),
        syn::Expr::Group(g) => is_err_expr(&g.expr),
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = &*c.func {
                ends_with(&path_text(&p.path), "Err")
            } else {
                false
            }
        }
        syn::Expr::Macro(m) => {
            let name = path_text(&m.mac.path);
            ["panic", "unreachable", "todo", "unimplemented"].iter().any(|t| ends_with(&name, t))
        }
        _ => false,
    }
}

fn is_normal_return_expr(expr: &syn::Expr) -> bool {
    if is_err_expr(expr) {
        return false;
    }
    !matches!(
        expr,
        syn::Expr::If(_)
            | syn::Expr::Match(_)
            | syn::Expr::Loop(_)
            | syn::Expr::While(_)
            | syn::Expr::ForLoop(_)
            | syn::Expr::Block(_)
            | syn::Expr::Assign(_)
            | syn::Expr::Return(_)
    )
}

pub(crate) fn exits_with_err(rest: &[syn::Stmt]) -> bool {
    if let Some(ret_stmt) = rest.iter().find_map(|s| match s {
        syn::Stmt::Expr(syn::Expr::Return(r), _) => Some(r),
        _ => None,
    }) {
        return ret_stmt.expr.as_deref().is_some_and(is_err_expr);
    }
    if let Some(syn::Stmt::Expr(tail, None)) = rest.last() {
        return is_err_expr(tail);
    }
    false
}

pub(crate) fn normal_return_line(rest: &[syn::Stmt], enclosing_return_line: Option<usize>) -> Option<usize> {
    if let Some(ret_stmt) = rest.iter().find_map(|s| match s {
        syn::Stmt::Expr(syn::Expr::Return(r), _) => Some(r),
        _ => None,
    }) {
        if ret_stmt.expr.as_deref().is_some_and(|e| !is_err_expr(e)) {
            return Some(ret_stmt.span().start().line);
        }
        return None;
    }
    if let Some(syn::Stmt::Expr(tail, None)) = rest.last() {
        if is_normal_return_expr(tail) {
            return Some(tail.span().start().line);
        }
        return None;
    }
    enclosing_return_line
}

/// Abstract error-text value carried by an expression, tuple, or struct.
#[derive(Clone, Debug, Default)]
pub(crate) struct ErrVal {
    pub(crate) direct: Vec<String>,
    pub(crate) tuple: BTreeMap<usize, ErrVal>,
    pub(crate) fields: BTreeMap<String, ErrVal>,
}

impl ErrVal {
    pub(crate) fn is_empty(&self) -> bool {
        self.direct.is_empty()
            && self.tuple.values().all(ErrVal::is_empty)
            && self.fields.values().all(ErrVal::is_empty)
    }

    pub(crate) fn from_text(text: String) -> Self {
        ErrVal { direct: vec![text], tuple: BTreeMap::new(), fields: BTreeMap::new() }
    }

    pub(crate) fn merge(&mut self, other: ErrVal) {
        for t in other.direct {
            if !self.direct.contains(&t) {
                self.direct.push(t);
            }
        }
        for (i, v) in other.tuple {
            self.tuple.entry(i).or_default().merge(v);
        }
        for (k, v) in other.fields {
            self.fields.entry(k).or_default().merge(v);
        }
    }

    pub(crate) fn first_direct(&self) -> Option<&str> {
        self.direct.first().map(String::as_str)
    }
}

fn inline_format_idents(fmt: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = fmt.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '{' {
            if chars.peek() == Some(&'{') {
                chars.next();
                continue;
            }
            let mut inner = String::new();
            for ch in chars.by_ref() {
                if ch == '}' {
                    break;
                }
                inner.push(ch);
            }
            let name = inner.split(':').next().unwrap_or("").trim();
            if !name.is_empty() && name.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
                out.push(name.to_string());
            }
        }
    }
    out
}

fn lookup_simple_err(expr: &syn::Expr, env: &Env<'_>, from_err: bool) -> ErrVal {
    match expr {
        syn::Expr::Reference(r) => lookup_simple_err(&r.expr, env, from_err),
        syn::Expr::Paren(p) => lookup_simple_err(&p.expr, env, from_err),
        syn::Expr::Group(g) => lookup_simple_err(&g.expr, env, from_err),
        syn::Expr::MethodCall(m)
            if matches!(
                m.method.to_string().as_str(),
                "into" | "to_string" | "to_owned" | "as_str" | "clone"
            ) && m.args.is_empty() =>
        {
            lookup_simple_err(&m.receiver, env, from_err)
        }
        syn::Expr::Path(p) => {
            p.path.get_ident().and_then(|id| env.vars.get(&id.to_string())).cloned().unwrap_or_default()
        }
        syn::Expr::Field(f) => {
            let base = lookup_simple_err(&f.base, env, from_err);
            match &f.member {
                syn::Member::Unnamed(idx) => {
                    base.tuple.get(&(idx.index as usize)).cloned().unwrap_or_default()
                }
                syn::Member::Named(name) => base.fields.get(&name.to_string()).cloned().unwrap_or_default(),
            }
        }
        _ => extract_literal_error_text(expr, from_err, false).map(ErrVal::from_text).unwrap_or_default(),
    }
}

pub(crate) fn eval_err_expr<'a>(
    walker: &mut Walker<'a>,
    expr: &'a syn::Expr,
    env: &Env<'a>,
    scope: &Scope<'a>,
) -> ErrVal {
    let from_err = scope.in_err_context;
    match expr {
        syn::Expr::Reference(r) => eval_err_expr(walker, &r.expr, env, scope),
        syn::Expr::Paren(p) => eval_err_expr(walker, &p.expr, env, scope),
        syn::Expr::Group(g) => eval_err_expr(walker, &g.expr, env, scope),
        syn::Expr::Try(t) => eval_err_expr(walker, &t.expr, env, scope),
        syn::Expr::MethodCall(m) => {
            let method = m.method.to_string();
            if matches!(method.as_str(), "into" | "to_string" | "to_owned" | "as_str" | "clone")
                && m.args.is_empty()
            {
                return eval_err_expr(walker, &m.receiver, env, scope);
            }
            ErrVal::default()
        }
        syn::Expr::Lit(_) => {
            extract_literal_error_text(expr, from_err, false).map(ErrVal::from_text).unwrap_or_default()
        }
        syn::Expr::Macro(m) => {
            if let Some(t) = extract_literal_error_text(expr, from_err, false) {
                return ErrVal::from_text(t);
            }
            if ends_with(&path_text(&m.mac.path), "format")
                && let Ok(parsed) = syn::parse2::<FormatArgs>(m.mac.tokens.clone())
            {
                if parsed.args.is_empty() {
                    let mut res = ErrVal::default();
                    for name in inline_format_idents(&parsed.fmt) {
                        if let Some(v) = env.vars.get(&name) {
                            res.merge(v.clone());
                        }
                    }
                    return res;
                }
                if parsed.fmt.trim() == "{}"
                    && let Some(arg) = parsed.args.first()
                {
                    return lookup_simple_err(arg, env, from_err);
                }
            }
            ErrVal::default()
        }
        syn::Expr::Path(p) => {
            p.path.get_ident().and_then(|id| env.vars.get(&id.to_string())).cloned().unwrap_or_default()
        }
        syn::Expr::Field(f) => {
            let base = eval_err_expr(walker, &f.base, env, scope);
            match &f.member {
                syn::Member::Unnamed(idx) => {
                    base.tuple.get(&(idx.index as usize)).cloned().unwrap_or_default()
                }
                syn::Member::Named(name) => base.fields.get(&name.to_string()).cloned().unwrap_or_default(),
            }
        }
        syn::Expr::Tuple(t) => {
            let mut val = ErrVal::default();
            for (i, elem) in t.elems.iter().enumerate() {
                let sub = eval_err_expr(walker, elem, env, scope);
                if !sub.is_empty() {
                    val.tuple.insert(i, sub);
                }
            }
            val
        }
        syn::Expr::Struct(s) => {
            let mut val = ErrVal::default();
            for f in &s.fields {
                let sub = eval_err_expr(walker, &f.expr, env, scope);
                if !sub.is_empty() {
                    let key = match &f.member {
                        syn::Member::Named(id) => id.to_string(),
                        syn::Member::Unnamed(idx) => idx.index.to_string(),
                    };
                    val.fields.insert(key, sub);
                }
            }
            val
        }
        syn::Expr::If(e) => {
            let mut res = ErrVal::default();
            let mut then_scope = scope.clone();
            if crate::wl519::cond_has_err_let(&e.cond) {
                then_scope.in_err_context = true;
            }
            res.merge(walker.eval_block_err(&e.then_branch, env, &then_scope));
            if let Some((_, else_expr)) = &e.else_branch {
                res.merge(eval_err_expr(walker, else_expr, env, scope));
            }
            res
        }
        syn::Expr::Match(m) => {
            let mut res = ErrVal::default();
            for arm in &m.arms {
                let mut arm_scope = scope.clone();
                if is_err_pattern(&arm.pat) {
                    arm_scope.in_err_context = true;
                }
                res.merge(eval_err_expr(walker, &arm.body, env, &arm_scope));
            }
            res
        }
        syn::Expr::Block(b) => walker.eval_block_err(&b.block, env, scope),
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = &*c.func {
                let text = path_text(&p.path);
                if (ends_with(&text, "Value::str")
                    || ends_with(&text, "String::from")
                    || ends_with(&text, "Some"))
                    && let Some(arg) = c.args.first()
                {
                    return eval_err_expr(walker, arg, env, scope);
                }
                if let Some(id) = p.path.get_ident()
                    && let Some(closure) = env.closures.get(&id.to_string()).cloned()
                    && scope.closure_depth < 4
                {
                    return walker.eval_closure_return(&closure, &c.args, env, scope);
                }
                if scope.depth < crate::walk::MAX_HELPER_DEPTH {
                    let segs = path_segments(&p.path);
                    let targets =
                        walker.index.resolve(&segs, scope.file, scope.mod_path, scope.uses, scope.self_ty);
                    let mut res = ErrVal::default();
                    for target in targets {
                        if !scope.visited.contains(&target.id) && !target.returns_error_type {
                            res.merge(walker.eval_helper_return(target, &c.args, env, scope));
                        }
                    }
                    return res;
                }
            }
            ErrVal::default()
        }
        _ => ErrVal::default(),
    }
}

pub(crate) fn check_display<'a>(
    walker: &mut Walker<'a>,
    span: proc_macro2::Span,
    msg_expr: &'a syn::Expr,
    rest: &[syn::Stmt],
    env: &Env<'a>,
    scope: &Scope<'a>,
    summary: &mut BlockSummary,
) {
    let val = walker.eval_err_expr(msg_expr, env, scope);
    if let Some(text) = val.first_direct() {
        if let Some(ret_line) = normal_return_line(rest, scope.enclosing_return_line) {
            emit(walker, scope, span, text, ret_line);
        } else if rest.is_empty() && scope.enclosing_return_line.is_none() {
            summary.void_displays.push(VoidDisplay {
                span,
                text: text.to_string(),
                chain: scope.chain.clone(),
            });
        }
    }
}

pub(crate) fn check_fallback<'a>(walker: &mut Walker<'a>, m: &'a syn::ExprMethodCall, scope: &Scope<'a>) {
    let method = m.method.to_string();
    let fallback = if method == "unwrap_or" {
        m.args.first().and_then(|a| extract_literal_error_text(a, true, true))
    } else if method == "unwrap_or_else" {
        m.args.first().and_then(|arg| match arg {
            syn::Expr::Closure(c) => extract_literal_error_text(&c.body, true, true),
            _ => None,
        })
    } else {
        None
    };
    if let Some(text) = fallback {
        let who = if scope.chain.is_empty() {
            "compute".to_string()
        } else {
            format!("helper {} called by compute", scope.chain.join(" -> "))
        };
        let fix = match scope.flavor {
            crate::TraitFlavor::Sdk => {
                "return Err(...) instead of showing an error text and returning a normal value"
            }
            crate::TraitFlavor::Core => {
                "return Err(KernelError::new(...)) instead of showing an error text and returning a normal value"
            }
        };
        walker.emit(
            "WL518",
            "warning",
            scope,
            m.method.span(),
            format!(
                "{who} returns '{text}' as a normal output fallback (line {}). Return Err(...) instead.",
                m.method.span().start().line
            ),
            fix.into(),
        );
    }
}

pub(crate) fn emit<'a>(
    walker: &mut Walker<'a>,
    scope: &Scope<'a>,
    span: proc_macro2::Span,
    text: &str,
    ret_line: usize,
) {
    let message = if scope.chain.is_empty() {
        format!(
            "compute shows '{text}' and still returns a normal value (line {ret_line}). Return Err(...) instead."
        )
    } else {
        let chain = scope.chain.join(" -> ");
        format!(
            "helper {chain} called by compute shows '{text}' and still returns a normal value (line {ret_line}). Return Err(...) instead."
        )
    };
    let fix = match scope.flavor {
        crate::TraitFlavor::Sdk => {
            "return Err(...) instead of showing an error text and returning a normal value"
        }
        crate::TraitFlavor::Core => {
            "return Err(KernelError::new(...)) instead of showing an error text and returning a normal value"
        }
    };
    walker.emit("WL518", "warning", scope, span, message, fix.into());
}
