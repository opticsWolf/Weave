// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The child-process binding: a kernel crate as an executable that speaks
//! `process.md` over its standard input and output.
//!
//! ```ignore
//! // src/bin/process.rs, built with --features process
//! fn main() {
//!     weave_node::process::serve(&my_kernels::WEAVE_NODES);
//! }
//! ```
//!
//! The protocol owns standard output: on Unix, `serve` moves it to a
//! private descriptor and points descriptor 1 at standard error, so a
//! kernel's `println!` goes to the log instead of corrupting a frame.

use std::collections::{HashMap, VecDeque};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};

use crate::wire::{self, Outgoing};
use crate::{HookKind, Host, Inputs, NodeUi, Outputs, Plugin, UiEffect, Value};

type Out = Arc<Mutex<Box<dyn Write + Send>>>;

fn send(out: &Out, header: &Json, payload: &[u8]) {
    let mut w = out.lock().unwrap_or_else(|e| e.into_inner());
    if wire::write_frame(&mut *w, header, payload).is_err() {
        // The host is gone.
        std::process::exit(0);
    }
}

/// Standard output for frames, with descriptor 1 turned to standard error.
fn protocol_out() -> Box<dyn Write + Send> {
    #[cfg(unix)]
    unsafe {
        use std::os::fd::FromRawFd;
        let fd = libc::dup(1);
        if fd >= 0 && libc::dup2(2, 1) >= 0 {
            return Box::new(BufWriter::new(std::fs::File::from_raw_fd(fd)));
        }
    }
    Box::new(BufWriter::new(io::stdout()))
}

struct ProcHost {
    out: Out,
    cancel: Arc<AtomicBool>,
}

impl Host for ProcHost {
    fn status(&mut self, text: &str) {
        send(&self.out, &json!({"op": "status", "text": text}), &[]);
    }
    fn progress(&mut self, done: f32) {
        send(&self.out, &json!({"op": "progress", "done": done}), &[]);
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    fn set_state(&mut self, state: &str) {
        send(&self.out, &json!({"op": "set_state", "state": state}), &[]);
    }
    fn display(&mut self, name: &str, value: &Value) {
        let mut outgoing = Outgoing::new();
        if let Ok(val) = outgoing.value(value) {
            send(&self.out, &json!({"op": "display", "name": name, "value": val}), &outgoing.payload);
        } else {
            outgoing.discard();
        }
    }
    fn progress_labeled(&mut self, done: f32, message: Option<&str>) {
        match message {
            Some(m) if !m.is_empty() => {
                send(&self.out, &json!({"op": "progress", "done": done, "message": m}), &[])
            }
            _ => self.progress(done),
        }
    }
    fn stream(&mut self, port: &str, value: &Value) {
        let mut outgoing = Outgoing::new();
        if let Ok(val) = outgoing.value(value) {
            send(&self.out, &json!({"op": "stream", "port": port, "value": val}), &outgoing.payload);
        } else {
            outgoing.discard();
        }
    }
    fn pulse(&mut self, port: &str) {
        send(&self.out, &json!({"op": "pulse", "port": port}), &[]);
    }
}

fn error(out: &Out, message: &str) {
    send(out, &json!({"op": "error", "message": message}), &[]);
}

fn encode_hook_frame(ui: NodeUi) -> Result<(Json, Outgoing), String> {
    let mut outgoing = Outgoing::new();
    let mut effects = Vec::with_capacity(ui.effects.len());
    for eff in &ui.effects {
        let j = match eff {
            UiEffect::Execute => json!({"kind": "execute"}),
            UiEffect::Display(name, val) => {
                let v = outgoing.value(val).inspect_err(|_| outgoing.discard())?;
                json!({"kind": "display", "name": name, "value": v})
            }
            UiEffect::Set(name, val) => {
                let v = outgoing.value(val).inspect_err(|_| outgoing.discard())?;
                json!({"kind": "set", "name": name, "value": v})
            }
            UiEffect::Enabled(name, en) => json!({"kind": "enabled", "name": name, "enabled": en}),
            UiEffect::Label(name, text) => json!({"kind": "label", "name": name, "text": text}),
            UiEffect::Busy(b) => json!({"kind": "busy", "busy": b}),
            UiEffect::Pulse(port, val) => {
                let v = outgoing.value(val).inspect_err(|_| outgoing.discard())?;
                json!({"kind": "pulse", "port": port, "value": v})
            }
        };
        effects.push(j);
    }
    Ok((
        json!({
            "op": "hook_result",
            "effects": effects,
            "state": ui.changed_state(),
        }),
        outgoing,
    ))
}

/// Serve *plugin* until the host says `bye` or closes the pipe.
pub fn serve(plugin: &'static Plugin) -> ! {
    serve_inner(plugin, None)
}

/// Options for a weave-node 2.0 service component.
pub struct ServiceOptions {
    pub contracts: serde_json::Map<String, Json>,
    pub rpc: fn(&str, &Json, &RpcContext) -> Result<Json, Json>,
    pub event: Option<fn(&Json)>,
    pub detached: Option<DetachedHandler>,
}

pub type DetachedJob = Box<dyn FnOnce(DetachedContext) -> Result<Outputs, String> + Send>;
pub type DetachedHandler = fn(&str, &Inputs, Option<&str>) -> Option<DetachedJob>;

/// Live effects and cooperative cancellation for a detached service run.
pub struct DetachedContext {
    out: Out,
    instance: u64,
    cancelled: Arc<AtomicBool>,
    control: ControlClient,
}

impl DetachedContext {
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub fn display(&self, name: &str, value: &Value) -> Result<(), String> {
        self.value(json!({"op":"display","instance":self.instance,"name":name}), value)
    }

