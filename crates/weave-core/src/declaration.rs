// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Node declarations: what a node *is*, as data (manifest P1, plan R7).
//!
//! A declaration is everything the core, the palette, the linter and an
//! agent read about a node without running any of its code: its ports and
//! their types, its controls -- the **control schema**: kinds, order,
//! separators and headings, defaults, ranges, choices, visibility rules --
//! its execution mode, what decides a dynamic shape, its metadata, the
//! capabilities it asks for, its examples and its saved-state version.
//!
//! One format for every language: a Python `NodeDef` emits one
//! (`weave.spec.declaration.declare`), a hand-written Qt node class emits
//! one from a probe of a live instance, and a native kernel's
//! [`NodeSpec`] gives one ([`Declaration::from_spec`]). `weave-lint` checks
//! them (tier 1), and any front end can build a node's form from the
//! control schema alone (`spec_render` does it for Qt).
//!
//! ```json
//! {"format": "weave-declaration-1", "kind": "MultiIntOutputNode",
//!  "module": "weave.library.multi_output", "language": "python",
//!  "provider": "python", "source": "definition",
//!  "meta": {"name": "Multi Int", "class": "Basic", "subclass": "MultiOutput", ...},
//!  "execution": "active",
//!  "inputs": [{"name": "count", "datatype": "int", "description": ""}],
//!  "outputs": [],
//!  "controls": [{"kind": "int", "name": "count", "label": "Count", "role": "BIDIRECTIONAL",
//!                "datatype": "int", "default": 2, "minimum": 1, "maximum": 32, ...},
//!               {"kind": "separator"}, {"kind": "dynamic"}],
//!  "structure": {"keys": ["count"], "dynamic": true},
//!  "capabilities": [], "examples": [], "native_kernel": null,
//!  "state": {"api": 1, "signature": "sha256:…"}}
//! ```
//!
//! **The state signature** names the shape of what a node saves: its
//! ports, its persisted controls (name, kind, value type) and what decides
//! its dynamic shape. Defaults, ranges, labels and layout are not part of
//! it: changing them does not change what a saved file holds. A change of
//! the signature without a bump of `state.api` is what `weave-lint`
//! reports against a state manifest. It is computed the same way in every
//! language: SHA-256 over the canonical JSON of [`Declaration::state_shape`]
//! (sorted keys, no spaces; the shape holds only strings and lists).

use serde::{Deserialize, Serialize};
use serde_json::{json, Value as J};

use crate::node::{NodeSpec, Role};
use crate::value::Value;

/// The declaration format this module reads and writes.
pub const FORMAT: &str = "weave-declaration-1";

/// The control kinds a renderer must know (`weave.spec.fields`), plus
/// `widget`: a control a probe of a hand-written node found and could not
/// map to a declared kind (it needs a widget kind of its own, R7 / P9).
pub const CONTROL_KINDS: [&str; 19] = [
    "float",
    "int",
    "bool",
    "choice",
    "text",
    "path",
    "markdown",
    "code",
    "tree",
    "table",
    "list",
    "permission_tree",
    "display",
    "progress",
    "action",
    "separator",
    "heading",
    "dynamic",
    "widget",
];

/// Kinds that hold a saved, user-edited value.
pub const VALUE_KINDS: [&str; 12] = [
    "float",
    "int",
    "bool",
    "choice",
    "text",
    "path",
    "markdown",
    "code",
    "tree",
    "table",
    "list",
    "permission_tree",
];

/// The access modes of a `permission_tree` rule (`{"path", "mode"}`), from
/// least to most access.
pub const ACCESS_MODES: [&str; 3] = ["blocked", "read", "read_write"];

/// What a `path` control picks: an existing file, an existing folder, or a
/// file to write (which need not exist yet).
pub const PATH_MODES: [&str; 3] = ["file", "folder", "save_file"];

/// How a `list` control adds items besides typing them: through the
/// dialog for an existing file or folder (its `mode`; none: typed only).
pub const LIST_MODES: [&str; 2] = ["file", "folder"];

/// How a `display` shows its value: text as it is, rendered as Markdown,
/// as source code (in its `language`), as a unified diff, a table
/// (`{"columns": [...], "rows": [[...]]}`, or bare rows under its `columns`),
/// or a line plot (`{"x": [...] | null, "ys": [[...], ...]}`, or one series
/// as a bare list of numbers).
pub const DISPLAY_FORMATS: [&str; 6] = ["plain", "markdown", "code", "diff", "table", "plot"];

