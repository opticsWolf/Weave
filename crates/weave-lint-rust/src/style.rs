// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Tier-3 source hygiene and correctness rules (WL553–WL558):
//! - `WL553`: `byte as char` inside an error/status/format message
//! - `WL554`: `let _ = name;` hiding a leftover variable in `compute`/helpers
//! - `WL555`: a number placeholder in front of a fixed plural in a message
//! - `WL556`: `allow(dead_code)` / `cfg_attr(not(test), allow(dead_code))`
//! - `WL557`: an error text that names a control differently from its label
//! - `WL558`: a second table type (`impl TableSource` or `"DataFrame"` `Opaque`) outside `weave-core`

use std::collections::HashSet;

use syn::spanned::Spanned;
use syn::visit::Visit;

use crate::index::is_cfg_test;
use crate::pattern::unwrap_expr;
use crate::{Finding, ends_with, path_text};

struct Site<'a> {
    plugin: &'a str,
    file: &'a str,
    kind: Option<&'a str>,
    span: proc_macro2::Span,
}

fn push_finding(out: &mut Vec<Finding>, site: Site<'_>, rule: &str, message: String, fix: &str) {
    let at = site.span.start();
    out.push(Finding {
        rule: rule.into(),
        severity: "warning".into(),
        plugin: site.plugin.into(),
        kind: site.kind.map(str::to_string),
        location: format!("{}:{}:{}", site.file, at.line, at.column + 1),
        message,
        fix: Some(fix.into()),
    });
}

// --- WL553: `byte as char` in a message ------------------------------------

fn has_cast_to_char(expr: &syn::Expr) -> Option<proc_macro2::Span> {
    struct CharCast(Option<proc_macro2::Span>);
    impl<'ast> Visit<'ast> for CharCast {
        fn visit_expr_cast(&mut self, c: &'ast syn::ExprCast) {
            if self.0.is_some() {
                return;
            }
            if let syn::Type::Path(tp) = &*c.ty
                && tp.path.is_ident("char")
            {
                self.0 = Some(c.span());
                return;
            }
            syn::visit::visit_expr_cast(self, c);
        }
    }
    let mut finder = CharCast(None);
    finder.visit_expr(expr);
    finder.0
}

fn check_msg_expr_for_byte_cast(
    expr: &syn::Expr,
    plugin: &str,
    file: &str,
    kind: &Option<String>,
    out: &mut Vec<Finding>,
) {
    if let Some(span) = has_cast_to_char(expr) {
        push_finding(
            out,
            Site { plugin, file, kind: kind.as_deref(), span },
            "WL553",
            "message casts a byte to `char`, which splits multi-byte UTF-8 letters apart".into(),
            "decode the full UTF-8 character (`str::chars().next()`) or escape invalid bytes instead of `as char`",
        );
    }
}

// --- WL555: number placeholder before a fixed plural -----------------------

const FIXED_PLURALS: &[&str] = &[
    "points", "rows", "cols", "columns", "items", "files", "matches", "bins", "groups", "bars", "elements",
    "values", "bytes", "chars", "lines", "errors", "warnings", "nodes", "cells", "steps", "lists",
];

