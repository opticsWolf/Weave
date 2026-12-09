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
//! A pipe of this process's own (stdio, a test's pipe) is trusted: it can
//! call every method. A socket is not: it binds loopback unless told
//! otherwise, asks for the launch's token in its first message, reads
//! bounded lines that must start with `{` (so an HTTP request can never be
//! read as a JSON-RPC body, and a batch is refused with an error reply rather
//! than dispatched), and may call `plugins.*` or a custom namespace
//! only when its [`TcpConfig`] says so.
//!
//! Both queues are bounded ([`SERVER_QUEUE`], [`OUT_QUEUE`]), so neither a
//! flood of requests nor a socket that stops reading can grow this
//! process's memory: a socket whose writer will not drain is given up, socket
//! and all. A pipe is not given up at all -- it has no socket to shut, so
//! ending one would leave the peer waiting on a reply that never comes -- its
//! reply waits for the writer instead. An `events.subscribe` note is never
//! worth a connection: one that does not fit is skipped and resent by the next
//! tick, because notes resume from a sequence number. A connection that was
//! told to close takes nothing more either, so nothing pipelined behind that
//! reply runs.
//!
//! A JSON-RPC client may `events.subscribe` (from a sequence number): from
//! then on the server sends it `weave.events` notifications with what
//! changed after each request it handles. `events.unsubscribe` stops them.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value as J};

use crate::{is_builtin_namespace, mcp, Control, RpcError, Session};

/// The longest line served when a [`TcpConfig`] names none: 16 MiB.
pub const DEFAULT_MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
/// How many TCP connections one listener serves at once unless a
/// [`TcpConfig`] says otherwise.
pub const DEFAULT_MAX_CONNECTIONS: usize = 32;
/// How many lines one connection's writer may hold before the connection is
/// given up: a socket that stops reading costs this many lines, never the
/// process's memory.
pub const OUT_QUEUE: usize = 256;
/// How many messages may wait for [`Server::poll`] before the readers wait:
/// a flood backs up on the sockets behind this, rather than in memory.
pub const SERVER_QUEUE: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    /// `weave-control` JSON-RPC.
    Control,
    /// MCP tools over the same methods.
    Mcp,
}

/// How a connection reached the server: a pipe of this process's own, or a
/// socket somebody else may be behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    /// Standard input and output, or a pipe: this process, or a parent that
    /// already had the ability to run anything here.
    Local,
    /// A socket: authenticated, framed and scoped (see [`TcpConfig`]).
    Tcp,
}

/// A TCP listener's terms: where it listens, who may reach it, and what a
/// connection may do once it is authenticated.
#[derive(Clone, Debug)]
pub struct TcpConfig {
    /// `host:port`; port `0` picks a free one.
    pub addr: String,
    /// Whether a non-loopback address may be bound. Off by default: a Weave
    /// on the network is a decision, never an accident.
    pub allow_remote: bool,
    /// The secret a connection presents in its first message. `None` turns
    /// authentication off (what `--no-auth` means, and what a canvas of
    /// this process's own passes).
    pub token: Option<String>,
    /// The longest line accepted, in bytes. A longer one closes the socket.
    pub max_line_bytes: usize,
    /// The most connections served at once; the rest are dropped as they
    /// arrive.
    pub max_connections: usize,
    /// Whether `plugins.*` — loading a set, and the consent store a pin
    /// writes — may be reached over TCP. Off by default: a load runs code
    /// the project's grants then cover, and a pin records a person's
    /// "always approve this build".
    pub allow_plugins: bool,
    /// The custom namespaces (`silk`, ...) a TCP connection may call. None
    /// by default: a host's own extension is not a stranger's.
    pub allow_namespaces: Vec<String>,
}

impl TcpConfig {
    /// Terms for a socket on this machine only, with no token and the
    /// defaults otherwise: what a test, or a canvas serving a shell of this
    /// process, passes.
    pub fn loopback(addr: impl Into<String>) -> Self {
        TcpConfig { addr: addr.into(), ..TcpConfig::default() }
    }
}

impl Default for TcpConfig {
    fn default() -> Self {
        TcpConfig {
            addr: String::new(),
            allow_remote: false,
            token: None,
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
            max_connections: DEFAULT_MAX_CONNECTIONS,
            allow_plugins: false,
            allow_namespaces: Vec::new(),
        }
    }
}

/// What a connection is, and what it may do. Cloned for every connection a
/// listener takes; a local one may do everything.
#[derive(Clone)]
struct Link {
    transport: Transport,
    token: Option<Arc<str>>,
    allow_plugins: bool,
    allow_namespaces: Arc<[String]>,
    max_line_bytes: usize,
}

impl Link {
    fn local() -> Self {
        Link {
            transport: Transport::Local,
            token: None,
            allow_plugins: true,
            allow_namespaces: Arc::from(Vec::new()),
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
        }
    }

    fn tcp(config: &TcpConfig) -> Self {
        Link {
            transport: Transport::Tcp,
            token: config.token.as_deref().map(Arc::from),
            allow_plugins: config.allow_plugins,
            allow_namespaces: Arc::from(config.allow_namespaces.clone()),
            max_line_bytes: config.max_line_bytes,
        }
    }
}

/// What a connection's writer is told to do: write a line, or close the
/// socket once what was queued before is flushed.
enum Outgoing {
    Line(String),
    Close,
}

/// What queueing a line on a connection came to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SendOutcome {
    /// The writer has it.
    Queued,
    /// It did not go, and the connection is none the worse: its socket is
    /// being given up (its reader ends it), or it was already closing.
    Lost,
    /// It did not go and the connection must go: its writer has ended, so
    /// nothing can reach that peer again.
    Ended,
}

