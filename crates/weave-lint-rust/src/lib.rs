// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! # weave-lint-rust: tier 3 for Rust kernels
//!
//! Tier 1 checks a node's declaration and tier 2 runs its build; tier 3
//! reads its source. For a Rust kernel crate that is two things, both
//! written as the findings record the other tiers write (`rule`,
//! `severity`, `plugin`, `kind`, `location` as `file:line:col`, `message`,
//! `fix`):
//!
//! * **Weave's rules** ([`RULES`]), over each kernel's `compute` (an
//!   `impl Compute for T` or `impl Kernel for T`; the kind is `T`'s
//!   `#[node(kind = ...)]`, its `entry::<T>("Kind")` / `Entry::new("Kind", ...)`
//!   registration, or `T`'s name) and lifecycle hooks (`impl DynamicNode`,
//!   `impl Node`, `impl Hooks`), parsed with `syn`:
//!   * `WL509` (warning): the crate has no node impl, so nothing was checked;
//!   * `WL511` (error): `print!`/`println!` -- standard output is the
//!     child-process binding's protocol, so a process build breaks;
//!   * `WL512` (warning): a thread of its own (`std::thread::spawn`,
//!     `Builder`, `scope`) -- outside the thread budget;
//!   * `WL513` (warning): `unsafe` in compute;
//!   * `WL514` (warning): module-level state -- a `static mut`, or a
//!     `static` locked or written from compute -- that two nodes, two
//!     instances or a reload see differently;
//!   * `WL515` (warning): unseeded randomness or the wall clock
//!     (`rand::random`, `thread_rng`, `SystemTime::now`): two runs differ;
//!   * `WL516` (info): `unwrap`/`expect` -- a panic is caught at the
//!     boundary, but `?` gives the person a message;
//!   * `WL517` (warning, the lifecycle hooks only): a blocking wait
//!     (`thread::sleep`, `block_on`) -- the host calls a hook on its own
//!     thread and waits for it;
//!   * `WL518` (warning, compute only): an error text shown in a display
//!     followed by a normal return value instead of `Err(...)`.
//! * **Clippy's findings** ([`clippy`]), through `cargo clippy
//!   --message-format=json`: each `clippy::<lint>` (and rustc's own
//!   warnings) as `clippy:<lint>`, an error where Clippy says error.
//!
//! The custom dylint rules the manifest names would need a nightly
//! toolchain and its driver; these rules are the same checks as a plain
//! `syn` pass, so they run on stable and in CI without either.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value as J, json};
use syn::spanned::Spanned;
use syn::visit::Visit;

/// `(rule, severity, summary)`.
pub const RULES: &[(&str, &str, &str)] = &[
    ("WL509", "warning", "the crate has no node impl, so nothing was checked"),
    ("WL510", "error", "the file does not parse"),
    ("WL511", "error", "print!/println! in compute: standard output is the process protocol"),
    ("WL512", "warning", "a thread of its own in compute, outside the thread budget"),
    ("WL513", "warning", "unsafe in compute"),
    ("WL514", "warning", "compute reads or writes module-level mutable state"),
    ("WL515", "warning", "unseeded randomness or the wall clock in compute"),
    ("WL516", "info", "unwrap/expect in compute"),
    ("WL517", "warning", "a blocking wait in a lifecycle hook, which runs on the host's thread"),
    ("WL518", "warning", "compute shows an error in a display and still returns a normal value"),
];

/// Summary of checking a crate's source.
#[derive(Clone, Debug, PartialEq)]
pub struct CrateReport {
    /// Number of node types checked across the crate.
    pub nodes: usize,
    pub findings: Vec<Finding>,
}

/// One finding.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub rule: String,
    pub severity: String,
    pub plugin: String,
    pub kind: Option<String>,
    pub location: String,
    pub message: String,
    pub fix: Option<String>,
}

impl Finding {
    pub fn to_json(&self) -> J {
        json!({"rule": self.rule, "severity": self.severity, "plugin": self.plugin, "kind": self.kind,
               "location": self.location, "message": self.message, "fix": self.fix})
    }
}

fn path_text(p: &syn::Path) -> String {
    p.segments.iter().map(|s| s.ident.to_string()).collect::<Vec<_>>().join("::")
}

fn ends_with(text: &str, tail: &str) -> bool {
    text == tail || text.ends_with(&format!("::{tail}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TraitFlavor {
    /// SDK's `impl Compute` / `impl DynamicNode` / `impl Node`.
    Sdk,
    /// Core's `impl weave_core::node::Kernel` / `impl weave_core::node::Hooks`.
    Core,
}

fn is_cfg_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("cfg") {
            return false;
        }
        let Ok(meta) = attr.parse_args::<syn::Meta>() else {
            return false;
        };
        match meta {
            syn::Meta::Path(p) => p.is_ident("test"),
            syn::Meta::List(l) if l.path.is_ident("all") => {
                let mut found = false;
                let _ = l.parse_nested_meta(|m| {
                    if m.path.is_ident("test") {
                        found = true;
                    }
                    Ok(())
                });
                found
            }
            _ => false,
        }
    })
}

fn first_str_lit(expr: &syn::Expr) -> Option<String> {
    match expr {
        syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(s), .. }) => Some(s.value()),
        _ => None,
    }
}

fn type_ident_of_expr(expr: &syn::Expr) -> Option<String> {
    match expr {
        syn::Expr::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()),
        syn::Expr::Struct(s) => s.path.segments.last().map(|seg| seg.ident.to_string()),
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = &*c.func {
                let segs: Vec<_> = p.path.segments.iter().collect();
                if segs.len() >= 2 {
                    return Some(segs[segs.len() - 2].ident.to_string());
                }
                if let Some(s) = segs.last() {
                    return Some(s.ident.to_string());
                }
            }
            None
        }
        _ => None,
    }
}

fn boxed_type_in_closure(expr: &syn::Expr) -> Option<String> {
    struct BoxFinder(Option<String>);
    impl<'ast> Visit<'ast> for BoxFinder {
        fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
            if self.0.is_some() {
                return;
            }
            if let syn::Expr::Path(p) = &*c.func {
                let text = path_text(&p.path);
                if ends_with(&text, "Box::new")
                    && let Some(arg) = c.args.first()
                    && let Some(ty) = type_ident_of_expr(arg)
                {
                    self.0 = Some(ty);
                    return;
                }
            }
            syn::visit::visit_expr_call(self, c);
        }
    }
    let mut finder = BoxFinder(None);
    finder.visit_expr(expr);
    finder.0
}

