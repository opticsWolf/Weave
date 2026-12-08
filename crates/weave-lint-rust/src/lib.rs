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
//!   `impl Compute for T`; the kind is `T`'s `#[node(kind = ...)]`), parsed
//!   with `syn`:
//!   * `WL511` (error): `print!`/`println!` -- standard output is the
//!     child-process binding's protocol, so a process build breaks;
//!   * `WL512` (warning): a thread of its own (`std::thread::spawn`,
//!     `Builder`, `scope`) -- outside the thread budget; use the allowance
//!     (`ctx.threads()`, the SDK's pool);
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
//!     thread and waits for it.
//! * **Clippy's findings** ([`clippy`]), through `cargo clippy
//!   --message-format=json`: each `clippy::<lint>` (and rustc's own
//!   warnings) as `clippy:<lint>`, an error where Clippy says error.
//!
//! The custom dylint rules the manifest names would need a nightly
//! toolchain and its driver; these rules are the same checks as a plain
//! `syn` pass, so they run on stable and in CI without either.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value as J};
use syn::spanned::Spanned;
use syn::visit::Visit;

/// `(rule, severity, summary)`.
pub const RULES: &[(&str, &str, &str)] = &[
    ("WL510", "error", "the file does not parse"),
    ("WL511", "error", "print!/println! in compute: standard output is the process protocol"),
    ("WL512", "warning", "a thread of its own in compute, outside the thread budget"),
    ("WL513", "warning", "unsafe in compute"),
    ("WL514", "warning", "compute reads or writes module-level mutable state"),
    ("WL515", "warning", "unseeded randomness or the wall clock in compute"),
    ("WL516", "info", "unwrap/expect in compute"),
    ("WL517", "warning", "a blocking wait in a lifecycle hook, which runs on the host's thread"),
];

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

/// `#[node(kind = "...")]` of a struct, else its name.
fn kind_of(item: &syn::ItemStruct) -> String {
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
        if let Some(k) = kind {
            return k;
        }
    }
    item.ident.to_string()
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
                syn::Item::Static(st) => {
                    s.all.push(st.ident.to_string());
                    if matches!(st.mutability, syn::StaticMutability::Mut(_)) {
                        s.mutable.push(st.ident.to_string());
                    }
                }
                syn::Item::Mod(m) => {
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

struct ComputeVisitor<'a> {
    path: &'a str,
    plugin: &'a str,
    kind: String,
    statics: &'a Statics,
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
                    "use the thread allowance: ctx.threads() and the SDK's pool",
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
                    "keep state in the node's saved state (ctx.set_state)",
                );
            }
        }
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
                "eprintln! goes to the log; ctx.status shows it on the node",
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
        if matches!(method.as_str(), "lock" | "write" | "borrow_mut" | "set" | "get_or_init") {
            if let syn::Expr::Path(p) = &*e.receiver {
                if p.path.segments.len() == 1 {
                    let name = p.path.segments[0].ident.to_string();
                    if self.statics.all.contains(&name) && !self.statics.mutable.contains(&name) {
                        self.push(
                            "WL514",
                            "warning",
                            e.method.span(),
                            format!("compute uses static {name} ({method})"),
                            "keep state in the node's saved state (ctx.set_state)",
                        );
                    }
                }
            }
        }
        syn::visit::visit_expr_method_call(self, e);
    }
}

/// Tier-3 findings for the Rust *source* of one file of a kernel crate.
pub fn lint_source(source: &str, path: &str, plugin: &str) -> Vec<Finding> {
    let file = match syn::parse_file(source) {
        Ok(f) => f,
        Err(e) => {
            let at = e.span().start();
            return vec![Finding {
                rule: "WL510".into(),
                severity: "error".into(),
                plugin: plugin.into(),
                kind: None,
                location: format!("{path}:{}:{}", at.line, at.column + 1),
                message: format!("does not parse: {e}"),
                fix: None,
            }];
        }
    };
    let kinds: std::collections::HashMap<String, String> = file
        .items
        .iter()
        .filter_map(|i| match i {
            syn::Item::Struct(s) => Some((s.ident.to_string(), kind_of(s))),
            _ => None,
        })
        .collect();
    let st = statics(&file);
    let mut out = Vec::new();
    for item in &file.items {
        let syn::Item::Impl(imp) = item else { continue };
        let Some((_, trait_path, _)) = &imp.trait_ else { continue };
        let trait_name = path_text(trait_path);
        // `compute` of `impl Compute`, and the lifecycle hooks of
        // `impl DynamicNode` / `impl Node`: the host calls the hooks on its
        // own thread, so they keep compute's rules.
        let checked: &[&str] = if ends_with(&trait_name, "Compute") {
            &["compute"]
        } else if ends_with(&trait_name, "DynamicNode") || ends_with(&trait_name, "Node") {
            HOOKS
        } else {
            continue;
        };
        let ty = match &*imp.self_ty {
            syn::Type::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()).unwrap_or_default(),
            _ => String::new(),
        };
        let kind = kinds.get(&ty).cloned().unwrap_or(ty);
        for it in &imp.items {
            if let syn::ImplItem::Fn(f) = it {
                let name = f.sig.ident.to_string();
                if !checked.contains(&name.as_str()) {
                    continue;
                }
                let mut v = ComputeVisitor {
                    path,
                    plugin,
                    kind: kind.clone(),
                    statics: &st,
                    hook: name != "compute",
                    out: Vec::new(),
                };
                v.visit_block(&f.block);
                if name != "compute" {
                    let place = format!("the {name} hook");
                    for finding in &mut v.out {
                        finding.message = finding.message.replace("in compute", &format!("in {place}"));
                        if let Some(rest) = finding.message.strip_prefix("compute ") {
                            finding.message = format!("{place} {rest}");
                        }
                    }
                }
                out.extend(v.out);
            }
        }
    }
    out
}

/// The lifecycle hooks a node may implement besides `compute`.
const HOOKS: &[&str] = &["facts", "structure", "on_action", "on_finished"];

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

/// Weave's rules over every file of the crate at *dir*.
pub fn lint_crate(dir: &Path, plugin: &str) -> Vec<Finding> {
    let mut out = Vec::new();
    for f in sources(dir) {
        if let Ok(text) = std::fs::read_to_string(&f) {
            out.extend(lint_source(&text, &f.display().to_string(), plugin));
        }
    }
    out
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
        if code.is_empty() && level == "warning" && m["spans"].as_array().map_or(true, |s| s.is_empty()) {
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
}