fn is_non_count_prefix(before: &str) -> bool {
    let trimmed = before.trim_end();
    if trimmed.ends_with('/') {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    for tail in [
        "of",
        "than",
        "at most",
        "at least",
        "maximum",
        "max",
        "minimum",
        "min",
        "limit",
        "limit of",
        "up to",
        "more than",
        "fewer than",
        "above",
        "below",
        "between",
        "and",
    ] {
        if lower == tail || lower.ends_with(&format!(" {tail}")) {
            return true;
        }
    }
    // Check if the placeholder is preceded by a `×` dimension marker (e.g. `"{r}×{c} cells"`).
    trimmed.ends_with('×')
}

fn is_likely_count_placeholder(inner: &str) -> bool {
    let name = inner.split(':').next().unwrap_or("").trim();
    if name.is_empty() {
        return true; // positional `{}`
    }
    let lower = name.to_ascii_lowercase();
    // Skip clearly non-numeric names like `{label}` or `{name}` or `{kind}`.
    !["label", "name", "kind", "type", "col", "column", "mode", "op", "key", "field", "unit", "text"]
        .iter()
        .any(|w| lower == *w || lower.ends_with(&format!("_{w}")))
}

fn find_fixed_plural(fmt: &str) -> Option<(String, &'static str)> {
    let bytes = fmt.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                i += 2;
                continue;
            }
            if let Some(rel_close) = fmt[i + 1..].find('}') {
                let close = i + 1 + rel_close;
                let inner = &fmt[i + 1..close];
                let before = &fmt[..i];
                let after = &fmt[close + 1..];
                if is_likely_count_placeholder(inner)
                    && !is_non_count_prefix(before)
                    && let Some(stripped) = after.strip_prefix(' ')
                {
                    let word: String = stripped.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
                    let lower = word.to_ascii_lowercase();
                    if let Some(&plural) = FIXED_PLURALS.iter().find(|&&p| p == lower) {
                        return Some((format!("{{{inner}}} {word}"), plural));
                    }
                }
                i = close + 1;
                continue;
            }
        }
        i += 1;
    }
    None
}

fn is_message_format_macro(mac: &syn::Macro) -> bool {
    let name = path_text(&mac.path);
    ends_with(&name, "format")
}

fn is_error_or_display_call(c: &syn::ExprCall) -> bool {
    if let syn::Expr::Path(p) = &*c.func {
        let text = path_text(&p.path);
        return ends_with(&text, "Err")
            || ends_with(&text, "KernelError::new")
            || ends_with(&text, "KernelError::cancelled");
    }
    false
}

fn is_display_method(m: &syn::ExprMethodCall) -> bool {
    let name = m.method.to_string();
    (name == "display" && m.args.len() == 2) || (name == "status" && m.args.len() == 1)
}

struct StyleVisitor<'a> {
    plugin: &'a str,
    file: &'a str,
    kind: Option<String>,
    in_compute: bool,
    seen: HashSet<(String, String)>,
    out: Vec<Finding>,
}

impl StyleVisitor<'_> {
    fn emit_once(&mut self, rule: &str, span: proc_macro2::Span, message: String, fix: &str) {
        let at = span.start();
        let loc = format!("{}:{}:{}", self.file, at.line, at.column + 1);
        if self.seen.insert((rule.to_string(), loc)) {
            push_finding(
                &mut self.out,
                Site { plugin: self.plugin, file: self.file, kind: self.kind.as_deref(), span },
                rule,
                message,
                fix,
            );
        }
    }

    fn check_plural_in_macro(&mut self, mac: &syn::Macro) {
        if !is_message_format_macro(mac) {
            return;
        }
        let Ok(lit) = syn::parse2::<syn::LitStr>(
            mac.tokens.clone().into_iter().take(1).collect::<proc_macro2::TokenStream>(),
        ) else {
            return;
        };
        let val = lit.value();
        if let Some((snippet, plural)) = find_fixed_plural(&val) {
            let singular = plural.strip_suffix('s').unwrap_or(plural);
            self.emit_once(
                "WL555",
                lit.span(),
                format!("message template uses fixed plural {snippet:?}, which reads badly for 1"),
                &format!(
                    "use singular for 1 (e.g. `if n == 1 {{ \"{singular}\" }} else {{ \"{plural}\" }}`)"
                ),
            );
        }
        // Check WL553 inside format! arguments too.
        let parser = syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
        if let Ok(args) = syn::parse::Parser::parse2(parser, mac.tokens.clone()) {
            for arg in args.iter().skip(1) {
                if let Some(span) = has_cast_to_char(arg) {
                    self.emit_once(
                        "WL553",
                        span,
                        "message casts a byte to `char`, which splits multi-byte UTF-8 letters apart".into(),
                        "decode the full UTF-8 character (`str::chars().next()`) or escape invalid bytes instead of `as char`",
                    );
                }
            }
        }
    }
}

