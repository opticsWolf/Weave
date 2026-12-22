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
//! A socket's writer queue is bounded ([`OUT_QUEUE`]), so a socket that stops
//! reading cannot grow this process's memory: one whose writer will not drain
//! is given up, socket and all. A pipe is trusted by design and is never given
//! up -- it has no socket to shut, and ending one would leave the peer waiting
//! on a reply that never comes -- so its writer queue is unbounded instead: a
//! trusted peer's replies are queued rather than waited for, and the server
//! loop never parks on one of its pipes (P8). The request queue itself is
//! bounded ([`SERVER_QUEUE`]) for both.
//!
//! An `events.subscribe` note is never worth a connection: one that does not
//! fit is skipped and resent by the next tick, because notes resume from a
//! sequence number. Notes stop at [`NOTE_LIMIT`], not at the whole queue, so
//! the [`REPLY_RESERVE`] slots behind them still answer a client that
//! pipelines a burst of requests after a stall (P3). A note whose catch-up
//! no longer reaches back to the subscriber's sequence number says so
//! (`"dropped"`, as `events.take` does), so a view can read the graph again
//! instead of drawing an incomplete one (P4). A connection that was told to
//! close takes nothing more either, so nothing pipelined behind that reply
//! runs.
//!
//! Ending a connection never freezes the loop (P13): its writer is given a
//! bounded moment to flush what was queued, its socket is then shut to fail a
//! write parked on a peer that stopped reading, and a writer that still does
//! not finish is left to end on its own instead of being joined.
//!
//! Accepted sockets carry a long write-timeout backstop (`SO_SNDTIMEO`,
//! [`TcpConfig::write_timeout`], [`DEFAULT_WRITE_TIMEOUT`] = 60 s). It is not
//! flow control -- a live subscriber that stalls for seconds keeps its
//! connection (Q2), and its notes are skipped and resumed instead -- but the
//! bound on a peer that stopped reading for good (a half-closed client that
//! never reads again). A write that makes no progress for that long fails with
//! `TimedOut` / `WouldBlock`, and that failure is **terminal**: the writer
//! stops and sets the connection's abort flag, the socket is shut and closed,
//! and the reader -- which waits for bytes in bounded polls rather than one
//! `recv` that `shutdown` cannot wake on Windows -- ends and gives the
//! connection's slot back. It is never retried: after a Winsock
//! `WSAETIMEDOUT` the socket's state is undefined, and a retry can put the same
//! bytes (or a lone newline) on the stream twice, corrupting its framing.
//!
//! A JSON-RPC client may `events.subscribe` (from a sequence number): from
//! then on the server sends it `weave.events` notifications with what
//! changed after each request it handles. `events.unsubscribe` stops them.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError, channel, sync_channel};
use std::thread;
use std::time::Duration;

use serde_json::{Value as J, json};

use crate::{Control, PluginRpc, RpcError, Session, is_builtin_namespace, mcp};

/// The longest line served when a [`TcpConfig`] names none: 16 MiB.
pub const DEFAULT_MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
/// How many TCP connections one listener serves at once unless a
/// [`TcpConfig`] says otherwise.
pub const DEFAULT_MAX_CONNECTIONS: usize = 32;
/// How many lines one connection's writer may hold before the connection is
/// given up: a socket that stops reading costs this many lines, never the
/// process's memory.
pub const OUT_QUEUE: usize = 256;
/// How many lines a socket's queue may hold before a `weave.events` note is
/// skipped: notes stop here rather than at [`OUT_QUEUE`], so a burst of
/// pipelined requests that arrives after a stall still finds room to be
/// answered instead of finding the queue [`Full`](TrySendError::Full) and
/// losing the connection (P3).
pub const NOTE_LIMIT: usize = OUT_QUEUE - REPLY_RESERVE;
/// How much of [`OUT_QUEUE`] notes leave free for replies: more than a client's
/// batch of pipelined calls, and few enough that notes still use three quarters
/// of the queue.
pub const REPLY_RESERVE: usize = 64;
/// How many messages may wait for [`Server::poll`] before the readers wait:
/// a flood backs up on the sockets behind this, rather than in memory.
pub const SERVER_QUEUE: usize = 1024;
/// How long [`Server::end`] lets a TCP writer flush what was queued for it --
/// the replies to the last requests -- before it shuts the socket to unblock it
/// (P13). This is not a send timeout: accepted sockets carry only the long
/// [`TcpConfig::write_timeout`] backstop, so a live stalled subscriber is never
/// disconnected by a short one (Q2).
const WRITER_GRACE: Duration = Duration::from_millis(500);
/// The write-timeout backstop a [`TcpConfig`] carries unless told otherwise:
/// 60 s. Long enough that no live client that merely stalls (a debugger, a
/// laptop lid, a busy GUI thread) is ever cut off by it; short enough that a
/// peer that stopped reading for good cannot hold a writer thread, a socket and
/// a connection slot forever. See [`TcpConfig::write_timeout`].
pub const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a TCP writer whose socket was shut is given to notice before its
/// thread is left detached (e.g. Winsock where `shutdown` may not interrupt a
/// blocked `send`).
const WRITER_EXIT: Duration = Duration::from_millis(100);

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
    /// The write-timeout backstop (`SO_SNDTIMEO`) set on every accepted
    /// socket: [`DEFAULT_WRITE_TIMEOUT`] (60 s) by default. `None` sets none,
    /// and a writer parked on a peer that never reads again then stays parked
    /// for as long as that peer is silent. `Some(Duration::ZERO)` is refused by
    /// [`Server::listen_tcp`] (the platform cannot express it).
    ///
    /// A write that makes no progress for this long is terminal for the
    /// connection, never retried (see the module docs): the writer stops, the
    /// socket is shut and closed, and the connection's slot is given back.
    pub write_timeout: Option<Duration>,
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
            write_timeout: Some(DEFAULT_WRITE_TIMEOUT),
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

/// One connection's writer queue, and the one place a socket and a pipe are
/// bounded differently.
///
/// A socket's is a [`sync_channel(OUT_QUEUE)`](sync_channel), because a peer
/// that stops reading is a stranger's flood: it costs [`OUT_QUEUE`] lines and is
/// then given up (A4). A pipe's is an unbounded [`channel`](std::sync::mpsc::channel),
/// because it is this process's own trusted peer: a blocking send there parks
/// the *server loop* -- and a stdio client that writes many requests before
/// reading any reply would deadlock with it, since the server stops reading
/// while it waits (P8). Nothing else drains a pipe's queue but its own writer,
/// so bounding it buys no protection and costs the loop; the count a note reads
/// ([`Server::notify`]) still bounds notes on it.
enum Outbox {
    /// A socket's, bounded at [`OUT_QUEUE`].
    Socket(SyncSender<Outgoing>),
    /// A pipe's, unbounded: never `Full`, so it never blocks the loop.
    Pipe(Sender<Outgoing>),
}

impl Outbox {
    /// Queue one line, reporting `Full` only for a socket (see [`Outbox`]).
    fn try_send(&self, out: Outgoing) -> Result<(), TrySendError<Outgoing>> {
        match self {
            Outbox::Socket(tx) => tx.try_send(out),
            // Unbounded: the only way it fails is a writer that has ended.
            Outbox::Pipe(tx) => tx.send(out).map_err(|e| TrySendError::Disconnected(e.0)),
        }
    }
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
        out: Outbox,
        protocol: Protocol,
        writer: thread::JoinHandle<()>,
        link: Link,
        /// A handle on the socket, for a connection the server must end
        /// from its side.
        socket: Option<TcpStream>,
        /// Lines queued for the writer that it has not written yet.
        queued: Arc<AtomicUsize>,
        /// Signalled once the writer will write nothing more: what
        /// [`Server::end`] waits for before joining, since a peer whose socket
        /// or pipe buffer never drains parks that writer in a blocking write
        /// (P13).
        finished: Receiver<()>,
        /// Shared with the writer thread: once set, it writes nothing more.
        abort_write: Arc<AtomicBool>,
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
    Routed {
        request: u64,
        result: Result<J, RpcError>,
    },
}

struct RoutedRequest {
    connection: u64,
    id: Option<J>,
    cancelled: Arc<AtomicBool>,
    mcp: bool,
    batch: Option<(u64, usize)>,
}

struct RoutedBatch {
    connection: u64,
    remaining: usize,
    replies: Vec<Option<J>>,
}

struct Conn {
    out: Outbox,
    writer: Option<thread::JoinHandle<()>>,
    /// Signalled when the writer has written its last line (see
    /// [`Server::end`]).
    finished: Option<Receiver<()>>,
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
    /// Shared with the writer thread, which checks it before every line it
    /// writes: set by [`Server::end`] (and [`Conn::give_up`]) so a writer that
    /// is between writes starts no new one (see [`Server::end`]). The writer
    /// sets it too as it exits, and a socket's [`SocketReader`] reads it as
    /// end-of-stream, so a reader never outlives its writer on a silent peer.
    abort_write: Arc<AtomicBool>,
}

impl Conn {
    /// Queue one reply for this connection's writer: a socket whose writer is
    /// not draining is given up rather than grown, so a client that stops
    /// reading costs a bounded queue and nothing more.
    ///
    /// A pipe of this process's own is trusted by design, and its queue is
    /// unbounded ([`Outbox`]): its reply is queued rather than waited for, so
    /// the server loop never parks on one, and never cuts the peer off from a
    /// reply it is owed because some *other* peer stopped reading (N3, P8).
    /// Only a writer that has ended takes the connection with it.
    fn send_line(&mut self, line: String) -> SendOutcome {
        if self.closing {
            return SendOutcome::Lost;
        }
        self.send(line, false)
    }

