// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `#[derive(Node)]`'s struct and attributes, read into a [`NodeIr`].
//!
//! Every key an attribute accepts is one row of a table ([`NODE_KEYS`],
//! [`FIELD_KEYS`], [`KIND_KEYS`]): adding an attribute is adding a row, and
//! the diagnostics a struct sees are the ones its attributes write, key by key.

use proc_macro2::Span;
use syn::meta::ParseNestedMeta;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{Data, DeriveInput, Expr, Fields, Lit, LitBool, LitStr, Type};

use crate::ir::{
    ActionControl, ControlIr, DefaultIr, DisplayControl, DisplayHints, FieldIr, FieldRole, HookTarget,
    JsonLiteral, Label, LayoutIr, ListHints, NodeIr, NumberHints, PortIr, ProgressControl, ShowWhen,
    TextHints, ValueControl, ViewHints, is_unit,
};

/// Read one `#[derive(Node)]` struct.
///
/// The checks run in the order a struct reads: its `#[node(...)]` keys, the
/// kind it names, the shape of the struct, its dynamic-ness, then its fields.
pub fn parse(input: &DeriveInput) -> syn::Result<NodeIr> {
    let attrs = node_attrs(input)?;
    let kind = attrs
        .kind
        .clone()
        .ok_or_else(|| syn::Error::new(input.span(), "#[derive(Node)] needs #[node(kind = \"...\")]"))?;
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new(input.span(), "#[derive(Node)] is for a struct"));
    };
    let Fields::Named(named) = &data.fields else {
        return Err(syn::Error::new(input.span(), "#[derive(Node)] needs named fields"));
    };
    let (dynamic, structure_keys) = shape(&attrs, input)?;
    let (fields, layout) = read_fields(&named.named)?;

    let kind_text = kind.value();
    let short = kind_text.rsplit(['.', ':']).next().unwrap_or(&kind_text).to_string();
    let name = attrs.name.as_ref().map(|n| n.value()).unwrap_or_else(|| short.clone());
    let title = attrs.title.as_ref().map(|n| n.value()).unwrap_or_else(|| name.clone());
    let description =
        attrs.description.as_ref().map(|d| d.value()).or_else(|| doc_comment(input)).unwrap_or_default();
    let execution = attrs.execution.as_ref().map(|e| e.value()).unwrap_or_else(|| "native".to_string());
    Ok(NodeIr {
        ident: input.ident.clone(),
        kind,
        name,
        title,
        class: attrs.class,
        subclass: attrs.subclass,
        description,
        version: attrs.version,
        execution,
        icon: attrs.icon,
        native_kernel: attrs.native_kernel,
        state_api: attrs.state_api,
        capabilities: attrs.capabilities,
        tags: attrs.tags,
        supersedes: attrs.supersedes,
        examples: attrs.examples,
        migrate: attrs.migrate,
        resident: attrs.resident.unwrap_or(false),
        dynamic,
        structure_keys,
        on_finished: attrs.on_finished,
        on_action: attrs.on_action,
        cleanup: attrs.cleanup,
        fields,
        layout,
    })
}

