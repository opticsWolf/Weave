// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! # weave-lint: tier 1, the declaration lint
//!
//! The first of the manifest's three lint tiers (`docs/RUST_UNTANGLE_PLAN.md`,
//! P1). It checks node **declarations** ([`weave_core::declaration`]) --
//! ports, types, the control schema, structure keys, metadata,
//! capabilities, examples and the saved-state version -- so it never reads
//! source and works the same for a node written in any language. Tier 2
//! (conformance: run the built node) and tier 3 (per-language code lints,
//! such as the Python `weave_lint`) report into the same [`Finding`]
//! record, which maps to SARIF for editors and CI ([`to_sarif`]).
//!
//! * [`lint`] checks one declaration, [`lint_all`] a set (one kind once).
//! * [`check_manifest`] checks a set against a state manifest -- the
//!   `node_state_manifest.json` Weave and Veil keep: a class whose saved
//!   state changed shape without a `state_api` bump is an error.
//!   [`update_manifest`] records the declarations' signatures in it.
//!
//! The `weave-lint` binary runs these over JSON files; `weave_rs.lint`
//! runs them from Python.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as J, json};
use weave_component::buttons::Tone;
use weave_core::declaration::{
    CONTROL_KINDS, ControlDecl, DISPLAY_FORMATS, Declaration, EXECUTIONS, FORMAT, LIST_MODES, PATH_MODES,
    is_extension_control_kind, is_valid_control_kind,
};

pub mod bundled_style;
pub mod examples;
pub use examples::{bundled_catalog, run_examples, run_examples_with};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    pub fn name(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        }
    }
    fn sarif_level(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "note",
        }
    }
}

/// One finding, in the record every tier writes: rule, severity, the
/// plugin and node kind it is about, where in the declaration, what is
/// wrong and, where there is one, how to fix it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    pub rule: String,
    pub severity: Severity,
    pub plugin: String,
    pub kind: String,
    pub location: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

/// Every rule: id, default severity, what it checks.
pub const RULES: &[(&str, Severity, &str)] = &[
    ("WL100", Severity::Error, "unsupported declaration format"),
    (
        "WL101",
        Severity::Error,
        "the node kind is missing, not an identifier, or not dotted `<plugin>.<name>`",
    ),
    ("WL102", Severity::Error, "two declarations of one kind in a set"),
    ("WL110", Severity::Error, "duplicate input, output or control name"),
    ("WL111", Severity::Error, "a control shares its name with an output"),
    ("WL112", Severity::Error, "only a value control can back an input"),
    ("WL113", Severity::Warning, "a port or control name is empty, padded or not an identifier"),
    ("WL114", Severity::Error, "a control without a name, or a layout row with one"),
    ("WL120", Severity::Error, "unknown control kind"),
    ("WL121", Severity::Error, "a number control's range, step or default is inconsistent"),
    ("WL122", Severity::Error, "a choice has no options, or a default that is not one"),
    ("WL123", Severity::Error, "show_when names no value control, or values it cannot hold"),
    ("WL124", Severity::Error, "an action without an on_click handler"),
    ("WL125", Severity::Error, "a control's role contradicts the ports"),
    ("WL126", Severity::Warning, "a default whose type does not fit the control kind"),
    ("WL127", Severity::Info, "a control kind no front end but Qt can render yet"),
    ("WL128", Severity::Error, "a path or list control with an unknown mode"),
    ("WL129", Severity::Error, "a display with an unknown format or an invalid `lines`"),
    ("WL138", Severity::Error, "columns_of is on the wrong control kind or names no table input"),
    ("WL143", Severity::Error, "option settings without a control that keeps them, or of a wrong kind"),
    ("WL142", Severity::Error, "a button's look on a control that is not an action, or an unknown tone"),
    ("WL139", Severity::Warning, "a port type name is registered by two different owners or crates"),
    ("WL130", Severity::Warning, "an unknown or non-lowercase port type"),
    ("WL131", Severity::Warning, "a control view with an unknown format, part, shape or property"),
    ("WL132", Severity::Error, "a control view that names a missing control, or one of the wrong kind"),
    ("WL133", Severity::Error, "a component owns a missing control, itself, or one another has"),
    ("WL134", Severity::Warning, "an owned control its view does not show"),
    ("WL135", Severity::Error, "a control view types into the same control twice"),
    ("WL136", Severity::Error, "a control view over a limit, or with values that need each other"),
    ("WL137", Severity::Warning, "a drawing or handle without a label"),
    ("WL140", Severity::Error, "the dynamic structure contradicts itself"),
    ("WL141", Severity::Error, "a structure fact contradicts the declaration"),
    ("WL150", Severity::Warning, "missing metadata"),
    ("WL151", Severity::Warning, "a bundled node's class or group is not in the agreed list"),
    ("WL152", Severity::Warning, "two nodes in a set show the same name"),
    ("WL153", Severity::Warning, "a bundled kind ends in Node, or its texts name NumPy, Polars or Python"),
    ("WL154", Severity::Warning, "a declaration's meta holds an unknown field that would be dropped"),
    ("WL155", Severity::Warning, "meta.icon names an icon not found in weave/resources/node_icons"),
    ("WL156", Severity::Warning, "a user-facing text uses a type identifier instead of its display name"),
    ("WL157", Severity::Warning, "an input for y appears before the matching input for x"),
    (
        "WL158",
        Severity::Warning,
        "a numbered input counts from 0 beside a label or description counting from 1",
    ),
    ("WL159", Severity::Warning, "a checkbox repeats the same words in both label and text"),
    ("WL160", Severity::Error, "unknown execution mode"),
    ("WL161", Severity::Warning, "a status display does not have the label \"Status\""),
    (
        "WL162",
        Severity::Warning,
        "a control label or checkbox text is in Title Case instead of sentence case",
    ),
    ("WL170", Severity::Error, "the state version or signature is wrong"),
    ("WL171", Severity::Warning, "a bundled declaration has no state.signature"),
    ("WL180", Severity::Warning, "an unknown capability"),
    ("WL181", Severity::Error, "effects contradict capabilities"),
    ("WL190", Severity::Error, "an example names a port or control the node does not have"),
    ("WL191", Severity::Error, "an example value does not fit its port, control, choice or fact"),
    ("WL192", Severity::Warning, "an example expected error uses words from another language or runtime"),
    ("WL195", Severity::Error, "a kind is missing documentation the baseline does not allow"),
    ("WL196", Severity::Error, "the documentation baseline has a stale entry"),
    ("WL201", Severity::Error, "an example failed to compute"),
    ("WL202", Severity::Error, "an example output differs from the expected value"),
    ("WL203", Severity::Error, "an example names a kind with no native kernel"),
    ("WL204", Severity::Warning, "a chart display example output fails the strict chart reader"),
    ("WL205", Severity::Warning, "an example error text is over 300 characters or repeats a long input"),
    ("WL501", Severity::Warning, "a class in the state manifest has no declaration"),
    ("WL502", Severity::Error, "saved state changed shape without a state_api bump"),
    ("WL503", Severity::Error, "state_api differs from the state manifest"),
    ("WL504", Severity::Info, "a declaration the state manifest does not record yet"),
];

/// Capabilities a plugin may ask for (manifest rule 4).
pub const CAPABILITIES: [&str; 9] =
    ["fs", "net", "secrets", "threads", "gpu", "subprocess", "control-api", "control", "ipc"];

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// The plugin set the declarations belong to (reported in findings).
    pub plugin: String,
    /// Port type names the registry knows; `None` skips the check.
    pub known_types: Option<HashSet<String>>,
    /// Agreed bundled classes and groups (`weave_lint/node_classes.json`).
    /// When `Some`, WL151, WL153, and bundled style rules run.
    pub classes: Option<BTreeMap<String, Vec<String>>>,
    /// Override directory for `WL155` icon checks (`weave/resources/node_icons`).
    pub icons_dir: Option<std::path::PathBuf>,
}

/// Parse an agreed class/group list (`{"version": 1, "classes": {...}}` or
/// a bare `{class: [groups...]}` object).
pub fn parse_classes(value: &J) -> Result<BTreeMap<String, Vec<String>>, String> {
    let map = value
        .get("classes")
        .unwrap_or(value)
        .as_object()
        .ok_or_else(|| "a classes file is a JSON object with a \"classes\" map".to_string())?;
    let mut out = BTreeMap::new();
    for (class, groups) in map {
        let Some(items) = groups.as_array() else {
            return Err(format!("classes[{class:?}] must be a list of group names"));
        };
        let mut list = Vec::with_capacity(items.len());
        for item in items {
            let group = item
                .as_str()
                .ok_or_else(|| format!("classes[{class:?}] contains a non-string group name"))?;
            list.push(group.to_string());
        }
        out.insert(class.clone(), list);
    }
    Ok(out)
}

struct Ctx<'a> {
    decl: &'a Declaration,
    opts: &'a Options,
    out: Vec<Finding>,
}

impl Ctx<'_> {
    fn add(
        &mut self,
        rule: &str,
        severity: Severity,
        location: impl Into<String>,
        message: impl Into<String>,
    ) {
        self.out.push(Finding {
            rule: rule.into(),
            severity,
            plugin: self.opts.plugin.clone(),
            kind: self.decl.kind.clone(),
            location: location.into(),
            message: message.into(),
            fix: None,
        });
    }
    fn fix(&mut self, hint: impl Into<String>) {
        if let Some(last) = self.out.last_mut() {
            last.fix = Some(hint.into());
        }
    }
}

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether *provider* runs plugin declarations (not the bundled native
/// kernels): a plugin kind may be named `<plugin>.<name>`, each part an
/// identifier.
fn is_plugin_provider(provider: &str) -> bool {
    !provider.is_empty() && provider != "native"
}

/// A kind name: a plain identifier, or `<plugin>.<name>` for a plugin
/// provider.
fn is_valid_kind(kind: &str, provider: &str) -> bool {
    if is_identifier(kind) {
        return true;
    }
    if !is_plugin_provider(provider) {
        return false;
    }
    let parts: Vec<&str> = kind.split('.').collect();
    parts.len() == 2 && parts.iter().all(|p| is_identifier(p))
}

/// A port type name as the registry spells them: lower case, `_`, `.`
/// or digits (`float`, `ndarray`, `veil_structure`).
fn is_type_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.')
}

fn control_location(i: usize, c: &ControlDecl) -> String {
    match &c.name {
        Some(n) => format!("controls[{i}] ({n})"),
        None => format!("controls[{i}] ({})", c.kind),
    }
}

/// Check one declaration.
pub fn lint(decl: &Declaration, opts: &Options) -> Vec<Finding> {
    let mut cx = Ctx { decl, opts, out: Vec::new() };
    if decl.format != FORMAT {
        cx.add("WL100", Severity::Error, "format", format!("format {:?}, expected {FORMAT:?}", decl.format));
        return cx.out;
    }
    if !is_valid_kind(&decl.kind, &decl.provider) {
        let expected = if is_plugin_provider(&decl.provider) {
            "an identifier, or <plugin>.<name> (each part an identifier)"
        } else {
            "an identifier"
        };
        cx.add("WL101", Severity::Error, "kind", format!("kind {:?} is not {expected}", decl.kind));
    }
    ports_and_names(&mut cx);
    controls(&mut cx);
    structure(&mut cx);
    meta(&mut cx);
    if !EXECUTIONS.contains(&decl.execution.as_str()) {
        cx.add("WL160", Severity::Error, "execution", format!("unknown execution {:?}", decl.execution));
    }
    state(&mut cx);
    for (i, cap) in decl.capabilities.iter().enumerate() {
        if !CAPABILITIES.contains(&cap.as_str()) {
            cx.add(
                "WL180",
                Severity::Warning,
                format!("capabilities[{i}]"),
                format!("unknown capability {cap:?}"),
            );
            cx.fix(format!("one of {}", CAPABILITIES.join(", ")));
        }
    }
    effects_capabilities(&mut cx);
    examples(&mut cx);
    cx.out
}

fn ports_and_names(cx: &mut Ctx<'_>) {
    let d = cx.decl;
    for (side, ports) in [("inputs", &d.inputs), ("outputs", &d.outputs)] {
        let mut seen = HashSet::new();
        for (i, p) in ports.iter().enumerate() {
            let loc = format!("{side}[{i}] ({})", p.name);
            if !seen.insert(p.name.as_str()) {
                cx.add(
                    "WL110",
                    Severity::Error,
                    &loc,
                    format!("duplicate {} name {:?}", &side[..side.len() - 1], p.name),
                );
            }
            name_rule(cx, &loc, "port", &p.name);
            if !is_type_name(&p.datatype) {
                cx.add(
                    "WL130",
                    Severity::Warning,
                    &loc,
                    format!("port type {:?} is not a lower-case type name", p.datatype),
                );
            } else if let Some(known) = &cx.opts.known_types
                && !known.contains(&p.datatype)
            {
                cx.add(
                    "WL130",
                    Severity::Warning,
                    &loc,
                    format!("port type {:?} is not registered", p.datatype),
                );
                cx.fix("register it (a [types] schema in the plugin manifest, or PortRegistry)");
            }
        }
    }
}

/// A name that is empty, padded or holds a control character is a warning;
/// one that is merely not an identifier (`"Start 0"`) is a note: Weave
/// takes it, other languages may have to quote it, and renaming it would
/// break saved graphs.
fn name_rule(cx: &mut Ctx<'_>, loc: &str, what: &str, name: &str) {
    let problem = if name.is_empty() {
        Some("is empty")
    } else if name.trim() != name {
        Some("has leading or trailing space")
    } else if name.chars().any(char::is_control) {
        Some("holds a control character")
    } else {
        None
    };
    match problem {
        Some(why) => cx.add("WL113", Severity::Warning, loc, format!("{what} name {name:?} {why}")),
        None if !is_identifier(name) => {
            cx.add("WL113", Severity::Info, loc, format!("{what} name {name:?} is not an identifier"))
        }
        None => {}
    }
}

