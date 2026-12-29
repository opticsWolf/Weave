// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! WL519: errors dropped without a word in `compute` or the helpers it calls.
//!
//! Uses the unified [`crate::walk::Walker`]. Reports:
//! * `if let Ok(..) = expr { ... }` without an `else`, including inside let
//!   chains (`if cond && let Ok(t) = expr { ... }`), unless the `then` branch
//!   always exits via `return`/`break`/`continue` or the error was already
//!   inspected,
//! * `match` on a `Result` with an empty `Err(_)` / `Err(..)` / `_` arm,
//! * `expr.ok()` whose `Option` is discarded (`expr.ok();` or `let _ = expr.ok();`),
//! * `let _ = expr;` on a `Result` (not channel sends, `String` writes, locks,
//!   or temp-file cleanup),
//! * `expr.unwrap_or_default()` on a `Result` from reading a file or parsing input.

use syn::spanned::Spanned;

use crate::index::path_segments;
use crate::pattern::unwrap_expr;
use crate::walk::{Env, Scope, Walker};
use crate::{ends_with, path_text};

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

/// Methods whose `Result` is commonly tested with `if let Ok(..)` only to
/// ask whether an entry exists (e.g. `table.column_index(name)`).
const EXISTENCE_CHECK_METHODS: &[&str] = &["column_index"];

fn is_existence_check(expr: &syn::Expr) -> bool {
    matches!(
        unwrap_expr(expr),
        syn::Expr::MethodCall(m) if EXISTENCE_CHECK_METHODS.contains(&m.method.to_string().as_str())
    )
}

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

