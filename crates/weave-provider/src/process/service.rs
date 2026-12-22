// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! One child, supervised for the life of a loaded set.

use super::{
    Declaration, Frame, Host, Launch, Version, Worker, detached::Detached, io_result, lifetime::ManagedChild,
};
use serde_json::{Value as Json, json};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use weave_core::node::LiveHandle;

const TICK: Duration = Duration::from_millis(5);
const MIN_BACKOFF: Duration = Duration::from_millis(100);
const MAX_BACKOFF: Duration = Duration::from_secs(5);

enum Command {
    Exchange(Frame, Active),
    Write(Frame),
    Rpc(u64, Frame, Sender<Result<Json, Json>>),
    CancelRpc(u64),
    Pause(bool, mpsc::SyncSender<()>),
    Stop,
}

/// Thread-safe endpoint for requests to one loaded service.
#[derive(Clone)]
pub struct ServiceEndpoint {
    commands: Sender<Command>,
    control: Arc<Mutex<Receiver<ControlMessage>>>,
}

pub enum ControlMessage {
    Request(ControlPeer, u64, Json),
    Cancel(ControlPeer, u64),
}

/// A control connection to one generation of a service process.
#[derive(Clone)]
pub struct ControlPeer {
    pub generation: u64,
    writer: Sender<Frame>,
    live: Arc<AtomicBool>,
}

impl ControlPeer {
    pub fn connected(&self) -> bool {
        self.live.load(Ordering::Acquire)
    }

    pub fn reply(&self, id: u64, response: Json) {
        self.write(json!({"op":"control_result","id":id,"response":response}));
    }

    pub fn event(&self, event: Json) {
        self.write(json!({"op":"control_event","event":event}));
    }

    fn write(&self, value: Json) {
        if self.connected() {
            let _ = self.writer.send((value, Vec::new()));
        }
    }
}

impl ServiceEndpoint {
    pub fn take_control(&self) -> Vec<ControlMessage> {
        self.control.lock().unwrap_or_else(|e| e.into_inner()).try_iter().take(128).collect()
    }

    /// Call a service from a request task. Dropped connections and expired
    /// deadlines retire the pending id and signal cancellation to the child.
    pub fn call(
        &self,
        method: &str,
        params: &Json,
        cancelled: &AtomicBool,
        timeout: Duration,
    ) -> Result<Json, Json> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let (reply, replies) = mpsc::channel();
        let header = json!({"op":"rpc","id":id,"method":method,"params":params});
        let deadline = Instant::now() + timeout;
        if cancelled.load(Ordering::Acquire) {
            return Err(rpc_error(-32800, "plugin RPC cancelled"));
        }
        self.commands
            .send(Command::Rpc(id, (header, Vec::new()), reply))
            .map_err(|_| rpc_error(-32004, "plugin service is unloaded"))?;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if cancelled.load(Ordering::Acquire) || remaining.is_zero() {
                let _ = self.commands.send(Command::CancelRpc(id));
                return Err(rpc_error(
                    -32800,
                    if remaining.is_zero() { "plugin RPC timed out" } else { "plugin RPC cancelled" },
                ));
            }
            match replies.recv_timeout(remaining.min(Duration::from_millis(20))) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(rpc_error(-32004, "plugin service stopped"));
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

fn rpc_error(code: i32, message: &str) -> Json {
    json!({"code":code,"message":message})
}

struct Active {
    reply: Sender<Frame>,
    instance: Option<u64>,
    live: Option<LiveHandle>,
}

pub(super) struct Service {
    set: String,
    commands: Sender<Command>,
    supervisor: Mutex<Option<JoinHandle<()>>>,
    ordinary: Mutex<()>,
    control: Arc<Mutex<Receiver<ControlMessage>>>,
}

impl Service {
    pub(super) fn endpoint(&self) -> ServiceEndpoint {
        ServiceEndpoint { commands: self.commands.clone(), control: self.control.clone() }
    }