/// The `icon`, `tone` and `icon_only` of control *c*, which only a button has.
fn button_look(cx: &mut Ctx<'_>, loc: &str, c: &ControlDecl) {
    let set = [("icon", c.icon.is_some()), ("tone", c.tone.is_some()), ("icon_only", c.icon_only.is_some())];
    if c.kind != "action" {
        for (key, _) in set.iter().filter(|(_, set)| *set) {
            cx.add("WL142", Severity::Error, loc, format!("only an action takes {key}, not a {}", c.kind));
        }
        return;
    }
    if let Some(tone) = c.tone.as_deref().filter(|t| Tone::parse(t).is_none()) {
        cx.add("WL142", Severity::Error, loc, format!("unknown tone {tone:?}"));
        cx.fix(format!("one of {}", Tone::ALL.map(|(name, _)| name).join(", ")));
    }
    let label = c.label.as_deref().or(c.name.as_deref()).unwrap_or_default();
    if c.icon_only == Some(true)
        && c.icon.is_none()
        && weave_component::buttons::of_label(label, true).is_none()
    {
        cx.add("WL142", Severity::Error, loc, format!("{label:?} shows only its icon, and has none"));
        cx.fix("name one with `icon`");
    }
}

fn controls(cx: &mut Ctx<'_>) {
    let d = cx.decl;
    let inputs: HashSet<&str> = d.inputs.iter().map(|p| p.name.as_str()).collect();
    let outputs: HashSet<&str> = d.outputs.iter().map(|p| p.name.as_str()).collect();
    let by_name: HashMap<&str, &ControlDecl> =
        d.controls.iter().filter_map(|c| Some((c.name.as_deref()?, c))).collect();
    let mut seen = HashSet::new();
    for (i, c) in d.controls.iter().enumerate() {
        let loc = control_location(i, c);
        if !is_valid_control_kind(&c.kind) {
            cx.add("WL120", Severity::Error, &loc, format!("unknown control kind {:?}", c.kind));
            cx.fix(format!("one of {} (or x-<vendor>.<kind>)", CONTROL_KINDS.join(", ")));
            continue;
        }
        if let Some(n) = c.lines {
            let plain_display = c.kind == "display" && c.format.as_deref().unwrap_or("plain") == "plain";
            if !plain_display {
                let message = if c.kind == "display" {
                    format!(
                        "lines applies only to a plain display, not {:?}",
                        c.format.as_deref().unwrap_or("plain")
                    )
                } else {
                    format!("only a plain display takes lines, not a {}", c.kind)
                };
                cx.add("WL129", Severity::Error, &loc, message);
            }
            if !(1..=4).contains(&n) {
                cx.add("WL129", Severity::Error, &loc, format!("a display's lines is 1 to 4, not {n}"));
            }
        }
        button_look(cx, &loc, c);
        if c.is_layout() {
            if c.name.is_some() {
                cx.add("WL114", Severity::Error, &loc, format!("a {} row has no name", c.kind));
            }
            continue;
        }
        let Some(name) = c.name.as_deref() else {
            cx.add("WL114", Severity::Error, &loc, format!("a {} control needs a name", c.kind));
            continue;
        };
        if !seen.insert(name) {
            cx.add("WL110", Severity::Error, &loc, format!("duplicate control name {name:?}"));
        }
        name_rule(cx, &loc, "control", name);
        if outputs.contains(name) {
            cx.add(
                "WL111",
                Severity::Error,
                &loc,
                format!("control {name:?} shares its name with an output"),
            );
        }
        if !c.is_value() && inputs.contains(name) && c.kind != "widget" {
            cx.add(
                "WL112",
                Severity::Error,
                &loc,
                format!("a {} control {name:?} shares its name with an input", c.kind),
            );
        }
        if c.kind == "widget" {
            let class = c.widget_class.as_deref().unwrap_or("?");
            cx.add("WL127", Severity::Info, &loc, format!("{name:?} is a {class} with no declared kind"));
            cx.fix("declare it as a control kind (R7) so other front ends can render it");
        }
        role(cx, i, c, name, &inputs);
        component(cx, i, c, name);
        numbers(cx, i, c);
        choice(cx, i, c);
        default_type(cx, i, c);
        if c.kind == "path" && !PATH_MODES.contains(&c.mode.as_deref().unwrap_or("file")) {
            let mode = c.mode.as_deref().unwrap_or("");
            cx.add(
                "WL128",
                Severity::Error,
                &loc,
                format!("unknown path mode {mode:?}: a path takes {}", PATH_MODES.join(", ")),
            );
            cx.fix(format!("one of {}", PATH_MODES.join(", ")));
        }
        if let Some(n) = c.history {
            if c.kind != "path" {
                cx.add(
                    "WL128",
                    Severity::Error,
                    &loc,
                    format!("only a path control keeps a history, not a {}", c.kind),
                );
            } else if n < 0 {
                cx.add("WL128", Severity::Error, &loc, format!("a path history keeps a count ≥ 0, not {n}"));
            }
        }
        if c.kind == "list" && c.mode.as_deref().is_some_and(|m| !LIST_MODES.contains(&m)) {
            let mode = c.mode.as_deref().unwrap_or("");
            cx.add(
                "WL128",
                Severity::Error,
                &loc,
                format!("unknown list mode {mode:?}: a list takes {}", LIST_MODES.join(", ")),
            );
            cx.fix(format!("one of {}", LIST_MODES.join(", ")));
        }
        if c.kind == "display" && !DISPLAY_FORMATS.contains(&c.format.as_deref().unwrap_or("plain")) {
            let format = c.format.as_deref().unwrap_or("");
            cx.add("WL129", Severity::Error, &loc, format!("unknown display format {format:?}"));
            cx.fix(format!("one of {}", DISPLAY_FORMATS.join(", ")));
        }
        option_settings(cx, i, c);
        if let Some(input_name) = c.columns_of.as_deref() {
            if !matches!(c.kind.as_str(), "text" | "list") {
                cx.add(
                    "WL138",
                    Severity::Error,
                    &loc,
                    format!("only a text or list control may use columns_of, not a {}", c.kind),
                );
            } else if let Some(port) = d.inputs.iter().find(|p| p.name == input_name) {
                let ty = port.datatype.to_ascii_lowercase();
                if !matches!(ty.as_str(), "dataframe" | "any") {
                    cx.add(
                        "WL138",
                        Severity::Error,
                        &loc,
                        format!(
                            "columns_of names input {input_name:?} of type {:?}, expected dataframe or any",
                            port.datatype
                        ),
                    );
                }
            } else {
                cx.add(
                    "WL138",
                    Severity::Error,
                    &loc,
                    format!("columns_of names input {input_name:?}, which is not a declared input"),
                );
            }
        }
        if c.kind == "action"
            && cx.decl.provider != "native"
            && c.on_click.as_deref().unwrap_or("").is_empty()
        {
            cx.add("WL124", Severity::Error, &loc, format!("action {name:?} has no on_click handler"));
            cx.fix("Action(..., on_click=\"<method name>\")");
        }
        if let Some(sw) = &c.show_when {
            match by_name.get(sw.control.as_str()) {
                Some(trigger) if trigger.is_value() => {
                    if let Some(options) = &trigger.options {
                        let values: Vec<&J> = options.iter().map(|o| &o.value).collect();
                        let bad: Vec<&J> = sw.values.iter().filter(|v| !values.contains(v)).collect();
                        if !bad.is_empty() {
                            cx.add(
                                "WL123",
                                Severity::Error,
                                &loc,
                                format!("show_when values {bad:?} are not options of {:?}", sw.control),
                            );
                        }
                    }
                }
                _ => cx.add(
                    "WL123",
                    Severity::Error,
                    &loc,
                    format!("show_when trigger {:?} is not a value control", sw.control),
                ),
            }
        }
    }
}

/// An extension control's `view` and `owns`. What is wrong with them never
/// keeps a node from working: it shows its ordinary rows.
fn component(cx: &mut Ctx<'_>, i: usize, c: &ControlDecl, name: &str) {
    let loc = control_location(i, c);
    let Some(view) = &c.view else {
        if c.owns.is_some() {
            cx.add("WL134", Severity::Warning, &loc, "owns controls, and has no view to show them in");
        }
        return;
    };
    if !is_extension_control_kind(&c.kind) {
        cx.add("WL131", Severity::Warning, &loc, format!("a {} control has no view", c.kind));
        cx.fix("an extension control's kind is x-<vendor>.<kind>");
        return;
    }
    let (read, mut problems) = weave_component::read(view);
    if let Some(read) = read {
        let rows: Vec<J> =
            cx.decl.controls.iter().map(|c| serde_json::to_value(c).unwrap_or(J::Null)).collect();
        problems.extend(weave_component::check(&read, name, &rows));
    }
    for p in problems {
        let severity = RULES.iter().find(|r| r.0 == p.rule).map_or(Severity::Error, |r| r.1);
        let at = if p.path.is_empty() { "view".to_string() } else { format!("view {}", p.path) };
        cx.add(p.rule, severity, &loc, format!("{at}: {}", p.message));
        if p.fatal {
            cx.fix("until then the node shows its ordinary rows");
        }
    }
}

fn role(cx: &mut Ctx<'_>, i: usize, c: &ControlDecl, name: &str, inputs: &HashSet<&str>) {
    let loc = control_location(i, c);
    let Some(role) = c.role.as_deref() else {
        cx.add("WL125", Severity::Error, &loc, format!("control {name:?} has no role"));
        return;
    };
    let expected: &[&str] = match c.kind.as_str() {
        "display" | "progress" => &["DISPLAY"],
        "action" => &["ACTION"],
        "widget" => &["BIDIRECTIONAL", "INPUT", "INTERNAL", "DISPLAY", "OUTPUT", "ACTION"],
        _ if inputs.contains(name) => &["BIDIRECTIONAL", "INPUT"],
        _ if is_extension_control_kind(&c.kind) => &["INTERNAL", "DISPLAY", "ACTION"],
        _ => &["INTERNAL"],
    };
    if !expected.contains(&role) {
        let why =
            if inputs.contains(name) { "backs the input of its name" } else { "has no input of its name" };
        cx.add(
            "WL125",
            Severity::Error,
            &loc,
            format!("a {} control that {why} is {}, not {role}", c.kind, expected.join(" or ")),
        );
    }
}

/// A tree's option settings: kinds the dialog can edit, each name once, and a
/// saved `x-weave.settings` control that keeps them.
fn option_settings(cx: &mut Ctx<'_>, i: usize, c: &ControlDecl) {
    use weave_core::declaration::{OptionDecl, SETTING_KINDS, SETTINGS_KIND};
    fn walk<'a>(options: &'a [OptionDecl], out: &mut Vec<&'a OptionDecl>) {
        for o in options {
            out.extend((!o.settings.is_empty()).then_some(o));
            walk(&o.children, out);
        }
    }
    let mut set = Vec::new();
    walk(c.options.as_deref().unwrap_or(&[]), &mut set);
    if set.is_empty() && c.settings_in.is_none() {
        return;
    }
    let loc = control_location(i, c);
    if c.kind != "tree" {
        cx.add(
            "WL143",
            Severity::Error,
            &loc,
            format!("only a tree's options have settings, not a {}", c.kind),
        );
        return;
    }
    match c.settings_in.as_deref() {
        None => {
            cx.add("WL143", Severity::Error, &loc, "its options have settings, but no settings_in");
            cx.fix(format!("name a saved {SETTINGS_KIND} control"));
        }
        Some(store) => {
            let found = cx.decl.controls.iter().find(|k| k.name.as_deref() == Some(store));
            if !found.is_some_and(|k| k.kind == SETTINGS_KIND && k.persisted == Some(true)) {
                cx.add(
                    "WL143",
                    Severity::Error,
                    &loc,
                    format!("settings_in names {store:?}, which is not a saved {SETTINGS_KIND} control"),
                );
            }
        }
    }
    for o in set {
        let mut names = HashSet::new();
        for s in &o.settings {
            if !SETTING_KINDS.contains(&s.kind.as_str()) {
                cx.add(
                    "WL143",
                    Severity::Error,
                    &loc,
                    format!("option {:?} has a {} setting", o.label, s.kind),
                );
                cx.fix(format!("one of {}", SETTING_KINDS.join(", ")));
            }
            let name = s.name.as_deref().unwrap_or("");
            if name.is_empty() || !names.insert(name) {
                cx.add(
                    "WL143",
                    Severity::Error,
                    &loc,
                    format!("option {:?}: each setting needs a name of its own, not {name:?}", o.label),
                );
            }
        }
    }
}

fn numbers(cx: &mut Ctx<'_>, i: usize, c: &ControlDecl) {
    if !matches!(c.kind.as_str(), "float" | "int") {
        return;
    }
    let loc = control_location(i, c);
    if let (Some(lo), Some(hi)) = (c.minimum, c.maximum) {
        if lo > hi {
            cx.add("WL121", Severity::Error, &loc, format!("minimum {lo} is above maximum {hi}"));
        } else if let Some(v) = c.default.as_ref().and_then(J::as_f64)
            && (v < lo || v > hi)
        {
            cx.add("WL121", Severity::Error, &loc, format!("default {v} is outside {lo} .. {hi}"));
        }
    }
    if c.step.is_some_and(|s| s <= 0.0) {
        cx.add("WL121", Severity::Error, &loc, "step must be positive");
    }
    if c.decimals.is_some_and(|d| d < 0) {
        cx.add("WL121", Severity::Error, &loc, "decimals must not be negative");
    }
}