/// A key reader: how one attribute key fills the bag it is written on.
type Key<T> = (&'static str, fn(&mut T, ParseNestedMeta) -> syn::Result<()>);

/// Store a value, for a reader that has nothing else to do.
fn set<T>(slot: &mut Option<T>, value: T) -> syn::Result<()> {
    *slot = Some(value);
    Ok(())
}

/// The key's name, or an empty string for a path that is not one.
fn key_of(path: &syn::Path) -> String {
    path.get_ident().map(|i| i.to_string()).unwrap_or_default()
}

fn lit_str(meta: &ParseNestedMeta) -> syn::Result<LitStr> {
    meta.value()?.parse::<LitStr>()
}

fn expr(meta: &ParseNestedMeta) -> syn::Result<Expr> {
    meta.value()?.parse::<Expr>()
}

/// A flag key: `multiline` is true, `multiline = false` is false.
fn flag(meta: &ParseNestedMeta) -> syn::Result<bool> {
    if meta.input.peek(syn::Token![=]) { Ok(meta.value()?.parse::<LitBool>()?.value) } else { Ok(true) }
}

/// A hook key: bare (the field's or the trait's own method), a method name,
/// or a path to a free function.
fn hook(meta: &ParseNestedMeta) -> syn::Result<HookTarget> {
    if !meta.input.peek(syn::Token![=]) {
        return Ok(HookTarget::Inherent);
    }
    let value = meta.value()?;
    if value.peek(LitStr) {
        Ok(HookTarget::Method(value.parse::<LitStr>()?))
    } else {
        Ok(HookTarget::Path(value.parse::<syn::Path>()?))
    }
}

/// The keys a `#[node(...)]` attribute accepts.
#[derive(Default)]
struct NodeAttrs {
    kind: Option<LitStr>,
    name: Option<LitStr>,
    title: Option<LitStr>,
    class: Option<LitStr>,
    subclass: Option<LitStr>,
    description: Option<LitStr>,
    version: Option<LitStr>,
    execution: Option<LitStr>,
    icon: Option<LitStr>,
    native_kernel: Option<LitStr>,
    state_api: Option<Expr>,
    capabilities: Option<Expr>,
    tags: Option<Expr>,
    supersedes: Option<Expr>,
    migrate: Option<syn::Path>,
    examples: Vec<LitStr>,
    resident: Option<bool>,
    dynamic: Option<bool>,
    structure_keys: Option<(Span, Vec<LitStr>)>,
    on_finished: Option<HookTarget>,
    on_action: Option<HookTarget>,
    cleanup: Option<HookTarget>,
}

const NODE_KEYS: &[Key<NodeAttrs>] = &[
    ("kind", |a, m| set(&mut a.kind, lit_str(&m)?)),
    ("name", |a, m| set(&mut a.name, lit_str(&m)?)),
    ("title", |a, m| set(&mut a.title, lit_str(&m)?)),
    ("class", |a, m| set(&mut a.class, lit_str(&m)?)),
    ("subclass", |a, m| set(&mut a.subclass, lit_str(&m)?)),
    ("description", |a, m| set(&mut a.description, lit_str(&m)?)),
    ("version", |a, m| set(&mut a.version, lit_str(&m)?)),
    ("execution", |a, m| set(&mut a.execution, lit_str(&m)?)),
    ("icon", |a, m| set(&mut a.icon, lit_str(&m)?)),
    ("native_kernel", |a, m| set(&mut a.native_kernel, lit_str(&m)?)),
    ("state_api", |a, m| set(&mut a.state_api, expr(&m)?)),
    ("capabilities", |a, m| set(&mut a.capabilities, expr(&m)?)),
    ("tags", |a, m| set(&mut a.tags, expr(&m)?)),
    ("supersedes", |a, m| set(&mut a.supersedes, expr(&m)?)),
    ("migrate", |a, m| set(&mut a.migrate, m.value()?.parse::<syn::Path>()?)),
    ("example", |a, m| {
        a.examples.push(lit_str(&m)?);
        Ok(())
    }),
    ("resident", |a, m| set(&mut a.resident, flag(&m)?)),
    ("dynamic", |a, m| set(&mut a.dynamic, flag(&m)?)),
    ("structure_keys", |a, m| {
        let list = expr(&m)?;
        let keys = string_list(&list)?;
        a.structure_keys = Some((list.span(), keys));
        Ok(())
    }),
    ("on_finished", |a, m| set(&mut a.on_finished, hook(&m)?)),
    ("on_action", |a, m| set(&mut a.on_action, hook(&m)?)),
    ("cleanup", |a, m| set(&mut a.cleanup, hook(&m)?)),
];

fn node_attrs(input: &DeriveInput) -> syn::Result<NodeAttrs> {
    let mut out = NodeAttrs::default();
    for attr in input.attrs.iter().filter(|a| a.path().is_ident("node")) {
        attr.parse_nested_meta(|meta| node_key(&mut out, meta))?;
    }
    Ok(out)
}

fn node_key(attrs: &mut NodeAttrs, meta: ParseNestedMeta) -> syn::Result<()> {
    let key = key_of(&meta.path);
    match NODE_KEYS.iter().find(|(name, _)| *name == key) {
        Some((_, read)) => read(attrs, meta),
        None => Err(meta.error(format!("unknown #[node] key `{key}`"))),
    }
}

/// `structure_keys = &["key"]`: the string literals of a list.
fn string_list(list: &Expr) -> syn::Result<Vec<LitStr>> {
    let inner = match list {
        Expr::Reference(reference) => &*reference.expr,
        other => other,
    };
    let Expr::Array(array) = inner else {
        return Err(syn::Error::new(
            list.span(),
            "structure_keys must be a list of string literals like &[\"key\"]",
        ));
    };
    array
        .elems
        .iter()
        .map(|elem| match elem {
            Expr::Lit(syn::ExprLit { lit: Lit::Str(s), .. }) => Ok(s.clone()),
            _ => Err(syn::Error::new(elem.span(), "structure_keys elements must be string literals")),
        })
        .collect()
}

/// The structure keys and whether the node is dynamic: a dynamic node names
/// what its structure depends on, and nothing else may.
fn shape(attrs: &NodeAttrs, input: &DeriveInput) -> syn::Result<(bool, Vec<LitStr>)> {
    let (keys, span) = match &attrs.structure_keys {
        Some((span, keys)) => (keys.clone(), Some(*span)),
        None => (Vec::new(), None),
    };
    let has_keys = !keys.is_empty();
    if attrs.dynamic == Some(false) && has_keys {
        return Err(syn::Error::new(
            span.unwrap_or_else(|| input.span()),
            "dynamic = false conflicts with non-empty structure_keys",
        ));
    }
    let dynamic = attrs.dynamic.unwrap_or(has_keys);
    if dynamic && !has_keys {
        return Err(syn::Error::new(
            input.span(),
            "#[node(dynamic = true)] requires non-empty structure_keys = &[\"...\"]",
        ));
    }
    Ok((dynamic, keys))
}

/// A field's attributes, before its role is known: the role attribute and
/// every hint it may use arrive in any order and land in one bag.
#[derive(Default)]
struct FieldAttrs {
    role: Option<LitStr>,
    datatype: Option<LitStr>,
    description: Option<LitStr>,
    default: Option<Expr>,
    label: Option<LitStr>,
    no_label: bool,
    min: Option<Expr>,
    max: Option<Expr>,
    step: Option<Expr>,
    decimals: Option<Expr>,
    suffix: Option<LitStr>,
    kind: Option<LitStr>,
    choices: Option<Expr>,
    text: Option<LitStr>,
    placeholder: Option<LitStr>,
    multiline: Option<bool>,
    mode: Option<LitStr>,
    filters: Option<Expr>,
    history: Option<Expr>,
    debounce_ms: Option<Expr>,
    format: Option<LitStr>,
    language: Option<LitStr>,
    columns: Option<Expr>,
    editable: Option<bool>,
    checkable: Option<bool>,
    muted: Option<bool>,
    on_click: Option<HookTarget>,
    enabled: Option<bool>,
    icon: Option<LitStr>,
    tone: Option<LitStr>,
    icon_only: Option<bool>,
    show_when: Option<ShowWhen>,
    view: Option<LitStr>,
    owns: Option<Expr>,
    tall: Option<bool>,
    /// Whether a control key was written: `#[input(label = "...")]` is a
    /// bidirectional port, not a plain one.
    has_control: bool,
}

/// The keys a field attribute accepts, each read into the bag.
const FIELD_KEYS: &[Key<FieldAttrs>] = &[
    ("role", |a, m| set(&mut a.role, lit_str(&m)?)),
    ("datatype", |a, m| set(&mut a.datatype, lit_str(&m)?)),
    ("description", |a, m| set(&mut a.description, lit_str(&m)?)),
    ("default", |a, m| set(&mut a.default, expr(&m)?)),
    ("label", |a, m| set(&mut a.label, lit_str(&m)?)),
    ("no_label", |a, _| {
        a.no_label = true;
        Ok(())
    }),
    ("min", |a, m| set(&mut a.min, expr(&m)?)),
    ("max", |a, m| set(&mut a.max, expr(&m)?)),
    ("step", |a, m| set(&mut a.step, expr(&m)?)),
    ("decimals", |a, m| set(&mut a.decimals, expr(&m)?)),
    ("suffix", |a, m| set(&mut a.suffix, lit_str(&m)?)),
    ("kind", |a, m| set(&mut a.kind, lit_str(&m)?)),
    ("choices", |a, m| set(&mut a.choices, expr(&m)?)),
    ("choice", |a, m| set(&mut a.choices, expr(&m)?)),
    ("options", |a, m| set(&mut a.choices, expr(&m)?)),
    ("text", |a, m| set(&mut a.text, lit_str(&m)?)),
    ("placeholder", |a, m| set(&mut a.placeholder, lit_str(&m)?)),
    ("multiline", |a, m| set(&mut a.multiline, flag(&m)?)),
    ("mode", |a, m| set(&mut a.mode, lit_str(&m)?)),
    ("filters", |a, m| set(&mut a.filters, expr(&m)?)),
    ("history", |a, m| set(&mut a.history, expr(&m)?)),
    ("debounce_ms", |a, m| set(&mut a.debounce_ms, expr(&m)?)),
    ("format", |a, m| set(&mut a.format, lit_str(&m)?)),
    ("language", |a, m| set(&mut a.language, lit_str(&m)?)),
    ("columns", |a, m| set(&mut a.columns, expr(&m)?)),
    ("editable", |a, m| set(&mut a.editable, flag(&m)?)),
    ("checkable", |a, m| set(&mut a.checkable, flag(&m)?)),
    ("muted", |a, m| set(&mut a.muted, flag(&m)?)),
    ("on_click", |a, m| set(&mut a.on_click, hook(&m)?)),
    ("enabled", |a, m| set(&mut a.enabled, flag(&m)?)),
    ("icon", |a, m| set(&mut a.icon, lit_str(&m)?)),
    ("tone", |a, m| set(&mut a.tone, lit_str(&m)?)),
    ("icon_only", |a, m| set(&mut a.icon_only, flag(&m)?)),
    ("show_when", |a, m| set(&mut a.show_when, show_when(&m)?)),
    ("view", |a, m| set(&mut a.view, lit_str(&m)?)),
    ("owns", |a, m| set(&mut a.owns, expr(&m)?)),
    ("tall", |a, m| set(&mut a.tall, flag(&m)?)),
];

/// The keys that name a control kind, and the hints written inside them.
const KIND_KEYS: &[(&str, &[Key<FieldAttrs>])] = &[
    ("path", PATH_KEYS),
    ("code", CODE_KEYS),
    ("markdown", &[]),
    ("tree", TREE_KEYS),
    ("table", TABLE_KEYS),
    ("list", LIST_KEYS),
    ("permission_tree", &[]),
];

const PATH_KEYS: &[Key<FieldAttrs>] = &[
    ("mode", |a, m| set(&mut a.mode, lit_str(&m)?)),
    ("filters", |a, m| set(&mut a.filters, expr(&m)?)),
    ("placeholder", |a, m| set(&mut a.placeholder, lit_str(&m)?)),
    ("history", |a, m| set(&mut a.history, expr(&m)?)),
];

const CODE_KEYS: &[Key<FieldAttrs>] = &[("language", |a, m| set(&mut a.language, lit_str(&m)?))];

const TREE_KEYS: &[Key<FieldAttrs>] = &[
    ("checkable", |a, m| set(&mut a.checkable, flag(&m)?)),
    ("options", |a, m| set(&mut a.choices, expr(&m)?)),
    ("choices", |a, m| set(&mut a.choices, expr(&m)?)),
];

const TABLE_KEYS: &[Key<FieldAttrs>] = &[
    ("columns", |a, m| set(&mut a.columns, expr(&m)?)),
    ("editable", |a, m| set(&mut a.editable, flag(&m)?)),
];

const LIST_KEYS: &[Key<FieldAttrs>] = &[
    ("mode", |a, m| set(&mut a.mode, lit_str(&m)?)),
    ("placeholder", |a, m| set(&mut a.placeholder, lit_str(&m)?)),
    ("editable", |a, m| set(&mut a.editable, flag(&m)?)),
];

/// The keys that make a control: naming one turns an `#[input]` into a
/// bidirectional port.
const CONTROL_KEYS: &[&str] = &[
    "role",
    "default",
    "label",
    "no_label",
    "min",
    "max",
    "step",
    "decimals",
    "suffix",
    "kind",
    "choices",
    "choice",
    "options",
    "text",
    "placeholder",
    "multiline",
    "mode",
    "filters",
    "history",
    "debounce_ms",
    "format",
    "language",
    "columns",
    "editable",
    "checkable",
    "muted",
    "on_click",
    "enabled",
    "icon",
    "tone",
    "icon_only",
    "show_when",
    "view",
    "owns",
    "tall",
    "path",
    "code",
    "markdown",
    "tree",
    "table",
    "list",
    "permission_tree",
];

/// The attributes that give a field its role.
const ROLE_ATTRS: &[(&str, FieldRole)] = &[
    ("input", FieldRole::Input),
    ("param", FieldRole::Param),
    ("output", FieldRole::Output),
    ("display", FieldRole::Display),
    ("progress", FieldRole::Progress),
    ("action", FieldRole::Action),
];

/// A field, with the layout entries written above it.
struct ParsedField {
    layout: Vec<LayoutIr>,
    field: Option<FieldIr>,
}

fn parse_field_attr(attr: &syn::Attribute, out: &mut FieldAttrs) -> syn::Result<()> {
    if matches!(attr.meta, syn::Meta::Path(_)) {
        return Ok(());
    }
    attr.parse_nested_meta(|meta| {
        let key = key_of(&meta.path);
        out.has_control |= CONTROL_KEYS.contains(&key.as_str());
        match FIELD_KEYS.iter().find(|(name, _)| *name == key) {
            Some((_, read)) => read(out, meta),
            None => kind_key(out, meta, &key),
        }
    })
}

/// `path(mode = "file")`, `table(columns = &[...])` and the rest: the key sets
/// the control's kind, and reads the hints written inside it.
fn kind_key(attrs: &mut FieldAttrs, meta: ParseNestedMeta, key: &str) -> syn::Result<()> {
    let Some((_, nested)) = KIND_KEYS.iter().find(|(name, _)| *name == key) else {
        return Err(meta.error(format!("unknown key `{key}`")));
    };
    attrs.kind = Some(LitStr::new(key, meta.path.span()));
    if !meta.input.peek(syn::token::Paren) {
        return Ok(());
    }
    meta.parse_nested_meta(|sub| {
        let sk = key_of(&sub.path);
        match nested.iter().find(|(name, _)| *name == sk) {
            Some((_, read)) => read(attrs, sub),
            None => Err(sub.error(format!("unknown {key}(...) key `{sk}`"))),
        }
    })
}

/// `#[separator]`, `#[heading("...")]` and `#[dynamic]` are entries of their
/// own, in the order the struct writes them.
fn layout_attr(attr: &syn::Attribute) -> syn::Result<Option<LayoutIr>> {
    if attr.path().is_ident("separator") {
        return Ok(Some(LayoutIr::Separator));
    }
    if attr.path().is_ident("heading") {
        return Ok(Some(LayoutIr::Heading(heading_text(attr)?)));
    }
    Ok(attr.path().is_ident("dynamic").then_some(LayoutIr::Dynamic))
}

fn heading_text(attr: &syn::Attribute) -> syn::Result<LitStr> {
    if let syn::Meta::List(list) = &attr.meta
        && let Ok(text) = syn::parse2::<LitStr>(list.tokens.clone())
    {
        return Ok(text);
    }
    let mut text: Option<LitStr> = None;
    attr.parse_nested_meta(|meta| {
        let key = key_of(&meta.path);
        if key == "text" {
            text = Some(lit_str(&meta)?);
            Ok(())
        } else {
            Err(meta.error(format!("unknown #[heading] key `{key}`")))
        }
    })?;
    text.ok_or_else(|| syn::Error::new(attr.span(), "#[heading(\"...\")] needs heading text"))
}

/// `#[input]` and `#[param]` together name a bidirectional port; every other
/// pair of roles is a mistake.
fn is_bidirectional_pair(a: FieldRole, b: FieldRole) -> bool {
    matches!((a, b), (FieldRole::Input, FieldRole::Param) | (FieldRole::Param, FieldRole::Input))
}

/// The role the attributes a field carries name, if any: `#[input]` with a
/// control on it is a bidirectional port.
fn role_of(roles: &[FieldRole], has_control: bool) -> Option<FieldRole> {
    let has = |role| roles.contains(&role);
    if has(FieldRole::Input) && (has(FieldRole::Param) || has_control) {
        return Some(FieldRole::Bidirectional);
    }
    [FieldRole::Input, FieldRole::Param, FieldRole::Output, FieldRole::Display]
        .into_iter()
        .chain([FieldRole::Progress, FieldRole::Action])
        .find(|role| has(*role))
}

/// Every field's control, and where each one goes.
fn read_fields(named: &Punctuated<syn::Field, syn::Token![,]>) -> syn::Result<(Vec<FieldIr>, Vec<LayoutIr>)> {
    let mut fields = Vec::new();
    let mut layout = Vec::new();
    for field in named {
        let parsed = read_field(field)?;
        layout.extend(parsed.layout);
        let Some(ir) = parsed.field else { continue };
        if ir.control.is_some() {
            layout.push(LayoutIr::Control(fields.len()));
        }
        fields.push(ir);
    }
    Ok((fields, layout))
}

fn read_field(field: &syn::Field) -> syn::Result<ParsedField> {
    let mut attrs = FieldAttrs::default();
    let mut roles = Vec::new();
    let mut layout = Vec::new();
    for attr in &field.attrs {
        if let Some(item) = layout_attr(attr)? {
            layout.push(item);
            continue;
        }
        let Some((_, role)) = ROLE_ATTRS.iter().find(|(name, _)| attr.path().is_ident(*name)) else {
            continue;
        };
        if roles.iter().any(|other| !is_bidirectional_pair(*other, *role)) {
            return Err(syn::Error::new(attr.span(), "conflicting field role attribute"));
        }
        roles.push(*role);
        parse_field_attr(attr, &mut attrs)?;
    }
    let Some(role) = role_of(&roles, attrs.has_control) else {
        return Ok(ParsedField { layout, field: None });
    };
    let ident = field.ident.clone().expect("a named field has an ident");
    let name = ident.to_string().trim_start_matches("r#").to_string();
    let ty = field.ty.clone();
    let port = (role.has_input() || role.has_output()).then(|| port(&ty, &attrs));
    let control = match role {
        FieldRole::Input | FieldRole::Output => None,
        FieldRole::Bidirectional | FieldRole::Param => Some(value_control(&name, &ty, role, &attrs)),
        FieldRole::Display => Some(display_control(&name, &attrs)),
        FieldRole::Progress => Some(progress_control(&name, &attrs)),
        FieldRole::Action => Some(action_control(&name, &attrs)),
    };
    Ok(ParsedField { layout, field: Some(FieldIr { ident, name, ty, role, port, control }) })
}

/// The port a field declares: the type it travels as, and whether it is
/// optional.
fn port(ty: &Type, attrs: &FieldAttrs) -> PortIr {
    let (type_name, optional) = type_name(ty);
    PortIr {
        datatype: attrs
            .datatype
            .as_ref()
            .map(|d| d.value())
            .unwrap_or_else(|| datatype_of(&type_name).to_string()),
        description: attrs.description.as_ref().map(|d| d.value()).unwrap_or_default(),
        required: !optional,
    }
}

/// The control a `#[param]` or a bidirectional `#[input]` declares.
fn value_control(name: &str, ty: &Type, role: FieldRole, attrs: &FieldAttrs) -> ControlIr {
    let (type_name, _) = type_name(ty);
    let kind = control_kind(attrs, &type_name);
    let datatype = attrs
        .datatype
        .as_ref()
        .map(|d| d.value())
        .unwrap_or_else(|| control_datatype_of(&kind, &type_name).to_string());
    let bidirectional = matches!(role, FieldRole::Bidirectional);
    let role =
        attrs.role.as_ref().map(|r| r.value()).unwrap_or_else(|| {
            if bidirectional { "BIDIRECTIONAL".to_string() } else { "INTERNAL".to_string() }
        });
    let persisted = !(matches!(kind.as_str(), "display" | "progress" | "action")
        || matches!(role.as_str(), "DISPLAY" | "ACTION"));
    ControlIr::Value(Box::new(ValueControl {
        kind,
        name: name.to_string(),
        label: label(name, attrs),
        description: attrs.description.as_ref().map(|d| d.value()).unwrap_or_default(),
        role,
        datatype,
        persisted,
        default: value_default(ty, attrs),
        choices: attrs.choices.clone(),
        show_when: attrs.show_when.clone(),
        number: NumberHints {
            min: attrs.min.clone(),
            max: attrs.max.clone(),
            step: attrs.step.clone(),
            decimals: attrs.decimals.clone(),
        },
        text: TextHints {
            suffix: attrs.suffix.clone(),
            text: attrs.text.clone(),
            placeholder: attrs.placeholder.clone(),
            multiline: attrs.multiline,
            mode: attrs.mode.clone(),
            filters: attrs.filters.clone(),
            history: attrs.history.clone(),
            debounce_ms: attrs.debounce_ms.clone(),
            language: attrs.language.clone(),
        },
        list: ListHints {
            columns: attrs.columns.clone(),
            editable: attrs.editable,
            checkable: attrs.checkable,
        },
        view: ViewHints { view: attrs.view.clone(), owns: attrs.owns.clone(), tall: attrs.tall },
        enabled: attrs.enabled,
        on_click: attrs.on_click.clone(),
    }))
}

/// `#[display(...)]`: what the node shows, never a value it reads.
fn display_control(name: &str, attrs: &FieldAttrs) -> ControlIr {
    let format = attrs.format.as_ref().map(|f| f.value()).unwrap_or_else(|| "plain".to_string());
    let default = match &attrs.default {
        Some(e) => DefaultIr::Expr(e.clone()),
        None if format == "table" => DefaultIr::EmptyList,
        None if format == "plot" => DefaultIr::EmptyMap,
        None => DefaultIr::EmptyText,
    };
    ControlIr::Display(Box::new(DisplayControl {
        kind: attrs.kind.as_ref().map(|k| k.value()).unwrap_or_else(|| "display".to_string()),
        name: name.to_string(),
        label: label(name, attrs),
        description: attrs.description.as_ref().map(|d| d.value()).unwrap_or_default(),
        datatype: attrs.datatype.as_ref().map(|d| d.value()).unwrap_or_else(|| "string".to_string()),
        default,
        show_when: attrs.show_when.clone(),
        hints: DisplayHints {
            format,
            muted: attrs.muted.unwrap_or(true),
            language: attrs.language.clone(),
            columns: attrs.columns.clone(),
        },
    }))
}

/// `#[progress(...)]`: how far a node is through its work.
fn progress_control(name: &str, attrs: &FieldAttrs) -> ControlIr {
    let default = match &attrs.default {
        Some(e) => DefaultIr::Expr(e.clone()),
        None => DefaultIr::Zero,
    };
    ControlIr::Progress(Box::new(ProgressControl {
        name: name.to_string(),
        label: label(name, attrs),
        description: attrs.description.as_ref().map(|d| d.value()).unwrap_or_default(),
        default,
        show_when: attrs.show_when.clone(),
    }))
}

/// `#[action(...)]`: a button the node's `on_action` answers.
fn action_control(name: &str, attrs: &FieldAttrs) -> ControlIr {
    ControlIr::Action(Box::new(ActionControl {
        kind: attrs.kind.as_ref().map(|k| k.value()).unwrap_or_else(|| "action".to_string()),
        name: name.to_string(),
        label: label(name, attrs),
        description: attrs.description.as_ref().map(|d| d.value()).unwrap_or_default(),
        on_click: attrs.on_click.clone(),
        enabled: attrs.enabled.unwrap_or(true),
        icon: attrs.icon.as_ref().map(|i| i.value()),
        tone: attrs.tone.as_ref().map(|t| t.value()),
        icon_only: attrs.icon_only,
        show_when: attrs.show_when.clone(),
    }))
}

/// The control a value type is edited with: the kind it names, else a choice
/// when it lists choices, else what its Rust type suggests.
fn control_kind(attrs: &FieldAttrs, type_name: &str) -> String {
    match (&attrs.kind, &attrs.choices) {
        (Some(kind), _) => kind.value(),
        (None, Some(_)) => "choice".to_string(),
        (None, None) => control_of(type_name).to_string(),
    }
}

/// The value a control starts with.
fn value_default(ty: &Type, attrs: &FieldAttrs) -> DefaultIr {
    if let Some(e) = &attrs.default {
        return DefaultIr::Expr(e.clone());
    }
    match control_kind(attrs, &type_name(ty).0).as_str() {
        "choice" => DefaultIr::FirstChoice { choices: attrs.choices.clone(), ty: ty.clone() },
        "table" | "list" | "permission_tree" => DefaultIr::EmptyList,
        "tree" if attrs.checkable == Some(true) => DefaultIr::EmptyList,
        "tree" => DefaultIr::Null,
        _ if is_unit(ty) => DefaultIr::Null,
        _ => DefaultIr::TypeDefault(ty.clone()),
    }
}

/// A control's label: the one it names, the field's name made readable, or
/// none at all (`no_label`).
fn label(name: &str, attrs: &FieldAttrs) -> Label {
    if attrs.no_label {
        return Label::Hidden;
    }
    Label::Text(attrs.label.as_ref().map(|l| l.value()).unwrap_or_else(|| default_label(name)))
}

/// `gain_factor` -> `Gain factor`.
fn default_label(name: &str) -> String {
    let mut out = name.replace('_', " ");
    if let Some(first) = out.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    out
}

/// `show_when`: a `"ctrl == 'value'"` string, or the values computed at
/// runtime.
fn show_when(meta: &ParseNestedMeta) -> syn::Result<ShowWhen> {
    if meta.input.peek(syn::Token![=]) {
        return show_when_text(&lit_str(meta)?);
    }
    let content;
    syn::parenthesized!(content in meta.input);
    if content.peek(LitStr) {
        let control: LitStr = content.parse()?;
        let _: syn::Token![,] = content.parse()?;
        let values: Expr = content.parse()?;
        return Ok(ShowWhen::Dynamic { control, values });
    }
    let mut control: Option<LitStr> = None;
    let mut values: Option<Expr> = None;
    while !content.is_empty() {
        let key: syn::Ident = content.parse()?;
        let _: syn::Token![=] = content.parse()?;
        match key.to_string().as_str() {
            "control" => control = Some(content.parse()?),
            "values" => values = Some(content.parse()?),
            other => return Err(syn::Error::new(key.span(), format!("unknown show_when key `{other}`"))),
        }
        if content.peek(syn::Token![,]) {
            let _: syn::Token![,] = content.parse()?;
        }
    }
    let control = control.ok_or_else(|| syn::Error::new(meta.path.span(), "show_when missing `control`"))?;
    let values = values.ok_or_else(|| syn::Error::new(meta.path.span(), "show_when missing `values`"))?;
    Ok(ShowWhen::Dynamic { control, values })
}

/// `"ctrl == 'value'"` or `"ctrl in ('a', 'b')"`: a control, and the values
/// it must have.
fn show_when_text(text: &LitStr) -> syn::Result<ShowWhen> {
    let raw = text.value();
    let trimmed = raw.trim();
    if let Some(at) = find_top_level_eq(trimmed) {
        let control = trimmed[..at].trim();
        if control.is_empty() {
            return Err(syn::Error::new(text.span(), "show_when missing control name before `==`"));
        }
        let value = json_literal(&trimmed[at + 2..], text.span())?;
        return Ok(ShowWhen::Static { control: control.to_string(), values: vec![value] });
    }
    if let Some((start, end)) = find_top_level_in(trimmed) {
        let control = trimmed[..start].trim();
        if control.is_empty() {
            return Err(syn::Error::new(text.span(), "show_when missing control name before `in`"));
        }
        let rhs = trimmed[end..].trim();
        let inner = rhs
            .strip_prefix('(')
            .and_then(|r| r.strip_suffix(')'))
            .or_else(|| rhs.strip_prefix('[').and_then(|r| r.strip_suffix(']')))
            .ok_or_else(|| {
                syn::Error::new(text.span(), "show_when `in` expects `('a', 'b')` or `['a', 'b']`")
            })?;
        let mut values = Vec::new();
        for item in split_csv_respecting_quotes(inner) {
            values.push(json_literal(&item, text.span())?);
        }
        if values.is_empty() {
            return Err(syn::Error::new(text.span(), "show_when `in` list must not be empty"));
        }
        return Ok(ShowWhen::Static { control: control.to_string(), values });
    }
    Err(syn::Error::new(
        text.span(),
        "show_when string must look like \"ctrl == 'val'\" or \"ctrl in ('a', 'b')\"",
    ))
}

/// One value of a `show_when` string: a quoted string, a number, a boolean,
/// or a bare word taken as text.
fn json_literal(raw: &str, span: Span) -> syn::Result<JsonLiteral> {
    let text = raw.trim();
    if let Some(inner) = text.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')) {
        return Ok(JsonLiteral::Text(unescape_quoted(inner, '\'')));
    }
    if let Some(inner) = text.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        return Ok(JsonLiteral::Text(unescape_quoted(inner, '"')));
    }
    if text == "true" {
        return Ok(JsonLiteral::Bool(true));
    }
    if text == "false" {
        return Ok(JsonLiteral::Bool(false));
    }
    if let Ok(i) = text.parse::<i64>() {
        return Ok(JsonLiteral::Int(i));
    }
    if let Ok(f) = text.parse::<f64>() {
        return Ok(JsonLiteral::Float(f));
    }
    if text.is_empty() {
        return Err(syn::Error::new(span, "empty value in show_when expression"));
    }
    Ok(JsonLiteral::Word(text.to_string()))
}

