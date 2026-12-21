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
//!
//! The macro runs in three steps, and each one is a module of its own:
//! [`parse`] reads the struct and its attributes into a [`ir::NodeIr`],
//! [`codegen`] writes the `impl Node` from that IR, and this module is the
//! entry point that turns either step's error into a compile error.

mod codegen;
mod ir;
mod parse;

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use syn::{DeriveInput, parse_macro_input};

#[proc_macro_derive(
    Node,
    attributes(node, input, param, output, display, progress, action, separator, heading, dynamic)
)]
pub fn derive_node(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match expand(input) {
        Ok(tokens) => tokens.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

/// The whole macro: attributes to IR, IR to an `impl Node`.
fn expand(input: DeriveInput) -> syn::Result<Tokens> {
    let ir = parse::parse(&input)?;
    Ok(codegen::emit(&ir))
}
