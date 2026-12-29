// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Extract node implementations written inside `macro_rules!` bodies.
//!
//! Replaces `$name` meta-variables with placeholder identifiers and parses what
//! is valid Rust; arms that do not parse are skipped silently. Concrete macro
//! invocations supply the kind name (when a string literal argument exists)
//! and function paths passed as arguments (such as Craie's `$run`).

use std::collections::{HashMap, HashSet};

use proc_macro2::{Delimiter, Group, Ident, Span, TokenStream, TokenTree};
use syn::visit::Visit;

use crate::index::is_cfg_test;
use crate::{TraitFlavor, ends_with, path_text};

#[derive(Clone, Debug)]
pub(crate) struct MacroNodeSite {
    pub(crate) macro_name: String,
    pub(crate) file: String,
    pub(crate) mod_path: Vec<String>,
    pub(crate) kind_label: String,
    /// Functions passed directly as macro arguments (e.g., `run_project`).
    pub(crate) called_fns: Vec<Vec<String>>,
    /// Closures written directly as macro arguments (e.g., `|ctx| { ... }`).
    pub(crate) closures: Vec<syn::ExprClosure>,
    /// Parsed `impl` block with `$vars` replaced by placeholder idents.
    pub(crate) flavor: TraitFlavor,
    pub(crate) hook: bool,
    pub(crate) compute_fn: syn::ImplItemFn,
    /// Number of unique registered kinds found from invocations of this macro.
    pub(crate) kinds: Vec<String>,
}

struct MacroArmInfo {
    macro_name: String,
    file: String,
    mod_path: Vec<String>,
    params: Vec<(String, String)>, // (name, fragment)
    impl_items: Vec<(TraitFlavor, String, syn::ImplItemFn)>,
}

fn parse_macro_params(tokens: TokenStream) -> Vec<(String, String)> {
    let mut params = Vec::new();
    let mut iter = tokens.into_iter().peekable();
    while let Some(tt) = iter.next() {
        if let TokenTree::Punct(p) = &tt
            && p.as_char() == '$'
            && let Some(TokenTree::Ident(name)) = iter.next()
            && let Some(TokenTree::Punct(colon)) = iter.peek()
            && colon.as_char() == ':'
        {
            iter.next();
            if let Some(TokenTree::Ident(frag)) = iter.next() {
                params.push((name.to_string(), frag.to_string()));
            }
        }
    }
    params
}

fn replace_metavars(tokens: TokenStream, params: &[(String, String)], span_fallback: Span) -> TokenStream {
    let mut out = Vec::new();
    let mut iter = tokens.into_iter().peekable();
    while let Some(tt) = iter.next() {
        match tt {
            TokenTree::Punct(p) if p.as_char() == '$' => {
                if let Some(TokenTree::Ident(name)) = iter.peek().cloned() {
                    let s = name.to_string();
                    if s == "crate" {
                        iter.next();
                        out.push(TokenTree::Ident(Ident::new("crate", name.span())));
                        continue;
                    }
                    if let Some((_, frag)) = params.iter().find(|(n, _)| n == &s) {
                        iter.next();
                        let ident = Ident::new(&format!("__wl_arg_{s}"), name.span());
                        let _ = frag;
                        out.push(TokenTree::Ident(ident));
                        continue;
                    }
                    iter.next();
                    out.push(TokenTree::Ident(Ident::new(&format!("__wl_var_{s}"), span_fallback)));
                    continue;
                }
                out.push(TokenTree::Punct(p));
            }
            TokenTree::Group(g) => {
                let inner = replace_metavars(g.stream(), params, g.span());
                let mut new_group = Group::new(g.delimiter(), inner);
                new_group.set_span(g.span());
                out.push(TokenTree::Group(new_group));
            }
            other => out.push(other),
        }
    }
    out.into_iter().collect()
}

fn parse_macro_rules_arms(mac: &syn::Macro) -> Vec<(Vec<(String, String)>, TokenStream)> {
    let mut arms = Vec::new();
    let mut iter = mac.tokens.clone().into_iter().peekable();
    while let Some(pat_tt) = iter.next() {
        let TokenTree::Group(pat_group) = pat_tt else { continue };
        let params = parse_macro_params(pat_group.stream());
        // Expect `=>`
        let Some(TokenTree::Punct(eq)) = iter.next() else { break };
        if eq.as_char() != '=' {
            break;
        }
        let Some(TokenTree::Punct(gt)) = iter.next() else { break };
        if gt.as_char() != '>' {
            break;
        }
        let Some(TokenTree::Group(body_group)) = iter.next() else { break };
        if matches!(body_group.delimiter(), Delimiter::Brace | Delimiter::Parenthesis | Delimiter::Bracket) {
            arms.push((params, body_group.stream()));
        }
        if let Some(TokenTree::Punct(semi)) = iter.peek()
            && semi.as_char() == ';'
        {
            iter.next();
        }
    }
    arms
}

