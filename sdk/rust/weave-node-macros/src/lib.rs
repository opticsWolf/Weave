// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `#[derive(Node)]`: a node kind from one struct (weave-node SDK, 1.3).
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

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::spanned::Spanned;
use syn::{parse_macro_input, Data, DeriveInput, Expr, Fields, Lit, LitBool, LitStr, Type};

#[proc_macro_derive(
    Node,
    attributes(node, input, param, output, display, progress, action, separator, heading, dynamic)
)]
pub fn derive_node(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match expand(input) {
        Ok(t) => t.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

#[derive(Clone)]
enum HookTarget {
    InherentDefault,
    Method(LitStr),
    Path(syn::Path),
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
    structure_keys: Option<(proc_macro2::Span, Vec<LitStr>)>,
    on_finished: Option<HookTarget>,
    on_action: Option<HookTarget>,
    cleanup: Option<HookTarget>,
}

enum ShowWhenExpr {
    Static { control: String, values: Vec<Tokens> },
    Dynamic { control: LitStr, values: Expr },
}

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
    show_when: Option<ShowWhenExpr>,
    has_control_keys: bool,
}

enum FieldRole {
    Input,
    Param,
    Bidirectional,
    Output,
    Display,
    Progress,
    Action,
}

fn lit_str(meta: &syn::meta::ParseNestedMeta) -> syn::Result<LitStr> {
    meta.value()?.parse::<LitStr>()
}

fn expr(meta: &syn::meta::ParseNestedMeta) -> syn::Result<Expr> {
    meta.value()?.parse::<Expr>()
}

fn opt_bool(meta: &syn::meta::ParseNestedMeta) -> syn::Result<bool> {
    if meta.input.peek(syn::Token![=]) {
        Ok(meta.value()?.parse::<LitBool>()?.value)
    } else {
        Ok(true)
    }
}

fn hook_target(meta: &syn::meta::ParseNestedMeta) -> syn::Result<HookTarget> {
    if !meta.input.peek(syn::Token![=]) {
        return Ok(HookTarget::InherentDefault);
    }
    let val = meta.value()?;
    if val.peek(LitStr) {
        Ok(HookTarget::Method(val.parse::<LitStr>()?))
    } else {
        Ok(HookTarget::Path(val.parse::<syn::Path>()?))
    }
}

fn extract_str_list(e: &Expr) -> syn::Result<Vec<LitStr>> {
    let inner = match e {
        Expr::Reference(r) => &*r.expr,
        other => other,
    };
    let Expr::Array(arr) = inner else {
        return Err(syn::Error::new(
            e.span(),
            "structure_keys must be a list of string literals like &[\"key\"]",
        ));
    };
    arr.elems
        .iter()
        .map(|elem| match elem {
            Expr::Lit(syn::ExprLit { lit: Lit::Str(s), .. }) => Ok(s.clone()),
            _ => Err(syn::Error::new(elem.span(), "structure_keys elements must be string literals")),
        })
        .collect()
}

fn unescape_quoted(s: &str, quote: char) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                if next == quote || next == '\\' {
                    out.push(next);
                } else {
                    out.push('\\');
                    out.push(next);
                }
            } else {
                out.push('\\');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn parse_json_literal(raw: &str, span: proc_macro2::Span) -> syn::Result<Tokens> {
    let s = raw.trim();
    if let Some(inner) = s.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')) {
        let unescaped = unescape_quoted(inner, '\'');
        return Ok(quote!(::weave_node::json!(#unescaped)));
    }
    if let Some(inner) = s.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        let unescaped = unescape_quoted(inner, '"');
        return Ok(quote!(::weave_node::json!(#unescaped)));
    }
    if s == "true" {
        return Ok(quote!(::weave_node::json!(true)));
    }
    if s == "false" {
        return Ok(quote!(::weave_node::json!(false)));
    }
    if let Ok(i) = s.parse::<i64>() {
        return Ok(quote!(::weave_node::json!(#i)));
    }
    if let Ok(f) = s.parse::<f64>() {
        return Ok(quote!(::weave_node::json!(#f)));
    }
    if s.is_empty() {
        return Err(syn::Error::new(span, "empty value in show_when expression"));
    }
    Ok(quote!(::weave_node::json!(#s)))
}

fn split_csv_respecting_quotes(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escape = false;
    for ch in s.chars() {
        if escape {
            cur.push(ch);
            escape = false;
            continue;
        }
        if let Some(q) = quote {
            cur.push(ch);
            if ch == '\\' {
                escape = true;
            } else if ch == q {
                quote = None;
            }
        } else {
            match ch {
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
            }
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

fn find_top_level_eq(s: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut escape = false;
    for (i, ch) in s.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escape = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            continue;
        }
        if s[i..].starts_with("==") {
            return Some(i);
        }
    }
    None
}

fn find_top_level_in(s: &str) -> Option<(usize, usize)> {
    let mut quote: Option<char> = None;
    let mut escape = false;
    for (i, ch) in s.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escape = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            continue;
        }
        if s[i..].starts_with("in") && i > 0 && s[..i].chars().next_back().is_some_and(char::is_whitespace) {
            let after = &s[i + 2..];
            if after.starts_with(char::is_whitespace) || after.starts_with('(') || after.starts_with('[') {
                return Some((i, i + 2));
            }
        }
    }
    None
}

fn parse_show_when_str(s: &LitStr) -> syn::Result<ShowWhenExpr> {
    let raw = s.value();
    let trimmed = raw.trim();
    if let Some(idx) = find_top_level_eq(trimmed) {
        let control = trimmed[..idx].trim();
        let rhs = &trimmed[idx + 2..];
        if control.is_empty() {
            return Err(syn::Error::new(s.span(), "show_when missing control name before `==`"));
        }
        let val = parse_json_literal(rhs, s.span())?;
        return Ok(ShowWhenExpr::Static { control: control.to_string(), values: vec![val] });
    }
    if let Some((start, end)) = find_top_level_in(trimmed) {
        let control = trimmed[..start].trim();
        let rhs = trimmed[end..].trim();
        if control.is_empty() {
            return Err(syn::Error::new(s.span(), "show_when missing control name before `in`"));
        }
        let inner = rhs
            .strip_prefix('(')
            .and_then(|r| r.strip_suffix(')'))
            .or_else(|| rhs.strip_prefix('[').and_then(|r| r.strip_suffix(']')))
            .ok_or_else(|| {
                syn::Error::new(s.span(), "show_when `in` expects `('a', 'b')` or `['a', 'b']`")
            })?;
        let mut values = Vec::new();
        for item in split_csv_respecting_quotes(inner) {
            values.push(parse_json_literal(&item, s.span())?);
        }
        if values.is_empty() {
            return Err(syn::Error::new(s.span(), "show_when `in` list must not be empty"));
        }
        return Ok(ShowWhenExpr::Static { control: control.to_string(), values });
    }
    Err(syn::Error::new(
        s.span(),
        "show_when string must look like \"ctrl == 'val'\" or \"ctrl in ('a', 'b')\"",
    ))
}

fn parse_show_when_meta(meta: &syn::meta::ParseNestedMeta) -> syn::Result<ShowWhenExpr> {
    if meta.input.peek(syn::Token![=]) {
        let s = lit_str(meta)?;
        return parse_show_when_str(&s);
    }
    let content;
    syn::parenthesized!(content in meta.input);
    if content.peek(LitStr) {
        let control: LitStr = content.parse()?;
        let _: syn::Token![,] = content.parse()?;
        let values: Expr = content.parse()?;
        return Ok(ShowWhenExpr::Dynamic { control, values });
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
    Ok(ShowWhenExpr::Dynamic { control, values })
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
                "icon" => out.icon = Some(lit_str(&meta)?),
                "native_kernel" => out.native_kernel = Some(lit_str(&meta)?),
                "state_api" => out.state_api = Some(expr(&meta)?),
                "capabilities" => out.capabilities = Some(expr(&meta)?),
                "tags" => out.tags = Some(expr(&meta)?),
                "supersedes" => out.supersedes = Some(expr(&meta)?),
                "migrate" => out.migrate = Some(meta.value()?.parse::<syn::Path>()?),
                "example" => out.examples.push(lit_str(&meta)?),
                "resident" => out.resident = Some(opt_bool(&meta)?),
                "dynamic" => out.dynamic = Some(opt_bool(&meta)?),
                "structure_keys" => {
                    let e = expr(&meta)?;
                    let keys = extract_str_list(&e)?;
                    out.structure_keys = Some((e.span(), keys));
                }
                "on_finished" => out.on_finished = Some(hook_target(&meta)?),
                "on_action" => out.on_action = Some(hook_target(&meta)?),
                "cleanup" => out.cleanup = Some(hook_target(&meta)?),
                _ => return Err(meta.error(format!("unknown #[node] key `{key}`"))),
            }
            Ok(())
        })?;
    }
    Ok(out)
}

fn parse_field_attr(attr: &syn::Attribute, out: &mut FieldAttrs, is_input_attr: bool) -> syn::Result<()> {
    if matches!(attr.meta, syn::Meta::Path(_)) {
        return Ok(());
    }
    attr.parse_nested_meta(|meta| {
        let key = meta.path.get_ident().map(|i| i.to_string()).unwrap_or_default();
        let mut mark_control = !is_input_attr;
        match key.as_str() {
            "role" => {
                out.role = Some(lit_str(&meta)?);
                mark_control = true;
            }
            "datatype" => out.datatype = Some(lit_str(&meta)?),
            "description" => out.description = Some(lit_str(&meta)?),
            "default" => {
                out.default = Some(expr(&meta)?);
                mark_control = true;
            }
            "label" => {
                out.label = Some(lit_str(&meta)?);
                mark_control = true;
            }
            "no_label" => {
                out.no_label = true;
                mark_control = true;
            }
            "min" => {
                out.min = Some(expr(&meta)?);
                mark_control = true;
            }
            "max" => {
                out.max = Some(expr(&meta)?);
                mark_control = true;
            }
            "step" => {
                out.step = Some(expr(&meta)?);
                mark_control = true;
            }
            "decimals" => {
                out.decimals = Some(expr(&meta)?);
                mark_control = true;
            }
            "suffix" => {
                out.suffix = Some(lit_str(&meta)?);
                mark_control = true;
            }
            "kind" => {
                out.kind = Some(lit_str(&meta)?);
                mark_control = true;
            }
            "choices" | "choice" | "options" => {
                out.choices = Some(expr(&meta)?);
                mark_control = true;
            }
            "text" => {
                out.text = Some(lit_str(&meta)?);
                mark_control = true;
            }
            "placeholder" => {
                out.placeholder = Some(lit_str(&meta)?);
                mark_control = true;
            }
            "multiline" => {
                out.multiline = Some(opt_bool(&meta)?);
                mark_control = true;
            }
            "mode" => {
                out.mode = Some(lit_str(&meta)?);
                mark_control = true;
            }
            "filters" => {
                out.filters = Some(expr(&meta)?);
                mark_control = true;
            }
            "history" => {
                out.history = Some(expr(&meta)?);
                mark_control = true;
            }
            "debounce_ms" => {
                out.debounce_ms = Some(expr(&meta)?);
                mark_control = true;
            }
            "format" => {
                out.format = Some(lit_str(&meta)?);
                mark_control = true;
            }
            "language" => {
                out.language = Some(lit_str(&meta)?);
                mark_control = true;
            }
            "columns" => {
                out.columns = Some(expr(&meta)?);
                mark_control = true;
            }
            "editable" => {
                out.editable = Some(opt_bool(&meta)?);
                mark_control = true;
            }
            "checkable" => {
                out.checkable = Some(opt_bool(&meta)?);
                mark_control = true;
            }
            "muted" => {
                out.muted = Some(opt_bool(&meta)?);
                mark_control = true;
            }
            "on_click" => {
                out.on_click = Some(hook_target(&meta)?);
                mark_control = true;
            }
            "enabled" => {
                out.enabled = Some(opt_bool(&meta)?);
                mark_control = true;
            }
            "show_when" => {
                out.show_when = Some(parse_show_when_meta(&meta)?);
                mark_control = true;
            }
            "path" => {
                out.kind = Some(LitStr::new("path", meta.path.span()));
                mark_control = true;
                if meta.input.peek(syn::token::Paren) {
                    meta.parse_nested_meta(|sub| {
                        let sk = sub.path.get_ident().map(|i| i.to_string()).unwrap_or_default();
                        match sk.as_str() {
                            "mode" => out.mode = Some(lit_str(&sub)?),
                            "filters" => out.filters = Some(expr(&sub)?),
                            "placeholder" => out.placeholder = Some(lit_str(&sub)?),
                            "history" => out.history = Some(expr(&sub)?),
                            _ => return Err(sub.error(format!("unknown path(...) key `{sk}`"))),
                        }
                        Ok(())
                    })?;
                }
            }
            "code" => {
                out.kind = Some(LitStr::new("code", meta.path.span()));
                mark_control = true;
                if meta.input.peek(syn::token::Paren) {
                    meta.parse_nested_meta(|sub| {
                        let sk = sub.path.get_ident().map(|i| i.to_string()).unwrap_or_default();
                        match sk.as_str() {
                            "language" => out.language = Some(lit_str(&sub)?),
                            _ => return Err(sub.error(format!("unknown code(...) key `{sk}`"))),
                        }
                        Ok(())
                    })?;
                }
            }
            "markdown" => {
                out.kind = Some(LitStr::new("markdown", meta.path.span()));
                mark_control = true;
            }
            "tree" => {
                out.kind = Some(LitStr::new("tree", meta.path.span()));
                mark_control = true;
                if meta.input.peek(syn::token::Paren) {
                    meta.parse_nested_meta(|sub| {
                        let sk = sub.path.get_ident().map(|i| i.to_string()).unwrap_or_default();
                        match sk.as_str() {
                            "checkable" => out.checkable = Some(opt_bool(&sub)?),
                            "options" | "choices" => out.choices = Some(expr(&sub)?),
                            _ => return Err(sub.error(format!("unknown tree(...) key `{sk}`"))),
                        }
                        Ok(())
                    })?;
                }
            }
            "table" => {
                out.kind = Some(LitStr::new("table", meta.path.span()));
                mark_control = true;
                if meta.input.peek(syn::token::Paren) {
                    meta.parse_nested_meta(|sub| {
                        let sk = sub.path.get_ident().map(|i| i.to_string()).unwrap_or_default();
                        match sk.as_str() {
                            "columns" => out.columns = Some(expr(&sub)?),
                            "editable" => out.editable = Some(opt_bool(&sub)?),
                            _ => return Err(sub.error(format!("unknown table(...) key `{sk}`"))),
                        }
                        Ok(())
                    })?;
                }
            }
            "list" => {
                out.kind = Some(LitStr::new("list", meta.path.span()));
                mark_control = true;
                if meta.input.peek(syn::token::Paren) {
                    meta.parse_nested_meta(|sub| {
                        let sk = sub.path.get_ident().map(|i| i.to_string()).unwrap_or_default();
                        match sk.as_str() {
                            "mode" => out.mode = Some(lit_str(&sub)?),
                            "placeholder" => out.placeholder = Some(lit_str(&sub)?),
                            "editable" => out.editable = Some(opt_bool(&sub)?),
                            _ => return Err(sub.error(format!("unknown list(...) key `{sk}`"))),
                        }
                        Ok(())
                    })?;
                }
            }
            "permission_tree" => {
                out.kind = Some(LitStr::new("permission_tree", meta.path.span()));
                mark_control = true;
            }
            _ => return Err(meta.error(format!("unknown key `{key}`"))),
        }
        if mark_control {
            out.has_control_keys = true;
        }
        Ok(())
    })?;
    Ok(())
}

fn parse_heading_attr(attr: &syn::Attribute) -> syn::Result<LitStr> {
    if let syn::Meta::List(list) = &attr.meta {
        if let Ok(s) = syn::parse2::<LitStr>(list.tokens.clone()) {
            return Ok(s);
        }
    }
    let mut text: Option<LitStr> = None;
    attr.parse_nested_meta(|meta| {
        let key = meta.path.get_ident().map(|i| i.to_string()).unwrap_or_default();
        if key == "text" {
            text = Some(lit_str(&meta)?);
            Ok(())
        } else {
            Err(meta.error(format!("unknown #[heading] key `{key}`")))
        }
    })?;
    text.ok_or_else(|| syn::Error::new(attr.span(), "#[heading(\"...\")] needs heading text"))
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

fn control_datatype_of(ckind: &str, tname: &str) -> &'static str {
    match ckind {
        "float" | "progress" => "float",
        "int" => "int",
        "bool" => "bool",
        "choice" | "text" | "path" | "markdown" | "code" => "string",
        "table" | "list" | "permission_tree" => "list",
        "tree" | "action" => "any",
        "display" => "string",
        _ => match datatype_of(tname) {
            "ndarray" => "any",
            d => d,
        },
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

fn opt_bool_tokens(v: &Option<bool>) -> Tokens {
    match v {
        Some(b) => quote!(::weave_node::json!(#b)),
        None => quote!(::weave_node::Json::Null),
    }
}

fn show_when_tokens(sw: &Option<ShowWhenExpr>) -> Tokens {
    match sw {
        None => quote!(::weave_node::Json::Null),
        Some(ShowWhenExpr::Static { control, values }) => {
            quote!(::weave_node::json!({"control": #control, "values": [#(#values),*]}))
        }
        Some(ShowWhenExpr::Dynamic { control, values }) => quote!({
            let raw = ::weave_node::json!(#values);
            let vals = match raw {
                ::weave_node::Json::Array(a) => ::weave_node::Json::Array(a),
                other => ::weave_node::Json::Array(::std::vec![other]),
            };
            ::weave_node::json!({"control": #control, "values": vals})
        }),
    }
}

fn default_label(name: &str) -> String {
    let mut s = name.replace('_', " ");
    if let Some(c) = s.get_mut(0..1) {
        c.make_ascii_uppercase();
    }
    s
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

    let (structure_keys, has_keys) = match &attrs.structure_keys {
        Some((span, keys)) => (keys.clone(), (!keys.is_empty(), Some(*span))),
        None => (Vec::new(), (false, None)),
    };
    if attrs.dynamic == Some(false) && has_keys.0 {
        return Err(syn::Error::new(
            has_keys.1.unwrap_or_else(|| input.span()),
            "dynamic = false conflicts with non-empty structure_keys",
        ));
    }
    let is_dynamic = attrs.dynamic.unwrap_or(has_keys.0);
    if is_dynamic && !has_keys.0 {
        return Err(syn::Error::new(
            input.span(),
            "#[node(dynamic = true)] requires non-empty structure_keys = &[\"...\"]",
        ));
    }
    let is_resident = attrs.resident.unwrap_or(false);
    let wants_finished = attrs.on_finished.is_some();

    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    let mut controls = Vec::new();
    let mut reads = Vec::new();
    let mut apply_reads = Vec::new();
    let mut hook_reads = Vec::new();
    let mut writes = Vec::new();
    let mut write_outputs = Vec::new();
    let mut action_arms = Vec::new();

    for field in &fields.named {
        let fid = field.ident.as_ref().expect("named field");
        let name = fid.to_string().trim_start_matches("r#").to_string();
        let ty = &field.ty;

        let mut has_input = false;
        let mut has_param = false;
        let mut has_output = false;
        let mut has_display = false;
        let mut has_progress = false;
        let mut has_action = false;
        let mut fa = FieldAttrs::default();

        for attr in &field.attrs {
            if attr.path().is_ident("separator") {
                controls.push(quote!(::weave_node::json!({"kind": "separator"})));
                continue;
            }
            if attr.path().is_ident("heading") {
                let text = parse_heading_attr(attr)?;
                controls.push(quote!(::weave_node::json!({"kind": "heading", "text": #text})));
                continue;
            }
            if attr.path().is_ident("dynamic") {
                controls.push(quote!(::weave_node::json!({"kind": "dynamic"})));
                continue;
            }
            if attr.path().is_ident("input") {
                if has_input || has_output || has_display || has_progress || has_action {
                    return Err(syn::Error::new(attr.span(), "conflicting field role attribute"));
                }
                has_input = true;
                parse_field_attr(attr, &mut fa, true)?;
            } else if attr.path().is_ident("param") {
                if has_param || has_output || has_display || has_progress || has_action {
                    return Err(syn::Error::new(attr.span(), "conflicting field role attribute"));
                }
                has_param = true;
                parse_field_attr(attr, &mut fa, false)?;
            } else if attr.path().is_ident("output") {
                if has_input || has_param || has_output || has_display || has_progress || has_action {
                    return Err(syn::Error::new(attr.span(), "conflicting field role attribute"));
                }
                has_output = true;
                parse_field_attr(attr, &mut fa, false)?;
            } else if attr.path().is_ident("display") {
                if has_input || has_param || has_output || has_display || has_progress || has_action {
                    return Err(syn::Error::new(attr.span(), "conflicting field role attribute"));
                }
                has_display = true;
                parse_field_attr(attr, &mut fa, false)?;
            } else if attr.path().is_ident("progress") {
                if has_input || has_param || has_output || has_display || has_progress || has_action {
                    return Err(syn::Error::new(attr.span(), "conflicting field role attribute"));
                }
                has_progress = true;
                parse_field_attr(attr, &mut fa, false)?;
            } else if attr.path().is_ident("action") {
                if has_input || has_param || has_output || has_display || has_progress || has_action {
                    return Err(syn::Error::new(attr.span(), "conflicting field role attribute"));
                }
                has_action = true;
                parse_field_attr(attr, &mut fa, false)?;
            }
        }

        let role = if has_input && (has_param || fa.has_control_keys) {
            FieldRole::Bidirectional
        } else if has_input {
            FieldRole::Input
        } else if has_param {
            FieldRole::Param
        } else if has_output {
            FieldRole::Output
        } else if has_display {
            FieldRole::Display
        } else if has_progress {
            FieldRole::Progress
        } else if has_action {
            FieldRole::Action
        } else {
            continue;
        };

        let is_unit = matches!(ty, Type::Tuple(t) if t.elems.is_empty());
        let (tname, optional) = type_name(ty);
        let port_datatype =
            fa.datatype.as_ref().map(|d| d.value()).unwrap_or_else(|| datatype_of(&tname).to_string());
        let description = fa.description.as_ref().map(|d| d.value()).unwrap_or_default();
        let label_json = if fa.no_label {
            quote!(::weave_node::Json::Null)
        } else {
            let l = fa.label.as_ref().map(|l| l.value()).unwrap_or_else(|| default_label(&name));
            quote!(::weave_node::json!(#l))
        };
        let show_when = show_when_tokens(&fa.show_when);

        match role {
            FieldRole::Input => {
                inputs.push(quote!(::weave_node::json!({
                    "name": #name, "datatype": #port_datatype, "description": #description, "required": !#optional,
                })));
                reads.push(quote!(node.#fid = inputs.port(#name)?;));
                apply_reads.push(quote!(self.#fid = inputs.port(#name)?;));
                hook_reads.push(quote!(self.#fid = inputs.port_or_default(#name)?;));
            }
            FieldRole::Output => {
                outputs.push(quote!(::weave_node::json!({
                    "name": #name, "datatype": #port_datatype, "description": #description,
                })));
                writes.push(quote!(outputs.set(#name, ::core::mem::take(&mut self.#fid));));
                write_outputs.push(quote!(outputs.set(#name, ::core::mem::take(&mut self.#fid));));
            }
            FieldRole::Param | FieldRole::Bidirectional => {
                let is_bidir = matches!(role, FieldRole::Bidirectional);
                if is_bidir {
                    inputs.push(quote!(::weave_node::json!({
                        "name": #name, "datatype": #port_datatype, "description": #description, "required": !#optional,
                    })));
                }
                let ckind = match (&fa.kind, &fa.choices) {
                    (Some(k), _) => k.value(),
                    (None, Some(_)) => "choice".to_string(),
                    (None, None) => control_of(&tname).to_string(),
                };
                let cdatatype = fa
                    .datatype
                    .as_ref()
                    .map(|d| d.value())
                    .unwrap_or_else(|| control_datatype_of(&ckind, &tname).to_string());
                let role_str = fa.role.as_ref().map(|r| r.value()).unwrap_or_else(|| {
                    if is_bidir {
                        "BIDIRECTIONAL".into()
                    } else {
                        "INTERNAL".into()
                    }
                });

                let choices = match &fa.choices {
                    Some(e) => quote!(::weave_node::json!(#e)),
                    None => quote!(::weave_node::Json::Null),
                };
                let (decl_default, runtime_default) = match &fa.default {
                    Some(e) => {
                        let d = quote!(::weave_node::json!(#e));
                        (d.clone(), d)
                    }
                    None if ckind == "choice" => (
                        quote!(::weave_node::Json::Null),
                        quote!(
                            ::weave_node::first_choice_value(&#choices)
                                .unwrap_or_else(|| ::weave_node::to_json(&<#ty as ::core::default::Default>::default()))
                        ),
                    ),
                    None if ckind == "table" || ckind == "list" || ckind == "permission_tree" => {
                        let d = quote!(::weave_node::json!([]));
                        (d.clone(), d)
                    }
                    None if ckind == "tree" && fa.checkable == Some(true) => {
                        let d = quote!(::weave_node::json!([]));
                        (d.clone(), d)
                    }
                    None if ckind == "tree" => {
                        let d = quote!(::weave_node::Json::Null);
                        (d.clone(), d)
                    }
                    None if is_unit => (quote!(::weave_node::Json::Null), quote!(::weave_node::Json::Null)),
                    None => {
                        let d = quote!(::weave_node::to_json(&<#ty as ::core::default::Default>::default()));
                        (d.clone(), d)
                    }
                };

                let (min, max, step, decimals) =
                    (opt_expr(&fa.min), opt_expr(&fa.max), opt_expr(&fa.step), opt_expr(&fa.decimals));
                let (suffix, text, placeholder) =
                    (opt_str(&fa.suffix), opt_str(&fa.text), opt_str(&fa.placeholder));
                let multiline = opt_bool_tokens(&fa.multiline);
                let mode = match (&fa.mode, ckind.as_str()) {
                    (Some(m), _) => quote!(::weave_node::json!(#m)),
                    (None, "path") => quote!(::weave_node::json!("file")),
                    _ => quote!(::weave_node::Json::Null),
                };
                let filters = match (&fa.filters, ckind.as_str()) {
                    (Some(f), _) => quote!(::weave_node::json!(#f)),
                    (None, "path") => quote!(::weave_node::json!([])),
                    _ => quote!(::weave_node::Json::Null),
                };
                let history = opt_expr(&fa.history);
                let debounce_ms = opt_expr(&fa.debounce_ms);
                let language = match (&fa.language, ckind.as_str()) {
                    (Some(l), _) => quote!(::weave_node::json!(#l)),
                    (None, "code") => quote!(::weave_node::json!("python")),
                    _ => quote!(::weave_node::Json::Null),
                };
                let columns = match (&fa.columns, ckind.as_str()) {
                    (Some(c), _) => quote!(::weave_node::json!(#c)),
                    (None, "table") => quote!(::weave_node::json!([])),
                    _ => quote!(::weave_node::Json::Null),
                };
                let editable = match (&fa.editable, ckind.as_str()) {
                    (Some(b), _) => quote!(::weave_node::json!(#b)),
                    (None, "table" | "list") => quote!(::weave_node::json!(true)),
                    _ => quote!(::weave_node::Json::Null),
                };
                let checkable = match (&fa.checkable, ckind.as_str()) {
                    (Some(b), _) => quote!(::weave_node::json!(#b)),
                    (None, "tree") => quote!(::weave_node::json!(false)),
                    _ => quote!(::weave_node::Json::Null),
                };
                let persisted = if ckind == "display"
                    || ckind == "progress"
                    || ckind == "action"
                    || matches!(role_str.as_str(), "DISPLAY" | "ACTION")
                {
                    false
                } else {
                    true
                };
                let enabled = opt_bool_tokens(&fa.enabled);
                let on_click_json = match &fa.on_click {
                    Some(HookTarget::Method(s)) => {
                        let ident = format_ident!("{}", s.value());
                        action_arms.push(
                            quote!(#name => ::weave_node::IntoHookResult::into_hook_result(self.#ident(ui)),),
                        );
                        let sv = s.value();
                        quote!(::weave_node::json!(#sv))
                    }
                    Some(HookTarget::Path(p)) => {
                        let s = quote!(#p).to_string().replace(' ', "");
                        let call = if p.segments.len() == 1 {
                            let ident = &p.segments[0].ident;
                            quote!(::weave_node::IntoHookResult::into_hook_result(self.#ident(ui)))
                        } else {
                            quote!(::weave_node::IntoHookResult::into_hook_result(#p(self, ui)))
                        };
                        action_arms.push(quote!(#name => #call,));
                        quote!(::weave_node::json!(#s))
                    }
                    Some(HookTarget::InherentDefault) => {
                        action_arms.push(
                            quote!(#name => ::weave_node::IntoHookResult::into_hook_result(self.#fid(ui)),),
                        );
                        quote!(::weave_node::json!(#name))
                    }
                    None => quote!(::weave_node::Json::Null),
                };

                controls.push(quote!(::weave_node::control(::weave_node::json!({
                    "kind": #ckind, "name": #name, "label": #label_json, "description": #description,
                    "role": #role_str, "datatype": #cdatatype, "persisted": #persisted, "default": #decl_default,
                    "show_when": #show_when,
                    "minimum": #min, "maximum": #max, "step": #step, "decimals": #decimals,
                    "suffix": #suffix, "text": #text, "placeholder": #placeholder,
                    "multiline": #multiline, "mode": #mode, "filters": #filters, "history": #history,
                    "debounce_ms": #debounce_ms, "language": #language, "columns": #columns,
                    "editable": #editable, "checkable": #checkable,
                    "enabled": #enabled, "on_click": #on_click_json,
                }), #choices)));

                if is_bidir {
                    reads.push(quote!(node.#fid = inputs.bidirectional(#name, #runtime_default)?;));
                    apply_reads.push(quote!(self.#fid = inputs.bidirectional(#name, #runtime_default)?;));
                    hook_reads.push(quote!(self.#fid = inputs.bidirectional(#name, #runtime_default)?;));
                } else if !is_unit {
                    reads.push(quote!(node.#fid = inputs.param(#name, #runtime_default)?;));
                    apply_reads.push(quote!(self.#fid = inputs.param(#name, #runtime_default)?;));
                    hook_reads.push(quote!(self.#fid = inputs.param(#name, #runtime_default)?;));
                }
            }
            FieldRole::Display => {
                let ckind = fa.kind.as_ref().map(|k| k.value()).unwrap_or_else(|| "display".to_string());
                let format = fa.format.as_ref().map(|f| f.value()).unwrap_or_else(|| "plain".to_string());
                let muted = fa.muted.unwrap_or(true);
                let default = match &fa.default {
                    Some(e) => quote!(::weave_node::json!(#e)),
                    None if format == "table" => quote!(::weave_node::json!([])),
                    None if format == "plot" => quote!(::weave_node::json!({})),
                    None => quote!(::weave_node::json!("")),
                };
                let language = match (&fa.language, format.as_str()) {
                    (Some(l), _) => quote!(::weave_node::json!(#l)),
                    (None, "code" | "diff") => quote!(::weave_node::json!("python")),
                    _ => quote!(::weave_node::Json::Null),
                };
                let columns = match (&fa.columns, format.as_str()) {
                    (Some(c), _) => quote!(::weave_node::json!(#c)),
                    (None, "table") => quote!(::weave_node::json!([])),
                    _ => quote!(::weave_node::Json::Null),
                };
                let cdatatype =
                    fa.datatype.as_ref().map(|d| d.value()).unwrap_or_else(|| "string".to_string());
                controls.push(quote!(::weave_node::control(
                    ::weave_node::json!({
                        "kind": #ckind, "name": #name, "label": #label_json, "description": #description,
                        "role": "DISPLAY", "datatype": #cdatatype, "persisted": false, "default": #default,
                        "show_when": #show_when, "muted": #muted, "format": #format,
                        "language": #language, "columns": #columns,
                    }),
                    ::weave_node::Json::Null
                )));
            }
            FieldRole::Progress => {
                let default = match &fa.default {
                    Some(e) => quote!(::weave_node::json!(#e)),
                    None => quote!(::weave_node::json!(0.0)),
                };
                controls.push(quote!(::weave_node::control(
                    ::weave_node::json!({
                        "kind": "progress", "name": #name, "label": #label_json, "description": #description,
                        "role": "DISPLAY", "datatype": "float", "persisted": false, "default": #default,
                        "show_when": #show_when,
                    }),
                    ::weave_node::Json::Null
                )));
            }
            FieldRole::Action => {
                let ckind = fa.kind.as_ref().map(|k| k.value()).unwrap_or_else(|| "action".to_string());
                let enabled = fa.enabled.unwrap_or(true);
                let (on_click_str, arm_call) = match &fa.on_click {
                    Some(HookTarget::Method(s)) => {
                        let ident = format_ident!("{}", s.value());
                        (
                            s.value(),
                            Some(quote!(::weave_node::IntoHookResult::into_hook_result(self.#ident(ui)))),
                        )
                    }
                    Some(HookTarget::Path(p)) => {
                        let s = quote!(#p).to_string().replace(' ', "");
                        let call = if p.segments.len() == 1 {
                            let ident = &p.segments[0].ident;
                            quote!(::weave_node::IntoHookResult::into_hook_result(self.#ident(ui)))
                        } else {
                            quote!(::weave_node::IntoHookResult::into_hook_result(#p(self, ui)))
                        };
                        (s, Some(call))
                    }
                    Some(HookTarget::InherentDefault) | None => {
                        if attrs.on_action.is_some() {
                            (name.clone(), None)
                        } else {
                            (
                                name.clone(),
                                Some(quote!(::weave_node::IntoHookResult::into_hook_result(self.#fid(ui)))),
                            )
                        }
                    }
                };
                controls.push(quote!(::weave_node::control(
                    ::weave_node::json!({
                        "kind": #ckind, "name": #name, "label": #label_json, "description": #description,
                        "role": "ACTION", "datatype": "any", "persisted": false,
                        "on_click": #on_click_str, "enabled": #enabled,
                        "show_when": #show_when,
                    }),
                    ::weave_node::Json::Null
                )));
                if let Some(call) = arm_call {
                    action_arms.push(quote!(#name => #call,));
                }
            }
        }
    }

    let description =
        attrs.description.as_ref().map(|d| d.value()).or_else(|| doc_comment(&input)).unwrap_or_default();
    let kind_text = kind.value();
    let short = kind_text.rsplit(['.', ':']).next().unwrap_or(&kind_text).to_string();
    let name = attrs.name.as_ref().map(|n| n.value()).unwrap_or_else(|| short.clone());
    let title = attrs.title.as_ref().map(|n| n.value()).unwrap_or_else(|| name.clone());
    let class = opt_str(&attrs.class);
    let subclass = opt_str(&attrs.subclass);
    let icon = opt_str(&attrs.icon);
    let native_kernel = opt_str(&attrs.native_kernel);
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
    let supersedes = match &attrs.supersedes {
        Some(e) => quote!(::weave_node::json!(#e)),
        None => quote!(::weave_node::json!([])),
    };
    let examples = attrs.examples.iter().map(|e| {
        let text = e.value();
        quote!(::weave_node::serde_json::from_str::<::weave_node::Json>(#text).expect("an example is JSON"))
    });
    let migrate = match &attrs.migrate {
        Some(path) => quote!(#path(from_api, state)),
        None => {
            quote!(::weave_node::no_migration(#kind, <Self as ::weave_node::Node>::STATE_API, from_api, state))
        }
    };

    let resident_insert =
        if is_resident { quote!(decl["resident"] = ::weave_node::json!(true);) } else { quote!() };

    let dynamic_impl = if is_dynamic {
        quote! {
            fn structure_keys() -> &'static [&'static str] {
                &[#(#structure_keys),*]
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
    } else {
        quote!()
    };

    let fallback_action = match &attrs.on_action {
        Some(HookTarget::Method(s)) => {
            let ident = format_ident!("{}", s.value());
            quote!(::weave_node::IntoHookResult::into_hook_result(self.#ident(action, ui)))
        }
        Some(HookTarget::Path(p)) => {
            if p.segments.len() == 1 {
                let ident = &p.segments[0].ident;
                quote!(::weave_node::IntoHookResult::into_hook_result(self.#ident(action, ui)))
            } else {
                quote!(::weave_node::IntoHookResult::into_hook_result(#p(self, action, ui)))
            }
        }
        Some(HookTarget::InherentDefault) => {
            quote!(::weave_node::IntoHookResult::into_hook_result(Self::on_action(self, action, ui)))
        }
        None => quote!(::core::result::Result::Ok(())),
    };

    let on_action_impl = if !action_arms.is_empty() || attrs.on_action.is_some() {
        quote! {
            fn on_action(&mut self, action: &str, ui: &mut ::weave_node::NodeUi) -> ::core::result::Result<(), ::std::string::String> {
                match action {
                    #(#action_arms)*
                    _ => #fallback_action,
                }
            }
        }
    } else {
        quote!()
    };

    let on_finished_impl = match &attrs.on_finished {
        Some(HookTarget::InherentDefault) => quote! {
            fn on_finished(&mut self, ui: &mut ::weave_node::NodeUi) -> ::core::result::Result<(), ::std::string::String> {
                ::weave_node::IntoHookResult::into_hook_result(Self::on_finished(self, ui))
            }
        },
        Some(HookTarget::Method(s)) => {
            let ident = format_ident!("{}", s.value());
            quote! {
                fn on_finished(&mut self, ui: &mut ::weave_node::NodeUi) -> ::core::result::Result<(), ::std::string::String> {
                    ::weave_node::IntoHookResult::into_hook_result(self.#ident(ui))
                }
            }
        }
        Some(HookTarget::Path(p)) => {
            let call = if p.segments.len() == 1 {
                let ident = &p.segments[0].ident;
                quote!(self.#ident(ui))
            } else {
                quote!(#p(self, ui))
            };
            quote! {
                fn on_finished(&mut self, ui: &mut ::weave_node::NodeUi) -> ::core::result::Result<(), ::std::string::String> {
                    ::weave_node::IntoHookResult::into_hook_result(#call)
                }
            }
        }
        None => quote!(),
    };

    let cleanup_impl = match &attrs.cleanup {
        Some(HookTarget::InherentDefault) => quote! {
            fn cleanup(&mut self) {
                Self::cleanup(self);
            }
        },
        Some(HookTarget::Method(s)) => {
            let ident = format_ident!("{}", s.value());
            quote! {
                fn cleanup(&mut self) {
                    self.#ident();
                }
            }
        }
        Some(HookTarget::Path(p)) => {
            let call = if p.segments.len() == 1 {
                let ident = &p.segments[0].ident;
                quote!(self.#ident())
            } else {
                quote!(#p(self))
            };
            quote! {
                fn cleanup(&mut self) {
                    #call;
                }
            }
        }
        None => quote!(),
    };

    Ok(quote! {
        impl ::weave_node::Node for #ident {
            const KIND: &'static str = #kind;
            const STATE_API: u32 = #state_api;
            const RESIDENT: bool = #is_resident;
            const DYNAMIC: bool = #is_dynamic;
            const WANTS_FINISHED: bool = #wants_finished;

            fn is_resident() -> bool {
                #is_resident
            }

            fn wants_finished() -> bool {
                #wants_finished
            }

            fn declaration() -> ::weave_node::Json {
                let controls: ::std::vec::Vec<::weave_node::Json> = ::std::vec![#(#controls),*];
                let examples: ::std::vec::Vec<::weave_node::Json> = ::std::vec![#(#examples),*];
                let mut decl = ::weave_node::json!({
                    "format": "weave-declaration-1",
                    "kind": #kind,
                    "module": env!("CARGO_PKG_NAME"),
                    "language": "rust",
                    "provider": "",
                    "source": "definition",
                    "meta": {
                        "name": #name, "title": #title, "class": #class, "subclass": #subclass,
                        "description": #description, "tags": #tags, "icon": #icon, "version": #version,
                        "supersedes": #supersedes,
                    },
                    "execution": #execution,
                    "inputs": [#(#inputs),*],
                    "outputs": [#(#outputs),*],
                    "controls": controls,
                    "structure": {"keys": [#(#structure_keys),*], "dynamic": #is_dynamic},
                    "capabilities": #capabilities,
                    "examples": examples,
                    "native_kernel": #native_kernel,
                    "state": {"api": <Self as ::weave_node::Node>::STATE_API, "signature": ""},
                });
                #resident_insert
                ::weave_node::finalize_declaration(decl)
            }

            fn read(inputs: &::weave_node::Inputs) -> ::core::result::Result<Self, ::std::string::String> {
                let mut node = <Self as ::core::default::Default>::default();
                #(#reads)*
                ::core::result::Result::Ok(node)
            }

            fn apply_inputs(&mut self, inputs: &::weave_node::Inputs) -> ::core::result::Result<(), ::std::string::String> {
                #(#apply_reads)*
                ::core::result::Result::Ok(())
            }

            fn apply_hook_inputs(&mut self, inputs: &::weave_node::Inputs) -> ::core::result::Result<(), ::std::string::String> {
                #(#hook_reads)*
                ::core::result::Result::Ok(())
            }

            fn write(mut self, outputs: &mut ::weave_node::Outputs) {
                #(#writes)*
            }

            fn write_outputs(&mut self, outputs: &mut ::weave_node::Outputs) {
                #(#write_outputs)*
            }

            fn migrate(from_api: u32, state: &str) -> ::core::result::Result<::std::string::String, ::std::string::String> {
                #migrate
            }

            #dynamic_impl
            #on_action_impl
            #on_finished_impl
            #cleanup_impl
        }
    })
}
