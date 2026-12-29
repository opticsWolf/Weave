// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! WL551: error or status text in node source uses words from another language
//! (such as Python, NumPy, or Rust panic output).

use std::collections::HashSet;

use crate::index::{FnIndex, UseMap, path_segments};
use crate::wl518::humanize_format;
use crate::{Finding, TraitFlavor, ends_with, path_text};

const MAX_HELPER_DEPTH: usize = 6;

const FOREIGN_PHRASES: &[(&str, &str)] = &[
    ("has no attribute", "has no attribute"),
    ("argument must be a string or a real number", "argument must be a string or a real number"),
    ("object is not", "object is not"),
    ("panicked at", "panicked at"),
    ("module 'numpy'", "module 'numpy'"),
    ("module \"numpy\"", "module \"numpy\""),
    ("module 'polars'", "module 'polars'"),
    ("module \"polars\"", "module \"polars\""),
    ("module 'python'", "module 'python'"),
    ("module \"python\"", "module \"python\""),
];

const FOREIGN_WORDS: &[(&str, &str)] = &[("nonetype", "NoneType"), ("traceback", "Traceback")];

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

pub(crate) fn find_foreign_phrase(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    for &(needle, label) in FOREIGN_PHRASES {
        if lower.contains(needle) {
            return Some(label);
        }
    }
    for &(word, label) in FOREIGN_WORDS {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(word) {
            let abs = from + pos;
            let before_ok = abs == 0 || !lower[..abs].chars().next_back().is_some_and(is_word_char);
            let after_idx = abs + word.len();
            let after_ok =
                after_idx == lower.len() || !lower[after_idx..].chars().next().is_some_and(is_word_char);
            if before_ok && after_ok {
                return Some(label);
            }
            from = after_idx;
        }
    }
    None
}

fn find_in_expr(expr: &syn::Expr, out: &mut Vec<(proc_macro2::Span, String, &'static str)>) {
    match expr {
        syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(s), .. }) => {
            let val = s.value();
            if let Some(phrase) = find_foreign_phrase(&val) {
                out.push((s.span(), val, phrase));
            }
        }
        syn::Expr::Macro(m) => {
            if ends_with(&path_text(&m.mac.path), "format")
                && let Ok(lit) = syn::parse2::<syn::LitStr>(
                    m.mac.tokens.clone().into_iter().take(1).collect::<proc_macro2::TokenStream>(),
                )
            {
                let val = lit.value();
                if let Some(phrase) = find_foreign_phrase(&val) {
                    out.push((lit.span(), humanize_format(&val), phrase));
                }
            }
        }
        syn::Expr::Paren(p) => find_in_expr(&p.expr, out),
        syn::Expr::Group(g) => find_in_expr(&g.expr, out),
        syn::Expr::Reference(r) => find_in_expr(&r.expr, out),
        syn::Expr::Call(c) => {
            for arg in &c.args {
                find_in_expr(arg, out);
            }
        }
        syn::Expr::MethodCall(m) => {
            find_in_expr(&m.receiver, out);
            for arg in &m.args {
                find_in_expr(arg, out);
            }
        }
        syn::Expr::Block(b) => {
            for stmt in &b.block.stmts {
                if let syn::Stmt::Expr(e, _) = stmt {
                    find_in_expr(e, out);
                }
            }
        }
        syn::Expr::Closure(cl) => find_in_expr(&cl.body, out),
        syn::Expr::If(e) => {
            for stmt in &e.then_branch.stmts {
                if let syn::Stmt::Expr(ex, _) = stmt {
                    find_in_expr(ex, out);
                }
            }
            if let Some((_, ex)) = &e.else_branch {
                find_in_expr(ex, out);
            }
        }
        syn::Expr::Match(m) => {
            for arm in &m.arms {
                find_in_expr(&arm.body, out);
            }
        }
        _ => {}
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
    flavor: TraitFlavor,
    seen: HashSet<(String, String)>,
    out: Vec<Finding>,
}

