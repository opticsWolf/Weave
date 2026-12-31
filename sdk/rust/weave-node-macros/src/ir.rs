// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The typed shape of one `#[derive(Node)]` struct.
//!
//! [`parse`](crate::parse) reads the struct and its attributes into this, and
//! [`codegen`](crate::codegen) writes the `impl Node` from it. The IR is the
//! only thing between the two halves, so an attribute is one parser row and
//! one emitter, never an edit to both.

use quote::quote;
use syn::{Expr, Ident, LitStr, Path, Type};

/// Where a hook lives: the trait's or the field's own method (the bare
/// attribute), a method the struct has (`= "handle"`), or a free function
/// (`= hooks::handle`).
#[derive(Clone)]
pub enum HookTarget {
    /// `#[action(on_click)]`: the method named after the field, or the
    /// trait's own `on_action`.
    Inherent,
    /// `= "handle"`: a method of the struct.
    Method(LitStr),
    /// `= hooks::handle`: a free function.
    Path(Path),
}

impl HookTarget {
    /// The name a declaration records, when the target names one: a method's
    /// name, or the path without spaces.
    pub fn recorded(&self) -> Option<String> {
        match self {
            HookTarget::Inherent => None,
            HookTarget::Method(s) => Some(s.value()),
            HookTarget::Path(p) => Some(quote!(#p).to_string().replace(' ', "")),
        }
    }
}

/// One literal a `show_when` string names.
#[derive(Clone)]
pub enum JsonLiteral {
    Text(String),
    Bool(bool),
    Int(i64),
    Float(f64),
    /// Anything else: `show_when` takes it as text.
    Word(String),
}

/// `show_when = "ctrl == 'a'"`, `"ctrl in ('a', 'b')"`, or the dynamic
/// `(control = "...", values = <expr>)` form.
#[derive(Clone)]
pub enum ShowWhen {
    /// A control, and the values it must have.
    Static { control: String, values: Vec<JsonLiteral> },
    /// A control named at compile time, its values computed at runtime.
    Dynamic { control: LitStr, values: Expr },
}

/// What a control shows as its label.
#[derive(Clone)]
pub enum Label {
    /// `no_label`: the control has none.
    Hidden,
    Text(String),
}

/// The JSON a control starts with.
#[derive(Clone)]
#[allow(clippy::large_enum_variant)]
pub enum DefaultIr {
    /// `default = <expr>`.
    Expr(Expr),
    /// `[]`.
    EmptyList,
    /// `{}`.
    EmptyMap,
    /// `""`.
    EmptyText,
    /// `0.0`.
    Zero,
    /// `null`.
    Null,
    /// The Rust type's `Default`.
    TypeDefault(Type),
    /// A choice's first value, else the Rust type's `Default`. A declaration
    /// records `null` there and lets the host pick it.
    FirstChoice { choices: Option<Expr>, ty: Type },
}

/// One port an input or output field declares.
#[derive(Clone)]
pub struct PortIr {
    pub datatype: String,
    pub description: String,
    /// False for an `Option<T>` field.
    pub required: bool,
}

/// What a field is in the declaration.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FieldRole {
    Input,
    Param,
    /// `#[input]` and `#[param]`: a port and a control.
    Bidirectional,
    Output,
    Display,
    Progress,
    Action,
}

impl FieldRole {
    /// Whether the role declares an input port.
    pub fn has_input(self) -> bool {
        matches!(self, FieldRole::Input | FieldRole::Bidirectional)
    }