enum Incoming {
    Opened {
        conn: u64,
        out: SyncSender<Outgoing>,
        protocol: Protocol,
        writer: thread::JoinHandle<()>,
        link: Link,
        /// A handle on the socket, for a connection the server must end
        /// from its side.
        socket: Option<TcpStream>,
        /// Lines queued for the writer that it has not written yet.
        queued: Arc<AtomicUsize>,
    },
    Message {
        conn: u64,
        text: String,
    },
    /// A line this connection's framing refused, with the error to send back
    /// before closing: the socket's reader never dispatches it.
    Refused {
        conn: u64,
        error: RpcError,
    },
    Closed {
        conn: u64,
    },
}

struct Conn {
    out: SyncSender<Outgoing>,
    writer: Option<thread::JoinHandle<()>>,
    protocol: Protocol,
    transport: Transport,
    /// A handle on the socket this connection is (its own, so shutting it
    /// down does not wait for a writer that is stuck), `None` over a pipe.
    socket: Option<TcpStream>,
    /// Whether the handshake was done (`true` from the start over a local
    /// pipe, or a socket that has no token).
    authenticated: bool,
    token: Option<Arc<str>>,
    allow_plugins: bool,
    allow_namespaces: Arc<[String]>,
    /// Whether a reply closed this connection, or its writer could not keep
    /// up: every line after that is dropped without running.
    closing: bool,
    /// Sends `weave.events` after this sequence number, if subscribed.
    subscribed: Option<u64>,
    /// Lines queued for the writer that it has not written yet: what
    /// [`Server::notify`] reads to skip a note it knows cannot fit without
    /// building (and serializing) the backlog behind it first.
    queued: Arc<AtomicUsize>,
}

impl Conn {
    /// Queue one line for this connection's writer, never blocking on a
    /// socket: a socket whose writer is not draining is given up instead, so a
    /// client that stops reading costs a bounded queue and nothing more.
    ///
    /// A pipe of this process's own is trusted by design, so its reply waits
    /// for the writer rather than cutting the connection off: a `Local`
    /// connection has no socket to shut, which would leave the peer holding a
    /// live pipe and waiting forever for a reply that `closing` silently drops
    /// (N3). Only a writer that has ended takes the connection with it.
    fn send_line(&mut self, line: String) -> SendOutcome {
        if self.closing {
            return SendOutcome::Lost;
        }
        self.send(line, true)
    }

    /// Queue one `weave.events` note: what [`Server::notify`] sends.
    fn send_note(&mut self, line: String) -> SendOutcome {
        if self.closing {
            return SendOutcome::Lost;
        }
        // Notes are resumable by sequence number (`subscribed` is only moved
        // forward once a note is queued), so a note that does not fit is
        // dropped and the next tick resends it: a subscriber that stalled for
        // a moment -- a window redrawing, a laptop that slept -- must not lose
        // the server over it (N4).
        self.send(line, false)
    }

    /// Put one line in the writer's queue: `blocking` says whether a pipe's
    /// full queue is waited for or given up (a socket always is).
    fn send(&mut self, line: String, blocking: bool) -> SendOutcome {
        let outcome = match self.out.try_send(Outgoing::Line(line)) {
            Ok(()) => SendOutcome::Queued,
            Err(TrySendError::Full(pending)) => match (blocking, self.transport) {
                // A trusted pipe's reply waits for its writer: a `Local`
                // connection has no socket to shut, so there is no ending it
                // that the peer would notice.
                (true, Transport::Local) => match self.out.send(pending) {
                    Ok(()) => SendOutcome::Queued,
                    Err(_) => {
                        self.closing = true;
                        SendOutcome::Ended
                    }
                },
                // A reply to a socket that stopped reading: given up, socket
                // and all, so the client cannot mistake a stalled writer for a
                // slow server.
                (true, Transport::Tcp) => {
                    self.give_up();
                    SendOutcome::Lost
                }
                // A note is resumable, so it is skipped rather than paid for
                // with a connection (see [`Server::notify`]).
                (false, _) => SendOutcome::Lost,
            },
            Err(TrySendError::Disconnected(_)) => {
                self.give_up();
                SendOutcome::Ended
            }
        };
        if outcome == SendOutcome::Queued {
            self.queued.fetch_add(1, Ordering::AcqRel);
        }
        outcome
    }