    /// Queue one `weave.events` note: what [`Server::notify`] sends.
    fn send_note(&mut self, line: String) -> SendOutcome {
        if self.closing {
            return SendOutcome::Lost;
        }
        self.send(line, true)
    }

    /// Put one line in the writer's queue. `resumable` says whether it is a
    /// note, which [`Server::notify`] resends from its sequence number, so one
    /// that does not fit is skipped; a reply is not resumable, so a socket whose
    /// queue cannot take it is given up instead.
    fn send(&mut self, line: String, resumable: bool) -> SendOutcome {
        let outcome = match self.out.try_send(Outgoing::Line(line)) {
            Ok(()) => SendOutcome::Queued,
            // Only a socket's queue reports this: a pipe's is unbounded.
            Err(TrySendError::Full(_)) => {
                if resumable {
                    // A note that did not fit is resumable, so it is skipped
                    // rather than paid for with a connection.
                    SendOutcome::Lost
                } else {
                    // A reply to a socket that stopped reading: given up,
                    // socket and all, so the client cannot mistake a stalled
                    // writer for a slow server.
                    self.give_up();
                    SendOutcome::Lost
                }
            }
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
            self.abort_write.store(true, Ordering::Release);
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

/// What a listener hands [`Connection::attach`] for a socket it took: a handle
/// on the socket the server can shut, and the connection's place in the count.
struct Socket {
    stream: TcpStream,
    active: Active,
}

/// A control server: connections in, one queue of requests out.
pub struct Server {
    tx: SyncSender<Incoming>,
    rx: Receiver<Incoming>,
    conns: HashMap<u64, Conn>,
    routed: HashMap<u64, RoutedRequest>,
    batches: HashMap<u64, RoutedBatch>,
    closed_input: std::collections::HashSet<u64>,
    #[cfg(feature = "plugins")]
    plugin_control: crate::plugin_control::PluginControl,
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
        Server {
            tx,
            rx,
            conns: HashMap::new(),
            routed: HashMap::new(),
            batches: HashMap::new(),
            closed_input: Default::default(),
            #[cfg(feature = "plugins")]
            plugin_control: Default::default(),
            next: Default::default(),
            opened: false,
        }
    }

    fn conn_id(&self) -> u64 {
        self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
    }

    /// Serve one connection over a reader and a writer (stdio, a pipe): a
    /// trusted one, which may call every method. Returns its id.
    ///
    /// Such a connection is [`Transport::Local`], and [`Server::end`] joins a
    /// `Transport::Local` writer **unconditionally** -- no grace period, no
    /// `abort_write`, no socket to shut, no write timeout -- so a local peer's
    /// queued replies are never lost (Q1). The price is that ending one waits
    /// for its reader to drain them, on the thread that runs the server loop.
    /// Do not mix a slow pipe reader with TCP connections in the same `Server`
    /// loop: while `end` waits on that pipe, every socket of this server waits
    /// too. Give such a pipe a `Server` (and loop) of its own.
    pub fn attach<R, W>(&self, reader: R, writer: W, protocol: Protocol) -> u64
    where
        R: std::io::Read + Send + 'static,
        W: Write + Send + 'static,
    {
        Connection {
            conn: self.conn_id(),
            tx: self.tx.clone(),
            reader,
            writer,
            link: Link::local(),
            protocol,
            socket: None,
            abort_write: Arc::new(AtomicBool::new(false)),
        }
        .attach()
    }

    /// Serve standard input and output.
    pub fn attach_stdio(&self, protocol: Protocol) -> u64 {
        self.attach(std::io::stdin(), std::io::stdout(), protocol)
    }

    /// Accept connections as *config* says (`127.0.0.1:0` picks a free
    /// port); returns the address it listens on. A bind to an address that
    /// is not loopback is refused with `PermissionDenied` unless
    /// `config.allow_remote`, and a zero `config.write_timeout` with
    /// `InvalidInput`.
    ///
    /// Every accepted socket is given `config.write_timeout` (the 60 s
    /// backstop by default, see [`TcpConfig::write_timeout`]); a socket that
    /// cannot be given it is refused rather than served without it.
    pub fn listen_tcp(&self, config: TcpConfig, protocol: Protocol) -> std::io::Result<SocketAddr> {
        if config.write_timeout == Some(Duration::ZERO) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "a zero write timeout: pass None for no backstop, or a positive duration",
            ));
        }
        let addrs: Vec<SocketAddr> = config.addr.to_socket_addrs()?.collect();
        if addrs.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{}: no address", config.addr),
            ));
        }
        if !config.allow_remote
            && let Some(remote) = addrs.iter().find(|a| !a.ip().is_loopback())
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "{}: {} is not a loopback address: --allow-remote serves the network",
                    config.addr,
                    remote.ip()
                ),
            ));
        }
        let listener = TcpListener::bind(&addrs[..])?;
        let local = listener.local_addr()?;
        let (tx, next) = (self.tx.clone(), self.next.clone());
        let link = Link::tcp(&config);
        let active = Arc::new(AtomicUsize::new(0));
        let (max_connections, write_timeout) = (config.max_connections, config.write_timeout);
        let counting = active.clone();
        thread::Builder::new().name("weave-control-accept".into()).spawn(move || {
            for stream in listener.incoming().flatten() {
                if counting.load(Ordering::Acquire) >= max_connections {
                    // Over the cap: refuse the socket before a thread is
                    // made for it, so a flood costs no memory.
                    let _ = stream.shutdown(Shutdown::Both);
                    continue;
                }
                // The backstop (R5): set on the accepted socket, so it is
                // shared by every clone of it, the writer's included. A socket
                // that cannot take it is refused rather than served without it.
                if let Err(e) = stream.set_write_timeout(write_timeout) {
                    eprintln!("weave-control: a socket that cannot take the write timeout is refused: {e}");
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
                let abort_write = Arc::new(AtomicBool::new(false));
                let reader = SocketReader { stream: reader, abort: abort_write.clone() };
                let writer = SocketWriter(stream);
                Connection {
                    conn,
                    tx: tx.clone(),
                    reader,
                    writer,
                    link: link.clone(),
                    protocol,
                    socket,
                    abort_write,
                }
                .attach();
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
        self.tick(control, session);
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
            #[cfg(feature = "plugins")]
            let plugin_live = !session.plugin_control_sources().is_empty();
            #[cfg(not(feature = "plugins"))]
            let plugin_live = false;
            let live = plugin_live || control.has_live_work();
            let wait = if live {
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
                        if live {
                            last_tick = std::time::Instant::now();
                            self.tick(control, session);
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
                if last_tick.elapsed() >= LIVE_TICK {
                    last_tick = std::time::Instant::now();
                    self.tick(control, session);
                }
                if self.opened && self.conns.is_empty() {
                    return;
                }
            }
        }
    }

    fn tick(&mut self, control: &mut Control, session: &mut dyn Session) {
        let previous = control.last_seq();
        let evaluated = control.tick(session);
        #[cfg(feature = "plugins")]
        self.plugin_control.poll(control, session);
        if evaluated || control.last_seq() != previous {
            self.notify(control);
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
            Incoming::Opened { conn, out, protocol, writer, link, socket, queued, finished, abort_write } => {
                self.opened = true;
                let authenticated = link.transport == Transport::Local || link.token.is_none();
                self.conns.insert(
                    conn,
                    Conn {
                        out,
                        writer: Some(writer),
                        finished: Some(finished),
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
                        abort_write,
                    },
                );
                0
            }
            Incoming::Closed { conn } => {
                // The writer ends once its queue is dropped: let it write
                // what is queued (the replies to the last requests) first.
                if self.conns.get(&conn).is_some_and(|c| c.transport == Transport::Local)
                    && self.routed.values().any(|r| r.connection == conn)
                {
                    self.closed_input.insert(conn);
                } else {
                    self.end(conn);
                }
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
            Incoming::Routed { request, result } => {
                self.routed_result(request, result);
                1
            }
        }
    }

    /// Forget one connection, letting its writer write what was queued first:
    /// the replies to the last requests.
    ///
    /// For a local pipe (`Transport::Local`, e.g. stdio), the peer is this
    /// process's own trusted client and may close stdin before reading stdout:
    /// we always join its writer so no queued replies are lost at process exit
    /// (Q1).
    ///
    /// For a TCP socket, the wait is bounded (P13). The writer is first given
    /// [`WRITER_GRACE`] to flush what was queued. If it has not finished by
    /// then, two things happen, in this order:
    ///
    /// 1. `abort_write` (the connection's `Arc<AtomicBool>`, shared with its
    ///    writer thread) is set. The writer checks it before every line, so it
    ///    stops the **next** write: a writer between lines writes nothing more.
    /// 2. The socket is `shutdown(Shutdown::Both)`. That is what bounds a write
    ///    **already in progress**, parked on a peer that stopped reading: the
    ///    shutdown fails it where the platform can interrupt a blocked `send`,
    ///    and where it cannot (some Winsock cases) the socket's
    ///    [`TcpConfig::write_timeout`] backstop (60 s by default) fails it.
    ///
    /// `end` then waits [`WRITER_EXIT`] more for the writer to say it finished;
    /// a writer that still has not is left detached rather than joined, to end
    /// by the shutdown or the backstop, so the server loop never freezes.
    fn end(&mut self, conn: u64) {
        self.closed_input.remove(&conn);
        self.batches.retain(|_, batch| batch.connection != conn);
        self.routed.retain(|_, routed| {
            if routed.connection != conn {
                return true;
            }
            routed.cancelled.store(true, Ordering::Release);
            false
        });
        let Some(mut c) = self.conns.remove(&conn) else { return };
        let transport = c.transport;
        let writer = c.writer.take();
        let finished = c.finished.take();
        let socket = c.socket.take();
        let abort_write = c.abort_write.clone();
        drop(c);
        if transport == Transport::Local {
            if let Some(w) = writer {
                let _ = w.join();
            }
            return;
        }
        let mut flushed = finished_writing(finished.as_ref(), WRITER_GRACE);
        if !flushed {
            abort_write.store(true, Ordering::Release);
            if let Some(socket) = &socket {
                let _ = socket.shutdown(Shutdown::Both);
            }
            flushed = finished_writing(finished.as_ref(), WRITER_EXIT);
        }
        drop(socket);
        if let Some(w) = writer
            && flushed
        {
            let _ = w.join();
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
        if protocol == Protocol::Control && self.route_batch(conn, &msg, control, session) {
            return;
        }
        if self.route_call(conn, protocol, &msg, session, None) {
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

    fn route_batch(&mut self, conn: u64, msg: &J, control: &mut Control, session: &mut dyn Session) -> bool {
        let Some(parts) = msg.as_array() else { return false };
        if !parts
            .iter()
            .any(|part| part["method"].as_str().and_then(|method| plugin_endpoint(session, method)).is_some())
        {
            return false;
        }
        let batch = self.conn_id();
        self.batches.insert(
            batch,
            RoutedBatch { connection: conn, remaining: parts.len(), replies: vec![None; parts.len()] },
        );
        for (index, part) in parts.iter().enumerate() {
            if !self.route_call(conn, Protocol::Control, part, session, Some((batch, index))) {
                let reply = self.control_message(conn, part, control, session);
                self.batch_result(batch, index, reply);
            }
        }
        true
    }

    fn batch_result(&mut self, batch: u64, index: usize, reply: Option<J>) {
        let Some(state) = self.batches.get_mut(&batch) else { return };
        state.replies[index] = reply;
        state.remaining -= 1;
        if state.remaining == 0 {
            let state = self.batches.remove(&batch).unwrap();
            let replies = state.replies.into_iter().flatten().collect::<Vec<_>>();
            if !replies.is_empty() {
                self.reply(state.connection, J::Array(replies), false);
            }
        }
    }

    fn route_call(
        &mut self,
        conn: u64,
        protocol: Protocol,
        msg: &J,
        session: &dyn Session,
        batch: Option<(u64, usize)>,
    ) -> bool {
        if msg["jsonrpc"] != "2.0" {
            return false;
        }
        let Some(method) = msg["method"].as_str() else { return false };
        if matches!(method, "$/cancelRequest" | "notifications/cancelled") {
            if let Some(id) = msg["params"]
                .get(if method == "$/cancelRequest" { "id" } else { "requestId" })
                .filter(|id| !id.is_null())
            {
                for routed in
                    self.routed.values().filter(|r| r.connection == conn && r.id.as_ref() == Some(id))
                {
                    routed.cancelled.store(true, Ordering::Release);
                }
            }
            if let Some((batch, index)) = batch {
                self.batch_result(batch, index, None);
            }
            return true;
        }
        let (method, params, endpoint, is_mcp) = match protocol {
            Protocol::Control => {
                let Some(endpoint) = plugin_endpoint(session, method) else { return false };
                (method.to_string(), msg["params"].clone(), endpoint, false)
            }
            Protocol::Mcp if method == "tools/call" => {
                let Some(name) = msg["params"]["name"].as_str() else { return false };
                let Some((method, endpoint)) = plugin_tool(session, name) else { return false };
                let prefix = method.split_once('.').unwrap().0;
                let connection = &self.conns[&conn];
                if connection.transport == Transport::Tcp
                    && !connection.allow_namespaces.iter().any(|allowed| allowed == prefix)
                {
                    let error = RpcError::new(
                        RpcError::TRANSPORT_FORBIDDEN,
                        format!(
                            "{prefix}.* is not served over TCP: start the server with --allow-namespace {prefix}"
                        ),
                    );
                    self.reply(conn, error_response(id_of(msg), error), false);
                    return true;
                }
                (method, msg["params"]["arguments"].clone(), endpoint, true)
            }
            Protocol::Mcp => return false,
        };
        let params = if params.is_null() { json!({}) } else { params };
        let request = self.conn_id();
        let id = msg.get("id").cloned();
        let cancelled = Arc::new(AtomicBool::new(false));
        self.routed.insert(
            request,
            RoutedRequest { connection: conn, id, cancelled: cancelled.clone(), mcp: is_mcp, batch },
        );
        let tx = self.tx.clone();
        let request_id = request;
        rpc_pool().spawn(move || {
            let result = endpoint(&method, &params, &cancelled);
            let _ = tx.send(Incoming::Routed { request: request_id, result });
        });
        true
    }

    fn routed_result(&mut self, request: u64, result: Result<J, RpcError>) {
        let Some(routed) = self.routed.remove(&request) else { return };
        let reply = routed.id.map(|id| {
            let result = if routed.mcp { Ok(mcp::tool_result(result)) } else { result };
            match result {
                Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
                Err(error) => error_response(id, error),
            }
        });
        if let Some((batch, index)) = routed.batch {
            self.batch_result(batch, index, reply);
        } else if let Some(value) = reply {
            self.reply(routed.connection, value, false);
        }
        if self.closed_input.contains(&routed.connection)
            && !self.routed.values().any(|r| r.connection == routed.connection)
        {
            self.end(routed.connection);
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
            if c.queued.load(Ordering::Acquire) >= NOTE_LIMIT {
                // The writer is behind by every slot notes may use: this note
                // cannot fit, and building the backlog behind it would only be
                // thrown away. `subscribed` has not moved, so the next tick
                // sends everything since anyway -- and the queue's remaining
                // slots stay free for the replies of a client that pipelines
                // its requests (P3).
                continue;
            }
            let events = control.events_since(since);
            // `dropped` is what `events.take` says: the log no longer holds
            // every event after `since`, so the events here start after a gap.
            // A subscriber that fell further behind than the log reaches back
            // -- a laptop asleep during a long evaluation -- would otherwise
            // apply a catch-up that silently skips an edit or a run's ending
            // (P4).
            let dropped = control.dropped_since(since);
            let note = json!({
                "jsonrpc": "2.0",
                "method": "weave.events",
                "params": {"events": events, "last": last, "dropped": dropped},
            });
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

/// Whether a connection's writer signalled that it will write nothing more
/// within *wait*: `true` for a connection that has no writer to wait for, or
/// one that ended (a `shutdown` a thread cannot interrupt never signals, so the
/// wait is what bounds it).
fn finished_writing(finished: Option<&Receiver<()>>, wait: Duration) -> bool {
    match finished {
        Some(done) => !matches!(done.recv_timeout(wait), Err(RecvTimeoutError::Timeout)),
        None => true,
    }
}

/// A socket writer that ends the write half when the writer thread does: what
/// was queued before was written and flushed, so the peer reads a clean end
/// rather than a reset (N14). The read half is never shut here; the reader
/// owns it and ends it with its own handle.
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
        // The write half alone: what was flushed is followed by a FIN, so a
        // peer reads the last line (a refusal, say) and then end-of-stream.
        //
        // Never both halves. A `SD_RECEIVE` shutdown on Windows resets a socket
        // whose receive buffer still holds bytes the peer sent, and a reset can
        // discard a reply that peer has not read yet. Those are the very bytes
        // the reader is discarding at this point (see [`discard_input`]), so
        // shutting the read half here races that drain and can lose the reply
        // it exists to protect (N14). The read half is the reader's: it drains
        // what will never be read and then drops its own handle.
        let _ = self.0.shutdown(Shutdown::Write);
    }
}

/// How long a socket's reader waits for a byte before it looks at the
/// connection's abort flag again (see [`SocketReader`]).
///
/// The 100 ms slice is mandatory, not a tuning knob. A blocking `recv` is woken
/// by `shutdown` on Unix, but on Windows it is not: a socket another thread
/// shuts down leaves `recv` parked, so a reader waiting on a peer that never
/// sends again would hold its thread, its socket handle and its slot in
/// [`TcpConfig::max_connections`] for as long as that peer stays silent. A short
/// read timeout (`SO_RCVTIMEO`) is no way out either: once one fires, Winsock
/// leaves the socket in an undefined state. `poll` / `WSAPoll` slices change
/// nothing on the socket, so this is not something to "optimise" back into a
/// blocking read.
const READ_POLL: Duration = Duration::from_millis(100);

/// A socket's read half, which stops once its connection is aborted.
///
/// A reader parked in a blocking `recv` on a peer that never sends again is
/// not woken by `shutdown` on Windows (only closing *that* handle would), so
/// once the writer had stopped -- the write-timeout backstop, an end, a close
/// -- the reader thread, its socket handle and the connection's slot in
/// [`TcpConfig::max_connections`] would stay parked for as long as the peer
/// stays silent. This reader instead waits for readability for at most
/// [`READ_POLL`] at a time (`poll` / `WSAPoll`, which, unlike a read timeout
/// -- `SO_RCVTIMEO` leaves a Winsock socket in an undefined state when it
/// fires -- changes nothing on the socket), and reads as end-of-stream once
/// the connection's `abort_write` flag is set. Every writer of a socket sets
/// it as it exits.
struct SocketReader {
    stream: TcpStream,
    abort: Arc<AtomicBool>,
}

impl Read for SocketReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.abort.load(Ordering::Acquire) {
                return Ok(0);
            }
            match readable(&self.stream, READ_POLL) {
                Ok(true) => return self.stream.read(buf),
                Ok(false) => continue,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

/// Whether *stream* has something to read -- a byte, an end, an error --
/// within *wait*. Nothing about the socket changes either way.
#[cfg(unix)]
fn readable(stream: &TcpStream, wait: Duration) -> std::io::Result<bool> {
    use std::os::unix::io::AsRawFd;
    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }
    const POLLIN: i16 = 0x0001;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    type Nfds = core::ffi::c_ulong;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    type Nfds = core::ffi::c_uint;
    unsafe extern "C" {
        fn poll(fds: *mut PollFd, nfds: Nfds, timeout: i32) -> i32;
    }
    let mut fd = PollFd { fd: stream.as_raw_fd(), events: POLLIN, revents: 0 };
    let millis = i32::try_from(wait.as_millis()).unwrap_or(i32::MAX);
    // SAFETY: one `pollfd` of this call's own, and `nfds` says one.
    let ready = unsafe { poll(&mut fd, 1, millis) };
    if ready < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(ready > 0)
}

/// Whether *stream* has something to read -- a byte, an end, an error --
/// within *wait*. Nothing about the socket changes either way.
#[cfg(windows)]
fn readable(stream: &TcpStream, wait: Duration) -> std::io::Result<bool> {
    use std::os::windows::io::AsRawSocket;
    #[repr(C)]
    struct WsaPollFd {
        fd: usize,
        events: i16,
        revents: i16,
    }
    /// Normal data readable (`POLLIN` is not accepted by every Winsock).
    const POLLRDNORM: i16 = 0x0100;
    #[link(name = "ws2_32")]
    unsafe extern "system" {
        fn WSAPoll(fds: *mut WsaPollFd, nfds: u32, timeout: i32) -> i32;
    }
    let mut fd = WsaPollFd { fd: stream.as_raw_socket() as usize, events: POLLRDNORM, revents: 0 };
    let millis = i32::try_from(wait.as_millis()).unwrap_or(i32::MAX);
    // SAFETY: one `WSAPOLLFD` of this call's own, and `nfds` says one.
    let ready = unsafe { WSAPoll(&mut fd, 1, millis) };
    if ready < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(ready > 0)
}

/// How much of a peer's unread input is discarded before its socket closes
/// (see [`discard_input`]): enough for a line's tail and the lines pipelined
/// behind it, never enough for a peer that keeps sending to buy its reader
/// thread anything.
const DRAIN_MAX_BYTES: usize = 64 * 1024;

/// How long discarding a peer's unread input may take in all, so a peer that
/// keeps sending cannot hold a connection's reader thread (and its slot in
/// [`TcpConfig::max_connections`]) open with it (see [`discard_input`]).
const DRAIN_BUDGET: Duration = Duration::from_millis(200);

/// How long one readability wait inside that discard may last: a short slice,
/// so a peer with nothing more to send costs one of these and no more.
const DRAIN_POLL: Duration = Duration::from_millis(25);

/// Discard what *stream*'s peer has already sent and this connection will never
/// read, so that closing the socket ends the connection rather than resetting
/// it (N14).
///
/// Winsock answers a `closesocket` that finds unread bytes in the kernel's
/// receive buffer with a reset -- `WSAECONNRESET`, os error 10054 at the peer --
/// and a reset can discard a reply the peer is still reading, so a refusal can
/// be lost that way. A reader that stops at a refusal has almost always left
/// the tail of that line, or the lines pipelined behind it, unread: discarding
/// them here makes the close a clean end-of-stream instead.
///
/// It is bounded twice, by [`DRAIN_MAX_BYTES`] and by [`DRAIN_BUDGET`], so a
/// peer that keeps sending cannot hold the thread: what is left after that is a
/// connection that would have been reset anyway.
fn discard_input(mut stream: &TcpStream) {
    let mut buf = [0u8; 4096];
    let mut discarded = 0;
    let deadline = std::time::Instant::now() + DRAIN_BUDGET;
    while discarded < DRAIN_MAX_BYTES {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        // Nothing readable means the receive buffer is empty, which is exactly
        // what keeps the close from resetting the connection.
        match readable(stream, left.min(DRAIN_POLL)) {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(read) => discarded += read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}

/// One connection's writer thread, as it starts: the queue it drains, the half
/// it writes to, and what it shares with the rest of the connection.
struct ConnectionWriter<W> {
    /// The id the server knows this connection by (its thread's name, too).
    conn: u64,
    /// Lines to write, in order; the queue closing means there will be no more.
    out: Receiver<Outgoing>,
    writer: W,
    /// `Conn::queued`'s other side: how many lines are still here to write.
    queued: Arc<AtomicUsize>,
    /// Read before every line: set by [`Server::end`] and [`Conn::give_up`], and
    /// by this thread as it ends, so no write starts after it (P13).
    abort: Arc<AtomicBool>,
    /// Signalled once this thread will write nothing more, which is what
    /// [`Server::end`] waits for rather than joining a thread a peer's full
    /// buffer may have parked (P13).
    done: Sender<()>,
}

impl<W> ConnectionWriter<W>
where
    W: Write + Send + 'static,
{
    /// Start the thread that writes what is queued for this connection.
    ///
    /// It ends when the queue closes, on [`Outgoing::Close`], and on any write
    /// error -- none of which is retried. A socket's `TimedOut` / `WouldBlock`
    /// is the write-timeout backstop (`TcpConfig::write_timeout`): the peer made
    /// no progress for that long, and after a Winsock `WSAETIMEDOUT` the
    /// socket's state is undefined, so a retry could put the same bytes -- or a
    /// lone newline -- on the stream twice.
    fn spawn(self) -> thread::JoinHandle<()> {
        let ConnectionWriter { conn, out, mut writer, queued, abort, done } = self;
        thread::Builder::new()
            .name(format!("weave-control-write-{conn}"))
            .spawn(move || {
                for queued_line in out {
                    // `Server::end` (or a give-up) set this: no new write starts.
                    if abort.load(Ordering::Acquire) {
                        break;
                    }
                    // Any error ends this writer, and none is retried. Dropping
                    // `writer` below shuts the socket, which ends the reader and
                    // frees the connection.
                    let stop = match queued_line {
                        Outgoing::Line(line) => match write_line(&mut writer, line, &queued) {
                            Ok(()) => false,
                            Err(e) => {
                                if matches!(
                                    e.kind(),
                                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                                ) {
                                    eprintln!(
                                        "weave-control: connection {conn}: a write made no progress \
                                         within the write timeout; closing the connection"
                                    );
                                }
                                true
                            }
                        },
                        Outgoing::Close => true,
                    };
                    if stop {
                        break;
                    }
                }
                // This writer writes nothing more, so the connection is over: a
                // socket's reader stops at its next poll (`SocketReader`) rather
                // than waiting on a peer that may never send again, and the
                // socket is shut now (a `SocketWriter` does so as it drops)
                // rather than when the thread is joined. A pipe's reader does
                // not look at it.
                abort.store(true, Ordering::Release);
                drop(writer);
                // Nothing more will be written: `Server::end` waits for this
                // rather than joining a thread a peer's full buffer may have
                // parked (P13).
                let _ = done.send(());
            })
            .expect("spawn writer")
    }
}

/// Write one queued line and count it off *queued*, which is what
/// [`Server::notify`] reads to skip a note that cannot fit.
///
/// The line and its newline go as one buffer, so a failure can never leave a
/// line written without its terminator and then the terminator written again.
fn write_line(writer: &mut impl Write, line: String, queued: &AtomicUsize) -> std::io::Result<()> {
    let mut framed = line.into_bytes();
    framed.push(b'\n');
    let wrote = writer.write_all(&framed).and_then(|_| writer.flush());
    queued.fetch_sub(1, Ordering::AcqRel);
    wrote
}

/// One connection's reader thread, as it starts: what it reads, where its lines
/// go, and what it must give back when it ends.
struct ConnectionReader<R> {
    /// The id the server knows this connection by.
    conn: u64,
    reader: R,
    /// Where the lines it reads go: the server's queue of requests.
    tx: SyncSender<Incoming>,
    /// The longest line it serves ([`Link::max_line_bytes`]), and how it was
    /// reached, which decides what its framing refuses.
    max_line_bytes: usize,
    transport: Transport,
    /// Its place in the listener's [`TcpConfig::max_connections`], given back
    /// when this reader ends however it ends; `None` over a pipe, which holds
    /// no place in a count.
    active: Option<Active>,
    /// A handle on the socket, used for nothing but discarding what the peer
    /// already sent before the socket closes (see [`discard_input`]); `None`
    /// over a pipe.
    drain: Option<TcpStream>,
}

impl<R> ConnectionReader<R>
where
    R: std::io::Read + Send + 'static,
{
    /// Start the thread that reads this connection's lines, one message a line.
    fn spawn(self) -> thread::JoinHandle<()> {
        let ConnectionReader { conn, reader, tx, max_line_bytes, transport, active, drain } = self;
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
                    // A line over the cap ends the connection, and says why
                    // first: the reply is JSON-RPC framing, never anything an
                    // HTTP client could parse (N16).
                    if content.len() > max_line_bytes {
                        let error = RpcError::new(
                            RpcError::PARSE,
                            format!(
                                "a line over {max_line_bytes} bytes: this connection reads one \
                                 JSON-RPC message a line"
                            ),
                        );
                        let _ = tx.send(Incoming::Refused { conn, error });
                        break;
                    }
                    let Ok(text) = std::str::from_utf8(content) else { break };
                    let text = match frame(text, transport) {
                        Framed::Line(text) => text,
                        // A batch is not served over a socket: the client is
                        // told, then the connection goes (N16).
                        Framed::Batch => {
                            let error = RpcError::new(
                                RpcError::INVALID_REQUEST,
                                "a JSON-RPC batch is not served over a socket: send one message a \
                                 line, and call a local server for batched requests",
                            );
                            let _ = tx.send(Incoming::Refused { conn, error });
                            break;
                        }
                        // Nothing a JSON-RPC client sent -- an HTTP request, a
                        // byte-order mark, bytes that are not UTF-8: closed with
                        // no reply at all, so a smuggled HTTP request gets
                        // nothing it can parse back.
                        Framed::Foreign => break,
                    };
                    if text.is_empty() {
                        continue;
                    }
                    if tx.send(Incoming::Message { conn, text: text.to_string() }).is_err() {
                        break;
                    }
                }
                // Whatever this connection will never serve -- the tail of an
                // oversized line, the lines pipelined behind a refusal -- is
                // discarded before anything closes the socket: left in the
                // kernel's receive buffer, it makes the close a reset that can
                // take the refusal reply with it (N14).
                if let Some(socket) = &drain {
                    discard_input(socket);
                }
                let _ = tx.send(Incoming::Closed { conn });
            })
            .expect("spawn reader")
    }
}

/// One connection being attached: its two halves, its id, and the terms it was
/// accepted under. Gathered into one value so a connection is attached from one
/// argument rather than eight.
struct Connection<R, W> {
    /// The id the server knows it by.
    conn: u64,
    /// The server's queue of requests, where its lines are dispatched.
    tx: SyncSender<Incoming>,
    /// Its read half: a socket's bounded-poll reader, or a pipe.
    reader: R,
    /// Its write half: a socket that ends the connection as it drops, or a pipe.
    writer: W,
    /// What it may do, and how it was reached.
    link: Link,
    /// Which API it speaks.
    protocol: Protocol,
    /// The socket the server can shut, with the connection's place in the
    /// listener's count; `None` over a pipe.
    socket: Option<Socket>,
    /// Shared with its writer thread, which checks it before every line it
    /// writes: set by [`Server::end`] (and [`Conn::give_up`]) so a writer
    /// between lines starts no new one (see [`Server::end`]). The writer sets it
    /// too as it exits, and a socket's [`SocketReader`] reads it as
    /// end-of-stream, so a reader never outlives its writer on a silent peer.
    abort_write: Arc<AtomicBool>,
}

impl<R, W> Connection<R, W>
where
    R: std::io::Read + Send + 'static,
    W: Write + Send + 'static,
{
    /// Serve this connection: start its writer, tell the server it is open, and
    /// start its reader. Returns its id.
    ///
    /// A socket's queue is bounded (see [`Outbox`]): a peer that stops reading
    /// is given up rather than grown. A pipe's is unbounded, so no reply to this
    /// process's own peer is ever dropped and the server loop never waits for
    /// one (P8).
    fn attach(self) -> u64 {
        let Connection { conn, tx, reader, writer, link, protocol, socket, abort_write } = self;
        let (out, out_rx) = outbox(link.transport);
        // Lines the writer still has to write: `Conn::queued`, and `Conn::send`
        // is the only thing that adds to it.
        let queued = Arc::new(AtomicUsize::new(0));
        let (done, finished) = channel::<()>();
        let writer = ConnectionWriter {
            conn,
            out: out_rx,
            writer,
            queued: queued.clone(),
            abort: abort_write.clone(),
            done,
        }
        .spawn();
        let (socket, active) = match socket {
            Some(Socket { stream, active }) => (Some(stream), Some(active)),
            None => (None, None),
        };
        // The reader discards what a peer sends and this connection never serves
        // through a handle of its own, so the discarding cannot consume a line
        // this connection is still going to read.
        let drain = socket.as_ref().and_then(|stream| stream.try_clone().ok());
        let (max_line_bytes, transport) = (link.max_line_bytes, link.transport);
        let _ = tx.send(Incoming::Opened {
            conn,
            out,
            protocol,
            writer,
            link,
            socket,
            queued,
            finished,
            abort_write,
        });
        ConnectionReader { conn, tx, reader, max_line_bytes, transport, active, drain }.spawn();
        conn
    }
}

/// The queue a connection's lines wait in, with the writer's end of it: bounded
/// for a socket, unbounded for a pipe (see [`Outbox`]).
fn outbox(transport: Transport) -> (Outbox, Receiver<Outgoing>) {
    match transport {
        Transport::Tcp => {
            let (tx, rx) = sync_channel::<Outgoing>(OUT_QUEUE);
            (Outbox::Socket(tx), rx)
        }
        Transport::Local => {
            let (tx, rx) = channel::<Outgoing>();
            (Outbox::Pipe(tx), rx)
        }
    }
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

fn plugin_endpoint(session: &dyn Session, method: &str) -> Option<PluginRpc> {
    let (prefix, name) = method.split_once('.')?;
    if name.is_empty() {
        return None;
    }
    session.plugin_rpc(prefix)
}

fn plugin_tool(session: &dyn Session, name: &str) -> Option<(String, PluginRpc)> {
    if let Some(endpoint) = plugin_endpoint(session, name) {
        return Some((name.to_string(), endpoint));
    }
    name.rmatch_indices('_').find_map(|(index, _)| {
        let prefix = &name[..index];
        let endpoint = session.plugin_rpc(prefix)?;
        let method = &name[index + 1..];
        if method.is_empty() {
            return None;
        }
        Some((format!("{prefix}.{method}"), endpoint))
    })
}

fn rpc_pool() -> &'static crate::work::WorkPool {
    static POOL: std::sync::OnceLock<crate::work::WorkPool> = std::sync::OnceLock::new();
    POOL.get_or_init(|| crate::work::WorkPool::new("weave-plugin-rpc", 16))
}
fn error_response(id: J, e: RpcError) -> J {
    json!({"jsonrpc": "2.0", "id": id, "error": e.to_json()})
}

// ── the launch token ─────────────────────────────────────────────────────

/// Where a TCP launch's token came from, so the startup banner reports the
/// truth rather than claiming `--no-auth` whenever no generated file exists (Q6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenSource {
    /// `--no-auth`: connections are genuinely unauthenticated.
    Disabled,
    /// Literal token from `--token`.
    Flag,
    /// Token read from `--token-file <path>`.
    FlagFile(PathBuf),
    /// Token read from `WEAVE_CONTROL_TOKEN`.
    Env,
    /// Fresh 32-byte token written to this launch's own token file.
    GeneratedFile(PathBuf),
}

impl TokenSource {
    /// Human-readable stderr startup banner line for *program*.
    pub fn banner(&self, program: &str) -> String {
        match self {
            TokenSource::GeneratedFile(path) => format!(
                "{program}: token in {} (pass --connect-token-file, WEAVE_CONTROL_TOKEN_FILE or WEAVE_CONTROL_TOKEN)",
                path.display()
            ),
            TokenSource::Flag => format!("{program}: TCP connections authenticated (token from --token)"),
            TokenSource::FlagFile(path) => {
                format!(
                    "{program}: TCP connections authenticated (token from --token-file {})",
                    path.display()
                )
            }
            TokenSource::Env => {
                format!("{program}: TCP connections authenticated (token from WEAVE_CONTROL_TOKEN)")
            }
            TokenSource::Disabled => format!("{program}: --no-auth: TCP connections are not authenticated"),
        }
    }
}

/// The token a launch's socket connections authenticate with, how it was
/// sourced, and the file this process generated it into (kept until `serve`
/// returns, then removed).
pub struct Launch {
    pub token: Option<String>,
    pub file: Option<TokenFile>,
    pub source: TokenSource,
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
    /// process's token file. The caller holds the returned [`Launch`] (and its
    /// [`TokenFile`], if any) until it stops serving, and prints
    /// `launch.source.banner(...)`.
    pub fn config(self, addr: impl Into<String>) -> std::io::Result<(TcpConfig, Launch)> {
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
            token: launch.token.clone(),
            allow_plugins: self.allow_plugins,
            allow_namespaces: self.allow_namespaces,
            ..TcpConfig::default()
        };
        Ok((config, launch))
    }
}

fn invalid_input(message: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, message)
}

/// The token a launch's socket connections authenticate with: `--no-auth`
/// (none), `--token`, `--token-file`, `WEAVE_CONTROL_TOKEN`, or a fresh
/// 32-byte secret written to this process's token file.
///
/// `WEAVE_CONTROL_TOKEN_FILE` is deliberately **client-side only** (Q3): a
/// user exports it to point `weave-gpui --connect` or Silk at a running
/// server's generated token file, which is deleted when that server exits. If
/// the server read it too, a stale export would prevent the next server from
/// starting and a live export would silently hijack another server's token.
pub fn launch_token(
    literal: Option<String>,
    token_file: Option<PathBuf>,
    no_auth: bool,
) -> std::io::Result<Launch> {
    launch_token_with(literal, token_file, no_auth, |name| std::env::var_os(name))
}

fn launch_token_with(
    literal: Option<String>,
    token_file: Option<PathBuf>,
    no_auth: bool,
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> std::io::Result<Launch> {
    if no_auth {
        return Ok(Launch { token: None, file: None, source: TokenSource::Disabled });
    }
    if let Some(token) = literal {
        return Ok(Launch { token: Some(token), file: None, source: TokenSource::Flag });
    }
    if let Some(path) = token_file {
        let token = read_token(&path)?;
        return Ok(Launch { token: Some(token), file: None, source: TokenSource::FlagFile(path) });
    }
    if let Some(token) = env("WEAVE_CONTROL_TOKEN") {
        let token = token.to_string_lossy().trim().to_string();
        if !token.is_empty() {
            return Ok(Launch { token: Some(token), file: None, source: TokenSource::Env });
        }
    }
    let token = fresh_token()?;
    let file = write_token(&token)?;
    let source = TokenSource::GeneratedFile(file.path().to_path_buf());
    Ok(Launch { token: Some(token), file: Some(file), source })
}

/// The token *path* holds, trimmed: a file with nothing but whitespace is a
/// launch that would authenticate nobody, so it is refused rather than used.
fn read_token(path: &std::path::Path) -> std::io::Result<String> {
    let token = std::fs::read_to_string(path)?.trim().to_string();
    if token.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{}: an empty token file", path.display()),
        ));
    }
    Ok(token)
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
/// Every other `control-<host>-<pid>.token` of *this host* whose pid is gone is
/// swept on the way (see [`sweep_tokens`]): a launch cannot remove what a
/// crash left behind, and a tool that finds servers by globbing this folder
/// must not find the dead ones forever (N15).
pub fn write_token(token: &str) -> std::io::Result<TokenFile> {
    let dir = token_dir()?;
    create_dir(&dir)?;
    sweep_tokens(&dir);
    let path = dir.join(token_file_name(std::process::id()));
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

/// The name this host gives the token file of the process *pid*:
/// `control-<host>-<pid>.token`.
///
/// The host is in the name because a token folder can be shared by more than
/// one machine -- `$HOME/.local/state/weave` on an NFS home or an HPC login
/// node, and any folder across pid namespaces -- where a pid says nothing about
/// a process on another host (P9).
pub fn token_file_name(pid: u32) -> String {
    format!("control-{}-{pid}.token", host_label())
}

/// Remove the token files of launches of *this host* that are gone, best
/// effort.
///
/// A `control-<host>-<pid>.token` whose process no longer exists is a token
/// nobody holds and a pid that will be handed out again: sweeping it is what
/// keeps this folder a list of the servers that *are* running. A file this
/// process may not remove, or whose pid it cannot ask about (a process of
/// another account), is left alone: "not provably gone" is not "gone".
///
/// Another host's files are never touched: a pid that no process on this
/// machine has may be a live server on the machine that wrote the file, so
/// asking `kill(pid, 0)` here answers the wrong question (P9).
///
/// A legacy, hostless `control-<pid>.token` (what launches wrote before the
/// host was put in the name) says nothing about which machine wrote it, so a
/// dead local pid alone does not make it this host's. It is swept only when it
/// is **both** older than [`LEGACY_TOKEN_MAX_AGE`] (24 h) by its mtime **and**
/// its pid is dead here: a fresh one may be a live server of another host on a
/// shared or roaming state folder, and is never touched.
///
/// macOS caveat: the host name `gethostname` reports there can change with the
/// network -- DHCP or a captive network hands out a name, or the machine falls
/// back to its `.local` name -- so a launch's file may carry a name this same
/// Mac no longer reports. Such a file looks like another host's and is left in
/// place (orphaned, not deleted). That fails safe -- a live server's token is
/// never removed by a host that cannot tell it is its own -- at the cost of the
/// odd stale file a person may delete by hand; a client must still treat a
/// file it finds there as a hint, not as proof that a server is running. Set a
/// stable `LocalHostName`/`HostName` (`scutil --set HostName ...`) to avoid it.
fn sweep_tokens(dir: &std::path::Path) {
    sweep_tokens_with(dir, &host_label(), LEGACY_TOKEN_MAX_AGE);
}

/// How old a legacy, hostless `control-<pid>.token` must be (by its mtime)
/// before a sweep may remove it, its pid being dead here as well: 24 h.
const LEGACY_TOKEN_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// [`sweep_tokens`] for *host*, with the legacy files' age threshold as a
/// parameter (so a test can name it).
fn sweep_tokens_with(dir: &std::path::Path, host: &str, legacy_max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let me = std::process::id();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let pid = if let Some(pid) = token_pid(host, name) {
            pid
        } else if let Some(pid) = legacy_token_pid(name) {
            // An mtime that cannot be read, or one in the future, is not
            // provably old.
            let old = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age > legacy_max_age);
            if !old {
                continue;
            }
            pid
        } else {
            continue;
        };
        if pid == me || process_alive(pid) {
            continue;
        }
        let _ = std::fs::remove_file(entry.path());
    }
}

/// The pid a token file of *host* carries: `control-<host>-<pid>.token`.
/// `None` for any other file, another host's included.
fn token_pid(host: &str, name: &str) -> Option<u32> {
    name.strip_prefix("control-")?.strip_prefix(host)?.strip_prefix('-')?.strip_suffix(".token")?.parse().ok()
}

/// The pid a legacy, hostless token file carries: `control-<pid>.token`, the
/// pid being all digits. `None` for any other name -- a `control-<host>-<pid>`
/// one included, since a `-` never parses as part of a number.
fn legacy_token_pid(name: &str) -> Option<u32> {
    let digits = name.strip_prefix("control-")?.strip_suffix(".token")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// This machine's name, sanitized to what a file name may carry:
/// `[A-Za-z0-9_-]`, at most 64 of them, `"local"` when the name cannot be read.
/// Every other character becomes `_`, so `node-7.cluster` is `node-7_cluster`
/// and two hosts still differ unless their names do.
fn host_label() -> String {
    let label: String = host_name()
        .chars()
        .take(64)
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    if label.is_empty() { "local".to_string() } else { label }
}

/// This machine's name as the platform reports it, or empty when it cannot be
/// read: `gethostname(2)` first on Unix (so macOS, Linux, and BSDs all get the
/// real host name rather than falling back to `"local"`, Q7), then `/proc` /
/// `/etc/hostname`, then `HOSTNAME` / `COMPUTERNAME`.
fn host_name() -> String {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn gethostname(name: *mut core::ffi::c_char, len: usize) -> i32;
        }
        let mut buf = [0u8; 256];
        // SAFETY: `buf` is a writable byte buffer of length `buf.len()`.
        if unsafe { gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            if let Ok(name) = std::str::from_utf8(&buf[..end]) {
                let name = name.trim().to_string();
                if !name.is_empty() {
                    return name;
                }
            }
        }
    }
    let files: &[&str] = if cfg!(unix) { &["/proc/sys/kernel/hostname", "/etc/hostname"] } else { &[] };
    for path in files {
        if let Ok(name) = std::fs::read_to_string(path) {
            let name = name.trim().to_string();
            if !name.is_empty() {
                return name;
            }
        }
    }
    for variable in ["HOSTNAME", "COMPUTERNAME"] {
        if let Some(name) = std::env::var_os(variable) {
            let name = name.to_string_lossy().trim().to_string();
            if !name.is_empty() {
                return name;
            }
        }
    }
    String::new()
}

