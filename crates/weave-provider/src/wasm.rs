// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The WASM provider: components of the `weave:node` world on wasmtime.
//!
//! The path for development and for unreviewed or LLM-written code:
//! sandboxed (a component gets WASI with no files, no network, no
//! environment and no clock beyond what WASI always gives; standard error
//! is its log), hot-reloadable, one core per instance. The host keeps a
//! pool of instances, one per running evaluation.
//!
//! Both revisions bind: a 1.0 component (`describe`, `compute`; arrays it
//! reads as Arrow IPC) and a 1.1 one (also `declarations`, `migrate`,
//! `set-state`, arrays made and read element by element). Which one a
//! component is comes from its imports (`weave:node/types@1.1.0`); a
//! component that is not the revision its manifest entry names is refused
//! with both named.
//!
//! **Limits.** Every call runs under an epoch deadline that checks the
//! host's cancellation every tick, so a cancelled evaluation stops even in
//! a kernel that never asks. [`Limits`] add a time budget, a memory cap
//! and a fuel budget (the conformance lint's). A call a host stops is a
//! [`HostAbort`] in the error's chain, and a memory cap is a denial
//! [`TrackedLimits`] records, so [`classify_error`] names the outcome
//! without reading an error's text: the strings it answers with are the
//! contract's (`contracts/weave-fn/1.0/conformance.json`).

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};
use wasmtime::component::{Component, Linker, Resource, ResourceTable};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder, UpdateDeadline};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};
use weave_array::Array;
use weave_core::declaration::{ControlDecl, Declaration, FORMAT, Meta, PortDecl, StateDecl};
use weave_protocol::{HookKind, Host, UiEffect, Value};

use crate::backend::{Backend, HookOutcome, read_declarations, versioned_copy};
use crate::net::{LookupError, Policy, Use};

/// An array lent to or made by a guest (`weave:node/types.blob`).
pub struct Blob {
    array: Array,
    ipc: OnceLock<Result<Vec<u8>, String>>,
}

impl Blob {
    fn new(array: Array) -> Blob {
        Blob { array, ipc: OnceLock::new() }
    }

    fn ipc(&self) -> Result<&[u8], String> {
        self.ipc.get_or_init(|| ipc_stream(&self.array)).as_deref().map_err(|e| e.clone())
    }
}

/// The array as an Arrow IPC stream of one record batch with one column
/// (`value`), as weave-node 1.0's `blob.read` gives it.
pub fn ipc_stream(array: &Array) -> Result<Vec<u8>, String> {
    use arrow_array::{RecordBatch, make_array};
    use arrow_schema::ffi::FFI_ArrowSchema;
    use arrow_schema::{Field, Schema};
    let (ours_schema, ours_array) = weave_array::ffi::export(array);
    let (ours_schema, ours_array) =
        (std::mem::ManuallyDrop::new(ours_schema), std::mem::ManuallyDrop::new(ours_array));
    // The structs are the C Data Interface's on both sides: move ours into
    // arrow-rs's, which then owns (and releases) them.
    let schema: FFI_ArrowSchema = unsafe {
        std::ptr::read(&*ours_schema as *const weave_array::ffi::FfiSchema as *const FFI_ArrowSchema)
    };
    let ffi: arrow_array::ffi::FFI_ArrowArray = unsafe {
        std::ptr::read(
            &*ours_array as *const weave_array::ffi::FfiArray as *const arrow_array::ffi::FFI_ArrowArray,
        )
    };
    let field = Field::try_from(&schema).map_err(|e| e.to_string())?.with_name("value");
    let data = unsafe { arrow_array::ffi::from_ffi(ffi, &schema) }.map_err(|e| e.to_string())?;
    let column = make_array(data);
    let batch =
        RecordBatch::try_new(Arc::new(Schema::new(vec![field])), vec![column]).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    {
        let mut w =
            arrow_ipc::writer::StreamWriter::try_new(&mut out, &batch.schema()).map_err(|e| e.to_string())?;
        w.write(&batch).map_err(|e| e.to_string())?;
        w.finish().map_err(|e| e.to_string())?;
    }
    Ok(out)
}

mod v10 {
    wasmtime::component::bindgen!({
        path: "../weave-contracts/contracts/weave-node/1.0",
        world: "node",
        imports: { default: trappable },
        with: { "weave:node/types.blob": super::Blob },
    });
}

mod v11 {
    wasmtime::component::bindgen!({
        path: "../weave-contracts/contracts/weave-node/1.1",
        world: "node",
        imports: { default: trappable },
        with: { "weave:node/types.blob": super::Blob },
    });
}

// 2.0's `facts`/`structure` give the generated component calls more
// parameters than clippy likes; the ABI's shape is the contract's, not ours.
#[allow(clippy::too_many_arguments)]
mod v20 {
    wasmtime::component::bindgen!({
        path: "../weave-contracts/contracts/weave-node/2.0",
        world: "node",
        imports: { default: trappable },
        with: { "weave:node/types.blob": super::Blob },
    });
}

/// The host's half of a call, valid while the call runs.
struct CallHost(*mut dyn Host);
// Only set for the duration of a call made on the thread that owns it.
unsafe impl Send for CallHost {}

/// What a component may reach, from its set's granted capabilities. With
/// nothing granted it sees no files, no network and no environment;
/// standard error is its log.
#[derive(Clone, Debug, Default)]
pub struct Sandbox {
    /// Directories it sees: host path, the name it sees it under, writable.
    pub dirs: Vec<(PathBuf, String, bool)>,
    /// Network use: `None` none (every attempt is counted and refused);
    /// `Some` the granted hosts (`*`: any).
    pub net: Option<Vec<String>>,
}

impl Sandbox {
    /// The sandbox *caps* grant: `fs` entries become directories
    /// (`$PROJECT` seen as `/project`, `$PLUGIN_DATA` as `/data`, `$HOME`
    /// as `/home`, other paths as themselves; one that does not exist is
    /// left out), `net` entries are checked host by host ([`crate::net`]).
    pub fn from_capabilities(
        caps: &weave_plugin::Capabilities,
        project: Option<&Path>,
        plugin_data: Option<&Path>,
    ) -> Sandbox {
        Self::from_capabilities_with_home(caps, project, plugin_data, crate::home_dir().as_deref())
    }

    pub(crate) fn from_capabilities_with_home(
        caps: &weave_plugin::Capabilities,
        project: Option<&Path>,
        plugin_data: Option<&Path>,
        home: Option<&Path>,
    ) -> Sandbox {
        let home = home.map(Path::to_path_buf);
        let mut dirs = Vec::new();
        for entry in &caps.fs {
            let (host, guest) = match entry.as_str() {
                "$PROJECT" => (project.map(Path::to_path_buf), "/project".to_string()),
                "$PLUGIN_DATA" => (plugin_data.map(Path::to_path_buf), "/data".to_string()),
                "$HOME" => (home.clone(), "/home".to_string()),
                other => match other.strip_prefix("$HOME/").or_else(|| other.strip_prefix("$HOME\\")) {
                    Some(rel) => {
                        let segments: Vec<&str> = rel.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
                        let host = home.as_ref().map(|h| {
                            let mut p = h.clone();
                            for seg in &segments {
                                p.push(seg);
                            }
                            p
                        });
                        let guest = if segments.is_empty() {
                            "/home".to_string()
                        } else {
                            format!("/home/{}", segments.join("/"))
                        };
                        (host, guest)
                    }
                    None => (Some(PathBuf::from(other)), other.to_string()),
                },
            };
            if let Some(h) = host.filter(|h| h.is_dir()) {
                dirs.push((h, guest, true));
            }
        }
        let net = (!caps.net.is_empty()).then(|| caps.net.iter().cloned().collect());
        Sandbox { dirs, net }
    }