    pub(super) fn start(set: &str, launch: Launch) -> Result<(Self, Version, Vec<Declaration>), String> {
        let (commands, inbox) = mpsc::channel();
        let (control_out, control) = mpsc::sync_channel(256);
        let (ready, greeting) = mpsc::sync_channel(0);
        let supervisor_set = set.to_string();
        let supervisor = thread::Builder::new()
            .name(format!("weave-service-{set}"))
            .spawn(move || supervise(&supervisor_set, launch, inbox, ready, control_out))
            .map_err(|error| error.to_string())?;
        let (version, declarations) = greeting.recv().map_err(|error| error.to_string())??;
        Ok((
            Self {
                set: set.to_string(),
                commands,
                supervisor: Mutex::new(Some(supervisor)),
                ordinary: Mutex::new(()),
                control: Arc::new(Mutex::new(control)),
            },
            version,
            declarations,
        ))
    }

    pub(super) fn request(
        &self,
        frame: Frame,
        mut host: Option<&mut dyn Host>,
        live: Option<LiveHandle>,
    ) -> Result<Frame, String> {
        let _ordinary = self.ordinary.lock().unwrap_or_else(|error| error.into_inner());
        let (reply, replies) = mpsc::channel();
        let instance = frame.0["instance"].as_u64();
        let active = Active { reply, instance, live };
        self.commands.send(Command::Exchange(frame, active)).map_err(|_| self.unloaded())?;
        let mut cancelled = false;
        loop {
            if !cancelled && host.as_deref().is_some_and(Host::cancelled) {
                let mut header = json!({"op":"cancel"});
                if let Some(instance) = instance {
                    header["instance"] = json!(instance);
                }
                self.write((header, Vec::new()));
                cancelled = true;
            }
            match replies.recv_timeout(TICK) {
                Ok(frame) => match io_result(frame, &mut host)? {
                    Some(reply) => return Ok(reply),
                    None => continue,
                },
                Err(RecvTimeoutError::Disconnected) => return Err(self.unloaded()),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    pub(super) fn write(&self, frame: Frame) {
        let _ = self.commands.send(Command::Write(frame));
    }

    pub(super) fn stop(&self) {
        let _ = self.commands.send(Command::Stop);
        if let Some(supervisor) = self.supervisor.lock().unwrap_or_else(|error| error.into_inner()).take() {
            let _ = supervisor.join();
        }
    }

    pub(super) fn pause(&self, pause: bool) {
        let (ack, done) = mpsc::sync_channel(0);
        if self.commands.send(Command::Pause(pause, ack)).is_ok() {
            let _ = done.recv();
        }
    }

    fn unloaded(&self) -> String {
        format!("plugin service {} is unloaded; load {} again before computing this node", self.set, self.set)
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Running {
    child: ManagedChild,
    frames: Receiver<Frame>,
    writer: Sender<Frame>,
    active: Option<Active>,
    detached: HashMap<u64, Detached>,
    rpcs: HashMap<u64, Sender<Result<Json, Json>>>,
    peer: ControlPeer,
    born: Instant,
}

impl Running {
    fn new(worker: Worker) -> Self {
        static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
        let Worker { child, mut stdin, frames, .. } = worker;
        let (writer, writes) = mpsc::channel::<Frame>();
        thread::spawn(move || {
            while let Ok((header, payload)) = writes.recv() {
                if super::wire::write_frame(&mut stdin, &header, &payload).is_err() || header["op"] == "bye" {
                    break;
                }
            }
        });
        let peer = ControlPeer {
            generation: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
            writer: writer.clone(),
            live: Arc::new(AtomicBool::new(true)),
        };
        Self {
            child,
            frames,
            writer,
            active: None,
            detached: HashMap::new(),
            rpcs: HashMap::new(),
            peer,
            born: Instant::now(),
        }
    }

    fn write(&self, frame: Frame) {
        let _ = self.writer.send(frame);
    }

    fn drain(&mut self, control: &mpsc::SyncSender<ControlMessage>) -> bool {
        let now = Instant::now();
        self.detached.retain(|_, run| run.tick(now));
        for _ in 0..128 {
            let frame = match self.frames.try_recv() {
                Ok(frame) => frame,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => return false,
            };
            if matches!(frame.0["op"].as_str(), Some("control" | "control_cancel")) {
                if let Some(id) = frame.0["id"].as_u64() {
                    if frame.0["op"] == "control_cancel" {
                        // A cancellation is never dropped on a full queue:
                        // wait for the control consumer to make room.
                        let _ = control.send(ControlMessage::Cancel(self.peer.clone(), id));
                    } else {
                        let request = frame.0["request"].clone();
                        let incoming = ControlMessage::Request(self.peer.clone(), id, request.clone());
                        let reply_error = |message: &str| {
                            self.peer.reply(
                                id,
                                json!({"jsonrpc":"2.0","id":request["id"],"error":rpc_error(-32004, message)}),
                            );
                        };
                        match control.try_send(incoming) {
                            Ok(()) => {}
                            Err(TrySendError::Full(_)) => reply_error("plugin control queue is full"),
                            Err(TrySendError::Disconnected(_)) => {
                                reply_error("plugin control connection is closed")
                            }
                        }
                    }
                }
            } else if frame.0["op"] == "rpc_result" {
                if let Some(reply) = frame.0["id"].as_u64().and_then(|id| self.rpcs.remove(&id)) {
                    let result = if let Some(error) = frame.0.get("error").filter(|error| !error.is_null()) {
                        Err(error.clone())
                    } else if let Some(result) = frame.0.get("result") {
                        Ok(result.clone())
                    } else {
                        Err(rpc_error(-32603, "plugin RPC returned neither result nor error"))
                    };
                    let _ = reply.send(result);
                }
            } else if frame.0["op"] == "detached" {
                self.detach(frame);
            } else if let Some(instance) = frame.0["instance"].as_u64() {
                if let Some(run) = self.detached.get_mut(&instance) {
                    if let Err(error) = run.receive(frame) {
                        run.fail(error);
                    }
                } else if self.active.as_ref().is_some_and(|active| active.instance == Some(instance)) {
                    self.ordinary(frame);
                }
            } else {
                self.ordinary(frame);
            }
        }
        true
    }

    fn detach(&mut self, frame: Frame) {
        let Some(active) = self.active.take() else { return };
        let instance = frame.0["instance"].as_u64();
        match (active.instance, instance, active.live) {
            (Some(expected), Some(instance), Some(live)) if expected == instance => {
                self.detached.insert(instance, Detached::new(live, Instant::now()));
                let _ = active.reply.send(frame);
            }
            _ => reject(active.reply, "unexpected detached response without a matching live compute"),
        }
    }

    fn ordinary(&mut self, frame: Frame) {
        if let Some(active) = &self.active {
            let ordinary = matches!(
                frame.0["op"].as_str(),
                Some("status" | "progress" | "set_state" | "display" | "stream" | "pulse")
            );
            let _ = active.reply.send(frame);
            if !ordinary {
                self.active = None;
            }
        }
    }

    fn exchange(&mut self, frame: Frame, active: Active) {
        if active.instance.is_some_and(|instance| self.detached.contains_key(&instance)) {
            reject(active.reply, "the previous detached run is still finishing");
            return;
        }
        self.active = Some(active);
        self.write(frame);
    }

    fn stop(mut self, restarting: bool) {
        self.peer.live.store(false, Ordering::Release);
        if !restarting {
            self.write((json!({"op":"bye"}), Vec::new()));
            let deadline = Instant::now() + Duration::from_millis(250);
            while Instant::now() < deadline {
                if self.child.try_wait().ok().flatten().is_some() {
                    break;
                }
                thread::sleep(TICK);
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(active) = self.active {
            let message = if restarting {
                "plugin service process exited; restarting"
            } else {
                "plugin service was unloaded; load its set again"
            };
            reject(active.reply, message);
        }
        for run in self.detached.values_mut() {
            run.fail("interrupted: the plugin service stopped before the detached run finished");
        }
        while !self.detached.is_empty() {
            self.detached.retain(|_, run| run.tick(Instant::now()));
            if !self.detached.is_empty() {
                thread::sleep(TICK);
            }
        }
    }
}

fn reject(reply: Sender<Frame>, message: &str) {
    let _ = reply.send((json!({"op":"error","message":message}), Vec::new()));
}

/// Hand queued exchanges to *child* while it is free: one at a time
/// (a refused exchange leaves it free, so the next is tried too).
fn pump_pending(pending: &mut VecDeque<(Frame, Active)>, child: &mut Running) {
    while child.active.is_none() {
        let Some((frame, active)) = pending.pop_front() else { break };
        child.exchange(frame, active);
    }
}

fn supervise(
    set: &str,
    launch: Launch,
    inbox: Receiver<Command>,
    ready: mpsc::SyncSender<Result<(Version, Vec<Declaration>), String>>,
    control: mpsc::SyncSender<ControlMessage>,
) {
    let (worker, declarations) = match launch.describe() {
        Ok(opened) => opened,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let version = worker.version;
    let mut running = Some(Running::new(worker));
    let mut pending: VecDeque<(Frame, Active)> = VecDeque::new();
    let mut retry_at = Instant::now();
    let mut backoff = MIN_BACKOFF;
    let mut paused = false;
    if ready.send(Ok((version, declarations))).is_err() {
        running.unwrap().stop(false);
        return;
    }
    loop {
        if let Some(child) = running.as_mut() {
            if !child.drain(&control) {
                let child = running.take().unwrap();
                if child.born.elapsed() >= MAX_BACKOFF {
                    backoff = MIN_BACKOFF;
                }
                child.stop(true);
                retry_at = Instant::now() + backoff;
                backoff = (2 * backoff).min(MAX_BACKOFF);
            } else {
                pump_pending(&mut pending, child);
            }
        } else if !paused && Instant::now() >= retry_at {
            match launch.describe() {
                Ok((worker, _)) => {
                    let mut child = Running::new(worker);
                    pump_pending(&mut pending, &mut child);
                    running = Some(child);
                }
                Err(error) => {
                    while let Some((_, active)) = pending.pop_front() {
                        reject(active.reply, &format!("plugin service {set} could not restart: {error}"));
                    }
                    retry_at = Instant::now() + backoff;
                    backoff = (2 * backoff).min(MAX_BACKOFF);
                }
            }
        }
        match inbox.recv_timeout(TICK) {
            Ok(Command::Exchange(frame, active)) => match &mut running {
                Some(child) if !paused && child.active.is_none() => child.exchange(frame, active),
                _ => pending.push_back((frame, active)),
            },
            Ok(Command::Write(frame)) => {
                if let Some(child) = &running {
                    child.write(frame);
                }
            }
            Ok(Command::Rpc(id, frame, reply)) => match &mut running {
                Some(child) => {
                    child.rpcs.insert(id, reply);
                    child.write(frame);
                }
                None => {
                    let _ = reply.send(Err(rpc_error(-32004, "plugin service is restarting")));
                }
            },
            Ok(Command::CancelRpc(id)) => {
                if let Some(child) = &mut running
                    && child.rpcs.remove(&id).is_some()
                {
                    child.write((json!({"op":"rpc_cancel","id":id}), Vec::new()));
                }
            }
            Ok(Command::Pause(pause, ack)) => {
                paused = pause;
                if paused {
                    if let Some(child) = running.take() {
                        child.stop(false);
                    }
                    // Pending exchanges stay queued for the resumed service.
                } else {
                    retry_at = Instant::now();
                }
                let _ = ack.send(());
            }
            Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => {
                if let Some(child) = running {
                    child.stop(false);
                }
                while let Some((_, active)) = pending.pop_front() {
                    reject(active.reply, &format!("plugin service {set} is unloaded"));
                }
                break;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}
