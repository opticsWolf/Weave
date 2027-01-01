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
//! {"format": "weave-declaration-2", "kind": "MultiInteger",
//!  "module": "weave.library.multi_output", "language": "python",
//!  "provider": "python",
//!  "meta": {"name": "Multi Int", "class": "Basic", "subclass": "MultiOutput", ...},
//!  "execution": "active",
//!  "ports": {"inputs": [{"name": "count", "type": "int", ...}], "outputs": []},
//!  "controls": [{"kind": "int", "name": "count", "label": "Count", "role": "BIDIRECTIONAL",
//!                "datatype": "int", "default": 2, "minimum": 1, "maximum": 32, ...},
//!               {"kind": "separator"}, {"kind": "dynamic"}],
//!  "structure": {"keys": ["count"], "dynamic": true},
//!  "effects": {"reads": [], "writes": [], "deterministic": true, "cost": "cheap"},
//!  "capabilities": [], "examples": [], "native_kernel": null,
//!  "state": {"api": 2, "signature": "sha256:…"}}
//! ```
//!
//! **The state signature** names the shape of what a node saves: its
//! ports, its persisted controls (name, kind, value type and, for a
//! choice, its option values) and what decides its dynamic shape. Defaults,
//! ranges, labels and layout are not part of it: changing them does not
//! change what a saved file holds. A change of the signature without a bump
//! of `state.api` is what `weave-lint` reports against a state manifest. It
//! is computed the same way in every language: SHA-256 over the canonical
//! JSON of [`Declaration::state_shape`] (sorted keys, no spaces; the shape
//! holds only strings and lists).

use serde::{Deserialize, Serialize};
use serde_json::{Value as J, json};

use crate::node::{NodeSpec, Role};
use crate::value::Value;

/// The declaration format this module reads and writes.
pub const FORMAT: &str = "weave-declaration-2";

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

/// The kinds a setting of a `tree` option can have.
pub const SETTING_KINDS: [&str; 6] = ["float", "int", "bool", "choice", "text", "list"];

/// The control kind that keeps option settings (`ControlDecl::settings_in`).
pub const SETTINGS_KIND: &str = "x-weave.settings";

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
/// as a bare list of numbers), or a structured chart (`{"type": ...}`).
pub const DISPLAY_FORMATS: [&str; 7] = ["plain", "markdown", "code", "diff", "table", "plot", "chart"];

/// Layout-only kinds: never named, never saved.
pub const LAYOUT_KINDS: [&str; 3] = ["separator", "heading", "dynamic"];

/// True for vendor extension control kinds of the form `x-<vendor>.<kind>`,
/// where `<vendor>` and `<kind>` start with `[a-z]` and contain only `[a-z0-9_-]`.
///
/// One definition, in `weave-protocol`: the guest SDK that writes a
/// declaration and the front end that draws its form classify a control with
/// this same function.
pub use weave_protocol::is_extension_control_kind;

/// True for built-in [`CONTROL_KINDS`] and valid `x-<vendor>.<kind>` extension controls.
pub fn is_valid_control_kind(kind: &str) -> bool {
    CONTROL_KINDS.contains(&kind) || is_extension_control_kind(kind)
}

/// `Execution` members.
pub const EXECUTIONS: [&str; 7] =
    ["active", "manual", "threaded", "threaded_manual", "process", "process_manual", "native"];

#[derive(Clone, Debug, Default, PartialEq)]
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
    pub meta: Meta,
    pub execution: String,
    /// The node's instance lives on between computes where it runs in a
    /// worker (a `NodeDef`'s `resident = True`): for a node that loads a
    /// model or opens a file once. Written only when true.
    pub resident: bool,
    /// What the node does to the world outside its ports.
    pub effects: Effects,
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

/// What a node does beyond its ports. The defaults describe a pure,
/// deterministic, cheap node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {
    /// Capabilities the node reads through (`fs`, `net`, ...).
    pub reads: Vec<String>,
    /// Capabilities the node writes through.
    pub writes: Vec<String>,
    /// Whether a run can destroy data it did not create.
    pub destructive: bool,
    pub net: bool,
    pub gpu: bool,
    pub deterministic: bool,
    /// `cheap`, `moderate` or `expensive`.
    pub cost: String,
}

impl Default for Effects {
    fn default() -> Self {
        Effects {
            reads: Vec::new(),
            writes: Vec::new(),
            destructive: false,
            net: false,
            gpu: false,
            deterministic: true,
            cost: "cheap".into(),
        }
    }
}

impl Effects {
    pub fn is_default(&self) -> bool {
        *self == Effects::default()
    }
}

