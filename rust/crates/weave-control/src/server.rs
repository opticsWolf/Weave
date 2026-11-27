// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Transports: newline-delimited JSON over stdio or TCP, one message a
//! line, served from a queue.
//!
//! Reading and writing run on threads of their own; requests wait in a
//! queue until the host handles them with [`Server::poll`] (a GUI calls it
//! from its frame or timer on its own thread, so the graph is only ever
//! touched there) or [`Server::serve`] (a headless host blocks on it). A
//! connection speaks the control API's JSON-RPC, or MCP ([`Protocol`]).
//!
//! A JSON-RPC client may `events.subscribe` (from a sequence number): from
//! then on the server sends it `weave.events` notifications with what
//! changed after each request it handles. `events.unsubscribe` stops them.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use serde_json::{json, Value as J};

use crate::{mcp, Control, Session};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    /// `weave-control` JSON-RPC.
    Control,
    /// MCP tools over the same methods.
    Mcp,
}

enum Incoming {
    Opened { conn: u64, out: Sender<String>, protocol: Protocol, writer: thread::JoinHandle<()> },
    Message { conn: u64, text: String },
    Closed { conn: u64 },
}

struct Conn {
    out: Sender<String>,
    writer: Option<thread::JoinHandle<()>>,
    protocol: Protocol,
    /// Sends `weave.events` after this sequence number, if subscribed.
    subscribed: Option<u64>,
}

/// A control server: connections in, one queue of requests out.
pub struct Server {
    tx: Sender<Incoming>,
    rx: Receiver<Incoming>,
    conns: HashMap<u64, Conn>,
    next: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Whether a connection was ever opened (`serve` returns once all close).
    opened: bool,
}

impl Default for Server {
    fn default() -> Self {
        Self::new()
    }
}