    fn wasi(&self, attempts: Arc<std::sync::atomic::AtomicUsize>) -> Result<(WasiCtx, Arc<Policy>), String> {
        let mut b = WasiCtxBuilder::new();
        b.inherit_stderr();
        for (host, guest, write) in &self.dirs {
            let perms =
                if *write { wasmtime_wasi::FsPerms::ReadWrite } else { wasmtime_wasi::FsPerms::ReadOnly };
            b.preopened_dir(host, guest, perms).map_err(|e| format!("{}: {e:#}", host.display()))?;
        }
        // Entries that do not read grant nothing (the manifest lint reports
        // them, WL322).
        let (policy, _) = Policy::new(self.net.as_deref().unwrap_or_default(), attempts);
        let policy = Arc::new(policy);
        // Name lookups are Weave's own (`lookup` below); wasmtime's stays off.
        b.allow_ip_name_lookup(false);
        b.allow_tcp(true);
        b.allow_udp(true);
        let check = policy.clone();
        b.socket_addr_check(move |addr, how| {
            use wasmtime_wasi::sockets::SocketAddrUse as U;
            let how = match how {
                U::TcpBind | U::UdpBind => Use::Bind,
                U::TcpListen | U::TcpAccept => Use::Listen,
                U::TcpConnect => Use::Connect,
                U::UdpSend | U::UdpReceive => Use::Send,
            };
            let ok = check.allows(&addr, how);
            Box::pin(async move { ok })
        });
        Ok((b.build(), policy))
    }
}

/// WASI's `ip-name-lookup`, answered by the component's [`Policy`]: a name
/// no `net` entry grants is refused, and a granted name's addresses become
/// reachable.
mod lookup {
    wasmtime::component::bindgen!({
        path: "wit/wasi-lookup",
        world: "lookup",
        imports: { default: trappable },
        with: {
            "wasi:io": wasmtime_wasi::p2::bindings::io,
            "wasi:sockets/network": wasmtime_wasi::p2::bindings::sockets::network,
            "wasi:sockets/ip-name-lookup.resolve-address-stream": super::Addresses,
        },
        require_store_data_send: true,
    });
}

/// The answer to one lookup, read address by address.
pub struct Addresses(std::vec::IntoIter<std::net::IpAddr>);

#[wasmtime_wasi::async_trait]
impl wasmtime_wasi::p2::Pollable for Addresses {
    async fn ready(&mut self) {}
}

use lookup::wasi::sockets::ip_name_lookup as ipnl;
use wasmtime_wasi::p2::bindings::sockets::network::{ErrorCode, IpAddress, Network};

impl ipnl::Host for GuestState {
    fn resolve_addresses(
        &mut self,
        network: Resource<Network>,
        name: String,
    ) -> R<Result<Resource<Addresses>, ErrorCode>> {
        self.table.get(&network)?;
        let answer = match self.net.resolve(&name) {
            Ok(addrs) => Ok(self.table.push(Addresses(addrs.into_iter()))?),
            Err(LookupError::Denied) => Err(ErrorCode::AccessDenied),
            Err(LookupError::Invalid) => Err(ErrorCode::InvalidArgument),
            Err(LookupError::Unresolvable) => Err(ErrorCode::NameUnresolvable),
        };
        Ok(answer)
    }
}

impl ipnl::HostResolveAddressStream for GuestState {
    fn resolve_next_address(
        &mut self,
        stream: Resource<Addresses>,
    ) -> R<Result<Option<IpAddress>, ErrorCode>> {
        Ok(Ok(self.table.get_mut(&stream)?.0.next().map(Into::into)))
    }

    fn subscribe(&mut self, stream: Resource<Addresses>) -> R<Resource<wasmtime_wasi::p2::DynPollable>> {
        wasmtime_wasi::p2::subscribe(&mut self.table, stream)
    }

    fn drop(&mut self, stream: Resource<Addresses>) -> R<()> {
        self.table.delete(stream)?;
        Ok(())
    }
}

/// What a host itself stops a call for: a typed cause in the error's
/// chain, so [`classify_error`] reads it with a downcast and never with a
/// string match on the trap's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HostAbort {
    /// The caller raised the call's cancel flag.
    Cancelled,
    /// The call outlived its wall-clock budget.
    TimeBudgetExceeded,
}

impl fmt::Display for HostAbort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            HostAbort::Cancelled => CANCELLED,
            HostAbort::TimeBudgetExceeded => TIME_BUDGET_EXCEEDED,
        })
    }
}

impl std::error::Error for HostAbort {}

/// The outcome texts `weave-fn 1.0`'s `conformance.json` holds both hosts
/// to; a call's cancellation and time budget stop it, a memory cap and a
/// fuel budget run out.
pub(crate) const CANCELLED: &str = "cancelled";
pub(crate) const TIME_BUDGET_EXCEEDED: &str = "time budget exceeded";
pub(crate) const MEMORY_BUDGET_EXCEEDED: &str = "memory budget exceeded";
pub(crate) const FUEL_BUDGET_EXCEEDED: &str = "fuel budget exceeded";

/// A store's resource limiter: [`StoreLimits`], plus whether linear memory
/// was refused since the last [`TrackedLimits::reset`].
///
/// The record is what makes a memory stop name itself. With
/// `trap_on_grow_failure` a denied growth traps, but the trap is whatever
/// the guest got up to when its allocation failed (an allocator aborting
/// is a bare `unreachable`), and without the flag `memory.grow` merely
/// answers -1. Neither text says "the budget"; this flag does.
#[derive(Debug)]
pub(crate) struct TrackedLimits {
    inner: StoreLimits,
    memory_exceeded: Arc<AtomicBool>,
}

