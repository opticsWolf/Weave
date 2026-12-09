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
use weave_control::RpcError;
use weave_control::native::NativeSession;
use weave_core::declaration::Declaration;
use weave_core::kernels::Catalog;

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

// ── sessions: Silk inside `weave-control` ────────────────────────────────

/// Register Silk's 53 kinds on *catalog*, with the runtime their kernels reach,
/// and refuse Silk's 40 V6 class names on it (§18, M-S9d: v7 does not migrate
/// them, so a session that holds one names it and its replacement instead of
/// loading it).
///
/// [`crate::kinds::register_catalog`] under the name a session builder reads
/// best; *runtime* also becomes the process's runtime, which is what the
/// catalog's constructors look up ([`attached`]).
pub fn attach_to_catalog(catalog: &mut Catalog, runtime: Arc<SilkRuntime>) {
    crate::kinds::register_catalog(catalog, runtime);
}

/// A `weave-control` session with Silk in it: the native host catalog
/// ([`host_catalog`](weave_control::native::host_catalog)) plus Silk's 53 kinds,
/// Silk's 23 port types on its engine, and the `silk.*` namespace on its control
/// API.
///
/// The catalog also refuses Silk's 40 V6 class names, so a V6 Silk session is
/// refused as a whole here while every other V6 graph — the stdlib's, NumPy's,
/// Polars's, Veil's — loads exactly as it does in a session without Silk.
///
/// This is what a front end's in-process session runs on (`weave-view`'s
/// `Local::native()` with the `silk` feature), and what a shell's tests build
/// over a temporary runtime.
pub fn native_session(runtime: Arc<SilkRuntime>) -> Result<NativeSession, RpcError> {
    let mut catalog = weave_control::native::host_catalog();
    attach_to_catalog(&mut catalog, runtime.clone());
    let mut declarations: Vec<Declaration> = catalog
        .kinds()
        .into_iter()
        .filter_map(|kind| catalog.get(kind))
        .map(|entry| entry.declaration.clone())
        .collect();
    declarations.sort_by(|a, b| a.kind.cmp(&b.kind));
    finish_session(NativeSession::new(Arc::new(catalog), declarations), runtime)
}

/// Finish a session whose catalog already carries Silk's kinds
/// ([`attach_to_catalog`]): the port types a saved wire's datatype resolves to,
/// and the `silk.*` namespace.
///
/// Split out because a session built by `weave-control` itself — a plugin host's
/// (`NativeSession::with_plugins_and`) — is finished here rather than rebuilt.
pub fn finish_session(session: NativeSession, runtime: Arc<SilkRuntime>) -> Result<NativeSession, RpcError> {
    finish_with(session, runtime, crate::control::register_namespace)
}

/// [`finish_session`] for a *compiled* app (`--target exe|app --features
/// silk`, M7.1/M7.2): the same 23 port types and `silk.*` namespace, with
/// `register_compiled_namespace`'s exclusion of §8.5's canvas-editing and
/// `node_dev_*` tools.
///
/// The catalog is the caller's — `weave_control::native::host_catalog()` with
/// [`attach_to_catalog`], or a host's own — so a compiled `main` builds its
/// session exactly as a shell test does.
pub fn finish_compiled_session(
    session: NativeSession,
    runtime: Arc<SilkRuntime>,
) -> Result<NativeSession, RpcError> {
    finish_with(session, runtime, crate::control::register_compiled_namespace)
}

/// Put Silk on a session whose catalog is built: the port types a saved wire's
/// datatype resolves to, then the `silk.*` namespace *register* installs.
fn finish_with(
    mut session: NativeSession,
    runtime: Arc<SilkRuntime>,
    register: fn(&mut NativeSession, Arc<SilkRuntime>) -> Result<(), RpcError>,
) -> Result<NativeSession, RpcError> {
    {
        let mut engine = session.engine.lock().unwrap_or_else(|e| e.into_inner());
        crate::kinds::register_types(&mut engine.types);
    }
    register(&mut session, runtime)?;
    Ok(session)
}

/// A session with a plugin host *and* Silk in it: the sets under *roots* load
/// through `plugins.*` into the same document as Silk's 53 kinds, so a plugin
/// set's node and a Silk node are two nodes of one graph and wire to each other.
///
/// *grants* is the project's grants file (`None`: answers kept in memory) and
/// *grant_new* says yes to a capability nobody has granted yet — the API itself
/// never grants. The runtime is the process's ([`process_host`]).
#[cfg(feature = "plugins")]
pub fn native_plugins_session(
    roots: Vec<std::path::PathBuf>,
    project: Option<std::path::PathBuf>,
    grant_new: bool,
) -> Result<NativeSession, String> {
    let runtime = process_host().map_err(|error| error.to_string())?;
    let grants = project.as_ref().map(|path| path.join(".weave").join("grants.json"));
    let session = weave_control::native::NativeSession::with_plugins_and(
        roots,
        grants.as_deref(),
        grant_new,
        project,
        |catalog| attach_to_catalog(catalog, runtime.clone()),
    )?;
    finish_session(session, runtime).map_err(|error| error.message)
}

/// The host a shell's own session runs on, kept for the process: what
/// `weave-view`'s `Local::native()` builds Silk with when nobody handed it a
/// runtime.
///
/// The runtime is an `Arc` the catalog's constructors reach through a `Weak`
/// ([`attached`]), so something has to own it: this cell does, which is also
/// what makes it §4.1's one runtime per process. [`shutdown_attached`] ends it.
static PROCESS_HOST: RwLock<Option<SilkHost>> = RwLock::new(None);

/// The process's runtime: the one already kept, else
/// [`SilkHost::default_host`]'s (`~/.weave/silk`).
pub fn process_host() -> Result<Arc<SilkRuntime>, RuntimeError> {
    {
        let slot = PROCESS_HOST.read().unwrap_or_else(|e| e.into_inner());
        if let Some(host) = slot.as_ref() {
            return Ok(host.runtime().clone());
        }
    }
    let mut slot = PROCESS_HOST.write().unwrap_or_else(|e| e.into_inner());
    if let Some(host) = slot.as_ref() {
        return Ok(host.runtime().clone());
    }
    let host = SilkHost::default_host()?;
    let runtime = host.runtime().clone();
    *slot = Some(host);
    Ok(runtime)
}

/// §4.1's shutdown for the runtime [`process_host`] kept, in order and bounded:
/// what a window calls as it closes. `None` when no such runtime was built, so
/// calling it twice (a window close and an explicit quit) says nothing the
/// second time.
pub fn shutdown_attached() -> Option<ShutdownReport> {
    let host = {
        let mut slot = PROCESS_HOST.write().unwrap_or_else(|e| e.into_inner());
        slot.take()?
    };
    let report = host.shutdown();
    detach();
    Some(report)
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
        self.runtime
            .shutdown_blocking()
            .expect("SilkHost::shutdown must not run on a current_thread tokio runtime")
    }

    /// [`SilkRuntime::status`] (`silk.runtime.status`), waited for.
    pub fn status(&self) -> Result<RuntimeStatus, Timeout> {
        let runtime = self.runtime.clone();
        let handle = runtime.handle().clone();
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