    pub fn stream(&self, port: &str, value: &Value) -> Result<(), String> {
        self.value(json!({"op":"stream","instance":self.instance,"port":port}), value)
    }

    pub fn progress(&self, done: f32, message: Option<&str>) {
        send(
            &self.out,
            &json!({"op":"progress","instance":self.instance,"done":done,"message":message}),
            &[],
        );
    }

    pub fn pulse(&self, port: &str) {
        send(&self.out, &json!({"op":"pulse","instance":self.instance,"port":port}), &[]);
    }

    pub fn control(&self, method: &str, params: &Json) -> Result<Json, Json> {
        self.control.call(method, params, &self.cancelled)
    }

    fn value(&self, mut frame: Json, value: &Value) -> Result<(), String> {
        let mut outgoing = Outgoing::new();
        frame["value"] = outgoing.value(value).inspect_err(|_| outgoing.discard())?;
        send(&self.out, &frame, &outgoing.payload);
        Ok(())
    }
}

/// Per-call context. The reader updates cancellation independently of the handler.
pub struct RpcContext {
    cancelled: Arc<AtomicBool>,
    control: ControlClient,
}

impl RpcContext {
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Call the host's document control channel or another plugin namespace.
    pub fn control(&self, method: &str, params: &Json) -> Result<Json, Json> {
        self.control.call(method, params, &self.cancelled)
    }
}

pub fn serve_service(plugin: &'static Plugin, options: ServiceOptions) -> ! {
    serve_inner(plugin, Some(options))
}

type PendingRpcs = Arc<Mutex<HashMap<u64, Arc<AtomicBool>>>>;

/// Per-compute cancel flags keyed in arrival order so a pipelined `compute`
/// frame never resets or steals the cancel flag of a prior queued/active run.
#[derive(Default)]
struct ComputeCancels {
    queue: VecDeque<(u64, Arc<AtomicBool>)>,
}

impl ComputeCancels {
    fn push(&mut self, instance: u64) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        self.queue.push_back((instance, flag.clone()));
        flag
    }

    fn cancel(&mut self, instance: Option<u64>) -> bool {
        match instance {
            Some(id) => {
                let mut matched = false;
                for (queued, flag) in &self.queue {
                    if *queued == id {
                        flag.store(true, Ordering::Release);
                        matched = true;
                    }
                }
                matched
            }
            None => {
                if let Some((_, flag)) = self.queue.front() {
                    flag.store(true, Ordering::Release);
                    true
                } else {
                    false
                }
            }
        }
    }

    fn remove(&mut self, flag: &Arc<AtomicBool>) {
        if let Some(index) = self.queue.iter().position(|(_, entry)| Arc::ptr_eq(entry, flag)) {
            self.queue.remove(index);
        }
    }
}