fn unescape_quoted(text: &str, quote: char) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some(next) if next == quote || next == '\\' => out.push(next),
            Some(next) => {
                out.push('\\');
                out.push(next);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// The one `==` a `show_when` string compares with, outside its quotes.
fn find_top_level_eq(text: &str) -> Option<usize> {
    top_level_offsets(text).into_iter().find(|at| text[*at..].starts_with("=="))
}

/// The one `in` a `show_when` string lists with, outside its quotes.
fn find_top_level_in(text: &str) -> Option<(usize, usize)> {
    top_level_offsets(text).into_iter().find_map(|at| {
        if at == 0 || !text[at..].starts_with("in") {
            return None;
        }
        let before_is_space = text[..at].chars().next_back().is_some_and(char::is_whitespace);
        let after = &text[at + 2..];
        let after_opens =
            after.starts_with(char::is_whitespace) || after.starts_with('(') || after.starts_with('[');
        (before_is_space && after_opens).then_some((at, at + 2))
    })
}

/// Where the characters outside quotes sit: a `==` or an `in` inside a quoted
/// value is part of the value, not an operator.
fn top_level_offsets(text: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (at, ch) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match quote {
            Some(_) if ch == '\\' => escaped = true,
            Some(open) if ch == open => quote = None,
            Some(_) => {}
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None => out.push(at),
        }
    }
    out
}

