// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `#[derive(Node)]`: a node kind from one struct (weave-node SDK, P4).
//!
//! ```ignore
//! /// Multiplies a signal by a gain.
//! #[derive(Default, Node)]
//! #[node(kind = "demo.Gain", class = "Demo", state_api = 1)]
//! struct Gain {
//!     #[input] signal: Array,
//!     #[param(default = 2.0, min = 0.0, max = 10.0, label = "Gain")] k: f64,
//!     #[output] out: Array,
//! }
//! ```
//!
//! The struct's fields are the node's ports and controls: `#[input]`
//! fields are read from the inputs, `#[param]` fields from the parameters,
//! `#[output]` fields are written back after `compute`; other fields keep
//! their `Default`. The derive writes the kind's `weave-declaration-1`
//! (ports, the control schema, metadata, examples, state version), the
//! reading and the writing; the author implements `Compute`.
//!
//! Struct keys: `kind` (required), `name`, `title`, `class`, `subclass`,
//! `description` (else the doc comment), `version`, `state_api`,
//! `capabilities`, `tags`, `execution`, `migrate` (a function
//! `fn(u32, &str) -> Result<String, String>`), `example` (JSON text,
//! repeatable). Port keys: `datatype`, `description`. Control keys:
//! `default`, `label`, `description`, `min`, `max`, `step`, `decimals`,
//! `suffix`, `kind`, `datatype`, `choices`, `text`.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::quote;
use syn::spanned::Spanned;
use syn::{parse_macro_input, Data, DeriveInput, Expr, Fields, Lit, LitStr, Type};

