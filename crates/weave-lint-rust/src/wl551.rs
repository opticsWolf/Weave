// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! WL551: error or status text in node source uses words from another language
//! (such as Python, NumPy, Polars, or Rust panic output).
//!
//! Uses the unified [`crate::walk::Walker`] for `compute` and its helpers, and
//! also scans shared non-test crate functions (such as `py_float`) so helpers
//! re-exported to other crates are still checked.

use std::collections::HashSet;

use crate::index::FnIndex;
use crate::pattern::humanize_format;
use crate::walk::{Env, Scope, Walker};
use crate::{Finding, TraitFlavor, ends_with, path_text};

const FOREIGN_PHRASES: &[(&str, &str)] = &[
    ("has no attribute", "has no attribute"),
    ("argument must be a string or a real number", "argument must be a string or a real number"),
    ("object is not callable", "object is not callable"),
    ("object is not iterable", "object is not iterable"),
    ("object is not subscriptable", "object is not subscriptable"),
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

pub(crate) fn emit_matches<'a>(walker: &mut Walker<'a>, scope: &Scope<'a>, context: &str, expr: &syn::Expr) {
    let mut hits = Vec::new();
    find_in_expr(expr, &mut hits);
    for (span, shown, phrase) in hits {
        let who = if scope.chain.is_empty() {
            "compute".to_string()
        } else {
            format!("helper {} called by compute", scope.chain.join(" -> "))
        };
        walker.emit(
            "WL551",
            "warning",
            scope,
            span,
            format!(
                "{who} uses {context} text '{shown}' containing '{phrase}', which comes from another language or runtime."
            ),
            "rewrite the message in plain words for Weave users without naming another language's runtime"
                .into(),
        );
    }
}

/// Check an expression parsed from a macro token stream (such as `vec![]`
/// or a closure written directly in macro arguments).
pub(crate) fn check_owned_expr<'a>(walker: &mut Walker<'a>, expr: &syn::Expr, scope: &Scope<'a>) {
    struct OwnedWl551<'w, 'a> {
        walker: &'w mut Walker<'a>,
        scope: &'w Scope<'a>,
    }
    impl<'ast> syn::visit::Visit<'ast> for OwnedWl551<'_, '_> {
        fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
            if let syn::Expr::Path(p) = &*c.func {
                let text = path_text(&p.path);
                if ends_with(&text, "Err")
                    || ends_with(&text, "KernelError::new")
                    || ends_with(&text, "KernelError::cancelled")
                {
                    for arg in &c.args {
                        emit_matches(self.walker, self.scope, "error", arg);
                    }
                }
            }
            syn::visit::visit_expr_call(self, c);
        }
        fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
            let method = m.method.to_string();
            if matches!(method.as_str(), "map_err" | "ok_or" | "ok_or_else") {
                for arg in &m.args {
                    emit_matches(self.walker, self.scope, "error", arg);
                }
            } else if method == "display" && m.args.len() == 2 {
                if let syn::Expr::Path(p) = &*m.receiver
                    && let Some(id) = p.path.get_ident()
                    && self.scope.ctx_names.contains(&id.to_string())
                {
                    emit_matches(self.walker, self.scope, "status", &m.args[1]);
                }
            } else if self.scope.flavor == TraitFlavor::Sdk
                && method == "status"
                && m.args.len() == 1
                && let syn::Expr::Path(p) = &*m.receiver
                && let Some(id) = p.path.get_ident()
                && self.scope.ctx_names.contains(&id.to_string())
            {
                emit_matches(self.walker, self.scope, "status", &m.args[0]);
            }
            syn::visit::visit_expr_method_call(self, m);
        }
    }
    let mut visitor = OwnedWl551 { walker, scope };
    syn::visit::visit_expr(&mut visitor, expr);
}

/// Scan all non-test functions in *file* for WL551 error/status wording
/// (catching shared helpers re-exported to other crates, like `py_float`).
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
        let mut walker = Walker::new(index);
        let scope = Scope {
            file: &f.file,
            mod_path: &f.mod_path,
            uses: &f.uses,
            self_ty: f.self_ty.as_deref(),
            ctx_names: &f.ctx_names,
            flavor: TraitFlavor::Core,
            plugin,
            kind: "",
            depth: crate::walk::MAX_HELPER_DEPTH,
            closure_depth: 0,
            in_err_closure: false,
            in_err_context: false,
            chain: vec![f.name.clone()],
            visited: HashSet::new(),
            enclosing_return_line: None,
        };
        let mut env = Env::default();
        walker.walk_block(f.block, &mut env, &scope);
        for mut finding in walker.out {
            if finding.rule == "WL551" && already_seen.insert(finding.location.clone()) {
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
