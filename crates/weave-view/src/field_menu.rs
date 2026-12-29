// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A form field's context menu (Qt's `widgetcore/menus.py`): per widget
//! kind, then Copy value / Paste value on every one.
//!
//! * a spin box: Step Up, Step Down (forms draw no sliders, so Qt's
//!   slider entries are not here);
//! * a choice: each option, the current one marked;
//! * a check box: Toggle;
//! * each of these: Reset to default, when the kind declares one;
//! * a permission tree ([`access_entries`], before the rest): with a row
//!   selected, that row and everything below it set to Read, Read + Write
//!   or blocked, and Copy Path; then the same for the whole tree ("Set All
//!   to Read", ...). Each is capped at the ceiling as it is set, and an
//!   entry the ceiling allows nowhere at its level is greyed out;
//! * a read-only field (a display, a progress bar, a disabled one): Copy
//!   value alone.
//!
//! [`entries`] says what the menu holds, [`apply`] what an entry sets (a
//! widget value, sent as the field's edit). The clipboard text is Qt's
//! ([`encode`], [`decode`]): a scalar as text, a list as one CSV row, a
//! table as CSV rows, anything else as compact JSON.

use serde_json::{Value as J, json};

use crate::form::{Field, Widget, py_float, py_str};

/// What a field menu entry does.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldCommand {
    StepUp,
    StepDown,
    /// Choose option *i*.
    Choose(usize),
    Toggle,
    Reset,
    CopyValue,
    PasteValue,
    /// A permission tree: *path* and everything below it (`None`: every
    /// root) at *mode*.
    SetAccess {
        path: Option<String>,
        mode: String,
    },
    /// Put *path* on the clipboard.
    CopyPath(String),
}

/// The permission tree entries of *field*, for *row* (the selected row's
/// path, if any); none for any other field, or a read-only one.
pub fn access_entries(field: &Field, row: Option<&str>) -> Vec<FieldEntry> {
    use crate::permissions::{MODE_ORDER, ceiling_for};
    let Widget::PermissionTree { scope } = &field.widget else { return Vec::new() };
    if !field.enabled {
        return row
            .map(|p| vec![entry("Copy Path", FieldCommand::CopyPath(p.to_string()), true)])
            .unwrap_or_default();
    }
    let ceiling = scope.ceiling.as_ref();
    // Whether *mode* is allowed at one of *paths* (blocking always is).
    let allowed = |paths: &[&str], mode: &str| {
        let need = MODE_ORDER.iter().position(|m| *m == mode).unwrap_or(0);
        paths
            .iter()
            .any(|p| MODE_ORDER.iter().position(|m| *m == ceiling_for(ceiling, p)).unwrap_or(0) >= need)
    };
    let set = |label: String, path: Option<&str>, mode: &str, on: bool| {
        entry(label, FieldCommand::SetAccess { path: path.map(str::to_string), mode: mode.into() }, on)
    };
    let mut out = Vec::new();
    if let Some(p) = row {
        let name = p.trim_end_matches('/').rsplit('/').next().unwrap_or(p);
        out.push(set(
            format!("Set \u{201c}{name}\u{201d} and Below to Read"),
            Some(p),
            "read",
            allowed(&[p], "read"),
        ));
        out.push(set(
            format!("Set \u{201c}{name}\u{201d} and Below to Read + Write"),
            Some(p),
            "read_write",
            allowed(&[p], "read_write"),
        ));
        out.push(set(format!("Block \u{201c}{name}\u{201d} and Below"), Some(p), "blocked", true));
    }
    let roots: Vec<&str> = scope.roots.iter().map(String::as_str).collect();
    let any = !roots.is_empty();
    out.push(set("Set All to Read".into(), None, "read", any && allowed(&roots, "read")));
    out.push(set("Set All to Read + Write".into(), None, "read_write", any && allowed(&roots, "read_write")));
    out.push(set("Block All".into(), None, "blocked", any));
    if let Some(p) = row {
        out.push(entry("Copy Path", FieldCommand::CopyPath(p.to_string()), true));
    }
    out
}

/// One entry: its text, what it does, whether it can be chosen now, and
/// for an option whether it is the current one.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldEntry {
    pub label: String,
    pub command: FieldCommand,
    pub enabled: bool,
    pub checked: Option<bool>,
}

fn entry(label: impl Into<String>, command: FieldCommand, enabled: bool) -> FieldEntry {
    FieldEntry { label: label.into(), command, enabled, checked: None }
}