    /// End the connection from the server's side: nothing more is queued
    /// for it, and the socket's halves are shut, so its writer stops waiting
    /// for a reader that is not reading and its reader ends too. Only a socket
    /// may be given up: a pipe has no halves to shut (see [`Conn::send_line`]).
    fn give_up(&mut self) {
        self.closing = true;
        if let Some(socket) = &self.socket {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

/// A TCP connection's place in its listener's count, given back when the
/// reader ends (however it ends).
struct Active(Arc<AtomicUsize>);

impl Drop for Active {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// What a listener hands [`attach`] for a socket it took: a handle on the
/// socket the server can shut, and the connection's place in the count.
struct Socket {
    stream: TcpStream,
    active: Active,
}

/// A control server: connections in, one queue of requests out.
pub struct Server {
    tx: SyncSender<Incoming>,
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
        let (tx, rx) = sync_channel(SERVER_QUEUE);
        Server { tx, rx, conns: HashMap::new(), next: Default::default(), opened: false }
    }

    fn conn_id(&self) -> u64 {
        self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
    }

    /// Serve one connection over a reader and a writer (stdio, a pipe): a
    /// trusted one, which may call every method. Returns its id.
    pub fn attach<R, W>(&self, reader: R, writer: W, protocol: Protocol) -> u64
    where
        R: std::io::Read + Send + 'static,
        W: Write + Send + 'static,
    {
        attach(self.tx.clone(), self.conn_id(), reader, writer, protocol, Link::local(), None)
    }

    /// Serve standard input and output.
    pub fn attach_stdio(&self, protocol: Protocol) -> u64 {
        self.attach(std::io::stdin(), std::io::stdout(), protocol)
    }

    /// Accept connections as *config* says (`127.0.0.1:0` picks a free
    /// port); returns the address it listens on. A bind to an address that
    /// is not loopback is refused with `PermissionDenied` unless
    /// `config.allow_remote`.
    pub fn listen_tcp(&self, config: TcpConfig, protocol: Protocol) -> std::io::Result<SocketAddr> {
        let addrs: Vec<SocketAddr> = config.addr.to_socket_addrs()?.collect();
        if addrs.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{}: no address", config.addr),
            ));
        }
        if !config.allow_remote {
            if let Some(remote) = addrs.iter().find(|a| !a.ip().is_loopback()) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!(
                        "{}: {} is not a loopback address: --allow-remote serves the network",
                        config.addr,
                        remote.ip()
                    ),
                ));
            }
        }
        let listener = TcpListener::bind(&addrs[..])?;
        let local = listener.local_addr()?;
        let (tx, next) = (self.tx.clone(), self.next.clone());
        let link = Link::tcp(&config);
        let active = Arc::new(AtomicUsize::new(0));
        let max_connections = config.max_connections;
        let counting = active.clone();
        thread::Builder::new().name("weave-control-accept".into()).spawn(move || {
            for stream in listener.incoming().flatten() {
                if counting.load(Ordering::Acquire) >= max_connections {
                    // Over the cap: refuse the socket before a thread is
                    // made for it, so a flood costs no memory.
                    let _ = stream.shutdown(Shutdown::Both);
                    continue;
                }
                counting.fetch_add(1, Ordering::AcqRel);
                let guard = Active(counting.clone());
                let conn = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                let (Ok(reader), Ok(close)) = (stream.try_clone(), stream.try_clone()) else {
                    continue;
                };
                let socket = Some(Socket { stream: close, active: guard });
                attach(tx.clone(), conn, reader, SocketWriter(stream), protocol, link.clone(), socket);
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
            Incoming::Opened { conn, out, protocol, writer, link, socket, queued } => {
                self.opened = true;
                let authenticated = link.transport == Transport::Local || link.token.is_none();
                self.conns.insert(
                    conn,
                    Conn {
                        out,
                        writer: Some(writer),
                        protocol,
                        transport: link.transport,
                        socket,
                        authenticated,
                        token: link.token,
                        allow_plugins: link.allow_plugins,
                        allow_namespaces: link.allow_namespaces,
                        closing: false,
                        subscribed: None,
                        queued,
                    },
                );
                0
            }
            Incoming::Closed { conn } => {
                // The writer ends once its queue is dropped: let it write
                // what is queued (the replies to the last requests) first.
                self.end(conn);
                0
            }
            Incoming::Refused { conn, error } => {
                // A line framing refused: the error goes out, then the socket
                // does, so a client can tell a refusal from a drop.
                self.reply(conn, error_response(J::Null, error), true);
                0
            }
            Incoming::Message { conn, text } => {
                self.message(conn, &text, control, session);
                self.notify(control);
                1
            }
        }
    }

    /// Forget one connection, letting its writer write what was queued first.
    fn end(&mut self, conn: u64) {
        if let Some(mut c) = self.conns.remove(&conn) {
            let writer = c.writer.take();
            drop(c);
            if let Some(w) = writer {
                let _ = w.join();
            }
        }
    }

    /// One line from one connection: the handshake, the capability scope
    /// and the framing rules are here; the method table is `Control`'s.
    /// The line is read as JSON once, and the value goes everywhere.
    fn message(&mut self, conn: u64, text: &str, control: &mut Control, session: &mut dyn Session) {
        let Some(c) = self.conns.get(&conn) else { return };
        // A connection already told to close takes nothing more. What was
        // pipelined behind that reply cannot be trusted to be framed, and a
        // token guessed after a failed handshake is not a second attempt.
        if c.closing {
            return;
        }
        let (protocol, transport, token, authenticated) =
            (c.protocol, c.transport, c.token.clone(), c.authenticated);
        let msg: J = match serde_json::from_str(text) {
            Ok(msg) => msg,
            Err(e) => {
                // A line nobody could read ends a socket connection: what
                // follows it cannot be trusted to be framed.
                let e = RpcError::new(RpcError::PARSE, format!("parse error: {e}"));
                self.reply(conn, error_response(J::Null, e), transport == Transport::Tcp);
                return;
            }
        };
        if !authenticated {
            let Some(token) = token.as_deref() else { return };
            match handshake(protocol, &msg, token) {
                Ok(()) => {
                    if let Some(c) = self.conns.get_mut(&conn) {
                        c.authenticated = true;
                    }
                }
                Err(e) => {
                    let reply = error_response(id_of(&msg), e);
                    self.reply(conn, reply, transport == Transport::Tcp);
                    return;
                }
            }
        }
        if let Some(e) = self.forbidden(conn, protocol, &msg) {
            let reply = error_response(id_of(&msg), e);
            self.reply(conn, reply, false);
            return;
        }
        let reply = match protocol {
            Protocol::Mcp => mcp::handle(control, session, &msg),
            Protocol::Control => self.control_message(conn, &msg, control, session),
        };
        if let Some(reply) = reply {
            self.reply(conn, reply, false);
        }
    }

    /// Whether this connection's transport forbids what the message calls:
    /// the `plugins.*` namespace or a custom namespace, over TCP, unless the
    /// listener turned it on ([`RpcError::TRANSPORT_FORBIDDEN`]).
    ///
    /// A JSON-RPC **batch** is checked element by element, so the gate does not
    /// depend on framing refusing `[` a line over a socket (N16): a later
    /// "batches are served" change cannot silently reopen the door.
    fn forbidden(&self, conn: u64, protocol: Protocol, msg: &J) -> Option<RpcError> {
        match msg {
            J::Array(parts) => parts.iter().find_map(|part| self.forbidden(conn, protocol, part)),
            _ => self.forbidden_call(conn, protocol, msg),
        }
    }

    /// Whether one message's own method is forbidden (see [`Server::forbidden`]).
    fn forbidden_call(&self, conn: u64, protocol: Protocol, msg: &J) -> Option<RpcError> {
        let c = self.conns.get(&conn)?;
        if c.transport != Transport::Tcp {
            return None;
        }
        let method = msg.get("method").and_then(J::as_str).unwrap_or("");
        // An MCP client names a method as a tool: `plugins.load` is
        // `plugins_load` there.
        let called = match protocol {
            Protocol::Control => method,
            Protocol::Mcp if method == "tools/call" => msg["params"]["name"].as_str().unwrap_or(""),
            Protocol::Mcp => return None,
        };
        let dotted = called.replace('_', ".");
        if is_plugin_method(&dotted) && !c.allow_plugins {
            return Some(RpcError::new(
                RpcError::TRANSPORT_FORBIDDEN,
                format!("{called} is not served over TCP: start the server with --allow-tcp-plugins"),
            ));
        }
        if protocol == Protocol::Mcp {
            return None;
        }
        let (prefix, submethod) = method.split_once('.')?;
        if submethod.is_empty() || is_builtin_namespace(prefix) {
            return None;
        }
        if c.allow_namespaces.iter().any(|allowed| allowed == prefix) {
            return None;
        }
        Some(RpcError::new(
            RpcError::TRANSPORT_FORBIDDEN,
            format!("{prefix}.* is not served over TCP: start the server with --allow-namespace {prefix}"),
        ))
    }

    /// `events.subscribe` / `events.unsubscribe` are the connection's;
    /// everything else is the dispatcher's.
    fn control_message(
        &mut self,
        conn: u64,
        msg: &J,
        control: &mut Control,
        session: &mut dyn Session,
    ) -> Option<J> {
        let method = msg.get("method").and_then(J::as_str).unwrap_or("");
        if method == "events.subscribe" || method == "events.unsubscribe" {
            let since = msg["params"]["since"].as_u64().unwrap_or_else(|| control.last_seq());
            if let Some(c) = self.conns.get_mut(&conn) {
                c.subscribed = (method == "events.subscribe").then_some(since);
            }
            let id = msg.get("id").cloned()?;
            return Some(json!({"jsonrpc": "2.0", "id": id, "result": {"since": since}}));
        }
        control.handle_value(session, msg)
    }

    /// Queue one reply, and (for a socket that must go) its close. A
    /// connection told to close runs nothing after this reply.
    fn reply(&mut self, conn: u64, value: J, close: bool) {
        let Some(c) = self.conns.get_mut(&conn) else { return };
        let queued = c.send_line(value.to_string());
        if close {
            c.closing = true;
            if queued == SendOutcome::Queued {
                let _ = c.out.try_send(Outgoing::Close);
            }
        }
        // A writer that has ended can never answer this peer again: the
        // connection goes rather than sitting there swallowing its requests.
        if queued == SendOutcome::Ended {
            self.end(conn);
        }
    }

    fn notify(&mut self, control: &Control) {
        let last = control.last_seq();
        let mut ended: Vec<u64> = Vec::new();
        for (&conn, c) in self.conns.iter_mut() {
            if c.closing {
                continue;
            }
            let Some(since) = c.subscribed else { continue };
            if since >= last {
                continue;
            }
            if c.queued.load(Ordering::Acquire) >= OUT_QUEUE {
                // The writer is behind by a whole queue, so this note cannot
                // fit: building the backlog behind it would only be thrown
                // away, and `subscribed` has not moved, so the next tick sends
                // everything since anyway.
                continue;
            }
            let events = control.events_since(since);
            let note = json!({"jsonrpc": "2.0", "method": "weave.events", "params": {"events": events, "last": last}});
            match c.send_note(note.to_string()) {
                // Only a note that went moves the sequence on: one that did not
                // fit is sent again by the next tick, with everything since.
                SendOutcome::Queued => c.subscribed = Some(last),
                SendOutcome::Lost => {}
                SendOutcome::Ended => ended.push(conn),
            }
        }
        for conn in ended {
            self.end(conn);
        }
    }
}

