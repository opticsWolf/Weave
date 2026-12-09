// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! # weave-host: what a native Weave serves
//!
//! The contract ([`weave_control`]) has no catalog of its own: which node kinds
//! a host serves is the host's decision, and a client that only needs the
//! contract should not link the suites that decision drags in. This crate is
//! where the decision is made, once, for every native host in the workspace:
//! its `default` features turn on `weave-control`'s `full-catalog`, so
//! [`host_catalog`] holds the standard library, the NumPy and Polars suites and
//! the WASM Function node, and `cargo run -p weave-host --bin weave-control`
//! serves them with no feature flags.
//!
//! A front end that wants the same catalog without the binary asks for the
//! same set on `weave-control` (`weave-gpui`, `weave-dev`); one that wants
//! nothing but the contract depends on `weave-control` with
//! `default-features = false` (`weave-view`'s `local` client), and pays for
//! neither `ndarray` nor `wasmtime`.

use weave_core::kernels::Catalog;

/// The kernels compiled into this host: the core's, the standard library's,
/// the NumPy and Polars suites', and the WASM Function node's.
///
/// Exactly `weave_control::native::host_catalog()` as this crate's features
/// compose it; it is the composition root, so a host that places nodes places
/// these.
pub fn host_catalog() -> Catalog {
    weave_control::native::host_catalog()
}
