// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! WL550: `compute` shows a "Waiting ..." or "Connect ..." text and returns an
//! empty array, list, text or 0 instead of `Value::None`.

use std::collections::HashSet;

use syn::spanned::Spanned;

use crate::index::{FnIndex, UseMap, path_segments};
use crate::wl518::humanize_format;
use crate::{Finding, TraitFlavor, ends_with, path_text};

const MAX_HELPER_DEPTH: usize = 6;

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

fn extract_waiting_text(expr: &syn::Expr) -> Option<String> {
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
                let text = path_text(&p.path);
                ends_with(&text, "Vec::new") && c.args.is_empty()
            } else {
                false
            }
        }
        syn::Expr::Macro(m) => ends_with(&path_text(&m.mac.path), "vec") && m.mac.tokens.is_empty(),
        _ => false,
    }
}

/// If *expr* constructs an empty value (empty array, empty list, empty text,
/// or 0), return a short human-readable label for it.
fn empty_value_kind(expr: &syn::Expr) -> Option<&'static str> {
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
                if ends_with(&text, "empty")
                    || ends_with(&text, "Nd::empty")
                    || ends_with(&text, "Array::empty")
                    || ends_with(&text, "Array::zeros")
                {
                    return Some("an empty array");
                }
                // Check wrappers like `done(...)`, `out([...])`, `Ok(KernelOutput::Scalar(...))`.
                if ends_with(&text, "Ok")
                    || ends_with(&text, "KernelOutput::Scalar")
                    || ends_with(&text, "done")
                    || ends_with(&text, "out")
                {
                    for arg in &c.args {
                        if let Some(kind) = find_empty_output(arg) {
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

fn find_empty_output(expr: &syn::Expr) -> Option<&'static str> {
    if let Some(kind) = empty_value_kind(expr) {
        return Some(kind);
    }
    match expr {
        syn::Expr::Array(a) => {
            for elem in &a.elems {
                if let syn::Expr::Tuple(t) = elem
                    && let Some(val) = t.elems.iter().nth(1)
                    && let Some(kind) = empty_value_kind(val)
                {
                    return Some(kind);
                }
            }
            None
        }
        syn::Expr::Tuple(t) => t.elems.iter().nth(1).and_then(empty_value_kind),
        syn::Expr::Call(c) => c.args.iter().find_map(find_empty_output),
        syn::Expr::MethodCall(m) => {
            if matches!(m.method.to_string().as_str(), "into" | "to_vec") {
                find_empty_output(&m.receiver)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn display_waiting_call(expr: &syn::Expr, flavor: TraitFlavor) -> Option<(proc_macro2::Span, String)> {
    let syn::Expr::MethodCall(m) = expr else { return None };
    let syn::Expr::Path(recv) = &*m.receiver else { return None };
    let ident = recv.path.get_ident()?;
    let recv_name = ident.to_string();
    if !(recv_name == "ctx" || recv_name == "context" || recv_name.ends_with("_ctx")) {
        return None;
    }
    let method = m.method.to_string();
    let msg_expr = if method == "display" && m.args.len() == 2 {
        &m.args[1]
    } else if flavor == TraitFlavor::Sdk && method == "status" && m.args.len() == 1 {
        &m.args[0]
    } else {
        return None;
    };
    let text = extract_waiting_text(msg_expr)?;
    Some((m.method.span(), text))
}

fn returned_empty_value(rest: &[syn::Stmt]) -> Option<(&'static str, usize)> {
    if let Some(ret_stmt) = rest.iter().find_map(|s| match s {
        syn::Stmt::Expr(syn::Expr::Return(r), _) => Some(r),
        _ => None,
    }) {
        if let Some(expr) = ret_stmt.expr.as_deref()
            && let Some(kind) = empty_value_kind(expr)
        {
            return Some((kind, ret_stmt.span().start().line));
        }
        return None;
    }
    if let Some(syn::Stmt::Expr(tail, None)) = rest.last()
        && let Some(kind) = empty_value_kind(tail)
    {
        return Some((kind, tail.span().start().line));
    }
    None
}

#[derive(Clone)]
struct Scope<'a> {
    file: &'a str,
    mod_path: &'a [String],
    uses: &'a UseMap,
    self_ty: Option<&'a str>,
    depth: usize,
    chain: Vec<String>,
    visited: HashSet<usize>,
}

struct Checker<'a> {
    index: &'a FnIndex<'a>,
    plugin: &'a str,
    kind: &'a str,
    flavor: TraitFlavor,
    seen: HashSet<(String, String)>,
    out: Vec<Finding>,
}

impl<'a> Checker<'a> {
    fn emit(
        &mut self,
        scope: &Scope<'a>,
        span: proc_macro2::Span,
        text: &str,
        empty_what: &str,
        ret_line: usize,
    ) {
        let at = span.start();
        let location = format!("{}:{}:{}", scope.file, at.line, at.column + 1);
        if !self.seen.insert((self.kind.to_string(), location.clone())) {
            return;
        }
        let who = if scope.chain.is_empty() {
            "compute".to_string()
        } else {
            format!("helper {} called by compute", scope.chain.join(" -> "))
        };
        self.out.push(Finding {
            rule: "WL550".into(),
            severity: "warning".into(),
            plugin: self.plugin.into(),
            kind: Some(self.kind.to_string()),
            location,
            message: format!(
                "{who} shows '{text}' and returns {empty_what} instead of Value::None (line {ret_line})."
            ),
            fix: Some(
                "return Value::None while waiting so downstream nodes know there is no input yet".into(),
            ),
        });
    }

    fn check_block(&mut self, block: &'a syn::Block, scope: &Scope<'a>) {
        for (i, stmt) in block.stmts.iter().enumerate() {
            let rest = &block.stmts[i + 1..];
            if let syn::Stmt::Expr(expr, _) = stmt
                && let Some((span, text)) = display_waiting_call(expr, self.flavor)
                && let Some((empty_what, ret_line)) = returned_empty_value(rest)
            {
                self.emit(scope, span, &text, empty_what, ret_line);
            }
            match stmt {
                syn::Stmt::Local(l) => {
                    if let Some(init) = &l.init {
                        self.check_expr(&init.expr, scope);
                    }
                }
                syn::Stmt::Expr(expr, _) => self.check_expr(expr, scope),
                _ => {}
            }
        }
    }

    fn check_expr(&mut self, expr: &'a syn::Expr, scope: &Scope<'a>) {
        match expr {
            syn::Expr::Block(b) => self.check_block(&b.block, scope),
            syn::Expr::If(e) => {
                self.check_expr(&e.cond, scope);
                self.check_block(&e.then_branch, scope);
                if let Some((_, else_expr)) = &e.else_branch {
                    self.check_expr(else_expr, scope);
                }
            }
            syn::Expr::Match(m) => {
                self.check_expr(&m.expr, scope);
                for arm in &m.arms {
                    self.check_expr(&arm.body, scope);
                }
            }
            syn::Expr::Loop(l) => self.check_block(&l.body, scope),
            syn::Expr::While(w) => {
                self.check_expr(&w.cond, scope);
                self.check_block(&w.body, scope);
            }
            syn::Expr::ForLoop(f) => {
                self.check_expr(&f.expr, scope);
                self.check_block(&f.body, scope);
            }
            syn::Expr::Call(c) => {
                for arg in &c.args {
                    self.check_expr(arg, scope);
                }
                if scope.depth < MAX_HELPER_DEPTH
                    && let syn::Expr::Path(p) = &*c.func
                {
                    let segs = path_segments(&p.path);
                    let targets =
                        self.index.resolve(&segs, scope.file, scope.mod_path, scope.uses, scope.self_ty);
                    for target in targets {
                        if scope.visited.contains(&target.id) {
                            continue;
                        }
                        let mut child = scope.clone();
                        child.file = &target.file;
                        child.mod_path = &target.mod_path;
                        child.uses = &target.uses;
                        child.self_ty = target.self_ty.as_deref();
                        child.depth += 1;
                        child.chain.push(target.name.clone());
                        child.visited.insert(target.id);
                        self.check_block(target.block, &child);
                    }
                }
            }
            syn::Expr::MethodCall(m) => {
                self.check_expr(&m.receiver, scope);
                for arg in &m.args {
                    self.check_expr(arg, scope);
                }
            }
            syn::Expr::Return(r) => {
                if let Some(inner) = &r.expr {
                    self.check_expr(inner, scope);
                }
            }
            syn::Expr::Paren(p) => self.check_expr(&p.expr, scope),
            syn::Expr::Group(g) => self.check_expr(&g.expr, scope),
            _ => {}
        }
    }
}

pub(crate) struct CheckCtx<'a> {
    pub(crate) index: &'a FnIndex<'a>,
    pub(crate) file: &'a str,
    pub(crate) mod_path: &'a [String],
    pub(crate) uses: &'a UseMap,
    pub(crate) self_ty: Option<&'a str>,
    pub(crate) plugin: &'a str,
    pub(crate) kind: &'a str,
    pub(crate) flavor: TraitFlavor,
}

pub(crate) fn check_compute<'a>(ctx: CheckCtx<'a>, block: &'a syn::Block) -> Vec<Finding> {
    let mut checker = Checker {
        index: ctx.index,
        plugin: ctx.plugin,
        kind: ctx.kind,
        flavor: ctx.flavor,
        seen: HashSet::new(),
        out: Vec::new(),
    };
    let scope = Scope {
        file: ctx.file,
        mod_path: ctx.mod_path,
        uses: ctx.uses,
        self_ty: ctx.self_ty,
        depth: 0,
        chain: Vec::new(),
        visited: HashSet::new(),
    };
    checker.check_block(block, &scope);
    checker.out
}