/// One input or output port. `type` is `datatype` in Rust for the engine's
/// existing spelling; the wire calls it `type`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PortDecl {
    pub name: String,
    #[serde(rename = "type")]
    pub datatype: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shape_hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub streams: Option<bool>,
    pub description: String,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct PortsDecl {
    inputs: Vec<PortDecl>,
    outputs: Vec<PortDecl>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct DeclarationWire {
    format: String,
    kind: String,
    module: String,
    language: String,
    provider: String,
    meta: Meta,
    execution: String,
    resident: bool,
    effects: Effects,
    capabilities: Vec<String>,
    ports: PortsDecl,
    controls: Vec<ControlDecl>,
    structure: StructureDecl,
    examples: Vec<J>,
    native_kernel: Option<String>,
    state: StateDecl,
}

impl Serialize for Declaration {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        DeclarationWireRef {
            format: &self.format,
            kind: &self.kind,
            module: &self.module,
            language: &self.language,
            provider: &self.provider,
            meta: &self.meta,
            execution: &self.execution,
            resident: self.resident,
            effects: if self.effects.is_default() { None } else { Some(&self.effects) },
            capabilities: &self.capabilities,
            ports: PortsDeclRef { inputs: &self.inputs, outputs: &self.outputs },
            controls: &self.controls,
            structure: &self.structure,
            examples: &self.examples,
            native_kernel: &self.native_kernel,
            state: &self.state,
        }
        .serialize(serializer)
    }
}

#[derive(Serialize)]
struct PortsDeclRef<'a> {
    inputs: &'a [PortDecl],
    outputs: &'a [PortDecl],
}

#[derive(Serialize)]
struct DeclarationWireRef<'a> {
    format: &'a str,
    kind: &'a str,
    module: &'a str,
    language: &'a str,
    provider: &'a str,
    meta: &'a Meta,
    execution: &'a str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    resident: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    effects: Option<&'a Effects>,
    capabilities: &'a [String],
    ports: PortsDeclRef<'a>,
    controls: &'a [ControlDecl],
    structure: &'a StructureDecl,
    examples: &'a [J],
    native_kernel: &'a Option<String>,
    state: &'a StateDecl,
}

impl<'de> Deserialize<'de> for Declaration {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = J::deserialize(deserializer)?;
        let format = value.get("format").and_then(J::as_str).unwrap_or("");
        if format != FORMAT {
            return Err(serde::de::Error::custom(format!(
                "unsupported declaration format {format:?}: this reader reads {FORMAT:?}"
            )));
        }
        let wire: DeclarationWire = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
        Ok(Declaration {
            format: wire.format,
            kind: wire.kind,
            module: wire.module,
            language: wire.language,
            provider: wire.provider,
            meta: wire.meta,
            execution: wire.execution,
            resident: wire.resident,
            effects: wire.effects,
            inputs: wire.ports.inputs,
            outputs: wire.ports.outputs,
            controls: wire.controls,
            structure: wire.structure,
            capabilities: wire.capabilities,
            examples: wire.examples,
            native_kernel: wire.native_kernel,
            state: wire.state,
        })
    }
}