fn choice(cx: &mut Ctx<'_>, i: usize, c: &ControlDecl) {
    if c.kind != "choice" {
        return;
    }
    let loc = control_location(i, c);
    let options = c.options.as_deref().unwrap_or(&[]);
    if options.is_empty() {
        cx.add("WL122", Severity::Error, &loc, "a choice with no options");
        return;
    }
    let values: Vec<&J> = options.iter().map(|o| &o.value).collect();
    if let Some(default) = c.default.as_ref().filter(|d| !d.is_null())
        && !values.contains(&default)
    {
        cx.add("WL122", Severity::Error, &loc, format!("default {default} is not an option"));
    }
    for (j, v) in values.iter().enumerate() {
        if values[..j].contains(v) {
            cx.add("WL122", Severity::Error, &loc, format!("option value {v} appears twice"));
        }
    }
}

fn default_type(cx: &mut Ctx<'_>, i: usize, c: &ControlDecl) {
    let Some(default) = c.default.as_ref().filter(|d| !d.is_null()) else { return };
    let fits = match c.kind.as_str() {
        "float" | "progress" => default.is_number(),
        "int" => default.is_i64() || default.is_u64(),
        "bool" => default.is_boolean(),
        "text" | "path" | "markdown" | "code" | "action" => default.is_string(),
        "display" if matches!(c.format.as_deref(), Some("table" | "plot" | "chart")) => {
            default.is_object() || default.is_array() || default.is_null()
        }
        "display" => default.is_string(),
        "table" => default.as_array().is_some_and(|rows| rows.iter().all(J::is_array)),
        "tree" if c.checkable == Some(true) => default.is_array(),
        "list" => default.as_array().is_some_and(|items| items.iter().all(J::is_string)),
        "permission_tree" => default.as_array().is_some_and(|rules| {
            rules.iter().all(|r| {
                r.get("path").is_some_and(J::is_string)
                    && r.get("mode")
                        .and_then(J::as_str)
                        .is_some_and(|m| weave_core::declaration::ACCESS_MODES.contains(&m))
            })
        }),
        _ => true,
    };
    if !fits {
        cx.add(
            "WL126",
            Severity::Warning,
            control_location(i, c),
            format!("a {} control with default {default}", c.kind),
        );
    }
}

fn fact_type_ok(ty: &str, value: &J) -> bool {
    match ty {
        "int" => value.as_i64().is_some() || value.as_u64().is_some_and(|n| n <= i64::MAX as u64),
        "float" | "number" => value.is_number(),
        "bool" => value.is_boolean(),
        "string" => value.is_string(),
        "int_list" => value
            .as_array()
            .is_some_and(|items| items.iter().all(|v| v.as_i64().is_some() || v.as_u64().is_some())),
        "array" | "list" => value.is_array(),
        "" | "any" | "json" => true,
        _ => false,
    }
}

fn exact_int(value: &J) -> Option<i128> {
    value.as_i64().map(i128::from).or_else(|| value.as_u64().map(i128::from))
}

fn number_cmp_f64(value: &J, bound: f64) -> Option<std::cmp::Ordering> {
    if let Some(a) = exact_int(value)
        && bound.is_finite()
        && bound.fract() == 0.0
        && bound >= i64::MIN as f64
        && bound <= u64::MAX as f64
    {
        return Some(a.cmp(&(bound as i128)));
    }
    value.as_f64()?.partial_cmp(&bound)
}

/// Whether *value* fits a declared structure fact: its type, options and
/// numeric bounds.
fn fact_value_ok(fact: &weave_core::declaration::StructureFact, value: &J) -> Result<(), String> {
    if !fact_type_ok(&fact.datatype, value) {
        return Err(format!("must be {}, got {value}", fact.datatype));
    }
    if let Some(options) = &fact.options
        && !options.is_empty()
        && !options.iter().any(|option| option == value)
    {
        let choices: Vec<String> = options.iter().map(J::to_string).collect();
        return Err(format!("{value} is not one of {}", choices.join(", ")));
    }
    if let Some(lo) = fact.minimum
        && number_cmp_f64(value, lo) == Some(std::cmp::Ordering::Less)
    {
        return Err(format!("{value} is below the declared minimum {lo}"));
    }
    if let Some(hi) = fact.maximum
        && number_cmp_f64(value, hi) == Some(std::cmp::Ordering::Greater)
    {
        return Err(format!("{value} is above the declared maximum {hi}"));
    }
    Ok(())
}

fn structure(cx: &mut Ctx<'_>) {
    let d = cx.decl;
    let names: HashSet<&str> = d
        .inputs
        .iter()
        .map(|p| p.name.as_str())
        .chain(d.controls.iter().filter_map(|c| c.name.as_deref()))
        .collect();
    let input_names: HashSet<&str> = d.inputs.iter().map(|p| p.name.as_str()).collect();
    let control_names: HashSet<&str> = d.controls.iter().filter_map(|c| c.name.as_deref()).collect();
    for (i, key) in d.structure.keys.iter().enumerate() {
        if !names.contains(key.as_str()) {
            cx.add(
                "WL140",
                Severity::Error,
                format!("structure.keys[{i}]"),
                format!("structure key {key:?} is not a declared input or control"),
            );
            cx.fix("rename it to a declared input or control name, or remove it from structure.keys");
        }
    }
    let markers = d.controls.iter().filter(|c| c.kind == "dynamic").count();
    if markers > 1 {
        cx.add("WL140", Severity::Error, "controls", "more than one dynamic marker");
        cx.fix("keep a single {\"kind\": \"dynamic\"} control where the generated rows appear");
    }
    if d.structure.dynamic && d.structure.keys.is_empty() {
        cx.add("WL140", Severity::Error, "structure", "a dynamic node with no structure keys");
        cx.fix("list the inputs or controls that change the node's shape in structure.keys");
    }
    if !d.structure.keys.is_empty() && !d.structure.dynamic {
        cx.add("WL140", Severity::Error, "structure", "structure keys on a node that is not dynamic");
        cx.fix("set structure.dynamic to true, or clear structure.keys");
    }
    if markers > 0 && !d.structure.dynamic {
        cx.add("WL140", Severity::Error, "controls", "a dynamic marker on a node that is not dynamic");
        cx.fix("set structure.dynamic to true, or remove the {\"kind\": \"dynamic\"} control");
    }
    if !d.structure.facts.is_empty() && !d.structure.dynamic {
        cx.add("WL140", Severity::Error, "structure.facts", "structure facts on a node that is not dynamic");
        cx.fix("set structure.dynamic to true, or remove structure.facts");
    }
    if d.structure.shape_doc.as_deref().is_some_and(|s| !s.trim().is_empty()) && !d.structure.dynamic {
        cx.add("WL140", Severity::Error, "structure.shape_doc", "a shape_doc on a node that is not dynamic");
        cx.fix("set structure.dynamic to true, or clear structure.shape_doc");
    }
    let mut seen = HashSet::new();
    for (i, fact) in d.structure.facts.iter().enumerate() {
        let loc = if fact.name.is_empty() {
            format!("structure.facts[{i}]")
        } else {
            format!("structure.facts[{i}] ({})", fact.name)
        };
        if fact.name.trim().is_empty() {
            cx.add("WL141", Severity::Error, &loc, "a structure fact needs a name");
        } else if !seen.insert(fact.name.as_str()) {
            cx.add("WL141", Severity::Error, &loc, format!("duplicate structure fact {:?}", fact.name));
        }
        if !matches!(
            fact.datatype.as_str(),
            "int" | "float" | "number" | "bool" | "string" | "int_list" | "array" | "list" | "any" | "json"
        ) {
            cx.add(
                "WL141",
                Severity::Error,
                &loc,
                format!("structure fact {:?} has unknown type {:?}", fact.name, fact.datatype),
            );
        }
        if let Some(source) = &fact.source {
            let valid = if let Some(name) = source.strip_prefix("control:") {
                control_names.contains(name)
            } else if let Some(name) = source.strip_prefix("input:") {
                input_names.contains(name)
            } else {
                false
            };
            if !valid {
                cx.add(
                    "WL141",
                    Severity::Error,
                    &loc,
                    format!(
                        "structure fact {:?} comes from {source:?}, which is not a declared input or control",
                        fact.name
                    ),
                );
            }
        }
        if let (Some(lo), Some(hi)) = (fact.minimum, fact.maximum)
            && lo > hi
        {
            cx.add("WL141", Severity::Error, &loc, format!("minimum {lo} is above maximum {hi}"));
        }
        if let Some(options) = &fact.options
            && options.is_empty()
        {
            cx.add("WL141", Severity::Error, &loc, "a structure fact with an empty options list");
        }
        if let Some(default) = fact.default.as_ref().filter(|v| !v.is_null())
            && let Err(why) = fact_value_ok(fact, default)
        {
            cx.add(
                "WL141",
                Severity::Error,
                &loc,
                format!("structure fact {:?} has default {default}: {why}", fact.name),
            );
        }
    }
}

fn effects_capabilities(cx: &mut Ctx<'_>) {
    let d = cx.decl;
    let sandboxed = is_plugin_provider(&d.provider);
    for (field, items) in [("reads", &d.effects.reads), ("writes", &d.effects.writes)] {
        for (i, cap) in items.iter().enumerate() {
            let loc = format!("effects.{field}[{i}]");
            if !CAPABILITIES.contains(&cap.as_str()) {
                cx.add("WL181", Severity::Error, &loc, format!("unknown effect capability {cap:?}"));
                continue;
            }
            if sandboxed && !d.capabilities.iter().any(|c| c == cap) {
                cx.add(
                    "WL181",
                    Severity::Error,
                    &loc,
                    format!("effects.{field} uses {cap:?}, which the sandboxed provider's capabilities do not declare"),
                );
                cx.fix(format!("add {cap:?} to capabilities"));
            }
        }
    }
    for (flag, cap) in [("net", "net"), ("gpu", "gpu")] {
        let set = match flag {
            "net" => d.effects.net,
            _ => d.effects.gpu,
        };
        if set && sandboxed && !d.capabilities.iter().any(|c| c == cap) {
            cx.add(
                "WL181",
                Severity::Error,
                format!("effects.{flag}"),
                format!(
                    "effects.{flag} is set, but the sandboxed provider's capabilities do not declare {cap:?}"
                ),
            );
            cx.fix(format!("add {cap:?} to capabilities"));
        }
    }
}

fn port_value_fits(ty: &str, value: &J) -> bool {
    if value.is_null() {
        return true;
    }
    match ty.to_ascii_lowercase().as_str() {
        "int" => value.as_i64().is_some() || value.as_u64().is_some(),
        "float" | "number" => value.is_number(),
        "bool" => value.is_boolean(),
        "string" | "str" | "text" | "filepath" | "dirpath" | "pathbase" => value.is_string(),
        "list" | "dirpath_list" => value.is_array(),
        "dict" => value.is_object(),
        "json" | "dataframe" | "file_permissions" => value.is_object() || value.is_array(),
        "ndarray" => value.is_array() || value.is_number() || value.get("__array__").is_some(),
        _ => true,
    }
}

fn control_value_fits(c: &ControlDecl, value: &J) -> Result<(), String> {
    match c.kind.as_str() {
        "choice" => {
            let options = c.options.as_deref().unwrap_or(&[]);
            if !options.is_empty() && !options.iter().any(|o| &o.value == value) {
                let choices: Vec<String> =
                    options.iter().map(|o| format!("{} ({})", o.value, o.label)).collect();
                return Err(format!("{value} is not one of {}", choices.join(", ")));
            }
        }
        "int" => {
            if value.as_i64().is_none() && value.as_u64().is_none() {
                return Err(format!("must be int, got {value}"));
            }
        }
        "float" | "progress" => {
            if !value.is_number() {
                return Err(format!("must be a number, got {value}"));
            }
        }
        "bool" => {
            if !value.is_boolean() {
                return Err(format!("must be bool, got {value}"));
            }
        }
        "text" | "path" | "markdown" | "code" => {
            if !value.is_string() {
                return Err(format!("must be a string, got {value}"));
            }
        }
        "list" | "table" | "permission_tree" | "tree" if !value.is_array() => {
            return Err(format!("must be an array, got {value}"));
        }
        _ => {}
    }
    if let Some(x) = value.as_f64() {
        if let Some(lo) = c.minimum
            && x < lo
        {
            return Err(format!("{value} is below the declared minimum {lo}"));
        }
        if let Some(hi) = c.maximum
            && x > hi
        {
            return Err(format!("{value} is above the declared maximum {hi}"));
        }
    }
    Ok(())
}

fn meta(cx: &mut Ctx<'_>) {
    let m = &cx.decl.meta;
    let blank = |v: &Option<String>| v.as_deref().is_none_or(|s| s.trim().is_empty());
    let missing: Vec<&str> = [("name", &m.name), ("class", &m.class), ("description", &m.description)]
        .into_iter()
        .filter(|(_, v)| blank(v))
        .map(|(field, _)| field)
        .collect();
    for field in missing {
        cx.add("WL150", Severity::Warning, format!("meta.{field}"), format!("no {field}"));
    }
    if let Some(classes) = &cx.opts.classes {
        if let Some(class) = m.class.as_deref().filter(|s| !s.trim().is_empty()) {
            match classes.get(class) {
                None => {
                    let allowed: Vec<&str> = classes.keys().map(String::as_str).collect();
                    cx.add(
                        "WL151",
                        Severity::Warning,
                        "meta.class",
                        format!("class {class:?} is not in the agreed class list"),
                    );
                    cx.fix(format!("one of {}", allowed.join(", ")));
                }
                Some(groups) => match m.subclass.as_deref().filter(|s| !s.trim().is_empty()) {
                    Some(group) if !groups.iter().any(|g| g == group) => {
                        cx.add(
                            "WL151",
                            Severity::Warning,
                            "meta.subclass",
                            format!("group {group:?} is not in the agreed list for class {class:?}"),
                        );
                        cx.fix(format!("one of {}", groups.join(", ")));
                    }
                    None if !groups.is_empty() => {
                        cx.add(
                            "WL151",
                            Severity::Warning,
                            "meta.subclass",
                            format!("no group (subclass) for class {class:?}"),
                        );
                        cx.fix(format!("one of {}", groups.join(", ")));
                    }
                    _ => {}
                },
            }
        }
        bundled_naming(cx);
        bundled_style::check(cx.decl, cx.opts, &mut cx.out);
    }
}