type Job = Box<dyn FnOnce() + Send + 'static>;

/// The jobs waiting for a worker, and the signal that one was added.
type JobQueue = (Mutex<VecDeque<Job>>, Condvar);

/// A fixed-size worker pool for incoming plugin RPCs.
///
/// Trade-off: the queue is unbounded so the reader thread never blocks when
/// submitting incoming RPCs, but deep re-entrant cross-plugin call chains
/// that occupy all 8 workers can deadlock if a queued callee needs a worker
/// held by its caller.
struct WorkPool {
    shared: Arc<JobQueue>,
    workers: usize,
}

impl WorkPool {
    fn new(name: &str, workers: usize) -> Self {
        let workers = workers.max(1);
        let shared: Arc<JobQueue> = Arc::new((Mutex::new(VecDeque::new()), Condvar::new()));
        let mut live = 0;
        for index in 0..workers {
            let shared = shared.clone();
            let spawned = std::thread::Builder::new().name(format!("{name}-{index}")).spawn(move || {
                loop {
                    let job = {
                        let (queue, ready) = &*shared;
                        let mut queue = queue.lock().unwrap_or_else(|error| error.into_inner());
                        while queue.is_empty() {
                            queue = ready.wait(queue).unwrap_or_else(|error| error.into_inner());
                        }
                        queue.pop_front()
                    };
                    if let Some(job) = job {
                        job();
                    }
                }
            });
            if spawned.is_ok() {
                live += 1;
            }
        }
        WorkPool { shared, workers: live }
    }

    fn spawn(&self, job: impl FnOnce() + Send + 'static) {
        if self.workers == 0 {
            job();
            return;
        }
        let (queue, ready) = &*self.shared;
        queue.lock().unwrap_or_else(|error| error.into_inner()).push_back(Box::new(job));
        ready.notify_one();
    }
}

fn rpc_pool() -> &'static WorkPool {
    static POOL: OnceLock<WorkPool> = OnceLock::new();
    POOL.get_or_init(|| WorkPool::new("weave-sdk-rpc", 8))
}

/// Deliver control events to *event* on one worker, in the order they
/// arrive; a panicking handler does not stop the next event.
fn event_worker(event: fn(&Json)) -> mpsc::Sender<Json> {
    let (sender, receiver) = mpsc::channel::<Json>();
    if let Err(error) = std::thread::Builder::new().name("weave-sdk-events".into()).spawn(move || {
        while let Ok(value) = receiver.recv() {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| event(&value)));
        }
    }) {
        eprintln!("weave-node: could not start the event worker: {error}");
    }
    sender
}

#[derive(Clone)]
struct ControlClient {
    out: Out,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Json>>>>,
    events: Option<mpsc::Sender<Json>>,
}

impl ControlClient {
    fn call(&self, method: &str, params: &Json, cancelled: &AtomicBool) -> Result<Json, Json> {
        static NEXT_CONTROL: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_CONTROL.fetch_add(1, Ordering::Relaxed);
        let (reply, responses) = mpsc::channel();
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id, reply);
        send(
            &self.out,
            &json!({"op":"control","id":id,"request":{
                "jsonrpc":"2.0","id":id,"method":method,"params":params
            }}),
            &[],
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        while !cancelled.load(Ordering::Acquire) && Instant::now() < deadline {
            if let Ok(response) = responses.recv_timeout(Duration::from_millis(20)) {
                return match response.get("error").filter(|error| !error.is_null()) {
                    Some(error) => Err(error.clone()),
                    None => Ok(response["result"].clone()),
                };
            }
        }
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        send(&self.out, &json!({"op":"control_cancel","id":id}), &[]);
        Err(json!({"code":-32800,"message":"plugin control call cancelled or timed out"}))
    }

    fn receive(&self, header: &Json) -> bool {
        match header["op"].as_str() {
            Some("control_result") => {
                if let Some(id) = header["id"].as_u64()
                    && let Some(reply) = self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id)
                {
                    let _ = reply.send(header["response"].clone());
                }
            }
            Some("control_event") => {
                if let Some(events) = &self.events {
                    let _ = events.send(header["event"].clone());
                }
            }
            _ => return false,
        }
        true
    }
}

