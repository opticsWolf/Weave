// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Crate-wide function, module, and `use`-alias index.
//!
//! Only `#[cfg(test)]` items are skipped. Other `#[cfg(...)]` attributes on
//! modules or functions are ignored so a function called by path resolves to
//! every conditional definition of that path.

use std::collections::{HashMap, HashSet};
use std::path::Path;

pub(crate) type UseMap = HashMap<String, Vec<String>>;

pub(crate) struct FnDef<'a> {
    pub(crate) id: usize,
    pub(crate) file: String,
    pub(crate) mod_path: Vec<String>,
    pub(crate) name: String,
    /// Present for inherent methods (`impl Type { fn name(...) }`).
    pub(crate) self_ty: Option<String>,
    pub(crate) sig: &'a syn::Signature,
    pub(crate) block: &'a syn::Block,
    pub(crate) uses: UseMap,
    pub(crate) ctx_names: HashSet<String>,
    pub(crate) returns_error_type: bool,
    pub(crate) returns_result: bool,
    pub(crate) returns_unit: bool,
}

pub(crate) struct FnIndex<'a> {
    pub(crate) fns: Vec<FnDef<'a>>,
    by_path: HashMap<Vec<String>, Vec<usize>>,
    by_file_name: HashMap<(String, String), Vec<usize>>,
}

pub(crate) fn is_cfg_test(attrs: &[syn::Attribute]) -> bool {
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

pub(crate) fn file_mod_path(src_root: &Path, file: &Path) -> Vec<String> {
    let Ok(rel) = file.strip_prefix(src_root) else {
        return file
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| *s != "lib" && *s != "main" && *s != "mod")
            .map(|s| vec![s.to_string()])
            .unwrap_or_default();
    };
    let mut parts: Vec<String> = Vec::new();
    let comps: Vec<&str> = rel.components().filter_map(|c| c.as_os_str().to_str()).collect();
    for (i, comp) in comps.iter().enumerate() {
        let is_last = i + 1 == comps.len();
        if is_last {
            let stem = comp.strip_suffix(".rs").unwrap_or(comp);
            if stem != "lib" && stem != "main" && stem != "mod" {
                parts.push(stem.to_string());
            }
        } else {
            parts.push((*comp).to_string());
        }
    }
    parts
}

fn collect_use_tree(prefix: &[String], tree: &syn::UseTree, mod_path: &[String], out: &mut UseMap) {
    match tree {
        syn::UseTree::Path(p) => {
            let mut next = prefix.to_vec();
            next.push(p.ident.to_string());
            collect_use_tree(&next, &p.tree, mod_path, out);
        }
        syn::UseTree::Name(n) => {
            if n.ident == "self" {
                if let Some(last) = prefix.last() {
                    let resolved = normalize_use_path(prefix, mod_path);
                    out.insert(last.clone(), resolved);
                }
                return;
            }
            let mut full = prefix.to_vec();
            full.push(n.ident.to_string());
            let resolved = normalize_use_path(&full, mod_path);
            out.insert(n.ident.to_string(), resolved);
        }
        syn::UseTree::Rename(r) => {
            let mut full = prefix.to_vec();
            if r.ident != "self" {
                full.push(r.ident.to_string());
            }
            let resolved = normalize_use_path(&full, mod_path);
            out.insert(r.rename.to_string(), resolved);
        }
        syn::UseTree::Group(g) => {
            for item in &g.items {
                collect_use_tree(prefix, item, mod_path, out);
            }
        }
        syn::UseTree::Glob(_) => {}
    }
}

fn normalize_use_path(segs: &[String], mod_path: &[String]) -> Vec<String> {
    let Some(first) = segs.first().map(String::as_str) else {
        return Vec::new();
    };
    match first {
        "crate" => segs[1..].to_vec(),
        "self" => {
            let mut out = mod_path.to_vec();
            out.extend(segs[1..].iter().cloned());
            out
        }
        "super" => {
            let mut out = mod_path.to_vec();
            let mut i = 0;
            while i < segs.len() && segs[i] == "super" {
                out.pop();
                i += 1;
            }
            out.extend(segs[i..].iter().cloned());
            out
        }
        _ => segs.to_vec(),
    }
}

pub(crate) fn collect_uses(items: &[syn::Item], mod_path: &[String], parent: &UseMap) -> UseMap {
    let mut out = parent.clone();
    for item in items {
        if let syn::Item::Use(u) = item
            && !is_cfg_test(&u.attrs)
        {
            collect_use_tree(&[], &u.tree, mod_path, &mut out);
        }
    }
    out
}