const BANNED_LIBRARY_WORDS: [&str; 3] = ["numpy", "polars", "python"];

fn check_banned_words(cx: &mut Ctx<'_>, loc: &str, text: &str, allow_python_lang: bool) {
    let lower = text.to_ascii_lowercase();
    for word in BANNED_LIBRARY_WORDS {
        if word == "python" && allow_python_lang {
            continue;
        }
        if lower.contains(word) {
            cx.add("WL153", Severity::Warning, loc, format!("{loc} {text:?} names {word}"));
            cx.fix("name what the node does, not a library it does not use");
            break;
        }
    }
}

fn check_option_naming(
    cx: &mut Ctx<'_>,
    control_idx: usize,
    prefix: &str,
    options: &[weave_core::declaration::OptionDecl],
    allow_python_lang: bool,
) {
    for (j, opt) in options.iter().enumerate() {
        let base = format!("controls[{control_idx}].options{prefix}[{j}]");
        check_banned_words(cx, &format!("{base}.label"), &opt.label, allow_python_lang);
        if let Some(doc) = opt.doc.as_deref() {
            check_banned_words(cx, &format!("{base}.doc"), doc, allow_python_lang);
        }
        if !opt.children.is_empty() {
            check_option_naming(
                cx,
                control_idx,
                &format!("{prefix}[{j}].children"),
                &opt.children,
                allow_python_lang,
            );
        }
    }
}

fn bundled_naming(cx: &mut Ctx<'_>) {
    let d = cx.decl;
    if d.kind.ends_with("Node") {
        cx.add("WL153", Severity::Warning, "kind", format!("bundled kind {:?} ends in \"Node\"", d.kind));
        cx.fix("drop the \"Node\" suffix");
    }
    check_banned_words(cx, "kind", &d.kind, false);
    if let Some(name) = d.meta.name.as_deref() {
        check_banned_words(cx, "meta.name", name, false);
    }
    if let Some(class) = d.meta.class.as_deref() {
        check_banned_words(cx, "meta.class", class, false);
    }
    // Code nodes legitimately mention Python as a syntax-highlighted language
    // in example titles, control texts, choices, and port descriptions.
    let allow_python_lang = d.meta.subclass.as_deref() == Some("Code");
    for (i, ex) in d.examples.iter().enumerate() {
        if let Some(title) = ex.get("title").and_then(J::as_str) {
            check_banned_words(cx, &format!("examples[{i}].title"), title, allow_python_lang);
        }
    }
    for (i, c) in d.controls.iter().enumerate() {
        for (field, val) in [
            ("label", c.label.as_deref()),
            ("text", c.text.as_deref()),
            ("description", c.description.as_deref()),
            ("placeholder", c.placeholder.as_deref()),
            ("suffix", c.suffix.as_deref()),
        ] {
            if let Some(text) = val {
                check_banned_words(cx, &format!("controls[{i}].{field}"), text, allow_python_lang);
            }
        }
        if let Some(options) = &c.options {
            check_option_naming(cx, i, "", options, allow_python_lang);
        }
    }
    for (side, ports) in [("inputs", &d.inputs), ("outputs", &d.outputs)] {
        for (i, p) in ports.iter().enumerate() {
            check_banned_words(cx, &format!("{side}[{i}].description"), &p.description, allow_python_lang);
        }
    }
}

fn state(cx: &mut Ctx<'_>) {
    let d = cx.decl;
    if d.state.api < 1 {
        cx.add("WL170", Severity::Error, "state.api", format!("state api {} is below 1", d.state.api));
        cx.fix("set state.api to 1 or higher");
    }
    if !d.state.signature.is_empty() {
        let actual = d.signature();
        if actual != d.state.signature {
            cx.add(
                "WL170",
                Severity::Error,
                "state.signature",
                format!("the signature {} is not this declaration's ({actual})", d.state.signature),
            );
            cx.fix(format!("update state.signature to \"{actual}\" (or emit the declaration again)"));
        }
    }
}

const FOREIGN_PHRASES: &[(&str, &str)] = &[
    ("has no attribute", "has no attribute"),
    ("argument must be a string or a real number", "argument must be a string or a real number"),
    ("object is not callable", "object is not callable"),
    ("object is not iterable", "object is not iterable"),
    ("object is not subscriptable", "object is not subscriptable"),
    ("panicked at", "panicked at"),
    ("module 'numpy'", "module 'numpy'"),
    ("module \"numpy\"", "module \"numpy\""),
    ("module 'polars'", "module 'polars'"),
    ("module \"polars\"", "module \"polars\""),
    ("module 'python'", "module 'python'"),
    ("module \"python\"", "module \"python\""),
];

const FOREIGN_WORDS: &[(&str, &str)] = &[("nonetype", "NoneType"), ("traceback", "Traceback")];

fn find_foreign_phrase(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    for &(needle, label) in FOREIGN_PHRASES {
        if lower.contains(needle) {
            return Some(label);
        }
    }
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    for &(word, label) in FOREIGN_WORDS {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(word) {
            let abs = from + pos;
            let before_ok = abs == 0 || !lower[..abs].chars().next_back().is_some_and(is_word);
            let after_idx = abs + word.len();
            let after_ok =
                after_idx == lower.len() || !lower[after_idx..].chars().next().is_some_and(is_word);
            if before_ok && after_ok {
                return Some(label);
            }
            from = after_idx;
        }
    }
    None
}

fn examples(cx: &mut Ctx<'_>) {
    let d = cx.decl;
    let inputs: HashMap<&str, &weave_core::declaration::PortDecl> =
        d.inputs.iter().map(|p| (p.name.as_str(), p)).collect();
    let outputs: HashMap<&str, &weave_core::declaration::PortDecl> =
        d.outputs.iter().map(|p| (p.name.as_str(), p)).collect();
    let params: HashMap<&str, &ControlDecl> =
        d.controls.iter().filter(|c| c.is_value()).filter_map(|c| Some((c.name.as_deref()?, c))).collect();
    let dynamic = d.structure.dynamic;
    for (i, example) in d.examples.iter().enumerate() {
        let Some(obj) = example.as_object() else {
            cx.add("WL190", Severity::Error, format!("examples[{i}]"), "an example is an object");
            continue;
        };
        if let Some(err_text) = obj.get("error").and_then(J::as_str)
            && let Some(phrase) = find_foreign_phrase(err_text)
        {
            cx.add(
                "WL192",
                Severity::Warning,
                format!("examples[{i}].error"),
                format!(
                    "expected error {err_text:?} contains {phrase:?}, which comes from another language or runtime"
                ),
            );
            cx.fix("rewrite the message in plain words for Weave users without naming another language's runtime");
        }
        if let Some(t) = obj.get("tolerance")
            && (!t.is_number() || t.as_f64().is_some_and(|x| x < 0.0))
        {
            cx.add(
                "WL191",
                Severity::Error,
                format!("examples[{i}].tolerance"),
                format!("tolerance {t} is not a non-negative number"),
            );
        }
        if let Some(facts) = obj.get("facts") {
            if !facts.is_object() {
                cx.add("WL191", Severity::Error, format!("examples[{i}].facts"), "facts is an object");
            }
            if let Some(facts_obj) = facts.as_object() {
                if !dynamic && !facts_obj.is_empty() {
                    cx.add(
                        "WL191",
                        Severity::Error,
                        format!("examples[{i}].facts"),
                        "a static kind has no facts",
                    );
                }
                for (name, value) in facts_obj {
                    let loc = format!("examples[{i}].facts.{name}");
                    match d.structure.facts.iter().find(|f| f.name == *name) {
                        Some(fact) => {
                            if let Err(why) = fact_value_ok(fact, value) {
                                cx.add("WL191", Severity::Error, &loc, format!("fact {name:?} {why}"));
                            }
                        }
                        None if dynamic => cx.add(
                            "WL191",
                            Severity::Error,
                            &loc,
                            format!("fact {name:?} is not declared in structure.facts"),
                        ),
                        None => {}
                    }
                }
            }
        }
        let is_error_example = obj.get("error").is_some_and(J::is_string);
        let active_decl = if dynamic { crate::examples::active_declaration(d, obj).ok() } else { None };
        let (eff_inputs, eff_outputs, eff_params, allow_unknown) = if let Some(ref active) = active_decl {
            (
                active.inputs.iter().map(|p| (p.name.as_str(), p)).collect::<HashMap<_, _>>(),
                active.outputs.iter().map(|p| (p.name.as_str(), p)).collect::<HashMap<_, _>>(),
                active
                    .controls
                    .iter()
                    .filter(|c| c.is_value())
                    .filter_map(|c| Some((c.name.as_deref()?, c)))
                    .collect::<HashMap<_, _>>(),
                false,
            )
        } else {
            (inputs.clone(), outputs.clone(), params.clone(), dynamic)
        };
        let check_port_map = |cx: &mut Ctx<'_>,
                              part: &str,
                              ports: &HashMap<&str, &weave_core::declaration::PortDecl>,
                              values: &J| {
            let Some(values) = values.as_object() else {
                cx.add(
                    "WL190",
                    Severity::Error,
                    format!("examples[{i}].{part}"),
                    format!("{part} is an object"),
                );
                return;
            };
            let label = part.trim_end_matches('s');
            for (key, value) in values {
                let loc = format!("examples[{i}].{part}.{key}");
                if let Some(port) = ports.get(key.as_str()) {
                    if !is_error_example && !port_value_fits(&port.datatype, value) {
                        cx.add(
                            "WL191",
                            Severity::Error,
                            &loc,
                            format!("{label} {key:?} is {}, got {value}", port.datatype),
                        );
                    }
                } else if !allow_unknown {
                    cx.add(
                        "WL190",
                        Severity::Error,
                        format!("examples[{i}].{part}"),
                        format!("{key:?} is not one of the node's {part}"),
                    );
                }
            }
        };
        if let Some(values) = obj.get("inputs") {
            check_port_map(cx, "inputs", &eff_inputs, values);
        }
        if let Some(values) = obj.get("params") {
            let Some(params_obj) = values.as_object() else {
                cx.add("WL190", Severity::Error, format!("examples[{i}].params"), "params is an object");
                continue;
            };
            for (key, value) in params_obj {
                let loc = format!("examples[{i}].params.{key}");
                if let Some(control) = eff_params.get(key.as_str()) {
                    if !is_error_example && let Err(why) = control_value_fits(control, value) {
                        cx.add("WL191", Severity::Error, &loc, format!("param {key:?} {why}"));
                    }
                } else if !allow_unknown {
                    cx.add(
                        "WL190",
                        Severity::Error,
                        format!("examples[{i}].params"),
                        format!("{key:?} is not one of the node's params"),
                    );
                }
            }
        }
        if let Some(values) = obj.get("outputs") {
            check_port_map(cx, "outputs", &eff_outputs, values);
        }
    }
}