/// Split a `show_when` list on its commas, keeping quoted commas.
fn split_csv_respecting_quotes(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in text.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        match quote {
            Some(q) => {
                cur.push(ch);
                if ch == '\\' {
                    escaped = true;
                } else if ch == q {
                    quote = None;
                }
            }
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    cur.push(ch);
                }
                ',' => {
                    if !cur.trim().is_empty() {
                        out.push(cur.trim().to_string());
                    }
                    cur.clear();
                }
                _ => cur.push(ch),
            },
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// The last path segment of a type, and whether it was wrapped in `Option`.
fn type_name(ty: &Type) -> (String, bool) {
    if let Type::Path(path) = ty
        && let Some(segment) = path.path.segments.last()
    {
        let name = segment.ident.to_string();
        if name == "Option"
            && let syn::PathArguments::AngleBracketed(args) = &segment.arguments
            && let Some(syn::GenericArgument::Type(inner)) = args.args.first()
        {
            return (type_name(inner).0, true);
        }
        if name == "Vec" {
            return ("Vec".into(), false);
        }
        return (name, false);
    }
    (String::new(), false)
}

/// The port type a Rust type travels as.
fn datatype_of(name: &str) -> &'static str {
    match name {
        "f64" | "f32" => "float",
        "i64" | "i32" | "i16" | "i8" | "u64" | "u32" | "u16" | "u8" | "usize" | "isize" => "int",
        "bool" => "bool",
        "String" => "string",
        "Array" | "Vec" => "ndarray",
        "Json" => "json",
        _ => "any",
    }
}

