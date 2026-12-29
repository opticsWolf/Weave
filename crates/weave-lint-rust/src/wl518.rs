// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! WL518: compute shows an error text in a display and still returns a normal
//! value instead of `Err(...)`.
//!
//! Follows error texts through:
//! * `format!` templates (reported as the user sees them: `Write Error: ...`),
//! * local variables, tuple elements, and struct fields (including `if`/`match`),
//! * local closures called in `compute` (skipped for `.map_err(...)`),
//! * helper functions in the same crate across multiple hops, including behind
//!   `#[cfg(...)]`, with a depth limit and cycle protection.

use std::collections::{BTreeMap, HashMap, HashSet};

use syn::spanned::Spanned;

use crate::index::{FnDef, FnIndex, UseMap, param_names, path_segments, simple_pat_ident};
use crate::{Finding, TraitFlavor, ends_with, first_str_lit, path_text};

pub(crate) const MAX_HELPER_DEPTH: usize = 6;
const MAX_CLOSURE_DEPTH: usize = 4;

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

fn is_word_boundary(s: &str, idx: usize) -> bool {
    s[idx..].chars().next().is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_')
}

fn remainder_reports_no_error(rest: &str) -> bool {
    let r = rest.trim_start();
    if r.is_empty() {
        return false;
    }
    for word in ["none", "zero", "ok", "clean", "clear"] {
        if let Some(after) = r.strip_prefix(word)
            && is_word_boundary(after, 0)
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
            && is_word_boundary(after, 0)
        {
            return true;
        }
    }
    false
}