/// Layout-only kinds: never named, never saved.
pub const LAYOUT_KINDS: [&str; 3] = ["separator", "heading", "dynamic"];

/// True for vendor extension control kinds of the form `x-<vendor>.<kind>`,
/// where `<vendor>` and `<kind>` start with `[a-z]` and contain only `[a-z0-9_-]`.
pub fn is_extension_control_kind(kind: &str) -> bool {
    let Some(rest) = kind.strip_prefix("x-") else {
        return false;
    };
    let Some((vendor, name)) = rest.split_once('.') else {
        return false;
    };
    let valid = |s: &str| {
        !s.is_empty()
            && s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    };
    valid(vendor) && valid(name)
}

/// True for built-in [`CONTROL_KINDS`] and valid `x-<vendor>.<kind>` extension controls.
pub fn is_valid_control_kind(kind: &str) -> bool {
    CONTROL_KINDS.contains(&kind) || is_extension_control_kind(kind)
}

/// `Execution` members.
pub const EXECUTIONS: [&str; 7] =
    ["active", "manual", "threaded", "threaded_manual", "process", "process_manual", "native"];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Declaration {
    pub format: String,
    /// The node kind: the class name graph files save.
    pub kind: String,
    /// Where it comes from (a Python module, a native catalog kind).
    pub module: String,
    /// The language its kernel is written in (`python`, `rust`, ...).
    pub language: String,
    /// The provider that runs it (`python`, `native`, `wasm`, `process`).
    pub provider: String,
    /// How this declaration was made: `definition` (a declarative
    /// definition), `probe` (read from a live hand-written node) or
    /// `native` (a native kernel's spec).
    pub source: String,
    pub meta: Meta,
    pub execution: String,
    /// The node's instance lives on between computes where it runs in a
    /// worker (a `NodeDef`'s `resident = True`; weave-node 1.2-draft):
    /// for a node that loads a model or opens a file once. Written only
    /// when true.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub resident: bool,
    pub inputs: Vec<PortDecl>,
    pub outputs: Vec<PortDecl>,
    /// The control schema, in form order.
    pub controls: Vec<ControlDecl>,
    pub structure: StructureDecl,
    /// What the node asks the host for (`fs`, `net`, `secrets`, ...).
    pub capabilities: Vec<String>,
    /// `{"inputs": {...}, "params": {...}, "outputs": {...}}` cases a
    /// conformance run checks (lint tier 2).
    pub examples: Vec<J>,
    /// A native kernel standing in for the node's compute, if any.
    pub native_kernel: Option<String>,
    pub state: StateDecl,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Meta {
    pub name: Option<String>,
    pub class: Option<String>,
    pub subclass: Option<String>,
    pub description: Option<String>,
    pub tags: Vec<String>,
    pub icon: Option<String>,
    /// The title a fresh node gets.
    pub title: Option<String>,
    pub version: Option<J>,
    /// Class names this kind replaces (old saves load as it).
    pub supersedes: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PortDecl {
    pub name: String,
    pub datatype: String,
    pub description: String,
}

/// One row of the control schema. `kind` says which fields apply.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ControlDecl {
    pub kind: String,
    /// `None` for a layout row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `BIDIRECTIONAL` (backs the input of the same name), `INTERNAL`,
    /// `DISPLAY` or `ACTION`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub datatype: Option<String>,
    /// Saved with the node and handed to `compute`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persisted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<J>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_when: Option<ShowWhen>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maximum: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decimals: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suffix: Option<String>,
    /// A checkbox's text, a heading's text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<OptionDecl>>,
    /// Per option: stored as its value (`true`) or shown and stored as its
    /// label text (`false`, a bare string option).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub option_pairs: Option<Vec<bool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    /// A `text` control edited in a box of several lines (Enter starts a
    /// new line) rather than one line; none is one line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub multiline: Option<bool>,
    /// A `path` control's mode ([`PATH_MODES`]), or the dialog a `list`
    /// adds items through ([`LIST_MODES`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// A `path` control's file filters, as a dialog takes them
    /// (`"Images (*.png *.jpg)"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filters: Option<Vec<String>>,
    /// How many recent paths a `path` control keeps (newest first), saved
    /// with the node as `path_history`; none keeps none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub debounce_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
    /// A `display`'s format ([`DISPLAY_FORMATS`]); none is `plain`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// The source language of a `code` control or a `code` or `diff`
    /// display (`python`, `rust`, ...); none is `python`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// A `table`'s (or a table display's) column headers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub columns: Option<Vec<String>>,
    /// Whether a `table`'s cells (a `list`'s items) can be edited; none
    /// is `true`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editable: Option<bool>,
    /// A `tree` whose items are ticked (its value: the ticked values)
    /// rather than picked (its value: the one picked).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_click: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// A probed control's widget class, when its kind is `widget`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub widget_class: Option<String>,
}

impl ControlDecl {
    pub fn is_value(&self) -> bool {
        VALUE_KINDS.contains(&self.kind.as_str())
            || (self.kind == "widget" && self.persisted == Some(true))
            || (is_extension_control_kind(&self.kind)
                && !matches!(self.role.as_deref(), Some("DISPLAY" | "ACTION"))
                && self.persisted != Some(false))
    }
    pub fn is_layout(&self) -> bool {
        LAYOUT_KINDS.contains(&self.kind.as_str())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OptionDecl {
    pub label: String,
    pub value: J,
    /// A `tree` item's children.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<OptionDecl>,
}

/// Show a control only while `control` holds one of `values`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShowWhen {
    pub control: String,
    pub values: Vec<J>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StructureDecl {
    /// The inputs and controls whose values decide the node's shape.
    pub keys: Vec<String>,
    /// Ports and controls beyond the declared ones come and go with the
    /// keys (R6).
    pub dynamic: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StateDecl {
    /// `node_state_api`: bumped when what the node saves changes shape.
    pub api: i64,
    /// [`Declaration::signature`], as the producer computed it.
    pub signature: String,
}

impl Declaration {
    /// The shape of what the node saves: the input to [`Declaration::signature`].
    pub fn state_shape(&self) -> J {
        let ports = |list: &[PortDecl]| {
            J::Array(list.iter().map(|p| json!([p.name, p.datatype])).collect::<Vec<_>>())
        };
        let state: Vec<J> = self
            .controls
            .iter()
            .filter(|c| c.is_value() && c.persisted != Some(false))
            .filter_map(|c| {
                let name = c.name.as_ref()?;
                Some(json!([name, c.kind, c.datatype.clone().unwrap_or_default()]))
            })
            .collect();
        json!({
            "inputs": ports(&self.inputs),
            "outputs": ports(&self.outputs),
            "state": state,
            "structure": {"dynamic": self.structure.dynamic, "keys": self.structure.keys},
        })
    }

    /// `"sha256:<hex>"` of the canonical [`Declaration::state_shape`].
    pub fn signature(&self) -> String {
        format!("sha256:{}", sha256_hex(canonical(&self.state_shape()).as_bytes()))
    }

    /// The declaration of a native kernel, from its spec: a control's kind
    /// follows its value (a number, a flag, text), a display is a display,
    /// an action a button.
    pub fn from_spec(kind: &str, spec: &NodeSpec) -> Declaration {
        let input_names: Vec<&str> = spec.inputs.iter().map(|p| p.name.as_str()).collect();
        let controls = spec
            .params
            .iter()
            .map(|p| {
                let (kind, datatype) = match (p.role, &p.default) {
                    (Role::Display, _) => ("display", "string"),
                    (Role::Action, _) => ("action", "any"),
                    (_, Value::Float(_)) => ("float", "float"),
                    (_, Value::Int(_)) => ("int", "int"),
                    (_, Value::Bool(_)) => ("bool", "bool"),
                    (_, Value::Str(_)) => ("text", "string"),
                    _ => ("widget", "any"),
                };
                let role = match p.role {
                    Role::Display => "DISPLAY",
                    Role::Action => "ACTION",
                    Role::Internal if !input_names.contains(&p.name.as_str()) => "INTERNAL",
                    _ => "BIDIRECTIONAL",
                };
                ControlDecl {
                    kind: kind.into(),
                    name: Some(p.name.clone()),
                    role: Some(role.into()),
                    datatype: Some(datatype.into()),
                    persisted: Some(p.persist),
                    default: p.default.to_json(),
                    enabled: (!p.enabled).then_some(false),
                    widget_class: (kind == "widget").then(|| "native value".to_string()),
                    ..Default::default()
                }
            })
            .collect();
        let port = |p: &crate::node::PortSpec| PortDecl {
            name: p.name.clone(),
            datatype: p.datatype.clone(),
            description: String::new(),
        };
        let mut decl = Declaration {
            format: FORMAT.into(),
            kind: spec.class_name.clone(),
            module: kind.into(),
            language: "rust".into(),
            provider: "native".into(),
            source: "native".into(),
            meta: Meta {
                name: Some(spec.title.clone()),
                title: Some(spec.title.clone()),
                class: spec.about.as_ref().map(|a| a.class.clone()),
                subclass: spec.about.as_ref().and_then(|a| a.subclass.clone()),
                description: spec.about.as_ref().map(|a| a.description.clone()),
                tags: spec.about.as_ref().map(|a| a.tags.clone()).unwrap_or_default(),
                ..Default::default()
            },
            execution: if spec.manual { "manual" } else { "native" }.into(),
            inputs: spec.inputs.iter().map(port).collect(),
            outputs: spec.outputs.iter().map(port).collect(),
            controls,
            structure: StructureDecl {
                keys: spec.structure_keys.clone(),
                dynamic: !spec.structure_keys.is_empty(),
            },
            native_kernel: Some(kind.into()),
            state: StateDecl { api: 1, signature: String::new() },
            ..Default::default()
        };
        decl.state.signature = decl.signature();
        decl
    }
}

impl Declaration {
    /// Validate structural invariants of a declaration (format, kind,
    /// execution mode, control kinds, layout vs named control rules).
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        if self.format != FORMAT {
            errors.push(format!("format {:?}, expected {FORMAT:?}", self.format));
        }
        if self.kind.trim().is_empty() {
            errors.push("kind must not be empty".into());
        }
        if !EXECUTIONS.contains(&self.execution.as_str()) {
            errors.push(format!("unknown execution {:?}", self.execution));
        }
        for (i, c) in self.controls.iter().enumerate() {
            if !is_valid_control_kind(&c.kind) {
                errors.push(format!("controls[{i}]: unknown control kind {:?}", c.kind));
                continue;
            }
            if c.is_layout() {
                if c.name.is_some() {
                    errors.push(format!("controls[{i}]: layout row {} must not have a name", c.kind));
                }
            } else if c.name.as_deref().is_none_or(str::is_empty) {
                errors.push(format!("controls[{i}]: control {} must have a name", c.kind));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    /// The engine's spec for a node of this kind: what a kernel that
    /// arrives as a declaration only (a WASM component, a native library,
    /// a child process; P4) is built with. Value controls become
    /// parameters with their defaults (`BIDIRECTIONAL` ones back the input
    /// of the same name), displays and progress bars become displays,
    /// actions buttons; layout rows have no parameter.
    pub fn to_spec(&self) -> NodeSpec {
        let mut spec = NodeSpec::new(&self.kind);
        let title = self.meta.title.clone().or_else(|| self.meta.name.clone());
        if let Some(t) = title.filter(|t| !t.is_empty()) {
            spec.title = t;
        }
        for p in &self.inputs {
            spec = spec.input(&p.name, &p.datatype);
        }
        for p in &self.outputs {
            spec = spec.output(&p.name, &p.datatype);
        }
        for c in &self.controls {
            let Some(name) = c.name.as_deref() else { continue };
            let default = match c.kind.as_str() {
                "choice" => match c.default.as_ref().filter(|d| !d.is_null()) {
                    Some(d) => Value::from_json(d),
                    None => c
                        .options
                        .as_deref()
                        .and_then(|o| o.first())
                        .map(|o| Value::from_json(&o.value))
                        .unwrap_or_default(),
                },
                _ => c.default.as_ref().map(Value::from_json).unwrap_or_default(),
            };
            match c.kind.as_str() {
                "action" => {
                    let label =
                        c.text.clone().or_else(|| c.label.clone()).unwrap_or_else(|| name.to_string());
                    spec = spec.action(name, &label, c.enabled != Some(false));
                }
                "display" | "progress" => spec = spec.param(name, Role::Display, default),
                kind if crate::declaration::LAYOUT_KINDS.contains(&kind) => {}
                _ => {
                    let role = c.role.as_deref().and_then(Role::parse).unwrap_or(Role::Internal);
                    spec = spec.param(name, role, default);
                    if let Some(last) = spec.params.last_mut() {
                        last.persist =
                            !matches!(role, Role::Display | Role::Action) && c.persisted != Some(false);
                        last.enabled = c.enabled != Some(false);
                        last.history = c.history.and_then(|h| usize::try_from(h).ok()).unwrap_or(0);
                    }
                }
            }
        }
        spec.manual = self.execution.ends_with("manual");
        spec.structure_keys = self.structure.keys.clone();
        let class = self.meta.class.clone().unwrap_or_else(|| "Plugins".into());
        spec.about = Some(crate::node::About {
            class,
            subclass: self.meta.subclass.clone(),
            description: self.meta.description.clone().unwrap_or_default(),
            tags: self.meta.tags.clone(),
        });
        spec
    }
}

/// JSON with object keys sorted at every level and no whitespace: the form
/// [`Declaration::signature`] hashes (Python: `json.dumps(sort_keys=True,
/// separators=(",", ":"), ensure_ascii=False)`).
pub fn canonical(value: &J) -> String {
    match value {
        J::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let items: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", J::String(k.clone()), canonical(&map[k])))
                .collect();
            format!("{{{}}}", items.join(","))
        }
        J::Array(items) => format!("[{}]", items.iter().map(canonical).collect::<Vec<_>>().join(",")),
        other => other.to_string(),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernels::Catalog;

    #[test]
    fn a_native_kernel_declares_itself_and_round_trips() {
        let catalog = Catalog::builtin();
        let entry = catalog.get("weave.math.arithmetic").unwrap();
        let decl = &entry.declaration;
        assert_eq!(decl.kind, "PythonArithmeticNode");
        let op = decl.controls.iter().find(|c| c.name.as_deref() == Some("op")).unwrap();
        assert_eq!(op.kind, "choice");
        assert_eq!(op.options.as_ref().map_or(0, Vec::len), 15);
        let b = decl.controls.iter().find(|c| c.name.as_deref() == Some("B")).unwrap();
        assert_eq!(b.minimum, Some(-1e12));
        let text = serde_json::to_string(decl).unwrap();
        let back: Declaration = serde_json::from_str(&text).unwrap();
        assert_eq!(back, *decl);
        assert_eq!(back.signature(), decl.state.signature);
    }

    #[test]
    fn the_signature_follows_the_saved_shape_only() {
        let catalog = Catalog::builtin();
        let entry = catalog.get("weave.math.arithmetic").unwrap();
        let decl = &entry.declaration;
        let mut relabelled = decl.clone();
        relabelled.controls[0].label = Some("Another caption".into());
        relabelled.controls[0].default = Some(json!(99));
        assert_eq!(relabelled.signature(), decl.signature(), "captions and defaults are not state");
        let mut renamed = decl.clone();
        renamed.controls[0].name = Some("renamed".into());
        assert_ne!(renamed.signature(), decl.signature());
    }

    #[test]
    fn a_declaration_gives_the_spec_it_came_from() {
        let catalog = Catalog::builtin();
        let entry = catalog.get("weave.math.arithmetic").unwrap();
        let decl = &entry.declaration;
        let spec = decl.to_spec();
        assert_eq!(spec.inputs.len(), entry.spec.inputs.len());
        assert_eq!(spec.params.len(), entry.spec.params.len());
        for (a, b) in spec.params.iter().zip(&entry.spec.params) {
            assert_eq!(
                (a.name.as_str(), a.role, &a.default, a.persist, a.history),
                (b.name.as_str(), b.role, &b.default, b.persist, b.history)
            );
        }
        let from_spec = Declaration::from_spec(entry.kind, &spec);
        assert_eq!(from_spec.inputs.len(), decl.inputs.len());
        assert_eq!(from_spec.outputs.len(), decl.outputs.len());
    }

    #[test]
    fn extension_control_kinds_and_to_spec_edge_cases() {
        for good in ["x-acme.custom_slider", "x-acme.gauge", "x-my_co.rotary-2"] {
            assert!(is_extension_control_kind(good), "expected valid: {good}");
            assert!(is_valid_control_kind(good), "expected valid: {good}");
        }
        for bad in ["bogus_kind", "x-", "x-.slider", "x-acme", "x-Acme.Slider", "x-acme.", "x-1a.ok"] {
            assert!(!is_extension_control_kind(bad), "expected invalid: {bad}");
        }

        let mut decl = Declaration {
            format: FORMAT.into(),
            kind: "ExtNode".into(),
            execution: "native".into(),
            inputs: vec![PortDecl { name: "x".into(), datatype: "float".into(), description: String::new() }],
            controls: vec![
                ControlDecl {
                    kind: "x-acme.custom_slider".into(),
                    name: Some("x".into()),
                    role: Some("BIDIRECTIONAL".into()),
                    datatype: Some("float".into()),
                    default: Some(json!(0.5)),
                    ..Default::default()
                },
                ControlDecl {
                    kind: "path".into(),
                    name: Some("src".into()),
                    role: Some("INTERNAL".into()),
                    datatype: Some("string".into()),
                    history: Some(4),
                    default: Some(json!("")),
                    ..Default::default()
                },
                ControlDecl {
                    kind: "choice".into(),
                    name: Some("mode".into()),
                    role: Some("INTERNAL".into()),
                    datatype: Some("string".into()),
                    options: Some(vec![
                        OptionDecl { label: "First".into(), value: json!("first"), children: Vec::new() },
                        OptionDecl { label: "Second".into(), value: json!("second"), children: Vec::new() },
                    ]),
                    default: None,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert!(decl.validate().is_ok());
        assert!(decl.controls[0].is_value());
        let shape = decl.state_shape();
        let names: Vec<&str> =
            shape["state"].as_array().unwrap().iter().map(|s| s[0].as_str().unwrap()).collect();
        assert_eq!(names, ["x", "src", "mode"]);

        let spec = decl.to_spec();
        assert_eq!(spec.params[0].role, Role::Bidirectional);
        assert_eq!(spec.params[1].history, 4);
        assert_eq!(spec.params[2].default, Value::str("first"));

        decl.controls.push(ControlDecl {
            kind: "bogus".into(),
            name: Some("bad".into()),
            ..Default::default()
        });
        assert!(decl.validate().is_err());
    }

    #[test]
    fn extension_controls_with_display_or_action_role_are_not_persisted() {
        let decl = Declaration {
            format: FORMAT.into(),
            kind: "ExtRoleNode".into(),
            execution: "native".into(),
            controls: vec![
                ControlDecl {
                    kind: "x-acme.custom_disp".into(),
                    name: Some("disp".into()),
                    role: Some("DISPLAY".into()),
                    datatype: Some("string".into()),
                    persisted: Some(true), // even if persisted=Some(true) in input JSON
                    default: Some(json!("")),
                    ..Default::default()
                },
                ControlDecl {
                    kind: "x-acme.custom_act".into(),
                    name: Some("act".into()),
                    role: Some("ACTION".into()),
                    datatype: Some("any".into()),
                    persisted: None,
                    ..Default::default()
                },
                ControlDecl {
                    kind: "x-acme.custom_slider".into(),
                    name: Some("slider".into()),
                    role: Some("INTERNAL".into()),
                    datatype: Some("float".into()),
                    persisted: None,
                    default: Some(json!(0.25)),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert!(decl.validate().is_ok());
        assert!(!decl.controls[0].is_value());
        assert!(!decl.controls[1].is_value());
        assert!(decl.controls[2].is_value());

        let spec = decl.to_spec();
        assert_eq!(spec.params[0].role, Role::Display);
        assert!(!spec.params[0].persist, "DISPLAY extension control must have persist=false");
        assert_eq!(spec.params[1].role, Role::Action);
        assert!(!spec.params[1].persist, "ACTION extension control must have persist=false");
        assert_eq!(spec.params[2].role, Role::Internal);
        assert!(spec.params[2].persist, "INTERNAL extension control must have persist=true");
    }

    #[test]
    fn canonical_json_sorts_keys_without_spaces() {
        let v = json!({"b": [1, "x"], "a": {"d": true, "c": null}});
        assert_eq!(canonical(&v), r#"{"a":{"c":null,"d":true},"b":[1,"x"]}"#);
    }
}