impl TrackedLimits {
    /// A limiter of *memory* bytes per instance, with nothing refused yet.
    pub(crate) fn new(memory: usize) -> TrackedLimits {
        TrackedLimits {
            inner: StoreLimitsBuilder::new().memory_size(memory).trap_on_grow_failure(true).build(),
            memory_exceeded: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Whether linear memory was refused since the last
    /// [`TrackedLimits::reset`].
    pub(crate) fn memory_exceeded(&self) -> bool {
        self.memory_exceeded.load(Ordering::Relaxed)
    }

    /// Start a call: a reused instance carries no denial from the last one.
    pub(crate) fn reset(&self) {
        self.memory_exceeded.store(false, Ordering::Relaxed);
    }

    fn refuse(&mut self) {
        self.memory_exceeded.store(true, Ordering::Relaxed);
    }
}

impl wasmtime::ResourceLimiter for TrackedLimits {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        match self.inner.memory_growing(current, desired, maximum) {
            Ok(true) => Ok(true),
            Ok(false) => {
                self.refuse();
                Ok(false)
            }
            Err(e) => {
                self.refuse();
                Err(e)
            }
        }
    }

    fn memory_grow_failed(&mut self, error: wasmtime::Error) -> wasmtime::Result<()> {
        self.inner.memory_grow_failed(error)
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.inner.table_growing(current, desired, maximum)
    }

    fn table_grow_failed(&mut self, error: wasmtime::Error) -> wasmtime::Result<()> {
        self.inner.table_grow_failed(error)
    }

    fn instances(&self) -> usize {
        wasmtime::ResourceLimiter::instances(&self.inner)
    }

    fn tables(&self) -> usize {
        wasmtime::ResourceLimiter::tables(&self.inner)
    }

    fn memories(&self) -> usize {
        wasmtime::ResourceLimiter::memories(&self.inner)
    }
}

/// Why a call failed, as the contract names it: the host's own reason first
/// (a [`HostAbort`] anywhere in the chain), then the guest's trap.
///
/// A refused `memory.grow` is not on its own enough to call a call a memory
/// stop (`F1`): a guest may take the -1, fall back to a smaller buffer, and
/// trap later for a reason of its own (fuel, its own `unreachable`). The trap
/// decides, and the refusal only colours what it says -- but on the two traps
/// an allocation failure really does produce (fuel is a budget of Weave's and
/// wins; an allocator's `unreachable` after `trap_on_grow_failure` is the
/// memory cap) and on whatever is not a trap at all, where the refusal is the
/// only cause there is.
///
/// The `unreachable` case stays ambiguous, and cannot be made exact here: a
/// Rust guest's panic compiles to `unreachable` too, so a guest that recovered
/// from a refused growth and later panicked is still reported as a memory stop.
/// Wasmtime sees one instruction either way; telling the two apart needs the
/// guest's own panic hook, and a guest may be written in any language (`P14`).
pub(crate) fn classify_error(e: &wasmtime::Error, memory_exceeded: bool) -> String {
    for cause in e.chain() {
        match cause.downcast_ref::<HostAbort>() {
            Some(HostAbort::Cancelled) => return CANCELLED.to_string(),
            Some(HostAbort::TimeBudgetExceeded) => return TIME_BUDGET_EXCEEDED.to_string(),
            None => {}
        }
    }
    // The guest's trap, which a component call may wrap in contexts. A
    // refused growth leaves no trap of its own (wasmtime reports the
    // limiter's refusal as an error), which is why the flag is read at all.
    let Some(trap) = e.chain().find_map(|c| c.downcast_ref::<wasmtime::Trap>()) else {
        return if memory_exceeded {
            MEMORY_BUDGET_EXCEEDED.to_string()
        } else {
            format!("the component trapped: {e:#}")
        };
    };
    match trap {
        // A budget of Weave's: the trap the call really ended on.
        wasmtime::Trap::OutOfFuel => FUEL_BUDGET_EXCEEDED.to_string(),
        // What an allocator does when its growth was refused -- and what a
        // Rust panic compiles to as well: Wasmtime sees one `unreachable`
        // either way, so a guest that recovered from a refusal and later
        // panicked is reported as a memory stop too (see the doc above).
        wasmtime::Trap::UnreachableCodeReached if memory_exceeded => MEMORY_BUDGET_EXCEEDED.to_string(),
        // Any other trap is the component's own doing, whatever the cap
        // refused earlier in the call.
        other if memory_exceeded => {
            format!("the component trapped: {other} (memory growth was refused earlier in this call)")
        }
        other => format!("the component trapped: {other}"),
    }
}

/// One instance's store data.
pub struct GuestState {
    table: ResourceTable,
    wasi: WasiCtx,
    limits: TrackedLimits,
    host: Option<CallHost>,
    net: Arc<Policy>,
}

impl GuestState {
    fn host(&mut self) -> Option<&mut dyn Host> {
        self.host.as_mut().map(|h| unsafe { &mut *h.0 })
    }

    /// The store data of an instance in *sandbox* with *memory* bytes of
    /// linear memory, and no host (a function component's,
    /// [`crate::function`]). Refused network uses count in *attempts*.
    pub(crate) fn sandboxed(
        sandbox: &Sandbox,
        memory: usize,
        attempts: Arc<std::sync::atomic::AtomicUsize>,
    ) -> Result<GuestState, String> {
        let (wasi, net) = sandbox.wasi(attempts)?;
        Ok(GuestState {
            table: ResourceTable::new(),
            wasi,
            limits: TrackedLimits::new(memory),
            host: None,
            net,
        })
    }

    pub(crate) fn store_limits(&mut self) -> &mut TrackedLimits {
        &mut self.limits
    }

    /// Whether this instance's last call was refused linear memory.
    pub(crate) fn memory_exceeded(&self) -> bool {
        self.limits.memory_exceeded()
    }
}

/// A linker with WASI 0.2 and Weave's own name lookup (the `net` grant,
/// by host name): what every component links against before its world.
pub(crate) fn wasi_linker(engine: &Engine) -> Result<Linker<GuestState>, String> {
    let mut linker: Linker<GuestState> = Linker::new(engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker).map_err(|e| format!("{e:#}"))?;
    linker.allow_shadowing(true);
    ipnl::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)
        .map_err(|e| format!("{e:#}"))?;
    linker.allow_shadowing(false);
    Ok(linker)
}

impl WasiView for GuestState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

type R<T> = wasmtime::Result<T>;

fn blob_read(b: &Blob, offset: u64, len: u64, bytes: &[u8]) -> Vec<u8> {
    let _ = b;
    let start = (offset as usize).min(bytes.len());
    let end = start.saturating_add(len as usize).min(bytes.len());
    bytes[start..end].to_vec()
}

impl v10::weave::node::types::Host for GuestState {}

impl v10::weave::node::types::HostBlob for GuestState {
    fn len(&mut self, b: Resource<Blob>) -> R<u64> {
        let blob = self.table.get(&b)?;
        Ok(blob.ipc().map_err(wasmtime::Error::msg)?.len() as u64)
    }
    fn read(&mut self, b: Resource<Blob>, offset: u64, len: u64) -> R<Vec<u8>> {
        let blob = self.table.get(&b)?;
        let bytes = blob.ipc().map_err(wasmtime::Error::msg)?;
        Ok(blob_read(blob, offset, len, bytes))
    }
    fn drop(&mut self, b: Resource<Blob>) -> R<()> {
        self.table.delete(b)?;
        Ok(())
    }
}

impl v10::weave::node::host::Host for GuestState {
    fn status(&mut self, text: String) -> R<()> {
        if let Some(h) = self.host() {
            h.status(&text);
        }
        Ok(())
    }
    fn progress(&mut self, done: f32) -> R<()> {
        if let Some(h) = self.host() {
            h.progress(done);
        }
        Ok(())
    }
    fn cancelled(&mut self) -> R<bool> {
        Ok(self.host().map(|h| h.cancelled()).unwrap_or(false))
    }
}

impl v11::weave::node::types::Host for GuestState {}

impl v11::weave::node::types::HostBlob for GuestState {
    fn new(&mut self, dtype: String, shape: Vec<u64>, values: Vec<u8>) -> R<Resource<Blob>> {
        let d = weave_array::DType::from_name(&dtype)
            .ok_or_else(|| wasmtime::Error::msg(format!("{dtype:?} is not a dtype")))?;
        let shape: Vec<usize> = shape.into_iter().map(|n| n as usize).collect();
        let array = Array::new(d, shape, Arc::new(weave_array::Buffer::copy_of(&values)), 0)
            .map_err(|e| wasmtime::Error::msg(e.0))?;
        Ok(self.table.push(Blob::new(array))?)
    }
    fn len(&mut self, b: Resource<Blob>) -> R<u64> {
        v10::weave::node::types::HostBlob::len(self, b)
    }
    fn read(&mut self, b: Resource<Blob>, offset: u64, len: u64) -> R<Vec<u8>> {
        v10::weave::node::types::HostBlob::read(self, b, offset, len)
    }
    fn dtype(&mut self, b: Resource<Blob>) -> R<String> {
        Ok(self.table.get(&b)?.array.dtype().name().to_string())
    }
    fn shape(&mut self, b: Resource<Blob>) -> R<Vec<u64>> {
        Ok(self.table.get(&b)?.array.shape().iter().map(|n| *n as u64).collect())
    }
    fn read_values(&mut self, b: Resource<Blob>, offset: u64, len: u64) -> R<Vec<u8>> {
        let blob = self.table.get(&b)?;
        Ok(blob_read(blob, offset, len, blob.array.bytes()))
    }
    fn drop(&mut self, b: Resource<Blob>) -> R<()> {
        self.table.delete(b)?;
        Ok(())
    }
}