fn first_turbofish_type_ident(seg: &syn::PathSegment) -> Option<String> {
    let syn::PathArguments::AngleBracketed(args) = &seg.arguments else {
        return None;
    };
    for arg in &args.args {
        if let syn::GenericArgument::Type(syn::Type::Path(tp)) = arg {
            return tp.path.segments.last().map(|s| s.ident.to_string());
        }
    }
    None
}

/// Collect kind names from `entry::<T>("Kind")`, `dynamic_entry::<T>("Kind", ...)`,
/// and `Entry::new("Kind", ..., || Box::new(T))` calls outside `#[cfg(test)]`.
struct KindCollector<'a> {
    kinds: &'a mut HashMap<String, String>,
}

impl<'ast> Visit<'ast> for KindCollector<'_> {
    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        if is_cfg_test(&m.attrs) {
            return;
        }
        syn::visit::visit_item_mod(self, m);
    }
    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        if is_cfg_test(&f.attrs) {
            return;
        }
        syn::visit::visit_item_fn(self, f);
    }
    fn visit_item_impl(&mut self, imp: &'ast syn::ItemImpl) {
        if is_cfg_test(&imp.attrs) {
            return;
        }
        syn::visit::visit_item_impl(self, imp);
    }
    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        if m.path.is_ident("vec") {
            let parser = syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
            if let Ok(exprs) = syn::parse::Parser::parse2(parser, m.tokens.clone()) {
                for expr in &exprs {
                    self.visit_expr(expr);
                }
            }
        }
        syn::visit::visit_macro(self, m);
    }
    fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
        if let syn::Expr::Path(p) = &*c.func {
            let text = path_text(&p.path);
            if let Some(last) = p.path.segments.last()
                && (last.ident == "entry" || last.ident == "dynamic_entry")
                && let Some(ty) = first_turbofish_type_ident(last)
                && let Some(kind) = c.args.first().and_then(first_str_lit)
            {
                self.kinds.entry(ty).or_insert(kind);
            } else if ends_with(&text, "Entry::new") && c.args.len() >= 3 {
                let kind = match &c.args[1] {
                    syn::Expr::Call(decl_call) => match &*decl_call.func {
                        syn::Expr::Path(dp) if ends_with(&path_text(&dp.path), "native_decl") => {
                            decl_call.args.first().and_then(first_str_lit)
                        }
                        _ => None,
                    },
                    _ => None,
                }
                .or_else(|| first_str_lit(&c.args[0]));
                if let Some(kind) = kind
                    && let Some(ty) = boxed_type_in_closure(&c.args[2])
                {
                    self.kinds.entry(ty).or_insert(kind);
                }
            }
        }
        syn::visit::visit_expr_call(self, c);
    }
}

struct Statics {
    mutable: Vec<String>,
    all: Vec<String>,
}

fn statics(file: &syn::File) -> Statics {
    let mut s = Statics { mutable: Vec::new(), all: Vec::new() };
    fn walk(items: &[syn::Item], s: &mut Statics) {
        for item in items {
            match item {
                syn::Item::Static(st) if !is_cfg_test(&st.attrs) => {
                    s.all.push(st.ident.to_string());
                    if matches!(st.mutability, syn::StaticMutability::Mut(_)) {
                        s.mutable.push(st.ident.to_string());
                    }
                }
                syn::Item::Mod(m) if !is_cfg_test(&m.attrs) => {
                    if let Some((_, inner)) = &m.content {
                        walk(inner, s);
                    }
                }
                _ => {}
            }
        }
    }
    walk(&file.items, &mut s);
    s
}

fn collect_struct_kinds(items: &[syn::Item], kinds: &mut HashMap<String, String>) {
    for item in items {
        match item {
            syn::Item::Struct(s) if !is_cfg_test(&s.attrs) => {
                if let Some(k) = explicit_kind_of(s) {
                    kinds.insert(s.ident.to_string(), k);
                }
            }
            syn::Item::Mod(m) if !is_cfg_test(&m.attrs) => {
                if let Some((_, inner)) = &m.content {
                    collect_struct_kinds(inner, kinds);
                }
            }
            _ => {}
        }
    }
}

/// `#[node(kind = "...")]` of a struct, if present.
fn explicit_kind_of(item: &syn::ItemStruct) -> Option<String> {
    for attr in &item.attrs {
        if !attr.path().is_ident("node") {
            continue;
        }
        let mut kind = None;
        let _ = attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("kind") {
                let lit: syn::LitStr = meta.value()?.parse()?;
                kind = Some(lit.value());
            } else if meta.input.peek(syn::Token![=]) {
                let _: syn::Expr = meta.value()?.parse()?;
            }
            Ok(())
        });
        if kind.is_some() {
            return kind;
        }
    }
    None
}

fn is_error_display_text(text: &str) -> bool {
    let lower = text.trim_start().to_ascii_lowercase();
    lower.starts_with("error:")
        || lower.starts_with("failed:")
        || lower.contains(" error:")
        || lower.contains(" failed:")
}

fn is_fallback_error_text(text: &str) -> bool {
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
            return Some(format!("{cand}:"));
        }
    }
    None
}

fn extract_text_matching(expr: &syn::Expr, pred: fn(&str) -> bool) -> Option<String> {
    match expr {
        syn::Expr::Reference(r) => extract_text_matching(&r.expr, pred),
        syn::Expr::Paren(p) => extract_text_matching(&p.expr, pred),
        syn::Expr::Group(g) => extract_text_matching(&g.expr, pred),
        syn::Expr::MethodCall(m)
            if matches!(m.method.to_string().as_str(), "into" | "to_string" | "to_owned")
                && m.args.is_empty() =>
        {
            extract_text_matching(&m.receiver, pred)
        }
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = &*c.func {
                let text = path_text(&p.path);
                if (ends_with(&text, "Value::str") || ends_with(&text, "String::from"))
                    && let Some(arg) = c.args.first()
                {
                    return extract_text_matching(arg, pred);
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
                        return Some(parsed.fmt);
                    }
                    if parsed.fmt.trim_start().starts_with("{}:")
                        && let Some(first_arg) = parsed.args.first()
                        && let Some(prefix) = first_str_in_if(first_arg)
                        && pred(&prefix)
                    {
                        return Some(parsed.fmt);
                    }
                }
            }
            None
        }
        _ => None,
    }
}

