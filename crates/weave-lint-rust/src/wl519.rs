// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! WL519: errors dropped without a word in `compute` or the helpers it calls.
//!
//! Reports:
//! * `if let Ok(..) = expr { ... }` without an `else` (unless the `then` branch
//!   always exits via `return`/`break`/`continue`, making the code after it the
//!   fallback),
//! * `expr.ok()` whose `Option` is discarded (`expr.ok();` or `let _ = expr.ok();`),
//! * `let _ = expr;` on a `Result` (not channel sends, String writes, locks, or
//!   temp-file cleanup),
//! * `expr.unwrap_or_default()` on a `Result` from reading a file or parsing input.

use std::collections::HashSet;

use syn::spanned::Spanned;

use crate::index::{FnIndex, UseMap, path_segments};
use crate::{Finding, ends_with, path_text};

const MAX_HELPER_DEPTH: usize = 6;

const IGNORED_METHODS: &[&str] = &[
    "send",
    "try_send",
    "send_timeout",
    "lock",
    "try_lock",
    "read",
    "try_read",
    "write",
    "try_write",
    "borrow",
    "borrow_mut",
    "write_str",
    "write_char",
    "find_iter",
];

const IGNORED_FN_TAILS: &[&str] = &[
    "remove_file",
    "remove_dir",
    "remove_dir_all",
    "send",
    "try_send",
    "send_timeout",
    "lock",
    "try_lock",
    "write_str",
    "write_char",
];

const RESULT_METHODS: &[&str] = &[
    "write_all",
    "write_fmt",
    "flush",
    "sync_all",
    "sync_data",
    "read_to_string",
    "read_to_end",
    "read_exact",
    "parse",
    "set_len",
    "set_permissions",
    "create_dir_all",
];

const RESULT_FN_TAILS: &[&str] = &[
    "fs::write",
    "fs::create_dir",
    "fs::create_dir_all",
    "fs::rename",
    "fs::copy",
    "fs::read",
    "fs::read_to_string",
    "fs::read_dir",
    "fs::metadata",
    "File::create",
    "File::open",
    "from_str",
    "from_slice",
    "from_reader",
    "from_value",
    "to_string",
    "to_vec",
    "to_writer",
];

const READ_PARSE_METHODS: &[&str] = &["read_to_string", "read_to_end", "read_exact", "parse"];

const READ_PARSE_FN_TAILS: &[&str] =
    &["fs::read", "fs::read_to_string", "File::open", "from_str", "from_slice", "from_reader", "from_value"];

fn unwrap_expr(mut expr: &syn::Expr) -> &syn::Expr {
    loop {
        match expr {
            syn::Expr::Paren(p) => expr = &p.expr,
            syn::Expr::Group(g) => expr = &g.expr,
            syn::Expr::Reference(r) => expr = &r.expr,
            _ => return expr,
        }
    }
}

fn is_ignored_expr(expr: &syn::Expr) -> bool {
    match unwrap_expr(expr) {
        syn::Expr::MethodCall(m) => {
            let name = m.method.to_string();
            if IGNORED_METHODS.contains(&name.as_str()) {
                return true;
            }
            // Wait: `write_fmt` / `write_str` on a String or buffer; check receiver if obvious.
            if name == "write_fmt" && is_string_like_receiver(&m.receiver) {
                return true;
            }
            false
        }
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = &*c.func {
                let text = path_text(&p.path);
                if IGNORED_FN_TAILS.iter().any(|t| ends_with(&text, t)) {
                    return true;
                }
            }
            false
        }
        syn::Expr::Macro(m) => {
            let text = path_text(&m.mac.path);
            ends_with(&text, "write") || ends_with(&text, "writeln")
        }
        _ => false,
    }
}

fn is_string_like_receiver(expr: &syn::Expr) -> bool {
    let syn::Expr::Path(p) = unwrap_expr(expr) else { return false };
    p.path.get_ident().is_some_and(|id| {
        let s = id.to_string().to_ascii_lowercase();
        s == "s" || s == "out" || s == "buf" || s.contains("str") || s.contains("text")
    })
}

fn is_ok_pattern(pat: &syn::Pat) -> bool {
    match pat {
        syn::Pat::TupleStruct(ts) => ends_with(&path_text(&ts.path), "Ok"),
        syn::Pat::Path(p) => ends_with(&path_text(&p.path), "Ok"),
        syn::Pat::Paren(p) => is_ok_pattern(&p.pat),
        _ => false,
    }
}

fn block_always_exits(block: &syn::Block) -> bool {
    for stmt in &block.stmts {
        match stmt {
            syn::Stmt::Expr(e, _) => {
                if expr_always_exits(e) {
                    return true;
                }
            }
            syn::Stmt::Macro(_) => {}
            syn::Stmt::Local(_) => {}
            syn::Stmt::Item(_) => {}
        }
    }
    false
}

