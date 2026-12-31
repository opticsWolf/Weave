// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! [`NodeIr`] to the `impl Node`: one small emitter per part of the impl.
//!
//! Nothing here reads attribute syntax, and nothing in
//! [`parse`](crate::parse) writes tokens: a diagnostic and a `quote!` never
//! meet in one function.

use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::{Expr, Ident, LitStr, Type};

use crate::ir::{
    ActionControl, ControlIr, DefaultIr, DisplayControl, FieldIr, FieldRole, HookTarget, JsonLiteral, Label,
    LayoutIr, NodeIr, ProgressControl, ShowWhen, ValueControl, is_unit,
};

/// The `impl Node` a struct's IR describes.
pub fn emit(ir: &NodeIr) -> Tokens {
    let ident = &ir.ident;
    let kind = &ir.kind;
    let state_api = match &ir.state_api {
        Some(e) => quote!(#e),
        None => quote!(2),
    };
    let resident = ir.resident;
    let dynamic = ir.dynamic;
    let wants_finished = ir.on_finished.is_some();
    let declaration = declaration(ir);
    let read = reads(ir, Read::Fresh);
    let apply = reads(ir, Read::Apply);
    let hook = reads(ir, Read::Hook);
    let write = writes(ir);
    let migrate = migrate(ir);
    let dynamic_impl = dynamic_impl(ir);
    let on_action_impl = on_action_impl(ir);
    let on_finished_impl = on_finished_impl(ir);
    let cleanup_impl = cleanup_impl(ir);
    quote! {
        impl ::weave_node::Node for #ident {
            const KIND: &'static str = #kind;
            const STATE_API: u32 = #state_api;
            const RESIDENT: bool = #resident;
            const DYNAMIC: bool = #dynamic;
            const WANTS_FINISHED: bool = #wants_finished;

            fn is_resident() -> bool {
                #resident
            }

            fn wants_finished() -> bool {
                #wants_finished
            }

            fn declaration() -> ::weave_node::Json {
                #declaration
            }

            fn read(inputs: &::weave_node::Inputs) -> ::core::result::Result<Self, ::std::string::String> {
                let mut node = <Self as ::core::default::Default>::default();
                #(#read)*
                ::core::result::Result::Ok(node)
            }

            fn apply_inputs(&mut self, inputs: &::weave_node::Inputs) -> ::core::result::Result<(), ::std::string::String> {
                #(#apply)*
                ::core::result::Result::Ok(())
            }

            fn apply_hook_inputs(&mut self, inputs: &::weave_node::Inputs) -> ::core::result::Result<(), ::std::string::String> {
                #(#hook)*
                ::core::result::Result::Ok(())
            }

            fn write(mut self, outputs: &mut ::weave_node::Outputs) {
                #(#write)*
            }

            fn write_outputs(&mut self, outputs: &mut ::weave_node::Outputs) {
                #(#write)*
            }

            fn migrate(from_api: u32, state: &str) -> ::core::result::Result<::std::string::String, ::std::string::String> {
                #migrate
            }

            #dynamic_impl
            #on_action_impl
            #on_finished_impl
            #cleanup_impl
        }
    }
}