fn extract_display_error_text(expr: &syn::Expr) -> Option<String> {
    extract_text_matching(expr, is_error_display_text)
}

fn extract_fallback_error_text(expr: &syn::Expr) -> Option<String> {
    extract_text_matching(expr, is_fallback_error_text)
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

fn is_err_expr(expr: &syn::Expr) -> bool {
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

fn display_error_arg(expr: &syn::Expr, flavor: TraitFlavor) -> Option<(proc_macro2::Span, String)> {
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
    let text = extract_display_error_text(msg_expr)?;
    Some((m.method.span(), text))
}

struct ComputeVisitor<'a> {
    path: &'a str,
    plugin: &'a str,
    kind: String,
    statics: &'a Statics,
    flavor: TraitFlavor,
    /// Checking a lifecycle hook (not compute): the host waits on it.
    hook: bool,
    /// Inside the closure passed to `.map_err(...)`: its return value is the error.
    in_err_closure: bool,
    /// Helper function calls seen inside `compute`.
    calls: Vec<String>,
    out: Vec<Finding>,
}

impl ComputeVisitor<'_> {
    fn push(&mut self, rule: &str, severity: &str, span: proc_macro2::Span, message: String, fix: &str) {
        let at = span.start();
        self.out.push(Finding {
            rule: rule.into(),
            severity: severity.into(),
            plugin: self.plugin.into(),
            kind: Some(self.kind.clone()),
            location: format!("{}:{}:{}", self.path, at.line, at.column + 1),
            message,
            fix: (!fix.is_empty()).then(|| fix.to_string()),
        });
    }

    fn print_fix(&self) -> &'static str {
        match (self.flavor, self.hook) {
            (TraitFlavor::Sdk, _) => "eprintln! goes to the log; ctx.status shows it on the node",
            (TraitFlavor::Core, true) => "eprintln! goes to the log; ui.display shows it on the node",
            (TraitFlavor::Core, false) => "eprintln! goes to the log; ctx.display shows it on the node",
        }
    }

    fn thread_fix(&self) -> &'static str {
        match (self.flavor, self.hook) {
            (TraitFlavor::Sdk, _) => "use the thread allowance: ctx.threads() and the SDK's pool",
            (TraitFlavor::Core, true) => "do long work in compute instead of starting a thread in a hook",
            (TraitFlavor::Core, false) => {
                "avoid spawning unmanaged threads; keep work bounded and honour ctx.is_cancelled()"
            }
        }
    }

    fn static_fix(&self) -> &'static str {
        match self.flavor {
            TraitFlavor::Sdk => "keep state in the node's saved state (ctx.set_state)",
            TraitFlavor::Core => {
                "keep state on the kernel struct and persist it with Kernel::get_state / Kernel::set_state"
            }
        }
    }

    fn error_return_fix(&self) -> &'static str {
        match self.flavor {
            TraitFlavor::Sdk => "return Err(...) instead of showing an error text and returning a value",
            TraitFlavor::Core => {
                "return Err(KernelError::new(...)) instead of showing an error text and returning a value"
            }
        }
    }

    fn check_path(&mut self, p: &syn::Path, span: proc_macro2::Span, called: bool) {
        let text = path_text(p);
        if called {
            if self.hook && ["thread::sleep", "time::sleep", "block_on"].iter().any(|t| ends_with(&text, t)) {
                self.push(
                    "WL517",
                    "warning",
                    span,
                    format!("compute blocks in {text}(): the host waits on it"),
                    "do the waiting in compute, or answer at once and let the next run pick it up",
                );
            }
            if ["thread::spawn", "thread::scope"].iter().any(|t| ends_with(&text, t))
                || ends_with(&text, "Builder::new") && text.contains("thread")
            {
                self.push(
                    "WL512",
                    "warning",
                    span,
                    format!("compute starts a thread ({text})"),
                    self.thread_fix(),
                );
            }
            if ["rand::random", "rand::thread_rng", "rand::rng", "SystemTime::now", "OsRng"]
                .iter()
                .any(|t| ends_with(&text, t))
            {
                self.push(
                    "WL515",
                    "warning",
                    span,
                    format!("compute calls {text}(): two runs give different outputs"),
                    "take a seed as a parameter (rand's StdRng::seed_from_u64)",
                );
            }
        }
        if p.segments.len() == 1 {
            let name = p.segments[0].ident.to_string();
            if self.statics.mutable.contains(&name) {
                self.push(
                    "WL514",
                    "warning",
                    span,
                    format!("compute uses static mut {name}"),
                    self.static_fix(),
                );
            }
        }
    }
}

