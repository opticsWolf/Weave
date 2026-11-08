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
//! and a fuel budget (the conformance lint's).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value as Json};
use wasmtime::component::{Component, Linker, Resource, ResourceTable};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder, UpdateDeadline};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};
use weave_array::Array;
use weave_core::declaration::{ControlDecl, Declaration, Meta, PortDecl, StateDecl, FORMAT};
use weave_node::{Host, Value};

use crate::backend::{read_declarations, versioned_copy, Backend};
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
    use arrow_array::{make_array, RecordBatch};
    use arrow_schema::ffi::FFI_ArrowSchema;
    use arrow_schema::{Field, Schema};
    let (ours_schema, ours_array) = weave_array::ffi::export(array);
    let (ours_schema, ours_array) = (std::mem::ManuallyDrop::new(ours_schema), std::mem::ManuallyDrop::new(ours_array));
    // The structs are the C Data Interface's on both sides: move ours into
    // arrow-rs's, which then owns (and releases) them.
    let schema: FFI_ArrowSchema =
        unsafe { std::ptr::read(&*ours_schema as *const weave_array::ffi::FfiSchema as *const FFI_ArrowSchema) };
    let ffi: arrow_array::ffi::FFI_ArrowArray = unsafe {
        std::ptr::read(&*ours_array as *const weave_array::ffi::FfiArray as *const arrow_array::ffi::FFI_ArrowArray)
    };
    let field = Field::try_from(&schema).map_err(|e| e.to_string())?.with_name("value");
    let data = unsafe { arrow_array::ffi::from_ffi(ffi, &schema) }.map_err(|e| e.to_string())?;
    let column = make_array(data);
    let batch = RecordBatch::try_new(Arc::new(Schema::new(vec![field])), vec![column]).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    {
        let mut w = arrow_ipc::writer::StreamWriter::try_new(&mut out, &batch.schema()).map_err(|e| e.to_string())?;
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
    pub fn from_capabilities(caps: &weave_plugin::Capabilities, project: Option<&Path>, plugin_data: Option<&Path>) -> Sandbox {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let mut dirs = Vec::new();
        for entry in &caps.fs {
            let (host, guest) = match entry.as_str() {
                "$PROJECT" => (project.map(Path::to_path_buf), "/project".to_string()),
                "$PLUGIN_DATA" => (plugin_data.map(Path::to_path_buf), "/data".to_string()),
                "$HOME" => (home.clone(), "/home".to_string()),
                other if other.starts_with("$HOME/") => {
                    (home.as_ref().map(|h| h.join(&other[6..])), format!("/home/{}", &other[6..]))
                }
                other => (Some(PathBuf::from(other)), other.to_string()),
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
            let perms = if *write { wasmtime_wasi::FsPerms::ReadWrite } else { wasmtime_wasi::FsPerms::ReadOnly };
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
    fn resolve_addresses(&mut self, network: Resource<Network>, name: String) -> R<Result<Resource<Addresses>, ErrorCode>> {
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
    fn resolve_next_address(&mut self, stream: Resource<Addresses>) -> R<Result<Option<IpAddress>, ErrorCode>> {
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

/// One instance's store data.
pub struct GuestState {
    table: ResourceTable,
    wasi: WasiCtx,
    limits: StoreLimits,
    host: Option<CallHost>,
    net: Arc<Policy>,
}

impl GuestState {
    fn host(&mut self) -> Option<&mut dyn Host> {
        self.host.as_mut().map(|h| unsafe { &mut *h.0 })
    }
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
        let d = weave_array::DType::from_name(&dtype).ok_or_else(|| wasmtime::Error::msg(format!("{dtype:?} is not a dtype")))?;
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
/// else `$XDG_CACHE_HOME/weave/wasmtime` or `~/.cache/weave/wasmtime`, else
/// the temporary directory's.
pub fn compile_cache_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("WEAVE_WASM_CACHE_DIR") {
        return PathBuf::from(d);
    }
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("weave").join("wasmtime")
}

fn engine(fuel: bool) -> &'static Engine {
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
            if let Ok(cache) = wasmtime::Cache::new(cc) {
                c.cache(Some(cache));
            }
        }
        let engine = Engine::new(&c).expect("a wasmtime engine");
        let weak = engine.weak();
        std::thread::Builder::new()
            .name("weave-wasm-epoch".into())
            .spawn(move || loop {
                std::thread::sleep(TICK);
                match weak.upgrade() {
                    Some(e) => e.increment_epoch(),
                    None => return,
                }
            })
            .expect("the epoch thread");
        engine
    })
}

enum Pre {
    V10(v10::NodePre<GuestState>),
    V11(v11::NodePre<GuestState>),
}

enum Bound {
    V10(v10::Node),
    V11(v11::Node),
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
    minor: u32,
    pre: Pre,
    limits: Limits,
    fuel: bool,
    declarations: Vec<Declaration>,
    idle: Mutex<Vec<Instance>>,
    /// Instances made (for tests and the lint).
    pub made: std::sync::atomic::AtomicUsize,
}

/// The `weave:node` revision a component imports, if it imports one.
fn imported_minor(component: &Component, engine: &Engine) -> Option<u32> {
    component.component_type().imports(engine).find_map(|(name, _)| {
        let rest = name.strip_prefix("weave:node/")?;
        let version = rest.split('@').nth(1)?;
        let mut parts = version.split('.');
        let (major, minor) = (parts.next()?, parts.next()?);
        (major == "1").then(|| minor.parse().ok()).flatten()
    })
}

impl WasmBackend {
    pub fn open(path: &Path, revision: &str, sandbox: Sandbox) -> Result<WasmBackend, String> {
        WasmBackend::open_with(path, revision, Limits::default(), sandbox)
    }

    /// Load the component at *path* for contract *revision* under *limits*,
    /// in *sandbox*.
    pub fn open_with(path: &Path, revision: &str, limits: Limits, sandbox: Sandbox) -> Result<WasmBackend, String> {
        let wanted: weave_contracts::ContractRef = revision.parse().map_err(|e: weave_contracts::Refused| e.message)?;
        let copy = versioned_copy(path)?;
        let fuel = limits.fuel.is_some();
        let engine = engine(fuel);
        let component = Component::from_file(engine, &copy).map_err(|e| format!("{}: {e:#}", path.display()))?;
        match imported_minor(&component, engine) {
            Some(m) if m != wanted.minor => {
                return Err(format!("the component is built against weave-node 1.{m}; its manifest entry says {revision}"))
            }
            _ => {}
        }
        let mut linker: Linker<GuestState> = Linker::new(engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker).map_err(|e| format!("{e:#}"))?;
        // Weave answers name lookups itself (the `net` grant, by host name).
        linker.allow_shadowing(true);
        ipnl::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)
            .map_err(|e| format!("{e:#}"))?;
        linker.allow_shadowing(false);
        let pre = match wanted.minor {
            0 => {
                v10::Node::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)
                    .map_err(|e| format!("{e:#}"))?;
                let ip = linker.instantiate_pre(&component).map_err(|e| format!("{}: {e:#}", path.display()))?;
                Pre::V10(v10::NodePre::new(ip).map_err(|e| format!("the component is not a weave-node 1.0 node: {e:#}"))?)
            }
            1 => {
                v11::Node::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)
                    .map_err(|e| format!("{e:#}"))?;
                let ip = linker.instantiate_pre(&component).map_err(|e| format!("{}: {e:#}", path.display()))?;
                Pre::V11(v11::NodePre::new(ip).map_err(|e| format!("the component is not a weave-node 1.1 node: {e:#}"))?)
            }
            m => return Err(format!("this Weave binds weave-node 1.0 and 1.1 components, not 1.{m}")),
        };
        let mut b = WasmBackend {
            source: path.to_path_buf(),
            sandbox,
            refused_net: Default::default(),
            revision: revision.to_string(),
            minor: wanted.minor,
            pre,
            limits,
            fuel,
            declarations: Vec::new(),
            idle: Mutex::new(Vec::new()),
            made: Default::default(),
        };
        let mut inst = b.instantiate()?;
        b.declarations = b.read_declarations(&mut inst)?;
        b.idle.lock().unwrap().push(inst);
        Ok(b)
    }

    fn instantiate(&self) -> Result<Instance, String> {
        let (wasi, net) = self.sandbox.wasi(self.refused_net.clone())?;
        let state = GuestState {
            table: ResourceTable::new(),
            wasi,
            limits: StoreLimitsBuilder::new().memory_size(self.limits.memory).trap_on_grow_failure(true).build(),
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
        };
        self.made.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(Instance { store, bound })
    }

    fn read_declarations(&self, inst: &mut Instance) -> Result<Vec<Declaration>, String> {
        match &inst.bound {
            Bound::V11(n) => {
                let text = n.call_declarations(&mut inst.store).map_err(|e| format!("declarations: {e:#}"))?;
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
        let deadline = self.limits.time.map(|t| Instant::now() + t);
        store.epoch_deadline_callback(move |mut ctx| {
            let cancelled = ctx.data_mut().host().map(|h| h.cancelled()).unwrap_or(false);
            if cancelled {
                return Err(wasmtime::Error::msg("cancelled"));
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return Err(wasmtime::Error::msg("time budget exceeded"));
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

    fn trap_text(e: &wasmtime::Error) -> String {
        let text = format!("{e:#}");
        if text.contains("cancelled") {
            "cancelled".to_string()
        } else if text.contains("time budget exceeded") {
            "time budget exceeded".to_string()
        } else if text.contains("growing memory") || text.contains("memory limit") {
            "memory budget exceeded".to_string()
        } else if let Some(t) = e.downcast_ref::<wasmtime::Trap>() {
            match t {
                wasmtime::Trap::OutOfFuel => "fuel budget exceeded".to_string(),
                other => format!("the component trapped: {other}"),
            }
        } else {
            format!("the component trapped: {text}")
        }
    }
}

fn wit_value_10(store: &mut Store<GuestState>, v: Value) -> Result<v10::weave::node::types::Value, String> {
    use v10::weave::node::types::Value as W;
    Ok(match v {
        Value::None => W::None,
        Value::Bool(b) => W::Boolean(b),
        Value::Int(i) => W::Int(i),
        Value::Float(f) => W::Float(f),
        Value::Text(s) => W::Text(s),
        Value::Json(j) => W::Json(j.to_string()),
        Value::Array(a) => W::Array(store.data_mut().table.push(Blob::new(a)).map_err(|e| e.to_string())?),
    })
}

fn wit_value_11(store: &mut Store<GuestState>, v: Value) -> Result<v11::weave::node::types::Value, String> {
    use v11::weave::node::types::Value as W;
    Ok(match v {
        Value::None => W::None,
        Value::Bool(b) => W::Boolean(b),
        Value::Int(i) => W::Int(i),
        Value::Float(f) => W::Float(f),
        Value::Text(s) => W::Text(s),
        Value::Json(j) => W::Json(j.to_string()),
        Value::Array(a) => W::Array(store.data_mut().table.push(Blob::new(a)).map_err(|e| e.to_string())?),
    })
}

fn from_wit_10(store: &mut Store<GuestState>, v: v10::weave::node::types::Value) -> Result<Value, String> {
    use v10::weave::node::types::Value as W;
    Ok(match v {
        W::None => Value::None,
        W::Boolean(b) => Value::Bool(b),
        W::Int(i) => Value::Int(i),
        W::Float(f) => Value::Float(f),
        W::Text(s) => Value::Text(s),
        W::Json(s) => Value::Json(serde_json::from_str(&s).map_err(|e| format!("a JSON output that does not parse: {e}"))?),
        W::Array(r) => Value::Array(store.data_mut().table.delete(r).map_err(|e| e.to_string())?.array),
    })
}

fn from_wit_11(store: &mut Store<GuestState>, v: v11::weave::node::types::Value) -> Result<Value, String> {
    use v11::weave::node::types::Value as W;
    Ok(match v {
        W::None => Value::None,
        W::Boolean(b) => Value::Bool(b),
        W::Int(i) => Value::Int(i),
        W::Float(f) => Value::Float(f),
        W::Text(s) => Value::Text(s),
        W::Json(s) => Value::Json(serde_json::from_str(&s).map_err(|e| format!("a JSON output that does not parse: {e}"))?),
        W::Array(r) => Value::Array(store.data_mut().table.delete(r).map_err(|e| e.to_string())?.array),
    })
}

/// A 1.0 `describe` record as a declaration: its ports, its control
/// schema, its state api and capabilities.
fn declaration_of_1_0(d: v10::weave::node::types::Declaration) -> Result<Declaration, String> {
    let controls: Vec<ControlDecl> = if d.params_schema.trim().is_empty() {
        Vec::new()
    } else {
        serde_json::from_str(&d.params_schema).map_err(|e| format!("{}: params-schema: {e}", d.kind))?
    };
    let port = |p: &v10::weave::node::types::Port| PortDecl { name: p.name.clone(), datatype: p.datatype.clone(), description: String::new() };
    let mut decl = Declaration {
        format: FORMAT.into(),
        kind: d.kind.clone(),
        module: d.kind.clone(),
        language: "wasm".into(),
        provider: "wasm".into(),
        source: "definition".into(),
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
        let mut inst = self.take()?;
        let params = Json::Object(params).to_string();
        self.arm(&mut inst.store, Some(host));
        let store = &mut inst.store;
        let result: Result<Result<Vec<(String, Value)>, String>, wasmtime::Error> = (|| {
            Ok(match &inst.bound {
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
        })();
        Self::disarm(&mut inst.store);
        match result {
            Ok(r) => {
                self.idle.lock().unwrap().push(inst);
                r
            }
            // A trap leaves the instance in an unknown state: it is not reused.
            Err(trap) => Err(Self::trap_text(&trap)),
        }
    }

    fn migrate(&self, kind: &str, from: u32, state: &str) -> Result<String, String> {
        let mut inst = self.take()?;
        let r = match &inst.bound {
            Bound::V11(n) => {
                self.arm(&mut inst.store, None);
                let r = n.call_migrate(&mut inst.store, kind, from, state);
                Self::disarm(&mut inst.store);
                match r {
                    Ok(r) => r,
                    Err(trap) => return Err(Self::trap_text(&trap)),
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

impl WasmBackend {
    /// The minor revision bound (0 or 1).
    pub fn minor(&self) -> u32 {
        self.minor
    }
}
