// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! One child, supervised for the life of a loaded set.

use super::{
    Declaration, Frame, Host, Launch, Version, Worker, detached::Detached, io_result, lifetime::ManagedChild,
};
use serde_json::{Value as Json, json};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use weave_core::node::LiveHandle;

const TICK: Duration = Duration::from_millis(5);
const MIN_BACKOFF: Duration = Duration::from_millis(100);
const MAX_BACKOFF: Duration = Duration::from_secs(5);
const CANCEL_GRACE: Duration = Duration::from_secs(5);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
const CONTROL_QUEUE_LIMIT: usize = 256;
const CONTROL_BATCH_LIMIT: usize = 128;

/// RPC ids for one service child; shared by endpoint calls and the startup
/// notification so the two never collide.
static NEXT_RPC: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
struct ControlQueue {
    requests: VecDeque<ControlMessage>,
    cancels: VecDeque<ControlMessage>,
}

impl ControlQueue {
    fn push_request(&mut self, message: ControlMessage) -> Result<(), ()> {
        if self.requests.len() >= CONTROL_QUEUE_LIMIT {
            return Err(());
        }
        self.requests.push_back(message);
        Ok(())
    }

    /// Never blocks or drops a cancellation. If the matching request is still
    /// queued, removes it and returns its JSON request so the caller can reply
    /// cancelled immediately without waiting for `take_control`; otherwise
    /// queues the cancel in the priority side-channel drained on every poll.
    fn push_cancel(&mut self, peer: ControlPeer, id: u64) -> Option<Json> {
        if let Some(index) = self.requests.iter().position(|message| {
            matches!(message, ControlMessage::Request(p, req_id, _) if p.generation == peer.generation && *req_id == id)
        }) && let Some(ControlMessage::Request(_, _, request)) = self.requests.remove(index)
        {
            return Some(request);
        }
        self.cancels.push_back(ControlMessage::Cancel(peer, id));
        None
    }

    fn take(&mut self) -> Vec<ControlMessage> {
        let mut out = Vec::with_capacity(self.cancels.len() + self.requests.len().min(CONTROL_BATCH_LIMIT));
        out.extend(self.cancels.drain(..));
        for _ in 0..CONTROL_BATCH_LIMIT {
            let Some(request) = self.requests.pop_front() else { break };
            out.push(request);
        }
        out
    }
}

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
    control: Arc<Mutex<ControlQueue>>,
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
        self.control.lock().unwrap_or_else(|e| e.into_inner()).take()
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
        let id = NEXT_RPC.fetch_add(1, Ordering::Relaxed);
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
    control: Arc<Mutex<ControlQueue>>,
}

impl Service {
    pub(super) fn endpoint(&self) -> ServiceEndpoint {
        ServiceEndpoint { commands: self.commands.clone(), control: self.control.clone() }
    }

    pub(super) fn start(set: &str, launch: Launch) -> Result<(Self, Version, Vec<Declaration>), String> {
        let (commands, inbox) = mpsc::channel();
        let control = Arc::new(Mutex::new(ControlQueue::default()));
        let control_out = control.clone();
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
                control,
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
        self.wait_for_reply(replies, instance, &mut host, CANCEL_GRACE)
    }