impl v11::weave::node::host::Host for GuestState {
    fn status(&mut self, text: String) -> R<()> {
        v10::weave::node::host::Host::status(self, text)
    }
    fn progress(&mut self, done: f32) -> R<()> {
        v10::weave::node::host::Host::progress(self, done)
    }
    fn cancelled(&mut self) -> R<bool> {
        v10::weave::node::host::Host::cancelled(self)
    }
    fn set_state(&mut self, state: String) -> R<()> {
        if let Some(h) = self.host() {
            h.set_state(&state);
        }
        Ok(())
    }
}

impl v20::weave::node::types::Host for GuestState {}

impl v20::weave::node::types::HostBlob for GuestState {
    fn new(&mut self, dtype: String, shape: Vec<u64>, values: Vec<u8>) -> R<Resource<Blob>> {
        v11::weave::node::types::HostBlob::new(self, dtype, shape, values)
    }
    fn len(&mut self, b: Resource<Blob>) -> R<u64> {
        v10::weave::node::types::HostBlob::len(self, b)
    }
    fn read(&mut self, b: Resource<Blob>, offset: u64, len: u64) -> R<Vec<u8>> {
        v10::weave::node::types::HostBlob::read(self, b, offset, len)
    }
    fn dtype(&mut self, b: Resource<Blob>) -> R<String> {
        v11::weave::node::types::HostBlob::dtype(self, b)
    }
    fn shape(&mut self, b: Resource<Blob>) -> R<Vec<u64>> {
        v11::weave::node::types::HostBlob::shape(self, b)
    }
    fn read_values(&mut self, b: Resource<Blob>, offset: u64, len: u64) -> R<Vec<u8>> {
        v11::weave::node::types::HostBlob::read_values(self, b, offset, len)
    }
    fn drop(&mut self, b: Resource<Blob>) -> R<()> {
        v10::weave::node::types::HostBlob::drop(self, b)
    }
}

impl v20::weave::node::host::Host for GuestState {
    fn status(&mut self, text: String) -> R<()> {
        v10::weave::node::host::Host::status(self, text)
    }
    fn progress(&mut self, done: f32) -> R<()> {
        v10::weave::node::host::Host::progress(self, done)
    }
    fn cancelled(&mut self) -> R<bool> {
        v10::weave::node::host::Host::cancelled(self)
    }
    fn set_state(&mut self, state: String) -> R<()> {
        v11::weave::node::host::Host::set_state(self, state)
    }
    fn display(&mut self, name: String, val: v20::weave::node::types::Value) -> R<()> {
        let v = from_wit_13_table(&mut self.table, val).map_err(wasmtime::Error::msg)?;
        if let Some(h) = self.host() {
            h.display(&name, &v);
        }
        Ok(())
    }
    fn progress_labeled(&mut self, done: f32, message: Option<String>) -> R<()> {
        if let Some(h) = self.host() {
            h.progress_labeled(done, message.as_deref().filter(|s| !s.is_empty()));
        }
        Ok(())
    }
    fn stream(&mut self, port: String, val: v20::weave::node::types::Value) -> R<()> {
        let v = from_wit_13_table(&mut self.table, val).map_err(wasmtime::Error::msg)?;
        if let Some(h) = self.host() {
            h.stream(&port, &v);
        }
        Ok(())
    }
    fn pulse(&mut self, port: String) -> R<()> {
        if let Some(h) = self.host() {
            h.pulse(&port);
        }
        Ok(())
    }
}

/// What one call may use (the conformance lint sets them; ordinary loads
/// have no time or fuel budget and a generous memory cap).
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Wall time per call.
    pub time: Option<Duration>,
    /// Linear memory per instance, in bytes.
    pub memory: usize,
    /// Fuel per call (instructions, roughly).
    pub fuel: Option<u64>,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { time: None, memory: 4 << 30, fuel: None }
    }
}

/// How often the epoch advances (and cancellation is looked at).
pub const TICK: Duration = Duration::from_millis(5);

/// Where compiled components are cached, across runs: `$WEAVE_WASM_CACHE_DIR`,
/// else `$XDG_CACHE_HOME/weave/wasmtime`, `~/.cache/weave/wasmtime`,
/// `$LOCALAPPDATA/weave/wasmtime`, or `%USERPROFILE%/.cache/weave/wasmtime`,
/// else the temporary directory's.
pub fn compile_cache_dir() -> PathBuf {
    compile_cache_dir_from(
        std::env::var_os("WEAVE_WASM_CACHE_DIR"),
        std::env::var_os("XDG_CACHE_HOME"),
        std::env::var_os("HOME"),
        std::env::var_os("LOCALAPPDATA"),
        std::env::var_os("USERPROFILE"),
        std::env::temp_dir(),
    )
}

fn compile_cache_dir_from(
    weave_wasm_cache_dir: Option<std::ffi::OsString>,
    xdg_cache_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
    localappdata: Option<std::ffi::OsString>,
    userprofile: Option<std::ffi::OsString>,
    temp_dir: PathBuf,
) -> PathBuf {
    if let Some(d) = weave_wasm_cache_dir.filter(|v| !v.is_empty()) {
        return PathBuf::from(d);
    }
    let base = xdg_cache_home
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.filter(|v| !v.is_empty()).map(|h| PathBuf::from(h).join(".cache")))
        .or_else(|| localappdata.filter(|v| !v.is_empty()).map(PathBuf::from))
        .or_else(|| userprofile.filter(|v| !v.is_empty()).map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or(temp_dir);
    base.join("weave").join("wasmtime")
}

pub(crate) fn engine(fuel: bool) -> &'static Engine {
    static PLAIN: OnceLock<Engine> = OnceLock::new();
    static FUELLED: OnceLock<Engine> = OnceLock::new();
    let cell = if fuel { &FUELLED } else { &PLAIN };
    cell.get_or_init(|| {
        let mut c = Config::new();
        c.wasm_component_model(true);
        c.epoch_interruption(true);
        c.consume_fuel(fuel);
        // Compiled code is cached on disk by the component's bytes, so a
        // component Weave has seen starts without compiling again (a large
        // one -- CPython built by componentize-py -- takes seconds to
        // compile). `WEAVE_WASM_CACHE=0` turns it off.
        if std::env::var("WEAVE_WASM_CACHE").as_deref() != Ok("0") {
            let mut cc = wasmtime::CacheConfig::new();
            cc.with_directory(compile_cache_dir());
            match wasmtime::Cache::new(cc) {
                Ok(cache) => {
                    c.cache(Some(cache));
                }
                Err(e) => {
                    static WARNED: std::sync::Once = std::sync::Once::new();
                    WARNED.call_once(|| eprintln!("weave-provider: wasm compile cache disabled: {e}"));
                }
            }
        }
        let engine = Engine::new(&c).expect("a wasmtime engine");
        let weak = engine.weak();
        std::thread::Builder::new()
            .name("weave-wasm-epoch".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(TICK);
                    match weak.upgrade() {
                        Some(e) => e.increment_epoch(),
                        None => return,
                    }
                }
            })
            .expect("the epoch thread");
        engine
    })
}

enum Pre {
    V10(v10::NodePre<GuestState>),
    V11(v11::NodePre<GuestState>),
    V20(v20::NodePre<GuestState>),
}

enum Bound {
    V10(v10::Node),
    V11(v11::Node),
    V20(v20::Node),
}

struct Instance {
    store: Store<GuestState>,
    bound: Bound,
}

