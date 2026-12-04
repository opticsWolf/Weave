// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The process's one `Arc<SilkRuntime>` (SILK_RUST_PLAN §4.1, §17.1 item 5).
//!
//! [`SilkHost`] is the object Weave keeps: it builds the runtime with Weave's
//! tokio handle, hands it out, and shuts it down in §4.1's order when the
//! window closes. `shutdown` is idempotent ([`SilkRuntime::shutdown`] keeps its
//! first report), so a host shut down twice — a window close and an explicit
//! stop — says what the first one did the second time.
//!
//! ## Why the process cell
//!
//! `weave_core::kernels::Make` is a bare `fn`, so a catalog entry's constructor
//! cannot capture the runtime. Silk's rule is one runtime per process anyway
//! (§3.1: a second copy is how a process ends up with two pools), so the
//! catalog's constructors read [`attached`], and every adapter
//! ([`crate::kinds::SilkKernelAdapter`]) takes the handle from there. The cell
//! holds a `Weak`, so it never keeps a runtime alive, and [`detach`] empties it.

use std::sync::{Arc, RwLock, Weak};

use silk_runtime::{RuntimeConfig, RuntimeError, RuntimeStatus, ShutdownReport, SilkRuntime};

use crate::control::{Timeout, wait};

/// The runtime catalog constructors find: a `Weak`, so the cell never keeps a
/// runtime alive.
static PROCESS_RUNTIME: RwLock<Option<Weak<SilkRuntime>>> = RwLock::new(None);

/// Make *runtime* the process's runtime: what [`crate::kinds::register_catalog`]
/// and [`SilkHost`] do, and the only writer.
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

/// Weave's Silk runtime: §4.1's lifecycle, one per process.
///
/// Dropping the host drops this `Arc`. A runtime the builder created stops its
/// own tokio runtime on drop; one built on Weave's handle ([`SilkHost::on`])
/// does not, because that handle is Weave's. Either way `shutdown` is what stops
/// the managers, and §4.1 asks for it explicitly on window close.
#[derive(Debug)]
pub struct SilkHost {
    runtime: Arc<SilkRuntime>,
}

impl SilkHost {
    /// Build a runtime over *config*: §4.1's directories, its own tokio
    /// runtime (`min(8, cores)` workers), and the `secrets.json`, `grants.json`
    /// and pins file under it. The host becomes the process's runtime.
    pub fn new(config: RuntimeConfig) -> Result<Self, RuntimeError> {
        Ok(SilkHost::take(SilkRuntime::builder().config(config).build()?))
    }

    /// Build a runtime with the default state root, `~/.weave/silk`: what a
    /// Weave window does on start. A test builds [`SilkHost::new`] over a
    /// temporary directory instead, so it never reads the user's pools, grants
    /// or pins.
    pub fn default_host() -> Result<Self, RuntimeError> {
        Self::new(RuntimeConfig::default())
    }

    /// Build a runtime whose actors run on Weave's own tokio runtime (§4.3):
    /// the shell has one, and a second one per process is exactly what
    /// `SilkRuntime::rt` exists to avoid.
    pub fn on(handle: tokio::runtime::Handle, config: RuntimeConfig) -> Result<Self, RuntimeError> {
        Ok(SilkHost::take(SilkRuntime::builder().config(config).handle(handle).build()?))
    }

    /// Take a runtime somebody else built (a test's, a `silk-cli`'s). It
    /// becomes the process's runtime.
    pub fn take(runtime: Arc<SilkRuntime>) -> Self {
        attach(&runtime);
        SilkHost { runtime }
    }

    /// The runtime: what the control namespace, the kernels and the docks all
    /// hold, as the one `Arc` they share.
    pub fn runtime(&self) -> &Arc<SilkRuntime> {
        &self.runtime
    }

    /// §4.1's shutdown, in order and bounded: every run force-stopped, every
    /// open decision denied, every MCP session and sidecar closed, every ledger
    /// written. The second call returns the first call's report with
    /// `repeated` set, and touches nothing.
    pub fn shutdown(&self) -> ShutdownReport {
        self.runtime.shutdown_blocking()
    }

    /// [`SilkRuntime::status`] (`silk.runtime.status`), waited for.
    pub fn status(&self) -> Result<RuntimeStatus, Timeout> {
        let runtime = self.runtime.clone();
        let handle = runtime.rt.clone();
        wait(&handle, "the runtime's status", async move { runtime.status().await })
    }
}

impl Drop for SilkHost {
    /// Leave the process cell pointing at nothing: a test that drops its host
    /// must not leave a dead `Weak` behind for the next one to find.
    fn drop(&mut self) {
        let mut slot = PROCESS_RUNTIME.write().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|weak| weak.ptr_eq(&Arc::downgrade(&self.runtime))) {
            *slot = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The process cell is process-wide, so the tests that write it take turns:
    /// two of them in one binary would otherwise race over whose runtime is
    /// attached.
    static GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A runtime in a directory of its own, so the user's `~/.weave/silk` is
    /// never read and two tests cannot share a grants file.
    fn host(name: &str) -> SilkHost {
        let root = std::env::temp_dir().join(format!("weave-silk-host-{name}-{}", std::process::id()));
        SilkHost::new(RuntimeConfig::at(root)).expect("a runtime in a temporary directory")
    }

    #[test]
    fn a_host_attaches_its_runtime_and_detaches_on_drop() {
        let _gate = GATE.lock().unwrap_or_else(|e| e.into_inner());
        {
            let host = host("attach");
            let attached = attached().expect("the host's runtime is the process's");
            assert!(Arc::ptr_eq(&attached, host.runtime()));
            assert_eq!(host.runtime().config.root, attached.config.root);
        }
        assert!(attached().is_none(), "dropping the host empties the cell");
    }

    #[test]
    fn shutdown_says_what_it_did_and_says_it_again() {
        let _gate = GATE.lock().unwrap_or_else(|e| e.into_inner());
        let host = host("shutdown");
        let first = host.shutdown();
        assert!(!first.repeated, "the first shutdown is the first");
        assert_eq!(first.steps.len(), 5, "§4.1's five steps, in order");
        let second = host.shutdown();
        assert!(second.repeated, "the second repeats the first report");
        assert_eq!(second.steps.len(), first.steps.len());
        assert_eq!(second.elapsed_ms, first.elapsed_ms);
    }

    #[test]
    fn status_is_the_status_the_namespace_returns() {
        let _gate = GATE.lock().unwrap_or_else(|e| e.into_inner());
        let host = host("status");
        let status = host.status().expect("the runtime answers its own status");
        assert_eq!(status.root, host.runtime().config.root.display().to_string());
        assert!(status.runs.is_empty() && status.decisions.is_empty());
    }
}
