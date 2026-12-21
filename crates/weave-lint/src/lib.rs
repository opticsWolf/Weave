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

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as J, json};
use weave_core::declaration::{
    CONTROL_KINDS, ControlDecl, DISPLAY_FORMATS, Declaration, EXECUTIONS, FORMAT, LIST_MODES, PATH_MODES,
    is_extension_control_kind, is_valid_control_kind,
};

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
    ("WL129", Severity::Error, "a display with an unknown format"),
    ("WL130", Severity::Warning, "an unknown or non-lowercase port type"),
    ("WL140", Severity::Error, "the dynamic structure contradicts itself"),
    ("WL150", Severity::Warning, "missing metadata"),
    ("WL160", Severity::Error, "unknown execution mode"),
    ("WL170", Severity::Error, "the state version or signature is wrong"),
    ("WL180", Severity::Warning, "an unknown capability"),
    ("WL190", Severity::Error, "an example names a port or control the node does not have"),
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
        "display" if matches!(c.format.as_deref(), Some("table" | "plot")) => {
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

fn structure(cx: &mut Ctx<'_>) {
    let d = cx.decl;
    let names: HashSet<&str> = d
        .inputs
        .iter()
        .map(|p| p.name.as_str())
        .chain(d.controls.iter().filter_map(|c| c.name.as_deref()))
        .collect();
    for (i, key) in d.structure.keys.iter().enumerate() {
        if !names.contains(key.as_str()) {
            cx.add(
                "WL140",
                Severity::Error,
                format!("structure.keys[{i}]"),
                format!("structure key {key:?} is not a declared input or control"),
            );
        }
    }
    let markers = d.controls.iter().filter(|c| c.kind == "dynamic").count();
    if markers > 1 {
        cx.add("WL140", Severity::Error, "controls", "more than one dynamic marker");
    }
    if d.structure.dynamic && d.structure.keys.is_empty() {
        cx.add("WL140", Severity::Error, "structure", "a dynamic node with no structure keys");
    }
    if !d.structure.keys.is_empty() && !d.structure.dynamic {
        cx.add("WL140", Severity::Error, "structure", "structure keys on a node that is not dynamic");
    }
    if markers > 0 && !d.structure.dynamic {
        cx.add("WL140", Severity::Error, "controls", "a dynamic marker on a node that is not dynamic");
    }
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
}

fn state(cx: &mut Ctx<'_>) {
    let d = cx.decl;
    if d.state.api < 1 {
        cx.add("WL170", Severity::Error, "state.api", format!("state api {} is below 1", d.state.api));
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
            cx.fix("emit the declaration again");
        }
    }
}

fn examples(cx: &mut Ctx<'_>) {
    let d = cx.decl;
    let inputs: HashSet<&str> = d.inputs.iter().map(|p| p.name.as_str()).collect();
    let outputs: HashSet<&str> = d.outputs.iter().map(|p| p.name.as_str()).collect();
    let params: HashSet<&str> =
        d.controls.iter().filter(|c| c.is_value()).filter_map(|c| c.name.as_deref()).collect();
    for (i, example) in d.examples.iter().enumerate() {
        let Some(obj) = example.as_object() else {
            cx.add("WL190", Severity::Error, format!("examples[{i}]"), "an example is an object");
            continue;
        };
        for (part, names) in [("inputs", &inputs), ("params", &params), ("outputs", &outputs)] {
            let Some(values) = obj.get(part).and_then(J::as_object) else { continue };
            for key in values.keys() {
                // A dynamic node's examples may name ports its keys make.
                if !names.contains(key.as_str()) && !d.structure.dynamic {
                    cx.add(
                        "WL190",
                        Severity::Error,
                        format!("examples[{i}].{part}"),
                        format!("{key:?} is not one of the node's {part}"),
                    );
                }
            }
        }
    }
}

/// Check a set of declarations: each one, and each kind once.
pub fn lint_all(decls: &[Declaration], opts: &Options) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut seen: HashMap<&str, usize> = HashMap::new();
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
            out.push(finding(
                "WL501",
                Severity::Warning,
                kind,
                loc,
                format!("{kind} is in the state manifest but emitted no declaration"),
                Some("remove it from the manifest if the class is gone, or check its plugin loads"),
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
    use weave_core::declaration::{OptionDecl, PortDecl, ShowWhen, StructureDecl};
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
        for kind in ["NumpyArithmeticNode", "Mixer"] {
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
}