fn option_key(value: &J) -> String {
    match value {
        J::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn option_gaps(
    control: &str,
    prefix: &str,
    options: &[weave_core::declaration::OptionDecl],
    out: &mut Vec<String>,
) {
    for option in options {
        let path = format!("controls.{control}.options.{prefix}{}", option_key(&option.value));
        if option.doc.as_deref().is_none_or(|d| d.trim().is_empty()) {
            out.push(format!("{path}.doc"));
        }
        option_gaps(control, &format!("{prefix}{}.", option_key(&option.value)), &option.children, out);
    }
}

/// The documentation items *decl* still lacks: its summary and description,
/// each port description, each named control's description (actions included)
/// and each option's doc, and each structure fact's doc.
pub fn doc_gaps(decl: &Declaration) -> Vec<String> {
    let mut out = Vec::new();
    let blank = |s: &Option<String>| s.as_deref().is_none_or(|s| s.trim().is_empty());
    if blank(&decl.meta.summary) {
        out.push("meta.summary".into());
    }
    if blank(&decl.meta.description) {
        out.push("meta.description".into());
    }
    if decl.meta.aliases.is_empty() {
        out.push("meta.aliases".into());
    }
    for (side, ports) in [("inputs", &decl.inputs), ("outputs", &decl.outputs)] {
        for p in ports {
            if p.description.trim().is_empty() {
                out.push(format!("{side}.{}.description", p.name));
            }
        }
    }
    for c in &decl.controls {
        if c.is_layout() {
            continue;
        }
        let Some(name) = c.name.as_deref() else { continue };
        if c.description.as_deref().is_none_or(|d| d.trim().is_empty()) {
            out.push(format!("controls.{name}.description"));
        }
        if let Some(options) = &c.options {
            option_gaps(name, "", options, &mut out);
        }
    }
    if decl.structure.dynamic && blank(&decl.structure.shape_doc) {
        out.push("structure.shape_doc".into());
    }
    for fact in &decl.structure.facts {
        if fact.doc.as_deref().is_none_or(|d| d.trim().is_empty()) {
            out.push(format!("structure.facts.{}.doc", fact.name));
        }
    }
    out.sort();
    out.dedup();
    out
}

/// The documentation baseline for *decls*: `{"version": 1,
/// "undocumented": {kind: [items...]}}`, recording exactly what each kind
/// still lacks. Entries are sorted, so the baseline is stable.
pub fn docs_baseline(decls: &[Declaration]) -> J {
    let mut by_kind: std::collections::BTreeMap<&str, Vec<String>> = std::collections::BTreeMap::new();
    for decl in decls {
        let gaps = doc_gaps(decl);
        if !gaps.is_empty() {
            by_kind.entry(decl.kind.as_str()).or_default().extend(gaps);
        }
    }
    for gaps in by_kind.values_mut() {
        gaps.sort();
        gaps.dedup();
    }
    json!({"version": 1, "undocumented": by_kind})
}

fn parse_baseline(baseline: &J) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    let mut add = |kind: &str, item: &str| {
        if !kind.trim().is_empty() && !item.trim().is_empty() {
            out.push((kind.to_string(), item.to_string()));
        }
    };
    let value = baseline.get("undocumented").unwrap_or(baseline);
    match value {
        J::Object(map) => {
            for (kind, items) in map {
                let Some(items) = items.as_array() else {
                    return Err(format!("the documentation baseline's {kind:?} entry is not a list"));
                };
                for item in items {
                    let item = item.as_str().ok_or_else(|| {
                        format!("the documentation baseline's {kind:?} entry holds a non-string")
                    })?;
                    add(kind, item);
                }
            }
        }
        J::Array(items) => {
            for item in items {
                let item = item
                    .as_str()
                    .ok_or_else(|| "the documentation baseline's entries are strings".to_string())?;
                let Some((kind, location)) = item.split_once('\t').or_else(|| item.split_once(':')) else {
                    return Err(format!("baseline entry {item:?} is not `kind<TAB>item`"));
                };
                add(kind, location);
            }
        }
        _ => return Err("a documentation baseline is a JSON object or list".into()),
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// Check *decls* against a documentation baseline: missing documentation is
/// an error unless the baseline already lists it, and a baseline entry that
/// is no longer missing is an error too -- the baseline may only shrink.
pub fn check_docs(decls: &[Declaration], baseline: &J, opts: &Options) -> Result<Vec<Finding>, String> {
    let recorded = parse_baseline(baseline)?;
    let mut actual: Vec<(String, String)> = Vec::new();
    for decl in decls {
        for item in doc_gaps(decl) {
            actual.push((decl.kind.clone(), item));
        }
    }
    actual.sort();
    actual.dedup();
    let mut findings = Vec::new();
    for (kind, item) in &actual {
        if !recorded.iter().any(|(k, i)| k == kind && i == item) {
            findings.push(Finding {
                rule: "WL195".into(),
                severity: Severity::Error,
                plugin: opts.plugin.clone(),
                kind: kind.clone(),
                location: item.clone(),
                message: format!(
                    "{kind} is missing documentation for {item}, which the baseline does not list"
                ),
                fix: Some("document the missing item (the baseline may only shrink)".into()),
            });
        }
    }
    for (kind, item) in &recorded {
        if !actual.iter().any(|(k, i)| k == kind && i == item) {
            findings.push(Finding {
                rule: "WL196".into(),
                severity: Severity::Error,
                plugin: opts.plugin.clone(),
                kind: kind.clone(),
                location: item.clone(),
                message: format!(
                    "the documentation baseline lists {kind} {item}, but it is no longer missing: remove the stale entry"
                ),
                fix: Some("weave-lint --update-docs-baseline <baseline>".into()),
            });
        }
    }
    Ok(findings)
}

/// Check `(owner, type_name)` registrations for duplicate port type names
/// across crates or declarations (case-insensitive, `WL139`).
pub fn check_duplicate_type_names(registrations: &[(String, String)], opts: &Options) -> Vec<Finding> {
    let mut seen: HashMap<String, (&str, &str)> = HashMap::new();
    let mut out = Vec::new();
    for (owner, name) in registrations {
        let key = name.trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        if let Some(&(first_owner, first_name)) = seen.get(&key) {
            if first_owner != owner {
                out.push(Finding {
                    rule: "WL139".into(),
                    severity: Severity::Warning,
                    plugin: opts.plugin.clone(),
                    kind: owner.clone(),
                    location: format!("types.{name}"),
                    message: format!(
                        "type name {name:?} is already registered by {first_owner} (as {first_name:?})"
                    ),
                    fix: Some(
                        "use a distinct type name or reuse the existing shared type so nodes do not connect and reject each other's values"
                            .into(),
                    ),
                });
            }
        } else {
            seen.insert(key, (owner.as_str(), name.as_str()));
        }
    }
    out
}

/// Check a set of declarations: each one, each kind once, and each shown name once.
pub fn lint_all(decls: &[Declaration], opts: &Options) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mut seen_names: HashMap<String, &str> = HashMap::new();
    for (i, d) in decls.iter().enumerate() {
        out.extend(lint(d, opts));
        if let Some(first) = seen.insert(d.kind.as_str(), i) {
            out.push(Finding {
                rule: "WL102".into(),
                severity: Severity::Error,
                plugin: opts.plugin.clone(),
                kind: d.kind.clone(),
                location: format!("declarations[{i}]"),
                message: format!("kind {:?} is declared twice (also declarations[{first}])", d.kind),
                fix: None,
            });
        }
        if let Some(name) = d.meta.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            let key = name.to_ascii_lowercase();
            if let Some(first_kind) = seen_names.insert(key, d.kind.as_str())
                && first_kind != d.kind.as_str()
            {
                out.push(Finding {
                    rule: "WL152".into(),
                    severity: Severity::Warning,
                    plugin: opts.plugin.clone(),
                    kind: d.kind.clone(),
                    location: "meta.name".into(),
                    message: format!("name {name:?} is already shown by {first_kind}"),
                    fix: Some("give each node a distinct display name".into()),
                });
            }
        }
    }
    out
}

fn manifest_classes(manifest: &J) -> Result<&Map<String, J>, String> {
    manifest
        .get("classes")
        .and_then(J::as_object)
        .ok_or_else(|| "a state manifest has a \"classes\" object".to_string())
}

/// Check declarations against a state manifest (`node_state_manifest.json`:
/// `{"version": 2, "classes": {kind: {"state_api", "signature",
/// "declaration_signature", ...}}}`). The manifest's `signature` is the
/// Python source linter's; this compares `declaration_signature`, which
/// [`update_manifest`] records.
pub fn check_manifest(manifest: &J, decls: &[Declaration], opts: &Options) -> Result<Vec<Finding>, String> {
    let classes = manifest_classes(manifest)?;
    let by_kind: HashMap<&str, &Declaration> = decls.iter().map(|d| (d.kind.as_str(), d)).collect();
    let mut out = Vec::new();
    let finding =
        |rule: &str, severity, kind: &str, location: String, message: String, fix: Option<&str>| Finding {
            rule: rule.into(),
            severity,
            plugin: opts.plugin.clone(),
            kind: kind.into(),
            location,
            message,
            fix: fix.map(str::to_string),
        };
    for (kind, entry) in classes {
        let loc = format!("manifest.classes.{kind}");
        let Some(decl) = by_kind.get(kind.as_str()) else {
            let suite_note = entry
                .get("suite")
                .and_then(J::as_str)
                .filter(|s| !s.is_empty())
                .map(|s| format!(" (suite {s})"))
                .unwrap_or_default();
            out.push(finding(
                "WL501",
                Severity::Warning,
                kind,
                loc,
                format!("{kind}{suite_note} is in the state manifest but was not in the checked declarations"),
                Some("remove it from the manifest if retired, load its plugin, or pass all declarations when checking a subset"),
            ));
            continue;
        };
        let recorded_api = entry.get("state_api").and_then(J::as_i64).unwrap_or(1);
        let api = decl.state.api;
        if api < recorded_api {
            out.push(finding(
                "WL503",
                Severity::Error,
                kind,
                loc.clone(),
                format!("state_api {api} is below the manifest's {recorded_api}"),
                None,
            ));
            continue;
        }
        let Some(recorded) = entry.get("declaration_signature").and_then(J::as_str) else {
            out.push(finding(
                "WL504",
                Severity::Info,
                kind,
                loc,
                "the manifest records no declaration signature for it yet".into(),
                Some("weave-lint --manifest <file> --update-manifest"),
            ));
            continue;
        };
        if recorded != decl.signature() {
            if api == recorded_api {
                out.push(finding(
                    "WL502",
                    Severity::Error,
                    kind,
                    loc,
                    format!("what {kind} saves changed shape, and its state_api is still {api}"),
                    Some("bump node_state_api (and migrate old saves), then update the manifest"),
                ));
            } else {
                out.push(finding(
                    "WL503",
                    Severity::Info,
                    kind,
                    loc,
                    format!("state_api went {recorded_api} -> {api}: record the new shape"),
                    Some("weave-lint --manifest <file> --update-manifest"),
                ));
            }
        } else if api != recorded_api {
            out.push(finding(
                "WL503",
                Severity::Info,
                kind,
                loc,
                format!("state_api went {recorded_api} -> {api} with the same shape"),
                Some("weave-lint --manifest <file> --update-manifest"),
            ));
        }
    }
    for decl in decls {
        if !classes.contains_key(&decl.kind) {
            out.push(finding(
                "WL504",
                Severity::Info,
                &decl.kind,
                format!("manifest.classes.{}", decl.kind),
                format!("{} is not in the state manifest", decl.kind),
                Some("weave-lint --manifest <file> --update-manifest"),
            ));
        }
    }
    Ok(out)
}

/// The manifest with every declaration's signature and state api recorded
/// (entries the declarations do not cover are kept as they are; new kinds
/// are added in sorted order after them).
pub fn update_manifest(manifest: &J, decls: &[Declaration]) -> Result<J, String> {
    let mut manifest = manifest.clone();
    manifest_classes(&manifest)?;
    let classes = manifest.get_mut("classes").and_then(J::as_object_mut).expect("checked");
    let mut sorted: Vec<&Declaration> = decls.iter().collect();
    sorted.sort_by(|a, b| a.kind.cmp(&b.kind));
    for decl in sorted {
        let entry = classes.entry(decl.kind.clone()).or_insert_with(|| json!({"suite": decl.module}));
        if let Some(obj) = entry.as_object_mut() {
            obj.insert("state_api".into(), json!(decl.state.api));
            obj.insert("declaration_signature".into(), json!(decl.signature()));
        }
    }
    Ok(manifest)
}

/// Every field `weave_core::declaration::Meta` knows.
pub const KNOWN_META_FIELDS: [&str; 13] = [
    "name",
    "class",
    "subclass",
    "summary",
    "description",
    "tags",
    "aliases",
    "icon",
    "class_icon",
    "subclass_icon",
    "title",
    "version",
    "supersedes",
];

fn levenshtein(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0usize; b_chars.len() + 1];
    for (i, ac) in a.chars().enumerate() {
        curr[0] = i + 1;
        for (j, &bc) in b_chars.iter().enumerate() {
            let cost = usize::from(ac != bc);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_chars.len()]
}

fn nearest_meta_field(key: &str) -> &'static str {
    let lower = key.to_ascii_lowercase();
    if let Some(&suffix_hit) = KNOWN_META_FIELDS.iter().find(|&&known| lower.ends_with(&format!("_{known}")))
    {
        return suffix_hit;
    }
    if lower.len() >= 3
        && let Some(&prefix_hit) = KNOWN_META_FIELDS.iter().find(|&&known| known.starts_with(&lower))
    {
        return prefix_hit;
    }
    KNOWN_META_FIELDS
        .iter()
        .copied()
        .min_by_key(|&known| (levenshtein(&lower, known), known))
        .unwrap_or("name")
}

fn raw_declaration_list(value: &J) -> Result<Vec<&J>, String> {
    match value {
        J::Array(items) => Ok(items.iter().collect()),
        J::Object(obj) if obj.contains_key("declarations") => {
            Ok(obj["declarations"].as_array().ok_or("\"declarations\" is a list")?.iter().collect())
        }
        other => Ok(vec![other]),
    }
}

/// Check raw JSON declaration text for unknown fields inside `meta` (`WL154`),
/// which deserializing into [`Declaration`] would otherwise drop silently.
pub fn unknown_meta_fields(text: &str, opts: &Options) -> Result<Vec<Finding>, String> {
    let value: J = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for raw in raw_declaration_list(&value)? {
        let Some(obj) = raw.as_object() else { continue };
        let Some(meta) = obj.get("meta").and_then(J::as_object) else { continue };
        let kind = obj.get("kind").and_then(J::as_str).unwrap_or("").to_string();
        let mut keys: Vec<&String> = meta.keys().collect();
        keys.sort();
        for key in keys {
            if KNOWN_META_FIELDS.contains(&key.as_str()) {
                continue;
            }
            let nearest = nearest_meta_field(key);
            out.push(Finding {
                rule: "WL154".into(),
                severity: Severity::Warning,
                plugin: opts.plugin.clone(),
                kind: kind.clone(),
                location: format!("meta.{key}"),
                message: format!(
                    "unknown field {key:?} in meta is dropped (nearest known field: {nearest:?})"
                ),
                fix: Some(format!(
                    "rename to {nearest:?} or remove it (known fields: {})",
                    KNOWN_META_FIELDS.join(", ")
                )),
            });
        }
    }
    Ok(out)
}

/// Declarations from JSON text: one declaration, a list of them, or
/// `{"declarations": [...]}`.
pub fn parse_declarations(text: &str) -> Result<Vec<Declaration>, String> {
    let value: J = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let list = match value {
        J::Array(items) => items,
        J::Object(ref obj) if obj.contains_key("declarations") => {
            obj["declarations"].as_array().cloned().ok_or("\"declarations\" is a list")?
        }
        other => vec![other],
    };
    list.into_iter().map(|v| serde_json::from_value(v).map_err(|e| e.to_string())).collect()
}