pub struct WasmBackend {
    source: PathBuf,
    sandbox: Sandbox,
    /// Network uses the sandbox refused (the conformance lint reports them).
    pub refused_net: Arc<std::sync::atomic::AtomicUsize>,
    revision: String,
    major: u32,
    minor: u32,
    pre: Pre,
    limits: Limits,
    fuel: bool,
    declarations: Vec<Declaration>,
    resident: Vec<String>,
    idle: Mutex<Vec<Instance>>,
    pinned: Mutex<HashMap<u64, Instance>>,
    /// Instances made (for tests and the lint).
    pub made: std::sync::atomic::AtomicUsize,
}

/// The `weave:node` revision a component imports, if it imports one.
fn imported_version(component: &Component, engine: &Engine) -> Option<(u32, u32)> {
    component.component_type().imports(engine).find_map(|(name, _)| {
        let rest = name.strip_prefix("weave:node/")?;
        let version = rest.split('@').nth(1)?;
        let mut parts = version.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        Some((major, minor))
    })
}

impl WasmBackend {
    pub fn open(path: &Path, revision: &str, sandbox: Sandbox) -> Result<WasmBackend, String> {
        WasmBackend::open_with(path, revision, Limits::default(), sandbox)
    }

    /// Load the component at *path* for contract *revision* under *limits*,
    /// in *sandbox*.
    pub fn open_with(
        path: &Path,
        revision: &str,
        limits: Limits,
        sandbox: Sandbox,
    ) -> Result<WasmBackend, String> {
        let wanted: weave_contracts::ContractRef =
            revision.parse().map_err(|e: weave_contracts::Refused| e.message)?;
        let copy = versioned_copy(path)?;
        let fuel = limits.fuel.is_some();
        let engine = engine(fuel);
        let component =
            Component::from_file(engine, &copy).map_err(|e| format!("{}: {e:#}", path.display()))?;
        match imported_version(&component, engine) {
            Some((major, minor)) if (major, minor) != (wanted.major, wanted.minor) => {
                return Err(format!(
                    "the component is built against weave-node {major}.{minor}; its manifest entry says {revision}"
                ));
            }
            _ => {}
        }
        // Weave answers name lookups itself (the `net` grant, by host name).
        let mut linker = wasi_linker(engine)?;
        let pre = match (wanted.major, wanted.minor) {
            (1, 0) => {
                v10::Node::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)
                    .map_err(|e| format!("{e:#}"))?;
                let ip =
                    linker.instantiate_pre(&component).map_err(|e| format!("{}: {e:#}", path.display()))?;
                Pre::V10(
                    v10::NodePre::new(ip)
                        .map_err(|e| format!("the component is not a weave-node 1.0 node: {e:#}"))?,
                )
            }
            (1, 1) => {
                v11::Node::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)
                    .map_err(|e| format!("{e:#}"))?;
                let ip =
                    linker.instantiate_pre(&component).map_err(|e| format!("{}: {e:#}", path.display()))?;
                Pre::V11(
                    v11::NodePre::new(ip)
                        .map_err(|e| format!("the component is not a weave-node 1.1 node: {e:#}"))?,
                )
            }
            (2, 0) => {
                v20::Node::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)
                    .map_err(|e| format!("{e:#}"))?;
                let ip =
                    linker.instantiate_pre(&component).map_err(|e| format!("{}: {e:#}", path.display()))?;
                Pre::V20(
                    v20::NodePre::new(ip)
                        .map_err(|e| format!("the component is not a weave-node 2.0 node: {e:#}"))?,
                )
            }
            (major, minor) => {
                return Err(format!(
                    "this Weave binds weave-node 1.0, 1.1 and 2.0 components, not {major}.{minor}"
                ));
            }
        };
        let mut b = WasmBackend {
            source: path.to_path_buf(),
            sandbox,
            refused_net: Default::default(),
            revision: revision.to_string(),
            major: wanted.major,
            minor: wanted.minor,
            pre,
            limits,
            fuel,
            declarations: Vec::new(),
            resident: Vec::new(),
            idle: Mutex::new(Vec::new()),
            pinned: Mutex::new(HashMap::new()),
            made: Default::default(),
        };
        let mut inst = b.instantiate()?;
        b.declarations = b.read_declarations(&mut inst)?;
        if b.supports_hooks() {
            b.resident = b.declarations.iter().filter(|d| d.resident).map(|d| d.kind.clone()).collect();
        }
        b.idle.lock().unwrap().push(inst);
        Ok(b)
    }

    fn instantiate(&self) -> Result<Instance, String> {
        let (wasi, net) = self.sandbox.wasi(self.refused_net.clone())?;
        let state = GuestState {
            table: ResourceTable::new(),
            wasi,
            limits: TrackedLimits::new(self.limits.memory),
            host: None,
            net,
        };
        let engine = engine(self.fuel);
        let mut store = Store::new(engine, state);
        store.limiter(|s| &mut s.limits);
        store.set_epoch_deadline(u64::MAX / 2);
        if self.fuel {
            store.set_fuel(u64::MAX / 2).map_err(|e| e.to_string())?;
        }
        let bound = match &self.pre {
            Pre::V10(p) => Bound::V10(p.instantiate(&mut store).map_err(|e| format!("instantiate: {e:#}"))?),
            Pre::V11(p) => Bound::V11(p.instantiate(&mut store).map_err(|e| format!("instantiate: {e:#}"))?),
            Pre::V20(p) => Bound::V20(p.instantiate(&mut store).map_err(|e| format!("instantiate: {e:#}"))?),
        };
        self.made.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(Instance { store, bound })
    }

    fn read_declarations(&self, inst: &mut Instance) -> Result<Vec<Declaration>, String> {
        match &inst.bound {
            Bound::V20(n) => {
                let text =
                    n.call_declarations(&mut inst.store).map_err(|e| format!("declarations: {e:#}"))?;
                read_declarations(&text, "wasm")
            }
            Bound::V11(n) => {
                let text =
                    n.call_declarations(&mut inst.store).map_err(|e| format!("declarations: {e:#}"))?;
                read_declarations(&text, "wasm")
            }
            Bound::V10(n) => {
                let records = n.call_describe(&mut inst.store).map_err(|e| format!("describe: {e:#}"))?;
                records.into_iter().map(declaration_of_1_0).collect()
            }
        }
    }

    /// Arm the store for one call: deadline, fuel, the host.
    fn arm(&self, store: &mut Store<GuestState>, host: Option<&mut dyn Host>) {
        // The instance is pooled: this call starts with no refusal from the
        // last one.
        store.data_mut().limits.reset();
        let deadline = self.limits.time.map(|t| Instant::now() + t);
        store.epoch_deadline_callback(move |mut ctx| {
            let cancelled = ctx.data_mut().host().map(|h| h.cancelled()).unwrap_or(false);
            if cancelled {
                return Err(wasmtime::Error::new(HostAbort::Cancelled));
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return Err(wasmtime::Error::new(HostAbort::TimeBudgetExceeded));
            }
            Ok(UpdateDeadline::Continue(1))
        });
        store.set_epoch_deadline(1);
        if let Some(f) = self.limits.fuel {
            let _ = store.set_fuel(f);
        }
        store.data_mut().host = host.map(|h| {
            // SAFETY: cleared by `disarm` before `h`'s borrow ends.
            let h: *mut (dyn Host + '_) = h;
            CallHost(unsafe { std::mem::transmute::<*mut (dyn Host + '_), *mut (dyn Host + 'static)>(h) })
        });
    }

    fn disarm(store: &mut Store<GuestState>) {
        store.data_mut().host = None;
        store.set_epoch_deadline(u64::MAX / 2);
    }

    fn take(&self) -> Result<Instance, String> {
        if let Some(i) = self.idle.lock().unwrap().pop() {
            return Ok(i);
        }
        self.instantiate()
    }

    /// Instances kept idle.
    pub fn idle(&self) -> usize {
        self.idle.lock().unwrap().len()
    }

    /// Fuel left in the last instance used (a conformance run's measure).
    pub fn fuel_used(&self, budget: u64) -> Option<u64> {
        let idle = self.idle.lock().unwrap();
        idle.last().and_then(|i| i.store.get_fuel().ok()).map(|left| budget.saturating_sub(left))
    }
}