/// A value as the menu writes it after "Reset to default".
fn shown(field: &Field, widget_value: &J) -> String {
    match &field.widget {
        Widget::Bool { .. } => if widget_value.as_bool() == Some(true) { "On" } else { "Off" }.into(),
        Widget::Choice { items } => widget_value
            .as_u64()
            .and_then(|i| items.get(i as usize))
            .map(|(t, _)| t.clone())
            .unwrap_or_default(),
        Widget::Float { decimals, .. } => {
            format!("{:.*}", *decimals as usize, widget_value.as_f64().unwrap_or(0.0))
        }
        Widget::Text { .. } if field.is_column_chooser() => match widget_value.as_str() {
            Some("") | None => "none".into(),
            Some(s) => s.to_string(),
        },
        _ => py_str(widget_value),
    }
}

/// The menu of *field*. *default* is the field as its kind declares it
/// (its value the default), if known; *can_paste* whether the clipboard
/// holds text.
pub fn entries(field: &Field, default: Option<&Field>, can_paste: bool) -> Vec<FieldEntry> {
    let editable = field.enabled && field.is_value();
    let mut out = Vec::new();
    if editable {
        match &field.widget {
            Widget::Float { .. } | Widget::Int { .. } => {
                out.push(entry("Step Up", FieldCommand::StepUp, true));
                out.push(entry("Step Down", FieldCommand::StepDown, true));
            }
            Widget::Choice { items } => {
                let current = field.value.as_i64().unwrap_or(-1);
                for (i, (text, _)) in items.iter().enumerate() {
                    let mut e = entry(text.clone(), FieldCommand::Choose(i), true);
                    e.checked = Some(i as i64 == current);
                    out.push(e);
                }
            }
            Widget::Bool { .. } => out.push(entry("Toggle", FieldCommand::Toggle, true)),
            _ => {}
        }
        let resettable = matches!(
            field.widget,
            Widget::Float { .. } | Widget::Int { .. } | Widget::Choice { .. } | Widget::Bool { .. }
        ) || (matches!(field.widget, Widget::Text { .. }) && field.is_column_chooser())
            || (matches!(field.widget, Widget::Opaque { .. })
                && crate::form::is_extension_control_kind(&field.kind));
        if let Some(d) = default.filter(|d| resettable && !d.value.is_null()) {
            out.push(entry(
                format!("Reset to default ({})", shown(field, &d.value)),
                FieldCommand::Reset,
                true,
            ));
        }
    }
    out.push(entry("Copy value", FieldCommand::CopyValue, true));
    if editable {
        out.push(entry("Paste value", FieldCommand::PasteValue, can_paste));
    }
    out
}

/// The widget value *command* gives *field* (`None`: it sets nothing, as
/// Copy value, or a paste that is not a value for it). *clipboard* is the
/// clipboard's text for Paste value.
pub fn apply(
    field: &Field,
    command: &FieldCommand,
    default: Option<&Field>,
    clipboard: Option<&str>,
) -> Option<J> {
    let v = &field.value;
    let out = match (command, &field.widget) {
        (FieldCommand::StepUp | FieldCommand::StepDown, Widget::Float { step, .. }) => {
            let sign = if *command == FieldCommand::StepUp { 1.0 } else { -1.0 };
            json!(v.as_f64().unwrap_or(0.0) + sign * step)
        }
        (FieldCommand::StepUp | FieldCommand::StepDown, Widget::Int { step, .. }) => {
            let sign = if *command == FieldCommand::StepUp { 1 } else { -1 };
            json!(v.as_i64().unwrap_or(0) + sign * step)
        }
        (FieldCommand::Choose(i), Widget::Choice { items }) if *i < items.len() => json!(i),
        (FieldCommand::Toggle, Widget::Bool { .. }) => json!(v.as_bool() != Some(true)),
        (FieldCommand::Reset, _) => default?.value.clone(),
        (FieldCommand::SetAccess { path, mode }, Widget::PermissionTree { scope }) => {
            use crate::permissions::{entries_of, modes_of, set_all, set_subtree};
            let (modes, ceiling) = (modes_of(v), scope.ceiling.as_ref());
            entries_of(&match path {
                Some(p) => set_subtree(&modes, ceiling, p, mode),
                None => set_all(&modes, ceiling, &scope.roots, mode),
            })
        }
        // A text field takes the text as it is.
        (
            FieldCommand::PasteValue,
            Widget::Text { .. } | Widget::Path { .. } | Widget::Markdown | Widget::Code { .. },
        ) => J::String(clipboard?.to_string()),
        (FieldCommand::PasteValue, _) => {
            let value = decode(clipboard?);
            // A choice takes an option's text as well as its value.
            if let (Widget::Choice { items }, Some(text)) = (&field.widget, value.as_str())
                && let Some(i) = items.iter().position(|(t, _)| t == text)
            {
                return Some(json!(i));
            }
            if matches!(field.widget, Widget::Float { .. } | Widget::Int { .. }) && !value.is_number() {
                return None;
            }
            field.widget_value(&value)
        }
        _ => return None,
    };
    // Clamped and rounded as the widget would.
    Some(field.widget_value(&field.param_value(&out)))
}