/// A socket writer that ends the connection when the writer thread does:
/// what was queued before was written and flushed, so both halves go.
struct SocketWriter(TcpStream);

impl Write for SocketWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

impl Drop for SocketWriter {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

fn attach<R, W>(
    tx: SyncSender<Incoming>,
    conn: u64,
    reader: R,
    writer: W,
    protocol: Protocol,
    link: Link,
    socket: Option<Socket>,
) -> u64
where
    R: std::io::Read + Send + 'static,
    W: Write + Send + 'static,
{
    let (out_tx, out_rx) = sync_channel::<Outgoing>(OUT_QUEUE);
    // Lines the writer still has to write: `Conn::queued`, and `Conn::send` is
    // the only thing that adds to it.
    let queued = Arc::new(AtomicUsize::new(0));
    let written = queued.clone();
    let handle = thread::Builder::new()
        .name(format!("weave-control-write-{conn}"))
        .spawn(move || {
            let mut writer = writer;
            for out in out_rx {
                let wrote = match out {
                    Outgoing::Line(line) => {
                        let wrote = writer
                            .write_all(line.as_bytes())
                            .and_then(|_| writer.write_all(b"\n"))
                            .and_then(|_| writer.flush());
                        written.fetch_sub(1, Ordering::AcqRel);
                        wrote
                    }
                    Outgoing::Close => break,
                };
                if wrote.is_err() {
                    break;
                }
            }
        })
        .expect("spawn writer");
    let (max_line_bytes, transport) = (link.max_line_bytes, link.transport);
    let (shut, active) = match socket {
        Some(Socket { stream, active }) => (Some(stream), Some(active)),
        None => (None, None),
    };
    let _ =
        tx.send(Incoming::Opened { conn, out: out_tx, protocol, writer: handle, link, socket: shut, queued });
    thread::Builder::new()
        .name(format!("weave-control-read-{conn}"))
        .spawn(move || {
            let _active = active;
            let mut reader = BufReader::new(reader);
            let mut line: Vec<u8> = Vec::new();
            loop {
                line.clear();
                // The cap is made over again for every line: it bounds a
                // line, never the connection, so many short lines are fine.
                // One byte more than the cap is read, so a line over it is
                // seen whole; the terminator is read too, and trimmed
                // below, so it is framing rather than content.
                let mut take = reader.by_ref().take((max_line_bytes + 2) as u64);
                let read = match take.read_until(b'\n', &mut line) {
                    Ok(read) => read,
                    Err(_) => break,
                };
                if read == 0 {
                    break;
                }
                let mut content = line.as_slice();
                if let Some(rest) = content.strip_suffix(b"\n") {
                    content = rest.strip_suffix(b"\r").unwrap_or(rest);
                }
                // A line over the cap ends the connection, and says why first:
                // the reply is JSON-RPC framing, never anything an HTTP client
                // could parse (N16).
                if content.len() > max_line_bytes {
                    let error = RpcError::new(
                        RpcError::PARSE,
                        format!(
                            "a line over {max_line_bytes} bytes: this connection reads one JSON-RPC \
                             message a line"
                        ),
                    );
                    let _ = tx.send(Incoming::Refused { conn, error });
                    break;
                }
                let Ok(text) = std::str::from_utf8(content) else { break };
                let text = match frame(text, transport) {
                    Framed::Line(text) => text,
                    // A batch is not served over a socket: the client is told,
                    // then the connection goes (N16).
                    Framed::Batch => {
                        let error = RpcError::new(
                            RpcError::INVALID_REQUEST,
                            "a JSON-RPC batch is not served over a socket: send one message a line, and \
                             call a local server for batched requests",
                        );
                        let _ = tx.send(Incoming::Refused { conn, error });
                        break;
                    }
                    // Nothing a JSON-RPC client sent -- an HTTP request, a
                    // byte-order mark, bytes that are not UTF-8: closed with no
                    // reply at all, so a smuggled HTTP request gets nothing it
                    // can parse back.
                    Framed::Foreign => break,
                };
                if text.is_empty() {
                    continue;
                }
                if tx.send(Incoming::Message { conn, text: text.to_string() }).is_err() {
                    return;
                }
            }
            let _ = tx.send(Incoming::Closed { conn });
        })
        .expect("spawn reader");
    conn
}

/// What one line carries: a message to dispatch, a batch a socket does not
/// serve, or nothing a JSON-RPC client sent at all.
enum Framed<'a> {
    /// A JSON-RPC message, or an empty keep-alive line (`""`).
    Line(&'a str),
    /// A JSON-RPC batch (`[...]`): `Control` serves batches, a socket does
    /// not, so its reader refuses it and closes (with an error reply).
    Batch,
    /// An HTTP request, a byte-order mark, or bytes no reader could take as a
    /// message: closed with **no** reply, so nothing HTTP-parseable comes back.
    Foreign,
}

/// What one line carries, and what the connection must do about it.
///
/// A socket's line is a JSON-RPC object and nothing else: no byte-order
/// mark, no `[` (batches are not served over a socket), and the first byte
/// after leading whitespace is `{`. That is what keeps an HTTP request
/// (`POST / HTTP/1.1`, `GET / HTTP/1.0`, ...) from ever being read as a
/// JSON-RPC body smuggled across the two protocols. A pipe of this process's
/// own carries anything its reader takes as one message.
fn frame(line: &str, transport: Transport) -> Framed<'_> {
    if transport == Transport::Local {
        let text = line.trim();
        return if text.is_empty() { Framed::Foreign } else { Framed::Line(text) };
    }
    if line.as_bytes().starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Framed::Foreign;
    }
    let text = line.trim_matches(|c: char| c.is_ascii_whitespace());
    if text.is_empty() {
        return Framed::Line("");
    }
    if text.starts_with('{') {
        return Framed::Line(text);
    }
    if text.starts_with('[') {
        return Framed::Batch;
    }
    Framed::Foreign
}

