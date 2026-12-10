// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The process's one `Arc<SilkRuntime>`, held where a catalog constructor can
//! reach it (SILK_RUST_PLAN §4.1, §17.1 item 5).
//!
//! ## Why a cell at all
//!
//! `weave_core::kernels::Make` is a bare `fn`, so a catalog entry's constructor
//! cannot capture the runtime. Silk's rule is one runtime per process anyway
//! (§3.1: a second copy is how a process ends up with two pools), so the
//! catalog's constructors read [`attached`], and every adapter
//! ([`crate::kinds::SilkKernelAdapter`]) takes the handle from there. The cell
//! holds a `Weak`, so it never keeps a runtime alive, and [`detach`] empties it.
//!
//! ## Why it is its own module
//!
//! Both halves of the crate need it: [`crate::kinds`] reads [`attached`] when it
//! makes a node, and [`crate::runtime`]'s host attaches the runtime and detaches
//! it when it drops. Keeping the cell below both leaves the files acyclic —
//! `kinds` registers declarations and never names a host, `runtime` builds the
//! host over the catalog `kinds` fills — and [`crate::runtime`] re-exports the
//! three names, so `weave_silk::attached` and `weave_silk::runtime::attached`
//! are the same function they always were.

use std::sync::{Arc, RwLock, Weak};

use silk_runtime::SilkRuntime;

/// The runtime catalog constructors find: a `Weak`, so the cell never keeps a
/// runtime alive.
static PROCESS_RUNTIME: RwLock<Option<Weak<SilkRuntime>>> = RwLock::new(None);

/// Make *runtime* the process's runtime: what [`crate::kinds::register_catalog`]
/// and [`crate::runtime::SilkHost`] do, and the only writer.
pub fn attach(runtime: &Arc<SilkRuntime>) {
    let mut slot = PROCESS_RUNTIME.write().unwrap_or_else(|e| e.into_inner());
    *slot = Some(Arc::downgrade(runtime));
}

/// The process's runtime, when one is attached and still alive.
pub fn attached() -> Option<Arc<SilkRuntime>> {
    let slot = PROCESS_RUNTIME.read().unwrap_or_else(|e| e.into_inner());
    slot.as_ref().and_then(Weak::upgrade)
}

/// Forget the process's runtime: a test's temporary one, after its assertions.
pub fn detach() {
    let mut slot = PROCESS_RUNTIME.write().unwrap_or_else(|e| e.into_inner());
    *slot = None;
}

/// Forget the process's runtime *only* when the cell still points at it: what a
/// host leaves behind when it drops, so it never empties a cell a later host
/// filled.
pub fn detach_if(runtime: &Arc<SilkRuntime>) {
    let mut slot = PROCESS_RUNTIME.write().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_some_and(|weak| weak.ptr_eq(&Arc::downgrade(runtime))) {
        *slot = None;
    }
}