impl<'ast> Visit<'ast> for ComputeVisitor<'_> {
    fn visit_block(&mut self, block: &'ast syn::Block) {
        if !self.hook && !self.in_err_closure {
            for (i, stmt) in block.stmts.iter().enumerate() {
                let syn::Stmt::Expr(expr, _) = stmt else { continue };
                let Some((span, text)) = display_error_arg(expr, self.flavor) else { continue };
                let rest = &block.stmts[i + 1..];
                let returned_normal = if let Some(ret_stmt) = rest.iter().find_map(|s| match s {
                    syn::Stmt::Expr(syn::Expr::Return(r), _) => Some(r),
                    _ => None,
                }) {
                    ret_stmt.expr.as_deref().is_some_and(|e| !is_err_expr(e))
                } else if let Some(syn::Stmt::Expr(tail, None)) = rest.last() {
                    is_normal_return_expr(tail)
                } else {
                    false
                };
                if returned_normal {
                    self.push(
                        "WL518",
                        "warning",
                        span,
                        format!("compute displays error text {text:?} and returns a normal value"),
                        self.error_return_fix(),
                    );
                }
            }
        }
        syn::visit::visit_block(self, block);
    }

    fn visit_expr_closure(&mut self, c: &'ast syn::ExprClosure) {
        let prev = self.in_err_closure;
        self.in_err_closure = false;
        syn::visit::visit_expr_closure(self, c);
        self.in_err_closure = prev;
    }

    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        let name = path_text(&m.path);
        if ends_with(&name, "print") || ends_with(&name, "println") {
            self.push(
                "WL511",
                "error",
                m.path.span(),
                format!("{name}! in compute writes to standard output"),
                self.print_fix(),
            );
        }
        syn::visit::visit_macro(self, m);
    }

    fn visit_expr_unsafe(&mut self, e: &'ast syn::ExprUnsafe) {
        self.push(
            "WL513",
            "warning",
            e.unsafe_token.span,
            "unsafe in compute".into(),
            "move it into a reviewed helper crate, or do without",
        );
        syn::visit::visit_expr_unsafe(self, e);
    }

    fn visit_expr_call(&mut self, e: &'ast syn::ExprCall) {
        if let syn::Expr::Path(p) = &*e.func {
            self.check_path(&p.path, p.span(), true);
            if !self.hook {
                self.calls.push(path_text(&p.path));
            }
        }
        syn::visit::visit_expr_call(self, e);
    }

    fn visit_expr_path(&mut self, e: &'ast syn::ExprPath) {
        self.check_path(&e.path, e.span(), false);
        syn::visit::visit_expr_path(self, e);
    }

    fn visit_expr_method_call(&mut self, e: &'ast syn::ExprMethodCall) {
        let method = e.method.to_string();
        if method == "unwrap" || method == "expect" {
            self.push(
                "WL516",
                "info",
                e.method.span(),
                format!(".{method}() in compute panics on failure"),
                "return Err(...) with `?` so the node says why",
            );
        }
        if !self.hook && !self.in_err_closure {
            let fallback = if method == "unwrap_or" {
                e.args.first().and_then(extract_fallback_error_text)
            } else if method == "unwrap_or_else" {
                e.args.first().and_then(|arg| match arg {
                    syn::Expr::Closure(c) => extract_fallback_error_text(&c.body),
                    _ => None,
                })
            } else {
                None
            };
            if let Some(text) = fallback {
                self.push(
                    "WL518",
                    "warning",
                    e.method.span(),
                    format!("compute returns error text {text:?} as a normal output fallback"),
                    self.error_return_fix(),
                );
            }
        }
        if matches!(method.as_str(), "lock" | "write" | "borrow_mut" | "set" | "get_or_init")
            && let syn::Expr::Path(p) = &*e.receiver
            && p.path.segments.len() == 1
        {
            let name = p.path.segments[0].ident.to_string();
            if self.statics.all.contains(&name) && !self.statics.mutable.contains(&name) {
                self.push(
                    "WL514",
                    "warning",
                    e.method.span(),
                    format!("compute uses static {name} ({method})"),
                    self.static_fix(),
                );
            }
        }
        if method == "map_err" {
            self.visit_expr(&e.receiver);
            for arg in &e.args {
                if let syn::Expr::Closure(c) = arg {
                    let prev = self.in_err_closure;
                    self.in_err_closure = true;
                    syn::visit::visit_expr_closure(self, c);
                    self.in_err_closure = prev;
                } else {
                    self.visit_expr(arg);
                }
            }
            return;
        }
        syn::visit::visit_expr_method_call(self, e);
    }
}

struct SourceScan<'a> {
    path: &'a str,
    plugin: &'a str,
    kinds: &'a HashMap<String, String>,
    statics: &'a Statics,
    nodes_seen: HashSet<String>,
    hooks_seen: HashSet<String>,
    calls_by_kind: Vec<(String, Vec<String>)>,
    out: Vec<Finding>,
}

impl SourceScan<'_> {
    fn walk_items(&mut self, items: &[syn::Item]) {
        for item in items {
            match item {
                syn::Item::Mod(m) if !is_cfg_test(&m.attrs) => {
                    if let Some((_, inner)) = &m.content {
                        self.walk_items(inner);
                    }
                }
                syn::Item::Impl(imp) if !is_cfg_test(&imp.attrs) => self.check_impl(imp),
                _ => {}
            }
        }
    }

    fn check_impl(&mut self, imp: &syn::ItemImpl) {
        let Some((_, trait_path, _)) = &imp.trait_ else { return };
        let trait_name = path_text(trait_path);
        // `compute` of `impl Compute` / `impl Kernel`, and the lifecycle hooks
        // of `impl DynamicNode` / `impl Node` / `impl Hooks`: the host calls
        // the hooks on its own thread, so they keep compute's rules.
        let (checked, flavor, is_node): (&[&str], TraitFlavor, bool) = if ends_with(&trait_name, "Compute") {
            (&["compute"], TraitFlavor::Sdk, true)
        } else if ends_with(&trait_name, "DynamicNode") || ends_with(&trait_name, "Node") {
            (SDK_HOOKS, TraitFlavor::Sdk, false)
        } else if ends_with(&trait_name, "Kernel") {
            (&["compute"], TraitFlavor::Core, true)
        } else if ends_with(&trait_name, "Hooks") {
            (KERNEL_HOOKS, TraitFlavor::Core, false)
        } else {
            return;
        };
        let ty = match &*imp.self_ty {
            syn::Type::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()).unwrap_or_default(),
            _ => String::new(),
        };
        if is_node {
            self.nodes_seen.insert(ty.clone());
        } else {
            self.hooks_seen.insert(ty.clone());
        }
        let kind = self.kinds.get(&ty).cloned().unwrap_or(ty);
        for it in &imp.items {
            if let syn::ImplItem::Fn(f) = it {
                if is_cfg_test(&f.attrs) {
                    continue;
                }
                let name = f.sig.ident.to_string();
                if !checked.contains(&name.as_str()) {
                    continue;
                }
                let mut v = ComputeVisitor {
                    path: self.path,
                    plugin: self.plugin,
                    kind: kind.clone(),
                    statics: self.statics,
                    flavor,
                    hook: name != "compute",
                    in_err_closure: false,
                    calls: Vec::new(),
                    out: Vec::new(),
                };
                v.visit_block(&f.block);
                if name == "compute" && !v.calls.is_empty() {
                    self.calls_by_kind.push((kind.clone(), v.calls));
                }
                if name != "compute" {
                    let place = format!("the {name} hook");
                    for finding in &mut v.out {
                        finding.message = finding.message.replace("in compute", &format!("in {place}"));
                        if let Some(rest) = finding.message.strip_prefix("compute ") {
                            finding.message = format!("{place} {rest}");
                        }
                    }
                }
                self.out.extend(v.out);
            }
        }
    }
}