/// The control API's hello (`weave.handshake`, the method the method table
/// calls the handshake) and MCP's `initialize`: each protocol's first
/// message on a socket, whose token proves the caller was told it.
const HELLO: &str = "weave.handshake";
/// The key MCP's `initialize` carries the token in: `params._meta`, so a
/// generic MCP client completes its lifecycle as usual.
const MCP_TOKEN: &str = "weave/token";

/// Whether *method* is one of the plugin set's own: the calls that run a
/// set's code, and the consent store a pin writes. The whole `plugins.*`
/// namespace is gated rather than a list of the calls that load, so a
/// `plugins.pin` cannot pre-approve a build a later local `plugins.load`
/// would then run without asking.
fn is_plugin_method(method: &str) -> bool {
    method.starts_with("plugins.")
}

/// Check the first message of a socket connection: `weave.handshake` (the
/// control API's hello) with `params.token`, or MCP's `initialize` with
/// `params._meta["weave/token"]`. Anything else, or a wrong token, is
/// [`RpcError::UNAUTHORIZED`].
fn handshake(protocol: Protocol, msg: &J, token: &str) -> Result<(), RpcError> {
    let params = &msg["params"];
    let (method, given) = match protocol {
        Protocol::Control => (HELLO, params.get("token").and_then(J::as_str)),
        Protocol::Mcp => {
            ("initialize", params.get("_meta").and_then(|m| m.get(MCP_TOKEN)).and_then(J::as_str))
        }
    };
    if msg.get("method").and_then(J::as_str) != Some(method) {
        return Err(RpcError::new(
            RpcError::UNAUTHORIZED,
            format!("authenticate first: {method} with this connection's token"),
        ));
    }
    match given {
        Some(given) if same_secret(given, token) => Ok(()),
        _ => Err(RpcError::new(RpcError::UNAUTHORIZED, "the connection token does not match")),
    }
}