impl Server {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Server { tx, rx, conns: HashMap::new(), next: Default::default(), opened: false }
    }

    fn conn_id(&self) -> u64 {
        self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
    }

    /// Serve one connection over a reader and a writer (stdio, a pipe, a
    /// socket). Returns its id.
    pub fn attach<R, W>(&self, reader: R, writer: W, protocol: Protocol) -> u64
    where
        R: std::io::Read + Send + 'static,
        W: Write + Send + 'static,
    {
        attach(self.tx.clone(), self.conn_id(), reader, writer, protocol)
    }

    /// Serve standard input and output.
    pub fn attach_stdio(&self, protocol: Protocol) -> u64 {
        self.attach(std::io::stdin(), std::io::stdout(), protocol)
    }

    /// Accept connections on `addr` (`127.0.0.1:0` picks a free port);
    /// returns the address it listens on.
    pub fn listen_tcp(&self, addr: &str, protocol: Protocol) -> std::io::Result<SocketAddr> {
        let listener = TcpListener::bind(addr)?;
        let local = listener.local_addr()?;
        let (tx, next) = (self.tx.clone(), self.next.clone());
        thread::Builder::new().name("weave-control-accept".into()).spawn(move || {
            for stream in listener.incoming().flatten() {
                let conn = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                let Ok(reader) = stream.try_clone() else { continue };
                attach::<TcpStream, TcpStream>(tx.clone(), conn, reader, stream, protocol);
            }
        })?;
        Ok(local)
    }

    /// Handle what is queued, without waiting. Returns how many messages
    /// were handled.
    pub fn poll(&mut self, control: &mut Control, session: &mut dyn Session) -> usize {
        let mut handled = 0;
        while let Ok(incoming) = self.rx.try_recv() {
            handled += self.dispatch(incoming, control, session);
        }
        if control.evaluating() && control.tick(session) {
            self.notify(control);
        }
        handled
    }

    /// Handle messages until every connection has closed (or, with
    /// `idle`, until nothing arrived for that long). For a headless host.
    /// While background jobs are active, ticks [`Control::tick`] every 25 ms
    /// so `events.subscribe` clients receive live updates at `>= 20 Hz`.
    pub fn serve(&mut self, control: &mut Control, session: &mut dyn Session, idle: Option<Duration>) {
        const LIVE_TICK: Duration = Duration::from_millis(25);
        let mut last_msg = std::time::Instant::now();
        let mut last_tick = std::time::Instant::now();
        loop {
            let wait = if control.evaluating() {
                let until_tick = LIVE_TICK.saturating_sub(last_tick.elapsed());
                Some(match idle {
                    Some(limit) => until_tick.min(limit.saturating_sub(last_msg.elapsed())),
                    None => until_tick,
                })
            } else {
                idle.map(|limit| limit.saturating_sub(last_msg.elapsed()))
            };
            let incoming = match wait {
                Some(timeout) => match self.rx.recv_timeout(timeout) {
                    Ok(i) => Some(i),
                    Err(RecvTimeoutError::Timeout) => {
                        if control.evaluating() {
                            last_tick = std::time::Instant::now();
                            if control.tick(session) {
                                self.notify(control);
                            }
                            if idle.is_some_and(|limit| last_msg.elapsed() >= limit) {
                                return;
                            }
                            continue;
                        }
                        return;
                    }
                    Err(RecvTimeoutError::Disconnected) => return,
                },
                None => match self.rx.recv() {
                    Ok(i) => Some(i),
                    Err(_) => return,
                },
            };
            if let Some(incoming) = incoming {
                last_msg = std::time::Instant::now();
                self.dispatch(incoming, control, session);
                if control.evaluating() && last_tick.elapsed() >= LIVE_TICK {
                    last_tick = std::time::Instant::now();
                    if control.tick(session) {
                        self.notify(control);
                    }
                }
                if self.opened && self.conns.is_empty() {
                    return;
                }
            }
        }
    }

    /// Connections open now.
    pub fn connections(&self) -> usize {
        self.conns.len()
    }

    /// Whether a connection was ever opened.
    pub fn served(&self) -> bool {
        self.opened
    }

    fn dispatch(&mut self, incoming: Incoming, control: &mut Control, session: &mut dyn Session) -> usize {
        match incoming {
            Incoming::Opened { conn, out, protocol, writer } => {
                self.opened = true;
                self.conns.insert(conn, Conn { out, writer: Some(writer), protocol, subscribed: None });
                0
            }
            Incoming::Closed { conn } => {
                // The writer ends once its queue is dropped: let it write
                // what is queued (the replies to the last requests) first.
                if let Some(mut c) = self.conns.remove(&conn) {
                    let writer = c.writer.take();
                    drop(c);
                    if let Some(w) = writer {
                        let _ = w.join();
                    }
                }
                0
            }
            Incoming::Message { conn, text } => {
                let Some(protocol) = self.conns.get(&conn).map(|c| c.protocol) else { return 0 };
                let reply = match protocol {
                    Protocol::Mcp => match serde_json::from_str::<J>(&text) {
                        Ok(msg) => mcp::handle(control, session, &msg).map(|r| r.to_string()),
                        Err(e) => Some(
                            json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}})
                                .to_string(),
                        ),
                    },
                    Protocol::Control => self.control_message(conn, &text, control, session),
                };
                if let (Some(reply), Some(c)) = (reply, self.conns.get(&conn)) {
                    let _ = c.out.send(reply);
                }
                self.notify(control);
                1
            }
        }
    }

    /// `events.subscribe` / `events.unsubscribe` are the connection's;
    /// everything else is the dispatcher's.
    fn control_message(
        &mut self,
        conn: u64,
        text: &str,
        control: &mut Control,
        session: &mut dyn Session,
    ) -> Option<String> {
        if let Ok(msg) = serde_json::from_str::<J>(text) {
            let method = msg.get("method").and_then(J::as_str).unwrap_or("");
            if method == "events.subscribe" || method == "events.unsubscribe" {
                let since = msg["params"]["since"].as_u64().unwrap_or_else(|| control.last_seq());
                if let Some(c) = self.conns.get_mut(&conn) {
                    c.subscribed = (method == "events.subscribe").then_some(since);
                }
                let id = msg.get("id").cloned()?;
                return Some(json!({"jsonrpc": "2.0", "id": id, "result": {"since": since}}).to_string());
            }
        }
        control.handle_text(session, text)
    }

    fn notify(&mut self, control: &Control) {
        let last = control.last_seq();
        for c in self.conns.values_mut() {
            let Some(since) = c.subscribed else { continue };
            if since >= last {
                continue;
            }
            let events = control.events_since(since);
            c.subscribed = Some(last);
            let note = json!({"jsonrpc": "2.0", "method": "weave.events", "params": {"events": events, "last": last}});
            let _ = c.out.send(note.to_string());
        }
    }
}

fn attach<R, W>(tx: Sender<Incoming>, conn: u64, reader: R, mut writer: W, protocol: Protocol) -> u64
where
    R: std::io::Read + Send + 'static,
    W: Write + Send + 'static,
{
    let (out_tx, out_rx) = channel::<String>();
    let handle = thread::Builder::new()
        .name(format!("weave-control-write-{conn}"))
        .spawn(move || {
            for line in out_rx {
                let wrote = writer.write_all(line.as_bytes()).and_then(|_| writer.write_all(b"\n"));
                if wrote.and_then(|_| writer.flush()).is_err() {
                    break;
                }
            }
        })
        .expect("spawn writer");
    let _ = tx.send(Incoming::Opened { conn, out: out_tx, protocol, writer: handle });
    thread::Builder::new()
        .name(format!("weave-control-read-{conn}"))
        .spawn(move || {
            for line in BufReader::new(reader).lines() {
                let Ok(line) = line else { break };
                if line.trim().is_empty() {
                    continue;
                }
                if tx.send(Incoming::Message { conn, text: line }).is_err() {
                    return;
                }
            }
            let _ = tx.send(Incoming::Closed { conn });
        })
        .expect("spawn reader");
    conn
}