fn expr_always_exits(expr: &syn::Expr) -> bool {
    match unwrap_expr(expr) {
        syn::Expr::Return(_) | syn::Expr::Break(_) | syn::Expr::Continue(_) => true,
        syn::Expr::Block(b) => block_always_exits(&b.block),
        syn::Expr::If(e) => {
            block_always_exits(&e.then_branch)
                && e.else_branch.as_ref().is_some_and(|(_, ex)| expr_always_exits(ex))
        }
        syn::Expr::Match(m) => !m.arms.is_empty() && m.arms.iter().all(|a| expr_always_exits(&a.body)),
        syn::Expr::Macro(m) => {
            let name = path_text(&m.mac.path);
            ["panic", "unreachable", "todo", "unimplemented"].iter().any(|t| ends_with(&name, t))
        }
        _ => false,
    }
}

fn is_result_expr(expr: &syn::Expr, scope: &Scope<'_>, index: &FnIndex<'_>) -> bool {
    if is_ignored_expr(expr) {
        return false;
    }
    match unwrap_expr(expr) {
        syn::Expr::MethodCall(m) => {
            let name = m.method.to_string();
            if RESULT_METHODS.contains(&name.as_str()) {
                return true;
            }
            // Wait: `unwrap_or_default` / `map` etc. are not themselves Results.
            if matches!(name.as_str(), "map" | "and_then" | "map_err" | "or_else") {
                return is_result_expr(&m.receiver, scope, index);
            }
            false
        }
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = &*c.func {
                let text = path_text(&p.path);
                // Exclude bare `std::fs::read`? That IS a Result. Exclude `to_string` on values.
                if RESULT_FN_TAILS.iter().any(|t| ends_with(&text, t)) {
                    // Only treat `to_string` / `to_vec` / `to_writer` / `from_*` as Result if qualified (e.g. serde_json::).
                    if matches!(
                        t_last(&text),
                        "to_string"
                            | "to_vec"
                            | "to_writer"
                            | "from_str"
                            | "from_slice"
                            | "from_reader"
                            | "from_value"
                    ) && !text.contains("::")
                    {
                        return false;
                    }
                    return true;
                }
                let segs = path_segments(&p.path);
                let targets = index.resolve(&segs, scope.file, scope.mod_path, scope.uses, scope.self_ty);
                if targets.iter().any(|t| t.returns_result) {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

fn t_last(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

fn is_read_or_parse_result(expr: &syn::Expr, scope: &Scope<'_>, index: &FnIndex<'_>) -> bool {
    if is_ignored_expr(expr) {
        return false;
    }
    match unwrap_expr(expr) {
        syn::Expr::MethodCall(m) => {
            let name = m.method.to_string();
            if READ_PARSE_METHODS.contains(&name.as_str()) {
                return true;
            }
            if matches!(name.as_str(), "map" | "and_then" | "map_err") {
                return is_read_or_parse_result(&m.receiver, scope, index);
            }
            false
        }
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = &*c.func {
                let text = path_text(&p.path);
                if READ_PARSE_FN_TAILS.iter().any(|t| ends_with(&text, t)) {
                    if matches!(t_last(&text), "from_str" | "from_slice" | "from_reader" | "from_value")
                        && !text.contains("::")
                    {
                        return false;
                    }
                    return true;
                }
                let segs = path_segments(&p.path);
                let targets = index.resolve(&segs, scope.file, scope.mod_path, scope.uses, scope.self_ty);
                if targets.iter().any(|t| {
                    t.returns_result && {
                        let lower = t.name.to_ascii_lowercase();
                        lower.contains("read")
                            || lower.contains("parse")
                            || lower.contains("decode")
                            || lower.contains("load")
                    }
                }) {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

fn is_discarded_ok(expr: &syn::Expr) -> bool {
    match unwrap_expr(expr) {
        syn::Expr::MethodCall(m) => m.method == "ok" && m.args.is_empty() && !is_ignored_expr(&m.receiver),
        _ => false,
    }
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
    seen: HashSet<(String, String)>,
    out: Vec<Finding>,
}

impl<'a> Checker<'a> {
    fn emit(&mut self, scope: &Scope<'a>, span: proc_macro2::Span, what: &str, fix: &str) {
        let at = span.start();
        let location = format!("{}:{}:{}", scope.file, at.line, at.column + 1);
        if !self.seen.insert((self.kind.to_string(), location.clone())) {
            return;
        }
        let where_text = if scope.chain.is_empty() {
            "compute".to_string()
        } else {
            format!("helper {} called by compute", scope.chain.join(" -> "))
        };
        self.out.push(Finding {
            rule: "WL519".into(),
            severity: "warning".into(),
            plugin: self.plugin.into(),
            kind: Some(self.kind.to_string()),
            location,
            message: format!("{where_text} {what}, so any error is silently dropped."),
            fix: Some(fix.to_string()),
        });
    }

    fn check_block(&mut self, block: &'a syn::Block, scope: &Scope<'a>) {
        for stmt in &block.stmts {
            match stmt {
                syn::Stmt::Local(l) => {
                    if let Some(init) = &l.init {
                        if matches!(&l.pat, syn::Pat::Wild(_)) {
                            if is_discarded_ok(&init.expr) {
                                self.emit(
                                    scope,
                                    init.expr.span(),
                                    "discards `.ok()` with `let _ =`",
                                    "return the error with `?`, handle `Err`, or document why it is safe to ignore",
                                );
                            } else if is_result_expr(&init.expr, scope, self.index) {
                                self.emit(
                                    scope,
                                    init.expr.span(),
                                    "discards a `Result` with `let _ =`",
                                    "return the error with `?` or handle the `Err` branch",
                                );
                            }
                        }
                        self.check_expr(&init.expr, scope, false);
                    }
                }
                syn::Stmt::Expr(expr, semi) => {
                    let is_stmt = semi.is_some();
                    if is_stmt && is_discarded_ok(expr) {
                        self.emit(
                            scope,
                            expr.span(),
                            "calls `.ok()` and ignores the `None` result",
                            "return the error with `?` or handle `Err` instead of discarding `.ok()`",
                        );
                    }
                    self.check_expr(expr, scope, false);
                }
                _ => {}
            }
        }
    }

    fn check_expr(&mut self, expr: &'a syn::Expr, scope: &Scope<'a>, _tail: bool) {
        match expr {
            syn::Expr::If(e) => {
                if let syn::Expr::Let(l) = unwrap_expr(&e.cond)
                    && is_ok_pattern(&l.pat)
                    && e.else_branch.is_none()
                    && !is_ignored_expr(&l.expr)
                    && !block_always_exits(&e.then_branch)
                {
                    self.emit(
                        scope,
                        e.if_token.span,
                        "uses `if let Ok(..)` without an `else` branch",
                        "add an `else` branch to handle or return the error, or use `?`",
                    );
                }
                self.check_expr(&e.cond, scope, false);
                self.check_block(&e.then_branch, scope);
                if let Some((_, else_expr)) = &e.else_branch {
                    self.check_expr(else_expr, scope, false);
                }
            }
            syn::Expr::MethodCall(m) => {
                if m.method == "unwrap_or_default"
                    && m.args.is_empty()
                    && is_read_or_parse_result(&m.receiver, scope, self.index)
                {
                    self.emit(
                        scope,
                        m.method.span(),
                        "calls `.unwrap_or_default()` on a read or parse `Result`",
                        "return the error with `?` so a failed read or parse is not replaced with a default value",
                    );
                }
                self.check_expr(&m.receiver, scope, false);
                for arg in &m.args {
                    self.check_expr(arg, scope, false);
                }
            }
            syn::Expr::Call(c) => {
                for arg in &c.args {
                    self.check_expr(arg, scope, false);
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
            syn::Expr::Block(b) => self.check_block(&b.block, scope),
            syn::Expr::Match(m) => {
                self.check_expr(&m.expr, scope, false);
                for arm in &m.arms {
                    self.check_expr(&arm.body, scope, false);
                }
            }
            syn::Expr::Loop(l) => self.check_block(&l.body, scope),
            syn::Expr::While(w) => {
                self.check_expr(&w.cond, scope, false);
                self.check_block(&w.body, scope);
            }
            syn::Expr::ForLoop(f) => {
                self.check_expr(&f.expr, scope, false);
                self.check_block(&f.body, scope);
            }
            syn::Expr::Closure(cl) => self.check_expr(&cl.body, scope, false),
            syn::Expr::Return(r) => {
                if let Some(inner) = &r.expr {
                    self.check_expr(inner, scope, false);
                }
            }
            syn::Expr::Let(l) => self.check_expr(&l.expr, scope, false),
            syn::Expr::Paren(p) => self.check_expr(&p.expr, scope, false),
            syn::Expr::Group(g) => self.check_expr(&g.expr, scope, false),
            syn::Expr::Reference(r) => self.check_expr(&r.expr, scope, false),
            syn::Expr::Try(t) => self.check_expr(&t.expr, scope, false),
            syn::Expr::Assign(a) => self.check_expr(&a.right, scope, false),
            syn::Expr::Tuple(t) => {
                for elem in &t.elems {
                    self.check_expr(elem, scope, false);
                }
            }
            syn::Expr::Array(a) => {
                for elem in &a.elems {
                    self.check_expr(elem, scope, false);
                }
            }
            syn::Expr::Struct(s) => {
                for f in &s.fields {
                    self.check_expr(&f.expr, scope, false);
                }
            }
            syn::Expr::Binary(b) => {
                self.check_expr(&b.left, scope, false);
                self.check_expr(&b.right, scope, false);
            }
            syn::Expr::Unary(u) => self.check_expr(&u.expr, scope, false),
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
}

pub(crate) fn check_compute<'a>(ctx: CheckCtx<'a>, block: &'a syn::Block) -> Vec<Finding> {
    let mut checker = Checker {
        index: ctx.index,
        plugin: ctx.plugin,
        kind: ctx.kind,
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