/// Compare two secrets in constant time (a token's length is not, and does
/// not have to be, a secret).
fn same_secret(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

/// The id a reply carries: the message's, or `null` for a batch or a
/// notification.
fn id_of(msg: &J) -> J {
    msg.get("id").cloned().unwrap_or(J::Null)
}

fn error_response(id: J, e: RpcError) -> J {
    json!({"jsonrpc": "2.0", "id": id, "error": e.to_json()})
}

// ── the launch token ─────────────────────────────────────────────────────

/// The token a launch's socket connections authenticate with, and the file
/// this process generated it into (kept until `serve` returns, then
/// removed).
pub struct Launch {
    pub token: Option<String>,
    pub file: Option<TokenFile>,
}

/// A per-process token file: `0600` under a `0700` folder on Unix, the
/// user's own profile on Windows. Removed when dropped.
pub struct TokenFile {
    path: PathBuf,
}

impl TokenFile {
    /// Where the token is. A launch prints this path, never the token.
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for TokenFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// A launch's TCP flags, before they become a [`TcpConfig`]: what
/// `weave-control --tcp` and `weave-dev serve --tcp` let a person say.
#[derive(Default)]
pub struct TcpOptions {
    pub allow_remote: bool,
    pub token: Option<String>,
    pub token_file: Option<PathBuf>,
    /// `--no-auth`: serve without a token. Refused with `--allow-remote`.
    pub no_auth: bool,
    /// `--allow-tcp-plugins`.
    pub allow_plugins: bool,
    /// `--allow-tcp-silk`, `--allow-namespace PREFIX`.
    pub allow_namespaces: Vec<String>,
}

impl TcpOptions {
    /// The listener's terms for *addr*: refuse what cannot be, take the
    /// token from where it was named, or make one and write it to this
    /// process's token file. The caller holds the [`TokenFile`] it returns
    /// until it stops serving, and the file goes with it.
    pub fn config(self, addr: impl Into<String>) -> std::io::Result<(TcpConfig, Option<TokenFile>)> {
        if self.no_auth && self.allow_remote {
            return Err(invalid_input(
                "--no-auth refuses --allow-remote: a server on the network must authenticate",
            ));
        }
        if self.no_auth && (self.token.is_some() || self.token_file.is_some()) {
            return Err(invalid_input("--no-auth and --token/--token-file name two different things"));
        }
        let launch = launch_token(self.token, self.token_file, self.no_auth)?;
        let config = TcpConfig {
            addr: addr.into(),
            allow_remote: self.allow_remote,
            token: launch.token,
            allow_plugins: self.allow_plugins,
            allow_namespaces: self.allow_namespaces,
            ..TcpConfig::default()
        };
        Ok((config, launch.file))
    }
}

fn invalid_input(message: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, message)
}

/// The token a launch's socket connections authenticate with: `--token`,
/// `--token-file`, `WEAVE_CONTROL_TOKEN`, `--no-auth` (none), or a fresh
/// 32-byte secret written to this process's token file.
pub fn launch_token(
    literal: Option<String>,
    token_file: Option<PathBuf>,
    no_auth: bool,
) -> std::io::Result<Launch> {
    if no_auth {
        return Ok(Launch { token: None, file: None });
    }
    if let Some(token) = literal {
        return Ok(Launch { token: Some(token), file: None });
    }
    if let Some(path) = token_file {
        let token = std::fs::read_to_string(&path)?;
        let token = token.trim().to_string();
        if token.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{}: an empty token file", path.display()),
            ));
        }
        return Ok(Launch { token: Some(token), file: None });
    }
    if let Some(token) = std::env::var_os("WEAVE_CONTROL_TOKEN") {
        let token = token.to_string_lossy().trim().to_string();
        if !token.is_empty() {
            return Ok(Launch { token: Some(token), file: None });
        }
    }
    let token = fresh_token()?;
    let file = write_token(&token)?;
    Ok(Launch { token: Some(token), file: Some(file) })
}

/// 32 bytes from the system's random source, hex-encoded: a token nobody
/// guesses.
pub fn fresh_token() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    random_bytes(&mut bytes)?;
    let mut out = String::with_capacity(64);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    Ok(out)
}

/// Write *token* to this process's token file, and return it: the caller
/// holds it until it is done serving, and the file goes with it.
///
/// A file an earlier run of this pid left behind — a crash skips
/// [`TokenFile`]'s `Drop`, and pids are reused — is removed first, so the
/// new one is created whole rather than truncating a file that may carry a
/// wider mode. It is created `create_new` and then given exactly `0600` on
/// Unix, so neither a umask nor a filesystem that ignores the creation mask
/// can leave a token group- or world-readable.
///
/// Every other `control-<pid>.token` in the folder whose pid is gone is
/// swept on the way (see [`sweep_tokens`]): a launch cannot remove what a
/// crash left behind, and a tool that finds servers by globbing this folder
/// must not find the dead ones forever (N15).
pub fn write_token(token: &str) -> std::io::Result<TokenFile> {
    let dir = token_dir()?;
    create_dir(&dir)?;
    sweep_tokens(&dir);
    let path = dir.join(format!("control-{}.token", std::process::id()));
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(token.as_bytes())?;
    file.write_all(b"\n")?;
    file.flush()?;
    Ok(TokenFile { path })
}

/// Remove the token files of launches that are gone, best effort.
///
/// A `control-<pid>.token` whose process no longer exists is a token nobody
/// holds and a pid that will be handed out again: sweeping it is what keeps
/// this folder a list of the servers that *are* running. A file this process
/// may not remove, or whose pid it cannot ask about (a process of another
/// account), is left alone: "not provably gone" is not "gone".
fn sweep_tokens(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let me = std::process::id();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(token_pid) else { continue };
        if pid == me || process_alive(pid) {
            continue;
        }
        let _ = std::fs::remove_file(entry.path());
    }
}

