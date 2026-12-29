// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! WL558 and WL559: duplicate opaque/port type registrations across crates
//! and second table types or manual `TableSource` readings outside `weave-core`.

use std::collections::HashMap;
use std::path::Path;

use syn::visit::Visit;

use crate::index::is_cfg_test;
use crate::{Finding, ends_with, path_text};

#[derive(Clone, Debug)]
pub(crate) struct TypeReg {
    pub(crate) name: String,
    /// The crate, or `crate::Type` for a type that names itself.
    pub(crate) owner: String,
    pub(crate) location: String,
    pub(crate) what: &'static str,
}

fn returned_string_lit(block: &syn::Block) -> Option<String> {
    let syn::Stmt::Expr(expr, None) = block.stmts.last()? else { return None };
    extract_str_lit(expr)
}

fn extract_str_lit(expr: &syn::Expr) -> Option<String> {
    match crate::pattern::unwrap_expr(expr) {
        syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(s), .. }) => Some(s.value()),
        syn::Expr::MethodCall(m)
            if matches!(m.method.to_string().as_str(), "into" | "to_string" | "to_owned")
                && m.args.is_empty() =>
        {
            extract_str_lit(&m.receiver)
        }
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = &*c.func
                && ends_with(&path_text(&p.path), "String::from")
                && let Some(arg) = c.args.first()
            {
                return extract_str_lit(arg);
            }
            None
        }
        _ => None,
    }
}

struct TypeRegVisitor<'a> {
    crate_label: &'a str,
    file: &'a str,
    regs: Vec<TypeReg>,
}

impl<'ast> Visit<'ast> for TypeRegVisitor<'_> {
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
        if let Some((_, trait_path, _)) = &imp.trait_ {
            let trait_name = path_text(trait_path);
            let self_ty = match &*imp.self_ty {
                syn::Type::Path(p) => path_text(&p.path),
                _ => "?".into(),
            };
            if ends_with(&trait_name, "Opaque") {
                for item in &imp.items {
                    if let syn::ImplItem::Fn(f) = item
                        && f.sig.ident == "type_name"
                        && let Some(name) = returned_string_lit(&f.block)
                    {
                        let at = f.sig.ident.span().start();
                        self.regs.push(TypeReg {
                            name,
                            owner: format!("{}::{self_ty}", self.crate_label),
                            location: format!("{}:{}:{}", self.file, at.line, at.column + 1),
                            what: "Opaque::type_name",
                        });
                    }
                }
            }
        }
        syn::visit::visit_item_impl(self, imp);
    }
    fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
        let method = m.method.to_string();
        if method == "register"
            && m.args.len() >= 2
            && let Some(name) = extract_str_lit(&m.args[1])
        {
            let at = m.method.span().start();
            self.regs.push(TypeReg {
                name,
                owner: self.crate_label.to_string(),
                location: format!("{}:{}:{}", self.file, at.line, at.column + 1),
                what: "TypeRegistry::register",
            });
        } else if method == "register_declared"
            && let Some(first) = m.args.first()
            && let Some(name) = extract_str_lit(first)
        {
            let at = m.method.span().start();
            self.regs.push(TypeReg {
                name,
                owner: self.crate_label.to_string(),
                location: format!("{}:{}:{}", self.file, at.line, at.column + 1),
                what: "TypeRegistry::register_declared",
            });
        }
        syn::visit::visit_expr_method_call(self, m);
    }
}

pub(crate) fn collect_type_regs(
    crate_label: &str,
    files: &[(String, Vec<String>, syn::File)],
) -> Vec<TypeReg> {
    let mut regs = Vec::new();
    for (path, _, file) in files {
        let mut v = TypeRegVisitor { crate_label, file: path, regs: Vec::new() };
        v.visit_file(file);
        regs.extend(v.regs);
    }
    regs
}

/// Which pairs of registrations to compare.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Compare {
    InOneCrate,
    AcrossCrates,
}

impl Compare {
    /// Whether two owners of one name are a collision. In one crate only two
    /// different types are: a type and the call that registers it belong together.
    fn collide(self, a: &str, b: &str) -> bool {
        let split = |owner: &str| owner.split_once("::").map(|(c, t)| (c.to_string(), t.to_string()));
        let crate_of = |owner: &str| owner.split("::").next().unwrap_or(owner).to_string();
        match self {
            Self::InOneCrate => matches!((split(a), split(b)), (Some((_, x)), Some((_, y))) if x != y),
            Self::AcrossCrates => crate_of(a) != crate_of(b),
        }
    }
}