/// A contract revision's `Value` for one host value. Every revision of
/// `weave:node/types` spells the variant the same way; only the module it
/// is generated in differs, so the conversion is written once per revision
/// by this macro.
macro_rules! wit_value {
    ($name:ident, $module:ident) => {
        fn $name(
            store: &mut Store<GuestState>,
            v: Value,
        ) -> Result<$module::weave::node::types::Value, String> {
            use $module::weave::node::types::Value as W;
            Ok(match v {
                Value::None => W::None,
                Value::Bool(b) => W::Boolean(b),
                Value::Int(i) => W::Int(i),
                Value::Float(f) => W::Float(f),
                Value::Text(s) => W::Text(s),
                Value::Json(j) => W::Json(j.to_string()),
                Value::Array(a) => {
                    W::Array(store.data_mut().table.push(Blob::new(a)).map_err(|e| e.to_string())?)
                }
            })
        }
    };
}

wit_value!(wit_value_10, v10);
wit_value!(wit_value_11, v11);
wit_value!(wit_value_13, v20);

/// The reverse of [`wit_value!`]: one contract revision's `Value` as the
/// host's. The array case is the only thing a revision spells differently —
/// `v10` and `v11` hand back a resource the store's table owns, `v20` gives
/// the caller the table itself — so the macro takes either the store or the
/// table to read it from.
macro_rules! from_wit {
    ($name:ident, $module:ident) => {
        fn $name(
            store: &mut Store<GuestState>,
            v: $module::weave::node::types::Value,
        ) -> Result<Value, String> {
            use $module::weave::node::types::Value as W;
            Ok(match v {
                W::None => Value::None,
                W::Boolean(b) => Value::Bool(b),
                W::Int(i) => Value::Int(i),
                W::Float(f) => Value::Float(f),
                W::Text(s) => Value::Text(s),
                W::Json(s) => Value::Json(
                    serde_json::from_str(&s)
                        .map_err(|e| format!("a JSON output that does not parse: {e}"))?,
                ),
                W::Array(r) => {
                    Value::Array(store.data_mut().table.delete(r).map_err(|e| e.to_string())?.array)
                }
            })
        }
    };
    ($name:ident, $module:ident, table) => {
        fn $name(table: &mut ResourceTable, v: $module::weave::node::types::Value) -> Result<Value, String> {
            use $module::weave::node::types::Value as W;
            Ok(match v {
                W::None => Value::None,
                W::Boolean(b) => Value::Bool(b),
                W::Int(i) => Value::Int(i),
                W::Float(f) => Value::Float(f),
                W::Text(s) => Value::Text(s),
                W::Json(s) => Value::Json(
                    serde_json::from_str(&s)
                        .map_err(|e| format!("a JSON output that does not parse: {e}"))?,
                ),
                W::Array(r) => Value::Array(table.delete(r).map_err(|e| e.to_string())?.array),
            })
        }
    };
}

from_wit!(from_wit_10, v10);
from_wit!(from_wit_11, v11);
from_wit!(from_wit_13_table, v20, table);

fn from_wit_13(store: &mut Store<GuestState>, v: v20::weave::node::types::Value) -> Result<Value, String> {
    from_wit_13_table(&mut store.data_mut().table, v)
}

fn from_wit_outcome(
    store: &mut Store<GuestState>,
    o: v20::weave::node::types::HookOutcome,
) -> Result<HookOutcome, String> {
    use v20::weave::node::types::UiEffect as W;
    let mut effects = Vec::with_capacity(o.effects.len());
    for eff in o.effects {
        let mapped = match eff {
            W::Execute => UiEffect::Execute,
            W::Display((n, v)) => UiEffect::Display(n, from_wit_13(store, v)?),
            W::Set((n, v)) => UiEffect::Set(n, from_wit_13(store, v)?),
            W::Enabled((n, b)) => UiEffect::Enabled(n, b),
            W::Label((n, t)) => UiEffect::Label(n, t),
            W::Busy(b) => UiEffect::Busy(b),
            W::Pulse((p, v)) => UiEffect::Pulse(p, from_wit_13(store, v)?),
        };
        effects.push(mapped);
    }
    Ok(HookOutcome { effects, state: o.state })
}

/// A 1.0 `describe` record as a declaration: its ports, its control
/// schema, its state api and capabilities.
fn declaration_of_1_0(d: v10::weave::node::types::Declaration) -> Result<Declaration, String> {
    let controls: Vec<ControlDecl> = if d.params_schema.trim().is_empty() {
        Vec::new()
    } else {
        serde_json::from_str(&d.params_schema).map_err(|e| format!("{}: params-schema: {e}", d.kind))?
    };
    let port = |p: &v10::weave::node::types::Port| PortDecl {
        name: p.name.clone(),
        datatype: p.datatype.clone(),
        required: Some(p.required),
        ..Default::default()
    };
    let mut decl = Declaration {
        format: FORMAT.into(),
        kind: d.kind.clone(),
        module: d.kind.clone(),
        language: "wasm".into(),
        provider: "wasm".into(),
        meta: Meta { name: Some(d.kind.clone()), version: Some(json!(d.version)), ..Default::default() },
        execution: "native".into(),
        inputs: d.inputs.iter().map(port).collect(),
        outputs: d.outputs.iter().map(port).collect(),
        controls,
        capabilities: d.capabilities.clone(),
        state: StateDecl { api: d.state_api as i64, signature: String::new() },
        ..Default::default()
    };
    decl.state.signature = decl.signature();
    Ok(decl)
}

impl WasmBackend {
    /// The minor revision bound (0, 1, or 3).
    pub fn minor(&self) -> u32 {
        self.minor
    }

    pub fn is_resident(&self, kind: &str) -> bool {
        self.resident.iter().any(|k| k == kind)
    }

    fn with_instance<T>(
        &self,
        instance: Option<u64>,
        kind: &str,
        host: Option<&mut dyn Host>,
        f: impl FnOnce(&mut Instance) -> Result<Result<T, String>, wasmtime::Error>,
    ) -> Result<T, String> {
        let pinned_id = if self.supports_hooks() && self.is_resident(kind) {
            instance.filter(|&id| id != 0)
        } else {
            None
        };
        let mut inst = match pinned_id {
            Some(id) => match self.pinned.lock().unwrap().remove(&id) {
                Some(inst) => inst,
                None => self.take()?,
            },
            None => self.take()?,
        };
        self.arm(&mut inst.store, host);
        let result = f(&mut inst);
        Self::disarm(&mut inst.store);
        match result {
            Ok(r) => {
                if let Some(id) = pinned_id {
                    self.pinned.lock().unwrap().insert(id, inst);
                } else {
                    self.idle.lock().unwrap().push(inst);
                }
                r
            }
            // A trap leaves the instance in an unknown state: it is not reused.
            Err(trap) => Err(classify_error(&trap, inst.store.data().memory_exceeded())),
        }
    }
}

impl Drop for WasmBackend {
    fn drop(&mut self) {
        let pinned = std::mem::take(&mut *self.pinned.lock().unwrap_or_else(|e| e.into_inner()));
        for (id, mut inst) in pinned {
            if let Bound::V20(n) = &inst.bound {
                self.arm(&mut inst.store, None);
                let _ = n.call_release_instance(&mut inst.store, id);
                Self::disarm(&mut inst.store);
            }
        }
    }
}