/// The pid a token file's name carries: `control-<pid>.token`.
fn token_pid(name: &str) -> Option<u32> {
    name.strip_prefix("control-")?.strip_suffix(".token")?.parse().ok()
}

/// Whether *pid* names a process that exists now.
#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    /// No such process: the one answer that means "gone".
    const ESRCH: i32 = 3;
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // SAFETY: `kill` only reads its two integers; signal `0` sends nothing.
    if unsafe { kill(pid as i32, 0) } == 0 {
        return true;
    }
    // A process of another account answers `EPERM`: it exists, and is not
    // ours to remove. Anything but `ESRCH` is "not provably gone".
    std::io::Error::last_os_error().raw_os_error() != Some(ESRCH)
}

/// Whether *pid* names a process that exists now.
#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    /// `PROCESS_QUERY_LIMITED_INFORMATION`: the least right that answers
    /// "does this process exist", and the one lower-privileged callers hold.
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x0000_1000;
    /// The exit code a process that has not exited reports.
    const STILL_ACTIVE: u32 = 259;
    /// `OpenProcess` for a pid nobody has.
    const ERROR_INVALID_PARAMETER: i32 = 87;
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
        fn GetExitCodeProcess(process: *mut core::ffi::c_void, code: *mut u32) -> i32;
        fn CloseHandle(object: *mut core::ffi::c_void) -> i32;
    }
    // SAFETY: the handle is this call's own, closed before every return.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            // A pid nothing has is `ERROR_INVALID_PARAMETER` (gone). A process
            // of another account answers `ERROR_ACCESS_DENIED`: it exists, and
            // is not ours to remove.
            return std::io::Error::last_os_error().raw_os_error() != Some(ERROR_INVALID_PARAMETER);
        }
        let mut code = 0u32;
        let asked = GetExitCodeProcess(process, &mut code) != 0;
        let _ = CloseHandle(process);
        // A process that exited (but was not reaped by its owner) reports its
        // exit code rather than `STILL_ACTIVE`.
        !asked || code == STILL_ACTIVE
    }
}

/// Where this process's token file goes: `$XDG_RUNTIME_DIR/weave` (or
/// `$HOME/.local/state/weave`) on Unix, `%LOCALAPPDATA%\Weave` on Windows.
///
/// Windows has no `temp_dir` fallback: a temp folder is shared with every
/// account on the machine and carries no owner-only DACL, so a token written
/// there would be a secret that others can read. Without `%LOCALAPPDATA%` there
/// is no folder this user's profile backs, and a launch that needs a token
/// fails with that reason instead of writing one somewhere unsafe.
fn token_dir() -> std::io::Result<PathBuf> {
    #[cfg(unix)]
    {
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
            return Ok(PathBuf::from(dir).join("weave"));
        }
        let home = std::env::var_os("HOME")
            .ok_or_else(|| std::io::Error::other("neither XDG_RUNTIME_DIR nor HOME is set"))?;
        Ok(PathBuf::from(home).join(".local").join("state").join("weave"))
    }
    #[cfg(windows)]
    {
        let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "%LOCALAPPDATA% is not set: a control token is only written to the user's own \
                 profile, never to a temp folder every account can read",
            )
        })?;
        Ok(base.join("Weave"))
    }
}