impl<'ast> Visit<'ast> for StyleVisitor<'_> {
    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        // WL554: `let _ = name;` in compute hiding a leftover variable.
        if self.in_compute
            && let syn::Stmt::Local(l) = stmt
            && matches!(&l.pat, syn::Pat::Wild(_))
            && let Some(init) = &l.init
            && let syn::Expr::Path(p) = unwrap_expr(&init.expr)
            && let Some(ident) = p.path.get_ident()
        {
            let name = ident.to_string();
            if name != "_" {
                self.emit_once(
                    "WL554",
                    l.span(),
                    format!("`let _ = {name};` hides an unused variable instead of removing it"),
                    &format!("remove `{name}` (or prefix its declaration with `_` / call `drop({name})` if dropping it intentionally)"),
                );
            }
        }
        syn::visit::visit_stmt(self, stmt);
    }

    fn visit_expr_macro(&mut self, m: &'ast syn::ExprMacro) {
        if self.in_compute {
            self.check_plural_in_macro(&m.mac);
        }
        syn::visit::visit_expr_macro(self, m);
    }

    fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
        if self.in_compute && is_error_or_display_call(c) {
            for arg in &c.args {
                check_msg_expr_for_byte_cast(arg, self.plugin, self.file, &self.kind, &mut self.out);
            }
        }
        syn::visit::visit_expr_call(self, c);
    }

    fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
        if self.in_compute && is_display_method(m) {
            let msg_arg = if m.method == "display" { m.args.iter().nth(1) } else { m.args.first() };
            if let Some(arg) = msg_arg {
                check_msg_expr_for_byte_cast(arg, self.plugin, self.file, &self.kind, &mut self.out);
            }
        }
        syn::visit::visit_expr_method_call(self, m);
    }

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
}

pub(crate) fn check_compute_block(
    plugin: &str,
    file: &str,
    kind: &str,
    block: &syn::Block,
    out: &mut Vec<Finding>,
) {
    let mut v = StyleVisitor {
        plugin,
        file,
        kind: Some(kind.to_string()),
        in_compute: true,
        seen: HashSet::new(),
        out: Vec::new(),
    };
    v.visit_block(block);
    out.extend(v.out);
}

// --- WL556: `allow(dead_code)` / `cfg_attr(not(test), allow(dead_code))` ---

fn attr_allows_dead_code(attr: &syn::Attribute) -> Option<&'static str> {
    if attr.path().is_ident("allow") {
        let mut found = false;
        let _ = attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("dead_code") {
                found = true;
            }
            Ok(())
        });
        return found.then_some("allow(dead_code)");
    }
    if attr.path().is_ident("cfg_attr") {
        let text = quote_tokens_compact(attr.meta.require_list().ok()?.tokens.clone());
        if text.contains("not(test)") && text.contains("allow(") && text.contains("dead_code") {
            return Some("cfg_attr(not(test), allow(dead_code))");
        }
    }
    None
}

fn quote_tokens_compact(tokens: proc_macro2::TokenStream) -> String {
    tokens.to_string().chars().filter(|c| !c.is_whitespace()).collect()
}

struct DeadCodeVisitor<'a> {
    plugin: &'a str,
    file: &'a str,
    out: Vec<Finding>,
}

impl DeadCodeVisitor<'_> {
    fn check_attrs(&mut self, attrs: &[syn::Attribute]) {
        for attr in attrs {
            if let Some(what) = attr_allows_dead_code(attr) {
                push_finding(
                    &mut self.out,
                    Site { plugin: self.plugin, file: self.file, kind: None, span: attr.span() },
                    "WL556",
                    format!("`{what}` can hide code that only tests call while the real path is broken"),
                    "wire the code into the real path, move test-only helpers into `#[cfg(test)]`, or add `// weave-lint: allow(WL556) reason`",
                );
            }
        }
    }
}