impl<'a> Checker<'a> {
    fn emit_matches(&mut self, scope: &Scope<'a>, context: &str, expr: &syn::Expr) {
        let mut hits = Vec::new();
        find_in_expr(expr, &mut hits);
        for (span, shown, phrase) in hits {
            let at = span.start();
            let location = format!("{}:{}:{}", scope.file, at.line, at.column + 1);
            if !self.seen.insert((self.kind.to_string(), location.clone())) {
                continue;
            }
            let who = if scope.chain.is_empty() {
                "compute".to_string()
            } else {
                format!("helper {} called by compute", scope.chain.join(" -> "))
            };
            self.out.push(Finding {
                rule: "WL551".into(),
                severity: "warning".into(),
                plugin: self.plugin.into(),
                kind: Some(self.kind.to_string()),
                location,
                message: format!(
                    "{who} uses {context} text '{shown}' containing '{phrase}', which comes from another language or runtime."
                ),
                fix: Some("rewrite the message in plain words for Weave users without naming another language's runtime".into()),
            });
        }
    }

    fn check_block(&mut self, block: &'a syn::Block, scope: &Scope<'a>) {
        for stmt in &block.stmts {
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
            syn::Expr::Call(c) => {
                if let syn::Expr::Path(p) = &*c.func {
                    let text = path_text(&p.path);
                    if ends_with(&text, "Err")
                        || ends_with(&text, "KernelError::new")
                        || ends_with(&text, "KernelError::cancelled")
                    {
                        for arg in &c.args {
                            self.emit_matches(scope, "error", arg);
                        }
                    }
                    if scope.depth < MAX_HELPER_DEPTH {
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
                for arg in &c.args {
                    self.check_expr(arg, scope);
                }
            }
            syn::Expr::MethodCall(m) => {
                let method = m.method.to_string();
                let is_ctx = matches!(&*m.receiver, syn::Expr::Path(p) if p.path.get_ident().is_some_and(|id| {
                    let s = id.to_string();
                    s == "ctx" || s == "context" || s.ends_with("_ctx")
                }));
                if is_ctx && method == "display" && m.args.len() == 2 {
                    self.emit_matches(scope, "status", &m.args[1]);
                } else if is_ctx && self.flavor == TraitFlavor::Sdk && method == "status" && m.args.len() == 1
                {
                    self.emit_matches(scope, "status", &m.args[0]);
                } else if matches!(method.as_str(), "map_err" | "ok_or" | "ok_or_else") {
                    for arg in &m.args {
                        self.emit_matches(scope, "error", arg);
                    }
                }
                self.check_expr(&m.receiver, scope);
                for arg in &m.args {
                    self.check_expr(arg, scope);
                }
            }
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
            syn::Expr::Closure(cl) => self.check_expr(&cl.body, scope),
            syn::Expr::Return(r) => {
                if let Some(inner) = &r.expr {
                    self.check_expr(inner, scope);
                }
            }
            syn::Expr::Paren(p) => self.check_expr(&p.expr, scope),
            syn::Expr::Group(g) => self.check_expr(&g.expr, scope),
            syn::Expr::Reference(r) => self.check_expr(&r.expr, scope),
            syn::Expr::Try(t) => self.check_expr(&t.expr, scope),
            syn::Expr::Assign(a) => self.check_expr(&a.right, scope),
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

pub(crate) fn check_file<'a>(
    index: &'a FnIndex<'a>,
    file: &'a str,
    plugin: &'a str,
    already_seen: &mut HashSet<String>,
) -> Vec<Finding> {
    let mut out = Vec::new();
    for f in &index.fns {
        if f.file != file {
            continue;
        }
        let mut checker = Checker {
            index,
            plugin,
            kind: "",
            flavor: TraitFlavor::Core,
            seen: HashSet::new(),
            out: Vec::new(),
        };
        let scope = Scope {
            file: &f.file,
            mod_path: &f.mod_path,
            uses: &f.uses,
            self_ty: f.self_ty.as_deref(),
            depth: MAX_HELPER_DEPTH,
            chain: vec![f.name.clone()],
            visited: HashSet::new(),
        };
        checker.check_block(f.block, &scope);
        for mut finding in checker.out {
            if already_seen.insert(finding.location.clone()) {
                finding.kind = None;
                finding.message = finding.message.replace(
                    &format!("helper {} called by compute ", f.name),
                    &format!("function {} ", f.name),
                );
                out.push(finding);
            }
        }
    }
    out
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
