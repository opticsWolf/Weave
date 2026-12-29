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

mod allow;
mod index;
mod macros;
mod pattern;
mod style;
mod type_check;
mod walk;
mod wl518;
mod wl519;
mod wl550;
mod wl551;

use index::{FnIndex, UseMap, collect_uses, context_param_names, file_mod_path, is_cfg_test};
use walk::{Env, Scope, Walker};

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
    ("WL519", "warning", "compute or a helper drops an error without handling or reporting it"),
    (
        "WL550",
        "warning",
        "compute shows a waiting or connect text and returns an empty value instead of Value::None",
    ),
    ("WL551", "warning", "error or status text uses words from another language or runtime"),
    ("WL552", "warning", "invalid or unused weave-lint allow comment"),
    ("WL553", "warning", "a message casts a byte to char, splitting multi-byte UTF-8 letters"),
    ("WL554", "warning", "let _ = name; hides a leftover variable in compute"),
    ("WL555", "warning", "a number placeholder sits in front of a fixed plural in a message"),
    ("WL556", "warning", "allow(dead_code) or cfg_attr(not(test), allow(dead_code)) hides unused code"),
    ("WL557", "warning", "an error text names a control differently from its label"),
    ("WL558", "warning", "a second table type or TableSource implementation outside weave-core"),
    ("WL559", "warning", "a type name is registered by two different types or crates"),
];

/// Options controlling a tier-3 lint run.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Plugin identifier recorded on each finding.
    pub plugin: String,
    /// Additional trait names treated like `weave_core::node::Kernel`.
    pub node_traits: Vec<String>,
}