/// Findings as SARIF 2.1.0, for editors and CI.
pub fn to_sarif(findings: &[Finding]) -> J {
    let rules: Vec<J> = RULES
        .iter()
        .map(|(id, severity, text)| {
            json!({"id": id, "shortDescription": {"text": text},
                   "defaultConfiguration": {"level": severity.sarif_level()}})
        })
        .collect();
    let results: Vec<J> = findings
        .iter()
        .map(|f| {
            let mut message = f.message.clone();
            if let Some(fix) = &f.fix {
                message.push_str(&format!(" (fix: {fix})"));
            }
            json!({
                "ruleId": f.rule,
                "level": f.severity.sarif_level(),
                "message": {"text": message},
                "locations": [{"logicalLocations": [{
                    "fullyQualifiedName": format!("{}/{}/{}", f.plugin, f.kind, f.location),
                    "kind": "member"
                }]}],
            })
        })
        .collect();
    json!({
        "version": "2.1.0",
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "runs": [{"tool": {"driver": {"name": "weave-lint", "informationUri":
                  "https://github.com/opticsWolf/Weave", "rules": rules}},
                  "results": results}],
    })
}

/// `error  WL121  plugin/Kind  controls[2] (count): message (fix: ...)`.
pub fn to_text(findings: &[Finding]) -> String {
    let mut out = String::new();
    for f in findings {
        let who = if f.plugin.is_empty() { f.kind.clone() } else { format!("{}/{}", f.plugin, f.kind) };
        out.push_str(&format!("{:<8}{}  {}  {}: {}", f.severity.name(), f.rule, who, f.location, f.message));
        if let Some(fix) = &f.fix {
            out.push_str(&format!(" (fix: {fix})"));
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use weave_core::declaration::{OptionDecl, PortDecl, ShowWhen, StructureDecl, StructureFact};
    use weave_core::kernels::Catalog;

    fn clean() -> Declaration {
        let mut d = Declaration {
            format: FORMAT.into(),
            kind: "Mixer".into(),
            module: "tests".into(),
            execution: "active".into(),
            inputs: vec![PortDecl { name: "a".into(), datatype: "float".into(), ..Default::default() }],
            outputs: vec![PortDecl { name: "out".into(), datatype: "float".into(), ..Default::default() }],
            controls: vec![
                ControlDecl {
                    kind: "float".into(),
                    name: Some("a".into()),
                    role: Some("BIDIRECTIONAL".into()),
                    datatype: Some("float".into()),
                    default: Some(json!(0.5)),
                    minimum: Some(0.0),
                    maximum: Some(1.0),
                    step: Some(0.1),
                    ..Default::default()
                },
                ControlDecl { kind: "separator".into(), ..Default::default() },
                ControlDecl {
                    kind: "choice".into(),
                    name: Some("mode".into()),
                    role: Some("INTERNAL".into()),
                    datatype: Some("string".into()),
                    default: Some(json!("x")),
                    options: Some(vec![
                        OptionDecl { label: "X".into(), value: json!("x"), ..Default::default() },
                        OptionDecl { label: "Y".into(), value: json!("y"), ..Default::default() },
                    ]),
                    ..Default::default()
                },
                ControlDecl {
                    kind: "int".into(),
                    name: Some("n".into()),
                    role: Some("INTERNAL".into()),
                    datatype: Some("int".into()),
                    default: Some(json!(1)),
                    show_when: Some(ShowWhen { control: "mode".into(), values: vec![json!("y")] }),
                    ..Default::default()
                },
            ],
            meta: weave_core::declaration::Meta {
                name: Some("Mixer".into()),
                class: Some("Test".into()),
                description: Some("mixes".into()),
                ..Default::default()
            },
            state: weave_core::declaration::StateDecl { api: 1, signature: String::new() },
            ..Default::default()
        };
        d.state.signature = d.signature();
        d
    }

    fn rules(findings: &[Finding]) -> Vec<String> {
        findings.iter().map(|f| f.rule.clone()).collect()
    }

    #[test]
    fn a_clean_declaration_has_no_findings() {
        assert_eq!(lint(&clean(), &Options::default()), vec![]);
    }

    #[test]
    fn a_control_view_is_checked_against_the_node() {
        let with = |view: J, owns: &[&str]| {
            let mut d = clean();
            d.controls.push(ControlDecl {
                kind: "x-lab.mix".into(),
                name: Some("mix".into()),
                role: Some("DISPLAY".into()),
                datatype: Some("any".into()),
                persisted: Some(false),
                view: Some(json!({"format": "weave-control-view-1", "root": view})),
                owns: Some(owns.iter().map(|s| s.to_string()).collect()),
                ..Default::default()
            });
            d.state.signature = d.signature();
            lint(&d, &Options::default())
        };
        let fine = json!({"column": [{"slider": {"bind": "a"}}, {"segmented": {"bind": "mode"}}]});
        assert_eq!(with(fine.clone(), &["a", "mode"]), vec![]);
        assert_eq!(rules(&with(fine, &["a", "mode", "n"])), ["WL134"], "n is not in the view");
        let wrong = with(json!({"slider": {"bind": "mode"}}), &[]);
        assert_eq!((rules(&wrong), wrong[0].severity), (vec!["WL132".to_string()], Severity::Error));
        assert!(wrong[0].message.contains("root.slider"), "{}", wrong[0].message);
    }

    #[test]
    fn the_control_schema_is_checked() {
        let mut d = clean();
        d.controls[0].minimum = Some(2.0); // above the maximum
        d.controls[2].default = Some(json!("z")); // not an option
        d.controls[3].show_when = Some(ShowWhen { control: "mode".into(), values: vec![json!("w")] });
        d.controls[1].name = Some("rule".into()); // a named separator
        d.controls.push(ControlDecl {
            kind: "action".into(),
            name: Some("out".into()), // an output's name, and no handler
            role: Some("ACTION".into()),
            ..Default::default()
        });
        d.controls.push(ControlDecl { kind: "slider".into(), name: Some("s".into()), ..Default::default() });
        d.controls.push(ControlDecl {
            kind: "path".into(),
            name: Some("where".into()),
            mode: Some("anywhere".into()),
            default: Some(json!(3)),
            ..Default::default()
        });
        d.controls.push(ControlDecl {
            kind: "display".into(),
            name: Some("notes".into()),
            role: Some("DISPLAY".into()),
            format: Some("html".into()),
            ..Default::default()
        });
        d.state.signature = d.signature();
        let got = rules(&lint(&d, &Options::default()));
        for rule in ["WL121", "WL122", "WL123", "WL114", "WL111", "WL124", "WL120", "WL128", "WL126", "WL129"]
        {
            assert!(got.iter().any(|r| r == rule), "{rule} in {got:?}");
        }
    }

    #[test]
    fn lines_are_a_plain_displays_1_to_4() {
        let with = |kind: &str, format: Option<&str>, lines: Option<i64>| {
            let mut d = clean();
            d.controls.push(ControlDecl {
                kind: kind.into(),
                name: Some("shown".into()),
                role: Some("DISPLAY".into()),
                datatype: Some("any".into()),
                format: format.map(Into::into),
                lines,
                ..Default::default()
            });
            let got = lint(&d, &Options::default());
            let hits: Vec<Finding> = got.into_iter().filter(|f| f.rule == "WL129").collect();
            for f in &hits {
                assert_eq!(f.severity, Severity::Error, "{}", f.message);
            }
            hits.into_iter().map(|f| f.message).collect::<Vec<_>>()
        };
        let display = "display";
        assert!(with(display, None, None).is_empty());
        assert!(with(display, Some("plain"), Some(1)).is_empty());
        assert!(with(display, Some("plain"), Some(4)).is_empty());
        for n in [0, 5, -1] {
            let msgs = with(display, Some("plain"), Some(n));
            assert_eq!(msgs.len(), 1, "{n}: {msgs:?}");
            assert!(msgs[0].contains("1 to 4"), "{msgs:?}");
        }
        let msgs = with(display, Some("markdown"), Some(2));
        assert_eq!(msgs.len(), 1, "{msgs:?}");
        assert!(msgs[0].contains("plain display"), "{msgs:?}");
        let msgs = with("float", None, Some(2));
        assert_eq!(msgs.len(), 1, "{msgs:?}");
        assert!(msgs[0].contains("plain display"), "{msgs:?}");
    }

    #[test]
    fn only_an_action_has_an_icon_and_a_known_tone() {
        let with = |c: ControlDecl| {
            let mut d = clean();
            d.controls.push(c);
            let got = lint(&d, &Options::default());
            got.into_iter().filter(|f| f.rule == "WL142").map(|f| f.message).collect::<Vec<_>>()
        };
        let action = |label: &str, icon: Option<&str>, tone: Option<&str>, icon_only: bool| ControlDecl {
            kind: "action".into(),
            name: Some("press".into()),
            label: Some(label.into()),
            role: Some("ACTION".into()),
            datatype: Some("any".into()),
            on_click: Some("go".into()),
            icon: icon.map(Into::into),
            tone: tone.map(Into::into),
            icon_only: Some(icon_only),
            ..Default::default()
        };
        assert!(with(action("Save", None, None, true)).is_empty());
        assert!(with(action("Mine", Some("star"), Some("warning"), true)).is_empty());
        assert!(with(action("Mine", None, None, false)).is_empty());
        let msgs = with(action("Mine", None, Some("red"), true));
        assert_eq!(msgs.len(), 2, "{msgs:?}");
        let text = ControlDecl {
            kind: "text".into(),
            name: Some("t".into()),
            icon: Some("star".into()),
            ..Default::default()
        };
        assert_eq!(with(text), ["only an action takes icon, not a text"]);
    }

    #[test]
    fn a_list_adds_through_a_file_or_folder_dialog_only() {
        for (mode, flagged) in
            [(None, false), (Some("folder"), false), (Some("file"), false), (Some("save_file"), true)]
        {
            let mut d = clean();
            d.controls.push(ControlDecl {
                kind: "list".into(),
                name: Some("roots".into()),
                role: Some("INTERNAL".into()),
                mode: mode.map(Into::into),
                default: Some(json!([])),
                ..Default::default()
            });
            d.state.signature = d.signature();
            let got = rules(&lint(&d, &Options::default()));
            assert_eq!(got.iter().any(|r| r == "WL128"), flagged, "{mode:?}: {got:?}");
        }
    }

    #[test]
    fn roles_follow_the_ports() {
        let mut d = clean();
        d.controls[0].role = Some("INTERNAL".into()); // backs input "a"
        d.controls[2].role = Some("BIDIRECTIONAL".into()); // no input "mode"
        let got = lint(&d, &Options::default());
        assert_eq!(rules(&got), ["WL125", "WL125"], "{got:#?}");
    }

    #[test]
    fn wl140_ignores_empty_shape_doc_and_wl170_wl501_give_clear_fixes() {
        let mut d = clean();
        d.structure.shape_doc = Some(String::new());
        d.state.signature = d.signature();
        assert!(!rules(&lint(&d, &Options::default())).iter().any(|r| r == "WL140"));

        d.structure.shape_doc = Some("   ".into());
        assert!(!rules(&lint(&d, &Options::default())).iter().any(|r| r == "WL140"));

        d.structure.shape_doc = Some("One port per axis.".into());
        let wl140 = lint(&d, &Options::default());
        let f140 = wl140.iter().find(|f| f.rule == "WL140").unwrap();
        assert!(f140.fix.as_deref().is_some_and(|s| s.contains("shape_doc")), "{f140:?}");

        d.structure.shape_doc = None;
        d.state.api = 0;
        d.state.signature = "sha256:bad".into();
        let wl170: Vec<_> = lint(&d, &Options::default()).into_iter().filter(|f| f.rule == "WL170").collect();
        assert_eq!(wl170.len(), 2, "{wl170:#?}");
        assert!(wl170.iter().all(|f| f.fix.is_some()), "{wl170:#?}");
        assert!(wl170[1].fix.as_deref().unwrap().contains(&d.signature()), "{wl170:#?}");

        let manifest = json!({"version": 2, "classes": {"OldNode": {"state_api": 1, "suite": "my.plugin"}}});
        let m_findings = check_manifest(&manifest, &[], &Options::default()).unwrap();
        assert_eq!(m_findings.len(), 1);
        assert_eq!(m_findings[0].rule, "WL501");
        assert!(m_findings[0].message.contains("my.plugin"), "{m_findings:?}");
        assert!(m_findings[0].fix.as_deref().is_some_and(|s| s.contains("subset")), "{m_findings:?}");
    }

    #[test]
    fn structure_types_and_a_stale_signature_are_checked() {
        let mut d = clean();
        d.structure = StructureDecl { keys: vec!["nope".into()], dynamic: true, ..Default::default() };
        d.outputs[0].datatype = "Float".into();
        let opts = Options { known_types: Some(HashSet::from(["float".to_string()])), ..Default::default() };
        let got = rules(&lint(&d, &opts));
        for rule in ["WL140", "WL130", "WL170"] {
            assert!(got.iter().any(|r| r == rule), "{rule} in {got:?}");
        }
    }

    #[test]
    fn a_state_manifest_catches_a_shape_change_without_a_bump() {
        let d = clean();
        let manifest =
            json!({"version": 2, "classes": {"Mixer": {"state_api": 1}, "Gone": {"state_api": 1}}});
        let first = check_manifest(&manifest, std::slice::from_ref(&d), &Options::default()).unwrap();
        assert_eq!(rules(&first), ["WL504", "WL501"], "unrecorded, and a vanished class");
        let recorded = update_manifest(&manifest, std::slice::from_ref(&d)).unwrap();
        assert!(
            check_manifest(&recorded, std::slice::from_ref(&d), &Options::default())
                .unwrap()
                .iter()
                .all(|f| f.kind == "Gone")
        );

        let mut changed = d.clone();
        changed.controls[3].name = Some("count".into()); // a saved value renamed
        changed.state.signature = changed.signature();
        let got = check_manifest(&recorded, &[changed.clone()], &Options::default()).unwrap();
        assert!(rules(&got).iter().any(|r| r == "WL502"), "{got:?}");
        changed.state.api = 2;
        let got = check_manifest(&recorded, &[changed], &Options::default()).unwrap();
        assert!(
            !rules(&got).iter().any(|r| r == "WL502") && got.iter().any(|f| f.severity == Severity::Info)
        );
    }

    #[test]
    fn native_kernels_declare_themselves_clean_but_for_metadata() {
        let catalog = Catalog::builtin();
        for kind in catalog.kinds() {
            let entry = catalog.get(kind).unwrap();
            let errors: Vec<Finding> = lint(&entry.declaration, &Options::default())
                .into_iter()
                .filter(|f| f.severity != Severity::Info)
                .collect();
            assert!(errors.is_empty(), "{kind}: {errors:#?}");
        }
    }

    #[test]
    fn extension_control_kinds_pass_or_fail_wl120_as_specified() {
        for good in ["x-acme.custom_slider", "x-acme.gauge", "x-acme.rotary"] {
            let mut d = clean();
            d.controls.push(ControlDecl {
                kind: good.into(),
                name: Some("ext".into()),
                role: Some("INTERNAL".into()),
                datatype: Some("float".into()),
                default: Some(json!(1.0)),
                ..Default::default()
            });
            d.state.signature = d.signature();
            let got = lint(&d, &Options::default());
            assert!(!rules(&got).iter().any(|r| r == "WL120"), "{good}: {got:?}");
        }
        for bad in ["bogus_kind", "x-", "x-.slider", "x-acme", "x-Acme.Slider"] {
            let mut d = clean();
            d.controls.push(ControlDecl {
                kind: bad.into(),
                name: Some("ext".into()),
                role: Some("INTERNAL".into()),
                ..Default::default()
            });
            d.state.signature = d.signature();
            let got = lint(&d, &Options::default());
            assert!(rules(&got).iter().any(|r| r == "WL120"), "{bad}: {got:?}");
        }
    }

    #[test]
    fn plugin_kinds_may_be_dotted_but_bundled_kinds_stay_plain() {
        for provider in ["python", "wasm", "process"] {
            for kind in ["bobine.convert", "craie.search", "acme.node_2"] {
                let mut d = clean();
                d.provider = provider.into();
                d.kind = kind.into();
                d.state.signature = d.signature();
                let got = rules(&lint(&d, &Options::default()));
                assert!(!got.iter().any(|r| r == "WL101"), "{provider}/{kind}: {got:?}");
            }
            for bad in
                [".convert", "bobine.", "bobine..convert", "a.b.c", "bobine.con-vert", "bobine.con vert"]
            {
                let mut d = clean();
                d.provider = provider.into();
                d.kind = bad.into();
                d.state.signature = d.signature();
                let got = rules(&lint(&d, &Options::default()));
                assert!(got.iter().any(|r| r == "WL101"), "{provider}/{bad}: {got:?}");
            }
        }
        for kind in ["ArrayMath", "Mixer"] {
            let mut d = clean();
            d.provider = "native".into();
            d.kind = kind.into();
            d.state.signature = d.signature();
            assert!(!rules(&lint(&d, &Options::default())).iter().any(|r| r == "WL101"));
        }
        for provider in ["native", ""] {
            let mut d = clean();
            d.provider = provider.into();
            d.kind = "bobine.convert".into();
            d.state.signature = d.signature();
            let got = rules(&lint(&d, &Options::default()));
            assert!(got.iter().any(|r| r == "WL101"), "{provider:?}: {got:?}");
        }
    }

    #[test]
    fn sarif_and_one_kind_once() {
        let d = clean();
        let got = lint_all(&[d.clone(), d], &Options { plugin: "weave".into(), ..Default::default() });
        assert_eq!(rules(&got), ["WL102"]);
        let sarif = to_sarif(&got);
        assert_eq!(sarif["runs"][0]["results"][0]["ruleId"], "WL102");
        assert_eq!(
            sarif["runs"][0]["results"][0]["locations"][0]["logicalLocations"][0]["fullyQualifiedName"],
            "weave/Mixer/declarations[1]"
        );
    }

    #[test]
    fn effects_must_agree_with_sandboxed_capabilities() {
        let mut d = clean();
        d.provider = "wasm".into();
        d.effects.writes = vec!["fs".into()];
        d.effects.reads = vec!["net".into()];
        d.effects.net = true;
        d.state.signature = d.signature();
        let got = rules(&lint(&d, &Options::default()));
        assert_eq!(got.iter().filter(|r| *r == "WL181").count(), 3, "{got:?}");

        d.capabilities = vec!["fs".into(), "net".into()];
        d.state.signature = d.signature();
        let got = rules(&lint(&d, &Options::default()));
        assert!(!got.iter().any(|r| r == "WL181"), "{got:?}");
    }

    #[test]
    fn structure_facts_must_fit_their_sources_ranges_and_defaults() {
        let mut d = clean();
        d.structure = StructureDecl {
            keys: vec!["n".into()],
            dynamic: true,
            facts: vec![StructureFact {
                name: "n".into(),
                datatype: "int".into(),
                source: Some("control:n".into()),
                minimum: Some(1.0),
                maximum: Some(8.0),
                options: None,
                default: Some(json!(1)),
                doc: Some("Count.".into()),
            }],
            shape_doc: Some("One per count.".into()),
        };
        d.state.signature = d.signature();
        assert!(!rules(&lint(&d, &Options::default())).iter().any(|r| r.starts_with("WL14")));

        d.structure.facts[0].source = Some("control:missing".into());
        d.structure.facts[0].minimum = Some(5.0);
        d.structure.facts[0].maximum = Some(1.0);
        d.structure.facts[0].options = Some(vec![json!(2)]);
        d.structure.facts[0].default = Some(json!(9));
        let got = rules(&lint(&d, &Options::default()));
        assert!(got.iter().any(|r| r == "WL141"), "{got:?}");
    }

    #[test]
    fn examples_are_checked_against_ports_controls_choices_and_facts() {
        let mut d = clean();
        d.controls[3].minimum = Some(0.0);
        d.controls[3].maximum = Some(5.0);
        d.examples = vec![json!({"title": "good", "facts": {}, "inputs": {"a": 1.0},
                   "params": {"mode": "y", "n": 3}, "outputs": {"out": 2.0}, "tolerance": 1e-9})];
        d.state.signature = d.signature();
        assert!(!rules(&lint(&d, &Options::default())).iter().any(|r| r.starts_with("WL19")));

        d.examples.push(json!({
            "title": "bad", "facts": {"x": 1},
            "inputs": {"a": "no", "ghost": 1},
            "params": {"mode": "z", "n": 9, "missing": 1},
            "outputs": {"out": "no", "extra": 1}
        }));
        d.state.signature = d.signature();
        let got = rules(&lint(&d, &Options::default()));
        assert!(got.iter().any(|r| r == "WL190"), "{got:?}");
        assert!(got.iter().any(|r| r == "WL191"), "{got:?}");

        let mut dyn_decl = clean();
        dyn_decl.structure = StructureDecl {
            keys: vec!["n".into()],
            dynamic: true,
            facts: vec![StructureFact {
                name: "n".into(),
                datatype: "int".into(),
                source: Some("control:n".into()),
                minimum: Some(1.0),
                maximum: Some(8.0),
                options: None,
                default: Some(json!(1)),
                doc: Some("Count.".into()),
            }],
            shape_doc: Some("One per count.".into()),
        };
        dyn_decl.examples = vec![
            json!({"inputs": {}, "params": {"n": 2}, "facts": {"n": 2}, "outputs": {"out": 2.0}}),
            json!({"inputs": {}, "params": {"n": 2}, "facts": {"n": 99}, "outputs": {"out": 2.0}}),
        ];
        dyn_decl.state.signature = dyn_decl.signature();
        let got = rules(&lint(&dyn_decl, &Options::default()));
        assert!(got.iter().any(|r| r == "WL191"), "{got:?}");

        // Error examples may carry values that do not fit the declared type
        // or choice, while unknown port names still fail WL190.
        let mut err_decl = clean();
        err_decl.examples = vec![json!({
            "title": "wrong type and unknown choice are allowed on error examples",
            "inputs": {"a": "not a number"},
            "params": {"mode": "bogus"},
            "error": "Bad input."
        })];
        err_decl.state.signature = err_decl.signature();
        let got = rules(&lint(&err_decl, &Options::default()));
        assert!(!got.iter().any(|r| r == "WL191"), "{got:?}");
        assert!(!got.iter().any(|r| r == "WL190"), "{got:?}");

        err_decl.examples.push(json!({
            "title": "unknown port stays WL190 even on error examples",
            "inputs": {"ghost": 1},
            "error": "Bad input."
        }));
        err_decl.state.signature = err_decl.signature();
        let got = rules(&lint(&err_decl, &Options::default()));
        assert!(got.iter().any(|r| r == "WL190"), "{got:?}");
    }

    #[test]
    fn wl191_rejects_list_as_dict_and_checks_dynamic_input_ports() {
        assert!(!port_value_fits("dict", &json!([1, 2, 3])));
        assert!(port_value_fits("dict", &json!({"a": 1})));

        // Dynamic bundled node `JoinText` has dynamic input ports `part_0`, `part_1`, ...
        let catalog = bundled_catalog();
        let mut decl = catalog.get("JoinText").expect("JoinText is bundled").declaration.clone();
        decl.examples = vec![json!({
            "title": "bad dynamic port",
            "facts": {"count": 2},
            "inputs": {"part_0": "ok", "part_1": "ok", "part_99": "nope"},
            "outputs": {"text": "ok"}
        })];
        decl.state.signature = decl.signature();
        let got = rules(&lint(&decl, &Options::default()));
        assert!(got.iter().any(|r| r == "WL190"), "{got:?}");

        // Dynamic bundled node `MultiFloat` has dynamic output ports `float_0`, ... of type float.
        let mut multi = catalog.get("MultiFloat").expect("MultiFloat is bundled").declaration.clone();
        multi.examples = vec![json!({
            "title": "wrong type on dynamic port",
            "facts": {"count": 2},
            "inputs": {},
            "outputs": {"float_0": "not a number"}
        })];
        multi.state.signature = multi.signature();
        let got = rules(&lint(&multi, &Options::default()));
        assert!(got.iter().any(|r| r == "WL191"), "{got:?}");
    }

    #[test]
    fn the_documentation_ratchet_only_shrinks() {
        let d = clean();
        let gaps = doc_gaps(&d);
        assert!(gaps.contains(&"inputs.a.description".to_string()), "{gaps:?}");
        assert!(!gaps.contains(&"meta.description".to_string()), "{gaps:?}");
        let baseline = docs_baseline(std::slice::from_ref(&d));
        let check = check_docs(std::slice::from_ref(&d), &baseline, &Options::default()).unwrap();
        assert!(check.is_empty(), "{check:#?}");

        let mut missing = baseline.clone();
        missing["undocumented"]["Mixer"]
            .as_array_mut()
            .unwrap()
            .retain(|item| item != "inputs.a.description");
        let got = check_docs(std::slice::from_ref(&d), &missing, &Options::default()).unwrap();
        assert_eq!(rules(&got), ["WL195"], "{got:#?}");

        let mut stale = baseline.clone();
        stale["undocumented"]["Mixer"].as_array_mut().unwrap().push(json!("meta.name"));
        let got = check_docs(std::slice::from_ref(&d), &stale, &Options::default()).unwrap();
        assert_eq!(rules(&got), ["WL196"], "{got:#?}");

        let mut documented = d.clone();
        documented.inputs[0].description = "Value.".into();
        let got = check_docs(&[documented], &baseline, &Options::default()).unwrap();
        let stale: Vec<&Finding> = got.iter().filter(|f| f.rule == "WL196").collect();
        assert!(stale.iter().any(|f| f.location == "inputs.a.description"), "{got:#?}");
    }

    #[test]
    fn tier2_checks_expected_error_examples() {
        use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
        use weave_core::value::ValueMap;
        struct Fail;
        impl Kernel for Fail {
            fn compute(&mut self, _: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
                Err(KernelError::new("bad input"))
            }
        }
        let mut catalog = Catalog::builtin();
        let decl: Declaration = serde_json::from_value(json!({
            "format": FORMAT,
            "kind": "Fail",
            "language": "rust",
            "provider": "native",
            "examples": [{"title": "fails", "facts": {}, "inputs": {}, "outputs": {}, "error": "bad input"}]
        }))
        .unwrap();
        catalog.add(weave_core::kernels::Entry::new("Fail", decl.clone(), || Box::new(Fail)));
        let got = run_examples_with(std::slice::from_ref(&decl), &catalog, &Options::default());
        assert!(got.is_empty(), "{got:#?}");

        let mut wrong = decl;
        wrong.examples[0]["error"] = json!("other error");
        let got = run_examples_with(&[wrong], &catalog, &Options::default());
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].rule, "WL202");
    }

    #[test]
    fn tier2_runs_native_examples_and_reports_a_mismatch() {
        let decl: Declaration = serde_json::from_value(json!({
            "format": FORMAT,
            "kind": "IntegerInput",
            "module": "test",
            "language": "rust",
            "provider": "native",
            "execution": "native",
            "meta": {"name": "Int Input", "class": "Test", "description": "x"},
            "ports": {"inputs": [], "outputs": [{"name": "value", "type": "int", "description": ""}]},
            "controls": [{"kind": "int", "name": "internal_value", "role": "INTERNAL",
                          "datatype": "int", "default": 1}],
            "examples": [{"title": "ok", "facts": {}, "inputs": {},
                          "params": {"internal_value": 7}, "outputs": {"value": 7}, "tolerance": 1e-9}]
        }))
        .unwrap();
        let got = run_examples(std::slice::from_ref(&decl), &Options::default());
        assert!(got.is_empty(), "{got:#?}");

        let mut wrong = decl;
        wrong.examples[0]["outputs"]["value"] = json!(8);
        let got = run_examples(&[wrong], &Options::default());
        assert_eq!(rules(&got), ["WL202"], "{got:#?}");
    }

    #[test]
    fn fact_value_ok_compares_large_integers_exactly() {
        let two_53: f64 = 9_007_199_254_740_992.0;
        let max_fact = StructureFact {
            name: "n".into(),
            datatype: "int".into(),
            source: None,
            minimum: Some(-two_53),
            maximum: Some(two_53),
            options: None,
            default: None,
            doc: None,
        };
        assert!(fact_value_ok(&max_fact, &json!(9_007_199_254_740_992i64)).is_ok());
        assert!(fact_value_ok(&max_fact, &json!(9_007_199_254_740_993i64)).is_err());
        assert!(fact_value_ok(&max_fact, &json!(-9_007_199_254_740_993i64)).is_err());
    }

    #[test]
    fn wl151_checks_bundled_classes_and_groups_only_when_configured() {
        let mut d = clean();
        d.meta.class = Some("IO".into());
        d.meta.subclass = Some("Files".into());
        assert!(rules(&lint(&d, &Options::default())).is_empty(), "off without --classes");

        let classes = parse_classes(&json!({
            "version": 1,
            "classes": {"File": ["Path", "Access", "Text"]}
        }))
        .unwrap();
        let opts = Options { classes: Some(classes), ..Default::default() };

        let bad_class = lint(&d, &opts);
        assert_eq!(rules(&bad_class), ["WL151"], "{bad_class:#?}");
        assert_eq!(bad_class[0].severity, Severity::Warning);

        d.meta.class = Some("File".into());
        let bad_group = lint(&d, &opts);
        assert_eq!(rules(&bad_group), ["WL151"], "{bad_group:#?}");

        d.meta.subclass = None;
        let missing_group = lint(&d, &opts);
        assert_eq!(rules(&missing_group), ["WL151"], "{missing_group:#?}");

        d.meta.subclass = Some("Text".into());
        assert!(lint(&d, &opts).is_empty());
    }

    #[test]
    fn wl139_flags_duplicate_type_names_across_owners() {
        let dup = check_duplicate_type_names(
            &[("weave-core".into(), "DataFrame".into()), ("my-plugin".into(), "dataframe".into())],
            &Options::default(),
        );
        assert_eq!(dup.len(), 1, "{dup:#?}");
        assert_eq!(dup[0].rule, "WL139");
        assert_eq!(dup[0].severity, Severity::Warning);

        // Same owner re-registering idempotently or distinct names -> clean.
        assert!(
            check_duplicate_type_names(
                &[
                    ("weave-core".into(), "DataFrame".into()),
                    ("weave-core".into(), "DataFrame".into()),
                    ("my-plugin".into(), "CustomTable".into()),
                ],
                &Options::default(),
            )
            .is_empty()
        );
    }

    #[test]
    fn wl152_warns_on_duplicate_display_names_in_a_set() {
        let mut a = clean();
        a.kind = "FirstKind".into();
        a.meta.name = Some("Mixer".into());
        a.state.signature = a.signature();

        let mut b = clean();
        b.kind = "SecondKind".into();
        b.meta.name = Some("mixer".into());
        b.state.signature = b.signature();

        let dup = lint_all(&[a.clone(), b], &Options::default());
        assert_eq!(rules(&dup), ["WL152"], "{dup:#?}");
        assert_eq!(dup[0].severity, Severity::Warning);

        let mut c = clean();
        c.kind = "ThirdKind".into();
        c.meta.name = Some("Splitter".into());
        c.state.signature = c.signature();
        assert!(lint_all(&[a, c], &Options::default()).is_empty());
    }

    #[test]
    fn wl153_checks_bundled_naming_only_when_configured() {
        let mut d = clean();
        d.kind = "NumpyAdderNode".into();
        d.meta.name = Some("Polars Adder".into());
        d.meta.class = Some("Python".into());
        d.meta.subclass = Some("Scalar".into());
        d.state.signature = d.signature();
        assert!(rules(&lint(&d, &Options::default())).is_empty(), "off without --classes");

        let classes = parse_classes(&json!({"classes": {"Math": ["Scalar"], "Python": ["Scalar"]}})).unwrap();
        let opts = Options { classes: Some(classes), ..Default::default() };
        let bad = lint(&d, &opts);
        assert_eq!(bad.iter().filter(|f| f.rule == "WL153").count(), 4, "{bad:#?}");

        d.kind = "ScalarAdder".into();
        d.meta.name = Some("Scalar Adder".into());
        d.meta.class = Some("Math".into());
        d.state.signature = d.signature();
        assert!(lint(&d, &opts).is_empty());

        // Example titles, control texts, choice texts, and port texts.
        d.examples = vec![json!({"title": "NumPy example", "inputs": {}, "outputs": {}})];
        d.controls[0].label = Some("Polars value".into());
        d.controls[2].options.as_mut().unwrap()[0].label = "Python mode".into();
        d.controls[2].options.as_mut().unwrap()[1].doc = Some("Uses NumPy.".into());
        d.inputs[0].description = "A Polars input.".into();
        d.state.signature = d.signature();
        let extended: Vec<_> = lint(&d, &opts).into_iter().filter(|f| f.rule == "WL153").collect();
        assert_eq!(extended.len(), 5, "{extended:#?}");

        // Code nodes may mention Python as a highlighted language in texts,
        // but still may not name NumPy/Polars or put Python in kind/name/class.
        let mut code_node = d.clone();
        code_node.meta.subclass = Some("Code".into());
        code_node.examples = vec![json!({"title": "Display Python code", "inputs": {}, "outputs": {}})];
        code_node.controls[0].label = Some("Value".into());
        code_node.controls[2].options.as_mut().unwrap()[0].label = "Python mode".into();
        code_node.controls[2].options.as_mut().unwrap()[1].doc = None;
        code_node.inputs[0].description = "Language (for example rust or python).".into();
        code_node.state.signature = code_node.signature();
        let classes = parse_classes(&json!({"classes": {"Math": ["Scalar", "Code"]}})).unwrap();
        let code_opts = Options { classes: Some(classes), ..Default::default() };
        assert!(
            lint(&code_node, &code_opts).iter().all(|f| f.rule != "WL153"),
            "{:#?}",
            lint(&code_node, &code_opts)
        );
        code_node.meta.name = Some("Python Display".into());
        code_node.examples = vec![json!({"title": "NumPy example", "inputs": {}, "outputs": {}})];
        code_node.state.signature = code_node.signature();
        assert_eq!(lint(&code_node, &code_opts).iter().filter(|f| f.rule == "WL153").count(), 2);
    }

    #[test]
    fn wl192_warns_on_foreign_language_words_in_example_errors() {
        let mut d = clean();
        d.examples = vec![
            json!({"error": "module 'numpy' has no attribute 'variance'"}),
            json!({"error": "float() argument must be a string or a real number, not 'list'"}),
            json!({"error": "NoneType object is not callable"}),
            json!({"error": "The selected object is not on the canvas."}),
            json!({"error": "Expected a number, got a list."}),
        ];
        d.state.signature = d.signature();
        let got: Vec<_> = lint(&d, &Options::default()).into_iter().filter(|f| f.rule == "WL192").collect();
        assert_eq!(got.len(), 3, "{got:#?}");
        assert!(got.iter().all(|f| f.severity == Severity::Warning));
    }

    #[test]
    fn wl154_reports_unknown_meta_fields_with_nearest_known_name() {
        let bad = json!({
            "format": FORMAT,
            "kind": "Iconed",
            "meta": {
                "name": "Iconed",
                "class": "Test",
                "description": "ok",
                "class_icon": "star",
                "subclass_icon": "dot",
                "node_icon": "leaf",
                "titel": "Iconed",
                "descr": "short"
            }
        })
        .to_string();
        let found = unknown_meta_fields(&bad, &Options::default()).unwrap();
        assert_eq!(found.len(), 3, "{found:#?}");
        assert!(found.iter().all(|f| f.rule == "WL154" && f.severity == Severity::Warning));
        let msg = |loc: &str| found.iter().find(|f| f.location == loc).unwrap().message.as_str();
        assert!(msg("meta.node_icon").contains("\"icon\""), "{}", msg("meta.node_icon"));
        assert!(msg("meta.titel").contains("\"title\""), "{}", msg("meta.titel"));
        assert!(msg("meta.descr").contains("\"description\""), "{}", msg("meta.descr"));

        let good = json!({
            "format": FORMAT,
            "kind": "AllKnown",
            "meta": {
                "name": "All", "class": "Test", "subclass": "Sub",
                "summary": "s", "description": "d", "tags": [],
                "aliases": [], "icon": "star", "class_icon": "folder",
                "subclass_icon": "file", "title": "All",
                "version": 1, "supersedes": []
            }
        })
        .to_string();
        assert!(unknown_meta_fields(&good, &Options::default()).unwrap().is_empty());
    }

    #[test]
    fn wl143_checks_option_settings_and_the_control_that_keeps_them() {
        let setting = |kind: &str, name: &str| ControlDecl {
            kind: kind.into(),
            name: Some(name.into()),
            ..Default::default()
        };
        let tree = |settings: Vec<ControlDecl>, store: Option<&str>| {
            let mut d = clean();
            d.controls.push(ControlDecl {
                kind: "tree".into(),
                name: Some("ticks".into()),
                role: Some("INTERNAL".into()),
                datatype: Some("list".into()),
                persisted: Some(true),
                default: Some(json!([])),
                checkable: Some(true),
                options: Some(vec![OptionDecl {
                    label: "a".into(),
                    value: json!("a"),
                    settings,
                    ..Default::default()
                }]),
                settings_in: store.map(str::to_string),
                ..Default::default()
            });
            d.controls.push(ControlDecl {
                kind: "x-weave.settings".into(),
                name: Some("kept".into()),
                role: Some("INTERNAL".into()),
                datatype: Some("dict".into()),
                persisted: Some(true),
                default: Some(json!({})),
                ..Default::default()
            });
            lint(&d, &Options::default()).iter().filter(|f| f.rule == "WL143").count()
        };
        assert_eq!(tree(vec![setting("int", "n"), setting("list", "l")], Some("kept")), 0);
        assert_eq!(tree(vec![setting("int", "n")], None), 1, "nothing keeps them");
        assert_eq!(tree(vec![setting("int", "n")], Some("ticks")), 1, "not a settings control");
        assert_eq!(tree(vec![setting("tree", "t")], Some("kept")), 1, "a kind the dialog has no editor for");
        assert_eq!(tree(vec![setting("int", "n"), setting("bool", "n")], Some("kept")), 1, "one name twice");
    }

    #[test]
    fn wl138_checks_columns_of_control_kind_and_target_input() {
        let mut d = clean();
        d.inputs.push(PortDecl {
            name: "table".into(),
            datatype: "dataframe".into(),
            required: Some(true),
            ..Default::default()
        });
        d.inputs.push(PortDecl {
            name: "any_in".into(),
            datatype: "any".into(),
            required: Some(false),
            ..Default::default()
        });
        d.inputs.push(PortDecl {
            name: "num".into(),
            datatype: "float".into(),
            required: Some(false),
            ..Default::default()
        });
        d.controls.push(ControlDecl {
            kind: "text".into(),
            name: Some("col".into()),
            role: Some("INTERNAL".into()),
            datatype: Some("string".into()),
            default: Some(json!("")),
            columns_of: Some("table".into()),
            ..Default::default()
        });
        d.controls.push(ControlDecl {
            kind: "list".into(),
            name: Some("cols".into()),
            role: Some("INTERNAL".into()),
            datatype: Some("list".into()),
            default: Some(json!([])),
            columns_of: Some("any_in".into()),
            ..Default::default()
        });
        d.state.signature = d.signature();
        assert!(lint(&d, &Options::default()).iter().all(|f| f.rule != "WL138"));

        // Wrong control kind, missing input, non-table input.
        d.controls.push(ControlDecl {
            kind: "int".into(),
            name: Some("bad_kind".into()),
            role: Some("INTERNAL".into()),
            datatype: Some("int".into()),
            default: Some(json!(0)),
            columns_of: Some("table".into()),
            ..Default::default()
        });
        d.controls.push(ControlDecl {
            kind: "text".into(),
            name: Some("missing_in".into()),
            role: Some("INTERNAL".into()),
            datatype: Some("string".into()),
            default: Some(json!("")),
            columns_of: Some("nope".into()),
            ..Default::default()
        });
        d.controls.push(ControlDecl {
            kind: "list".into(),
            name: Some("wrong_type".into()),
            role: Some("INTERNAL".into()),
            datatype: Some("list".into()),
            default: Some(json!([])),
            columns_of: Some("num".into()),
            ..Default::default()
        });
        d.state.signature = d.signature();
        let found: Vec<_> = lint(&d, &Options::default()).into_iter().filter(|f| f.rule == "WL138").collect();
        assert_eq!(found.len(), 3, "{found:#?}");
    }

    #[test]
    fn node_classes_file_parses_cleanly() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let text = std::fs::read_to_string(root.join("weave_lint/node_classes.json")).unwrap();
        let value: J = serde_json::from_str(&text).unwrap();
        let classes = parse_classes(&value).unwrap();
        assert!(classes.contains_key("Logic"));
        assert!(classes.contains_key("Dictionary"));
        assert!(classes.contains_key("Math"));
        assert!(classes["File"].contains(&"Path".to_string()));
    }
}