    fn wait_for_reply(
        &self,
        replies: Receiver<Frame>,
        instance: Option<u64>,
        host: &mut Option<&mut dyn Host>,
        cancel_grace: Duration,
    ) -> Result<Frame, String> {
        let mut cancelled_at: Option<Instant> = None;
        loop {
            if cancelled_at.is_none() && host.as_deref().is_some_and(Host::cancelled) {
                let mut header = json!({"op":"cancel"});
                if let Some(instance) = instance {
                    header["instance"] = json!(instance);
                }
                self.write((header, Vec::new()));
                cancelled_at = Some(Instant::now());
            }
            if cancelled_at.is_some_and(|at| at.elapsed() >= cancel_grace) {
                return Err(format!(
                    "cancelled: plugin service {} did not acknowledge cancellation within {:?}",
                    self.set, cancel_grace
                ));
            }
            match replies.recv_timeout(TICK) {
                Ok(frame) => match io_result(frame, host)? {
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
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
        let (writer, writes) = mpsc::channel::<Frame>();
        let _ = thread::Builder::new().name(format!("weave-service-writer-{generation}")).spawn(move || {
            while let Ok((header, payload)) = writes.recv() {
                if super::wire::write_frame(&mut stdin, &header, &payload).is_err() || header["op"] == "bye" {
                    break;
                }
            }
        });
        let peer = ControlPeer { generation, writer: writer.clone(), live: Arc::new(AtomicBool::new(true)) };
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

    /// Tell a freshly started service child whatever its host announces, as a
    /// background RPC whose reply is ignored. Sent again on every restart.
    fn announce(&self, launch: &Launch) {
        if let Some((method, params)) = &launch.startup_rpc {
            let id = NEXT_RPC.fetch_add(1, Ordering::Relaxed);
            self.write((json!({"op": "rpc", "id": id, "method": method, "params": params}), Vec::new()));
        }
    }

    fn drain(&mut self, control: &Mutex<ControlQueue>) -> bool {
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
                        let cancelled_request = control
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push_cancel(self.peer.clone(), id);
                        if let Some(request) = cancelled_request {
                            self.peer.reply(
                                id,
                                json!({"jsonrpc":"2.0","id":request["id"],"error":rpc_error(-32800, "plugin control request cancelled")}),
                            );
                        }
                    } else {
                        let request = frame.0["request"].clone();
                        let incoming = ControlMessage::Request(self.peer.clone(), id, request.clone());
                        let pushed = control.lock().unwrap_or_else(|e| e.into_inner()).push_request(incoming);
                        if pushed.is_err() {
                            self.peer.reply(
                                id,
                                json!({"jsonrpc":"2.0","id":request["id"],"error":rpc_error(-32004, "plugin control queue is full")}),
                            );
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
            let deadline = Instant::now() + SHUTDOWN_GRACE;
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
    control: Arc<Mutex<ControlQueue>>,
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
    if let Some(child) = running.as_mut() {
        child.announce(&launch);
    }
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
                    child.announce(&launch);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as ProcessCommand;

    fn test_running() -> (Running, Sender<Frame>, Receiver<Frame>) {
        let command = if cfg!(windows) {
            let mut c = ProcessCommand::new("cmd");
            c.args(["/c", "exit"]);
            c
        } else {
            ProcessCommand::new("true")
        };
        let child = super::super::lifetime::spawn(command, false).expect("spawn test child");
        let (frames_tx, frames_rx) = mpsc::channel();
        let (writer_tx, writer_rx) = mpsc::channel();
        let peer =
            ControlPeer { generation: 7, writer: writer_tx.clone(), live: Arc::new(AtomicBool::new(true)) };
        let running = Running {
            child,
            frames: frames_rx,
            writer: writer_tx,
            active: None,
            detached: HashMap::new(),
            rpcs: HashMap::new(),
            peer,
            born: Instant::now(),
        };
        (running, frames_tx, writer_rx)
    }

    #[test]
    fn drain_does_not_block_on_control_cancel_when_request_queue_is_full() {
        let (mut running, frames_tx, writer_rx) = test_running();
        let control = Mutex::new(ControlQueue::default());
        {
            let mut queue = control.lock().unwrap();
            for id in 0..CONTROL_QUEUE_LIMIT as u64 {
                queue
                    .push_request(ControlMessage::Request(
                        running.peer.clone(),
                        id,
                        json!({"jsonrpc":"2.0","id":id,"method":"graph.summary"}),
                    ))
                    .expect("queue has room");
            }
        }

        // Send an extra request (rejected), a cancel for an in-flight request
        // (queued in the priority cancel lane), and a cancel for a queued
        // request (evicts it and replies cancelled immediately).
        frames_tx
            .send((
                json!({"op":"control","id":999,"request":{"jsonrpc":"2.0","id":999,"method":"graph.summary"}}),
                Vec::new(),
            ))
            .unwrap();
        frames_tx.send((json!({"op":"control_cancel","id":500}), Vec::new())).unwrap();
        frames_tx.send((json!({"op":"control_cancel","id":200}), Vec::new())).unwrap();

        let (done_tx, done_rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            let alive = running.drain(&control);
            let _ = done_tx.send((alive, control.into_inner().unwrap().take()));
            running.stop(false);
        });
        let (alive, drained) = done_rx.recv_timeout(Duration::from_secs(2)).expect("drain must not block");
        assert!(alive);
        handle.join().unwrap();

        // Priority cancel for in-flight id 500 arrives first, before waiting requests.
        assert!(matches!(drained.first(), Some(ControlMessage::Cancel(_, 500))));
        // Queued request id 200 was removed rather than left waiting.
        assert!(!drained.iter().any(|m| matches!(m, ControlMessage::Request(_, 200, _))));

        let replies: Vec<Json> = writer_rx.try_iter().map(|(h, _)| h).collect();
        assert!(
            replies.iter().any(|r| r["id"] == 999 && r["response"]["error"]["code"] == -32004),
            "full queue still rejects extra requests: {replies:?}"
        );
        assert!(
            replies.iter().any(|r| r["id"] == 200 && r["response"]["error"]["code"] == -32800),
            "cancelling a queued request replies cancelled: {replies:?}"
        );
    }

    #[test]
    fn wait_for_reply_stops_after_cancel_grace_when_child_ignores_cancel() {
        struct CancelledHost;
        impl Host for CancelledHost {
            fn display(&mut self, _: &str, _: &weave_protocol::Value) {}
            fn progress(&mut self, _: f32) {}
            fn set_state(&mut self, _: &str) {}
            fn stream(&mut self, _: &str, _: &weave_protocol::Value) {}
            fn pulse(&mut self, _: &str) {}
            fn cancelled(&self) -> bool {
                true
            }
        }

        let (commands, inbox) = mpsc::channel();
        let service = Service {
            set: "stuck".into(),
            commands,
            supervisor: Mutex::new(None),
            ordinary: Mutex::new(()),
            control: Arc::new(Mutex::new(ControlQueue::default())),
        };
        let (_reply_tx, reply_rx) = mpsc::channel::<Frame>();
        let mut host_impl = CancelledHost;
        let mut host: Option<&mut dyn Host> = Some(&mut host_impl);
        let error = service
            .wait_for_reply(reply_rx, Some(11), &mut host, Duration::from_millis(30))
            .expect_err("must stop waiting after cancel grace");
        assert!(error.contains("cancelled") && error.contains("stuck"), "{error}");
        let sent = inbox.try_recv().expect("cancel frame queued");
        assert!(
            matches!(sent, Command::Write((header, _)) if header["op"] == "cancel" && header["instance"] == 11)
        );
    }
}