fn rpc_frame(
    header: &Json,
    options: &ServiceOptions,
    out: &Out,
    pending: &PendingRpcs,
    control: &ControlClient,
) -> bool {
    let Some(id) = header["id"].as_u64() else { return false };
    match header["op"].as_str() {
        Some("rpc_cancel") => {
            if let Some(flag) = pending.lock().unwrap_or_else(|e| e.into_inner()).get(&id) {
                flag.store(true, Ordering::Release);
            }
        }
        Some("rpc") => {
            let cancelled = Arc::new(AtomicBool::new(false));
            let mut active = pending.lock().unwrap_or_else(|e| e.into_inner());
            if active.contains_key(&id) {
                return true;
            }
            active.insert(id, cancelled.clone());
            drop(active);
            let out = out.clone();
            let pending = pending.clone();
            let method = header["method"].as_str().unwrap_or("").to_string();
            let params = header["params"].clone();
            let handler = options.rpc;
            let control = control.clone();
            rpc_pool().spawn(move || {
                let context = RpcContext { cancelled, control };
                let result = std::panic::catch_unwind(|| handler(&method, &params, &context))
                    .unwrap_or_else(|_| Err(json!({"code":-32603,"message":"plugin RPC handler panicked"})));
                pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                let header = match result {
                    Ok(value) => json!({"op":"rpc_result","id":id,"result":value}),
                    Err(error) => json!({"op":"rpc_result","id":id,"error":error}),
                };
                send(&out, &header, &[]);
            });
        }
        _ => return false,
    }
    true
}

type InboundFrame = (Json, Vec<u8>, Option<Arc<AtomicBool>>);

struct ServeContext {
    plugin: &'static Plugin,
    out: Out,
    detached: PendingRpcs,
    compute_cancels: Arc<Mutex<ComputeCancels>>,
    control: ControlClient,
    detach_handler: Option<DetachedHandler>,
}

fn send_hello(plugin: &Plugin, service: Option<&ServiceOptions>, out: &Out) {
    let mut hello = json!({"op":"hello","revision":crate::REVISION,"pid":std::process::id(),
                           "crate":plugin.name,"version":plugin.version});
    if let Some(service) = service {
        hello["contracts"] = Json::Object(service.contracts.clone());
    }
    send(out, &hello, &[]);
}

fn handle_cancel_frame(header: &Json, detached: &PendingRpcs, compute_cancels: &Mutex<ComputeCancels>) {
    let instance = header["instance"].as_u64();
    if let Some(flag) =
        instance.and_then(|id| detached.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned())
    {
        flag.store(true, Ordering::Release);
    } else {
        compute_cancels.lock().unwrap_or_else(|e| e.into_inner()).cancel(instance);
    }
}

/// Read stdin on a background thread so cancels, RPCs, and control replies
/// arrive while a synchronous compute runs on the main loop.
fn spawn_reader(service: Option<ServiceOptions>, ctx: &ServeContext) -> mpsc::Receiver<InboundFrame> {
    let (tx, rx) = mpsc::channel::<InboundFrame>();
    let out = ctx.out.clone();
    let detached = ctx.detached.clone();
    let compute_cancels = ctx.compute_cancels.clone();
    let control = ctx.control.clone();
    std::thread::spawn(move || {
        let mut input = BufReader::new(io::stdin());
        let pending = PendingRpcs::default();
        loop {
            let Ok(Some((header, payload))) = wire::read_frame(&mut input as &mut dyn Read) else {
                std::process::exit(0);
            };
            let bye = header["op"] == "bye";
            if service.as_ref().is_some_and(|options| {
                control.receive(&header) || rpc_frame(&header, options, &out, &pending, &control)
            }) {
                continue;
            }
            if header["op"] == "cancel" {
                handle_cancel_frame(&header, &detached, &compute_cancels);
                continue;
            }
            let slot_cancel = (header["op"] == "compute").then(|| {
                compute_cancels
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(header["instance"].as_u64().unwrap_or(0))
            });
            if tx.send((header, payload, slot_cancel)).is_err() || bye {
                break;
            }
        }
    });
    rx
}

