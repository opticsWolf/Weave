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

use std::collections::HashMap;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value as Json};

use crate::wire::{self, Outgoing};
use crate::{HookKind, Host, Inputs, NodeUi, Plugin, UiEffect, Value};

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

/// Options for a weave-node 1.4 service component.
pub struct ServiceOptions {
    pub contracts: serde_json::Map<String, Json>,
    pub rpc: fn(&str, &Json, &RpcContext) -> Result<Json, Json>,
    pub event: Option<fn(&Json)>,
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

#[derive(Clone)]
struct ControlClient {
    out: Out,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Json>>>>,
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
                return match response.get("error") {
                    Some(error) => Err(error.clone()),
                    None => Ok(response["result"].clone()),
                };
            }
        }
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        send(&self.out, &json!({"op":"control_cancel","id":id}), &[]);
        Err(json!({"code":-32800,"message":"plugin control call cancelled or timed out"}))
    }

    fn receive(&self, header: &Json, event: Option<fn(&Json)>) -> bool {
        match header["op"].as_str() {
            Some("control_result") => {
                if let Some(id) = header["id"].as_u64() {
                    if let Some(reply) = self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
                        let _ = reply.send(header["response"].clone());
                    }
                }
            }
            Some("control_event") => {
                if let Some(event) = event {
                    let value = header["event"].clone();
                    std::thread::spawn(move || event(&value));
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
            std::thread::spawn(move || {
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

fn serve_inner(plugin: &'static Plugin, service: Option<ServiceOptions>) -> ! {
    let out: Out = Arc::new(Mutex::new(protocol_out()));
    if let Some(n) = std::env::var("WEAVE_NODE_THREADS").ok().and_then(|t| t.parse::<usize>().ok()) {
        crate::set_threads(n);
    }
    let revision = if service.is_some() { "weave-node 1.4" } else { crate::REVISION };
    let mut hello = json!({"op":"hello","revision":revision,"pid":std::process::id(),
                           "crate":plugin.name,"version":plugin.version});
    if let Some(service) = &service {
        hello["contracts"] = Json::Object(service.contracts.clone());
    }
    send(&out, &hello, &[]);

    // A reader thread, so a cancel arrives while a compute runs.
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel::<(Json, Vec<u8>)>();
    {
        let cancel = cancel.clone();
        let out = out.clone();
        std::thread::spawn(move || {
            let mut input = BufReader::new(io::stdin());
            let pending = PendingRpcs::default();
            let control = ControlClient { out: out.clone(), pending: Default::default() };
            loop {
                let Ok(Some((header, payload))) = wire::read_frame(&mut input as &mut dyn Read) else {
                    std::process::exit(0);
                };
                let bye = header["op"] == "bye";
                if service.as_ref().is_some_and(|options| {
                    control.receive(&header, options.event)
                        || rpc_frame(&header, options, &out, &pending, &control)
                }) {
                    continue;
                } else if header["op"] == "cancel" {
                    cancel.store(true, Ordering::Relaxed);
                } else if tx.send((header, payload)).is_err() || bye {
                    break;
                }
            }
        });
    }

    while let Ok((header, payload)) = rx.recv() {
        match header["op"].as_str().unwrap_or("") {
            "describe" => {
                send(&out, &json!({"op": "declarations", "declarations": plugin.declarations()}), &[])
            }
            "threads" => {
                if let Some(n) = header["threads"].as_u64() {
                    crate::set_threads(n as usize);
                }
            }
            "compute" => {
                cancel.store(false, Ordering::Relaxed);
                let run = || -> Result<(Json, Outgoing), String> {
                    let kind = header["kind"].as_str().ok_or("compute without a kind")?;
                    let ports = wire::read_values(&header["inputs"], &payload)?;
                    let params = header["params"].as_object().cloned().unwrap_or_default();
                    let state = header["state"].as_str().map(str::to_string);
                    let instance = header.get("instance").and_then(Json::as_u64).unwrap_or(0);
                    let mut host = ProcHost { out: out.clone(), cancel: cancel.clone() };
                    let outputs = plugin.compute_instance(
                        instance,
                        kind,
                        &Inputs::new(ports, params),
                        &mut host,
                        state,
                    )?;
                    let mut outgoing = Outgoing::new();
                    let values = outgoing.values(&outputs.0).inspect_err(|_| outgoing.discard())?;
                    Ok((values, outgoing))
                };
                match run() {
                    Ok((values, outgoing)) => {
                        send(&out, &json!({"op": "result", "outputs": values}), &outgoing.payload)
                    }
                    Err(message) => error(&out, &message),
                }
            }
            "release" => {
                if let Some(instance) = header.get("instance").and_then(Json::as_u64) {
                    plugin.release_instance(instance);
                }
            }
            "migrate" => {
                let kind = header["kind"].as_str().unwrap_or("");
                let from = header["from"].as_u64().unwrap_or(0) as u32;
                let state = header["state"].as_str().unwrap_or("");
                match plugin.migrate(kind, from, state) {
                    Ok(state) => send(&out, &json!({"op": "migrated", "state": state}), &[]),
                    Err(message) => error(&out, &message),
                }
            }
            "facts" => {
                let run = || -> Result<Json, String> {
                    let kind = header["kind"].as_str().ok_or("facts without a kind")?;
                    let ports = match header.get("values") {
                        Some(v) if !v.is_null() => wire::read_values(v, &payload)?,
                        _ => Vec::new(),
                    };
                    let state = header["state"].as_str();
                    let facts = plugin.facts(kind, &Inputs::new(ports, Default::default()), state)?;
                    Ok(json!({"op": "facts_result", "facts": facts}))
                };
                match run() {
                    Ok(resp) => send(&out, &resp, &[]),
                    Err(message) => error(&out, &message),
                }
            }
            "structure" => {
                let run = || -> Result<Json, String> {
                    let kind = header["kind"].as_str().ok_or("structure without a kind")?;
                    let facts = header.get("facts").cloned().unwrap_or_else(|| json!({}));
                    let state = header["state"].as_str();
                    let s = plugin.structure(kind, &facts, state)?;
                    Ok(json!({"op": "structure_result", "structure": s.to_json()}))
                };
                match run() {
                    Ok(resp) => send(&out, &resp, &[]),
                    Err(message) => error(&out, &message),
                }
            }
            "on_action" | "on_finished" => {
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
                        Some(v) if !v.is_null() => wire::read_values(v, &payload)?,
                        _ => Vec::new(),
                    };
                    let state = header["state"].as_str();
                    let ui = plugin.hook(hook, kind, instance, &Inputs::new(cached, params), state)?;
                    encode_hook_frame(ui)
                };
                match run() {
                    Ok((resp, outgoing)) => send(&out, &resp, &outgoing.payload),
                    Err(message) => error(&out, &message),
                }
            }
            "bye" => {
                plugin.release_all();
                break;
            }
            other => error(&out, &format!("{other:?} is not an op of weave-node 1.3")),
        }
    }
    let _ = out.lock().map(|mut w| w.flush());
    std::process::exit(0)
}