/// The declaration: the ports, the controls in layout order, and the metadata
/// a host sorts the kind by.
fn declaration(ir: &NodeIr) -> Tokens {
    let kind = &ir.kind;
    let name = &ir.name;
    let title = &ir.title;
    let class = opt_json(&ir.class);
    let subclass = opt_json(&ir.subclass);
    let description = &ir.description;
    let tags = expr_json(&ir.tags, quote!(::weave_node::json!([])));
    let icon = opt_json(&ir.icon);
    let version = match &ir.version {
        Some(v) => quote!(::weave_node::json!(#v)),
        None => quote!(::weave_node::json!(env!("CARGO_PKG_VERSION"))),
    };
    let supersedes = expr_json(&ir.supersedes, quote!(::weave_node::json!([])));
    let execution = &ir.execution;
    let capabilities = expr_json(&ir.capabilities, quote!(::weave_node::json!([])));
    let native_kernel = opt_json(&ir.native_kernel);
    let structure_keys = &ir.structure_keys;
    let dynamic = ir.dynamic;
    let controls: Vec<Tokens> = ir.layout.iter().filter_map(|item| layout_entry(ir, item)).collect();
    let inputs: Vec<Tokens> =
        ir.fields.iter().filter(|f| f.role.has_input()).filter_map(|f| port_json(f, true)).collect();
    let outputs: Vec<Tokens> =
        ir.fields.iter().filter(|f| f.role.has_output()).filter_map(|f| port_json(f, false)).collect();
    let examples = ir.examples.iter().map(|example| {
        let text = example.value();
        quote!(::weave_node::serde_json::from_str::<::weave_node::Json>(#text).expect("an example is JSON"))
    });
    let resident = ir.resident.then(|| quote!(decl["resident"] = ::weave_node::json!(true);));
    quote! {
        let controls: ::std::vec::Vec<::weave_node::Json> = ::std::vec![#(#controls),*];
        let examples: ::std::vec::Vec<::weave_node::Json> = ::std::vec![#(#examples),*];
        let mut decl = ::weave_node::json!({
            "format": "weave-declaration-2",
            "kind": #kind,
            "module": env!("CARGO_PKG_NAME"),
            "language": "rust",
            "provider": "",
            "meta": {
                "name": #name, "title": #title, "class": #class, "subclass": #subclass,
                "description": #description, "tags": #tags, "icon": #icon, "version": #version,
                "supersedes": #supersedes,
            },
            "execution": #execution,
            "ports": {
                "inputs": [#(#inputs),*],
                "outputs": [#(#outputs),*],
            },
            "controls": controls,
            "structure": {"keys": [#(#structure_keys),*], "dynamic": #dynamic},
            "capabilities": #capabilities,
            "examples": examples,
            "native_kernel": #native_kernel,
            "state": {"api": <Self as ::weave_node::Node>::STATE_API, "signature": ""},
        });
        #resident
        ::weave_node::finalize_declaration(decl)
    }
}

/// One entry of the `controls` list.
fn layout_entry(ir: &NodeIr, item: &LayoutIr) -> Option<Tokens> {
    match item {
        LayoutIr::Separator => Some(quote!(::weave_node::json!({"kind": "separator"}))),
        LayoutIr::Heading(text) => Some(quote!(::weave_node::json!({"kind": "heading", "text": #text}))),
        LayoutIr::Dynamic => Some(quote!(::weave_node::json!({"kind": "dynamic"}))),
        LayoutIr::Control(at) => ir.fields[*at].control.as_ref().map(control),
    }
}

/// One control.
fn control(control: &ControlIr) -> Tokens {
    match control {
        ControlIr::Value(value) => value_control(value),
        ControlIr::Display(display) => display_control(display),
        ControlIr::Progress(progress) => progress_control(progress),
        ControlIr::Action(action) => action_control(action),
    }
}

fn value_control(control: &ValueControl) -> Tokens {
    let kind = &control.kind;
    let name = &control.name;
    let label = label_json(&control.label);
    let description = &control.description;
    let role = &control.role;
    let datatype = &control.datatype;
    let persisted = control.persisted;
    let default = control.default.declaration();
    let choices = expr_json(&control.choices, quote!(::weave_node::Json::Null));
    let show_when = show_when_json(&control.show_when);
    let min = opt_json_expr(&control.number.min);
    let max = opt_json_expr(&control.number.max);
    let step = opt_json_expr(&control.number.step);
    let decimals = opt_json_expr(&control.number.decimals);
    let suffix = opt_json(&control.text.suffix);
    let text = opt_json(&control.text.text);
    let placeholder = opt_json(&control.text.placeholder);
    let multiline = opt_json_bool(&control.text.multiline);
    let mode = kind_hint_str(&control.text.mode, kind, &["path"], "file");
    let filters = kind_hint_expr(&control.text.filters, kind, &["path"], quote!(::weave_node::json!([])));
    let history = opt_json_expr(&control.text.history);
    let debounce_ms = opt_json_expr(&control.text.debounce_ms);
    let language = kind_hint_str(&control.text.language, kind, &["code"], "python");
    let columns = kind_hint_expr(&control.list.columns, kind, &["table"], quote!(::weave_node::json!([])));
    let editable = kind_hint_bool(&control.list.editable, kind, &["table", "list"], true);
    let checkable = kind_hint_bool(&control.list.checkable, kind, &["tree"], false);
    // Read where the node's source is, so a mistake in the file is found by
    // the crate's own tests and not by whoever loads the plugin.
    let view = match &control.view.view {
        Some(file) => quote!(::weave_node::view_json(#file, include_str!(#file))),
        None => quote!(::weave_node::Json::Null),
    };
    let owns = expr_json(&control.view.owns, quote!(::weave_node::Json::Null));
    let tall = opt_json_bool(&control.view.tall);
    let enabled = opt_json_bool(&control.enabled);
    let on_click = match &control.on_click {
        Some(target) => {
            let recorded = target.recorded().unwrap_or_else(|| control.name.clone());
            quote!(::weave_node::json!(#recorded))
        }
        None => quote!(::weave_node::Json::Null),
    };
    quote!(::weave_node::control(::weave_node::json!({
        "kind": #kind, "name": #name, "label": #label, "description": #description,
        "role": #role, "datatype": #datatype, "persisted": #persisted, "default": #default,
        "show_when": #show_when,
        "minimum": #min, "maximum": #max, "step": #step, "decimals": #decimals,
        "suffix": #suffix, "text": #text, "placeholder": #placeholder,
        "multiline": #multiline, "mode": #mode, "filters": #filters, "history": #history,
        "debounce_ms": #debounce_ms, "language": #language, "columns": #columns,
        "editable": #editable, "checkable": #checkable,
        "enabled": #enabled, "on_click": #on_click,
        "tall": #tall, "owns": #owns, "view": #view,
    }), #choices))
}

fn display_control(control: &DisplayControl) -> Tokens {
    let kind = &control.kind;
    let name = &control.name;
    let label = label_json(&control.label);
    let description = &control.description;
    let datatype = &control.datatype;
    let default = control.default.declaration();
    let show_when = show_when_json(&control.show_when);
    let muted = control.hints.muted;
    let format = &control.hints.format;
    let language = kind_hint_str(&control.hints.language, format, &["code", "diff"], "python");
    let columns = kind_hint_expr(&control.hints.columns, format, &["table"], quote!(::weave_node::json!([])));
    quote!(::weave_node::control(
        ::weave_node::json!({
            "kind": #kind, "name": #name, "label": #label, "description": #description,
            "role": "DISPLAY", "datatype": #datatype, "persisted": false, "default": #default,
            "show_when": #show_when, "muted": #muted, "format": #format,
            "language": #language, "columns": #columns,
        }),
        ::weave_node::Json::Null
    ))
}

fn progress_control(control: &ProgressControl) -> Tokens {
    let name = &control.name;
    let label = label_json(&control.label);
    let description = &control.description;
    let default = control.default.declaration();
    let show_when = show_when_json(&control.show_when);
    quote!(::weave_node::control(
        ::weave_node::json!({
            "kind": "progress", "name": #name, "label": #label, "description": #description,
            "role": "DISPLAY", "datatype": "float", "persisted": false, "default": #default,
            "show_when": #show_when,
        }),
        ::weave_node::Json::Null
    ))
}

fn action_control(control: &ActionControl) -> Tokens {
    let kind = &control.kind;
    let name = &control.name;
    let label = label_json(&control.label);
    let description = &control.description;
    let on_click =
        control.on_click.as_ref().and_then(HookTarget::recorded).unwrap_or_else(|| control.name.clone());
    let enabled = control.enabled;
    let icon = option_json(&control.icon);
    let tone = option_json(&control.tone);
    let icon_only = option_json(&control.icon_only);
    let show_when = show_when_json(&control.show_when);
    quote!(::weave_node::control(
        ::weave_node::json!({
            "kind": #kind, "name": #name, "label": #label, "description": #description,
            "role": "ACTION", "datatype": "any", "persisted": false,
            "on_click": #on_click, "enabled": #enabled,
            "icon": #icon, "tone": #tone, "icon_only": #icon_only,
            "show_when": #show_when,
        }),
        ::weave_node::Json::Null
    ))
}

/// A value the attribute may leave out: `null`, which `control` drops.
fn option_json<T: quote::ToTokens>(value: &Option<T>) -> Tokens {
    match value {
        Some(value) => quote!(#value),
        None => quote!(null),
    }
}

/// The port an input or an output declares.
fn port_json(field: &FieldIr, input: bool) -> Option<Tokens> {
    let port = field.port.as_ref()?;
    let name = &field.name;
    let datatype = &port.datatype;
    let description = &port.description;
    let required = port.required;
    Some(if input {
        quote!(::weave_node::json!({
            "name": #name, "type": #datatype, "description": #description, "required": #required,
        }))
    } else {
        quote!(::weave_node::json!({
            "name": #name, "type": #datatype, "description": #description,
        }))
    })
}

/// Which read a field's line belongs to: `read` builds a node, while
/// `apply_inputs` and `apply_hook_inputs` update the one the host holds (a
/// hook reads a missing input as its default).
#[derive(Clone, Copy)]
enum Read {
    Fresh,
    Apply,
    Hook,
}

/// The lines that read a node's inputs.
fn reads(ir: &NodeIr, kind: Read) -> Vec<Tokens> {
    ir.fields.iter().filter(|field| is_read(field)).map(|field| read_line(field, kind)).collect()
}

/// Whether a field is read at all: a unit param carries no value.
fn is_read(field: &FieldIr) -> bool {
    match field.role {
        FieldRole::Input | FieldRole::Bidirectional => true,
        FieldRole::Param => !is_unit(&field.ty),
        _ => false,
    }
}

fn read_line(field: &FieldIr, kind: Read) -> Tokens {
    let ident = &field.ident;
    let name = &field.name;
    let target = match kind {
        Read::Fresh => quote!(node),
        Read::Apply | Read::Hook => quote!(self),
    };
    let default = runtime_default(field);
    let call = match field.role {
        FieldRole::Input if matches!(kind, Read::Hook) => quote!(inputs.port_or_default(#name)),
        FieldRole::Input => quote!(inputs.port(#name)),
        FieldRole::Bidirectional => quote!(inputs.bidirectional(#name, #default)),
        _ => quote!(inputs.param(#name, #default)),
    };
    quote!(#target.#ident = #call?;)
}

/// The lines that write a node's outputs.
fn writes(ir: &NodeIr) -> Vec<Tokens> {
    ir.fields
        .iter()
        .filter(|field| field.role.has_output())
        .map(|field| {
            let ident = &field.ident;
            let name = &field.name;
            quote!(outputs.set(#name, ::core::mem::take(&mut self.#ident));)
        })
        .collect()
}

/// The value a param or bidirectional field reads when nothing set it.
fn runtime_default(field: &FieldIr) -> Tokens {
    match field.control.as_ref() {
        Some(ControlIr::Value(control)) => control.default.runtime(),
        _ => quote!(::weave_node::Json::Null),
    }
}

fn migrate(ir: &NodeIr) -> Tokens {
    match &ir.migrate {
        Some(path) => quote!(#path(from_api, state)),
        None => {
            let kind = &ir.kind;
            quote!(::weave_node::no_migration(#kind, <Self as ::weave_node::Node>::STATE_API, from_api, state))
        }
    }
}

/// The hooks a dynamic node answers, which read its structure from a fresh
/// node.
fn dynamic_impl(ir: &NodeIr) -> Tokens {
    if !ir.dynamic {
        return quote!();
    }
    let keys = &ir.structure_keys;
    quote! {
        fn structure_keys() -> &'static [&'static str] {
            &[#(#keys),*]
        }
        fn is_dynamic() -> bool {
            true
        }
        fn facts(inputs: &::weave_node::Inputs, _state: ::core::option::Option<&str>) -> ::core::result::Result<::weave_node::Json, ::std::string::String> {
            let node = <Self as ::core::default::Default>::default();
            <Self as ::weave_node::DynamicNode>::facts(&node, inputs)
        }
        fn structure(facts: &::weave_node::Json, _state: ::core::option::Option<&str>) -> ::core::result::Result<::weave_node::Structure, ::std::string::String> {
            let node = <Self as ::core::default::Default>::default();
            <Self as ::weave_node::DynamicNode>::structure(&node, facts)
        }
    }
}

/// `on_action`: an arm per control that dispatches its own click, and the
/// node's fallback for the rest.
fn on_action_impl(ir: &NodeIr) -> Tokens {
    let arms: Vec<Tokens> = ir.fields.iter().filter_map(|field| action_arm(ir, field)).collect();
    if arms.is_empty() && ir.on_action.is_none() {
        return quote!();
    }
    let fallback = fallback_action(ir);
    quote! {
        fn on_action(&mut self, action: &str, ui: &mut ::weave_node::NodeUi) -> ::core::result::Result<(), ::std::string::String> {
            match action {
                #(#arms)*
                _ => #fallback,
            }
        }
    }
}

/// The arm a control's `on_click` asks for.
fn action_arm(ir: &NodeIr, field: &FieldIr) -> Option<Tokens> {
    let call = match field.control.as_ref()? {
        ControlIr::Value(control) => hook_call(control.on_click.as_ref()?, &field.ident),
        ControlIr::Action(control) => match &control.on_click {
            Some(target) => hook_call(target, &field.ident),
            // A plain `#[action]` calls its own method, unless the node has a
            // fallback `on_action` that answers every action by name.
            None if ir.on_action.is_some() => return None,
            None => {
                let ident = &field.ident;
                quote!(self.#ident(ui))
            }
        },
        _ => return None,
    };
    let name = &field.name;
    Some(quote!(#name => ::weave_node::IntoHookResult::into_hook_result(#call),))
}

/// The call an `on_action` arm makes.
fn hook_call(target: &HookTarget, field: &Ident) -> Tokens {
    match target {
        HookTarget::Inherent => quote!(self.#field(ui)),
        HookTarget::Method(name) => {
            let ident = format_ident!("{}", name.value());
            quote!(self.#ident(ui))
        }
        HookTarget::Path(path) if path.segments.len() == 1 => {
            let ident = &path.segments[0].ident;
            quote!(self.#ident(ui))
        }
        HookTarget::Path(path) => quote!(#path(self, ui)),
    }
}

fn fallback_action(ir: &NodeIr) -> Tokens {
    match &ir.on_action {
        None => quote!(::core::result::Result::Ok(())),
        Some(HookTarget::Inherent) => {
            quote!(::weave_node::IntoHookResult::into_hook_result(Self::on_action(self, action, ui)))
        }
        Some(HookTarget::Method(name)) => {
            let ident = format_ident!("{}", name.value());
            quote!(::weave_node::IntoHookResult::into_hook_result(self.#ident(action, ui)))
        }
        Some(HookTarget::Path(path)) if path.segments.len() == 1 => {
            let ident = &path.segments[0].ident;
            quote!(::weave_node::IntoHookResult::into_hook_result(self.#ident(action, ui)))
        }
        Some(HookTarget::Path(path)) => {
            quote!(::weave_node::IntoHookResult::into_hook_result(#path(self, action, ui)))
        }
    }
}

fn on_finished_impl(ir: &NodeIr) -> Tokens {
    let body = match &ir.on_finished {
        None => return quote!(),
        Some(HookTarget::Inherent) => quote!(Self::on_finished(self, ui)),
        Some(HookTarget::Method(name)) => {
            let ident = format_ident!("{}", name.value());
            quote!(self.#ident(ui))
        }
        Some(HookTarget::Path(path)) if path.segments.len() == 1 => {
            let ident = &path.segments[0].ident;
            quote!(self.#ident(ui))
        }
        Some(HookTarget::Path(path)) => quote!(#path(self, ui)),
    };
    quote! {
        fn on_finished(&mut self, ui: &mut ::weave_node::NodeUi) -> ::core::result::Result<(), ::std::string::String> {
            ::weave_node::IntoHookResult::into_hook_result(#body)
        }
    }
}

fn cleanup_impl(ir: &NodeIr) -> Tokens {
    let body = match &ir.cleanup {
        None => return quote!(),
        Some(HookTarget::Inherent) => quote!(Self::cleanup(self);),
        Some(HookTarget::Method(name)) => {
            let ident = format_ident!("{}", name.value());
            quote!(self.#ident();)
        }
        Some(HookTarget::Path(path)) if path.segments.len() == 1 => {
            let ident = &path.segments[0].ident;
            quote!(self.#ident();)
        }
        Some(HookTarget::Path(path)) => quote!(#path(self);),
    };
    quote! {
        fn cleanup(&mut self) {
            #body
        }
    }
}

impl DefaultIr {
    /// The JSON a declaration records: `null` for a choice, which the host
    /// fills from the control's own choices.
    fn declaration(&self) -> Tokens {
        match self {
            DefaultIr::FirstChoice { .. } => quote!(::weave_node::Json::Null),
            other => other.runtime(),
        }
    }

    /// The JSON a node reads when nothing set the value.
    fn runtime(&self) -> Tokens {
        match self {
            DefaultIr::Expr(e) => quote!(::weave_node::json!(#e)),
            DefaultIr::EmptyList => quote!(::weave_node::json!([])),
            DefaultIr::EmptyMap => quote!(::weave_node::json!({})),
            DefaultIr::EmptyText => quote!(::weave_node::json!("")),
            DefaultIr::Zero => quote!(::weave_node::json!(0.0)),
            DefaultIr::Null => quote!(::weave_node::Json::Null),
            DefaultIr::TypeDefault(ty) => type_default(ty),
            DefaultIr::FirstChoice { choices, ty } => {
                let choices = expr_json(choices, quote!(::weave_node::Json::Null));
                let fallback = type_default(ty);
                quote!(::weave_node::first_choice_value(&#choices).unwrap_or_else(|| #fallback))
            }
        }
    }
}

fn type_default(ty: &Type) -> Tokens {
    quote!(::weave_node::to_json(&<#ty as ::core::default::Default>::default()))
}

fn label_json(label: &Label) -> Tokens {
    match label {
        Label::Hidden => quote!(::weave_node::Json::Null),
        Label::Text(text) => quote!(::weave_node::json!(#text)),
    }
}

/// `show_when`: the control, and the values it must have.
fn show_when_json(show_when: &Option<ShowWhen>) -> Tokens {
    match show_when {
        None => quote!(::weave_node::Json::Null),
        Some(ShowWhen::Static { control, values }) => {
            let values = values.iter().map(literal_json);
            quote!(::weave_node::json!({"control": #control, "values": [#(#values),*]}))
        }
        Some(ShowWhen::Dynamic { control, values }) => quote!({
            let raw = ::weave_node::json!(#values);
            let vals = match raw {
                ::weave_node::Json::Array(a) => ::weave_node::Json::Array(a),
                other => ::weave_node::Json::Array(::std::vec![other]),
            };
            ::weave_node::json!({"control": #control, "values": vals})
        }),
    }
}

fn literal_json(value: &JsonLiteral) -> Tokens {
    match value {
        JsonLiteral::Text(text) | JsonLiteral::Word(text) => quote!(::weave_node::json!(#text)),
        JsonLiteral::Bool(flag) => quote!(::weave_node::json!(#flag)),
        JsonLiteral::Int(number) => quote!(::weave_node::json!(#number)),
        JsonLiteral::Float(number) => quote!(::weave_node::json!(#number)),
    }
}

fn opt_json(value: &Option<LitStr>) -> Tokens {
    match value {
        Some(lit) => quote!(::weave_node::json!(#lit)),
        None => quote!(::weave_node::Json::Null),
    }
}

fn opt_json_expr(value: &Option<Expr>) -> Tokens {
    expr_json(value, quote!(::weave_node::Json::Null))
}

fn expr_json(value: &Option<Expr>, none: Tokens) -> Tokens {
    match value {
        Some(e) => quote!(::weave_node::json!(#e)),
        None => none,
    }
}

fn opt_json_bool(value: &Option<bool>) -> Tokens {
    match value {
        Some(flag) => quote!(::weave_node::json!(#flag)),
        None => quote!(::weave_node::Json::Null),
    }
}

/// A string hint, or the default its kind gives it.
fn kind_hint_str(value: &Option<LitStr>, kind: &str, hint_kinds: &[&str], default: &str) -> Tokens {
    match value {
        Some(lit) => quote!(::weave_node::json!(#lit)),
        None if hint_kinds.contains(&kind) => quote!(::weave_node::json!(#default)),
        None => quote!(::weave_node::Json::Null),
    }
}

/// An expression hint, or the default its kind gives it.
fn kind_hint_expr(value: &Option<Expr>, kind: &str, hint_kinds: &[&str], default: Tokens) -> Tokens {
    match value {
        Some(e) => quote!(::weave_node::json!(#e)),
        None if hint_kinds.contains(&kind) => default,
        None => quote!(::weave_node::Json::Null),
    }
}

/// A flag hint, or the default its kind gives it.
fn kind_hint_bool(value: &Option<bool>, kind: &str, hint_kinds: &[&str], default: bool) -> Tokens {
    match value {
        Some(flag) => quote!(::weave_node::json!(#flag)),
        None if hint_kinds.contains(&kind) => quote!(::weave_node::json!(#default)),
        None => quote!(::weave_node::Json::Null),
    }
}