fn handle_compute(ctx: &ServeContext, header: &Json, payload: &[u8], slot_cancel: Option<Arc<AtomicBool>>) {
    let cancel = slot_cancel.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
    let run = || -> Result<Option<(Json, Outgoing)>, String> {
        let kind = header["kind"].as_str().ok_or("compute without a kind")?;
        let ports = wire::read_values(&header["inputs"], payload)?;
        let params = header["params"].as_object().cloned().unwrap_or_default();
        let state = header["state"].as_str().map(str::to_string);
        let instance = header.get("instance").and_then(Json::as_u64).unwrap_or(0);
        let inputs = Inputs::new(ports, params);
        if header["can_detach"] == true
            && let Some(job) = ctx.detach_handler.and_then(|handler| handler(kind, &inputs, state.as_deref()))
        {
            let cancelled = Arc::new(AtomicBool::new(cancel.load(Ordering::Acquire)));
            let dctx =
                DetachedContext { out: ctx.out.clone(), instance, cancelled, control: ctx.control.clone() };
            start_detached(job, dctx, ctx.detached.clone(), &cancel);
            return Ok(None);
        }
        let mut host = ProcHost { out: ctx.out.clone(), cancel: cancel.clone() };
        let outputs = ctx.plugin.compute_instance(instance, kind, &inputs, &mut host, state)?;
        let mut outgoing = Outgoing::new();
        let values = outgoing.values(&outputs.0).inspect_err(|_| outgoing.discard())?;
        Ok(Some((values, outgoing)))
    };
    let outcome = run();
    ctx.compute_cancels.lock().unwrap_or_else(|e| e.into_inner()).remove(&cancel);
    match outcome {
        Ok(None) => {}
        Ok(Some((values, outgoing))) => {
            send(&ctx.out, &json!({"op": "result", "outputs": values}), &outgoing.payload)
        }
        Err(message) => error(&ctx.out, &message),
    }
}

fn handle_migrate(plugin: &Plugin, header: &Json, out: &Out) {
    let kind = header["kind"].as_str().unwrap_or("");
    let from = header["from"].as_u64().unwrap_or(0) as u32;
    let state = header["state"].as_str().unwrap_or("");
    match plugin.migrate(kind, from, state) {
        Ok(state) => send(out, &json!({"op": "migrated", "state": state}), &[]),
        Err(message) => error(out, &message),
    }
}

fn handle_facts(plugin: &Plugin, header: &Json, payload: &[u8], out: &Out) {
    let run = || -> Result<Json, String> {
        let kind = header["kind"].as_str().ok_or("facts without a kind")?;
        let ports = match header.get("values") {
            Some(v) if !v.is_null() => wire::read_values(v, payload)?,
            _ => Vec::new(),
        };
        let state = header["state"].as_str();
        let facts = plugin.facts(kind, &Inputs::new(ports, Default::default()), state)?;
        Ok(json!({"op": "facts_result", "facts": facts}))
    };
    match run() {
        Ok(resp) => send(out, &resp, &[]),
        Err(message) => error(out, &message),
    }
}

fn handle_structure(plugin: &Plugin, header: &Json, out: &Out) {
    let run = || -> Result<Json, String> {
        let kind = header["kind"].as_str().ok_or("structure without a kind")?;
        let facts = header.get("facts").cloned().unwrap_or_else(|| json!({}));
        let state = header["state"].as_str();
        let s = plugin.structure(kind, &facts, state)?;
        Ok(json!({"op": "structure_result", "structure": s.to_json()}))
    };
    match run() {
        Ok(resp) => send(out, &resp, &[]),
        Err(message) => error(out, &message),
    }
}

fn handle_hook(plugin: &Plugin, header: &Json, payload: &[u8], out: &Out) {
    let op = header["op"].as_str().unwrap_or("on_action");
    let run = || -> Result<(Json, Outgoing), String> {
        let kind = header["kind"].as_str().ok_or_else(|| format!("{op} without a kind"))?;
        let instance = header.get("instance").and_then(Json::as_u64);
        let action = header.get("action").and_then(Json::as_str);
        let hook = match (op, action) {
            ("on_finished", _) => HookKind::Finished,
            (_, Some(action)) => HookKind::Action(action),
            _ => return Err(format!("{op} without an action")),
        };
        let params = header["params"].as_object().cloned().unwrap_or_default();
        let cached = match header.get("cached") {
            Some(v) if !v.is_null() => wire::read_values(v, payload)?,
            _ => Vec::new(),
        };
        let state = header["state"].as_str();
        let ui = plugin.hook(hook, kind, instance, &Inputs::new(cached, params), state)?;
        encode_hook_frame(ui)
    };
    match run() {
        Ok((resp, outgoing)) => send(out, &resp, &outgoing.payload),
        Err(message) => error(out, &message),
    }
}