fn classify_impl(
    trait_name: &str,
    extra_traits: &[String],
) -> Option<(TraitFlavor, &'static [&'static str])> {
    if ends_with(trait_name, "Compute") {
        Some((TraitFlavor::Sdk, &["compute"]))
    } else if ends_with(trait_name, "DynamicNode") || ends_with(trait_name, "Node") {
        Some((TraitFlavor::Sdk, crate::SDK_HOOKS))
    } else if ends_with(trait_name, "Kernel") {
        Some((TraitFlavor::Core, &["compute"]))
    } else if ends_with(trait_name, "Hooks") {
        Some((TraitFlavor::Core, crate::KERNEL_HOOKS))
    } else if extra_traits.iter().any(|t| ends_with(trait_name, t)) {
        Some((TraitFlavor::Core, &["compute"]))
    } else {
        None
    }
}

struct MacroCallCollector<'a> {
    known_macros: &'a HashSet<String>,
    calls: &'a mut HashMap<String, Vec<TokenStream>>,
}

impl<'ast> Visit<'ast> for MacroCallCollector<'_> {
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
        if let Some(last) = m.path.segments.last() {
            let name = last.ident.to_string();
            if name != "macro_rules" && self.known_macros.contains(&name) {
                self.calls.entry(name).or_default().push(m.tokens.clone());
            }
        }
        syn::visit::visit_macro(self, m);
    }
}

fn split_top_level_args(tokens: TokenStream) -> Vec<TokenStream> {
    let mut args = Vec::new();
    let mut current = Vec::new();
    for tt in tokens {
        if let TokenTree::Punct(p) = &tt
            && p.as_char() == ','
        {
            args.push(current.drain(..).collect());
        } else {
            current.push(tt);
        }
    }
    if !current.is_empty() {
        args.push(current.into_iter().collect());
    }
    args
}

fn arg_as_str_lit(ts: &TokenStream) -> Option<String> {
    let mut iter = ts.clone().into_iter();
    let first = iter.next()?;
    if iter.next().is_some() {
        return None;
    }
    syn::parse2::<syn::LitStr>(TokenStream::from(first)).ok().map(|s| s.value())
}

fn arg_as_fn_path(ts: &TokenStream) -> Option<Vec<String>> {
    let expr: syn::Expr = syn::parse2(ts.clone()).ok()?;
    let syn::Expr::Path(p) = expr else { return None };
    let segs: Vec<String> = p.path.segments.iter().map(|s| s.ident.to_string()).collect();
    if segs.is_empty() || matches!(segs[0].as_str(), "true" | "false") {
        return None;
    }
    // Skip CamelCase type names like `ProjectNode` when collecting function args.
    if segs.len() == 1 && segs[0].chars().next().is_some_and(char::is_uppercase) {
        return None;
    }
    Some(segs)
}

fn collect_closures_in_ts(ts: &TokenStream, out: &mut Vec<syn::ExprClosure>) {
    let Ok(expr) = syn::parse2::<syn::Expr>(ts.clone()) else { return };
    struct Finder<'a>(&'a mut Vec<syn::ExprClosure>);
    impl<'ast> Visit<'ast> for Finder<'_> {
        fn visit_expr_closure(&mut self, cl: &'ast syn::ExprClosure) {
            self.0.push(cl.clone());
            syn::visit::visit_expr_closure(self, cl);
        }
    }
    Finder(out).visit_expr(&expr);
}

