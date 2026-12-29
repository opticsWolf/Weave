// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! # weave-protocol: the half of a node boundary that both sides link
//!
//! A Weave node crosses a boundary in one of four ways (manifest step P4):
//! compiled in, as a WASM component, as a native library over the C ABI of
//! `weave_node.h`, or as a child process over pipes and shared memory. Every
//! one of those has two ends -- the host's provider and the guest -- and the
//! ends have to agree on the same bytes, structs and helper rules. This crate
//! is that agreement, and nothing else:
//!
//! | here | what it is |
//! |---|---|
//! | [`Value`], [`FromValue`], [`IntoValue`], [`to_json`] | a value on a port or in a parameter (`weave:node/types.value`), and its conversions |
//! | [`Host`] | the callbacks a kernel makes mid-compute |
//! | [`UiEffect`], [`HookKind`] | what the 1.3 `on_action` / `on_finished` hooks return, and which one is asked |
//! | [`abi`] | the `#[repr(C)]` structs of `weave_node.h` (native libraries) |
//! | [`wire`] | the frames and shared memory of `process.md` (child processes) |
//! | [`is_extension_control_kind`], [`canonical_json`] | the declaration rules the host and the guest must answer the same way |
//!
//! It depends on [`weave_array`] and `serde_json` only, and it stays
//! `wasm32`-clean: [`abi`] and [`wire`] are host-side (they need the C memory
//! layout and `memmap2`), so a component build leaves them out. That is what
//! lets a front end whose forms read a declaration depend on it without
//! pulling the engine in, and what lets `weave-provider` (the host) and
//! `weave-node` (the guest SDK) share one definition of each type instead of
//! the host linking the SDK.

#[cfg(not(target_arch = "wasm32"))]
pub mod abi;
pub mod chart;
mod declaration;
mod host;
mod value;
#[cfg(not(target_arch = "wasm32"))]
pub mod wire;

pub use declaration::{canonical_json, is_extension_control_kind};
pub use host::{HookKind, Host, UiEffect};
pub use value::{FromValue, IntoValue, Value, to_json};

/// The contract revision these types implement. The build tool writes it
/// into a component's `contract` entry; each binding carries it (the
/// component's interface, `weave_node_revision`, the process's hello). It is
/// `WEAVE_NODE_REVISION` in `weave_node.h`, and `weave-contracts`' header
/// parity test holds the two together.
pub const REVISION: &str = "weave-node 2.0";