/// Determine context parameter names from a function signature's types
/// (matching `Context`, `Ctx`, or `*Cx`), with a fallback for compute entries
/// whose last `&mut` parameter holds the context under a custom type name.
pub(crate) fn context_param_names(sig: &syn::Signature, is_compute_entry: bool) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut typed_params: Vec<(String, bool)> = Vec::new();
    for arg in &sig.inputs {
        let syn::FnArg::Typed(pt) = arg else { continue };
        let Some(name) = simple_pat_ident(&pt.pat) else { continue };
        let (is_mut_ref, inner_ty) = match &*pt.ty {
            syn::Type::Reference(r) => (r.mutability.is_some(), &*r.elem),
            other => (false, other),
        };
        typed_params.push((name.clone(), is_mut_ref));
        if let syn::Type::Path(tp) = inner_ty
            && let Some(last) = tp.path.segments.last()
        {
            let id = last.ident.to_string();
            if id == "Context"
                || id == "Ctx"
                || id == "Cx"
                || id.ends_with("Context")
                || id.ends_with("Ctx")
                || id.ends_with("Cx")
            {
                names.insert(name);
            }
        }
    }
    if names.is_empty()
        && is_compute_entry
        && typed_params.len() >= 2
        && let Some((last_name, true)) = typed_params.last()
    {
        names.insert(last_name.clone());
    }
    names
}

pub(crate) fn returns_error_type(sig: &syn::Signature) -> bool {
    let syn::ReturnType::Type(_, ty) = &sig.output else { return false };
    let syn::Type::Path(p) = &**ty else { return false };
    p.path.segments.last().is_some_and(|s| s.ident == "KernelError" || s.ident == "Error")
}

pub(crate) fn returns_result(sig: &syn::Signature) -> bool {
    let syn::ReturnType::Type(_, ty) = &sig.output else { return false };
    let syn::Type::Path(p) = &**ty else { return false };
    p.path.segments.last().is_some_and(|s| s.ident == "Result")
}

pub(crate) fn returns_unit(sig: &syn::Signature) -> bool {
    match &sig.output {
        syn::ReturnType::Default => true,
        syn::ReturnType::Type(_, ty) => matches!(&**ty, syn::Type::Tuple(t) if t.elems.is_empty()),
    }
}

pub(crate) fn param_names(sig: &syn::Signature) -> Vec<Option<String>> {
    sig.inputs
        .iter()
        .map(|arg| match arg {
            syn::FnArg::Receiver(_) => None,
            syn::FnArg::Typed(pt) => simple_pat_ident(&pt.pat),
        })
        .collect()
}

pub(crate) fn simple_pat_ident(pat: &syn::Pat) -> Option<String> {
    match pat {
        syn::Pat::Ident(id) => Some(id.ident.to_string()),
        syn::Pat::Type(t) => simple_pat_ident(&t.pat),
        syn::Pat::Reference(r) => simple_pat_ident(&r.pat),
        syn::Pat::Paren(p) => simple_pat_ident(&p.pat),
        _ => None,
    }
}

impl<'a> FnIndex<'a> {
    pub(crate) fn build(files: &'a [(String, Vec<String>, syn::File)]) -> Self {
        let mut idx = FnIndex { fns: Vec::new(), by_path: HashMap::new(), by_file_name: HashMap::new() };
        let empty = UseMap::new();
        for (path, mod_path, file) in files {
            idx.walk_items(path, mod_path, &file.items, &empty);
        }
        idx
    }

    fn push_fn(
        &mut self,
        file: &str,
        mod_path: &[String],
        self_ty: Option<String>,
        sig: &'a syn::Signature,
        block: &'a syn::Block,
        uses: &UseMap,
    ) {
        let id = self.fns.len();
        let name = sig.ident.to_string();
        let mut full = mod_path.to_vec();
        if let Some(ty) = &self_ty {
            full.push(ty.clone());
        }
        full.push(name.clone());
        self.by_path.entry(full).or_default().push(id);
        if self_ty.is_none() {
            self.by_file_name.entry((file.to_string(), name.clone())).or_default().push(id);
        }
        self.fns.push(FnDef {
            id,
            file: file.to_string(),
            mod_path: mod_path.to_vec(),
            name,
            self_ty,
            sig,
            block,
            uses: uses.clone(),
            ctx_names: context_param_names(sig, false),
            returns_error_type: returns_error_type(sig),
            returns_result: returns_result(sig),
            returns_unit: returns_unit(sig),
        });
    }