/// The folder only this user can read (`0700`), created whole.
#[cfg(unix)]
fn create_dir(dir: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

#[cfg(windows)]
fn create_dir(dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

/// 32 bytes from the platform's cryptographically secure source.
#[cfg(unix)]
fn random_bytes(buf: &mut [u8]) -> std::io::Result<()> {
    std::fs::File::open("/dev/urandom")?.read_exact(buf)
}

/// 32 bytes from the platform's cryptographically secure source.
#[cfg(windows)]
fn random_bytes(buf: &mut [u8]) -> std::io::Result<()> {
    const SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    // SAFETY: the buffer is ours, and `len` is its length.
    let status = unsafe {
        BCryptGenRandom(core::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, SYSTEM_PREFERRED_RNG)
    };
    if status < 0 {
        return Err(std::io::Error::other(format!("BCryptGenRandom failed: {status:#x}")));
    }
    Ok(())
}

#[cfg(windows)]
#[link(name = "bcrypt")]
extern "system" {
    /// The system's cryptographically secure generator (`bcrypt.h`).
    fn BCryptGenRandom(algorithm: *mut core::ffi::c_void, buffer: *mut u8, len: u32, flags: u32) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `Server` holding one connection over *transport*, whose writer queue
    /// holds *capacity* lines, and the receiving end a test drains by hand:
    /// what a peer that is not reading looks like from inside.
    fn stalled(transport: Transport, capacity: usize) -> (Server, Receiver<Outgoing>) {
        let (out, lines) = sync_channel(capacity);
        let mut server = Server::new();
        server.conns.insert(
            1,
            Conn {
                out,
                writer: None,
                protocol: Protocol::Control,
                transport,
                socket: None,
                authenticated: true,
                token: None,
                allow_plugins: false,
                allow_namespaces: Arc::from(Vec::new()),
                closing: false,
                subscribed: Some(0),
                queued: Arc::new(AtomicUsize::new(0)),
            },
        );
        (server, lines)
    }

    /// The `weave.events` note *lines* holds, as JSON.
    fn note(lines: &Receiver<Outgoing>) -> J {
        match lines.try_recv() {
            Ok(Outgoing::Line(line)) => serde_json::from_str(&line).expect("a note"),
            _ => panic!("no note was queued"),
        }
    }

    /// The sequence numbers a note carries, in order.
    fn seqs(note: &J) -> Vec<u64> {
        note["params"]["events"].as_array().into_iter().flatten().filter_map(|e| e["seq"].as_u64()).collect()
    }

    #[test]
    fn a_full_note_queue_costs_the_note_and_not_the_subscriber() {
        // Two slots, so the third note cannot fit: exactly what a subscriber
        // that stalled for a moment produces (N4).
        let (mut server, lines) = stalled(Transport::Tcp, 2);
        let mut control = Control::new();
        for uid in ["n1", "n2"] {
            control.log_event(json!({"kind": "computing", "uid": uid}));
            server.notify(&control);
        }
        assert_eq!(server.conns[&1].subscribed, Some(2), "the notes that went moved the sequence on");

        for uid in ["n3", "n4"] {
            control.log_event(json!({"kind": "computing", "uid": uid}));
            server.notify(&control);
        }
        let c = &server.conns[&1];
        assert!(!c.closing, "a note that did not fit must not give the subscriber up");
        assert_eq!(c.subscribed, Some(2), "and must not claim it was delivered");

        // The peer reads again: the next tick sends what it missed, plus what
        // is new, as one note.
        assert_eq!(seqs(&note(&lines)), vec![1]);
        assert_eq!(seqs(&note(&lines)), vec![2]);
        control.log_event(json!({"kind": "computing", "uid": "n5"}));
        server.notify(&control);
        let catch_up = note(&lines);
        assert_eq!(seqs(&catch_up), vec![3, 4, 5], "everything since the last note it got");
        assert_eq!(catch_up["params"]["last"], json!(5));
        assert_eq!(server.conns[&1].subscribed, Some(5));
        assert!(!server.conns[&1].closing);
    }

    #[test]
    fn a_socket_whose_reply_queue_is_full_is_given_up() {
        // The reply path keeps A4's rule: a socket that never reads is not
        // waited for, and not served further.
        let (mut server, lines) = stalled(Transport::Tcp, 1);
        let _held = lines.try_recv(); // nothing queued yet
        server.reply(1, json!({"jsonrpc": "2.0", "id": 1, "result": {}}), false);
        server.reply(1, json!({"jsonrpc": "2.0", "id": 2, "result": {}}), false);
        let c = &server.conns[&1];
        assert!(c.closing, "a reply that did not fit gives the socket up");
        assert_eq!(server.connections(), 1, "the reader ends a given-up socket, not the server loop");
    }

    #[test]
    fn a_pipe_waits_for_its_writer_instead_of_becoming_a_zombie() {
        // A local connection has no socket to shut: a full queue must not end
        // it, or the peer waits forever for a reply `closing` swallows (N3).
        let (mut server, lines) = stalled(Transport::Local, 1);
        std::thread::spawn(move || {
            // Reading resumes, as a pipe's reader does.
            std::thread::sleep(std::time::Duration::from_millis(20));
            for _ in 0..4 {
                if lines.recv().is_err() {
                    return;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        });
        for id in 1..=3 {
            server.reply(1, json!({"jsonrpc": "2.0", "id": id, "result": {}}), false);
        }
        let c = &server.conns[&1];
        assert!(!c.closing, "a pipe's reply waits for its writer");
        assert_eq!(server.connections(), 1);
    }

    #[test]
    fn a_pipe_whose_writer_ended_is_forgotten_rather_than_kept_closing() {
        // The writer thread is gone (a broken pipe): no reply can reach the
        // peer again, so the connection goes instead of swallowing requests.
        let (mut server, lines) = stalled(Transport::Local, 1);
        drop(lines);
        server.reply(1, json!({"jsonrpc": "2.0", "id": 1, "result": {}}), false);
        assert_eq!(server.connections(), 0, "the connection whose writer ended is gone");
    }

    #[test]
    fn a_socket_is_never_reached_through_a_batch() {
        // A batch has no method of its own, so the gate reads every element:
        // the guarantee does not rest on framing refusing `[` (N16).
        let (server, _lines) = stalled(Transport::Tcp, 1);
        let batch = json!([
            {"jsonrpc": "2.0", "id": 1, "method": "plugins.list"},
            {"jsonrpc": "2.0", "id": 2, "method": "plugins.pin", "params": {"set": "s", "component": "c", "sha256": "00"}},
        ]);
        let refused = server.forbidden(1, Protocol::Control, &batch).expect("the batch names plugins.pin");
        assert_eq!(refused.code, RpcError::TRANSPORT_FORBIDDEN, "{refused:?}");
        assert!(
            server
                .forbidden(
                    1,
                    Protocol::Control,
                    &json!([{"jsonrpc": "2.0", "id": 1, "method": "graph.describe"}])
                )
                .is_none(),
            "a batch of calls a socket may make is the dispatcher's to answer"
        );
        // A socket that opted in, and a pipe, are served the same batch.
        let (mut opted_in, _lines) = stalled(Transport::Tcp, 1);
        if let Some(c) = opted_in.conns.get_mut(&1) {
            c.allow_plugins = true;
        }
        assert!(opted_in.forbidden(1, Protocol::Control, &batch).is_none());
    }

    #[test]
    fn framing_tells_a_batch_from_an_http_request() {
        // A socket answers a batch with an error (it is JSON-RPC), and closes
        // on an HTTP request with nothing at all.
        assert!(matches!(frame(r#"[{"method":"plugins.list"}]"#, Transport::Tcp), Framed::Batch));
        for http in ["GET / HTTP/1.0", "POST /rpc HTTP/1.1", "  GET /"] {
            assert!(matches!(frame(http, Transport::Tcp), Framed::Foreign), "{http}");
        }
        assert!(matches!(frame(r#"{"method":"graph.describe"}"#, Transport::Tcp), Framed::Line(_)));
        assert!(matches!(frame("", Transport::Tcp), Framed::Line("")));
        // A pipe carries anything its reader takes as one message, batches
        // included (`Control` serves them).
        assert!(matches!(frame(r#"[{"method":"plugins.list"}]"#, Transport::Local), Framed::Line(_)));
    }
}