/// The control kind a Rust type is edited with.
fn control_of(name: &str) -> &'static str {
    match name {
        "f64" | "f32" => "float",
        "i64" | "i32" | "i16" | "i8" | "u64" | "u32" | "u16" | "u8" | "usize" | "isize" => "int",
        "bool" => "bool",
        _ => "text",
    }
}

/// The datatype a control's value travels as.
fn control_datatype_of(ckind: &str, type_name: &str) -> &'static str {
    match ckind {
        "float" | "progress" => "float",
        "int" => "int",
        "bool" => "bool",
        "choice" | "text" | "path" | "markdown" | "code" => "string",
        "table" | "list" | "permission_tree" => "list",
        "tree" | "action" => "any",
        "display" => "string",
        _ => match datatype_of(type_name) {
            "ndarray" => "any",
            other => other,
        },
    }
}

/// A struct's `///` lines, joined: the description a declaration shows when
/// `description = "..."` is not written.
fn doc_comment(input: &DeriveInput) -> Option<String> {
    let mut lines = Vec::new();
    for attr in &input.attrs {
        if !attr.path().is_ident("doc") {
            continue;
        }
        if let syn::Meta::NameValue(nv) = &attr.meta
            && let Expr::Lit(syn::ExprLit { lit: Lit::Str(s), .. }) = &nv.value
        {
            lines.push(s.value().trim().to_string());
        }
    }
    let text = lines.join(" ").trim().to_string();
    (!text.is_empty()).then_some(text)
}