#[proc_macro_derive(Node, attributes(node, input, param, output))]
pub fn derive_node(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match expand(input) {
        Ok(t) => t.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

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
    state_api: Option<Expr>,
    capabilities: Option<Expr>,
    tags: Option<Expr>,
    migrate: Option<syn::Path>,
    examples: Vec<LitStr>,
}

#[derive(Default)]
struct FieldAttrs {
    datatype: Option<LitStr>,
    description: Option<LitStr>,
    default: Option<Expr>,
    label: Option<LitStr>,
    min: Option<Expr>,
    max: Option<Expr>,
    step: Option<Expr>,
    decimals: Option<Expr>,
    suffix: Option<LitStr>,
    kind: Option<LitStr>,
    choices: Option<Expr>,
    text: Option<LitStr>,
}

enum Role {
    Input,
    Param,
    Output,
}

fn lit_str(meta: &syn::meta::ParseNestedMeta) -> syn::Result<LitStr> {
    meta.value()?.parse::<LitStr>()
}

fn expr(meta: &syn::meta::ParseNestedMeta) -> syn::Result<Expr> {
    meta.value()?.parse::<Expr>()
}

fn node_attrs(input: &DeriveInput) -> syn::Result<NodeAttrs> {
    let mut out = NodeAttrs::default();
    for attr in input.attrs.iter().filter(|a| a.path().is_ident("node")) {
        attr.parse_nested_meta(|meta| {
            let key = meta.path.get_ident().map(|i| i.to_string()).unwrap_or_default();
            match key.as_str() {
                "kind" => out.kind = Some(lit_str(&meta)?),
                "name" => out.name = Some(lit_str(&meta)?),
                "title" => out.title = Some(lit_str(&meta)?),
                "class" => out.class = Some(lit_str(&meta)?),
                "subclass" => out.subclass = Some(lit_str(&meta)?),
                "description" => out.description = Some(lit_str(&meta)?),
                "version" => out.version = Some(lit_str(&meta)?),
                "execution" => out.execution = Some(lit_str(&meta)?),
                "state_api" => out.state_api = Some(expr(&meta)?),
                "capabilities" => out.capabilities = Some(expr(&meta)?),
                "tags" => out.tags = Some(expr(&meta)?),
                "migrate" => out.migrate = Some(meta.value()?.parse::<syn::Path>()?),
                "example" => out.examples.push(lit_str(&meta)?),
                _ => return Err(meta.error(format!("unknown #[node] key `{key}`"))),
            }
            Ok(())
        })?;
    }
    Ok(out)
}

fn field_attrs(attr: &syn::Attribute) -> syn::Result<FieldAttrs> {
    let mut out = FieldAttrs::default();
    if matches!(attr.meta, syn::Meta::Path(_)) {
        return Ok(out);
    }
    attr.parse_nested_meta(|meta| {
        let key = meta.path.get_ident().map(|i| i.to_string()).unwrap_or_default();
        match key.as_str() {
            "datatype" => out.datatype = Some(lit_str(&meta)?),
            "description" => out.description = Some(lit_str(&meta)?),
            "default" => out.default = Some(expr(&meta)?),
            "label" => out.label = Some(lit_str(&meta)?),
            "min" => out.min = Some(expr(&meta)?),
            "max" => out.max = Some(expr(&meta)?),
            "step" => out.step = Some(expr(&meta)?),
            "decimals" => out.decimals = Some(expr(&meta)?),
            "suffix" => out.suffix = Some(lit_str(&meta)?),
            "kind" => out.kind = Some(lit_str(&meta)?),
            "choices" => out.choices = Some(expr(&meta)?),
            "text" => out.text = Some(lit_str(&meta)?),
            _ => return Err(meta.error(format!("unknown key `{key}`"))),
        }
        Ok(())
    })?;
    Ok(out)
}

/// The last path segment of a type, and whether it was wrapped in `Option`.
fn type_name(ty: &Type) -> (String, bool) {
    if let Type::Path(p) = ty {
        if let Some(seg) = p.path.segments.last() {
            let name = seg.ident.to_string();
            if name == "Option" {
                if let syn::PathArguments::AngleBracketed(args) = &seg.arguments {
                    if let Some(syn::GenericArgument::Type(inner)) = args.args.first() {
                        return (type_name(inner).0, true);
                    }
                }
            }
            if name == "Vec" {
                return ("Vec".into(), false);
            }
            return (name, false);
        }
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

fn opt_str(v: &Option<LitStr>) -> Tokens {
    match v {
        Some(s) => quote!(::weave_node::json!(#s)),
        None => quote!(::weave_node::Json::Null),
    }
}

fn opt_expr(v: &Option<Expr>) -> Tokens {
    match v {
        Some(e) => quote!(::weave_node::json!(#e)),
        None => quote!(::weave_node::Json::Null),
    }
}

fn doc_comment(input: &DeriveInput) -> Option<String> {
    let mut lines = Vec::new();
    for attr in &input.attrs {
        if !attr.path().is_ident("doc") {
            continue;
        }
        if let syn::Meta::NameValue(nv) = &attr.meta {
            if let Expr::Lit(syn::ExprLit { lit: Lit::Str(s), .. }) = &nv.value {
                lines.push(s.value().trim().to_string());
            }
        }
    }
    let text = lines.join(" ").trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn expand(input: DeriveInput) -> syn::Result<Tokens> {
    let ident = &input.ident;
    let attrs = node_attrs(&input)?;
    let kind = attrs
        .kind
        .clone()
        .ok_or_else(|| syn::Error::new(input.span(), "#[derive(Node)] needs #[node(kind = \"...\")]"))?;
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new(input.span(), "#[derive(Node)] is for a struct"));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(syn::Error::new(input.span(), "#[derive(Node)] needs named fields"));
    };

    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    let mut controls = Vec::new();
    let mut reads = Vec::new();
    let mut writes = Vec::new();
    for field in &fields.named {
        let fid = field.ident.as_ref().expect("named field");
        let name = fid.to_string().trim_start_matches("r#").to_string();
        let ty = &field.ty;
        let mut role = None;
        let mut fa = FieldAttrs::default();
        for attr in &field.attrs {
            let r = if attr.path().is_ident("input") {
                Role::Input
            } else if attr.path().is_ident("param") {
                Role::Param
            } else if attr.path().is_ident("output") {
                Role::Output
            } else {
                continue;
            };
            if role.is_some() {
                return Err(syn::Error::new(attr.span(), "a field is one of input, param or output"));
            }
            role = Some(r);
            fa = field_attrs(attr)?;
        }
        let Some(role) = role else { continue };
        let (tname, optional) = type_name(ty);
        let datatype = fa.datatype.as_ref().map(|d| d.value()).unwrap_or_else(|| datatype_of(&tname).to_string());
        let description = fa.description.as_ref().map(|d| d.value()).unwrap_or_default();
        match role {
            Role::Input => {
                inputs.push(quote!(::weave_node::json!({
                    "name": #name, "datatype": #datatype, "description": #description, "required": !#optional,
                })));
                reads.push(quote!(node.#fid = inputs.port(#name)?;));
            }
            Role::Output => {
                outputs.push(quote!(::weave_node::json!({
                    "name": #name, "datatype": #datatype, "description": #description,
                })));
                writes.push(quote!(outputs.set(#name, self.#fid);));
            }
            Role::Param => {
                let ckind = match (&fa.kind, &fa.choices) {
                    (Some(k), _) => k.value(),
                    (None, Some(_)) => "choice".to_string(),
                    (None, None) => control_of(&tname).to_string(),
                };
                let cdatatype = fa.datatype.as_ref().map(|d| d.value()).unwrap_or_else(|| {
                    match datatype_of(&tname) {
                        "any" | "ndarray" => "string".to_string(),
                        d => d.to_string(),
                    }
                });
                let default = match &fa.default {
                    Some(e) => quote!(::weave_node::json!(#e)),
                    None => quote!(::weave_node::to_json(&<#ty as ::core::default::Default>::default())),
                };
                let label = fa.label.as_ref().map(|l| l.value()).unwrap_or_else(|| {
                    let mut s = name.replace('_', " ");
                    if let Some(c) = s.get_mut(0..1) {
                        c.make_ascii_uppercase();
                    }
                    s
                });
                let (min, max, step, decimals) = (opt_expr(&fa.min), opt_expr(&fa.max), opt_expr(&fa.step),
                                                  opt_expr(&fa.decimals));
                let (suffix, text) = (opt_str(&fa.suffix), opt_str(&fa.text));
                let choices = match &fa.choices {
                    Some(e) => quote!(::weave_node::json!(#e)),
                    None => quote!(::weave_node::Json::Null),
                };
                controls.push(quote!(::weave_node::control(::weave_node::json!({
                    "kind": #ckind, "name": #name, "label": #label, "description": #description,
                    "role": "INTERNAL", "datatype": #cdatatype, "persisted": true, "default": #default,
                    "minimum": #min, "maximum": #max, "step": #step, "decimals": #decimals,
                    "suffix": #suffix, "text": #text,
                }), #choices)));
                reads.push(quote!(node.#fid = inputs.param(#name, #default)?;));
            }
        }
    }

    let description = attrs
        .description
        .as_ref()
        .map(|d| d.value())
        .or_else(|| doc_comment(&input))
        .unwrap_or_default();
    let kind_text = kind.value();
    let short = kind_text.rsplit(['.', ':']).next().unwrap_or(&kind_text).to_string();
    let name = attrs.name.as_ref().map(|n| n.value()).unwrap_or_else(|| short.clone());
    let title = attrs.title.as_ref().map(|n| n.value()).unwrap_or_else(|| name.clone());
    let class = opt_str(&attrs.class);
    let subclass = opt_str(&attrs.subclass);
    let version = match &attrs.version {
        Some(v) => quote!(::weave_node::json!(#v)),
        None => quote!(::weave_node::json!(env!("CARGO_PKG_VERSION"))),
    };
    let execution = attrs.execution.as_ref().map(|e| e.value()).unwrap_or_else(|| "native".to_string());
    let state_api = attrs.state_api.clone().map(|e| quote!(#e)).unwrap_or_else(|| quote!(1));
    let capabilities = match &attrs.capabilities {
        Some(e) => quote!(::weave_node::json!(#e)),
        None => quote!(::weave_node::json!([])),
    };
    let tags = match &attrs.tags {
        Some(e) => quote!(::weave_node::json!(#e)),
        None => quote!(::weave_node::json!([])),
    };
    let examples = attrs.examples.iter().map(|e| {
        let text = e.value();
        quote!(::weave_node::serde_json::from_str::<::weave_node::Json>(#text).expect("an example is JSON"))
    });
    let migrate = match &attrs.migrate {
        Some(path) => quote!(#path(from_api, state)),
        None => quote!(::weave_node::no_migration(#kind, <Self as ::weave_node::Node>::STATE_API, from_api, state)),
    };

    Ok(quote! {
        impl ::weave_node::Node for #ident {
            const KIND: &'static str = #kind;
            const STATE_API: u32 = #state_api;

            fn declaration() -> ::weave_node::Json {
                let controls: ::std::vec::Vec<::weave_node::Json> = ::std::vec![#(#controls),*];
                let examples: ::std::vec::Vec<::weave_node::Json> = ::std::vec![#(#examples),*];
                ::weave_node::json!({
                    "format": "weave-declaration-1",
                    "kind": #kind,
                    "module": env!("CARGO_PKG_NAME"),
                    "language": "rust",
                    "provider": "",
                    "source": "definition",
                    "meta": {
                        "name": #name, "title": #title, "class": #class, "subclass": #subclass,
                        "description": #description, "tags": #tags, "version": #version,
                    },
                    "execution": #execution,
                    "inputs": [#(#inputs),*],
                    "outputs": [#(#outputs),*],
                    "controls": controls,
                    "structure": {"keys": [], "dynamic": false},
                    "capabilities": #capabilities,
                    "examples": examples,
                    "native_kernel": ::weave_node::Json::Null,
                    "state": {"api": <Self as ::weave_node::Node>::STATE_API, "signature": ""},
                })
            }

            fn read(inputs: &::weave_node::Inputs) -> ::core::result::Result<Self, ::std::string::String> {
                let mut node = <Self as ::core::default::Default>::default();
                #(#reads)*
                ::core::result::Result::Ok(node)
            }

            fn write(self, outputs: &mut ::weave_node::Outputs) {
                #(#writes)*
            }

            fn migrate(from_api: u32, state: &str) -> ::core::result::Result<::std::string::String, ::std::string::String> {
                #migrate
            }
        }
    })
}