    fn walk_items(&mut self, file: &str, mod_path: &[String], items: &'a [syn::Item], parent_uses: &UseMap) {
        let uses = collect_uses(items, mod_path, parent_uses);
        for item in items {
            match item {
                syn::Item::Mod(m) if !is_cfg_test(&m.attrs) => {
                    if let Some((_, inner)) = &m.content {
                        let mut child = mod_path.to_vec();
                        child.push(m.ident.to_string());
                        self.walk_items(file, &child, inner, &uses);
                    }
                }
                syn::Item::Fn(f) if !is_cfg_test(&f.attrs) => {
                    self.push_fn(file, mod_path, None, &f.sig, &f.block, &uses);
                }
                syn::Item::Impl(imp) if imp.trait_.is_none() && !is_cfg_test(&imp.attrs) => {
                    let ty = match &*imp.self_ty {
                        syn::Type::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()),
                        _ => None,
                    };
                    if let Some(ty) = ty {
                        for it in &imp.items {
                            if let syn::ImplItem::Fn(f) = it
                                && !is_cfg_test(&f.attrs)
                            {
                                self.push_fn(file, mod_path, Some(ty.clone()), &f.sig, &f.block, &uses);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Resolve a call path from a caller inside `(caller_file, caller_mod_path, caller_uses)`.
    /// Returns all matching definitions (multiple if behind distinct `#[cfg(...)]` attributes).
    pub(crate) fn resolve(
        &self,
        raw_segs: &[String],
        caller_file: &str,
        caller_mod_path: &[String],
        caller_uses: &UseMap,
        caller_self_ty: Option<&str>,
    ) -> Vec<&FnDef<'a>> {
        if raw_segs.is_empty() {
            return Vec::new();
        }
        let mut ids: Vec<usize> = Vec::new();
        let add = |ids: &mut Vec<usize>, key: &[String]| {
            if let Some(list) = self.by_path.get(key) {
                for &id in list {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
            }
        };

        let first = raw_segs[0].as_str();
        if first == "crate" {
            add(&mut ids, &raw_segs[1..]);
        } else if first == "self" {
            let mut key = caller_mod_path.to_vec();
            key.extend(raw_segs[1..].iter().cloned());
            add(&mut ids, &key);
        } else if first == "super" {
            let mut key = caller_mod_path.to_vec();
            let mut i = 0;
            while i < raw_segs.len() && raw_segs[i] == "super" {
                key.pop();
                i += 1;
            }
            key.extend(raw_segs[i..].iter().cloned());
            add(&mut ids, &key);
        } else if first == "Self" {
            if let Some(ty) = caller_self_ty
                && raw_segs.len() >= 2
            {
                let mut key = caller_mod_path.to_vec();
                key.push(ty.to_string());
                key.extend(raw_segs[1..].iter().cloned());
                add(&mut ids, &key);
            }
        } else {
            // 1. Relative to current module (e.g. `native::compute` or bare `helper`).
            let mut rel = caller_mod_path.to_vec();
            rel.extend(raw_segs.iter().cloned());
            add(&mut ids, &rel);

            // 2. Through an in-scope `use` alias.
            if let Some(target) = caller_uses.get(first) {
                let mut key = target.clone();
                key.extend(raw_segs[1..].iter().cloned());
                add(&mut ids, &key);
                // Also try prefixed with caller_mod_path in case of relative `use sub::f;`.
                if !caller_mod_path.is_empty() {
                    let mut rel_use = caller_mod_path.to_vec();
                    rel_use.extend(key);
                    add(&mut ids, &rel_use);
                }
            }

            // 3. Qualified path from crate root (e.g. `helpers::run`).
            if ids.is_empty() && raw_segs.len() >= 2 {
                add(&mut ids, raw_segs);
            }

            // 4. Same-file fallback for single-segment calls inside nested inline modules
            // (e.g. `#[cfg(...)] mod inner` calling a helper in the same file).
            if ids.is_empty()
                && raw_segs.len() == 1
                && let Some(list) = self.by_file_name.get(&(caller_file.to_string(), first.to_string()))
            {
                for &id in list {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
            }
        }

        ids.into_iter().map(|id| &self.fns[id]).collect()
    }
}

pub(crate) fn path_segments(p: &syn::Path) -> Vec<String> {
    p.segments.iter().map(|s| s.ident.to_string()).collect()
}