impl<'ast> Visit<'ast> for DeadCodeVisitor<'_> {
    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        if is_cfg_test(&m.attrs) {
            return;
        }
        self.check_attrs(&m.attrs);
        syn::visit::visit_item_mod(self, m);
    }
    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        if is_cfg_test(&f.attrs) {
            return;
        }
        self.check_attrs(&f.attrs);
        syn::visit::visit_item_fn(self, f);
    }
    fn visit_item_struct(&mut self, s: &'ast syn::ItemStruct) {
        if is_cfg_test(&s.attrs) {
            return;
        }
        self.check_attrs(&s.attrs);
        syn::visit::visit_item_struct(self, s);
    }
    fn visit_item_enum(&mut self, e: &'ast syn::ItemEnum) {
        if is_cfg_test(&e.attrs) {
            return;
        }
        self.check_attrs(&e.attrs);
        syn::visit::visit_item_enum(self, e);
    }
    fn visit_item_const(&mut self, c: &'ast syn::ItemConst) {
        if is_cfg_test(&c.attrs) {
            return;
        }
        self.check_attrs(&c.attrs);
        syn::visit::visit_item_const(self, c);
    }
    fn visit_item_static(&mut self, s: &'ast syn::ItemStatic) {
        if is_cfg_test(&s.attrs) {
            return;
        }
        self.check_attrs(&s.attrs);
        syn::visit::visit_item_static(self, s);
    }
    fn visit_item_impl(&mut self, imp: &'ast syn::ItemImpl) {
        if is_cfg_test(&imp.attrs) {
            return;
        }
        self.check_attrs(&imp.attrs);
        syn::visit::visit_item_impl(self, imp);
    }
    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        if is_cfg_test(&f.attrs) {
            return;
        }
        self.check_attrs(&f.attrs);
        syn::visit::visit_impl_item_fn(self, f);
    }
    fn visit_field(&mut self, f: &'ast syn::Field) {
        if is_cfg_test(&f.attrs) {
            return;
        }
        self.check_attrs(&f.attrs);
        syn::visit::visit_field(self, f);
    }
}

pub(crate) fn check_dead_code_attrs(file: &syn::File, path: &str, plugin: &str, out: &mut Vec<Finding>) {
    let mut v = DeadCodeVisitor { plugin, file: path, out: Vec::new() };
    v.check_attrs(&file.attrs);
    v.visit_file(file);
    out.extend(v.out);
}

// --- WL557: error text names a control differently from its label ---------

#[derive(Clone, Debug)]
struct IndexedLabel {
    full: String,
    flipped: String,
}

fn as_indexed_label(label: &str) -> Option<IndexedLabel> {
    let parts: Vec<&str> = label.split_whitespace().collect();
    if parts.len() != 3 {
        return None;
    }
    let mid = parts[1];
    let is_idx = mid.chars().all(|c| c.is_ascii_digit()) || (mid.starts_with('{') && mid.ends_with('}'));
    if !is_idx {
        return None;
    }
    let prefix = parts[0];
    let last = parts[2];
    if !prefix.chars().any(char::is_alphabetic) || !last.chars().any(char::is_alphabetic) {
        return None;
    }
    Some(IndexedLabel { full: label.to_string(), flipped: format!("{last} {mid}") })
}