    /// Whether the role declares an output port.
    pub fn has_output(self) -> bool {
        matches!(self, FieldRole::Output)
    }
}

/// The numeric hints of a value control.
#[derive(Default)]
pub struct NumberHints {
    pub min: Option<Expr>,
    pub max: Option<Expr>,
    pub step: Option<Expr>,
    pub decimals: Option<Expr>,
}

/// The text hints of a value control.
#[derive(Default)]
pub struct TextHints {
    pub suffix: Option<LitStr>,
    pub text: Option<LitStr>,
    pub placeholder: Option<LitStr>,
    pub multiline: Option<bool>,
    pub mode: Option<LitStr>,
    pub filters: Option<Expr>,
    pub history: Option<Expr>,
    pub debounce_ms: Option<Expr>,
    pub language: Option<LitStr>,
}

/// The list hints of a value control.
#[derive(Default)]
pub struct ListHints {
    pub columns: Option<Expr>,
    pub editable: Option<bool>,
    pub checkable: Option<bool>,
}

/// How an extension control draws the node's other controls.
#[derive(Default)]
pub struct ViewHints {
    /// The file its `weave-control-view-1` is in, as `include_str!` finds it.
    pub view: Option<LitStr>,
    /// The controls it shows in place of their own rows.
    pub owns: Option<Expr>,
    pub tall: Option<bool>,
}

/// The hints only a display control has.
#[derive(Default)]
pub struct DisplayHints {
    /// `plain` unless `format = "..."`.
    pub format: String,
    /// `muted = ...`, true unless the struct says otherwise.
    pub muted: bool,
    pub language: Option<LitStr>,
    pub columns: Option<Expr>,
}

/// A `#[param]`, a bidirectional `#[input]`, or an extension control.
pub struct ValueControl {
    pub kind: String,
    pub name: String,
    pub label: Label,
    pub description: String,
    /// `INTERNAL`, `BIDIRECTIONAL`, or the `role = "..."` a struct names.
    pub role: String,
    pub datatype: String,
    pub persisted: bool,
    pub default: DefaultIr,
    pub choices: Option<Expr>,
    pub show_when: Option<ShowWhen>,
    pub number: NumberHints,
    pub text: TextHints,
    pub list: ListHints,
    pub view: ViewHints,
    pub enabled: Option<bool>,
    pub on_click: Option<HookTarget>,
}

/// A `#[display]` control: what a node shows, never a value it reads.
pub struct DisplayControl {
    pub kind: String,
    pub name: String,
    pub label: Label,
    pub description: String,
    pub datatype: String,
    pub default: DefaultIr,
    pub show_when: Option<ShowWhen>,
    pub hints: DisplayHints,
}

/// A `#[progress]` control.
pub struct ProgressControl {
    pub name: String,
    pub label: Label,
    pub description: String,
    pub default: DefaultIr,
    pub show_when: Option<ShowWhen>,
}

/// An `#[action]` control: a button the node's `on_action` answers.
pub struct ActionControl {
    pub kind: String,
    pub name: String,
    pub label: Label,
    pub description: String,
    /// `None` is the field's own method, unless the node has a fallback
    /// `on_action`.
    pub on_click: Option<HookTarget>,
    /// `enabled = ...`, true unless the struct says otherwise.
    pub enabled: bool,
    /// The button's look; what is left out follows from its label.
    pub icon: Option<String>,
    pub tone: Option<String>,
    pub icon_only: Option<bool>,
    pub show_when: Option<ShowWhen>,
}

/// The control a field declares, in the order the struct writes it. A
/// separator, a heading and the dynamic marker are not controls of a field:
/// they are [`LayoutIr`] entries of their own.
pub enum ControlIr {
    Value(Box<ValueControl>),
    Display(Box<DisplayControl>),
    Progress(Box<ProgressControl>),
    Action(Box<ActionControl>),
}

/// One field that has a role.
pub struct FieldIr {
    pub ident: Ident,
    /// The name the declaration uses (`r#type` is `type`).
    pub name: String,
    pub ty: Type,
    pub role: FieldRole,
    /// The port an input or output declares.
    pub port: Option<PortIr>,
    /// The control a param, display, progress or action declares.
    pub control: Option<ControlIr>,
}

/// Where a declaration's controls come from, in order: the separators,
/// headings and dynamic markers a struct writes between its fields, and the
/// control of each field.
pub enum LayoutIr {
    /// The control of `fields[i]`.
    Control(usize),
    Separator,
    Heading(LitStr),
    Dynamic,
}

/// A whole `#[derive(Node)]` struct.
pub struct NodeIr {
    pub ident: Ident,
    pub kind: LitStr,
    /// The short name: the kind's last segment, unless `name = "..."`.
    pub name: String,
    pub title: String,
    pub class: Option<LitStr>,
    pub subclass: Option<LitStr>,
    pub description: String,
    /// `None` is `env!("CARGO_PKG_VERSION")`.
    pub version: Option<LitStr>,
    pub execution: String,
    pub icon: Option<LitStr>,
    pub native_kernel: Option<LitStr>,
    pub state_api: Option<Expr>,
    pub capabilities: Option<Expr>,
    pub tags: Option<Expr>,
    pub supersedes: Option<Expr>,
    pub examples: Vec<LitStr>,
    pub migrate: Option<Path>,
    pub resident: bool,
    pub dynamic: bool,
    pub structure_keys: Vec<LitStr>,
    pub on_finished: Option<HookTarget>,
    pub on_action: Option<HookTarget>,
    pub cleanup: Option<HookTarget>,
    pub fields: Vec<FieldIr>,
    pub layout: Vec<LayoutIr>,
}

/// Whether a type is the unit type `()`: a control whose value is the field's.
pub fn is_unit(ty: &Type) -> bool {
    matches!(ty, Type::Tuple(t) if t.elems.is_empty())
}