/// Find node impls inside `macro_rules!` bodies and pair them with their
/// macro invocations across *files*.
pub(crate) fn collect_macro_nodes(
    files: &[(String, Vec<String>, syn::File)],
    extra_traits: &[String],
) -> Vec<MacroNodeSite> {
    let mut defs: Vec<MacroArmInfo> = Vec::new();
    let mut known: HashSet<String> = HashSet::new();

    fn walk_defs(
        file: &str,
        mod_path: &[String],
        items: &[syn::Item],
        extra_traits: &[String],
        defs: &mut Vec<MacroArmInfo>,
        known: &mut HashSet<String>,
    ) {
        for item in items {
            match item {
                syn::Item::Mod(m) if !is_cfg_test(&m.attrs) => {
                    if let Some((_, inner)) = &m.content {
                        let mut child = mod_path.to_vec();
                        child.push(m.ident.to_string());
                        walk_defs(file, &child, inner, extra_traits, defs, known);
                    }
                }
                syn::Item::Macro(m) if !is_cfg_test(&m.attrs) && m.mac.path.is_ident("macro_rules") => {
                    let Some(macro_ident) = &m.ident else { continue };
                    let macro_name = macro_ident.to_string();
                    for (params, body) in parse_macro_rules_arms(&m.mac) {
                        let replaced = replace_metavars(body, &params, macro_ident.span());
                        let Ok(parsed) = syn::parse2::<syn::File>(replaced) else {
                            // Unparseable macro bodies are skipped silently.
                            continue;
                        };
                        let mut impl_items = Vec::new();
                        for sub in parsed.items {
                            if let syn::Item::Impl(imp) = sub
                                && let Some((_, trait_path, _)) = &imp.trait_
                            {
                                let trait_name = path_text(trait_path);
                                let Some((flavor, checked)) = classify_impl(&trait_name, extra_traits) else {
                                    continue;
                                };
                                for member in imp.items {
                                    if let syn::ImplItem::Fn(f) = member {
                                        let name = f.sig.ident.to_string();
                                        if checked.contains(&name.as_str()) {
                                            impl_items.push((flavor, name, f));
                                        }
                                    }
                                }
                            }
                        }
                        if !impl_items.is_empty() {
                            known.insert(macro_name.clone());
                            defs.push(MacroArmInfo {
                                macro_name: macro_name.clone(),
                                file: file.to_string(),
                                mod_path: mod_path.to_vec(),
                                params,
                                impl_items,
                            });
                        }
                    }
                }
                _ => {}
            }
        }
    }

    for (path, mod_path, file) in files {
        walk_defs(path, mod_path, &file.items, extra_traits, &mut defs, &mut known);
    }

    if defs.is_empty() {
        return Vec::new();
    }

    let mut calls: HashMap<String, Vec<TokenStream>> = HashMap::new();
    for (_, _, file) in files {
        MacroCallCollector { known_macros: &known, calls: &mut calls }.visit_file(file);
    }

    let mut sites = Vec::new();
    for def in defs {
        let invs = calls.get(&def.macro_name);
        let mut kinds = Vec::new();
        let mut called_fns = Vec::new();
        let mut closures = Vec::new();
        if let Some(invs) = invs {
            for inv in invs {
                let args = split_top_level_args(inv.clone());
                // Prefer a parameter named `$kind` when it is a string literal,
                // otherwise the first non-`.json` string literal argument.
                let mut kind = None;
                if let Some(pos) = def.params.iter().position(|(n, _)| n == "kind")
                    && let Some(arg) = args.get(pos)
                {
                    kind = arg_as_str_lit(arg);
                }
                if kind.is_none() {
                    kind = args
                        .iter()
                        .filter_map(arg_as_str_lit)
                        .find(|s| !s.ends_with(".json"))
                        .or_else(|| args.iter().find_map(arg_as_str_lit));
                }
                if let Some(k) = kind
                    && !kinds.contains(&k)
                {
                    kinds.push(k);
                }
                for (i, arg) in args.iter().enumerate() {
                    if let Some((_, frag)) = def.params.get(i)
                        && matches!(frag.as_str(), "ident" | "literal")
                    {
                        continue;
                    }
                    if let Some(path) = arg_as_fn_path(arg)
                        && !called_fns.contains(&path)
                    {
                        called_fns.push(path);
                    }
                    collect_closures_in_ts(arg, &mut closures);
                }
            }
        }
        let kind_label =
            if kinds.is_empty() { def.macro_name.clone() } else { format!("{}!", def.macro_name) };
        for (flavor, fn_name, compute_fn) in def.impl_items {
            sites.push(MacroNodeSite {
                macro_name: def.macro_name.clone(),
                file: def.file.clone(),
                mod_path: def.mod_path.clone(),
                kind_label: kind_label.clone(),
                called_fns: called_fns.clone(),
                closures: closures.clone(),
                flavor,
                hook: fn_name != "compute",
                compute_fn,
                kinds: kinds.clone(),
            });
        }
    }

    sites
}