/// Whether *pid* names a process that exists now.
#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    /// No such process: the one answer that means "gone".
    const ESRCH: i32 = 3;
    unsafe extern "C" {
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
    unsafe extern "system" {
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
unsafe extern "system" {
    /// The system's cryptographically secure generator (`bcrypt.h`).
    fn BCryptGenRandom(algorithm: *mut core::ffi::c_void, buffer: *mut u8, len: u32, flags: u32) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `Server` holding one connection over *transport*, and the receiving
    /// end a test drains by hand: what a peer that is not reading looks like
    /// from inside.
    ///
    /// A socket's queue holds *capacity* lines; a pipe's is unbounded, as the
    /// real one is (`Outbox`).
    fn stalled(transport: Transport, capacity: usize) -> (Server, Receiver<Outgoing>) {
        let (out, lines) = match transport {
            Transport::Tcp => {
                let (out, lines) = sync_channel(capacity);
                (Outbox::Socket(out), lines)
            }
            Transport::Local => {
                let (out, lines) = std::sync::mpsc::channel();
                (Outbox::Pipe(out), lines)
            }
        };
        let mut server = Server::new();
        server.conns.insert(
            1,
            Conn {
                out,
                writer: None,
                finished: None,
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
                abort_write: Arc::new(AtomicBool::new(false)),
            },
        );
        (server, lines)
    }

    /// Take one queued line the way a writer thread does: the line goes, and
    /// the connection's count of what the writer still owes comes down with it.
    fn written(server: &Server, lines: &Receiver<Outgoing>) -> Outgoing {
        let out = lines.try_recv().expect("a queued line");
        server.conns[&1].queued.fetch_sub(1, Ordering::AcqRel);
        out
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
        // Notes stop at NOTE_LIMIT, so a subscriber that stalled for a moment
        // keeps a reply's worth of slots behind them (P3).
        let (mut server, lines) = stalled(Transport::Tcp, OUT_QUEUE);
        let mut control = Control::new();
        for index in 0..NOTE_LIMIT {
            control.log_event(json!({"kind": "computing", "uid": format!("n{index}")}));
            server.notify(&control);
        }
        assert_eq!(
            server.conns[&1].subscribed,
            Some(NOTE_LIMIT as u64),
            "the notes that went moved the sequence on"
        );

        control.log_event(json!({"kind": "computing", "uid": "beyond"}));
        server.notify(&control);
        let c = &server.conns[&1];
        assert!(!c.closing, "a note that did not fit must not give the subscriber up");
        assert_eq!(c.subscribed, Some(NOTE_LIMIT as u64), "and must not claim it was delivered");
        assert_eq!(c.queued.load(Ordering::Acquire), NOTE_LIMIT, "nothing was queued past the note limit");

        // The peer reads everything that was queued, so the writer is no longer
        // behind by the limit: the next tick sends the note that did not fit,
        // plus what is new, as one note.
        for index in 1..=NOTE_LIMIT as u64 {
            let Outgoing::Line(line) = written(&server, &lines) else { panic!("a note") };
            let queued: J = serde_json::from_str(&line).expect("a note");
            assert_eq!(seqs(&queued), vec![index], "note {index} is still the one it was");
        }
        assert_eq!(server.conns[&1].queued.load(Ordering::Acquire), 0, "the writer has caught up");
        control.log_event(json!({"kind": "computing", "uid": "n5"}));
        server.notify(&control);
        let catch_up = note(&lines);
        assert_eq!(
            seqs(&catch_up),
            vec![NOTE_LIMIT as u64 + 1, NOTE_LIMIT as u64 + 2],
            "the note that did not fit, and the event after it"
        );
        assert_eq!(catch_up["params"]["last"], json!(NOTE_LIMIT as u64 + 2));
        assert_eq!(server.conns[&1].subscribed, Some(NOTE_LIMIT as u64 + 2));
        assert!(!server.conns[&1].closing);
    }

    #[test]
    fn notes_leave_a_reserve_of_the_queue_for_pipelined_replies() {
        // The reviewer's probe (P3): notes saturate the queue, then a burst of
        // pipelined requests arrives. Every reply must fit, or the socket is
        // reset on a client that only stalled for a moment.
        let (mut server, _lines) = stalled(Transport::Tcp, OUT_QUEUE);
        let mut control = Control::new();
        for index in 0..NOTE_LIMIT {
            control.log_event(json!({"kind": "computing", "uid": format!("n{index}")}));
            server.notify(&control);
        }
        assert_eq!(server.conns[&1].queued.load(Ordering::Acquire), NOTE_LIMIT);
        for id in 0..REPLY_RESERVE {
            server.reply(1, json!({"jsonrpc": "2.0", "id": id, "result": {}}), false);
        }
        let c = &server.conns[&1];
        assert!(!c.closing, "every reply in the burst found a slot");
        assert_eq!(c.queued.load(Ordering::Acquire), OUT_QUEUE, "the reserve is exactly the headroom");
        // Only a peer that is not reading at all reaches the queue's end.
        server.reply(1, json!({"jsonrpc": "2.0", "id": 99, "result": {}}), false);
        assert!(server.conns[&1].closing, "past that, a socket that never reads is given up (A4)");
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
    fn a_pipe_takes_more_than_a_socket_queue_and_its_reader_gets_every_reply() {
        // P8: a pipe's queue is unbounded, so a peer that writes its requests
        // before reading any reply (a stdio client piped into a consumer that
        // reads at EOF) never parks the server loop, and no reply is lost. The
        // reader here does not read at all until the burst is over -- and long
        // enough after it that a server loop that waited would be seen doing
        // it, rather than hanging the test.
        let (mut server, lines) = stalled(Transport::Local, 0);
        let replies = OUT_QUEUE * 2;
        let reader = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(1));
            let mut ids = Vec::new();
            for _ in 0..replies {
                match lines.recv() {
                    Ok(Outgoing::Line(line)) => {
                        let reply: J = serde_json::from_str(&line).expect("a reply");
                        ids.push(reply["id"].as_u64().expect("an id"));
                    }
                    _ => break,
                }
            }
            ids
        });

        let started = std::time::Instant::now();
        for id in 0..replies {
            server.reply(1, json!({"jsonrpc": "2.0", "id": id, "result": {}}), false);
        }
        let queued = started.elapsed();
        assert!(
            queued < Duration::from_millis(500),
            "queueing {replies} replies for a pipe never waits for its reader: {queued:?}"
        );
        let c = &server.conns[&1];
        assert!(!c.closing, "a pipe's reply is never dropped");
        assert_eq!(c.queued.load(Ordering::Acquire), replies, "all of them are the writer's");

        // The reader drains: every reply is there, in the order it was made.
        let ids = reader.join().expect("the reader ends");
        assert_eq!(ids, (0..replies as u64).collect::<Vec<u64>>());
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

    #[test]
    fn a_catch_up_note_says_the_log_no_longer_reaches_back() {
        // P4: a subscriber that fell further behind than the log reaches back --
        // a laptop asleep during a long evaluation -- gets a note that says its
        // catch-up has a hole in it, exactly as `events.take` does, so a view
        // can read the graph again instead of drawing a stale one.
        let (mut server, lines) = stalled(Transport::Tcp, OUT_QUEUE);
        let mut control = Control::new();
        control.log_limit = 4;
        for index in 0..10 {
            control.log_event(json!({"kind": "computing", "uid": format!("n{index}")}));
        }
        server.notify(&control);
        let gap = note(&lines);
        assert_eq!(seqs(&gap), vec![7, 8, 9, 10], "the log keeps the newest four");
        assert_eq!(gap["params"]["dropped"], json!(true), "and the note says the rest is gone");

        // A subscriber the log still covers is told nothing is missing.
        server.conns.get_mut(&1).expect("the connection").subscribed = Some(6);
        server.notify(&control);
        let covered = note(&lines);
        assert_eq!(seqs(&covered), vec![7, 8, 9, 10]);
        assert_eq!(covered["params"]["dropped"], json!(false), "the log still reaches back to it");
    }

    #[test]
    fn ending_a_connection_never_waits_for_a_writer_that_cannot_finish() {
        // P13: a writer parked in a blocking write to a peer that stopped
        // reading never finishes on its own. `end` must return anyway -- a
        // bounded wait, then the socket shut, then the thread left to end by
        // itself -- or one peer freezes the loop that serves every other.
        let (out, _unread) = sync_channel::<Outgoing>(OUT_QUEUE);
        // `release` frees the parked writer, which is the test's to end.
        let (release, park) = channel::<()>();
        let (done, finished) = channel::<()>();
        let writer = std::thread::spawn(move || {
            let _ = park.recv();
            drop(done);
        });
        let mut server = Server::new();
        server.conns.insert(
            1,
            Conn {
                out: Outbox::Socket(out),
                writer: Some(writer),
                finished: Some(finished),
                protocol: Protocol::Control,
                transport: Transport::Tcp,
                socket: None,
                authenticated: true,
                token: None,
                allow_plugins: false,
                allow_namespaces: Arc::from(Vec::new()),
                closing: false,
                subscribed: None,
                queued: Arc::new(AtomicUsize::new(0)),
                abort_write: Arc::new(AtomicBool::new(false)),
            },
        );

        let started = std::time::Instant::now();
        server.end(1);
        let waited = started.elapsed();
        assert_eq!(server.connections(), 0, "the connection is gone");
        assert!(
            waited < Duration::from_secs(2),
            "ending a connection waits for a writer only up to a bound: {waited:?}"
        );

        // The parked writer is released: a detached thread, not a leak the test
        // leaves behind.
        drop(release);
    }

    /// A pid nothing runs under any more: a child of this test, waited for.
    fn dead_pid() -> u32 {
        let mut child = if cfg!(windows) {
            std::process::Command::new("cmd").args(["/c", "exit"]).spawn().expect("a child")
        } else {
            std::process::Command::new("true").spawn().expect("a child")
        };
        let pid = child.id();
        child.wait().expect("the child exits");
        pid
    }

    #[test]
    fn mcp_plugin_tool_names_keep_underscores_in_the_plugin_method() {
        struct Plugins;

        impl Session for Plugins {
            fn now(&self) -> u64 {
                0
            }
            fn graph(&mut self, _: &mut crate::GraphFn<'_>) -> Result<(), crate::RpcError> {
                unreachable!("plugin_tool only asks plugin_rpc")
            }
            fn plugin_rpc(&self, prefix: &str) -> Option<PluginRpc> {
                matches!(prefix, "brocart" | "craie" | "my_bro_cart")
                    .then(|| Arc::new(|method: &str, _: &J, _: &AtomicBool| Ok(json!(method))) as PluginRpc)
            }
        }

        let session = Plugins;
        for (tool, method) in [
            ("brocart_pin_info", "brocart.pin_info"),
            ("craie_dead_code", "craie.dead_code"),
            ("craie_open_items", "craie.open_items"),
            ("brocart_pin_info_extra", "brocart.pin_info_extra"),
            ("my_bro_cart_pin_info", "my_bro_cart.pin_info"),
            ("brocart.pin_info", "brocart.pin_info"),
        ] {
            let (found, _) = plugin_tool(&session, tool).unwrap_or_else(|| panic!("{tool} not routed"));
            assert_eq!(found, method, "{tool}");
        }
        assert!(plugin_tool(&session, "brocart_").is_none(), "an empty method is not a tool");
        assert!(plugin_tool(&session, "nobody_pin_info").is_none());
    }

    #[test]
    fn mcp_plugin_tool_matches_the_longest_loaded_namespace_prefix() {
        struct Overlapping;

        impl Session for Overlapping {
            fn now(&self) -> u64 {
                0
            }
            fn graph(&mut self, _: &mut crate::GraphFn<'_>) -> Result<(), crate::RpcError> {
                unreachable!("plugin_tool only asks plugin_rpc")
            }
            fn plugin_rpc(&self, prefix: &str) -> Option<PluginRpc> {
                matches!(prefix, "foo" | "foo_bar")
                    .then(|| Arc::new(|method: &str, _: &J, _: &AtomicBool| Ok(json!(method))) as PluginRpc)
            }
        }

        let session = Overlapping;
        let (routed, _) = plugin_tool(&session, "foo_bar_baz").expect("foo_bar_baz routed");
        assert_eq!(routed, "foo_bar.baz");
        let (routed_nested, _) = plugin_tool(&session, "foo_bar_do_thing").expect("foo_bar_do_thing routed");
        assert_eq!(routed_nested, "foo_bar.do_thing");
        let (routed_short, _) = plugin_tool(&session, "foo_baz").expect("foo_baz routed");
        assert_eq!(routed_short, "foo.baz");
    }

    #[test]
    fn cancel_request_without_id_does_not_cancel_in_flight_notifications() {
        struct Empty;
        impl Session for Empty {
            fn now(&self) -> u64 {
                0
            }
            fn graph(&mut self, _: &mut crate::GraphFn<'_>) -> Result<(), crate::RpcError> {
                unreachable!()
            }
        }

        let mut server = Server::new();
        let notif_cancelled = Arc::new(AtomicBool::new(false));
        let req_cancelled = Arc::new(AtomicBool::new(false));
        server.routed.insert(
            1,
            RoutedRequest {
                connection: 1,
                id: None,
                cancelled: notif_cancelled.clone(),
                mcp: false,
                batch: None,
            },
        );
        server.routed.insert(
            2,
            RoutedRequest {
                connection: 1,
                id: Some(json!(7)),
                cancelled: req_cancelled.clone(),
                mcp: false,
                batch: None,
            },
        );

        let session = Empty;
        for msg in [
            json!({"jsonrpc":"2.0","method":"$/cancelRequest","params":{}}),
            json!({"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":null}}),
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{}}),
        ] {
            assert!(server.route_call(1, Protocol::Control, &msg, &session, None));
        }
        assert!(!notif_cancelled.load(Ordering::Acquire), "notification must not be cancelled");
        assert!(!req_cancelled.load(Ordering::Acquire), "request 7 must not be cancelled");

        assert!(server.route_call(
            1,
            Protocol::Control,
            &json!({"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":7}}),
            &session,
            None,
        ));
        assert!(!notif_cancelled.load(Ordering::Acquire));
        assert!(req_cancelled.load(Ordering::Acquire));
    }

    #[test]
    fn a_sweep_removes_this_hosts_dead_token_and_leaves_another_hosts_alone() {
        // P9: the token folder can be shared by more than one machine (an NFS
        // home, a pid namespace), so a pid that no process here has may be a
        // live server elsewhere. Only this host's files are swept.
        let dir = std::env::temp_dir().join(format!("weave-control-sweep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a folder to sweep");
        let dead = dead_pid();
        let mine = dir.join(token_file_name(dead));
        let elsewhere = dir.join(format!("control-elsewhere-{dead}.token"));
        let running = dir.join(token_file_name(std::process::id()));
        for (path, token) in [(&mine, "mine"), (&elsewhere, "elsewhere"), (&running, "running")] {
            std::fs::write(path, format!("{token}\n")).expect("a token file");
        }

        sweep_tokens(&dir);

        assert!(!mine.exists(), "this host's dead launch is swept: {}", mine.display());
        assert!(
            elsewhere.exists(),
            "another host's file is none of this sweep's business: {}",
            elsewhere.display()
        );
        assert!(running.exists(), "a running launch of this host keeps its token file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_sweep_removes_a_legacy_token_only_when_it_is_old_and_its_pid_dead() {
        // R8: a hostless `control-<pid>.token` may be another host's on a shared
        // or roaming folder, so a dead local pid is not enough: it must also be
        // older than the threshold. Another host's file is never touched.
        let dir = std::env::temp_dir().join(format!("weave-control-legacy-sweep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a folder to sweep");
        let fresh_pid = dead_pid();
        let stale_pid = loop {
            let pid = dead_pid();
            if pid != fresh_pid {
                break pid;
            }
        };
        let fresh = dir.join(format!("control-{fresh_pid}.token"));
        let stale = dir.join(format!("control-{stale_pid}.token"));
        let other_host = dir.join(format!("control-otherhost-{stale_pid}.token"));
        for path in [&fresh, &stale, &other_host] {
            std::fs::write(path, "legacy\n").expect("a token file");
        }
        // Two days old, by mtime: past the 24 h threshold.
        let two_days_ago = std::time::SystemTime::now() - Duration::from_secs(48 * 60 * 60);
        for path in [&stale, &other_host] {
            let file = std::fs::OpenOptions::new().write(true).open(path).expect("the token file");
            file.set_modified(two_days_ago).expect("an mtime two days back");
        }

        sweep_tokens_with(&dir, "thishost", LEGACY_TOKEN_MAX_AGE);

        assert!(fresh.exists(), "(1) a fresh legacy token of a dead pid survives: {}", fresh.display());
        assert!(!stale.exists(), "(2) a stale legacy token of a dead pid is swept: {}", stale.display());
        assert!(
            other_host.exists(),
            "(3) another host's token survives, however old: {}",
            other_host.display()
        );

        // The threshold is what decides: the same fresh file goes once the
        // threshold is shorter than its age.
        std::thread::sleep(Duration::from_millis(20));
        sweep_tokens_with(&dir, "thishost", Duration::from_millis(1));
        assert!(!fresh.exists(), "past a (test-sized) threshold the legacy file of a dead pid goes");
        assert!(other_host.exists(), "and another host's file still stays");

        // A legacy name whose pid is alive is never swept, however old.
        let alive = dir.join(format!("control-{}.token", std::process::id()));
        std::fs::write(&alive, "legacy\n").expect("a token file");
        sweep_tokens_with(&dir, "thishost", Duration::ZERO);
        assert!(alive.exists(), "a live pid keeps its legacy file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_a_hostless_name_is_a_legacy_token() {
        assert_eq!(legacy_token_pid("control-4242.token"), Some(4242));
        assert_eq!(legacy_token_pid("control-host-4242.token"), None);
        assert_eq!(legacy_token_pid("control-1234-4242.token"), None);
        assert_eq!(legacy_token_pid("control-.token"), None);
        assert_eq!(legacy_token_pid("control-+42.token"), None);
        assert_eq!(legacy_token_pid("control-42.token.bak"), None);
    }

    #[test]
    fn launch_token_ignores_client_token_file_env_and_reports_truthful_banners() {
        // Q3 & Q6 & Q10: no global `set_var`; server ignores client-side
        // `WEAVE_CONTROL_TOKEN_FILE` (a stale path must not break server start),
        // honours flags + `WEAVE_CONTROL_TOKEN`, and reports the real source.
        let dir = std::env::temp_dir().join(format!("weave-control-token-env-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a folder for the tokens");
        let flag = dir.join("flag.token");
        std::fs::write(&flag, "from-the-flag\n").expect("a token file");
        let stale = dir.join("does-not-exist.token");

        // Stale WEAVE_CONTROL_TOKEN_FILE with WEAVE_CONTROL_TOKEN set uses the env token.
        let launch = launch_token_with(None, None, false, |name| match name {
            "WEAVE_CONTROL_TOKEN_FILE" => Some(stale.as_os_str().to_os_string()),
            "WEAVE_CONTROL_TOKEN" => Some(std::ffi::OsString::from("from-the-variable")),
            _ => None,
        })
        .expect("stale client token file env must not block server start");
        assert_eq!(launch.token.as_deref(), Some("from-the-variable"));
        assert_eq!(launch.source, TokenSource::Env);
        assert!(
            !launch.source.banner("weave-control").contains("--no-auth"),
            "banner must not claim --no-auth when authenticated: {}",
            launch.source.banner("weave-control")
        );

        // --token-file wins over WEAVE_CONTROL_TOKEN.
        let launch = launch_token_with(None, Some(flag.clone()), false, |name| {
            (name == "WEAVE_CONTROL_TOKEN").then(|| std::ffi::OsString::from("from-the-variable"))
        })
        .expect("the flag's token file");
        assert_eq!(launch.token.as_deref(), Some("from-the-flag"));
        assert_eq!(launch.source, TokenSource::FlagFile(flag));
        assert!(launch.source.banner("weave-control").contains("--token-file"));

        // --token reports Flag, never --no-auth.
        let launch = launch_token_with(Some("abc".into()), None, false, |_| None).expect("literal flag");
        assert_eq!(launch.token.as_deref(), Some("abc"));
        assert_eq!(launch.source, TokenSource::Flag);
        assert!(launch.source.banner("weave-control").contains("--token"));
        assert!(!launch.source.banner("weave-control").contains("--no-auth"));

        // --no-auth is the only case that reports --no-auth.
        let launch = launch_token_with(None, None, true, |_| None).expect("no auth");
        assert!(launch.token.is_none() && launch.file.is_none());
        assert_eq!(launch.source, TokenSource::Disabled);
        assert!(launch.source.banner("weave-control").contains("--no-auth"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