pub(crate) fn check_duplicate_type_regs(regs: &[TypeReg], compare: Compare, plugin: &str) -> Vec<Finding> {
    let mut seen: HashMap<String, Vec<&TypeReg>> = HashMap::new();
    let mut out = Vec::new();
    for reg in regs {
        let key = reg.name.trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        let earlier = seen.entry(key).or_default();
        if let Some(first) = earlier.iter().find(|e| compare.collide(&e.owner, &reg.owner)) {
            out.push(Finding {
                    rule: "WL559".into(),
                    severity: "warning".into(),
                    plugin: plugin.into(),
                    kind: None,
                    location: reg.location.clone(),
                    message: format!(
                        "type name {:?} in {} ({}) collides with {} at {}",
                        reg.name, reg.what, reg.owner, first.owner, first.location
                    ),
                    fix: Some(
                        "use a distinct type name or reuse the existing shared type so nodes do not connect and reject each other's values"
                            .into(),
                    ),
                });
        }
        earlier.push(reg);
    }
    out
}

pub(crate) fn crate_label(dir: &Path) -> String {
    dir.file_name().and_then(|n| n.to_str()).unwrap_or("crate").to_string()
}

struct TableTypeVisitor<'a> {
    plugin: &'a str,
    file: &'a str,
    out: Vec<Finding>,
}

impl<'ast> Visit<'ast> for TableTypeVisitor<'_> {
    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        if is_cfg_test(&m.attrs) {
            return;
        }
        syn::visit::visit_item_mod(self, m);
    }
    fn visit_item_impl(&mut self, imp: &'ast syn::ItemImpl) {
        if is_cfg_test(&imp.attrs) {
            return;
        }
        if let Some((_, trait_path, _)) = &imp.trait_ {
            let trait_name = path_text(trait_path);
            let self_ty = match &*imp.self_ty {
                syn::Type::Path(p) => path_text(&p.path),
                _ => "?".into(),
            };
            if ends_with(&trait_name, "TableSource") {
                let at = trait_path
                    .segments
                    .last()
                    .map(|s| s.ident.span().start())
                    .unwrap_or_else(|| imp.impl_token.span.start());
                self.out.push(Finding {
                    rule: "WL558".into(),
                    severity: "warning".into(),
                    plugin: self.plugin.into(),
                    kind: None,
                    location: format!("{}:{}:{}", self.file, at.line, at.column + 1),
                    message: format!("second `TableSource` implementation `{self_ty}` outside weave-core"),
                    fix: Some(
                        "reuse `weave_core::table::Table` instead of defining another table type".into(),
                    ),
                });
            } else if ends_with(&trait_name, "Opaque") {
                for item in &imp.items {
                    if let syn::ImplItem::Fn(f) = item
                        && f.sig.ident == "type_name"
                        && let Some(name) = returned_string_lit(&f.block)
                        && name.eq_ignore_ascii_case("dataframe")
                    {
                        let at = f.sig.ident.span().start();
                        self.out.push(Finding {
                            rule: "WL558".into(),
                            severity: "warning".into(),
                            plugin: self.plugin.into(),
                            kind: None,
                            location: format!("{}:{}:{}", self.file, at.line, at.column + 1),
                            message: format!(
                                "second `DataFrame` opaque table type `{self_ty}` outside weave-core"
                            ),
                            fix: Some(
                                "reuse `weave_core::table::Table` instead of defining another table type"
                                    .into(),
                            ),
                        });
                    }
                }
            }
        }
        syn::visit::visit_item_impl(self, imp);
    }
}

/// WL558: flag a second table type (`impl TableSource` or `impl Opaque` with
/// type name `"DataFrame"`) outside `weave-core`.
pub(crate) fn check_second_table_type(
    crate_label: &str,
    files: &[(String, Vec<String>, syn::File)],
    plugin: &str,
    out: &mut Vec<Finding>,
) {
    if crate_label == "weave-core" {
        return;
    }
    for (path, _, file) in files {
        let mut v = TableTypeVisitor { plugin, file: path, out: Vec::new() };
        v.visit_file(file);
        out.extend(v.out);
    }
}
