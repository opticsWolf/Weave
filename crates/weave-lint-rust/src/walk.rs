// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Unified AST walk over `compute` and the helpers it calls.
//!
//! One `Scope`, one `Env`, one depth limit (`MAX_HELPER_DEPTH`), and one
//! expression/statement traversal drive WL518, WL519, WL550, and WL551 so a
//! Rust syntax construct handled once (`if let` chains, `let ... else`,
//! loops, closures, `await`, `vec![]`, etc.) is handled consistently by every
//! rule.

use std::collections::{HashMap, HashSet};

use syn::spanned::Spanned;

use crate::index::{FnDef, FnIndex, UseMap, path_segments, simple_pat_ident};
use crate::wl518::{self, ErrVal};
use crate::wl519;
use crate::wl550;
use crate::wl551;
use crate::{Finding, TraitFlavor, ends_with, path_text};

pub(crate) const MAX_HELPER_DEPTH: usize = 6;
const MAX_CLOSURE_DEPTH: usize = 4;

#[derive(Clone)]
pub(crate) struct ClosureDef<'a> {
    pub(crate) params: Vec<Option<String>>,
    pub(crate) body: &'a syn::Expr,
}

#[derive(Clone, Default)]
pub(crate) struct Env<'a> {
    pub(crate) vars: HashMap<String, ErrVal>,
    pub(crate) empty_vars: HashMap<String, &'static str>,
    pub(crate) checked_err_vars: HashSet<String>,
    pub(crate) closures: HashMap<String, ClosureDef<'a>>,
}

