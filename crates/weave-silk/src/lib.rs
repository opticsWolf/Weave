// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! # weave-silk: Silk inside Weave
//!
//! SILK_RUST_PLAN §17.1. Silk's 53 node kinds run as Weave nodes, their live
//! effects reach Weave's canvases, and one `Arc<SilkRuntime>` serves the
//! process while a `silk.*` JSON-RPC namespace lets any front end drive it.
//!
//! ```text
//! silk_nodes::catalog() ─► kinds::{register_types, register_catalog}
//!                              │  a Declaration per kind, and a Weave Kernel
//!                              │  wrapping each SilkKernel
//!                          ─► live::{ContextLiveSink, CoalescingDetachedLive}
//!                              │  §15.2's four effects, at ≤ 30 Hz
//! SilkRuntime ─────────────► runtime::SilkHost
//!                          ─► control::*  the `silk.*` namespace
//!                          ─► gpui::*     (feature `gpui`) silk-gpui's views
//! ```
//!
//! * [`kinds`] — every Silk kind as a `weave_core::kernels::Entry`: its
//!   declaration parsed, its kernel wrapped, its `facts`/`shape` hooks passed
//!   through so a dynamic kind (`silk.model_fallback`) reshapes natively (§17.1
//!   item 1). The same registration refuses Silk's 40 V6 class names on the
//!   catalog, with the v7 kind that replaces each (§18, M-S9d).
//! * [`live`] — [`live::ContextLiveSink`] over `weave_core::Context` and
//!   [`live::CoalescingDetachedLive`] over `LiveHandle`: a streaming agent's
//!   50–200 deltas/s coalesced to ≤ 30 Hz per node, with the text exact
//!   (§17.2).
//! * [`runtime`] — the process's one `Arc<SilkRuntime>`, built once and shut
//!   down in order (§4.1, §17.1 item 5).
//! * [`control`] — `silk.run_action`, `silk.queue`, `silk.decisions.*`,
//!   `silk.grants.*`, `silk.pins.*`, `silk.stop_all`, `silk.runtime.status`,
//!   `silk.transcript.*`, `silk.catalog.*` — all of them on the runtime's
//!   actors, never on the engine's mutex.
//! * [`compiled`] — the runtime a *compiled* Silk executable (M7.1:
//!   `weave-dev compile --target exe --features silk`) runs on: the three
//!   `--policy` modes, §8.5's exclusion of the canvas and `node_dev_*` tools,
//!   `sidecars/` discovery, and the headless graph driver. Unconditional, so a
//!   compiled `main` links no GPUI.
//! * [`gpui`] — feature `gpui`: silk-gpui's three bodies, six `x-silk.*`
//!   controls and two docks registered in Weave's [`ExtensionRegistry`], drawn
//!   through [`HostSilkBackend`], which is `SilkUiBackend` over Weave's
//!   `ExtensionHost`.
//!
//! [`ExtensionRegistry`]: weave_gpui_ext::ExtensionRegistry
//!
//! ## What this crate does not do
//!
//! It does not change `weave-core`, `weave-control`, `weave-view` or
//! `weave-gpui`: it only adds a crate that uses them. The seams they give it —
//! `Hooks::on_pulse`/`on_stream` (§17.2, §17.3), `view.select`/`view.focus`/
//! `app.request_relaunch`, `NativeSession` — are wired in
//! [`kinds::SilkKernelHooks`], [`runtime::native_session`] and
//! [`gpui::register_extensions`]; a shell only opts in.
//!
//! `weave-view` therefore links none of Silk: a shell with `--features silk`
//! (`weave-gpui`) hands the view the session [`runtime::native_session`]
//! builds, through `weave_view::Local::with_session`.
//!
//! ## The one line this crate must never cross
//!
//! `weave-silk` may not pull in `ort`, `lbug`, `pyo3`, `rusqlite`,
//! `libsqlite3-sys`, Qt or `llama*` (§17.1's invariants), and it may not depend
//! on `weave-gpui`. `cargo xtask pins --weave` and `cargo tree -p weave-silk`
//! are the checks; the feature table in `Cargo.toml` is the reason they pass.

pub mod compiled;
pub mod control;
pub mod kinds;
pub mod live;
pub mod runtime;

// The process's runtime cell: `kinds` reads it when it makes a node, `runtime`
// fills it and empties it from the host, and neither module calls the other to
// get at it (`runtime_cell`'s note). Crate-private: the three names are public
// through [`runtime`], which is where they always were.
mod runtime_cell;

#[cfg(feature = "gpui")]
pub mod gpui;

pub use compiled::{
    CompiledPolicy, CompiledSilkHost, DEFAULT_TIMEOUT, DriveOptions, POLICIES, compiled_native_tools,
    configure_sidecars_from_exe, drive_graph, is_excluded_tool,
};
pub use control::{
    NAMESPACE, compiled_namespace_handler, namespace_handler, register_compiled_namespace, register_namespace,
};
pub use kinds::{
    SILK_TYPE_BASE, SilkKernelAdapter, SilkKernelHooks, declaration, declarations, is_legacy_v6_class,
    legacy_v6_reason, legacy_v6_replacement, register_catalog, register_types,
};
pub use live::{COALESCE_WINDOW, CoalescingDetachedLive, ContextLiveSink, json_to_value, value_to_json};
#[cfg(feature = "plugins")]
pub use runtime::native_plugins_session;
pub use runtime::{
    SilkHost, attach, attach_to_catalog, attached, detach, finish_compiled_session, finish_session,
    native_session, process_host, shutdown_attached,
};
// The runtime's own types, so a front end names the `Arc` it hands
// [`native_session`] without depending on `silk-runtime` itself.
pub use silk_runtime::{RuntimeConfig, SilkRuntime};
// Silk's decision and tool types: a host that opens a ticket or names a floor
// (`weave-gpui`'s shell tests do both) reads them here, not through a second
// dependency.
pub use silk_core;

#[cfg(feature = "gpui")]
pub use gpui::{HostSilkBackend, register_extensions};