/// What Copy value puts on the clipboard for *field*: its value (a
/// choice's option, not its index), as [`encode`] writes it.
pub fn copy_text(field: &Field) -> String {
    encode(&field.param_value(&field.value))
}

fn is_primitive(v: &J) -> bool {
    matches!(v, J::Null | J::Bool(_) | J::Number(_) | J::String(_))
}

fn cell(v: &J) -> String {
    let text = match v {
        J::Null => String::new(),
        other => scalar(other),
    };
    if text.contains([',', '"', '\n', '\r']) { format!("\"{}\"", text.replace('"', "\"\"")) } else { text }
}

fn scalar(v: &J) -> String {
    match v {
        J::Bool(b) => if *b { "True" } else { "False" }.into(),
        J::String(s) => s.clone(),
        J::Number(n) if n.is_f64() => py_float(n.as_f64().unwrap_or(0.0)),
        other => other.to_string(),
    }
}

/// *value* as clipboard text (Qt's `encode_for_clipboard`).
pub fn encode(value: &J) -> String {
    match value {
        J::Null => String::new(),
        J::Array(rows)
            if !rows.is_empty()
                && rows.iter().all(|r| r.as_array().is_some_and(|c| c.iter().all(is_primitive))) =>
        {
            rows.iter()
                .map(|r| r.as_array().unwrap().iter().map(cell).collect::<Vec<_>>().join(","))
                .collect::<Vec<_>>()
                .join("\n")
        }
        J::Array(items) if items.iter().all(is_primitive) => {
            items.iter().map(cell).collect::<Vec<_>>().join(",")
        }
        J::Array(_) | J::Object(_) => value.to_string(),
        other => scalar(other),
    }
}

/// Clipboard text as a value (Qt's `decode_from_clipboard`): JSON, else
/// CSV (a row: a list; rows: a table), else a scalar (int, float,
/// True/False, text).
pub fn decode(text: &str) -> J {
    if text.is_empty() {
        return J::Null;
    }
    if let Ok(v) = serde_json::from_str::<J>(text) {
        return v;
    }
    if text.contains(',') || text.contains('\n') {
        let mut rows: Vec<J> =
            csv_rows(text).into_iter().map(|r| J::Array(r.iter().map(|c| coerce(c)).collect())).collect();
        return match rows.len() {
            0 => J::String(text.to_string()),
            1 => rows.pop().unwrap(),
            _ => J::Array(rows),
        };
    }
    coerce(text)
}

/// RFC 4180 rows (quoted cells, doubled quotes).
fn csv_rows(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut cell) = (Vec::new(), Vec::new(), String::new());
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            ('"', true) => quoted = false,
            ('"', false) if cell.is_empty() => quoted = true,
            (',', false) => row.push(std::mem::take(&mut cell)),
            ('\r', false) => {}
            ('\n', false) => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            (c, _) => cell.push(c),
        }
    }
    row.push(cell);
    rows.push(row);
    rows
}