/// A free function in a file that takes a `Context` parameter and returns a
/// normal output (not `KernelError`) after displaying an error text.
#[derive(Clone, Debug)]
struct HelperErrorDisplay {
    name: String,
    file: String,
    location: String,
    text: String,
    fix: String,
}

fn returns_output_not_error(sig: &syn::Signature) -> bool {
    let syn::ReturnType::Type(_, ty) = &sig.output else { return false };
    let syn::Type::Path(p) = &**ty else { return false };
    let Some(last) = p.path.segments.last() else { return false };
    if last.ident == "KernelOutput" {
        return true;
    }
    if last.ident == "Result"
        && let syn::PathArguments::AngleBracketed(args) = &last.arguments
        && let Some(syn::GenericArgument::Type(syn::Type::Path(ok_ty))) = args.args.first()
        && let Some(ok_last) = ok_ty.path.segments.last()
    {
        return ok_last.ident == "KernelOutput";
    }
    false
}

fn has_context_param(sig: &syn::Signature) -> bool {
    sig.inputs.iter().any(|arg| {
        let syn::FnArg::Typed(pt) = arg else { return false };
        let syn::Type::Reference(r) = &*pt.ty else { return false };
        let syn::Type::Path(tp) = &*r.elem else { return false };
        tp.path.segments.last().is_some_and(|s| s.ident == "Context" || s.ident == "Ctx")
    })
}

fn collect_helper_wl518(file: &syn::File, path: &str, statics: &Statics) -> Vec<HelperErrorDisplay> {
    let mut found = Vec::new();
    fn walk(items: &[syn::Item], path: &str, statics: &Statics, out: &mut Vec<HelperErrorDisplay>) {
        for item in items {
            match item {
                syn::Item::Mod(m) if !is_cfg_test(&m.attrs) => {
                    if let Some((_, inner)) = &m.content {
                        walk(inner, path, statics, out);
                    }
                }
                syn::Item::Fn(f)
                    if !is_cfg_test(&f.attrs)
                        && has_context_param(&f.sig)
                        && returns_output_not_error(&f.sig) =>
                {
                    let mut v = ComputeVisitor {
                        path,
                        plugin: "",
                        kind: f.sig.ident.to_string(),
                        statics,
                        flavor: TraitFlavor::Core,
                        hook: false,
                        in_err_closure: false,
                        calls: Vec::new(),
                        out: Vec::new(),
                    };
                    v.visit_block(&f.block);
                    for finding in v.out {
                        if finding.rule == "WL518" {
                            out.push(HelperErrorDisplay {
                                name: f.sig.ident.to_string(),
                                file: path.to_string(),
                                location: finding.location,
                                text: finding.message,
                                fix: finding.fix.unwrap_or_default(),
                            });
                        }
                    }
                }
                _ => {}
            }
        }
    }
    walk(&file.items, path, statics, &mut found);
    found
}

struct FileScan {
    report: CrateReport,
    calls_by_kind: Vec<(String, Vec<String>)>,
    helpers: Vec<HelperErrorDisplay>,
}

fn scan_file(source: &str, path: &str, plugin: &str) -> FileScan {
    let file = match syn::parse_file(source) {
        Ok(f) => f,
        Err(e) => {
            let at = e.span().start();
            return FileScan {
                report: CrateReport {
                    nodes: 0,
                    findings: vec![Finding {
                        rule: "WL510".into(),
                        severity: "error".into(),
                        plugin: plugin.into(),
                        kind: None,
                        location: format!("{path}:{}:{}", at.line, at.column + 1),
                        message: format!("does not parse: {e}"),
                        fix: None,
                    }],
                },
                calls_by_kind: Vec::new(),
                helpers: Vec::new(),
            };
        }
    };
    let mut kinds = HashMap::new();
    collect_struct_kinds(&file.items, &mut kinds);
    KindCollector { kinds: &mut kinds }.visit_file(&file);
    let st = statics(&file);
    let mut scan = SourceScan {
        path,
        plugin,
        kinds: &kinds,
        statics: &st,
        nodes_seen: HashSet::new(),
        hooks_seen: HashSet::new(),
        calls_by_kind: Vec::new(),
        out: Vec::new(),
    };
    scan.walk_items(&file.items);
    let helpers = collect_helper_wl518(&file, path, &st);
    let nodes = if !scan.nodes_seen.is_empty() { scan.nodes_seen.len() } else { scan.hooks_seen.len() };
    FileScan { report: CrateReport { nodes, findings: scan.out }, calls_by_kind: scan.calls_by_kind, helpers }
}

/// Tier-3 findings and node count for the Rust *source* of one file.
pub fn lint_source_report(source: &str, path: &str, plugin: &str) -> CrateReport {
    let mut scan = scan_file(source, path, plugin);
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for (kind, calls) in &scan.calls_by_kind {
        for helper in &scan.helpers {
            let called = calls.iter().any(|c| c == &helper.name || ends_with(c, &helper.name));
            if called && seen.insert((kind.clone(), helper.location.clone())) {
                scan.report.findings.push(Finding {
                    rule: "WL518".into(),
                    severity: "warning".into(),
                    plugin: plugin.into(),
                    kind: Some(kind.clone()),
                    location: helper.location.clone(),
                    message: format!("helper `{}` called by compute: {}", helper.name, helper.text),
                    fix: (!helper.fix.is_empty()).then(|| helper.fix.clone()),
                });
            }
        }
    }
    scan.report
}

/// Tier-3 findings for the Rust *source* of one file of a kernel crate.
pub fn lint_source(source: &str, path: &str, plugin: &str) -> Vec<Finding> {
    lint_source_report(source, path, plugin).findings
}

