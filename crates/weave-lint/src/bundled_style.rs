// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Bundled declaration style rules (tier 1), enabled behind `--classes`.
//!
//! These rules check Weave's own bundled conventions and do not run on
//! plugins, which choose their own icons, labels, and naming.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use weave_core::declaration::{Declaration, OptionDecl, PortDecl};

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

const TYPE_ID_NAMES: &[(&str, &str)] =
    &[("dataframe", "Table"), ("generic", "Any"), ("ndarray", "Array"), ("int", "Integer")];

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

fn check_prose_type_id(decl: &Declaration, opts: &Options, loc: &str, text: &str, out: &mut Vec<Finding>) {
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

fn is_y_before_x_pair(first: &str, second: &str) -> bool {
    let a = first.to_ascii_lowercase();
    let b = second.to_ascii_lowercase();
    if a == "y" && b == "x" {
        return true;
    }
    if let Some(rest) = a.strip_prefix("y_")
        && b == format!("x_{rest}")
    {
        return true;
    }
    if let Some(stem) = a.strip_suffix("_y")
        && b == format!("{stem}_x")
    {
        return true;
    }
    false
}

/// WL157: in a node's inputs, `x` comes before `y`.
pub(crate) fn check_xy_order(decl: &Declaration, opts: &Options, out: &mut Vec<Finding>) {
    let check_ports = |ports: &[PortDecl], out: &mut Vec<Finding>| {
        for (i, p) in ports.iter().enumerate() {
            for q in &ports[i + 1..] {
                if is_y_before_x_pair(&p.name, &q.name) {
                    push(
                        out,
                        decl,
                        opts,
                        "WL157",
                        format!("inputs[{i}] ({})", p.name),
                        format!("input {:?} appears before {:?}", p.name, q.name),
                        format!("put {:?} before {:?}", q.name, p.name),
                    );
                }
            }
        }
    };
    check_ports(&decl.inputs, out);
}

fn names_one_based_label(stem: &str, text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let stem_lower = stem.to_ascii_lowercase().replace('_', " ");
    let needle = format!("{stem_lower} 1");
    let mut from = 0;
    while let Some(pos) = lower[from..].find(&needle) {
        let abs = from + pos;
        let end = abs + needle.len();
        let before_ok = abs == 0 || !lower[..abs].chars().next_back().is_some_and(is_ident_char);
        let after_ok =
            end == lower.len() || !lower[end..].chars().next().is_some_and(|c| c.is_ascii_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        from = end;
    }
    false
}

/// WL158: numbered input names counting from 0 beside labels/descriptions counting from 1.
pub(crate) fn check_port_numbering(decl: &Declaration, opts: &Options, out: &mut Vec<Finding>) {
    let empty = serde_json::Map::new();
    let active =
        if decl.structure.dynamic { crate::examples::active_declaration(decl, &empty).ok() } else { None };
    let eff = active.as_ref().unwrap_or(decl);
    for (i, p) in eff.inputs.iter().enumerate() {
        let Some(stem) = p.name.strip_suffix("_0") else { continue };
        if stem.is_empty() {
            continue;
        }
        let desc_mismatch = names_one_based_label(stem, &p.description);
        let ctrl_mismatch = eff.controls.iter().any(|c| {
            c.name.as_deref() == Some(p.name.as_str())
                && c.label.as_deref().is_some_and(|lbl| names_one_based_label(stem, lbl))
        });
        if desc_mismatch || ctrl_mismatch {
            push(
                out,
                decl,
                opts,
                "WL158",
                format!("inputs[{i}] ({})", p.name),
                format!("input {:?} counts from 0 while its text counts from 1", p.name),
                format!("number the port from 1 (\"{stem}_1\") or update its label/description to match 0"),
            );
        }
    }
}

/// WL159: a checkbox (`bool` control) must not repeat the same words in both
/// `label` and `text`.
pub(crate) fn check_checkbox_duplicate(decl: &Declaration, opts: &Options, out: &mut Vec<Finding>) {
    for (i, c) in decl.controls.iter().enumerate() {
        if c.kind != "bool" {
            continue;
        }
        let label = c.label.as_deref().map(str::trim).unwrap_or("");
        let text = c.text.as_deref().map(str::trim).unwrap_or("");
        if !label.is_empty() && !text.is_empty() && label.eq_ignore_ascii_case(text) {
            let name = c.name.as_deref().unwrap_or("bool");
            push(
                out,
                decl,
                opts,
                "WL159",
                format!("controls[{i}] ({name})"),
                format!("checkbox {name:?} repeats {label:?} in both label and text"),
                "omit label (keep text beside the checkbox) or make label and text say different things",
            );
        }
    }
}

/// WL161: a status display (`status` / `status_text`) should carry the label
/// `"Status"`, matching the majority of bundled nodes.
pub(crate) fn check_status_label(decl: &Declaration, opts: &Options, out: &mut Vec<Finding>) {
    for (i, c) in decl.controls.iter().enumerate() {
        if c.kind != "display" {
            continue;
        }
        let Some(name) = c.name.as_deref() else { continue };
        if !matches!(name, "status" | "status_text") {
            continue;
        }
        let label = c.label.as_deref().map(str::trim).unwrap_or("");
        if label != "Status" {
            let shown = if label.is_empty() { "no label" } else { &format!("label {label:?}") };
            push(
                out,
                decl,
                opts,
                "WL161",
                format!("controls[{i}] ({name}).label"),
                format!("status display {name:?} has {shown} instead of \"Status\""),
                "set label to \"Status\" to match the other bundled nodes",
            );
        }
    }
}

/// Words that keep their capitals inside a sentence.
const PROPER_WORDS: &[&str] = &[
    "NaN", "NaNs", "Inf", "Hz", "kHz", "MHz", "GHz", "dB", "Pa", "English", "Excel", "Unicode", "Markdown",
    "Windows",
];

/// Whether *word* is written with a capital first letter only for style
/// (`Size` in "Window Size"), not as an acronym, a unit or a proper name.
fn is_title_word(word: &str) -> bool {
    let word = word.trim_matches(|c: char| !c.is_alphanumeric());
    let mut chars = word.chars();
    chars.next().is_some_and(char::is_uppercase)
        && chars.next().is_some_and(char::is_lowercase)
        && !PROPER_WORDS.contains(&word)
}

/// *label* in sentence case: the first word stays, later title words lose
/// their capital. Equal to *label* when there is nothing to change.
fn sentence_case(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut first = true;
    for part in label.split_inclusive([' ', '-', '/']) {
        if !first && is_title_word(part) {
            out.push_str(&part.to_lowercase());
        } else {
            out.push_str(part);
        }
        first &= !part.chars().any(char::is_alphabetic);
    }
    out
}

/// WL162: control labels and checkbox texts use sentence case.
pub(crate) fn check_label_casing(decl: &Declaration, opts: &Options, out: &mut Vec<Finding>) {
    for (i, c) in decl.controls.iter().enumerate() {
        for (field, text) in [("label", c.label.as_deref()), ("text", c.text.as_deref())] {
            let Some(text) = text.map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let suggestion = sentence_case(text);
            if suggestion != text {
                let name = c.name.as_deref().unwrap_or(c.kind.as_str());
                push(
                    out,
                    decl,
                    opts,
                    "WL162",
                    format!("controls[{i}] ({name}).{field}"),
                    format!("control {field} {text:?} is in Title Case instead of sentence case"),
                    format!("use sentence case, such as {suggestion:?}"),
                );
            }
        }
    }
}

/// Run all bundled style checks enabled behind `--classes`.
pub(crate) fn check(decl: &Declaration, opts: &Options, out: &mut Vec<Finding>) {
    check_icon(decl, opts, out);
    check_state_signature(decl, opts, out);
    check_type_names(decl, opts, out);
    check_xy_order(decl, opts, out);
    check_port_numbering(decl, opts, out);
    check_checkbox_duplicate(decl, opts, out);
    check_status_label(decl, opts, out);
    check_label_casing(decl, opts, out);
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
    fn sentence_case_keeps_acronyms_units_and_the_first_word() {
        for (text, want) in [
            ("Window Size", "Window size"),
            ("Replace With", "Replace with"),
            ("Base Phase (rad)", "Base phase (rad)"),
            ("N Samples (Cols)", "N samples (cols)"),
            ("Phase Shift/Row (rad)", "Phase shift/row (rad)"),
            ("Enable Auto-Save", "Enable auto-save"),
        ] {
            assert_eq!(sentence_case(text), want);
        }
        for text in [
            "Freq (Hz)",
            "Ignore NaNs",
            "IQR multiplier",
            "Use CSV",
            "Escape non-English characters",
            "Dim 1 (X)",
            "Status",
        ] {
            assert_eq!(sentence_case(text), text);
        }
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
        let bundled = Options {
            classes: Some(parse_classes(&json!({"classes": {"Test": ["Group"]}})).unwrap()),
            ..Default::default()
        };
        let bad = lint(&d, &bundled);
        assert!(bad.iter().any(|f| f.rule == "WL171" && f.severity == Severity::Warning), "{bad:#?}");
        assert!(
            bad.iter().find(|f| f.rule == "WL171").unwrap().fix.as_deref().unwrap().contains(&d.signature())
        );

        // Off for plugins (without --classes).
        assert!(lint(&d, &Options::default()).iter().all(|f| f.rule != "WL171"));

        // Present signature -> clean.
        d.state.signature = d.signature();
        assert!(lint(&d, &bundled).iter().all(|f| f.rule != "WL171"));
    }

    #[test]
    fn wl156_flags_type_identifiers_outside_code_spans_only() {
        let bundled = Options {
            classes: Some(parse_classes(&json!({"classes": {"Test": ["Group"]}})).unwrap()),
            ..Default::default()
        };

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

    #[test]
    fn wl157_flags_y_before_x_inputs_only() {
        let bundled = Options {
            classes: Some(parse_classes(&json!({"classes": {"Test": ["Group"]}})).unwrap()),
            ..Default::default()
        };

        let mut bad = base_decl(None);
        bad.inputs = vec![
            PortDecl { name: "y".into(), datatype: "ndarray".into(), ..Default::default() },
            PortDecl { name: "x".into(), datatype: "ndarray".into(), ..Default::default() },
        ];
        bad.state.signature = bad.signature();
        let got: Vec<_> = lint(&bad, &bundled).into_iter().filter(|f| f.rule == "WL157").collect();
        assert_eq!(got.len(), 1, "{got:#?}");
        assert!(got[0].message.contains("\"y\"") && got[0].message.contains("\"x\""), "{got:?}");

        // x before y -> clean.
        bad.inputs.reverse();
        bad.state.signature = bad.signature();
        assert!(lint(&bad, &bundled).iter().all(|f| f.rule != "WL157"));

        // Off for plugins.
        bad.inputs.reverse();
        bad.state.signature = bad.signature();
        assert!(lint(&bad, &Options::default()).iter().all(|f| f.rule != "WL157"));
    }

    #[test]
    fn wl158_flags_zero_based_input_beside_one_based_text() {
        let bundled = Options {
            classes: Some(parse_classes(&json!({"classes": {"Test": ["Group"]}})).unwrap()),
            ..Default::default()
        };

        let mut bad = base_decl(None);
        bad.inputs = vec![PortDecl {
            name: "table_0".into(),
            datatype: "dataframe".into(),
            description: "Table 1 to append.".into(),
            ..Default::default()
        }];
        bad.state.signature = bad.signature();
        let got: Vec<_> = lint(&bad, &bundled).into_iter().filter(|f| f.rule == "WL158").collect();
        assert_eq!(got.len(), 1, "{got:#?}");

        // Matching 1-based name and description -> clean.
        bad.inputs[0].name = "table_1".into();
        bad.state.signature = bad.signature();
        assert!(lint(&bad, &bundled).iter().all(|f| f.rule != "WL158"));

        // Matching 0-based name and description -> clean.
        bad.inputs[0].name = "part_0".into();
        bad.inputs[0].description = "Part 0 to join.".into();
        bad.state.signature = bad.signature();
        assert!(lint(&bad, &bundled).iter().all(|f| f.rule != "WL158"));
    }

    #[test]
    fn wl159_wl161_wl162_check_bundled_control_style() {
        use weave_core::declaration::ControlDecl;
        let bundled = Options {
            classes: Some(parse_classes(&json!({"classes": {"Test": ["Group"]}})).unwrap()),
            ..Default::default()
        };

        let mut bad = base_decl(None);
        bad.controls = vec![
            ControlDecl {
                kind: "bool".into(),
                name: Some("trim".into()),
                role: Some("INTERNAL".into()),
                label: Some("Trim parts".into()),
                text: Some("Trim parts".into()),
                default: Some(json!(false)),
                ..Default::default()
            },
            ControlDecl {
                kind: "display".into(),
                name: Some("status".into()),
                role: Some("DISPLAY".into()),
                label: Some("Info".into()),
                default: Some(json!("Idle")),
                ..Default::default()
            },
            ControlDecl {
                kind: "int".into(),
                name: Some("window".into()),
                role: Some("INTERNAL".into()),
                label: Some("Window Size".into()),
                default: Some(json!(3)),
                ..Default::default()
            },
        ];
        bad.state.signature = bad.signature();
        let found: Vec<_> = lint(&bad, &bundled)
            .into_iter()
            .filter(|f| matches!(f.rule.as_str(), "WL159" | "WL161" | "WL162"))
            .map(|f| f.rule)
            .collect();
        assert_eq!(found, ["WL159", "WL161", "WL162"], "{found:#?}");

        // Fixed controls + acronym label -> clean.
        bad.controls[0].label = None;
        bad.controls[1].label = Some("Status".into());
        bad.controls[2].label = Some("Window size".into());
        bad.controls.push(ControlDecl {
            kind: "float".into(),
            name: Some("iqr".into()),
            role: Some("INTERNAL".into()),
            label: Some("IQR multiplier".into()),
            default: Some(json!(1.5)),
            ..Default::default()
        });
        bad.state.signature = bad.signature();
        assert!(lint(&bad, &bundled).iter().all(|f| !matches!(f.rule.as_str(), "WL159" | "WL161" | "WL162")));

        // Off for plugins.
        bad.controls[1].label = Some("Info".into());
        bad.state.signature = bad.signature();
        assert!(lint(&bad, &Options::default()).iter().all(|f| f.rule != "WL161"));
    }
}