/// Dispatch one inbound frame on the main loop; returns `true` on `bye`.
fn dispatch_frame(
    ctx: &ServeContext,
    header: &Json,
    payload: &[u8],
    slot_cancel: Option<Arc<AtomicBool>>,
) -> bool {
    match header["op"].as_str().unwrap_or("") {
        "describe" => {
            send(&ctx.out, &json!({"op": "declarations", "declarations": ctx.plugin.declarations()}), &[])
        }
        "threads" => {
            if let Some(n) = header["threads"].as_u64() {
                crate::set_threads(n as usize);
            }
        }
        "compute" => handle_compute(ctx, header, payload, slot_cancel),
        "release" => {
            if let Some(instance) = header.get("instance").and_then(Json::as_u64) {
                ctx.plugin.release_instance(instance);
            }
        }
        "migrate" => handle_migrate(ctx.plugin, header, &ctx.out),
        "facts" => handle_facts(ctx.plugin, header, payload, &ctx.out),
        "structure" => handle_structure(ctx.plugin, header, &ctx.out),
        "on_action" | "on_finished" => handle_hook(ctx.plugin, header, payload, &ctx.out),
        "bye" => {
            ctx.plugin.release_all();
            return true;
        }
        other => error(&ctx.out, &format!("{other:?} is not an op of weave-node 2.0")),
    }
    false
}

fn serve_inner(plugin: &'static Plugin, service: Option<ServiceOptions>) -> ! {
    let out: Out = Arc::new(Mutex::new(protocol_out()));
    if let Some(n) = std::env::var("WEAVE_NODE_THREADS").ok().and_then(|t| t.parse::<usize>().ok()) {
        crate::set_threads(n);
    }
    send_hello(plugin, service.as_ref(), &out);
    let events = service.as_ref().and_then(|options| options.event).map(event_worker);
    let ctx = ServeContext {
        plugin,
        out: out.clone(),
        detached: PendingRpcs::default(),
        compute_cancels: Arc::new(Mutex::new(ComputeCancels::default())),
        control: ControlClient { out, pending: Default::default(), events },
        detach_handler: service.as_ref().and_then(|options| options.detached),
    };
    let rx = spawn_reader(service, &ctx);
    while let Ok((header, payload, slot_cancel)) = rx.recv() {
        if dispatch_frame(&ctx, &header, &payload, slot_cancel) {
            break;
        }
    }
    let _ = ctx.out.lock().map(|mut w| w.flush());
    std::process::exit(0)
}