fn is_blank_opt(s: &Option<String>) -> bool {
    s.as_deref().is_none_or(str::is_empty)
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Meta {
    pub name: Option<String>,
    pub class: Option<String>,
    pub subclass: Option<String>,
    /// One line, for an index row.
    pub summary: Option<String>,
    pub description: Option<String>,
    pub tags: Vec<String>,
    /// Short names search finds this kind by.
    pub aliases: Vec<String>,
    pub icon: Option<String>,
    /// Icon stem for the node's Browse Nodes class submenu.
    #[serde(skip_serializing_if = "is_blank_opt")]
    pub class_icon: Option<String>,
    /// Icon stem for the node's Browse Nodes subclass submenu.
    #[serde(skip_serializing_if = "is_blank_opt")]
    pub subclass_icon: Option<String>,
    /// The title a fresh node gets.
    pub title: Option<String>,
    pub version: Option<J>,
    /// Class names this kind replaces (old saves load as it).
    pub supersedes: Vec<String>,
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
    /// Whether a tall control has its label above it, and so the whole
    /// width; none is beside it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_above: Option<bool>,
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
    /// A plain `display`'s lines (1 to 4); none is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lines: Option<i64>,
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
    /// The control that keeps what the `settings` of a `tree`'s options are
    /// set to, as `{"<option>": {"<setting>": value}}`. It gets no row of its
    /// own. Needed when an option has settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings_in: Option<String>,
    /// Name of a table (or `any`) input whose columns populate a `text` or
    /// `list` control. Values stay a string or a list of strings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub columns_of: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_click: Option<String>,
    /// What pressing an action does (`recompute`, `run`, ...); display only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// An action's icon, by its name in `weave/resources/widget_icons`; none
    /// is the one its label has (`weave_component::buttons::of_label`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// What the colour of an action's icon says (`weave_component::buttons::Tone`);
    /// none is its label's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tone: Option<String>,
    /// An action that shows its icon alone, its label on hover. Those that
    /// follow each other share a line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_only: Option<bool>,
    /// A probed control's widget class, when its kind is `widget`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub widget_class: Option<String>,
    /// An extension control drawn in a tall row, as a table is; none is one
    /// field row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tall: Option<bool>,
    /// How an extension control is drawn from the node's other controls
    /// (`weave-control-view-1`): data a front end reads, never code. One that
    /// does not know it draws the ordinary rows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view: Option<J>,
    /// The controls the `view` shows, which get no row of their own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owns: Option<Vec<String>>,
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
    /// What the option means, for an agent reading the control.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    /// A `tree` item's children.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<OptionDecl>,
    /// A `tree` item's own settings, edited in a dialog: control rows of the
    /// kinds in [`SETTING_KINDS`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<ControlDecl>,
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
    /// What a dynamic node's facts are built from.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub facts: Vec<StructureFact>,
    /// One paragraph describing the shape the facts produce.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shape_doc: Option<String>,
}

/// One fact a dynamic node's shape depends on.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StructureFact {
    pub name: String,
    #[serde(rename = "type")]
    pub datatype: String,
    /// Where the fact comes from (`control:dims`, `input:A`).
    #[serde(rename = "from", skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maximum: Option<f64>,
    /// The allowed values of a choice-like fact.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<J>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<J>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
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
                let datatype = c.datatype.clone().unwrap_or_default();
                if c.kind == "choice"
                    && let Some(options) = &c.options
                {
                    let values: Vec<&J> = options.iter().map(|o| &o.value).collect();
                    Some(json!([name, c.kind, datatype, values]))
                } else {
                    Some(json!([name, c.kind, datatype]))
                }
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
        let port = |p: &crate::node::PortSpec| {
            let fallback = spec
                .params
                .iter()
                .find(|q| q.name == p.name && q.role.backs_input())
                .map(|_| format!("control:{}", p.name));
            PortDecl {
                name: p.name.clone(),
                datatype: p.datatype.clone(),
                required: Some(fallback.is_none()),
                fallback,
                ..Default::default()
            }
        };
        let mut decl = Declaration {
            format: FORMAT.into(),
            kind: spec.class_name.clone(),
            module: kind.into(),
            language: "rust".into(),
            provider: "native".into(),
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
                ..Default::default()
            },
            native_kernel: Some(kind.into()),
            state: StateDecl { api: 2, signature: String::new() },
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
        if errors.is_empty() { Ok(()) } else { Err(errors) }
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
///
/// The guest SDK hashes the same form with `weave_protocol::canonical_json`,
/// so the two signatures agree byte for byte.
pub fn canonical(value: &J) -> String {
    weave_protocol::canonical_json(value)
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
    fn meta_keeps_class_and_subclass_icons_and_omits_them_when_empty() {
        let mut decl = Declaration {
            format: FORMAT.into(),
            kind: "Styled".into(),
            meta: Meta {
                name: Some("Styled".into()),
                class: Some("Tools".into()),
                subclass: Some("Edit".into()),
                class_icon: Some("wrench".into()),
                subclass_icon: Some("pencil".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let sig_before = decl.signature();
        let value = serde_json::to_value(&decl).unwrap();
        assert_eq!(value["meta"]["class_icon"], "wrench");
        assert_eq!(value["meta"]["subclass_icon"], "pencil");
        let back: Declaration = serde_json::from_value(value).unwrap();
        assert_eq!(back.meta.class_icon.as_deref(), Some("wrench"));
        assert_eq!(back.meta.subclass_icon.as_deref(), Some("pencil"));
        assert_eq!(back.signature(), sig_before);

        // None and empty strings are left out of serialized JSON.
        decl.meta.class_icon = None;
        decl.meta.subclass_icon = Some(String::new());
        let empty = serde_json::to_value(&decl).unwrap();
        assert!(empty["meta"].get("class_icon").is_none());
        assert!(empty["meta"].get("subclass_icon").is_none());
        assert_eq!(decl.signature(), sig_before);
    }

    #[test]
    fn a_native_kernel_declares_itself_and_round_trips() {
        let catalog = Catalog::builtin();
        let entry = catalog.get("weave.math.arithmetic").unwrap();
        let decl = &entry.declaration;
        assert_eq!(decl.kind, "ScalarMath");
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
            inputs: vec![PortDecl { name: "x".into(), datatype: "float".into(), ..Default::default() }],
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
                        OptionDecl { label: "First".into(), value: json!("first"), ..Default::default() },
                        OptionDecl { label: "Second".into(), value: json!("second"), ..Default::default() },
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
    fn a_declaration_1_record_is_refused_naming_the_format() {
        let err = serde_json::from_str::<Declaration>(
            r#"{"format":"weave-declaration-1","kind":"Old","inputs":[]}"#,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("weave-declaration-1"), "{err}");
        assert!(err.contains(FORMAT), "{err}");

        let unknown = serde_json::from_str::<Declaration>(
            r#"{"format":"weave-declaration-2","kind":"New","bogus":true}"#,
        )
        .unwrap_err()
        .to_string();
        assert!(unknown.contains("unknown field") && unknown.contains("bogus"), "{unknown}");
    }

    #[test]
    fn canonical_json_sorts_keys_without_spaces() {
        let v = json!({"b": [1, "x"], "a": {"d": true, "c": null}});
        assert_eq!(canonical(&v), r#"{"a":{"c":null,"d":true},"b":[1,"x"]}"#);
    }
}