fn collect_decl_labels(dir: &std::path::Path) -> (HashSet<String>, Vec<IndexedLabel>) {
    let mut exact = HashSet::new();
    let mut indexed = Vec::new();
    let decl_dir = dir.join("declarations");
    let Ok(entries) = std::fs::read_dir(decl_dir) else {
        return (exact, indexed);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
        let list = val.as_array().cloned().unwrap_or_else(|| vec![val]);
        for d in list {
            if let Some(controls) = d.get("controls").and_then(serde_json::Value::as_array) {
                for c in controls {
                    if let Some(lbl) = c.get("label").and_then(serde_json::Value::as_str) {
                        let trimmed = lbl.trim();
                        if !trimmed.is_empty() {
                            exact.insert(trimmed.to_ascii_lowercase());
                            if let Some(ix) = as_indexed_label(trimmed) {
                                indexed.push(ix);
                            }
                        }
                    }
                }
            }
        }
    }
    (exact, indexed)
}

fn collect_str_and_format(expr: &syn::Expr, out: &mut Vec<(proc_macro2::Span, String)>) {
    match expr {
        syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(s), .. }) => {
            out.push((s.span(), s.value()));
        }
        syn::Expr::Macro(m) if is_message_format_macro(&m.mac) => {
            if let Ok(lit) = syn::parse2::<syn::LitStr>(
                m.mac.tokens.clone().into_iter().take(1).collect::<proc_macro2::TokenStream>(),
            ) {
                out.push((lit.span(), lit.value()));
            }
        }
        syn::Expr::Paren(p) => collect_str_and_format(&p.expr, out),
        syn::Expr::Group(g) => collect_str_and_format(&g.expr, out),
        syn::Expr::Reference(r) => collect_str_and_format(&r.expr, out),
        syn::Expr::Call(c) => {
            for arg in &c.args {
                collect_str_and_format(arg, out);
            }
        }
        syn::Expr::MethodCall(m) => {
            collect_str_and_format(&m.receiver, out);
            for arg in &m.args {
                collect_str_and_format(arg, out);
            }
        }
        syn::Expr::Closure(cl) => collect_str_and_format(&cl.body, out),
        _ => {}
    }
}

struct LabelCollector {
    exact: HashSet<String>,
    indexed: Vec<IndexedLabel>,
}

impl<'ast> Visit<'ast> for LabelCollector {
    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        if is_cfg_test(&m.attrs) {
            return;
        }
        syn::visit::visit_item_mod(self, m);
    }
    fn visit_expr_macro(&mut self, m: &'ast syn::ExprMacro) {
        if ends_with(&path_text(&m.mac.path), "json") {
            let text = m.mac.tokens.to_string();
            if let Some(pos) = text.find("\"label\"") {
                let rest = &text[pos..];
                if let Some(start) = rest.find("format!(") {
                    let inside = &rest[start + 7..];
                    if let Some(q1) = inside.find('"')
                        && let Some(q2) = inside[q1 + 1..].find('"')
                    {
                        let lbl = &inside[q1 + 1..q1 + 1 + q2];
                        self.exact.insert(lbl.to_ascii_lowercase());
                        if let Some(ix) = as_indexed_label(lbl) {
                            self.indexed.push(ix);
                        }
                    }
                }
            }
        } else if is_message_format_macro(&m.mac)
            && let Ok(lit) = syn::parse2::<syn::LitStr>(
                m.mac.tokens.clone().into_iter().take(1).collect::<proc_macro2::TokenStream>(),
            )
        {
            let lbl = lit.value();
            if let Some(ix) = as_indexed_label(&lbl) {
                self.exact.insert(lbl.to_ascii_lowercase());
                self.indexed.push(ix);
            }
        }
        syn::visit::visit_expr_macro(self, m);
    }
}

struct LabelMismatchVisitor<'a> {
    plugin: &'a str,
    file: &'a str,
    exact: &'a HashSet<String>,
    indexed: &'a [IndexedLabel],
    seen: HashSet<String>,
    out: Vec<Finding>,
}