/// Summary of checking a crate's source.
#[derive(Clone, Debug, PartialEq)]
pub struct CrateReport {
    /// Number of node types checked across the crate.
    pub nodes: usize,
    /// Number of findings suppressed by `// weave-lint: allow(RULE) reason`.
    pub allowed: usize,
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

fn push_kind(map: &mut HashMap<String, Vec<String>>, ty: String, kind: String) {
    let list = map.entry(ty).or_default();
    if !list.contains(&kind) {
        list.push(kind);
    }
}

/// Collect kind names from `entry::<T>("Kind")`, `dynamic_entry::<T>("Kind", ...)`,
/// and `Entry::new("Kind", ..., || Box::new(T))` calls outside `#[cfg(test)]`.
struct KindCollector<'a> {
    kinds: &'a mut HashMap<String, Vec<String>>,
    registered: &'a mut HashSet<String>,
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
                self.registered.insert(kind.clone());
                push_kind(self.kinds, ty, kind);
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
                    self.registered.insert(kind.clone());
                    push_kind(self.kinds, ty, kind);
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

fn collect_struct_kinds(
    items: &[syn::Item],
    kinds: &mut HashMap<String, Vec<String>>,
    registered: &mut HashSet<String>,
) {
    for item in items {
        match item {
            syn::Item::Struct(s) if !is_cfg_test(&s.attrs) => {
                if let Some(k) = explicit_kind_of(s) {
                    registered.insert(k.clone());
                    push_kind(kinds, s.ident.to_string(), k);
                }
            }
            syn::Item::Mod(m) if !is_cfg_test(&m.attrs) => {
                if let Some((_, inner)) = &m.content {
                    collect_struct_kinds(inner, kinds, registered);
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

struct ComputeVisitor<'a> {
    path: &'a str,
    plugin: &'a str,
    kind: String,
    statics: &'a Statics,
    flavor: TraitFlavor,
    /// Checking a lifecycle hook (not compute): the host waits on it.
    hook: bool,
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

fn is_lock_unwrap(expr: &syn::Expr) -> bool {
    match expr {
        syn::Expr::Paren(p) => is_lock_unwrap(&p.expr),
        syn::Expr::Group(g) => is_lock_unwrap(&g.expr),
        syn::Expr::MethodCall(m) => {
            m.args.is_empty()
                && matches!(m.method.to_string().as_str(), "lock" | "read" | "write" | "into_inner")
        }
        _ => false,
    }
}

impl<'ast> Visit<'ast> for ComputeVisitor<'_> {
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
        } else if ![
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
        .any(|t| ends_with(&name, t))
        {
            let parser = syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
            if let Ok(exprs) = syn::parse::Parser::parse2(parser, m.tokens.clone()) {
                for elem in &exprs {
                    if matches!(pattern::unwrap_expr(elem), syn::Expr::Closure(_)) {
                        self.visit_expr(elem);
                    }
                }
            }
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
        }
        syn::visit::visit_expr_call(self, e);
    }

    fn visit_expr_path(&mut self, e: &'ast syn::ExprPath) {
        self.check_path(&e.path, e.span(), false);
        syn::visit::visit_expr_path(self, e);
    }

    fn visit_expr_method_call(&mut self, e: &'ast syn::ExprMethodCall) {
        let method = e.method.to_string();
        if (method == "unwrap" || method == "expect") && !is_lock_unwrap(&e.receiver) {
            self.push(
                "WL516",
                "info",
                e.method.span(),
                format!(".{method}() in compute panics on failure"),
                "return Err(...) with `?` so the node says why",
            );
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
        syn::visit::visit_expr_method_call(self, e);
    }
}

struct ComputeSite<'a> {
    file: &'a str,
    mod_path: Vec<String>,
    uses: UseMap,
    self_ty: String,
    ctx_names: HashSet<String>,
    kind: String,
    flavor: TraitFlavor,
    block: &'a syn::Block,
}

struct SourceScan<'a> {
    path: &'a str,
    plugin: &'a str,
    extra_traits: &'a [String],
    kinds: &'a HashMap<String, Vec<String>>,
    statics: &'a Statics,
    nodes_seen: HashSet<String>,
    hooks_seen: HashSet<String>,
    sites: Vec<ComputeSite<'a>>,
    out: Vec<Finding>,
}

impl<'a> SourceScan<'a> {
    fn walk_items(&mut self, mod_path: &[String], items: &'a [syn::Item], parent_uses: &UseMap) {
        let uses = collect_uses(items, mod_path, parent_uses);
        for item in items {
            match item {
                syn::Item::Mod(m) if !is_cfg_test(&m.attrs) => {
                    if let Some((_, inner)) = &m.content {
                        let mut child = mod_path.to_vec();
                        child.push(m.ident.to_string());
                        self.walk_items(&child, inner, &uses);
                    }
                }
                syn::Item::Impl(imp) if !is_cfg_test(&imp.attrs) => self.check_impl(mod_path, &uses, imp),
                _ => {}
            }
        }
    }

    fn check_impl(&mut self, mod_path: &[String], uses: &UseMap, imp: &'a syn::ItemImpl) {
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
        } else if self.extra_traits.iter().any(|t| ends_with(&trait_name, t)) {
            (&["compute"], TraitFlavor::Core, true)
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
        let kind = self.kinds.get(&ty).map(|list| list.join(", ")).unwrap_or_else(|| ty.clone());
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
                    out: Vec::new(),
                };
                v.visit_block(&f.block);
                if name == "compute" {
                    style::check_compute_block(self.plugin, self.path, &kind, &f.block, &mut v.out);
                    let ctx_names = context_param_names(&f.sig, true);
                    self.sites.push(ComputeSite {
                        file: self.path,
                        mod_path: mod_path.to_vec(),
                        uses: uses.clone(),
                        self_ty: ty.clone(),
                        ctx_names,
                        kind: kind.clone(),
                        flavor,
                        block: &f.block,
                    });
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

/// Findings and node count of one crate before allow comments are applied,
/// so a comment also covers what is only found by comparing crates.
struct RawReport {
    nodes: usize,
    findings: Vec<Finding>,
    sources: Vec<(String, String)>,
    regs: Vec<type_check::TypeReg>,
}

impl RawReport {
    fn finish(self, plugin: &str) -> CrateReport {
        let (findings, allowed) = allow::apply_allows(&self.sources, self.findings, plugin);
        CrateReport { nodes: self.nodes, allowed, findings }
    }
}

fn scan_parsed_files(
    files: &[(String, Vec<String>, syn::File)],
    crate_label: &str,
    dir: Option<&Path>,
    opts: &Options,
) -> RawReport {
    let plugin = opts.plugin.as_str();
    let index = FnIndex::build(files);
    // Collect kinds across the whole crate so cross-module registrations
    // (like `entry::<crate::find_in_files::FindInFiles>("FindInFiles")`) resolve
    // and types registered as several kinds list every kind.
    let mut kinds: HashMap<String, Vec<String>> = HashMap::new();
    let mut registered: HashSet<String> = HashSet::new();
    for (_, _, file) in files {
        collect_struct_kinds(&file.items, &mut kinds, &mut registered);
        KindCollector { kinds: &mut kinds, registered: &mut registered }.visit_file(file);
    }
    let macro_sites = macros::collect_macro_nodes(files, &opts.node_traits);
    let mut unregistered_nodes: HashSet<String> = HashSet::new();
    let mut unregistered_hooks: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    let empty_uses = UseMap::new();
    let mut wl551_seen: HashSet<String> = HashSet::new();

    for (path, mod_path, file) in files {
        let st = statics(file);
        let mut scan = SourceScan {
            path,
            plugin,
            extra_traits: &opts.node_traits,
            kinds: &kinds,
            statics: &st,
            nodes_seen: HashSet::new(),
            hooks_seen: HashSet::new(),
            sites: Vec::new(),
            out: Vec::new(),
        };
        scan.walk_items(mod_path, &file.items, &empty_uses);
        for ty in &scan.nodes_seen {
            if !kinds.contains_key(ty) {
                unregistered_nodes.insert(ty.clone());
            }
        }
        for ty in &scan.hooks_seen {
            if !kinds.contains_key(ty) {
                unregistered_hooks.insert(ty.clone());
            }
        }
        out.extend(scan.out);
        for site in &scan.sites {
            let mut walker = Walker::new(&index);
            let scope = Scope {
                file: site.file,
                mod_path: &site.mod_path,
                uses: &site.uses,
                self_ty: (!site.self_ty.is_empty()).then_some(site.self_ty.as_str()),
                ctx_names: &site.ctx_names,
                flavor: site.flavor,
                plugin,
                kind: &site.kind,
                depth: 0,
                closure_depth: 0,
                in_err_closure: false,
                in_err_context: false,
                chain: Vec::new(),
                visited: HashSet::new(),
                enclosing_return_line: None,
            };
            let mut env = Env::default();
            walker.walk_block(site.block, &mut env, &scope);
            for f in &walker.out {
                if f.rule == "WL551" {
                    wl551_seen.insert(f.location.clone());
                }
            }
            out.extend(walker.out);
        }

        // Check node impls generated inside `macro_rules!` bodies in this file.
        for ms in macro_sites.iter().filter(|s| &s.file == path) {
            if ms.kinds.is_empty() {
                unregistered_nodes.insert(format!("{}!", ms.macro_name));
            } else {
                for k in &ms.kinds {
                    registered.insert(k.clone());
                }
            }
            let mut v = ComputeVisitor {
                path: &ms.file,
                plugin,
                kind: ms.kind_label.clone(),
                statics: &st,
                flavor: ms.flavor,
                hook: ms.hook,
                out: Vec::new(),
            };
            v.visit_block(&ms.compute_fn.block);
            for cl in &ms.closures {
                v.visit_expr(&cl.body);
            }
            out.extend(v.out);

            if !ms.hook {
                let mut ctx_names = context_param_names(&ms.compute_fn.sig, true);
                for cl in &ms.closures {
                    for input in &cl.inputs {
                        if let Some(name) = index::simple_pat_ident(input)
                            && (name == "ctx" || name == "cx" || name.ends_with("_ctx"))
                        {
                            ctx_names.insert(name);
                        }
                    }
                }
                let mut m_walker = Walker::new(&index);
                let scope = Scope {
                    file: &ms.file,
                    mod_path: &ms.mod_path,
                    uses: &empty_uses,
                    self_ty: None,
                    ctx_names: &ctx_names,
                    flavor: ms.flavor,
                    plugin,
                    kind: &ms.kind_label,
                    depth: 0,
                    closure_depth: 0,
                    in_err_closure: false,
                    in_err_context: false,
                    chain: Vec::new(),
                    visited: HashSet::new(),
                    enclosing_return_line: None,
                };
                let mut env = Env::default();
                m_walker.walk_block(&ms.compute_fn.block, &mut env, &scope);
                for fn_segs in &ms.called_fns {
                    let targets = index.resolve(fn_segs, &ms.file, &ms.mod_path, &empty_uses, None);
                    for target in targets {
                        if !scope.visited.contains(&target.id) {
                            m_walker.walk_helper_fn(target, None, &env, &scope);
                        }
                    }
                }
                for cl in &ms.closures {
                    wl519::check_owned_expr(&mut m_walker, &cl.body, &scope);
                    wl551::check_owned_expr(&mut m_walker, &cl.body, &scope);
                }
                for f in &m_walker.out {
                    if f.rule == "WL551" {
                        wl551_seen.insert(f.location.clone());
                    }
                }
                out.extend(m_walker.out);
            }
        }

        out.extend(wl551::check_file(&index, path, plugin, &mut wl551_seen));
        style::check_dead_code_attrs(file, path, plugin, &mut out);
    }
    let regs = type_check::collect_type_regs(crate_label, files);
    let mut out = dedup_shared_findings(out);
    out.extend(type_check::check_duplicate_type_regs(&regs, type_check::Compare::InOneCrate, plugin));
    type_check::check_second_table_type(crate_label, files, plugin, &mut out);
    style::check_control_label_mismatches(dir, files, plugin, &mut out);
    let nodes = if !registered.is_empty() || !unregistered_nodes.is_empty() {
        registered.len() + unregistered_nodes.len()
    } else {
        unregistered_hooks.len()
    };
    RawReport { nodes, findings: out, sources: Vec::new(), regs }
}

fn dedup_shared_findings(findings: Vec<Finding>) -> Vec<Finding> {
    let mut out: Vec<Finding> = Vec::with_capacity(findings.len());
    let mut by_key: HashMap<(String, String), usize> = HashMap::new();
    let mut kinds_by_idx: HashMap<usize, Vec<String>> = HashMap::new();
    for f in findings {
        if f.kind.is_none() {
            out.push(f);
            continue;
        }
        let key = (f.rule.clone(), f.location.clone());
        if let Some(&idx) = by_key.get(&key) {
            if let Some(k) = f.kind {
                let list = kinds_by_idx.entry(idx).or_default();
                for part in k.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    if !list.iter().any(|x| x == part) {
                        list.push(part.to_string());
                    }
                }
            }
        } else {
            let idx = out.len();
            if let Some(k) = &f.kind {
                let list: Vec<String> =
                    k.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
                kinds_by_idx.insert(idx, list);
            }
            by_key.insert(key, idx);
            out.push(f);
        }
    }
    for (idx, list) in kinds_by_idx {
        if !list.is_empty() {
            out[idx].kind = Some(list.join(", "));
        }
    }
    out
}

/// Tier-3 findings and node count for the Rust *source* of one file using *opts*.
pub fn lint_source_report_with(source: &str, path: &str, opts: &Options) -> CrateReport {
    let file = match syn::parse_file(source) {
        Ok(f) => f,
        Err(e) => {
            let at = e.span().start();
            return CrateReport {
                nodes: 0,
                allowed: 0,
                findings: vec![Finding {
                    rule: "WL510".into(),
                    severity: "error".into(),
                    plugin: opts.plugin.clone(),
                    kind: None,
                    location: format!("{path}:{}:{}", at.line, at.column + 1),
                    message: format!("does not parse: {e}"),
                    fix: None,
                }],
            };
        }
    };
    let files = vec![(path.to_string(), Vec::new(), file)];
    let file_sources = vec![(path.to_string(), source.to_string())];
    let raw = scan_parsed_files(&files, "crate", None, opts);
    RawReport { sources: file_sources, ..raw }.finish(&opts.plugin)
}

/// Tier-3 findings and node count for the Rust *source* of one file.
pub fn lint_source_report(source: &str, path: &str, plugin: &str) -> CrateReport {
    lint_source_report_with(source, path, &Options { plugin: plugin.to_string(), ..Options::default() })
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

/// Weave's rules over every file of the crate at *dir* using *opts*, returning
/// the node count, allowed count, and findings (including `WL509` when no node was found).
pub fn lint_crate_report_with(dir: &Path, opts: &Options) -> CrateReport {
    let label = type_check::crate_label(dir);
    lint_crate_raw(dir, &label, opts).finish(&opts.plugin)
}

fn lint_crate_raw(dir: &Path, crate_label: &str, opts: &Options) -> RawReport {
    let plugin = opts.plugin.as_str();
    let src_root = if dir.join("src").is_dir() { dir.join("src") } else { dir.to_path_buf() };
    let mut parsed: Vec<(String, Vec<String>, syn::File)> = Vec::new();
    let mut file_sources: Vec<(String, String)> = Vec::new();
    let mut parse_errors: Vec<Finding> = Vec::new();
    for f in sources(dir) {
        if let Ok(text) = std::fs::read_to_string(&f) {
            let path = f.display().to_string();
            let mod_path = file_mod_path(&src_root, &f);
            file_sources.push((path.clone(), text.clone()));
            match syn::parse_file(&text) {
                Ok(file) => parsed.push((path, mod_path, file)),
                Err(e) => {
                    let at = e.span().start();
                    parse_errors.push(Finding {
                        rule: "WL510".into(),
                        severity: "error".into(),
                        plugin: plugin.into(),
                        kind: None,
                        location: format!("{path}:{}:{}", at.line, at.column + 1),
                        message: format!("does not parse: {e}"),
                        fix: None,
                    });
                }
            }
        }
    }
    let mut report = scan_parsed_files(&parsed, crate_label, Some(dir), opts);
    report.sources = file_sources;
    report.findings.splice(0..0, parse_errors);
    if report.nodes == 0 {
        let loc = dir.display().to_string();
        let mut checked = vec!["Compute", "Kernel", "Hooks", "DynamicNode", "Node"];
        for t in &opts.node_traits {
            checked.push(t.as_str());
        }
        report.findings.push(Finding {
            rule: "WL509".into(),
            severity: "warning".into(),
            plugin: plugin.into(),
            kind: None,
            location: if loc.is_empty() { ".".into() } else { loc },
            message: format!("no node implementation found in crate (checked {})", checked.join(", ")),
            fix: Some(
                "implement weave_core::node::Kernel or weave_node::Compute, pass --node-trait NAME, or check the crate path"
                    .into(),
            ),
        });
    }
    report
}

/// Weave's rules over every file of every crate directory in *dirs*, combining
/// their node counts, allowed counts, and findings into one report.
pub fn lint_crates_report_with(dirs: &[PathBuf], opts: &Options) -> CrateReport {
    let mut total = RawReport { nodes: 0, findings: Vec::new(), sources: Vec::new(), regs: Vec::new() };
    for dir in dirs {
        let raw = lint_crate_raw(dir, &type_check::crate_label(dir), opts);
        total.nodes += raw.nodes;
        total.findings.extend(raw.findings);
        total.sources.extend(raw.sources);
        total.regs.extend(raw.regs);
    }
    let across = type_check::Compare::AcrossCrates;
    total.findings.extend(type_check::check_duplicate_type_regs(&total.regs, across, &opts.plugin));
    total.finish(&opts.plugin)
}

/// Weave's rules over every file of the crate at *dir*, returning both the
/// node count and the findings (including `WL509` when no node was found).
pub fn lint_crate_report(dir: &Path, plugin: &str) -> CrateReport {
    lint_crate_report_with(dir, &Options { plugin: plugin.to_string(), ..Options::default() })
}

/// Weave's rules over every file of the crate at *dir*.
pub fn lint_crate(dir: &Path, plugin: &str) -> Vec<Finding> {
    lint_crate_report(dir, plugin).findings
}

fn parse_clippy_json(stdout: &str, plugin: &str) -> Vec<Finding> {
    let mut found = Vec::new();
    let mut seen: HashSet<(String, String, String, String)> = HashSet::new();
    for line in stdout.lines() {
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
        let message = m["message"].as_str().unwrap_or("").to_string();
        if !seen.insert((rule.clone(), level.to_string(), location.clone(), message.clone())) {
            continue;
        }
        found.push(Finding {
            rule,
            severity: level.into(),
            plugin: plugin.into(),
            kind: None,
            location,
            message,
            fix: m["children"]
                .as_array()
                .and_then(|c| c.iter().find(|c| c["level"] == "help"))
                .and_then(|c| c["message"].as_str())
                .map(str::to_string),
        });
    }
    found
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
    Some(parse_clippy_json(&String::from_utf8_lossy(&out.stdout), plugin))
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
        let _n = "1".parse::<i32>().unwrap();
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
        assert_eq!(rules, ["WL511", "WL512", "WL513", "WL514", "WL515", "WL516", "WL554"], "{found:#?}");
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
            return done(Value::None);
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
fn show_status(ctx: &mut Context, text: String) {
    ctx.display("status", text);
}
pub struct VoidErrHelper;
impl Kernel for VoidErrHelper {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let _x = match Err::<i32, _>("bad") {
            Ok(v) => v,
            Err(e) => {
                show_status(ctx, format!("Error: {e}"));
                return Err(KernelError::new(e));
            }
        };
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
    fn wl518_humanizes_templates_names_return_line_and_skips_no_error_text() {
        let src = r#"
pub struct Saver;
impl Kernel for Saver {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if let Err(e) = std::fs::write("a", "b") {
            ctx.display("status", format!("Write Error: {e}"));
            return unchanged();
        }
        ctx.display("status", "Checking error: none so far");
        ctx.display("status", "Error: no errors");
        ctx.display("status", "Error: 0");
        if false {
            ctx.display("status", "Error: no file found");
            return unchanged();
        }
        Ok(KernelOutput::Nothing)
    }
}
"#;
        let found = lint_source(src, "saver.rs", "");
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(found[0].message.contains("Write Error: ..."), "{}", found[0].message);
        assert!(!found[0].message.contains("{e}"), "{}", found[0].message);
        assert!(found[0].message.contains("line 7"), "{}", found[0].message);
        assert!(found[1].message.contains("Error: no file found"), "{}", found[1].message);
        assert!(found[1].message.contains("line 14"), "{}", found[1].message);
    }

    #[test]
    fn wl518_follows_closures_tuples_and_struct_fields() {
        let closure_src = r#"
pub struct Cl;
impl Kernel for Cl {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let done = |msg: String, v: f64| {
            ctx.display("status", msg);
            out([("result", Value::Float(v))])
        };
        done(format!("Error: {}", "bad"), 0.0)
    }
}
"#;
        let found = lint_source(closure_src, "cl.rs", "");
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(found[0].message.contains("Error: ..."), "{}", found[0].message);

        let tuple_src = r#"
pub struct Tup;
impl Kernel for Tup {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let (val, status) = match Err::<f64, _>("oops") {
            Ok(v) => (v, "Ok".to_string()),
            Err(e) => (0.0, format!("Error: {e}")),
        };
        ctx.display("status", status);
        out([("result", Value::Float(val))])
    }
}
"#;
        let found = lint_source(tuple_src, "tup.rs", "");
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(found[0].message.contains("Error: ..."), "{}", found[0].message);
        assert!(found[0].message.contains("line 10"), "{}", found[0].message);

        let struct_src = r#"
struct Outcome { value: f64, msg: String }
pub struct St;
impl Kernel for St {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let res = Outcome { value: 0.0, msg: format!("Failed: {reason}") };
        ctx.display("status", res.msg);
        out([("result", Value::Float(res.value))])
    }
}
"#;
        let found = lint_source(struct_src, "st.rs", "");
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(found[0].message.contains("Failed: ..."), "{}", found[0].message);
        assert!(found[0].message.contains("line 8"), "{}", found[0].message);
    }

    #[test]
    fn wl518_follows_multi_hop_helpers_cycles_depth_limit_and_cfg_modules() {
        let dir = std::env::temp_dir().join(format!("weave-lint-rust-wl518-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/lib.rs"),
            r#"
mod deep;
pub struct Multi;
impl Kernel for Multi {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        #[cfg(not(target_arch = "wasm32"))]
        { native::run(ctx) }
        #[cfg(target_arch = "wasm32")]
        { Err(KernelError::new("no wasm")) }
    }
}
#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::deep;
    pub fn run(ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        deep::step1(ctx)
    }
}
pub struct Cyclic;
impl Kernel for Cyclic {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        cyc_a(ctx, 0)
    }
}
fn cyc_a(ctx: &mut Context, n: i32) -> Result<KernelOutput, KernelError> { cyc_b(ctx, n) }
fn cyc_b(ctx: &mut Context, n: i32) -> Result<KernelOutput, KernelError> { cyc_a(ctx, n + 1) }

pub struct TooDeep;
impl Kernel for TooDeep {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        d1(ctx)
    }
}
fn d1(ctx: &mut Context) -> Result<KernelOutput, KernelError> { d2(ctx) }
fn d2(ctx: &mut Context) -> Result<KernelOutput, KernelError> { d3(ctx) }
fn d3(ctx: &mut Context) -> Result<KernelOutput, KernelError> { d4(ctx) }
fn d4(ctx: &mut Context) -> Result<KernelOutput, KernelError> { d5(ctx) }
fn d5(ctx: &mut Context) -> Result<KernelOutput, KernelError> { d6(ctx) }
fn d6(ctx: &mut Context) -> Result<KernelOutput, KernelError> { d7(ctx) }
fn d7(ctx: &mut Context) -> Result<KernelOutput, KernelError> {
    ctx.display("status", "Error: too deep");
    out([("x", Value::Int(0))])
}
"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("src/deep.rs"),
            r#"
pub fn step1(ctx: &mut Context) -> Result<KernelOutput, KernelError> { step2(ctx) }
fn step2(ctx: &mut Context) -> Result<KernelOutput, KernelError> {
    if let Err(e) = std::fs::read("a") {
        ctx.display("status", format!("Read Error: {e}"));
    }
    out([("x", Value::Int(0))])
}
"#,
        )
        .unwrap();
        let report = lint_crate_report(&dir, "p");
        let _ = std::fs::remove_dir_all(&dir);
        let multi: Vec<_> = report
            .findings
            .iter()
            .filter(|f| f.kind.as_deref() == Some("Multi") && f.rule == "WL518")
            .collect();
        assert_eq!(multi.len(), 1, "{:#?}", report.findings);
        assert!(multi[0].message.contains("Read Error: ..."), "{}", multi[0].message);
        assert!(multi[0].message.contains("run -> step1 -> step2"), "{}", multi[0].message);
        assert!(multi[0].message.contains("line 7"), "{}", multi[0].message);
        assert!(
            !report.findings.iter().any(|f| f.kind.as_deref() == Some("TooDeep")),
            "depth limit should stop before d7: {:#?}",
            report.findings
        );
    }

    #[test]
    fn wl519_flags_dropped_errors_and_skips_channels_locks_and_string_writes() {
        let bad = r#"
mod helpers {
    pub fn load_text(path: &str) -> Result<String, String> {
        Ok(std::fs::read_to_string(path).unwrap_or_default())
    }
    pub fn save_it(path: &str) -> Result<(), String> {
        let _ = std::fs::write(path, "x");
        Ok(())
    }
}
pub struct Dropper;
impl Kernel for Dropper {
    fn compute(&mut self, _i: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if let Ok(v) = "12".parse::<i32>() {
            let _x = v;
        }
        "bad".parse::<i32>().ok();
        let _ = helpers::load_text("a.txt");
        let _ = helpers::save_it("b.txt");
        Ok(KernelOutput::Nothing)
    }
}
"#;
        let found: Vec<_> =
            lint_source(bad, "drop.rs", "").into_iter().filter(|f| f.rule == "WL519").collect();
        assert_eq!(found.len(), 6, "{found:#?}");

        let good = r#"
pub struct Clean;
impl Kernel for Clean {
    fn compute(&mut self, _i: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if let Ok(v) = "12".parse::<i32>() {
            let _x = v;
        } else {
            return Err(KernelError::new("bad"));
        }
        if let Ok(real) = std::fs::canonicalize("a") {
            return out([("path", Value::str(real.to_string_lossy()))]);
        }
        let n = "12".parse::<i32>().ok();
        let _ = tx.send(1);
        let mut s = String::new();
        let _ = writeln!(s, "hi");
        if let Ok(_g) = mutex.lock() {}
        let _ = std::fs::remove_file("tmp");
        let _opt = map.get("k").cloned().unwrap_or_default();
        let _ = n;
        Ok(KernelOutput::Nothing)
    }
}
"#;
        let clean: Vec<_> =
            lint_source(good, "clean.rs", "").into_iter().filter(|f| f.rule == "WL519").collect();
        assert!(clean.is_empty(), "{clean:#?}");
    }

    #[test]
    fn wl519_allows_column_index_existence_check_and_dedups_shared_helper() {
        let src = r#"
fn shared_bad() {
    let _ = std::fs::write("a", "b");
}
pub struct NodeA;
impl Kernel for NodeA {
    fn compute(&mut self, _i: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if let Ok(_idx) = table.column_index("col") {
            let _present = true;
        }
        shared_bad();
        Ok(KernelOutput::Nothing)
    }
}
pub struct NodeB;
impl Kernel for NodeB {
    fn compute(&mut self, _i: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        shared_bad();
        Ok(KernelOutput::Nothing)
    }
}
pub struct NodeC;
impl Kernel for NodeC {
    fn compute(&mut self, _i: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        shared_bad();
        Ok(KernelOutput::Nothing)
    }
}
"#;
        let found: Vec<_> =
            lint_source(src, "shared.rs", "").into_iter().filter(|f| f.rule == "WL519").collect();
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].kind.as_deref(), Some("NodeA, NodeB, NodeC"), "{found:#?}");
    }

    #[test]
    fn wl550_flags_empty_value_while_waiting_and_allows_none() {
        let bad = r#"
pub struct Waiter;
impl Kernel for Waiter {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if false {
            ctx.display("status", "Waiting for input");
            return out([("result", Value::Int(0))]);
        }
        if false {
            ctx.display("status", "Connect an array");
            return done(Nd::empty(DType::F64).to_value());
        }
        if false {
            ctx.display("status", "Waiting...");
            return out([("items", Value::list(vec![]))]);
        }
        if false {
            ctx.display("status", "Connect text");
            return out([("text", Value::str(""))]);
        }
        Ok(KernelOutput::Nothing)
    }
}
"#;
        let found: Vec<_> =
            lint_source(bad, "wait.rs", "").into_iter().filter(|f| f.rule == "WL550").collect();
        assert_eq!(found.len(), 4, "{found:#?}");

        let good = r#"