impl Backend for WasmBackend {
    fn describe(&self) -> String {
        format!("component {} ({})", self.source.display(), self.revision)
    }

    fn revision(&self) -> &str {
        &self.revision
    }

    fn declarations(&self) -> &[Declaration] {
        &self.declarations
    }

    fn compute(
        &self,
        kind: &str,
        inputs: Vec<(String, Value)>,
        params: serde_json::Map<String, Json>,
        state: Option<String>,
        host: &mut dyn Host,
    ) -> Result<Vec<(String, Value)>, String> {
        let params = Json::Object(params).to_string();
        self.with_instance(None, kind, Some(host), |inst| {
            let store = &mut inst.store;
            Ok(match &inst.bound {
                Bound::V20(n) => {
                    let mut ins = Vec::with_capacity(inputs.len());
                    for (name, v) in inputs {
                        ins.push((name, wit_value_13(store, v).map_err(wasmtime::Error::msg)?));
                    }
                    match n.call_compute(&mut *store, kind, &ins, &params, state.as_deref())? {
                        Ok(outs) => {
                            let mut out = Vec::with_capacity(outs.len());
                            for (name, v) in outs {
                                out.push((name, from_wit_13(store, v).map_err(wasmtime::Error::msg)?));
                            }
                            Ok(out)
                        }
                        Err(message) => Err(message),
                    }
                }
                Bound::V11(n) => {
                    let mut ins = Vec::with_capacity(inputs.len());
                    for (name, v) in inputs {
                        ins.push((name, wit_value_11(store, v).map_err(wasmtime::Error::msg)?));
                    }
                    match n.call_compute(&mut *store, kind, &ins, &params, state.as_deref())? {
                        Ok(outs) => {
                            let mut out = Vec::with_capacity(outs.len());
                            for (name, v) in outs {
                                out.push((name, from_wit_11(store, v).map_err(wasmtime::Error::msg)?));
                            }
                            Ok(out)
                        }
                        Err(message) => Err(message),
                    }
                }
                Bound::V10(n) => {
                    let mut ins = Vec::with_capacity(inputs.len());
                    for (name, v) in inputs {
                        ins.push((name, wit_value_10(store, v).map_err(wasmtime::Error::msg)?));
                    }
                    match n.call_compute(&mut *store, kind, &ins, &params, state.as_deref())? {
                        Ok(outs) => {
                            let mut out = Vec::with_capacity(outs.len());
                            for (name, v) in outs {
                                out.push((name, from_wit_10(store, v).map_err(wasmtime::Error::msg)?));
                            }
                            Ok(out)
                        }
                        Err(message) => Err(message),
                    }
                }
            })
        })
    }

    fn compute_for(
        &self,
        instance: u64,
        kind: &str,
        inputs: Vec<(String, Value)>,
        params: serde_json::Map<String, Json>,
        state: Option<String>,
        host: &mut dyn Host,
    ) -> Result<Vec<(String, Value)>, String> {
        if !self.supports_hooks() || !self.is_resident(kind) || instance == 0 {
            return self.compute(kind, inputs, params, state, host);
        }
        let params = Json::Object(params).to_string();
        self.with_instance(Some(instance), kind, Some(host), |inst| {
            let store = &mut inst.store;
            let Bound::V20(n) = &inst.bound else {
                return Ok(Err("not a weave-node 2.0 component".into()));
            };
            let mut ins = Vec::with_capacity(inputs.len());
            for (name, v) in inputs {
                ins.push((name, wit_value_13(store, v).map_err(wasmtime::Error::msg)?));
            }
            Ok(
                match n.call_compute_instance(&mut *store, instance, kind, &ins, &params, state.as_deref())? {
                    Ok(outs) => {
                        let mut out = Vec::with_capacity(outs.len());
                        for (name, v) in outs {
                            out.push((name, from_wit_13(store, v).map_err(wasmtime::Error::msg)?));
                        }
                        Ok(out)
                    }
                    Err(message) => Err(message),
                },
            )
        })
    }

    fn release(&self, instance: u64) {
        if instance == 0 {
            return;
        }
        let Some(mut inst) = self.pinned.lock().unwrap_or_else(|e| e.into_inner()).remove(&instance) else {
            return;
        };
        if let Bound::V20(n) = &inst.bound {
            self.arm(&mut inst.store, None);
            let ok = n.call_release_instance(&mut inst.store, instance).is_ok();
            Self::disarm(&mut inst.store);
            if ok {
                self.idle.lock().unwrap().push(inst);
            }
        }
    }

    fn supports_hooks(&self) -> bool {
        self.major > 1 || (self.major == 1 && self.minor >= 3)
    }

    fn facts(&self, kind: &str, values: Vec<(String, Value)>, state: Option<String>) -> Result<Json, String> {
        if !self.supports_hooks() {
            return Err(format!("{kind} ({}) does not support facts", self.revision));
        }
        let text = self.with_instance(None, kind, None, |inst| {
            let store = &mut inst.store;
            let Bound::V20(n) = &inst.bound else {
                return Ok(Err("not a weave-node 2.0 component".into()));
            };
            let mut vals = Vec::with_capacity(values.len());
            for (name, v) in values {
                vals.push((name, wit_value_13(store, v).map_err(wasmtime::Error::msg)?));
            }
            n.call_facts(&mut *store, kind, &vals, state.as_deref())
        })?;
        serde_json::from_str(&text).map_err(|e| format!("facts JSON: {e}"))
    }

    fn structure(&self, kind: &str, facts: &Json, state: Option<String>) -> Result<Json, String> {
        if !self.supports_hooks() {
            return Err(format!("{kind} ({}) does not support structure", self.revision));
        }
        let facts_str = facts.to_string();
        let text = self.with_instance(None, kind, None, |inst| {
            let store = &mut inst.store;
            let Bound::V20(n) = &inst.bound else {
                return Ok(Err("not a weave-node 2.0 component".into()));
            };
            n.call_structure(&mut *store, kind, &facts_str, state.as_deref())
        })?;
        serde_json::from_str(&text).map_err(|e| format!("structure JSON: {e}"))
    }

    fn on_hook(
        &self,
        kind: &str,
        instance: Option<u64>,
        hook: HookKind<'_>,
        params: serde_json::Map<String, Json>,
        cached: Vec<(String, Value)>,
        state: Option<String>,
    ) -> Result<HookOutcome, String> {
        if !self.supports_hooks() {
            return Err(format!("{kind} ({}) does not support {}", self.revision(), hook.op()));
        }
        let params = Json::Object(params).to_string();
        self.with_instance(instance, kind, None, |inst| {
            let store = &mut inst.store;
            let Bound::V20(n) = &inst.bound else {
                return Ok(Err("not a weave-node 2.0 component".into()));
            };
            let mut c_vals = Vec::with_capacity(cached.len());
            for (name, v) in cached {
                c_vals.push((name, wit_value_13(store, v).map_err(wasmtime::Error::msg)?));
            }
            let call = match hook {
                HookKind::Action(action) => {
                    n.call_on_action(&mut *store, kind, instance, action, &params, &c_vals, state.as_deref())
                }
                HookKind::Finished => {
                    n.call_on_finished(&mut *store, kind, instance, &params, &c_vals, state.as_deref())
                }
            };
            Ok(match call? {
                Ok(outcome) => from_wit_outcome(store, outcome),
                Err(message) => Err(message),
            })
        })
    }

