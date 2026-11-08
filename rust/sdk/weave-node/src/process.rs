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

use std::io::{self, BufReader, BufWriter, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value as Json};

use crate::wire::{self, Outgoing};
use crate::{Ctx, Host, Inputs, Plugin};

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
}

fn error(out: &Out, message: &str) {
    send(out, &json!({"op": "error", "message": message}), &[]);
}

/// Serve *plugin* until the host says `bye` or closes the pipe.
pub fn serve(plugin: &'static Plugin) -> ! {
    let out: Out = Arc::new(Mutex::new(protocol_out()));
    if let Some(n) = std::env::var("WEAVE_NODE_THREADS").ok().and_then(|t| t.parse::<usize>().ok()) {
        crate::set_threads(n);
    }
    send(&out, &json!({"op": "hello", "revision": crate::REVISION, "pid": std::process::id(),
                       "crate": plugin.name, "version": plugin.version}), &[]);

    // A reader thread, so a cancel arrives while a compute runs.
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel::<(Json, Vec<u8>)>();
    {
        let cancel = cancel.clone();
        std::thread::spawn(move || {
            let mut input = BufReader::new(io::stdin());
            while let Ok(Some((header, payload))) = wire::read_frame(&mut input as &mut dyn Read) {
                if header["op"] == "cancel" {
                    cancel.store(true, Ordering::Relaxed);
                } else if tx.send((header, payload)).is_err() {
                    break;
                }
            }
        });
    }

    while let Ok((header, payload)) = rx.recv() {
        match header["op"].as_str().unwrap_or("") {
            "describe" => send(&out, &json!({"op": "declarations", "declarations": plugin.declarations()}), &[]),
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
                    let mut host = ProcHost { out: out.clone(), cancel: cancel.clone() };
                    let mut ctx = Ctx::new(&mut host, state);
                    let outputs = plugin.compute(kind, &Inputs::new(ports, params), &mut ctx)?;
                    let mut outgoing = Outgoing::new();
                    let values = outgoing.values(&outputs.0).inspect_err(|_| outgoing.discard())?;
                    Ok((values, outgoing))
                };
                match run() {
                    Ok((values, outgoing)) => send(&out, &json!({"op": "result", "outputs": values}), &outgoing.payload),
                    Err(message) => error(&out, &message),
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
            "bye" => break,
            other => error(&out, &format!("{other:?} is not an op of weave-node 1.1")),
        }
    }
    let _ = out.lock().map(|mut w| w.flush());
    std::process::exit(0)
}
