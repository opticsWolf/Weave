// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! # weave-array: arrays with Arrow's layout, and the C Data Interface
//!
//! The array layer of the manifest's "Values across boundaries" (P2),
//! split out of `weave-core` in P4 so the guest SDK (`weave-node`) links
//! the same code: a native library and the host pass arrays to each other
//! through [`ffi`] on both sides, and a WASM or child-process guest builds
//! the same [`array::Array`] from the bytes it is given. `weave-core`
//! re-exports both modules (`weave_core::array`, `weave_core::ffi`).
//!
//! It depends on `serde_json` only, so it builds for every guest target.

pub mod array;
pub mod ffi;
pub mod text;

pub use array::{Array, ArrayError, Buffer, DType, Element, Validity};