    fn migrate(&self, kind: &str, from: u32, state: &str) -> Result<String, String> {
        let mut inst = self.take()?;
        let r = match &inst.bound {
            Bound::V20(n) => {
                self.arm(&mut inst.store, None);
                let r = n.call_migrate(&mut inst.store, kind, from, state);
                Self::disarm(&mut inst.store);
                match r {
                    Ok(r) => r,
                    Err(trap) => return Err(classify_error(&trap, inst.store.data().memory_exceeded())),
                }
            }
            Bound::V11(n) => {
                self.arm(&mut inst.store, None);
                let r = n.call_migrate(&mut inst.store, kind, from, state);
                Self::disarm(&mut inst.store);
                match r {
                    Ok(r) => r,
                    Err(trap) => return Err(classify_error(&trap, inst.store.data().memory_exceeded())),
                }
            }
            Bound::V10(_) => {
                let api = self.declarations.iter().find(|d| d.kind == kind).map(|d| d.state.api as u32);
                if api == Some(from) {
                    Ok(state.to_string())
                } else {
                    Err(format!("a weave-node 1.0 component cannot migrate state (from api {from})"))
                }
            }
        };
        self.idle.lock().unwrap().push(inst);
        r
    }

    fn threads(&self) -> usize {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::time::SystemTime;

    #[test]
    fn sandbox_from_capabilities_with_home_expands_existing_dirs_and_skips_missing() {
        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_nanos();
        let home =
            std::env::temp_dir().join(format!("weave-wasm-sandbox-home-{}-{}", std::process::id(), nanos));
        let sub = home.join("sub");
        std::fs::create_dir_all(&sub).expect("create temp home/sub");

        let caps = weave_plugin::Capabilities {
            fs: ["$HOME".to_string(), "$HOME/sub".to_string(), "$HOME/missing".to_string()]
                .into_iter()
                .collect(),
            ..Default::default()
        };

        let sb = Sandbox::from_capabilities_with_home(&caps, None, None, Some(&home));
        assert_eq!(
            sb.dirs,
            vec![(home.clone(), "/home".to_string(), true), (sub.clone(), "/home/sub".to_string(), true),]
        );

        let nested = home.join("nested").join("dir");
        std::fs::create_dir_all(&nested).expect("create temp home/nested/dir");
        let caps_backslash = weave_plugin::Capabilities {
            fs: [r"$HOME\sub".to_string(), r"$HOME\nested\dir".to_string(), "$HOME2".to_string()]
                .into_iter()
                .collect(),
            ..Default::default()
        };
        let sb_backslash = Sandbox::from_capabilities_with_home(&caps_backslash, None, None, Some(&home));
        assert_eq!(
            sb_backslash.dirs,
            vec![(nested, "/home/nested/dir".to_string(), true), (sub, "/home/sub".to_string(), true),]
        );

        let sb_none = Sandbox::from_capabilities_with_home(&caps, None, None, None);
        assert!(sb_none.dirs.is_empty());

        let missing_home = home.join("nonexistent");
        let sb_missing = Sandbox::from_capabilities_with_home(&caps, None, None, Some(&missing_home));
        assert!(sb_missing.dirs.is_empty());

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn home_dir_from_uses_userprofile_when_home_unset_or_empty() {
        assert_eq!(
            crate::home_dir_from(None, Some(OsString::from(r"C:\Users\Alice"))),
            Some(PathBuf::from(r"C:\Users\Alice"))
        );
        assert_eq!(
            crate::home_dir_from(Some(OsString::from("")), Some(OsString::from(r"C:\Users\Alice"))),
            Some(PathBuf::from(r"C:\Users\Alice"))
        );
        assert_eq!(
            crate::home_dir_from(
                Some(OsString::from("/home/alice")),
                Some(OsString::from(r"C:\Users\Alice"))
            ),
            Some(PathBuf::from("/home/alice"))
        );
    }

    #[test]
    fn compile_cache_dir_from_falls_back_to_localappdata_and_userprofile() {
        let tmp = PathBuf::from(r"C:\Temp");
        assert_eq!(
            compile_cache_dir_from(
                Some(OsString::from(r"D:\custom-cache")),
                Some(OsString::from("/xdg")),
                None,
                None,
                None,
                tmp.clone(),
            ),
            PathBuf::from(r"D:\custom-cache")
        );
        assert_eq!(
            compile_cache_dir_from(
                Some(OsString::from("")),
                None,
                None,
                Some(OsString::from(r"C:\Users\Alice\AppData\Local")),
                Some(OsString::from(r"C:\Users\Alice")),
                tmp.clone(),
            ),
            PathBuf::from(r"C:\Users\Alice\AppData\Local").join("weave").join("wasmtime")
        );
        assert_eq!(
            compile_cache_dir_from(
                None,
                None,
                Some(OsString::from("")),
                None,
                Some(OsString::from(r"C:\Users\Alice")),
                tmp.clone(),
            ),
            PathBuf::from(r"C:\Users\Alice").join(".cache").join("weave").join("wasmtime")
        );
        assert_eq!(
            compile_cache_dir_from(None, None, None, None, None, tmp.clone()),
            tmp.join("weave").join("wasmtime")
        );
    }

    /// An error as a guest's call leaves it: a trap, with no context on it.
    fn trapped(trap: wasmtime::Trap) -> wasmtime::Error {
        wasmtime::Error::new(trap)
    }

    #[test]
    fn a_call_the_host_stopped_names_the_hosts_reason_first() {
        let cancelled = wasmtime::Error::new(HostAbort::Cancelled);
        let outlived = wasmtime::Error::new(HostAbort::TimeBudgetExceeded);
        // Under a memory cap the host's own reason still wins.
        assert_eq!(classify_error(&cancelled, false), CANCELLED);
        assert_eq!(classify_error(&cancelled, true), CANCELLED);
        assert_eq!(classify_error(&outlived, false), TIME_BUDGET_EXCEEDED);
        assert_eq!(classify_error(&outlived, true), TIME_BUDGET_EXCEEDED);
        // Wrapped, as a component call wraps what it was returned.
        let wrapped = cancelled.context("calling add");
        assert_eq!(classify_error(&wrapped, true), CANCELLED);
    }

    #[test]
    fn a_refused_growth_colours_the_trap_that_ended_the_call() {
        // An allocator aborting after its growth was refused: the cap.
        assert_eq!(
            classify_error(&trapped(wasmtime::Trap::UnreachableCodeReached), true),
            MEMORY_BUDGET_EXCEEDED
        );
        // The same trap with no refusal behind it is the component's own.
        assert_eq!(
            classify_error(&trapped(wasmtime::Trap::UnreachableCodeReached), false),
            format!("the component trapped: {}", wasmtime::Trap::UnreachableCodeReached)
        );
        // Fuel is a budget of Weave's: it wins over an earlier recovery, or
        // a guest that handled its refused `memory.grow` and ran on.
        assert_eq!(classify_error(&trapped(wasmtime::Trap::OutOfFuel), false), FUEL_BUDGET_EXCEEDED);
        assert_eq!(classify_error(&trapped(wasmtime::Trap::OutOfFuel), true), FUEL_BUDGET_EXCEEDED);
        // Any other trap says both: the component's own, and what the cap
        // refused earlier in the call.
        let other = wasmtime::Trap::IntegerOverflow;
        assert_eq!(classify_error(&trapped(other), false), format!("the component trapped: {other}"));
        assert_eq!(
            classify_error(&trapped(other), true),
            format!("the component trapped: {other} (memory growth was refused earlier in this call)")
        );
    }

    #[test]
    fn a_failure_that_is_no_trap_is_the_memory_cap_when_it_refused_one() {
        // wasmtime reports the limiter's refusal as an error, not a trap.
        let refused = wasmtime::Error::msg("forcing trap when growing memory to 268435456 bytes");
        assert_eq!(classify_error(&refused, true), MEMORY_BUDGET_EXCEEDED);
        assert!(classify_error(&refused, false).starts_with("the component trapped: "));
        assert!(classify_error(&refused, false).contains("forcing trap when growing memory"));
    }
}