fn start_detached(job: DetachedJob, ctx: DetachedContext, active: PendingRpcs, ordinary_cancel: &AtomicBool) {
    let instance = ctx.instance;
    let out = ctx.out.clone();
    active.lock().unwrap_or_else(|e| e.into_inner()).insert(instance, ctx.cancelled.clone());
    if ordinary_cancel.load(Ordering::Acquire) {
        ctx.cancelled.store(true, Ordering::Release);
    }
    send(&out, &json!({"op":"detached","instance":instance}), &[]);
    std::thread::spawn(move || {
        let cancelled = ctx.cancelled.clone();
        let mut outgoing = Outgoing::new();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(ctx)))
            .unwrap_or_else(|_| Err("detached handler panicked".into()))
            .and_then(|outputs| outgoing.values(&outputs.0).inspect_err(|_| outgoing.discard()));
        active.lock().unwrap_or_else(|e| e.into_inner()).remove(&instance);
        let header = match result {
            Ok(outputs) => json!({"op":"finished","instance":instance,"outputs":outputs}),
            Err(message) => {
                let code = if cancelled.load(Ordering::Acquire) { "cancelled" } else { "failed" };
                json!({"op":"finished","instance":instance,"error":{"code":code,"message":message}})
            }
        };
        send(&out, &header, &outgoing.payload);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FramePipe(mpsc::Sender<Vec<u8>>, Vec<u8>);

    impl Write for FramePipe {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.1.extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.0.send(std::mem::take(&mut self.1)).map_err(io::Error::other)
        }
    }

    static EVENTS: Mutex<Vec<u64>> = Mutex::new(Vec::new());

    fn record_event(value: &Json) {
        let n = value["n"].as_u64().expect("numbered event");
        if n == 1 {
            std::thread::sleep(Duration::from_millis(80));
        }
        EVENTS.lock().unwrap_or_else(|e| e.into_inner()).push(n);
    }

    #[test]
    fn control_events_run_in_arrival_order_on_one_worker() {
        EVENTS.lock().unwrap_or_else(|e| e.into_inner()).clear();
        let events = event_worker(record_event);
        events.send(json!({"n": 1})).unwrap();
        events.send(json!({"n": 2})).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if EVENTS.lock().unwrap_or_else(|e| e.into_inner()).len() == 2 {
                break;
            }
            assert!(Instant::now() < deadline, "events did not arrive in time");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(*EVENTS.lock().unwrap_or_else(|e| e.into_inner()), vec![1, 2]);
    }

    fn control_reply(client: &ControlClient, rx: &mpsc::Receiver<Vec<u8>>, mut response: Json) {
        let frame = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let (header, _) = wire::read_frame(&mut frame.as_slice()).unwrap().unwrap();
        let id = header["id"].as_u64().unwrap();
        response["id"] = header["request"]["id"].clone();
        assert!(client.receive(&json!({"op":"control_result","id":id,"response":response})));
    }

    #[test]
    fn a_control_result_with_a_null_error_is_success() {
        let (tx, rx) = mpsc::channel();
        let out: Out = Arc::new(Mutex::new(Box::new(FramePipe(tx, Vec::new()))));
        let client = ControlClient { out, pending: Default::default(), events: None };
        let worker_client = client.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let worker = std::thread::spawn(move || worker_client.call("echo", &json!({}), &flag));
        control_reply(&client, &rx, json!({"jsonrpc":"2.0","result":{"ok":true},"error":null}));
        assert_eq!(worker.join().unwrap().unwrap(), json!({"ok": true}));
    }

    #[test]
    fn a_detached_handler_tags_live_frames_and_finishes() {
        let (tx, rx) = mpsc::channel();
        let out: Out = Arc::new(Mutex::new(Box::new(FramePipe(tx, Vec::new()))));
        let ctx = DetachedContext {
            out: out.clone(),
            instance: 42,
            cancelled: Arc::new(AtomicBool::new(false)),
            control: ControlClient { out, pending: Default::default(), events: None },
        };
        let job = |ctx: DetachedContext| {
            assert!(ctx.cancelled());
            ctx.stream("reply", &Value::Text("Δ".into()))?;
            ctx.pulse("done");
            Ok(Outputs(vec![("answer".into(), Value::Int(7))]))
        };
        start_detached(Box::new(job), ctx, PendingRpcs::default(), &AtomicBool::new(true));
        for expected in ["detached", "stream", "pulse", "finished"] {
            let frame = rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let (header, _) = wire::read_frame(&mut frame.as_slice()).unwrap().unwrap();
            assert_eq!(header["op"], expected);
            assert_eq!(header["instance"], 42);
        }
    }

    #[test]
    fn queued_compute_does_not_reset_or_steal_prior_cancel_flag() {
        let mut cancels = ComputeCancels::default();
        let first = cancels.push(1);
        let second = cancels.push(2);

        // Cancelling instance 1 hits only the first flag, even though 2 was queued.
        assert!(cancels.cancel(Some(1)));
        assert!(first.load(Ordering::Acquire));
        assert!(!second.load(Ordering::Acquire));

        // After instance 1 finishes, an untargeted cancel hits instance 2.
        cancels.remove(&first);
        assert!(cancels.cancel(None));
        assert!(second.load(Ordering::Acquire));
        cancels.remove(&second);
        assert!(!cancels.cancel(None));
    }
}