fn is_ignored_expr(expr: &syn::Expr) -> bool {
    match unwrap_expr(expr) {
        syn::Expr::MethodCall(m) => {
            let name = m.method.to_string();
            if IGNORED_METHODS.contains(&name.as_str()) {
                return true;
            }
            // Formatted writes into an in-memory String or buffer are infallible.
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

fn is_err_or_wild_pattern(pat: &syn::Pat) -> bool {
    match pat {
        syn::Pat::Wild(_) => true,
        syn::Pat::TupleStruct(ts) => ends_with(&path_text(&ts.path), "Err"),
        syn::Pat::Path(p) => ends_with(&path_text(&p.path), "Err"),
        syn::Pat::Paren(p) => is_err_or_wild_pattern(&p.pat),
        syn::Pat::Or(o) => o.cases.iter().any(is_err_or_wild_pattern),
        _ => false,
    }
}

fn collect_ok_lets<'a>(cond: &'a syn::Expr, out: &mut Vec<&'a syn::ExprLet>) {
    match unwrap_expr(cond) {
        syn::Expr::Let(l) if is_ok_pattern(&l.pat) => out.push(l),
        syn::Expr::Binary(b) if matches!(b.op, syn::BinOp::And(_)) => {
            collect_ok_lets(&b.left, out);
            collect_ok_lets(&b.right, out);
        }
        _ => {}
    }
}

pub(crate) fn block_always_exits(block: &syn::Block) -> bool {
    for stmt in &block.stmts {
        if let syn::Stmt::Expr(e, _) = stmt
            && expr_always_exits(e)
        {
            return true;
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

fn t_last(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

fn is_result_expr(expr: &syn::Expr, scope: &Scope<'_>, walker: &Walker<'_>) -> bool {
    if is_ignored_expr(expr) {
        return false;
    }
    match unwrap_expr(expr) {
        syn::Expr::MethodCall(m) => {
            let name = m.method.to_string();
            if RESULT_METHODS.contains(&name.as_str()) {
                return true;
            }
            // Combinators preserve whether the receiver is a Result.
            if matches!(name.as_str(), "map" | "and_then" | "map_err" | "or_else") {
                return is_result_expr(&m.receiver, scope, walker);
            }
            false
        }
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = &*c.func {
                let text = path_text(&p.path);
                if RESULT_FN_TAILS.iter().any(|t| ends_with(&text, t)) {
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
                let targets =
                    walker.index.resolve(&segs, scope.file, scope.mod_path, scope.uses, scope.self_ty);
                if targets.iter().any(|t| t.returns_result) {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

fn is_read_or_parse_result(expr: &syn::Expr, scope: &Scope<'_>, walker: &Walker<'_>) -> bool {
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
                return is_read_or_parse_result(&m.receiver, scope, walker);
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
                let targets =
                    walker.index.resolve(&segs, scope.file, scope.mod_path, scope.uses, scope.self_ty);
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
    matches!(unwrap_expr(expr), syn::Expr::MethodCall(m) if m.method == "ok" && m.args.is_empty() && !is_ignored_expr(&m.receiver))
}

fn is_empty_arm_body(expr: &syn::Expr) -> bool {
    match unwrap_expr(expr) {
        syn::Expr::Block(b) => {
            b.block.stmts.is_empty()
                || (b.block.stmts.len() == 1
                    && matches!(&b.block.stmts[0], syn::Stmt::Expr(syn::Expr::Tuple(t), _) if t.elems.is_empty()))
        }
        syn::Expr::Tuple(t) => t.elems.is_empty(),
        _ => false,
    }
}

fn who_text(scope: &Scope<'_>) -> String {
    if scope.chain.is_empty() {
        "compute".to_string()
    } else {
        format!("helper {} called by compute", scope.chain.join(" -> "))
    }
}

pub(crate) fn check_discarded_let<'a>(walker: &mut Walker<'a>, init_expr: &syn::Expr, scope: &Scope<'a>) {
    if is_discarded_ok(init_expr) {
        walker.emit(
            "WL519",
            "warning",
            scope,
            init_expr.span(),
            format!("{} discards `.ok()` with `let _ =`, so any error is silently dropped.", who_text(scope)),
            "return the error with `?`, handle `Err`, or document why it is safe with `// weave-lint: allow(WL519) reason`".into(),
        );
    } else if is_result_expr(init_expr, scope, walker) {
        walker.emit(
            "WL519",
            "warning",
            scope,
            init_expr.span(),
            format!("{} discards a `Result` with `let _ =`, so any error is silently dropped.", who_text(scope)),
            "return the error with `?`, handle `Err`, or document why it is safe with `// weave-lint: allow(WL519) reason`".into(),
        );
    }
}

pub(crate) fn check_discarded_ok_stmt<'a>(walker: &mut Walker<'a>, expr: &syn::Expr, scope: &Scope<'a>) {
    if is_discarded_ok(expr) {
        walker.emit(
            "WL519",
            "warning",
            scope,
            expr.span(),
            format!(
                "{} calls `.ok()` and ignores the `None` result, so any error is silently dropped.",
                who_text(scope)
            ),
            "return the error with `?`, handle `Err`, or document why it is safe with `// weave-lint: allow(WL519) reason`".into(),
        );
    }
}

pub(crate) fn check_if_ok_chain<'a>(
    walker: &mut Walker<'a>,
    e: &syn::ExprIf,
    env: &Env<'a>,
    scope: &Scope<'a>,
) {
    if e.else_branch.is_some() || block_always_exits(&e.then_branch) {
        return;
    }
    let mut ok_lets = Vec::new();
    collect_ok_lets(&e.cond, &mut ok_lets);
    for l in ok_lets {
        if is_ignored_expr(&l.expr) || is_existence_check(&l.expr) {
            continue;
        }
        if let syn::Expr::Path(p) = unwrap_expr(&l.expr)
            && let Some(id) = p.path.get_ident()
            && env.checked_err_vars.contains(&id.to_string())
        {
            continue;
        }
        walker.emit(
            "WL519",
            "warning",
            scope,
            l.span(),
            format!(
                "{} uses `if let Ok(..)` with no `else`, so any error is silently dropped.",
                who_text(scope)
            ),
            "add an `else` branch to handle or return the error, or use `?`".into(),
        );
    }
}

pub(crate) fn check_match_empty_err_arm<'a>(walker: &mut Walker<'a>, m: &syn::ExprMatch, scope: &Scope<'a>) {
    if is_ignored_expr(&m.expr) {
        return;
    }
    let has_ok_arm = m.arms.iter().any(|arm| is_ok_pattern(&arm.pat));
    if !has_ok_arm {
        return;
    }
    for arm in &m.arms {
        if is_err_or_wild_pattern(&arm.pat) && is_empty_arm_body(&arm.body) {
            walker.emit(
                "WL519",
                "warning",
                scope,
                arm.span(),
                format!(
                    "{} matches a `Result` with an empty error arm, so any error is silently dropped.",
                    who_text(scope)
                ),
                "handle or return the error instead of leaving the arm empty".into(),
            );
        }
    }
}

pub(crate) fn check_unwrap_or_default<'a>(
    walker: &mut Walker<'a>,
    m: &syn::ExprMethodCall,
    scope: &Scope<'a>,
) {
    if m.method == "unwrap_or_default"
        && m.args.is_empty()
        && is_read_or_parse_result(&m.receiver, scope, walker)
    {
        walker.emit(
            "WL519",
            "warning",
            scope,
            m.method.span(),
            format!(
                "{} calls `.unwrap_or_default()` on a read or parse `Result`, so any error is silently dropped.",
                who_text(scope)
            ),
            "return the error with `?` so a failed read or parse is not replaced with a default value".into(),
        );
    }
}

/// Check an expression parsed from a macro token stream (such as `vec![]`
/// or a closure written directly in macro arguments).
pub(crate) fn check_owned_expr<'a>(walker: &mut Walker<'a>, expr: &syn::Expr, scope: &Scope<'a>) {
    let empty_env = Env::default();
    struct OwnedWl519<'w, 'a> {
        walker: &'w mut Walker<'a>,
        scope: &'w Scope<'a>,
        env: &'w Env<'a>,
    }
    impl<'ast> syn::visit::Visit<'ast> for OwnedWl519<'_, '_> {
        fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
            match stmt {
                syn::Stmt::Local(l) => {
                    if matches!(&l.pat, syn::Pat::Wild(_))
                        && let Some(init) = &l.init
                    {
                        check_discarded_let(self.walker, &init.expr, self.scope);
                    }
                }
                syn::Stmt::Expr(e, Some(_)) => {
                    check_discarded_ok_stmt(self.walker, e, self.scope);
                }
                _ => {}
            }
            syn::visit::visit_stmt(self, stmt);
        }
        fn visit_expr_if(&mut self, e: &'ast syn::ExprIf) {
            check_if_ok_chain(self.walker, e, self.env, self.scope);
            syn::visit::visit_expr_if(self, e);
        }
        fn visit_expr_match(&mut self, m: &'ast syn::ExprMatch) {
            check_match_empty_err_arm(self.walker, m, self.scope);
            syn::visit::visit_expr_match(self, m);
        }
        fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
            check_unwrap_or_default(self.walker, m, self.scope);
            syn::visit::visit_expr_method_call(self, m);
        }
    }
    let mut visitor = OwnedWl519 { walker, scope, env: &empty_env };
    syn::visit::visit_expr(&mut visitor, expr);
}