/// Qt's `_coerce_scalar`: int, then float, then True/False, then text.
fn coerce(text: &str) -> J {
    if text.is_empty() {
        return J::String(String::new());
    }
    if let Ok(i) = text.parse::<i64>() {
        return json!(i);
    }
    if let Ok(f) = text.parse::<f64>() {
        return json!(f);
    }
    match text.trim().to_ascii_lowercase().as_str() {
        "true" => J::Bool(true),
        "false" => J::Bool(false),
        _ => J::String(text.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::form::field;

    fn spin() -> Field {
        let mut f =
            field(&json!({"name": "B", "kind": "float", "default": 1.5, "minimum": 0.0, "maximum": 10.0,
                                  "step": 0.5, "decimals": 2}));
        f.value = json!(2.0);
        f
    }

    #[test]
    fn a_permission_tree_sets_a_level_or_everything_within_its_ceiling() {
        use crate::form::Widget;
        use crate::permissions::Scope;
        let mut f = field(&json!({"name": "modes", "kind": "permission_tree"}));
        f.value = json!([{"path": "D:/w/a/x", "mode": "read_write"}]);
        let scope = json!({"roots": ["D:/w"], "ceiling": [{"path": "D:/w", "mode": "read"}]});
        f.widget = Widget::PermissionTree { scope: Scope::parse(&scope) };

        let labels = |e: &[FieldEntry]| e.iter().map(|e| (e.label.clone(), e.enabled)).collect::<Vec<_>>();
        let rows = access_entries(&f, Some("D:/w/a"));
        assert_eq!(
            labels(&rows),
            [
                ("Set \u{201c}a\u{201d} and Below to Read".into(), true),
                ("Set \u{201c}a\u{201d} and Below to Read + Write".into(), false),
                ("Block \u{201c}a\u{201d} and Below".into(), true),
                ("Set All to Read".into(), true),
                ("Set All to Read + Write".into(), false),
                ("Block All".into(), true),
                ("Copy Path".into(), true),
            ],
            "read + write is above the grant: greyed out"
        );
        assert_eq!(access_entries(&f, None).len(), 3, "no row: the whole tree only");
        // Blocking a level drops the rules under it.
        let blocked = apply(&f, &rows[2].command, None, None).unwrap();
        assert_eq!(blocked, json!([{"path": "D:/w/a", "mode": "blocked"}]));
        // Set All to Read under a read grant: keep the grant, no rules.
        assert_eq!(apply(&f, &rows[3].command, None, None).unwrap(), json!([]));
        // Not a permission tree, or read-only: none.
        assert!(access_entries(&spin(), Some("x")).is_empty());
        f.enabled = false;
        assert_eq!(labels(&access_entries(&f, Some("D:/w/a"))), [("Copy Path".into(), true)]);
    }

    #[test]
    fn a_column_chooser_can_reset_to_empty_default() {
        let mut f = field(&json!({"name": "col", "kind": "text", "columns_of": "table", "default": ""}));
        let d = f.clone();
        f.value = json!("price");
        let e = entries(&f, Some(&d), true);
        let reset = e.iter().find(|item| item.command == FieldCommand::Reset).expect("reset entry");
        assert_eq!(reset.label, "Reset to default (none)");
        assert_eq!(apply(&f, &FieldCommand::Reset, Some(&d), None), Some(json!("")));
    }

    #[test]
    fn a_spin_box_steps_resets_and_copies() {
        let (f, d) = (spin(), spin_default());
        let labels: Vec<String> = entries(&f, Some(&d), true).into_iter().map(|e| e.label).collect();
        assert_eq!(labels, ["Step Up", "Step Down", "Reset to default (1.50)", "Copy value", "Paste value"]);
        assert_eq!(apply(&f, &FieldCommand::StepUp, None, None), Some(json!(2.5)));
        assert_eq!(apply(&f, &FieldCommand::StepDown, None, None), Some(json!(1.5)));
        assert_eq!(apply(&f, &FieldCommand::Reset, Some(&d), None), Some(json!(1.5)));
        assert_eq!(copy_text(&f), "2.0");
        assert_eq!(apply(&f, &FieldCommand::PasteValue, None, Some("12")), Some(json!(10.0)), "clamped");
        assert_eq!(apply(&f, &FieldCommand::PasteValue, None, Some("abc")), None, "not a number");
    }

    fn spin_default() -> Field {
        field(
            &json!({"name": "B", "kind": "float", "default": 1.5, "minimum": 0.0, "maximum": 10.0, "step": 0.5,
                      "decimals": 2}),
        )
    }

    #[test]
    fn a_choice_lists_its_options_and_pastes_by_text() {
        let mut f = field(&json!({"name": "op", "kind": "choice", "default": "add",
                                  "options": [{"label": "Add", "value": "add"}, {"label": "Multiply", "value": "mul"}]}));
        f.value = json!(1);
        let e = entries(&f, None, false);
        assert_eq!((e[0].checked, e[1].checked), (Some(false), Some(true)));
        assert_eq!(e.last().map(|e| (e.label.as_str(), e.enabled)), Some(("Paste value", false)));
        assert_eq!(apply(&f, &FieldCommand::Choose(0), None, None), Some(json!(0)));
        assert_eq!(copy_text(&f), "mul");
        assert_eq!(apply(&f, &FieldCommand::PasteValue, None, Some("add")), Some(json!(0)), "by value");
        assert_eq!(apply(&f, &FieldCommand::PasteValue, None, Some("Multiply")), Some(json!(1)), "by text");
    }

    #[test]
    fn a_read_only_field_only_copies() {
        let mut f = spin();
        f.enabled = false;
        let labels: Vec<String> = entries(&f, None, true).into_iter().map(|e| e.label).collect();
        assert_eq!(labels, ["Copy value"]);
    }

    #[test]
    fn clipboard_text_is_qts() {
        assert_eq!(encode(&json!(true)), "True");
        assert_eq!(encode(&json!([1, 2.5, "a,b"])), "1,2.5,\"a,b\"");
        assert_eq!(encode(&json!([[1, 2], [3, 4]])), "1,2\n3,4");
        assert_eq!(encode(&json!({"a": 1})), "{\"a\":1}");
        assert_eq!(decode("True"), json!(true));
        assert_eq!(decode("1,2.5,\"a,b\""), json!([1, 2.5, "a,b"]));
        assert_eq!(decode("1,2\n3,4"), json!([[1, 2], [3, 4]]));
        assert_eq!(decode("hello"), json!("hello"));
        assert_eq!(decode(""), J::Null);
    }
}