impl LabelMismatchVisitor<'_> {
    fn check_expr(&mut self, expr: &syn::Expr) {
        let mut texts = Vec::new();
        collect_str_and_format(expr, &mut texts);
        for (span, text) in texts {
            let lower = text.to_ascii_lowercase();
            for ix in self.indexed {
                let flipped_lower = ix.flipped.to_ascii_lowercase();
                if self.exact.contains(&flipped_lower) {
                    continue;
                }
                if lower.contains(&flipped_lower) {
                    let at = span.start();
                    let loc = format!("{}:{}:{}", self.file, at.line, at.column + 1);
                    if self.seen.insert(loc) {
                        push_finding(
                            &mut self.out,
                            Site { plugin: self.plugin, file: self.file, kind: None, span },
                            "WL557",
                            format!(
                                "error text {text:?} names control as {:?} instead of its label {:?}",
                                ix.flipped, ix.full
                            ),
                            &format!("use {:?} so the error matches the control label", ix.full),
                        );
                    }
                    break;
                }
            }
        }
    }
}

impl<'ast> Visit<'ast> for LabelMismatchVisitor<'_> {
    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        if is_cfg_test(&m.attrs) {
            return;
        }
        syn::visit::visit_item_mod(self, m);
    }
    fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
        if is_error_or_display_call(c) {
            for arg in &c.args {
                self.check_expr(arg);
            }
        }
        syn::visit::visit_expr_call(self, c);
    }
    fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
        if matches!(m.method.to_string().as_str(), "map_err" | "ok_or" | "ok_or_else") {
            for arg in &m.args {
                self.check_expr(arg);
            }
        }
        syn::visit::visit_expr_method_call(self, m);
    }
}

/// The names a user sees in a crate's declarations.
#[derive(Default)]
struct ShownNames {
    /// Labels and checkbox texts of two or more words.
    labels: Vec<String>,
    /// Every shown name, so another control's or node's name is never a slip.
    all: HashSet<String>,
}

fn collect_shown_names(dir: &std::path::Path) -> ShownNames {
    fn walk(v: &serde_json::Value, key: &str, names: &mut ShownNames) {
        match v {
            serde_json::Value::Object(map) => map.iter().for_each(|(k, v)| walk(v, k, names)),
            serde_json::Value::Array(list) => list.iter().for_each(|v| walk(v, key, names)),
            serde_json::Value::String(s) if matches!(key, "label" | "text" | "name") => {
                let s = s.trim();
                names.all.insert(s.to_string());
                if key != "name" && s.contains(' ') {
                    names.labels.push(s.to_string());
                }
            }
            _ => {}
        }
    }
    let mut names = ShownNames::default();
    let Ok(entries) = std::fs::read_dir(dir.join("declarations")) else { return names };
    for path in entries.flatten().map(|e| e.path()) {
        // Only declarations: test samples hold many other texts.
        if path.extension().is_none_or(|e| e != "json") || path.file_stem().is_some_and(|s| s == "samples") {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(value) = serde_json::from_str::<serde_json::Value>(&text)
        {
            let decls = value.as_array().cloned().unwrap_or_else(|| vec![value]);
            for d in &decls {
                if let Some(name) = d.pointer("/meta/name") {
                    walk(name, "name", &mut names);
                }
                if let Some(controls) = d.get("controls") {
                    walk(controls, "", &mut names);
                }
            }
        }
    }
    names.labels.sort();
    names.labels.dedup();
    names
}

/// A label of *names* that *text* writes with other capitals ("Sample Rate"
/// for "Sample rate"), as `(written, label)`. All small letters are prose.
fn miscased_label(text: &str, names: &ShownNames) -> Option<(String, String)> {
    let lower = text.to_ascii_lowercase();
    for label in &names.labels {
        let needle = label.to_ascii_lowercase();
        for (at, _) in lower.match_indices(&needle) {
            let end = at + needle.len();
            let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
            let written = &text[at..end];
            if !edge(lower[..at].chars().next_back()) || !edge(lower[end..].chars().next()) {
                continue;
            }
            let rest = |s: &str| s.split_once(' ').map(|(_, r)| r.to_string()).unwrap_or_default();
            let (ours, theirs) = (rest(written), rest(label));
            if ours != theirs && ours.contains(char::is_uppercase) && !names.all.contains(written) {
                return Some((written.to_string(), label.clone()));
            }
        }
    }
    None
}

struct CaseVisitor<'a> {
    plugin: &'a str,
    file: &'a str,
    names: &'a ShownNames,
    out: Vec<Finding>,
}