/// The lifecycle hooks a plugin SDK node may implement besides `compute`.
const SDK_HOOKS: &[&str] = &["facts", "structure", "on_action", "on_finished"];

/// All methods of `weave_core::node::Hooks`.
const KERNEL_HOOKS: &[&str] = &[
    "on_action",
    "on_finished",
    "wants_finished",
    "wants_pulse",
    "on_pulse",
    "wants_stream",
    "on_stream",
    "facts",
    "shape",
];

/// Every `.rs` file under *dir* (its `src`, when it has one).
pub fn sources(dir: &Path) -> Vec<PathBuf> {
    let root = if dir.join("src").is_dir() { dir.join("src") } else { dir.to_path_buf() };
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// Weave's rules over every file of the crate at *dir*, returning both the
/// node count and the findings (including `WL509` when no node was found).
pub fn lint_crate_report(dir: &Path, plugin: &str) -> CrateReport {
    let mut nodes = 0usize;
    let mut out = Vec::new();
    let mut all_calls: Vec<(String, String, Vec<String>)> = Vec::new();
    let mut all_helpers: Vec<HelperErrorDisplay> = Vec::new();
    for f in sources(dir) {
        if let Ok(text) = std::fs::read_to_string(&f) {
            let path = f.display().to_string();
            let scan = scan_file(&text, &path, plugin);
            nodes += scan.report.nodes;
            out.extend(scan.report.findings);
            for (kind, calls) in scan.calls_by_kind {
                all_calls.push((path.clone(), kind, calls));
            }
            all_helpers.extend(scan.helpers);
        }
    }
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for (caller_file, kind, calls) in &all_calls {
        for helper in &all_helpers {
            let helper_stem = Path::new(&helper.file).file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let qualified = format!("{helper_stem}::{}", helper.name);
            let same_file = caller_file == &helper.file;
            let called =
                calls.iter().any(|c| if same_file { c == &helper.name } else { ends_with(c, &qualified) });
            if called && seen.insert((kind.clone(), helper.location.clone())) {
                out.push(Finding {
                    rule: "WL518".into(),
                    severity: "warning".into(),
                    plugin: plugin.into(),
                    kind: Some(kind.clone()),
                    location: helper.location.clone(),
                    message: format!("helper `{}` called by compute: {}", helper.name, helper.text),
                    fix: (!helper.fix.is_empty()).then(|| helper.fix.clone()),
                });
            }
        }
    }
    if nodes == 0 {
        let loc = dir.display().to_string();
        out.push(Finding {
            rule: "WL509".into(),
            severity: "warning".into(),
            plugin: plugin.into(),
            kind: None,
            location: if loc.is_empty() { ".".into() } else { loc },
            message:
                "no node implementation found in crate (checked Compute, Kernel, Hooks, DynamicNode, Node)"
                    .into(),
            fix: Some(
                "implement weave_core::node::Kernel or weave_node::Compute, or check the crate path".into(),
            ),
        });
    }
    CrateReport { nodes, findings: out }
}

/// Weave's rules over every file of the crate at *dir*.
pub fn lint_crate(dir: &Path, plugin: &str) -> Vec<Finding> {
    lint_crate_report(dir, plugin).findings
}

/// Clippy's findings for the crate whose manifest is *manifest*, or `None`
/// when `cargo clippy` is not installed. *target_dir* keeps its build apart.
pub fn clippy(manifest: &Path, target_dir: Option<&Path>, plugin: &str) -> Option<Vec<Finding>> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut cmd = Command::new(cargo);
    cmd.args(["clippy", "--quiet", "--message-format=json", "--all-targets", "--manifest-path"])
        .arg(manifest);
    if let Some(t) = target_dir {
        cmd.env("CARGO_TARGET_DIR", t);
    }
    let out = cmd.output().ok()?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    if stderr.contains("no such command") || stderr.contains("is not installed") {
        return None;
    }
    let mut found = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Ok(msg) = serde_json::from_str::<J>(line) else { continue };
        if msg["reason"] != "compiler-message" {
            continue;
        }
        let m = &msg["message"];
        let level = m["level"].as_str().unwrap_or("warning");
        if !matches!(level, "warning" | "error") {
            continue;
        }
        let code = m["code"]["code"].as_str().unwrap_or("");
        if code.is_empty() && level == "warning" && m["spans"].as_array().is_none_or(|s| s.is_empty()) {
            continue; // "N warnings emitted"
        }
        let span =
            m["spans"].as_array().and_then(|s| s.iter().find(|x| x["is_primary"] == true).or(s.first()));
        let location = span
            .map(|s| {
                format!(
                    "{}:{}:{}",
                    s["file_name"].as_str().unwrap_or("?"),
                    s["line_start"],
                    s["column_start"]
                )
            })
            .unwrap_or_default();
        let lint = code.trim_start_matches("clippy::");
        let rule = if code.is_empty() { "clippy:rustc".to_string() } else { format!("clippy:{lint}") };
        found.push(Finding {
            rule,
            severity: level.into(),
            plugin: plugin.into(),
            kind: None,
            location,
            message: m["message"].as_str().unwrap_or("").to_string(),
            fix: m["children"]
                .as_array()
                .and_then(|c| c.iter().find(|c| c["level"] == "help"))
                .and_then(|c| c["message"].as_str())
                .map(str::to_string),
        });
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BAD: &str = r#"
use weave_node::prelude::*;
static mut COUNT: u64 = 0;
static SEEN: std::sync::Mutex<Vec<f64>> = std::sync::Mutex::new(Vec::new());

#[derive(Default, Node)]
#[node(kind = "Leaky", class = "Test")]
pub struct Leaky { #[input] x: f64, #[output] y: f64 }

impl Compute for Leaky {
    fn compute(&mut self, _ctx: &mut Ctx) -> Result<(), String> {
        println!("x = {}", self.x);
        unsafe { COUNT += 1; }
        SEEN.lock().unwrap().push(self.x);
        let h = std::thread::spawn(|| 1);
        let _ = h.join();
        let t = std::time::SystemTime::now();
        let _ = t;
        self.y = self.x + rand::random::<f64>();
        Ok(())
    }
}

pub fn helper() { println!("not compute: fine"); }
"#;

    #[test]
    fn each_rule_is_found_in_compute_and_only_there() {
        let found = lint_source(BAD, "bad.rs", "p");
        let mut rules: Vec<&str> = found.iter().map(|f| f.rule.as_str()).collect();
        rules.sort();
        rules.dedup();
        assert_eq!(rules, ["WL511", "WL512", "WL513", "WL514", "WL515", "WL516"], "{found:#?}");
        assert!(found.iter().all(|f| f.kind.as_deref() == Some("Leaky")));
        assert_eq!(
            found.iter().filter(|f| f.rule == "WL511").count(),
            1,
            "the helper's println is not compute"
        );
        assert_eq!(found.iter().filter(|f| f.rule == "WL514").count(), 2, "static mut and a locked static");
        let p = found.iter().find(|f| f.rule == "WL511").unwrap();
        assert_eq!(p.location, "bad.rs:12:9");
    }

    #[test]
    fn the_lifecycle_hooks_keep_computes_rules() {
        let src = r#"
#[derive(Default, Node)]
#[node(kind = "Hooked")]
pub struct Hooked { #[input] x: f64 }
impl DynamicNode for Hooked {
    fn structure(&self, _facts: &Json) -> Result<Structure, String> {
        println!("to stdout");
        Ok(Structure::default())
    }
}
impl Node for Hooked {
    fn on_action(&mut self, _a: &str, _ui: &mut NodeUi) -> Result<(), String> {
        std::thread::spawn(|| {});
        Ok(())
    }
    fn not_a_hook(&self) { println!("fine"); }
}"#;
        let found = lint_source(src, "hooks.rs", "");
        let rules: Vec<&str> = found.iter().map(|f| f.rule.as_str()).collect();
        assert_eq!(rules, ["WL511", "WL512"], "{found:#?}");
        assert_eq!(found[0].message, "println! in the structure hook writes to standard output");
        assert_eq!(found[1].message, "the on_action hook starts a thread (std::thread::spawn)");
        assert!(found.iter().all(|f| f.kind.as_deref() == Some("Hooked")));
    }

    #[test]
    fn a_sleep_is_wl517_in_a_hook_and_fine_in_compute() {
        let src = r#"
struct Waits;
impl DynamicNode for Waits {
    fn on_finished(&mut self) { std::thread::sleep(std::time::Duration::from_secs(1)); }
}
impl Compute for Waits {
    fn compute(&mut self, ctx: &mut Ctx) -> Result<(), String> { std::thread::sleep(D); Ok(()) }
}"#;
        let found = lint_source(src, "waits.rs", "");
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].rule, "WL517");
        assert_eq!(
            found[0].message,
            "the on_finished hook blocks in std::thread::sleep(): the host waits on it"
        );
    }

    #[test]
    fn a_clean_kernel_is_clean_and_a_broken_file_is_wl510() {
        let ok = r#"
#[derive(Default, Node)]
#[node(kind = "Gain")]
pub struct Gain { #[input] x: f64, #[param(default = 2.0)] k: f64, #[output] y: f64 }
impl Compute for Gain {
    fn compute(&mut self, ctx: &mut Ctx) -> Result<(), String> {
        eprintln!("log only");
        ctx.status("ok");
        self.y = self.x * self.k;
        Ok(())
    }
}"#;
        assert_eq!(lint_source(ok, "ok.rs", ""), vec![]);
        assert_eq!(lint_source("fn (", "broken.rs", "")[0].rule, "WL510");
        assert!(RULES.iter().any(|r| r.0 == "WL516"));
    }

    #[test]
    fn builtin_kernel_and_hooks_are_checked_with_core_hints_and_kinds() {
        let src = r#"
static COUNTER: std::sync::Mutex<u64> = std::sync::Mutex::new(0);
pub struct Adder;
impl weave_core::node::Kernel for Adder {
    fn compute(&mut self, _inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        println!("hi");
        let _ = std::thread::spawn(|| {});
        let _ = COUNTER.lock();
        Ok(KernelOutput::Nothing)
    }
}
pub struct AdderHooks;
impl weave_core::node::Hooks for AdderHooks {
    fn on_action(&self, _name: &str, _ui: &mut Ui) -> Result<(), KernelError> { Ok(()) }
    fn facts(&self, _values: &ValueMap) -> Result<Value, KernelError> {
        std::thread::sleep(std::time::Duration::from_millis(1));
        Ok(Value::None)
    }
    fn shape(&self, _facts: &Value) -> Result<Shape, KernelError> {
        println!("shape");
        Ok(Shape::default())
    }
}
fn entries() -> Vec<Entry> {
    vec![entry::<Adder>("AddNumbers")]
}
"#;
        let report = lint_source_report(src, "adder.rs", "weave");
        assert_eq!(report.nodes, 1, "only Kernel counts as a node when present");
        let f = &report.findings;
        let p = f.iter().find(|x| x.rule == "WL511" && x.kind.as_deref() == Some("AddNumbers")).unwrap();
        assert!(p.fix.as_deref().unwrap().contains("ctx.display"), "{p:?}");
        let t = f.iter().find(|x| x.rule == "WL512").unwrap();
        assert!(!t.fix.as_deref().unwrap().contains("ctx.threads()"), "{t:?}");
        let s = f.iter().find(|x| x.rule == "WL514").unwrap();
        assert!(s.fix.as_deref().unwrap().contains("Kernel::get_state"), "{s:?}");
        assert!(!s.fix.as_deref().unwrap().contains("ctx.set_state"), "{s:?}");
        let sleep = f.iter().find(|x| x.rule == "WL517").unwrap();
        assert!(sleep.message.contains("the facts hook"), "{sleep:?}");
        let shape = f.iter().find(|x| x.rule == "WL511" && x.message.contains("shape hook")).unwrap();
        assert!(shape.fix.as_deref().unwrap().contains("ui.display"), "{shape:?}");
        assert_eq!(shape.kind.as_deref(), Some("AdderHooks"));
    }

    #[test]
    fn entry_new_registration_and_modules_are_resolved_and_cfg_test_is_skipped() {
        let src = r#"
mod inner {
    pub struct Arith;
    impl Kernel for Arith {
        fn compute(&mut self, _i: &ValueMap, _c: &mut Context) -> Result<KernelOutput, KernelError> {
            println!("in mod");
            Ok(KernelOutput::Nothing)
        }
    }
    pub fn entries() -> Vec<Entry> {
        vec![Entry::new("weave.math.arith", native_decl("ArithKind", "weave.math.arith"), || Box::new(Arith))]
    }
}
pub struct Simple;
impl Kernel for Simple {
    fn compute(&mut self, _i: &ValueMap, _c: &mut Context) -> Result<KernelOutput, KernelError> {
        println!("simple");
        Ok(KernelOutput::Nothing)
    }
}
fn reg() -> Entry {
    Entry::new("SimpleKind", decl(), || Box::new(Simple))
}
#[cfg(test)]
mod tests {
    pub struct Fake;
    impl Kernel for Fake {
        fn compute(&mut self, _i: &ValueMap, _c: &mut Context) -> Result<KernelOutput, KernelError> {
            println!("ignored in tests");
            Ok(KernelOutput::Nothing)
        }
    }
}
"#;
        let report = lint_source_report(src, "mod.rs", "");
        assert_eq!(report.nodes, 2, "inner Arith + Simple; cfg(test) Fake skipped");
        let kinds: Vec<_> = report.findings.iter().filter_map(|f| f.kind.as_deref()).collect();
        assert_eq!(kinds, ["ArithKind", "SimpleKind"], "{:#?}", report.findings);
    }

    #[test]
    fn wl509_warns_once_per_crate_with_no_nodes() {
        let dir = std::env::temp_dir().join(format!("weave-lint-rust-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(dir.join("src/b.rs"), "pub fn b() {}\n").unwrap();
        let report = lint_crate_report(&dir, "empty");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(report.nodes, 0);
        assert_eq!(report.findings.len(), 1, "{report:#?}");
        assert_eq!(report.findings[0].rule, "WL509");
        assert_eq!(report.findings[0].severity, "warning");
    }

    #[test]
    fn wl518_flags_error_display_with_normal_return_only() {
        let bad = r#"
pub struct ScalarMath;
impl Kernel for ScalarMath {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let message = "division by zero";
        match Err::<f64, _>(message) {
            Ok(v) => {
                ctx.display("status", format!("Result: {v}"));
                done(Value::Float(v))
            }
            Err(message) => {
                ctx.display("status", format!("Error: {message}"));
                done(Value::Float(0.0))
            }
        }
    }
}
pub struct TextSaver;
impl Kernel for TextSaver {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if let Err(e) = std::fs::write("a", "b") {
            ctx.display("status", format!("Write Error: {e}"));
            return unchanged();
        }
        Ok(KernelOutput::Nothing)
    }
}
"#;
        let found = lint_source(bad, "bad_err.rs", "");
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(found.iter().all(|f| f.rule == "WL518" && f.severity == "warning"));

        let good = r#"
pub struct Good;
impl Kernel for Good {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if false {
            ctx.display("status", format!("Error: nope"));
            return Err(KernelError::new("nope"));
        }
        if false {
            ctx.display("status", "Waiting for input");
            return done(Value::Float(0.0));
        }
        if false {
            ctx.display("status", "0 errors found");
            return Ok(KernelOutput::Nothing);
        }
        if false {
            ctx.display("status_text", Value::str("Failed"));
            return Err(KernelError::new("boom"));
        }
        ctx.display("status", "Done");
        Ok(KernelOutput::Nothing)
    }
}
"#;
        let clean = lint_source(good, "good_err.rs", "");
        assert!(clean.is_empty(), "{clean:#?}");
    }

    #[test]
    fn wl518_allows_map_err_closure_and_catches_fallback_error() {
        let good = r#"
pub struct WasmFn;
impl Kernel for WasmFn {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        run_inner().map_err(|why| {
            ctx.display("status", Value::str(format!("Failed: {why}")));
            KernelError::new(why)
        })
    }
}
"#;
        assert!(lint_source(good, "wasm.rs", "").is_empty());

        let bad = r#"
pub struct BadFallback;
impl Kernel for BadFallback {
    fn compute(&mut self, _i: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let html = render().unwrap_or_else(|_| "<p>Conversion Error</p>".into());
        out([("html", Value::str(html))])
    }
}
pub struct BadUnwrapOr;
impl Kernel for BadUnwrapOr {
    fn compute(&mut self, _i: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let s = render().unwrap_or("Error: bad input");
        out([("text", Value::str(s))])
    }
}
"#;
        let found = lint_source(bad, "fallback.rs", "");
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(found.iter().all(|f| f.rule == "WL518"));
    }

    #[test]
    fn wl518_flags_helper_with_error_display_and_allows_error_helper() {
        let src = r#"
fn bad_helper(ctx: &mut Context, lower: bool) -> Result<KernelOutput, KernelError> {
    match Err::<i32, _>("boom") {
        Ok(v) => out([("result", Value::Int(v))]),
        Err(e) => {
            ctx.display("status", format!("{}: {e}", if lower { "error" } else { "Error" }));
            out([("result", Value::Int(0))])
        }
    }
}
fn ok_error_helper(ctx: &mut Context, why: String) -> KernelError {
    ctx.display("status", format!("Failed: {why}"));
    KernelError::new(why)
}
pub struct UsesBad;
impl Kernel for UsesBad {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        bad_helper(ctx, false)
    }
}
pub struct UsesOk;
impl Kernel for UsesOk {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        Err(ok_error_helper(ctx, "nope".into()))
    }
}
"#;
        let found = lint_source(src, "helpers.rs", "");
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].rule, "WL518");
        assert_eq!(found[0].kind.as_deref(), Some("UsesBad"));
        assert!(found[0].message.contains("bad_helper"), "{:?}", found[0]);
    }

    #[test]
    fn real_builtin_node_crates_have_nodes_found() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for rel in [
            "crates/weave-core",
            "crates/weave-stdlib",
            "crates/weave-nodes-array",
            "crates/weave-nodes-table",
            "crates/weave-provider",
        ] {
            let report = lint_crate_report(&root.join(rel), rel);
            assert!(report.nodes > 0, "expected nodes in {rel}, found 0");
            assert!(!report.findings.iter().any(|f| f.rule == "WL509"), "unexpected WL509 in {rel}");
        }
    }
}