pub(crate) fn is_error_display_text(text: &str) -> bool {
    let lower = text.trim_start().to_ascii_lowercase();
    for needle in ["error:", "failed:"] {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(needle) {
            let abs = from + pos;
            let at_start = abs == 0;
            let preceded_by_space = abs > 0 && lower[..abs].ends_with(char::is_whitespace);
            if at_start || preceded_by_space {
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
    is_error_display_text(&lower)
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

fn extract_literal_error_text(expr: &syn::Expr, pred: fn(&str) -> bool) -> Option<String> {
    match expr {
        syn::Expr::Reference(r) => extract_literal_error_text(&r.expr, pred),
        syn::Expr::Paren(p) => extract_literal_error_text(&p.expr, pred),
        syn::Expr::Group(g) => extract_literal_error_text(&g.expr, pred),
        syn::Expr::MethodCall(m)
            if matches!(m.method.to_string().as_str(), "into" | "to_string" | "to_owned" | "as_str")
                && m.args.is_empty() =>
        {
            extract_literal_error_text(&m.receiver, pred)
        }
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = &*c.func {
                let text = path_text(&p.path);
                if (ends_with(&text, "Value::str") || ends_with(&text, "String::from"))
                    && let Some(arg) = c.args.first()
                {
                    return extract_literal_error_text(arg, pred);
                }
            }
            None
        }
        syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(s), .. }) => {
            let val = s.value();
            pred(&val).then_some(val)
        }
        syn::Expr::Macro(m) => {
            if ends_with(&path_text(&m.mac.path), "format") {
                let tokens = m.mac.tokens.clone();
                if let Ok(parsed) = syn::parse2::<FormatArgs>(tokens) {
                    if pred(&parsed.fmt) {
                        return Some(humanize_format(&parsed.fmt));
                    }
                    if parsed.fmt.trim_start().starts_with("{}:")
                        && let Some(first_arg) = parsed.args.first()
                        && let Some(prefix) = first_str_in_if(first_arg)
                    {
                        let check = format!("{prefix}:");
                        if pred(&check) {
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

fn normal_return_line(rest: &[syn::Stmt], enclosing_return_line: Option<usize>) -> Option<usize> {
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
struct ErrVal {
    direct: Vec<String>,
    tuple: BTreeMap<usize, ErrVal>,
    fields: BTreeMap<String, ErrVal>,
}

impl ErrVal {
    fn is_empty(&self) -> bool {
        self.direct.is_empty()
            && self.tuple.values().all(ErrVal::is_empty)
            && self.fields.values().all(ErrVal::is_empty)
    }

    fn from_text(text: String) -> Self {
        ErrVal { direct: vec![text], tuple: BTreeMap::new(), fields: BTreeMap::new() }
    }

    fn merge(&mut self, other: ErrVal) {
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

    fn first_direct(&self) -> Option<&str> {
        self.direct.first().map(String::as_str)
    }
}

#[derive(Clone)]
struct ClosureDef<'a> {
    params: Vec<Option<String>>,
    body: &'a syn::Expr,
}

#[derive(Clone, Default)]
struct Env<'a> {
    vars: HashMap<String, ErrVal>,
    closures: HashMap<String, ClosureDef<'a>>,
}

impl<'a> Env<'a> {
    fn bind_pat(&mut self, pat: &syn::Pat, val: ErrVal) {
        if val.is_empty() {
            return;
        }
        match pat {
            syn::Pat::Ident(id) => {
                self.vars.entry(id.ident.to_string()).or_default().merge(val);
            }
            syn::Pat::Type(t) => self.bind_pat(&t.pat, val),
            syn::Pat::Reference(r) => self.bind_pat(&r.pat, val),
            syn::Pat::Paren(p) => self.bind_pat(&p.pat, val),
            syn::Pat::Tuple(t) => {
                for (i, elem) in t.elems.iter().enumerate() {
                    if let Some(sub) = val.tuple.get(&i) {
                        self.bind_pat(elem, sub.clone());
                    }
                }
            }
            syn::Pat::TupleStruct(ts) => {
                for (i, elem) in ts.elems.iter().enumerate() {
                    if let Some(sub) = val.tuple.get(&i) {
                        self.bind_pat(elem, sub.clone());
                    }
                }
            }
            syn::Pat::Struct(s) => {
                for f in &s.fields {
                    let key = match &f.member {
                        syn::Member::Named(id) => id.to_string(),
                        syn::Member::Unnamed(idx) => idx.index.to_string(),
                    };
                    if let Some(sub) = val.fields.get(&key) {
                        self.bind_pat(&f.pat, sub.clone());
                    }
                }
            }
            _ => {}
        }
    }

    fn lookup_var(&self, name: &str) -> Option<&ErrVal> {
        self.vars.get(name)
    }

    fn assign_place(&mut self, target: &syn::Expr, val: ErrVal) {
        if val.is_empty() {
            return;
        }
        match target {
            syn::Expr::Path(p) => {
                if let Some(id) = p.path.get_ident() {
                    self.vars.entry(id.to_string()).or_default().merge(val);
                }
            }
            syn::Expr::Field(f) => {
                if let syn::Expr::Path(p) = &*f.base
                    && let Some(id) = p.path.get_ident()
                {
                    let entry = self.vars.entry(id.to_string()).or_default();
                    match &f.member {
                        syn::Member::Unnamed(idx) => {
                            entry.tuple.entry(idx.index as usize).or_default().merge(val);
                        }
                        syn::Member::Named(name) => {
                            entry.fields.entry(name.to_string()).or_default().merge(val);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

struct VoidDisplay {
    span: proc_macro2::Span,
    text: String,
    chain: Vec<String>,
}

struct Checker<'a> {
    index: &'a FnIndex<'a>,
    plugin: &'a str,
    kind: &'a str,
    flavor: TraitFlavor,
    seen: HashSet<(String, String)>,
    out: Vec<Finding>,
}

#[derive(Clone)]
struct Scope<'a> {
    file: &'a str,
    mod_path: &'a [String],
    uses: &'a UseMap,
    self_ty: Option<&'a str>,
    helper_depth: usize,
    closure_depth: usize,
    in_err_closure: bool,
    chain: Vec<String>,
    visited: HashSet<usize>,
    /// Line of an enclosing normal return when inside a closure or unit helper.
    enclosing_return_line: Option<usize>,
}

impl<'a> Checker<'a> {
    fn error_return_fix(&self) -> &'static str {
        match self.flavor {
            TraitFlavor::Sdk => {
                "return Err(...) instead of showing an error text and returning a normal value"
            }
            TraitFlavor::Core => {
                "return Err(KernelError::new(...)) instead of showing an error text and returning a normal value"
            }
        }
    }

    fn emit(&mut self, scope: &Scope<'a>, span: proc_macro2::Span, text: &str, ret_line: usize) {
        let at = span.start();
        let location = format!("{}:{}:{}", scope.file, at.line, at.column + 1);
        if !self.seen.insert((self.kind.to_string(), location.clone())) {
            return;
        }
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
        self.out.push(Finding {
            rule: "WL518".into(),
            severity: "warning".into(),
            plugin: self.plugin.into(),
            kind: Some(self.kind.to_string()),
            location,
            message,
            fix: Some(self.error_return_fix().into()),
        });
    }

    fn emit_fallback(&mut self, scope: &Scope<'a>, span: proc_macro2::Span, text: &str) {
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
            rule: "WL518".into(),
            severity: "warning".into(),
            plugin: self.plugin.into(),
            kind: Some(self.kind.to_string()),
            location,
            message: format!(
                "{who} returns '{text}' as a normal output fallback (line {}). Return Err(...) instead.",
                at.line
            ),
            fix: Some(self.error_return_fix().into()),
        });
    }

    fn display_call<'b>(&self, expr: &'b syn::Expr) -> Option<(proc_macro2::Span, &'b syn::Expr)> {
        let syn::Expr::MethodCall(m) = expr else { return None };
        let syn::Expr::Path(recv) = &*m.receiver else { return None };
        let ident = recv.path.get_ident()?;
        let recv_name = ident.to_string();
        if !(recv_name == "ctx" || recv_name == "context" || recv_name.ends_with("_ctx")) {
            return None;
        }
        let method = m.method.to_string();
        if method == "display" && m.args.len() == 2 {
            Some((m.method.span(), &m.args[1]))
        } else if self.flavor == TraitFlavor::Sdk && method == "status" && m.args.len() == 1 {
            Some((m.method.span(), &m.args[0]))
        } else {
            None
        }
    }

    fn eval_expr(&mut self, expr: &'a syn::Expr, env: &Env<'a>, scope: &Scope<'a>) -> ErrVal {
        match expr {
            syn::Expr::Reference(r) => self.eval_expr(&r.expr, env, scope),
            syn::Expr::Paren(p) => self.eval_expr(&p.expr, env, scope),
            syn::Expr::Group(g) => self.eval_expr(&g.expr, env, scope),
            syn::Expr::Try(t) => self.eval_expr(&t.expr, env, scope),
            syn::Expr::MethodCall(m) => {
                let method = m.method.to_string();
                if matches!(method.as_str(), "into" | "to_string" | "to_owned" | "as_str" | "clone")
                    && m.args.is_empty()
                {
                    return self.eval_expr(&m.receiver, env, scope);
                }
                ErrVal::default()
            }
            syn::Expr::Lit(_) => match extract_literal_error_text(expr, is_error_display_text) {
                Some(t) => ErrVal::from_text(t),
                None => ErrVal::default(),
            },
            syn::Expr::Macro(m) => {
                if let Some(t) = extract_literal_error_text(expr, is_error_display_text) {
                    return ErrVal::from_text(t);
                }
                if ends_with(&path_text(&m.mac.path), "format")
                    && let Ok(parsed) = syn::parse2::<FormatArgs>(m.mac.tokens.clone())
                {
                    // Check if format embeds a variable that holds an error text (e.g. format!("{err}")).
                    if parsed.args.is_empty() {
                        // Rust 2021 inline format arg like `format!("{msg}")`.
                        let mut res = ErrVal::default();
                        for name in inline_format_idents(&parsed.fmt) {
                            if let Some(v) = env.lookup_var(&name) {
                                res.merge(v.clone());
                            }
                        }
                        return res;
                    }
                    if parsed.fmt.trim() == "{}"
                        && let Some(arg) = parsed.args.first()
                    {
                        return lookup_simple_err(arg, env);
                    }
                }
                ErrVal::default()
            }
            syn::Expr::Path(p) => {
                if let Some(id) = p.path.get_ident()
                    && let Some(val) = env.lookup_var(&id.to_string())
                {
                    return val.clone();
                }
                ErrVal::default()
            }
            syn::Expr::Field(f) => {
                let base = self.eval_expr(&f.base, env, scope);
                match &f.member {
                    syn::Member::Unnamed(idx) => {
                        base.tuple.get(&(idx.index as usize)).cloned().unwrap_or_default()
                    }
                    syn::Member::Named(name) => {
                        base.fields.get(&name.to_string()).cloned().unwrap_or_default()
                    }
                }
            }
            syn::Expr::Tuple(t) => {
                let mut val = ErrVal::default();
                for (i, elem) in t.elems.iter().enumerate() {
                    let sub = self.eval_expr(elem, env, scope);
                    if !sub.is_empty() {
                        val.tuple.insert(i, sub);
                    }
                }
                val
            }
            syn::Expr::Struct(s) => {
                let mut val = ErrVal::default();
                for f in &s.fields {
                    let sub = self.eval_expr(&f.expr, env, scope);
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
                res.merge(self.eval_block_value(&e.then_branch, env, scope));
                if let Some((_, else_expr)) = &e.else_branch {
                    res.merge(self.eval_expr(else_expr, env, scope));
                }
                res
            }
            syn::Expr::Match(m) => {
                let mut res = ErrVal::default();
                for arm in &m.arms {
                    res.merge(self.eval_expr(&arm.body, env, scope));
                }
                res
            }
            syn::Expr::Block(b) => self.eval_block_value(&b.block, env, scope),
            syn::Expr::Call(c) => {
                if let syn::Expr::Path(p) = &*c.func {
                    let text = path_text(&p.path);
                    if (ends_with(&text, "Value::str")
                        || ends_with(&text, "String::from")
                        || ends_with(&text, "Some"))
                        && let Some(arg) = c.args.first()
                    {
                        return self.eval_expr(arg, env, scope);
                    }
                    // Local closure call returning a value.
                    if let Some(id) = p.path.get_ident()
                        && let Some(closure) = env.closures.get(&id.to_string()).cloned()
                        && scope.closure_depth < MAX_CLOSURE_DEPTH
                    {
                        return self.eval_closure_return(&closure, &c.args, env, scope);
                    }
                    // Helper function returning a value/tuple/struct.
                    if scope.helper_depth < MAX_HELPER_DEPTH {
                        let segs = path_segments(&p.path);
                        let targets =
                            self.index.resolve(&segs, scope.file, scope.mod_path, scope.uses, scope.self_ty);
                        let mut res = ErrVal::default();
                        for target in targets {
                            if !scope.visited.contains(&target.id) && !target.returns_error_type {
                                res.merge(self.eval_helper_return(target, &c.args, env, scope));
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

    fn eval_block_value(&mut self, block: &'a syn::Block, env: &Env<'a>, scope: &Scope<'a>) -> ErrVal {
        let mut local = env.clone();
        for stmt in &block.stmts {
            match stmt {
                syn::Stmt::Local(l) => {
                    if let Some(init) = &l.init {
                        if let syn::Expr::Closure(cl) = &*init.expr {
                            if let Some(name) = simple_pat_ident(&l.pat) {
                                let params = cl.inputs.iter().map(simple_pat_ident).collect();
                                local.closures.insert(name, ClosureDef { params, body: &cl.body });
                            }
                        } else {
                            let val = self.eval_expr(&init.expr, &local, scope);
                            local.bind_pat(&l.pat, val);
                        }
                    }
                }
                syn::Stmt::Expr(syn::Expr::Assign(a), _) => {
                    let val = self.eval_expr(&a.right, &local, scope);
                    local.assign_place(&a.left, val);
                }
                syn::Stmt::Expr(e, None) => return self.eval_expr(e, &local, scope),
                _ => {}
            }
        }
        ErrVal::default()
    }

    fn eval_closure_return(
        &mut self,
        closure: &ClosureDef<'a>,
        args: &'a syn::punctuated::Punctuated<syn::Expr, syn::Token![,]>,
        env: &Env<'a>,
        scope: &Scope<'a>,
    ) -> ErrVal {
        let mut child_env = env.clone();
        for (param, arg) in closure.params.iter().zip(args.iter()) {
            if let Some(name) = param {
                let val = self.eval_expr(arg, env, scope);
                if !val.is_empty() {
                    child_env.vars.insert(name.clone(), val);
                }
            }
        }
        let mut child_scope = scope.clone();
        child_scope.closure_depth += 1;
        self.eval_expr(closure.body, &child_env, &child_scope)
    }

    fn eval_helper_return(
        &mut self,
        target: &'a FnDef<'a>,
        args: &'a syn::punctuated::Punctuated<syn::Expr, syn::Token![,]>,
        env: &Env<'a>,
        scope: &Scope<'a>,
    ) -> ErrVal {
        let mut child_env = Env::default();
        for (param, arg) in param_names(target.sig).into_iter().zip(args.iter()) {
            if let Some(name) = param {
                let val = self.eval_expr(arg, env, scope);
                if !val.is_empty() {
                    child_env.vars.insert(name, val);
                }
            }
        }
        let mut child_scope = scope.clone();
        child_scope.file = &target.file;
        child_scope.mod_path = &target.mod_path;
        child_scope.uses = &target.uses;
        child_scope.self_ty = target.self_ty.as_deref();
        child_scope.helper_depth += 1;
        child_scope.visited.insert(target.id);
        self.eval_block_value(target.block, &child_env, &child_scope)
    }

    fn check_block(
        &mut self,
        block: &'a syn::Block,
        env: &mut Env<'a>,
        scope: &Scope<'a>,
    ) -> Vec<VoidDisplay> {
        let mut void_displays = Vec::new();
        for (i, stmt) in block.stmts.iter().enumerate() {
            let rest = &block.stmts[i + 1..];
            match stmt {
                syn::Stmt::Local(l) => {
                    if let Some(init) = &l.init {
                        if let syn::Expr::Closure(cl) = &*init.expr {
                            if let Some(name) = simple_pat_ident(&l.pat) {
                                let params = cl.inputs.iter().map(simple_pat_ident).collect();
                                env.closures.insert(name, ClosureDef { params, body: &cl.body });
                            }
                        } else {
                            let val = self.eval_expr(&init.expr, env, scope);
                            env.bind_pat(&l.pat, val);
                            let mut sub_voids = self.check_expr(&init.expr, env, scope, false);
                            if !sub_voids.is_empty()
                                && let Some(ret_line) = normal_return_line(rest, scope.enclosing_return_line)
                            {
                                for vd in sub_voids.drain(..) {
                                    let mut s = scope.clone();
                                    s.chain = vd.chain;
                                    self.emit(&s, vd.span, &vd.text, ret_line);
                                }
                            }
                            void_displays.extend(sub_voids);
                        }
                    }
                }
                syn::Stmt::Expr(expr, semi) => {
                    let is_tail = semi.is_none();
                    if let syn::Expr::Assign(a) = expr {
                        let val = self.eval_expr(&a.right, env, scope);
                        env.assign_place(&a.left, val);
                    }
                    if !scope.in_err_closure
                        && let Some((span, msg_expr)) = self.display_call(expr)
                    {
                        let val = self.eval_expr(msg_expr, env, scope);
                        if let Some(text) = val.first_direct() {
                            if let Some(ret_line) = normal_return_line(rest, scope.enclosing_return_line) {
                                self.emit(scope, span, text, ret_line);
                            } else if rest.is_empty() && scope.enclosing_return_line.is_none() {
                                void_displays.push(VoidDisplay {
                                    span,
                                    text: text.to_string(),
                                    chain: scope.chain.clone(),
                                });
                            }
                        }
                    }
                    let mut sub_voids = self.check_expr(expr, env, scope, is_tail);
                    if !sub_voids.is_empty()
                        && let Some(ret_line) = normal_return_line(rest, scope.enclosing_return_line)
                    {
                        for vd in sub_voids.drain(..) {
                            let mut s = scope.clone();
                            s.chain = vd.chain;
                            self.emit(&s, vd.span, &vd.text, ret_line);
                        }
                    }
                    void_displays.extend(sub_voids);
                }
                _ => {}
            }
        }
        void_displays
    }

    fn check_expr(
        &mut self,
        expr: &'a syn::Expr,
        env: &Env<'a>,
        scope: &Scope<'a>,
        is_tail: bool,
    ) -> Vec<VoidDisplay> {
        let mut void_displays = Vec::new();
        match expr {
            syn::Expr::Block(b) => {
                let mut child = env.clone();
                void_displays.extend(self.check_block(&b.block, &mut child, scope));
            }
            syn::Expr::If(e) => {
                void_displays.extend(self.check_expr(&e.cond, env, scope, false));
                let mut child_then = env.clone();
                void_displays.extend(self.check_block(&e.then_branch, &mut child_then, scope));
                if let Some((_, else_expr)) = &e.else_branch {
                    void_displays.extend(self.check_expr(else_expr, env, scope, is_tail));
                }
            }
            syn::Expr::Match(m) => {
                void_displays.extend(self.check_expr(&m.expr, env, scope, false));
                for arm in &m.arms {
                    void_displays.extend(self.check_expr(&arm.body, env, scope, is_tail));
                }
            }
            syn::Expr::Loop(l) => {
                let mut child = env.clone();
                void_displays.extend(self.check_block(&l.body, &mut child, scope));
            }
            syn::Expr::While(w) => {
                void_displays.extend(self.check_expr(&w.cond, env, scope, false));
                let mut child = env.clone();
                void_displays.extend(self.check_block(&w.body, &mut child, scope));
            }
            syn::Expr::ForLoop(f) => {
                void_displays.extend(self.check_expr(&f.expr, env, scope, false));
                let mut child = env.clone();
                void_displays.extend(self.check_block(&f.body, &mut child, scope));
            }
            syn::Expr::Return(r) => {
                if let Some(inner) = &r.expr {
                    void_displays.extend(self.check_expr(inner, env, scope, false));
                }
            }
            syn::Expr::Paren(p) => void_displays.extend(self.check_expr(&p.expr, env, scope, is_tail)),
            syn::Expr::Group(g) => void_displays.extend(self.check_expr(&g.expr, env, scope, is_tail)),
            syn::Expr::Reference(r) => void_displays.extend(self.check_expr(&r.expr, env, scope, is_tail)),
            syn::Expr::Try(t) => void_displays.extend(self.check_expr(&t.expr, env, scope, is_tail)),
            syn::Expr::Assign(a) => void_displays.extend(self.check_expr(&a.right, env, scope, false)),
            syn::Expr::Let(l) => void_displays.extend(self.check_expr(&l.expr, env, scope, false)),
            syn::Expr::Tuple(t) => {
                for elem in &t.elems {
                    void_displays.extend(self.check_expr(elem, env, scope, false));
                }
            }
            syn::Expr::Array(a) => {
                for elem in &a.elems {
                    void_displays.extend(self.check_expr(elem, env, scope, false));
                }
            }
            syn::Expr::Struct(s) => {
                for f in &s.fields {
                    void_displays.extend(self.check_expr(&f.expr, env, scope, false));
                }
            }
            syn::Expr::Binary(b) => {
                void_displays.extend(self.check_expr(&b.left, env, scope, false));
                void_displays.extend(self.check_expr(&b.right, env, scope, false));
            }
            syn::Expr::Unary(u) => void_displays.extend(self.check_expr(&u.expr, env, scope, false)),
            syn::Expr::Closure(_) => {
                // Closures are checked at their call sites (and never when passed to `.map_err`).
            }
            syn::Expr::MethodCall(m) => {
                let method = m.method.to_string();
                if !scope.in_err_closure {
                    let fallback = if method == "unwrap_or" {
                        m.args.first().and_then(|a| extract_literal_error_text(a, is_fallback_error_text))
                    } else if method == "unwrap_or_else" {
                        m.args.first().and_then(|arg| match arg {
                            syn::Expr::Closure(c) => {
                                extract_literal_error_text(&c.body, is_fallback_error_text)
                            }
                            _ => None,
                        })
                    } else {
                        None
                    };
                    if let Some(text) = fallback {
                        self.emit_fallback(scope, m.method.span(), &text);
                    }
                }
                void_displays.extend(self.check_expr(&m.receiver, env, scope, false));
                if method == "map_err" {
                    // Do not flag error displays inside `.map_err(...)`.
                    return void_displays;
                }
                for arg in &m.args {
                    if let syn::Expr::Closure(cl) = arg {
                        let mut child_scope = scope.clone();
                        child_scope.in_err_closure = false;
                        child_scope.enclosing_return_line = None;
                        let child_env = env.clone();
                        void_displays.extend(self.check_expr(&cl.body, &child_env, &child_scope, true));
                    } else {
                        void_displays.extend(self.check_expr(arg, env, scope, false));
                    }
                }
            }
            syn::Expr::Call(c) => {
                for arg in &c.args {
                    void_displays.extend(self.check_expr(arg, env, scope, false));
                }
                if let syn::Expr::Path(p) = &*c.func {
                    // Local closure call.
                    if let Some(id) = p.path.get_ident()
                        && let Some(closure) = env.closures.get(&id.to_string()).cloned()
                        && scope.closure_depth < MAX_CLOSURE_DEPTH
                        && !scope.in_err_closure
                    {
                        let mut child_env = env.clone();
                        for (param, arg) in closure.params.iter().zip(c.args.iter()) {
                            if let Some(name) = param {
                                let val = self.eval_expr(arg, env, scope);
                                if !val.is_empty() {
                                    child_env.vars.insert(name.clone(), val);
                                } else {
                                    child_env.vars.remove(name);
                                }
                            }
                        }
                        let mut child_scope = scope.clone();
                        child_scope.closure_depth += 1;
                        child_scope.enclosing_return_line =
                            if is_tail { Some(c.span().start().line) } else { None };
                        void_displays.extend(self.check_expr(closure.body, &child_env, &child_scope, true));
                        return void_displays;
                    }
                    // Helper function call (same crate, multi-hop, #[cfg]-agnostic).
                    if scope.helper_depth < MAX_HELPER_DEPTH && !scope.in_err_closure {
                        let segs = path_segments(&p.path);
                        let targets =
                            self.index.resolve(&segs, scope.file, scope.mod_path, scope.uses, scope.self_ty);
                        for target in targets {
                            if scope.visited.contains(&target.id) || target.returns_error_type {
                                continue;
                            }
                            let mut child_env = Env::default();
                            for (param, arg) in param_names(target.sig).into_iter().zip(c.args.iter()) {
                                if let Some(name) = param {
                                    let val = self.eval_expr(arg, env, scope);
                                    if !val.is_empty() {
                                        child_env.vars.insert(name, val);
                                    }
                                }
                            }
                            let mut child_scope = scope.clone();
                            child_scope.file = &target.file;
                            child_scope.mod_path = &target.mod_path;
                            child_scope.uses = &target.uses;
                            child_scope.self_ty = target.self_ty.as_deref();
                            child_scope.helper_depth += 1;
                            child_scope.visited.insert(target.id);
                            child_scope.chain.push(target.name.clone());
                            child_scope.enclosing_return_line = None;
                            let inner_voids = self.check_block(target.block, &mut child_env, &child_scope);
                            if target.returns_unit {
                                void_displays.extend(inner_voids);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        void_displays
    }
}

fn lookup_simple_err(expr: &syn::Expr, env: &Env<'_>) -> ErrVal {
    match expr {
        syn::Expr::Reference(r) => lookup_simple_err(&r.expr, env),
        syn::Expr::Paren(p) => lookup_simple_err(&p.expr, env),
        syn::Expr::Group(g) => lookup_simple_err(&g.expr, env),
        syn::Expr::MethodCall(m)
            if matches!(
                m.method.to_string().as_str(),
                "into" | "to_string" | "to_owned" | "as_str" | "clone"
            ) && m.args.is_empty() =>
        {
            lookup_simple_err(&m.receiver, env)
        }
        syn::Expr::Path(p) => {
            p.path.get_ident().and_then(|id| env.lookup_var(&id.to_string())).cloned().unwrap_or_default()
        }
        syn::Expr::Field(f) => {
            let base = lookup_simple_err(&f.base, env);
            match &f.member {
                syn::Member::Unnamed(idx) => {
                    base.tuple.get(&(idx.index as usize)).cloned().unwrap_or_default()
                }
                syn::Member::Named(name) => base.fields.get(&name.to_string()).cloned().unwrap_or_default(),
            }
        }
        _ => {
            extract_literal_error_text(expr, is_error_display_text).map(ErrVal::from_text).unwrap_or_default()
        }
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
        helper_depth: 0,
        closure_depth: 0,
        in_err_closure: false,
        chain: Vec::new(),
        visited: HashSet::new(),
        enclosing_return_line: None,
    };
    let mut env = Env::default();
    checker.check_block(block, &mut env, &scope);
    checker.out
}