impl CaseVisitor<'_> {
    fn check(&mut self, lit: &syn::LitStr) {
        if let Some((written, label)) = miscased_label(&lit.value(), self.names) {
            push_finding(
                &mut self.out,
                Site { plugin: self.plugin, file: self.file, kind: None, span: lit.span() },
                "WL557",
                format!("text writes the control label {label:?} as {written:?}"),
                &format!("write {label:?} so the text matches the control label"),
            );
        }
    }

    fn check_tokens(&mut self, tokens: proc_macro2::TokenStream) {
        for token in tokens {
            match token {
                proc_macro2::TokenTree::Group(g) => self.check_tokens(g.stream()),
                proc_macro2::TokenTree::Literal(l) => {
                    if let Ok(lit) = syn::parse_str::<syn::LitStr>(&l.to_string()) {
                        self.check(&syn::LitStr::new(&lit.value(), l.span()));
                    }
                }
                _ => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for CaseVisitor<'_> {
    fn visit_attribute(&mut self, _: &'ast syn::Attribute) {}
    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        if !is_cfg_test(&m.attrs) {
            syn::visit::visit_item_mod(self, m);
        }
    }
    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        if !is_cfg_test(&f.attrs) {
            syn::visit::visit_item_fn(self, f);
        }
    }
    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        self.check_tokens(m.tokens.clone());
    }
    fn visit_lit_str(&mut self, lit: &'ast syn::LitStr) {
        self.check(lit);
    }
}

pub(crate) fn check_control_label_mismatches(
    dir: Option<&std::path::Path>,
    files: &[(String, Vec<String>, syn::File)],
    plugin: &str,
    out: &mut Vec<Finding>,
) {
    let names = dir.map(collect_shown_names).unwrap_or_default();
    if !names.labels.is_empty() {
        for (path, _, file) in files {
            let mut v = CaseVisitor { plugin, file: path, names: &names, out: Vec::new() };
            v.visit_file(file);
            out.extend(v.out);
        }
    }
    let (mut exact, mut indexed) = match dir {
        Some(d) => collect_decl_labels(d),
        None => (HashSet::new(), Vec::new()),
    };
    for (_, _, file) in files {
        let mut col = LabelCollector { exact: HashSet::new(), indexed: Vec::new() };
        col.visit_file(file);
        exact.extend(col.exact);
        indexed.extend(col.indexed);
    }
    if indexed.is_empty() {
        return;
    }
    for (path, _, file) in files {
        let mut v = LabelMismatchVisitor {
            plugin,
            file: path,
            exact: &exact,
            indexed: &indexed,
            seen: HashSet::new(),
            out: Vec::new(),
        };
        v.visit_file(file);
        out.extend(v.out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wl557_sees_a_label_written_with_other_capitals() {
        let names = ShownNames {
            labels: vec!["Sample rate".into(), "Freq (Hz)".into(), "Sort list".into()],
            all: ["Sample rate", "Freq (Hz)", "Sort list", "Sort List"].map(String::from).into(),
        };
        let slip = miscased_label("Sample Rate must be positive.", &names);
        assert_eq!(slip, Some(("Sample Rate".into(), "Sample rate".into())));
        for fine in [
            "Sample rate must be positive.",
            "the sample rate is unknown",
            "Freq (Hz) must be positive.",
            // The name of a node, not the label.
            "Sort List needs a list.",
            "Resample Rates",
        ] {
            assert_eq!(miscased_label(fine, &names), None, "{fine}");
        }
    }
}
