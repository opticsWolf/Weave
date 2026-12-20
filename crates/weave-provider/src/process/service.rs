// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! One child, supervised for the life of a loaded set.

use super::{io_result, Declaration, Frame, Host, Launch, Worker};
use serde_json::json;
use std::process::Child;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Mutex;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(5);
const MIN_BACKOFF: Duration = Duration::from_millis(100);
const MAX_BACKOFF: Duration = Duration::from_secs(5);

enum Command {
    Exchange(Frame, Sender<Frame>),
    Write(Frame),
    Pause(bool, mpsc::SyncSender<()>),
    Stop,
}

pub(super) struct Service {
    set: String,
    commands: Sender<Command>,
    supervisor: Mutex<Option<JoinHandle<()>>>,
    ordinary: Mutex<()>,
}

impl Service {
    pub(super) fn start(set: &str, launch: Launch) -> Result<(Self, u32, Vec<Declaration>), String> {
        let (commands, inbox) = mpsc::channel();
        let (ready, greeting) = mpsc::sync_channel(0);
        let supervisor = thread::Builder::new()
            .name(format!("weave-service-{set}"))
            .spawn(move || supervise(launch, inbox, ready))
            .map_err(|error| error.to_string())?;
        let (minor, declarations) = greeting.recv().map_err(|error| error.to_string())??;
        Ok((
            Self {
                set: set.to_string(),
                commands,
                supervisor: Mutex::new(Some(supervisor)),
                ordinary: Mutex::new(()),
            },
            minor,
            declarations,
        ))
    }

    pub(super) fn request(&self, frame: Frame, mut host: Option<&mut dyn Host>) -> Result<Frame, String> {
        let _ordinary = self.ordinary.lock().unwrap_or_else(|error| error.into_inner());
        let (reply, replies) = mpsc::channel();
        let instance = frame.0.get("instance").cloned();
        self.commands.send(Command::Exchange(frame, reply)).map_err(|_| self.unloaded())?;
        let mut cancelled = false;
        loop {
            match replies.recv_timeout(TICK) {
                Ok(frame) => match io_result(frame, &mut host)? {
                    Some(reply) => return Ok(reply),
                    None => continue,
                },
                Err(RecvTimeoutError::Disconnected) => return Err(self.unloaded()),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if !cancelled && host.as_deref().is_some_and(Host::cancelled) {
                let mut header = json!({"op":"cancel"});
                if let Some(instance) = &instance {
                    header["instance"] = instance.clone();
                }
                self.write((header, Vec::new()));
                cancelled = true;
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
    child: Child,
    frames: Receiver<Frame>,
    writer: Sender<Frame>,
    active: Option<Sender<Frame>>,
    born: Instant,
}

impl Running {
    fn new(worker: Worker) -> Self {
        let Worker { child, mut stdin, frames, .. } = worker;
        let (writer, writes) = mpsc::channel::<Frame>();
        thread::spawn(move || {
            while let Ok((header, payload)) = writes.recv() {
                if super::wire::write_frame(&mut stdin, &header, &payload).is_err() || header["op"] == "bye" {
                    break;
                }
            }
        });
        Self { child, frames, writer, active: None, born: Instant::now() }
    }

    fn write(&self, frame: Frame) {
        let _ = self.writer.send(frame);
    }

    fn drain(&mut self) -> bool {
        for _ in 0..128 {
            let frame = match self.frames.try_recv() {
                Ok(frame) => frame,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => return false,
            };
            if let Some(reply) = &self.active {
                let ordinary = matches!(
                    frame.0["op"].as_str(),
                    Some("status" | "progress" | "set_state" | "display" | "stream" | "pulse")
                );
                let _ = reply.send(frame);
                if !ordinary {
                    self.active = None;
                }
            }
        }
        true
    }

    fn stop(mut self, restarting: bool) {
        if !restarting {
            self.write((json!({"op":"bye"}), Vec::new()));
            let deadline = Instant::now() + Duration::from_millis(250);
            while Instant::now() < deadline {
                if self.child.try_wait().ok().flatten().is_some() {
                    return;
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
            let _ = active.send((json!({"op":"error","message":message}), Vec::new()));
        }
    }
}

fn supervise(
    launch: Launch,
    inbox: Receiver<Command>,
    ready: mpsc::SyncSender<Result<(u32, Vec<Declaration>), String>>,
) {
    let (worker, declarations) = match launch.describe() {
        Ok(opened) => opened,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let minor = worker.minor;
    let mut running = Some(Running::new(worker));
    let mut pending = None;
    let mut retry_at = Instant::now();
    let mut backoff = MIN_BACKOFF;
    let mut paused = false;
    if ready.send(Ok((minor, declarations))).is_err() {
        running.unwrap().stop(false);
        return;
    }
    loop {
        if let Some(child) = running.as_mut() {
            if !child.drain() {
                let child = running.take().unwrap();
                if child.born.elapsed() >= MAX_BACKOFF {
                    backoff = MIN_BACKOFF;
                }
                child.stop(true);
                retry_at = Instant::now() + backoff;
                backoff = (2 * backoff).min(MAX_BACKOFF);
            }
        } else if !paused && Instant::now() >= retry_at {
            match launch.describe() {
                Ok((worker, _)) => {
                    let mut child = Running::new(worker);
                    if let Some((frame, reply)) = pending.take() {
                        child.active = Some(reply);
                        child.write(frame);
                    }
                    running = Some(child);
                }
                Err(_) => {
                    retry_at = Instant::now() + backoff;
                    backoff = (2 * backoff).min(MAX_BACKOFF);
                }
            }
        }
        match inbox.recv_timeout(TICK) {
            Ok(Command::Exchange(frame, reply)) => match &mut running {
                Some(child) => {
                    child.active = Some(reply);
                    child.write(frame);
                }
                None if !paused => pending = Some((frame, reply)),
                None => {}
            },
            Ok(Command::Write(frame)) => {
                if let Some(child) = &running {
                    child.write(frame);
                }
            }
            Ok(Command::Pause(pause, ack)) => {
                paused = pause;
                if paused {
                    if let Some(child) = running.take() {
                        child.stop(false);
                    }
                    pending = None;
                } else {
                    retry_at = Instant::now();
                }
                let _ = ack.send(());
            }
            Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => {
                if let Some(child) = running {
                    child.stop(false);
                }
                break;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}