pub struct WaiterOk;
impl Kernel for WaiterOk {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if false {
            ctx.display("status", "Waiting for input");
            return out([("result", Value::None)]);
        }
        if false {
            ctx.display("status", "Connect files");
            return Ok(KernelOutput::Nothing);
        }
        if false {
            ctx.display("status", "Computed 0 matches");
            return out([("count", Value::Int(0))]);
        }
        Ok(KernelOutput::Nothing)
    }
}
"#;
        let clean: Vec<_> =
            lint_source(good, "wait_ok.rs", "").into_iter().filter(|f| f.rule == "WL550").collect();
        assert!(clean.is_empty(), "{clean:#?}");
    }

    #[test]
    fn wl551_flags_foreign_language_words_in_error_and_status_texts() {
        let bad = r#"
pub struct Foreign;
impl Kernel for Foreign {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if false {
            return Err(KernelError::new("module 'numpy' has no attribute 'variance'"));
        }
        if false {
            return Err(KernelError::new(format!("float() argument must be a string or a real number, not '{}'", "list")));
        }
        if false {
            ctx.display("status", "NoneType object is not callable");
            return Err(KernelError::new("bad"));
        }
        if false {
            return Err(KernelError::new("Traceback (most recent call last)"));
        }
        if false {
            return Err(KernelError::new("thread panicked at src/lib.rs:1"));
        }
        Ok(KernelOutput::Nothing)
    }
}
"#;
        let found: Vec<_> =
            lint_source(bad, "foreign.rs", "").into_iter().filter(|f| f.rule == "WL551").collect();
        assert_eq!(found.len(), 5, "{found:#?}");

        let good = r#"
