// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Bundled declaration style rules (tier 1), enabled behind `--classes`.
//!
//! These rules check Weave's own bundled conventions and do not run on
//! plugins, which choose their own icons, labels, and naming.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use weave_core::declaration::{Declaration, OptionDecl};

use crate::{Finding, Options, Severity};

fn push(
    out: &mut Vec<Finding>,
    decl: &Declaration,
    opts: &Options,
    rule: &str,
    location: impl Into<String>,
    message: impl Into<String>,
    fix: impl Into<String>,
) {
    out.push(Finding {
        rule: rule.into(),
        severity: Severity::Warning,
        plugin: opts.plugin.clone(),
        kind: decl.kind.clone(),
        location: location.into(),
        message: message.into(),
        fix: Some(fix.into()),
    });
}

fn find_icons_dir() -> Option<PathBuf> {
    let start = std::env::current_dir().ok()?;
    let mut dir: Option<&Path> = Some(&start);
    for _ in 0..5 {
        let cur = dir?;
        let candidate = cur.join("weave").join("resources").join("node_icons");
        if candidate.is_dir() {
            return Some(candidate);
        }
        dir = cur.parent();
    }
    None
}

fn read_icon_stems(dir: &Path) -> Option<HashSet<String>> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut stems = HashSet::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"))
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        {
            stems.insert(stem.to_string());
        }
    }
    Some(stems)
}

fn default_icon_stems() -> Option<&'static HashSet<String>> {
    static CACHE: OnceLock<Option<HashSet<String>>> = OnceLock::new();
    CACHE.get_or_init(|| find_icons_dir().and_then(|d| read_icon_stems(&d))).as_ref()
}

/// WL155: `meta.icon` must match an `<icon>.svg` file in `weave/resources/node_icons`.
pub(crate) fn check_icon(decl: &Declaration, opts: &Options, out: &mut Vec<Finding>) {
    let Some(raw) = decl.meta.icon.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    if raw.starts_with(":/") {
        return;
    }
    let stem = raw.strip_suffix(".svg").unwrap_or(raw);
    let owned;
    let stems = match &opts.icons_dir {
        Some(dir) => {
            owned = read_icon_stems(dir);
            owned.as_ref()
        }
        None => default_icon_stems(),
    };
    let Some(stems) = stems else {
        return;
    };
    if !stems.contains(stem) {
        push(
            out,
            decl,
            opts,
            "WL155",
            "meta.icon",
            format!("icon {raw:?} has no matching {stem}.svg in weave/resources/node_icons"),
            "use an existing icon stem from weave/resources/node_icons or add the SVG file",
        );
    }
}

/// WL171: a bundled declaration must record `state.signature`.
pub(crate) fn check_state_signature(decl: &Declaration, opts: &Options, out: &mut Vec<Finding>) {
    if decl.state.signature.trim().is_empty() {
        let actual = decl.signature();
        push(
            out,
            decl,
            opts,
            "WL171",
            "state.signature",
            "bundled declaration has no state.signature",
            format!("set state.signature to \"{actual}\" (or emit the declaration again)"),
        );
    }
}