impl<'a> Env<'a> {
    pub(crate) fn bind_err_pat(&mut self, pat: &syn::Pat, val: ErrVal) {
        if val.is_empty() {
            return;
        }
        match pat {
            syn::Pat::Ident(id) => {
                self.vars.entry(id.ident.to_string()).or_default().merge(val);
            }
            syn::Pat::Type(t) => self.bind_err_pat(&t.pat, val),
            syn::Pat::Reference(r) => self.bind_err_pat(&r.pat, val),
            syn::Pat::Paren(p) => self.bind_err_pat(&p.pat, val),
            syn::Pat::Tuple(t) => {
                for (i, elem) in t.elems.iter().enumerate() {
                    if let Some(sub) = val.tuple.get(&i) {
                        self.bind_err_pat(elem, sub.clone());
                    }
                }
            }
            syn::Pat::TupleStruct(ts) => {
                for (i, elem) in ts.elems.iter().enumerate() {
                    if let Some(sub) = val.tuple.get(&i) {
                        self.bind_err_pat(elem, sub.clone());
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
                        self.bind_err_pat(&f.pat, sub.clone());
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn assign_err_place(&mut self, target: &syn::Expr, val: ErrVal) {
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

#[derive(Clone)]
pub(crate) struct Scope<'a> {
    pub(crate) file: &'a str,
    pub(crate) mod_path: &'a [String],
    pub(crate) uses: &'a UseMap,
    pub(crate) self_ty: Option<&'a str>,
    pub(crate) ctx_names: &'a HashSet<String>,
    pub(crate) flavor: TraitFlavor,
    pub(crate) plugin: &'a str,
    pub(crate) kind: &'a str,
    pub(crate) depth: usize,
    pub(crate) closure_depth: usize,
    pub(crate) in_err_closure: bool,
    pub(crate) in_err_context: bool,
    pub(crate) chain: Vec<String>,
    pub(crate) visited: HashSet<usize>,
    pub(crate) enclosing_return_line: Option<usize>,
}

pub(crate) struct VoidDisplay {
    pub(crate) span: proc_macro2::Span,
    pub(crate) text: String,
    pub(crate) chain: Vec<String>,
}

#[derive(Clone)]
pub(crate) struct PendingWait {
    pub(crate) span: proc_macro2::Span,
    pub(crate) text: String,
    pub(crate) chain: Vec<String>,
    pub(crate) overwritten_vars: HashSet<String>,
}

pub(crate) struct BlockSummary {
    pub(crate) void_displays: Vec<VoidDisplay>,
    pub(crate) pending_waits: Vec<PendingWait>,
    pub(crate) assigned_vars: HashSet<String>,
    pub(crate) checked_err_vars: HashSet<String>,
}

pub(crate) struct Walker<'a> {
    pub(crate) index: &'a FnIndex<'a>,
    seen: HashSet<(String, String, String)>,
    pub(crate) out: Vec<Finding>,
}

impl<'a> Walker<'a> {
    pub(crate) fn new(index: &'a FnIndex<'a>) -> Self {
        Walker { index, seen: HashSet::new(), out: Vec::new() }
    }

    pub(crate) fn emit(
        &mut self,
        rule: &str,
        severity: &str,
        scope: &Scope<'a>,
        span: proc_macro2::Span,
        message: String,
        fix: String,
    ) {
        let at = span.start();
        let location = format!("{}:{}:{}", scope.file, at.line, at.column + 1);
        if !self.seen.insert((rule.to_string(), scope.kind.to_string(), location.clone())) {
            return;
        }
        self.out.push(Finding {
            rule: rule.into(),
            severity: severity.into(),
            plugin: scope.plugin.into(),
            kind: Some(scope.kind.to_string()),
            location,
            message,
            fix: Some(fix),
        });
    }

    pub(crate) fn display_call<'b>(
        &self,
        expr: &'b syn::Expr,
        scope: &Scope<'a>,
    ) -> Option<(proc_macro2::Span, &'b syn::Expr)> {
        let syn::Expr::MethodCall(m) = expr else { return None };
        let syn::Expr::Path(recv) = &*m.receiver else { return None };
        let ident = recv.path.get_ident()?;
        let recv_name = ident.to_string();
        if !scope.ctx_names.contains(&recv_name) {
            return None;
        }
        let method = m.method.to_string();
        if method == "display" && m.args.len() == 2 {
            Some((m.method.span(), &m.args[1]))
        } else if scope.flavor == TraitFlavor::Sdk && method == "status" && m.args.len() == 1 {
            Some((m.method.span(), &m.args[0]))
        } else {
            None
        }
    }

    pub(crate) fn eval_err_expr(&mut self, expr: &'a syn::Expr, env: &Env<'a>, scope: &Scope<'a>) -> ErrVal {
        wl518::eval_err_expr(self, expr, env, scope)
    }

    pub(crate) fn eval_block_err(
        &mut self,
        block: &'a syn::Block,
        env: &Env<'a>,
        scope: &Scope<'a>,
    ) -> ErrVal {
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
                            let val = self.eval_err_expr(&init.expr, &local, scope);
                            local.bind_err_pat(&l.pat, val);
                        }
                    }
                }
                syn::Stmt::Expr(syn::Expr::Assign(a), _) => {
                    let val = self.eval_err_expr(&a.right, &local, scope);
                    local.assign_err_place(&a.left, val);
                }
                syn::Stmt::Expr(e, None) => return self.eval_err_expr(e, &local, scope),
                _ => {}
            }
        }
        ErrVal::default()
    }

    pub(crate) fn eval_closure_return(
        &mut self,
        closure: &ClosureDef<'a>,
        args: &'a syn::punctuated::Punctuated<syn::Expr, syn::Token![,]>,
        env: &Env<'a>,
        scope: &Scope<'a>,
    ) -> ErrVal {
        let mut child_env = env.clone();
        for (param, arg) in closure.params.iter().zip(args.iter()) {
            if let Some(name) = param {
                let val = self.eval_err_expr(arg, env, scope);
                if !val.is_empty() {
                    child_env.vars.insert(name.clone(), val);
                }
            }
        }
        let mut child_scope = scope.clone();
        child_scope.closure_depth += 1;
        self.eval_err_expr(closure.body, &child_env, &child_scope)
    }

    pub(crate) fn eval_helper_return(
        &mut self,
        target: &'a FnDef<'a>,
        args: &'a syn::punctuated::Punctuated<syn::Expr, syn::Token![,]>,
        env: &Env<'a>,
        scope: &Scope<'a>,
    ) -> ErrVal {
        let mut child_env = Env::default();
        for (param, arg) in crate::index::param_names(target.sig).into_iter().zip(args.iter()) {
            if let Some(name) = param {
                let val = self.eval_err_expr(arg, env, scope);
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
        child_scope.ctx_names = &target.ctx_names;
        child_scope.depth += 1;
        child_scope.visited.insert(target.id);
        self.eval_block_err(target.block, &child_env, &child_scope)
    }

    pub(crate) fn walk_helper_fn(
        &mut self,
        target: &'a FnDef<'a>,
        args: Option<&'a syn::punctuated::Punctuated<syn::Expr, syn::Token![,]>>,
        caller_env: &Env<'a>,
        scope: &Scope<'a>,
    ) -> BlockSummary {
        let mut child_env = Env::default();
        if let Some(args) = args {
            for (param, arg) in crate::index::param_names(target.sig).into_iter().zip(args.iter()) {
                if let Some(name) = param {
                    let val = self.eval_err_expr(arg, caller_env, scope);
                    if !val.is_empty() {
                        child_env.vars.insert(name, val);
                    }
                }
            }
        }
        let mut child_scope = scope.clone();
        child_scope.file = &target.file;
        child_scope.mod_path = &target.mod_path;
        child_scope.uses = &target.uses;
        child_scope.self_ty = target.self_ty.as_deref();
        child_scope.ctx_names = &target.ctx_names;
        child_scope.depth += 1;
        child_scope.visited.insert(target.id);
        child_scope.chain.push(target.name.clone());
        child_scope.enclosing_return_line = None;
        child_scope.in_err_context = false;
        // Helpers returning `KernelError` / `Error` display the error they are
        // constructing, so their tail expression is not a normal return value.
        child_scope.in_err_closure = target.returns_error_type;
        let summary = self.walk_block(target.block, &mut child_env, &child_scope);
        BlockSummary {
            void_displays: if target.returns_unit { summary.void_displays } else { Vec::new() },
            pending_waits: Vec::new(),
            assigned_vars: HashSet::new(),
            checked_err_vars: HashSet::new(),
        }
    }

    pub(crate) fn walk_block(
        &mut self,
        block: &'a syn::Block,
        env: &mut Env<'a>,
        scope: &Scope<'a>,
    ) -> BlockSummary {
        let mut summary = BlockSummary {
            void_displays: Vec::new(),
            pending_waits: Vec::new(),
            assigned_vars: HashSet::new(),
            checked_err_vars: HashSet::new(),
        };
        let block_exits = wl519::block_always_exits(block);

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
                            // WL519: `let _ = ...` on `.ok()` or a `Result`.
                            if matches!(&l.pat, syn::Pat::Wild(_)) {
                                wl519::check_discarded_let(self, &init.expr, scope);
                            }
                            // WL518: propagate error text value.
                            let val = self.eval_err_expr(&init.expr, env, scope);
                            env.bind_err_pat(&l.pat, val);
                            // WL550: track variables initialized to empty values.
                            if let Some(name) = simple_pat_ident(&l.pat) {
                                if let Some(kind) = wl550::empty_value_kind(&init.expr) {
                                    env.empty_vars.insert(name, kind);
                                } else {
                                    env.empty_vars.remove(&name);
                                }
                            }
                            let sub = self.walk_expr(&init.expr, env, scope, false);
                            self.flush_voids(&mut summary, sub.void_displays, rest, scope);
                            summary.pending_waits.extend(sub.pending_waits);
                            summary.assigned_vars.extend(sub.assigned_vars);
                        }
                        // Walk `let ... else { diverge }` block.
                        if let Some((_, diverge)) = &init.diverge {
                            let sub = self.walk_expr(diverge, env, scope, false);
                            self.flush_voids(&mut summary, sub.void_displays, rest, scope);
                            summary.pending_waits.extend(sub.pending_waits);
                            summary.assigned_vars.extend(sub.assigned_vars);
                        }
                    }
                }
                syn::Stmt::Expr(expr, semi) => {
                    let is_stmt = semi.is_some();
                    let is_tail = semi.is_none();

                    if let syn::Expr::Assign(a) = expr {
                        let val = self.eval_err_expr(&a.right, env, scope);
                        env.assign_err_place(&a.left, val);
                        if let syn::Expr::Path(p) = &*a.left
                            && let Some(id) = p.path.get_ident()
                        {
                            let var_name = id.to_string();
                            summary.assigned_vars.insert(var_name.clone());
                            if let Some(kind) = wl550::empty_value_kind(&a.right) {
                                env.empty_vars.insert(var_name, kind);
                            } else {
                                env.empty_vars.remove(&var_name);
                            }
                        }
                    }

                    // WL519: discarded `.ok();` statement.
                    if is_stmt {
                        wl519::check_discarded_ok_stmt(self, expr, scope);
                    }

                    // WL518 / WL550 / WL551: display/status call on context.
                    if let Some((span, msg_expr)) = self.display_call(expr, scope) {
                        if !scope.in_err_closure {
                            // WL518
                            wl518::check_display(self, span, msg_expr, rest, env, scope, &mut summary);
                            // WL550
                            if let Some(wait_text) = wl550::extract_waiting_text(msg_expr) {
                                if let Some((empty_what, ret_line)) =
                                    wl550::returned_empty_value(rest, &env.empty_vars)
                                {
                                    wl550::emit(self, scope, span, &wait_text, empty_what, ret_line);
                                } else if !block_exits {
                                    summary.pending_waits.push(PendingWait {
                                        span,
                                        text: wait_text,
                                        chain: scope.chain.clone(),
                                        overwritten_vars: HashSet::new(),
                                    });
                                }
                            }
                        }
                        // WL551
                        wl551::emit_matches(self, scope, "status", msg_expr);
                    }

                    let sub = self.walk_expr(expr, env, scope, is_tail);
                    env.checked_err_vars.extend(sub.checked_err_vars.iter().cloned());
                    self.flush_voids(&mut summary, sub.void_displays, rest, scope);
                    summary.pending_waits.extend(sub.pending_waits);
                    summary.assigned_vars.extend(sub.assigned_vars);
                    summary.checked_err_vars.extend(sub.checked_err_vars);
                }
                syn::Stmt::Macro(sm) => {
                    self.walk_macro(&sm.mac, scope);
                }
                _ => {}
            }
        }

        // WL550 (`WaitLater`): if a branch showed a waiting text without returning,
        // and the block tail returns a variable initialized to an empty value that
        // was NOT overwritten in that waiting branch, emit WL550.
        if !summary.pending_waits.is_empty()
            && let Some((empty_var, empty_what, ret_line)) =
                wl550::block_return_empty_var(block, &env.empty_vars)
        {
            for pw in &summary.pending_waits {
                if !pw.overwritten_vars.contains(&empty_var) {
                    let mut s = scope.clone();
                    s.chain = pw.chain.clone();
                    wl550::emit(self, &s, pw.span, &pw.text, empty_what, ret_line);
                }
            }
            summary.pending_waits.clear();
        }

        summary
    }

    fn flush_voids(
        &mut self,
        summary: &mut BlockSummary,
        voids: Vec<VoidDisplay>,
        rest: &[syn::Stmt],
        scope: &Scope<'a>,
    ) {
        if voids.is_empty() {
            return;
        }
        if wl518::exits_with_err(rest) {
            return;
        }
        if let Some(ret_line) = wl518::normal_return_line(rest, scope.enclosing_return_line) {
            for vd in voids {
                let mut s = scope.clone();
                s.chain = vd.chain;
                wl518::emit(self, &s, vd.span, &vd.text, ret_line);
            }
        } else {
            summary.void_displays.extend(voids);
        }
    }

    pub(crate) fn walk_expr(
        &mut self,
        expr: &'a syn::Expr,
        env: &Env<'a>,
        scope: &Scope<'a>,
        is_tail: bool,
    ) -> BlockSummary {
        let mut summary = BlockSummary {
            void_displays: Vec::new(),
            pending_waits: Vec::new(),
            assigned_vars: HashSet::new(),
            checked_err_vars: HashSet::new(),
        };

        let merge = |dst: &mut BlockSummary, src: BlockSummary| {
            dst.void_displays.extend(src.void_displays);
            dst.pending_waits.extend(src.pending_waits);
            dst.assigned_vars.extend(src.assigned_vars);
            dst.checked_err_vars.extend(src.checked_err_vars);
        };

        match expr {
            syn::Expr::Block(b) => {
                let mut child = env.clone();
                merge(&mut summary, self.walk_block(&b.block, &mut child, scope));
            }
            syn::Expr::If(e) => {
                // WL519: check `if let Ok(..) = r` and let chains `if x && let Ok(t) = r`.
                wl519::check_if_ok_chain(self, e, env, scope);

                merge(&mut summary, self.walk_expr(&e.cond, env, scope, false));

                let mut then_scope = scope.clone();
                let mut then_env = env.clone();
                if crate::pattern::cond_has_err_let(&e.cond) {
                    then_scope.in_err_context = true;
                    if let Some(var) = crate::pattern::cond_err_let_var(&e.cond) {
                        then_env.checked_err_vars.insert(var);
                    }
                }
                let mut then_sum = self.walk_block(&e.then_branch, &mut then_env, &then_scope);
                // Record which variables were overwritten inside this waiting branch.
                for pw in &mut then_sum.pending_waits {
                    pw.overwritten_vars.extend(then_sum.assigned_vars.iter().cloned());
                }
                summary.void_displays.extend(then_sum.void_displays);
                summary.pending_waits.extend(then_sum.pending_waits);

                if let Some((_, else_expr)) = &e.else_branch {
                    let mut else_sum = self.walk_expr(else_expr, env, scope, is_tail);
                    for pw in &mut else_sum.pending_waits {
                        pw.overwritten_vars.extend(else_sum.assigned_vars.iter().cloned());
                    }
                    summary.void_displays.extend(else_sum.void_displays);
                    summary.pending_waits.extend(else_sum.pending_waits);
                }
                // Propagate `checked_err_vars` if this was `if let Err(..) = &r { ... }`.
                if let Some(var) = crate::pattern::cond_err_let_var(&e.cond) {
                    summary.checked_err_vars.insert(var);
                }
            }
            syn::Expr::Match(m) => {
                // WL519: empty `Err(_)` / `Err(..)` / `_` arm on a Result.
                wl519::check_match_empty_err_arm(self, m, scope);

                merge(&mut summary, self.walk_expr(&m.expr, env, scope, false));
                for arm in &m.arms {
                    if let Some((_, guard)) = &arm.guard {
                        merge(&mut summary, self.walk_expr(guard, env, scope, false));
                    }
                    let mut arm_scope = scope.clone();
                    if crate::pattern::is_err_pattern(&arm.pat) {
                        arm_scope.in_err_context = true;
                    }
                    merge(&mut summary, self.walk_expr(&arm.body, env, &arm_scope, is_tail));
                }
            }
            syn::Expr::Loop(l) => {
                let mut child = env.clone();
                merge(&mut summary, self.walk_block(&l.body, &mut child, scope));
            }
            syn::Expr::While(w) => {
                merge(&mut summary, self.walk_expr(&w.cond, env, scope, false));
                let mut child = env.clone();
                merge(&mut summary, self.walk_block(&w.body, &mut child, scope));
            }
            syn::Expr::ForLoop(f) => {
                merge(&mut summary, self.walk_expr(&f.expr, env, scope, false));
                let mut child = env.clone();
                merge(&mut summary, self.walk_block(&f.body, &mut child, scope));
            }
            syn::Expr::Async(a) => {
                let mut child = env.clone();
                merge(&mut summary, self.walk_block(&a.block, &mut child, scope));
            }
            syn::Expr::Await(a) => merge(&mut summary, self.walk_expr(&a.base, env, scope, is_tail)),
            syn::Expr::Return(r) => {
                if let Some(inner) = &r.expr {
                    merge(&mut summary, self.walk_expr(inner, env, scope, false));
                }
            }
            syn::Expr::Break(b) => {
                if let Some(inner) = &b.expr {
                    merge(&mut summary, self.walk_expr(inner, env, scope, false));
                }
            }
            syn::Expr::Let(l) => merge(&mut summary, self.walk_expr(&l.expr, env, scope, false)),
            syn::Expr::Paren(p) => merge(&mut summary, self.walk_expr(&p.expr, env, scope, is_tail)),
            syn::Expr::Group(g) => merge(&mut summary, self.walk_expr(&g.expr, env, scope, is_tail)),
            syn::Expr::Reference(r) => merge(&mut summary, self.walk_expr(&r.expr, env, scope, is_tail)),
            syn::Expr::Try(t) => merge(&mut summary, self.walk_expr(&t.expr, env, scope, is_tail)),
            syn::Expr::Cast(c) => merge(&mut summary, self.walk_expr(&c.expr, env, scope, false)),
            syn::Expr::Assign(a) => {
                merge(&mut summary, self.walk_expr(&a.right, env, scope, false));
            }
            syn::Expr::Binary(b) => {
                merge(&mut summary, self.walk_expr(&b.left, env, scope, false));
                merge(&mut summary, self.walk_expr(&b.right, env, scope, false));
            }
            syn::Expr::Unary(u) => merge(&mut summary, self.walk_expr(&u.expr, env, scope, false)),
            syn::Expr::Tuple(t) => {
                for elem in &t.elems {
                    merge(&mut summary, self.walk_expr(elem, env, scope, false));
                }
            }
            syn::Expr::Array(a) => {
                for elem in &a.elems {
                    merge(&mut summary, self.walk_expr(elem, env, scope, false));
                }
            }
            syn::Expr::Repeat(r) => {
                merge(&mut summary, self.walk_expr(&r.expr, env, scope, false));
            }
            syn::Expr::Struct(s) => {
                for f in &s.fields {
                    merge(&mut summary, self.walk_expr(&f.expr, env, scope, false));
                }
                if let Some(rest) = &s.rest {
                    merge(&mut summary, self.walk_expr(rest, env, scope, false));
                }
            }
            syn::Expr::Field(f) => merge(&mut summary, self.walk_expr(&f.base, env, scope, false)),
            syn::Expr::Index(ix) => {
                merge(&mut summary, self.walk_expr(&ix.expr, env, scope, false));
                merge(&mut summary, self.walk_expr(&ix.index, env, scope, false));
            }
            syn::Expr::Range(r) => {
                if let Some(start) = &r.start {
                    merge(&mut summary, self.walk_expr(start, env, scope, false));
                }
                if let Some(end) = &r.end {
                    merge(&mut summary, self.walk_expr(end, env, scope, false));
                }
            }
            syn::Expr::Closure(_) => {
                // Local closures are checked at their call sites with parameter
                // substitution, and `.map_err(...)` closures are handled below.
            }
            syn::Expr::MethodCall(m) => {
                let method = m.method.to_string();
                // WL518: fallback error literal.
                if !scope.in_err_closure {
                    wl518::check_fallback(self, m, scope);
                }
                // WL519: `.unwrap_or_default()` on a read/parse `Result`.
                wl519::check_unwrap_or_default(self, m, scope);
                // WL551: `map_err` / `ok_or` / `ok_or_else`.
                if matches!(method.as_str(), "map_err" | "ok_or" | "ok_or_else") {
                    for arg in &m.args {
                        wl551::emit_matches(self, scope, "error", arg);
                    }
                }
                merge(&mut summary, self.walk_expr(&m.receiver, env, scope, false));
                for arg in &m.args {
                    if let syn::Expr::Closure(cl) = arg {
                        let mut child_scope = scope.clone();
                        child_scope.in_err_closure = method == "map_err";
                        child_scope.enclosing_return_line = None;
                        let child_env = env.clone();
                        merge(&mut summary, self.walk_expr(&cl.body, &child_env, &child_scope, true));
                    } else {
                        merge(&mut summary, self.walk_expr(arg, env, scope, false));
                    }
                }
            }
            syn::Expr::Call(c) => {
                if let syn::Expr::Path(p) = &*c.func {
                    let text = path_text(&p.path);
                    // WL551: error constructors.
                    if ends_with(&text, "Err")
                        || ends_with(&text, "KernelError::new")
                        || ends_with(&text, "KernelError::cancelled")
                    {
                        for arg in &c.args {
                            wl551::emit_matches(self, scope, "error", arg);
                        }
                    }
                }
                for arg in &c.args {
                    merge(&mut summary, self.walk_expr(arg, env, scope, false));
                }
                if let syn::Expr::Path(p) = &*c.func {
                    // Local closure call.
                    if let Some(id) = p.path.get_ident()
                        && let Some(closure) = env.closures.get(&id.to_string()).cloned()
                        && scope.closure_depth < MAX_CLOSURE_DEPTH
                    {
                        let mut child_env = env.clone();
                        for (param, arg) in closure.params.iter().zip(c.args.iter()) {
                            if let Some(name) = param {
                                let val = self.eval_err_expr(arg, env, scope);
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
                        merge(&mut summary, self.walk_expr(closure.body, &child_env, &child_scope, true));
                        return summary;
                    }
                    // Helper function call (same crate, multi-hop, #[cfg]-agnostic).
                    if scope.depth < MAX_HELPER_DEPTH {
                        let segs = path_segments(&p.path);
                        let targets =
                            self.index.resolve(&segs, scope.file, scope.mod_path, scope.uses, scope.self_ty);
                        for target in targets {
                            if scope.visited.contains(&target.id) {
                                continue;
                            }
                            let sub = self.walk_helper_fn(target, Some(&c.args), env, scope);
                            summary.void_displays.extend(sub.void_displays);
                        }
                    }
                }
            }
            syn::Expr::Macro(m) => {
                self.walk_macro(&m.mac, scope);
            }
            _ => {}
        }

        summary
    }

    fn walk_macro(&mut self, mac: &syn::Macro, scope: &Scope<'a>) {
        let mac_path = path_text(&mac.path);
        let is_fmt = [
            "print",
            "println",
            "eprint",
            "eprintln",
            "format",
            "write",
            "writeln",
            "panic",
            "assert",
            "assert_eq",
            "assert_ne",
            "debug_assert",
        ]
        .iter()
        .any(|t| ends_with(&mac_path, t));
        if is_fmt {
            return;
        }
        let parser = syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
        if let Ok(exprs) = syn::parse::Parser::parse2(parser, mac.tokens.clone()) {
            for elem in &exprs {
                if ends_with(&mac_path, "vec") || matches!(elem, syn::Expr::Closure(_)) {
                    wl519::check_owned_expr(self, elem, scope);
                    wl551::check_owned_expr(self, elem, scope);
                }
            }
        }
    }
}