pub struct Plain;
impl Kernel for Plain {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let _label = "NoneType";
        if false {
            return Err(KernelError::new("Expected a number, got a list."));
        }
        ctx.display("status", "Done");
        Ok(KernelOutput::Nothing)
    }
}
"#;
        let clean: Vec<_> =
            lint_source(good, "plain.rs", "").into_iter().filter(|f| f.rule == "WL551").collect();
        assert!(clean.is_empty(), "{clean:#?}");
    }

    #[test]
    fn wl516_allows_lock_read_and_write_unwraps_but_flags_other_unwraps() {
        let src = r#"
pub struct Locked;
impl Kernel for Locked {
    fn compute(&mut self, _i: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let _a = self.state.lock().unwrap();
        let _b = self.state.lock().expect("poisoned");
        let _c = self.rw.read().unwrap();
        let _d = self.rw.write().expect("poisoned");
        let _g = self.state.into_inner().unwrap();
        let _e = file.read(&mut buf).unwrap();
        let _f = opt.unwrap();
        Ok(KernelOutput::Nothing)
    }
}
"#;
        let found: Vec<_> =
            lint_source(src, "locked.rs", "").into_iter().filter(|f| f.rule == "WL516").collect();
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(found[0].location.ends_with(":10:38"), "{found:#?}");
        assert!(found[1].location.ends_with(":11:22"), "{found:#?}");
    }

    #[test]
    fn clippy_findings_are_deduplicated_across_targets() {
        let msg = serde_json::json!({
            "reason": "compiler-message",
            "message": {
                "level": "warning",
                "code": {"code": "clippy::needless_return"},
                "message": "unneeded `return` statement",
                "spans": [{"file_name": "src/lib.rs", "line_start": 4, "column_start": 9, "is_primary": true}],
                "children": []
            }
        });
        let line = msg.to_string();
        let found = parse_clippy_json(&format!("{line}\n{line}\n"), "p");
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].rule, "clippy:needless_return");
    }

    #[test]
    fn multi_kind_type_reports_all_kinds_and_counts_registered_nodes() {
        let src = r#"
pub struct TextInput;
impl Kernel for TextInput {
    fn compute(&mut self, _i: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        println!("multi");
        Ok(KernelOutput::Nothing)
    }
}
pub struct Constant<const SCI: bool>;
impl<const SCI: bool> Kernel for Constant<SCI> {
    fn compute(&mut self, _i: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        Ok(KernelOutput::Nothing)
    }
}
fn entries() -> Vec<Entry> {
    vec![
        entry::<TextInput>("TextInput"),
        entry::<TextInput>("TextBox"),
        entry::<Constant<false>>("MathConstant"),
        entry::<Constant<true>>("ScientificConstant"),
    ]
}
"#;
        let report = lint_source_report(src, "multi.rs", "");
        assert_eq!(report.nodes, 4, "4 registered nodes, not 2 impl blocks");
        let p = report.findings.iter().find(|f| f.rule == "WL511").unwrap();
        assert_eq!(p.kind.as_deref(), Some("TextInput, TextBox"));
    }

    #[test]
    fn lintprobe_eleven_cases_match_expectations() {
        let src = r#"
fn out(x: impl IntoIterator<Item = (&'static str, Value)>) -> Result<KernelOutput, KernelError> {
    Ok(KernelOutput::Map(x.into_iter().map(|(k, v)| (k.to_string(), v)).collect()))
}

// HIT 519: let chain hides the dropped error
pub struct Chain;
impl Kernel for Chain {
    fn compute(&mut self, i: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        let mut n = 0;
        if i.len() > 1 && let Ok(t) = std::fs::read_to_string("a") {
            n = t.len() as i64;
        }
        out([("v", Value::Int(n))])
    }
}

// HIT 519: match with an empty Err arm
pub struct EmptyArm;
impl Kernel for EmptyArm {
    fn compute(&mut self, _: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        let mut n = 0;
        match "4".parse::<i64>() {
            Ok(v) => n = v,
            Err(_) => {}
        }
        out([("v", Value::Int(n))])
    }
}

// MISS 519: the error is recorded before the result is used
pub struct Counted;
impl Kernel for Counted {
    fn compute(&mut self, _: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let r = std::fs::read_to_string("a");
        if let Err(e) = &r {
            ctx.display("status", format!("Skipped one file: {e}"));
        }
        if let Ok(t) = r {
            return out([("v", Value::str(t))]);
        }
        out([("v", Value::None)])
    }
}

// MISS 519: optional number with a real fallback after it
pub struct Fallback;
impl Kernel for Fallback {
    fn compute(&mut self, _: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        let s = "x";
        let v = if let Ok(n) = s.parse::<i64>() { Value::Int(n) } else { Value::str(s) };
        out([("v", v)])
    }
}

// HIT 550: waiting text in a branch, empty value after it
pub struct WaitLater;
impl Kernel for WaitLater {
    fn compute(&mut self, i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let mut v = Value::list(vec![]);
        if i.is_empty() {
            ctx.display("status", "Waiting for input");
        } else {
            v = Value::Int(4);
        }
        out([("v", v)])
    }
}

// HIT 550: empty dictionary and empty map
pub struct WaitDict;
impl Kernel for WaitDict {
    fn compute(&mut self, i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if i.is_empty() {
            ctx.display("status", "Waiting for input");
            return out([("v", Value::map(Default::default()))]);
        }
        out([("v", Value::Int(4))])
    }
}

// MISS 550: a node that waits on purpose for time to pass and counts from 0
pub struct Timer;
impl Kernel for Timer {
    fn compute(&mut self, _: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        ctx.display("status", "Connected to 3 devices");
        out([("elapsed", Value::Float(0.0))])
    }
}

// HIT 518: helper in a trait impl / closure / match
pub struct Shown;
impl Kernel for Shown {
    fn compute(&mut self, _: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let r: Result<i64, String> = Err("boom".into());
        let (text, v) = match r {
            Ok(n) => ("Done".to_string(), Value::Int(n)),
            Err(e) => (format!("Error: {e}"), Value::Int(0)),
        };
        ctx.display("status", text);
        out([("v", v)])
    }
}

// MISS 518: shows the error and also fails
pub struct ShownAndFails;
impl Kernel for ShownAndFails {
    fn compute(&mut self, _: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        match "x".parse::<i64>() {
            Ok(n) => out([("v", Value::Int(n))]),
            Err(e) => {
                ctx.display("status", format!("Error: {e}"));
                Err(KernelError::new(e.to_string()))
            }
        }
    }
}

// MISS 518: statistics word, not a failure
pub struct StdError;
impl Kernel for StdError {
    fn compute(&mut self, _: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let se = 0.25;
        ctx.display("status", format!("Standard error: {se:.3}"));
        out([("v", Value::Float(se))])
    }
}

// MISS 551: plain English that happens to contain "object is not"
pub struct Plain;
impl Kernel for Plain {
    fn compute(&mut self, i: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        if i.is_empty() {
            return Err(KernelError::new("The selected object is not on the canvas."));
        }
        out([("v", Value::None)])
    }
}
"#;
        let report = lint_source_report(src, "lintprobe.rs", "");
        let got: Vec<(&str, &str)> =
            report.findings.iter().map(|f| (f.kind.as_deref().unwrap_or(""), f.rule.as_str())).collect();
        assert_eq!(
            got,
            vec![
                ("Chain", "WL519"),
                ("EmptyArm", "WL519"),
                ("WaitLater", "WL550"),
                ("WaitDict", "WL550"),
                ("Shown", "WL518"),
            ],
            "{:#?}",
            report.findings
        );
    }

    #[test]
    fn allow_comments_suppress_warnings_and_report_invalid_or_unused() {
        let src = r#"
pub struct Allowed;
impl Kernel for Allowed {
    fn compute(&mut self, _: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        // weave-lint: allow(WL519) optional cache file
        if let Ok(t) = std::fs::read_to_string("cache") {
            ctx.display("status", t);
        }
        let _x = opt.unwrap(); // weave-lint: allow(WL516) guaranteed present
        // weave-lint: allow(WL519)
        let _ = std::fs::write("a", "b");
        // weave-lint: allow(WL511) cannot suppress stdout
        println!("no");
        // weave-lint: allow(WL999) unknown rule
        // weave-lint: allow(WL550) nothing matches here
        Ok(KernelOutput::Nothing)
    }
}
"#;
        let report = lint_source_report(src, "allow.rs", "");
        assert_eq!(report.allowed, 2, "{report:#?}");
        // WL511 cannot be allowed, missing reason WL519 stays flagged, and 4 WL552 diagnostics.
        assert!(report.findings.iter().any(|f| f.rule == "WL511"), "{report:#?}");
        assert!(report.findings.iter().any(|f| f.rule == "WL519"), "{report:#?}");
        let wl552: Vec<_> = report.findings.iter().filter(|f| f.rule == "WL552").collect();
        assert_eq!(wl552.len(), 4, "{wl552:#?}");
        assert!(wl552.iter().any(|f| f.message.contains("missing a reason")), "{wl552:#?}");
        assert!(wl552.iter().any(|f| f.message.contains("cannot be allowed")), "{wl552:#?}");
        assert!(wl552.iter().any(|f| f.message.contains("unknown rule")), "{wl552:#?}");
        assert!(wl552.iter().any(|f| f.message.contains("unused allow(WL550)")), "{wl552:#?}");
    }

    #[test]
    fn macro_rules_node_impls_and_fn_args_are_checked() {
        let src = r#"
macro_rules! my_kind {
    ($ty:ident, $kind:literal, $run:expr) => {
        pub struct $ty;
        impl Compute for $ty {
            fn compute(&mut self, ctx: &mut Ctx) -> Result<(), String> {
                $run(ctx)
            }
        }
    };
}
fn run_bad(ctx: &mut Ctx) -> Result<(), String> {
    if let Ok(t) = std::fs::read_to_string("a") {
        ctx.status(t);
    }
    Ok(())
}
my_kind!(AlphaNode, "my.alpha", run_bad);
my_kind!(BetaNode, "my.beta", run_bad);
"#;
        let report = lint_source_report(src, "mac.rs", "");
        assert_eq!(report.nodes, 2, "{report:#?}");
        assert!(!report.findings.iter().any(|f| f.rule == "WL509"), "{report:#?}");
        assert!(
            report.findings.iter().any(|f| f.rule == "WL519" && f.message.contains("run_bad")),
            "{report:#?}"
        );
    }

    #[test]
    fn closures_inside_macro_arguments_are_followed() {
        let src = r#"
macro_rules! def_node {
    ($ty:ident, $kind:literal, $run:expr) => {
        pub struct $ty;
        impl Compute for $ty {
            fn compute(&mut self, ctx: &mut Ctx) -> Result<(), String> {
                $run(ctx)
            }
        }
    };
}
def_node!(InlineNode, "my.inline", |ctx: &mut Ctx| {
    if let Ok(t) = std::fs::read_to_string("a") {
        ctx.status(t);
    }
    println!("from macro closure");
    Ok(())
});
pub struct CallsMacro;
impl Kernel for CallsMacro {
    fn compute(&mut self, _i: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        run_it!(|x: &str| {
            let _ = std::fs::write(x, "hi");
            println!("inner macro closure");
        });
        Ok(KernelOutput::Nothing)
    }
}
"#;
        let report = lint_source_report(src, "mac_cl.rs", "");
        let inline_rules: Vec<_> = report
            .findings
            .iter()
            .filter(|f| f.kind.as_deref() == Some("def_node!"))
            .map(|f| f.rule.as_str())
            .collect();
        assert!(inline_rules.contains(&"WL511"), "{report:#?}");
        assert!(inline_rules.contains(&"WL519"), "{report:#?}");
        let call_rules: Vec<_> = report
            .findings
            .iter()
            .filter(|f| f.kind.as_deref() == Some("CallsMacro"))
            .map(|f| f.rule.as_str())
            .collect();
        assert!(call_rules.contains(&"WL511"), "{report:#?}");
        assert!(call_rules.contains(&"WL519"), "{report:#?}");
    }

    #[test]
    fn custom_node_trait_and_cx_context_param_are_checked() {
        let src = r#"
pub struct SilkAdd;
impl SilkKernel for SilkAdd {
    fn compute(&mut self, inputs: &PortValues, cx: &mut SilkCx<'_>) -> Result<Outputs, NodeError> {
        if inputs.is_empty() {
            cx.display("status", "Waiting for input");
            return Ok(Value::Int(0));
        }
        println!("bad stdout");
        Ok(Value::Int(1))
    }
}
"#;
        let opts = Options { plugin: "silk".into(), node_traits: vec!["SilkKernel".into()] };
        let report = lint_source_report_with(src, "silk.rs", &opts);
        assert_eq!(report.nodes, 1, "{report:#?}");
        let rules: Vec<_> = report.findings.iter().map(|f| f.rule.as_str()).collect();
        assert!(rules.contains(&"WL550"), "{report:#?}");
        assert!(rules.contains(&"WL511"), "{report:#?}");
    }

    #[test]
    fn lint_crates_report_with_checks_all_given_folders() {
        let base = std::env::temp_dir().join(format!("weave-lint-rust-multi-dir-{}", std::process::id()));
        let dir_a = base.join("a");
        let dir_b = base.join("b");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(dir_a.join("src")).unwrap();
        std::fs::create_dir_all(dir_b.join("src")).unwrap();
        std::fs::write(
            dir_a.join("src/lib.rs"),
            r#"
pub struct NodeA;
impl Kernel for NodeA {
    fn compute(&mut self, _i: &ValueMap, _c: &mut Context) -> Result<KernelOutput, KernelError> {
        println!("from a");
        Ok(KernelOutput::Nothing)
    }
}
"#,
        )
        .unwrap();
        std::fs::write(
            dir_b.join("src/lib.rs"),
            r#"
pub struct NodeB;
impl Kernel for NodeB {
    fn compute(&mut self, _i: &ValueMap, _c: &mut Context) -> Result<KernelOutput, KernelError> {
        println!("from b");
        Ok(KernelOutput::Nothing)
    }
}
"#,
        )
        .unwrap();
        let report = lint_crates_report_with(&[dir_a, dir_b], &Options::default());
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(report.nodes, 2, "{report:#?}");
        let kinds: Vec<_> = report.findings.iter().filter_map(|f| f.kind.as_deref()).collect();
        assert_eq!(kinds, ["NodeA", "NodeB"], "{report:#?}");
    }

    #[test]
    fn wl553_wl554_wl555_check_byte_char_leftover_let_and_fixed_plurals() {
        let bad = r#"
pub struct Messy;
impl Kernel for Messy {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let leftover = 42;
        let _ = leftover;
        let b: u8 = 0xc3;
        ctx.display("status", format!("Found {} points", 1));
        ctx.display("status", format!("Unexpected byte '{}'", b as char));
        Ok(KernelOutput::Nothing)
    }
}
"#;
        let found: Vec<_> = lint_source(bad, "messy.rs", "")
            .into_iter()
            .filter(|f| matches!(f.rule.as_str(), "WL553" | "WL554" | "WL555"))
            .collect();
        let rules: Vec<_> = found.iter().map(|f| f.rule.as_str()).collect();
        assert!(rules.contains(&"WL553"), "{found:#?}");
        assert!(rules.contains(&"WL554"), "{found:#?}");
        assert!(rules.contains(&"WL555"), "{found:#?}");
        assert!(found.iter().all(|f| f.severity == "warning"));

        let good = r#"
pub struct Tidy;
impl Kernel for Tidy {
    fn compute(&mut self, _i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let n = 1;
        let noun = if n == 1 { "point" } else { "points" };
        ctx.display("status", format!("Found {n} {noun}"));
        ctx.display("status", format!("Requested {n} of {n} series"));
        ctx.display("status", format!("At most {n} points"));
        Ok(KernelOutput::Nothing)
    }
}
"#;
        let clean: Vec<_> = lint_source(good, "tidy.rs", "")
            .into_iter()
            .filter(|f| matches!(f.rule.as_str(), "WL553" | "WL554" | "WL555"))
            .collect();
        assert!(clean.is_empty(), "{clean:#?}");
    }

    #[test]
    fn wl556_flags_allow_dead_code_and_skips_cfg_test_items() {
        let src = r#"
#[cfg_attr(not(test), allow(dead_code))]
fn only_tests_call_this() {}

#[allow(dead_code)]
fn unused_helper() {}

#[cfg(test)]
#[allow(dead_code)]
fn test_helper() {}

pub struct Alive;
impl Kernel for Alive {
    fn compute(&mut self, _i: &ValueMap, _c: &mut Context) -> Result<KernelOutput, KernelError> {
        Ok(KernelOutput::Nothing)
    }
}
"#;
        let found: Vec<_> =
            lint_source(src, "dead.rs", "").into_iter().filter(|f| f.rule == "WL556").collect();
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(found[0].message.contains("cfg_attr(not(test), allow(dead_code))"));
        assert!(found[1].message.contains("allow(dead_code)"));
    }

    #[test]
    fn wl557_flags_control_named_differently_from_its_label() {
        let src = r#"
fn build_label(d: usize) -> String {
    format!("Dim {d} Stop")
}
pub struct Slicer;
impl Kernel for Slicer {
    fn compute(&mut self, _i: &ValueMap, _c: &mut Context) -> Result<KernelOutput, KernelError> {
        let d = 0;
        if false {
            return Err(KernelError::new(format!("Stop {d} must be >= 0")));
        }
        if false {
            return Err(KernelError::new(format!("Dim {d} Stop must be >= 0")));
        }
        Ok(KernelOutput::Nothing)
    }
}
"#;
        let found: Vec<_> =
            lint_source(src, "slice.rs", "").into_iter().filter(|f| f.rule == "WL557").collect();
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(
            found[0].message.contains("Stop {d}") && found[0].message.contains("Dim {d} Stop"),
            "{found:?}"
        );
    }

    #[test]
    fn wl558_flags_second_table_type_outside_weave_core_only() {
        let base = std::env::temp_dir().join(format!("weave-lint-rust-wl558-{}", std::process::id()));
        let bad_dir = base.join("my-nodes");
        let core_dir = base.join("weave-core");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(bad_dir.join("src")).unwrap();
        std::fs::create_dir_all(core_dir.join("src")).unwrap();
        let src = r#"
pub struct OwnTable;
impl TableSource for OwnTable {
    fn rows(&self) -> usize { 0 }
}
impl Opaque for OwnTable {
    fn type_name(&self) -> String { "DataFrame".into() }
}
pub struct N;
impl Kernel for N {
    fn compute(&mut self, _i: &ValueMap, _c: &mut Context) -> Result<KernelOutput, KernelError> {
        Ok(KernelOutput::Nothing)
    }
}
"#;
        std::fs::write(bad_dir.join("src/lib.rs"), src).unwrap();
        std::fs::write(core_dir.join("src/lib.rs"), src).unwrap();

        let bad_report = lint_crate_report(&bad_dir, "");
        let core_report = lint_crate_report(&core_dir, "");
        let _ = std::fs::remove_dir_all(&base);

        let bad_hits: Vec<_> = bad_report.findings.iter().filter(|f| f.rule == "WL558").collect();
        assert_eq!(bad_hits.len(), 2, "{bad_report:#?}");
        assert!(core_report.findings.iter().all(|f| f.rule != "WL558"), "{core_report:#?}");
    }

    #[test]
    fn wl559_flags_duplicate_opaque_type_name_across_crates() {
        let base = std::env::temp_dir().join(format!("weave-lint-rust-wl559-{}", std::process::id()));
        let dir_a = base.join("crate_a");
        let dir_b = base.join("crate_b");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(dir_a.join("src")).unwrap();
        std::fs::create_dir_all(dir_b.join("src")).unwrap();
        std::fs::write(
            dir_a.join("src/lib.rs"),
            r#"
pub struct TableA;
impl Opaque for TableA {
    fn type_name(&self) -> String { "DataFrame".into() }
}
impl Kernel for TableA {
    fn compute(&mut self, _i: &ValueMap, _c: &mut Context) -> Result<KernelOutput, KernelError> {
        Ok(KernelOutput::Nothing)
    }
}
"#,
        )
        .unwrap();
        std::fs::write(
            dir_b.join("src/lib.rs"),
            r#"
pub struct TableB;
impl Opaque for TableB {
    fn type_name(&self) -> String { "dataframe".into() }
}
impl Kernel for TableB {
    fn compute(&mut self, _i: &ValueMap, _c: &mut Context) -> Result<KernelOutput, KernelError> {
        Ok(KernelOutput::Nothing)
    }
}
"#,
        )
        .unwrap();
        let report = lint_crates_report_with(&[dir_a.clone(), dir_b.clone()], &Options::default());
        let hits: Vec<_> = report.findings.iter().filter(|f| f.rule == "WL559").collect();
        assert_eq!(hits.len(), 1, "{report:#?}");
        assert!(hits[0].message.contains("crate_a::TableA"), "{hits:?}");

        // An allow comment covers it, although one crate alone has no duplicate.
        let file = dir_b.join("src/lib.rs");
        let text = std::fs::read_to_string(&file).unwrap();
        let fn_line = "    fn type_name";
        let allowed = text.replace(
            fn_line,
            &format!(
                "    // weave-lint: allow(WL558) test{nl}    // weave-lint: allow(WL559) test{nl}{fn_line}",
                nl = '\n'
            ),
        );
        std::fs::write(&file, allowed).unwrap();
        let report = lint_crates_report_with(&[dir_a, dir_b], &Options::default());
        let _ = std::fs::remove_dir_all(&base);
        assert!(report.findings.iter().all(|f| f.rule != "WL559"), "{report:#?}");
        assert!(!report.findings.iter().any(|f| f.message.contains("unused allow(WL559)")), "{report:#?}");
    }

    #[test]
    fn wl559_lets_a_crate_register_its_own_type() {
        let src = r#"
pub struct Graph;
impl Opaque for Graph {
    fn type_name(&self) -> String { "okf_graph".into() }
}
pub fn setup(r: &mut TypeRegistry) {
    r.register_declared("okf_graph", None, TypeMeta::default());
}
"#;
        assert!(lint_source(src, "own.rs", "").iter().all(|f| f.rule != "WL559"));
        let twice = src.replace("pub fn setup", "pub struct Other;\nimpl Opaque for Other {\n    fn type_name(&self) -> String { \"okf_graph\".into() }\n}\npub fn setup");
        assert_eq!(lint_source(&twice, "own.rs", "").iter().filter(|f| f.rule == "WL559").count(), 1);
    }

    #[test]
    fn real_builtin_node_crates_have_nodes_found() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for rel in [
            "crates/weave-core",
            "crates/weave-stdlib",
            "crates/weave-nodes-array",
            "crates/weave-nodes-table",
            "crates/weave-nodes-search",
            "crates/weave-provider",
        ] {
            let report = lint_crate_report(&root.join(rel), rel);
            assert!(report.nodes > 0, "expected nodes in {rel}, found 0");
            assert!(!report.findings.iter().any(|f| f.rule == "WL509"), "unexpected WL509 in {rel}");
        }
    }
}