/// Strip backtick-delimited inline code spans so identifier references in code
/// formatting (like `` `DataFrame` `` or `` `int` ``) are left alone.
fn strip_code_spans(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_code = false;
    for ch in text.chars() {
        if ch == '`' {
            in_code = !in_code;
            out.push(' ');
        } else if !in_code {
            out.push(ch);
        } else {
            out.push(' ');
        }
    }
    out
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

const TYPE_ID_NAMES: &[(&str, &str)] = &[
    ("dataframe", "Table"),
    ("generic", "Any"),
    ("ndarray", "Array"),
    ("int", "Integer"),
];

fn find_type_id_in_prose(text: &str) -> Option<(&'static str, &'static str, String)> {
    let cleaned = strip_code_spans(text);
    let lower = cleaned.to_ascii_lowercase();
    for &(needle, display_name) in TYPE_ID_NAMES {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(needle) {
            let abs = from + pos;
            let end = abs + needle.len();
            let before_ok = abs == 0 || !lower[..abs].chars().next_back().is_some_and(is_ident_char);
            let after_ok = end == lower.len() || !lower[end..].chars().next().is_some_and(is_ident_char);
            if before_ok && after_ok {
                // "Generic Display" is the agreed display name of GenericDisplay.
                if needle == "generic" && lower[end..].starts_with(" display") {
                    from = end;
                    continue;
                }
                let matched = cleaned[abs..end].to_string();
                return Some((needle, display_name, matched));
            }
            from = end;
        }
    }
    None
}

fn check_prose_type_id(
    decl: &Declaration,
    opts: &Options,
    loc: &str,
    text: &str,
    out: &mut Vec<Finding>,
) {
    if let Some((_, display_name, matched)) = find_type_id_in_prose(text) {
        push(
            out,
            decl,
            opts,
            "WL156",
            loc,
            format!("{loc} uses type identifier {matched:?} instead of display name {display_name:?}"),
            format!("write {display_name:?}, or wrap {matched:?} in backticks if naming the identifier"),
        );
    }
}

fn check_option_type_ids(
    decl: &Declaration,
    opts: &Options,
    ctrl_idx: usize,
    prefix: &str,
    options: &[OptionDecl],
    out: &mut Vec<Finding>,
) {
    for (j, opt) in options.iter().enumerate() {
        let base = format!("controls[{ctrl_idx}].options{prefix}[{j}]");
        check_prose_type_id(decl, opts, &format!("{base}.label"), &opt.label, out);
        if let Some(doc) = opt.doc.as_deref() {
            check_prose_type_id(decl, opts, &format!("{base}.doc"), doc, out);
        }
        if !opt.children.is_empty() {
            check_option_type_ids(
                decl,
                opts,
                ctrl_idx,
                &format!("{prefix}[{j}].children"),
                &opt.children,
                out,
            );
        }
    }
}

/// WL156: user-facing texts use a type's display name (Table, Any, Array,
/// Integer) instead of its identifier (DataFrame, Generic, ndarray, int)
/// outside backtick code spans.
pub(crate) fn check_type_names(decl: &Declaration, opts: &Options, out: &mut Vec<Finding>) {
    for (field, val) in [
        ("meta.name", decl.meta.name.as_deref()),
        ("meta.summary", decl.meta.summary.as_deref()),
        ("meta.description", decl.meta.description.as_deref()),
    ] {
        if let Some(text) = val {
            check_prose_type_id(decl, opts, field, text, out);
        }
    }
    for (side, ports) in [("inputs", &decl.inputs), ("outputs", &decl.outputs)] {
        for (i, p) in ports.iter().enumerate() {
            check_prose_type_id(decl, opts, &format!("{side}[{i}].description"), &p.description, out);
        }
    }
    for (i, c) in decl.controls.iter().enumerate() {
        for (field, val) in [
            ("label", c.label.as_deref()),
            ("text", c.text.as_deref()),
            ("description", c.description.as_deref()),
            ("placeholder", c.placeholder.as_deref()),
            ("suffix", c.suffix.as_deref()),
        ] {
            if let Some(text) = val {
                check_prose_type_id(decl, opts, &format!("controls[{i}].{field}"), text, out);
            }
        }
        if let Some(options) = &c.options {
            check_option_type_ids(decl, opts, i, "", options, out);
        }
    }
    for (i, ex) in decl.examples.iter().enumerate() {
        if let Some(title) = ex.get("title").and_then(serde_json::Value::as_str) {
            check_prose_type_id(decl, opts, &format!("examples[{i}].title"), title, out);
        }
    }
}

/// Run all bundled style checks enabled behind `--classes`.
pub(crate) fn check(decl: &Declaration, opts: &Options, out: &mut Vec<Finding>) {
    check_icon(decl, opts, out);
    check_state_signature(decl, opts, out);
    check_type_names(decl, opts, out);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{lint, parse_classes};
    use serde_json::json;
    use weave_core::declaration::{FORMAT, Meta, StateDecl};

    fn opts_with_icons(dir: PathBuf) -> Options {
        Options {
            classes: Some(parse_classes(&json!({"classes": {"Test": ["Group"]}})).unwrap()),
            icons_dir: Some(dir),
            ..Default::default()
        }
    }

    fn base_decl(icon: Option<&str>) -> Declaration {
        let mut d = Declaration {
            format: FORMAT.into(),
            kind: "Sample".into(),
            meta: Meta {
                name: Some("Sample".into()),
                class: Some("Test".into()),
                subclass: Some("Group".into()),
                description: Some("A sample node.".into()),
                icon: icon.map(str::to_string),
                ..Default::default()
            },
            state: StateDecl { api: 1, signature: String::new() },
            ..Default::default()
        };
        d.state.signature = d.signature();
        d
    }

    #[test]
    fn wl155_flags_missing_icon_and_allows_existing_or_resource_icon() {
        let dir = std::env::temp_dir().join(format!("weave-lint-icons-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("chart-line.svg"), "<svg/>").unwrap();
        let opts = opts_with_icons(dir.clone());

        // Missing icon -> WL155 warning.
        let bad = lint(&base_decl(Some("no-such-icon")), &opts);
        assert!(bad.iter().any(|f| f.rule == "WL155" && f.severity == Severity::Warning), "{bad:#?}");

        // Existing icon -> clean (with or without .svg suffix).
        assert!(lint(&base_decl(Some("chart-line")), &opts).iter().all(|f| f.rule != "WL155"));
        assert!(lint(&base_decl(Some("chart-line.svg")), &opts).iter().all(|f| f.rule != "WL155"));

        // Resource path or unset icon -> clean.
        assert!(lint(&base_decl(Some(":/icons/custom.svg")), &opts).iter().all(|f| f.rule != "WL155"));
        assert!(lint(&base_decl(None), &opts).iter().all(|f| f.rule != "WL155"));

        // Off without --classes.
        let plugin_opts = Options { icons_dir: Some(dir.clone()), ..Default::default() };
        assert!(lint(&base_decl(Some("no-such-icon")), &plugin_opts).iter().all(|f| f.rule != "WL155"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wl171_flags_missing_state_signature_for_bundled_only() {
        let mut d = base_decl(None);
        d.state.signature.clear();
        let bundled =
            Options { classes: Some(parse_classes(&json!({"classes": {"Test": ["Group"]}})).unwrap()), ..Default::default() };
        let bad = lint(&d, &bundled);
        assert!(bad.iter().any(|f| f.rule == "WL171" && f.severity == Severity::Warning), "{bad:#?}");
        assert!(bad.iter().find(|f| f.rule == "WL171").unwrap().fix.as_deref().unwrap().contains(&d.signature()));

        // Off for plugins (without --classes).
        assert!(lint(&d, &Options::default()).iter().all(|f| f.rule != "WL171"));

        // Present signature -> clean.
        d.state.signature = d.signature();
        assert!(lint(&d, &bundled).iter().all(|f| f.rule != "WL171"));
    }

    #[test]
    fn wl156_flags_type_identifiers_outside_code_spans_only() {
        let bundled =
            Options { classes: Some(parse_classes(&json!({"classes": {"Test": ["Group"]}})).unwrap()), ..Default::default() };

        let mut bad = base_decl(None);
        bad.meta.description = Some("Reads a DataFrame and returns an ndarray or int.".into());
        bad.examples = vec![json!({"title": "Accepts Generic values"})];
        bad.state.signature = bad.signature();
        let found: Vec<_> = lint(&bad, &bundled).into_iter().filter(|f| f.rule == "WL156").collect();
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(found[0].message.contains("Table"), "{found:?}");
        assert!(found[1].message.contains("Any"), "{found:?}");

        // Backtick code formatting, friendly names, prose "float", and "Generic Display" are fine.
        let mut good = base_decl(None);
        good.meta.name = Some("Generic Display".into());
        good.meta.description = Some(
            "Reads a Table (port type `DataFrame`) and returns an Array (`ndarray`), Integer (`int`), or float."
                .into(),
        );
        good.state.signature = good.signature();
        assert!(lint(&good, &bundled).iter().all(|f| f.rule != "WL156"));

        // Off for plugins.
        assert!(lint(&bad, &Options::default()).iter().all(|f| f.rule != "WL156"));
    }
}
