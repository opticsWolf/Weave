// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Finding node kinds by name for the canvas's menus: the search a
//! right-click on the canvas offers and the filter of the menu a dropped
//! wire opens, as the Qt menus match (every term somewhere in the name,
//! tags, category or kind), ranked so names that start with the query come
//! first.

use serde_json::Value as J;

use crate::kind_label;

/// How well *query* matches a kind; `None` when some term is missing.
/// Lower is better: a name starting with the whole query, then a word of
/// the name starting with it, then a match anywhere.
pub fn score(query: &str, kind: &str, declaration: Option<&J>) -> Option<u32> {
    let query = query.trim().to_lowercase();
    let name = kind_label(kind, declaration).to_lowercase();
    if query.is_empty() {
        return Some(3);
    }
    let meta = declaration.map(|d| &d["meta"]);
    let field = |k: &str| meta.and_then(|m| m[k].as_str()).unwrap_or("").to_lowercase();
    let tags: Vec<String> = meta
        .and_then(|m| m["tags"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|t| t.as_str().map(str::to_lowercase))
        .collect();
    let haystack =
        format!("{name} {} {} {} {}", tags.join(" "), field("class"), field("subclass"), kind.to_lowercase());
    if !query.split_whitespace().all(|t| haystack.contains(t)) {
        return None;
    }
    Some(if name.starts_with(&query) {
        0
    } else if name.split_whitespace().any(|w| w.starts_with(&query)) {
        1
    } else {
        2
    })
}

/// A kind's place in menus: "Category > Subcategory", or "".
pub fn category(declaration: Option<&J>) -> String {
    let meta = declaration.map(|d| &d["meta"]);
    let part = |k: &str| meta.and_then(|m| m[k].as_str()).filter(|s| !s.is_empty()).map(str::to_string);
    match (part("class"), part("subclass")) {
        (Some(c), Some(s)) => format!("{c} > {s}"),
        (Some(c), None) => c,
        _ => String::new(),
    }
}

/// *items* (`(kind, extra)`) that match *query*, best first, then by name.
pub fn rank<T: Clone>(
    query: &str,
    items: &[(String, T)],
    declaration: impl Fn(&str) -> Option<J>,
) -> Vec<(String, T)> {
    let mut scored: Vec<(u32, String, (String, T))> = items
        .iter()
        .filter_map(|(kind, extra)| {
            let d = declaration(kind);
            let s = score(query, kind, d.as_ref())?;
            Some((s, kind_label(kind, d.as_ref()).to_lowercase(), (kind.clone(), extra.clone())))
        })
        .collect();
    scored.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    scored.into_iter().map(|(_, _, item)| item).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn decl(name: &str, class: &str, tags: &[&str]) -> J {
        json!({"meta": {"name": name, "class": class, "subclass": null, "tags": tags}})
    }

    #[test]
    fn every_term_must_match_and_name_prefixes_rank_first() {
        let decls = [
            ("weave.math.arithmetic", decl("Float Arithmetic", "Math", &["add", "multiply"])),
            ("weave.math.unary", decl("Unary Math", "Math", &[])),
            ("weave.core.constant", decl("Float Value", "Inputs", &["number"])),
        ];
        let find = |k: &str| decls.iter().find(|d| d.0 == k).map(|d| d.1.clone());
        let items: Vec<(String, ())> = decls.iter().map(|d| (d.0.to_string(), ())).collect();
        let kinds = |q: &str| rank(q, &items, find).into_iter().map(|i| i.0).collect::<Vec<_>>();
        assert_eq!(kinds("float"), ["weave.math.arithmetic", "weave.core.constant"]);
        assert_eq!(
            kinds("math"),
            ["weave.math.unary", "weave.math.arithmetic"],
            "a word of the name before the category"
        );
        assert_eq!(kinds("una"), ["weave.math.unary"]);
        assert_eq!(kinds("multiply float"), ["weave.math.arithmetic"], "tags count, every term must match");
        assert_eq!(kinds("nothing"), Vec::<String>::new());
        assert_eq!(kinds("").len(), 3);
        assert_eq!(category(Some(&decls[0].1)), "Math");
    }
}
