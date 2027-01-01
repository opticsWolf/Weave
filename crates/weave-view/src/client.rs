// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Clients of the control API: how a front end reaches a Weave.
//!
//! A front end holds a [`Client`] and nothing else of the Weave it shows:
//! the same view code runs on a document in this process ([`Local`], with
//! the `local` feature), a headless Weave run as a child process or a canvas
//! serving TCP ([`LineClient`] over the stream).

use std::io::{BufRead, BufReader, Write};

use serde_json::{Value as J, json};

/// A refusal or a transport failure, as the API reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewError {
    pub code: i64,
    pub message: String,
}

impl ViewError {
    /// `INTERNAL`: the transport failed (the server closed, a line was not JSON).
    pub const TRANSPORT: i64 = -32603;
    /// `UNAUTHORIZED`: a server that authenticates its sockets refused this
    /// one (no token, or the wrong one) and closed it.
    pub const UNAUTHORIZED: i64 = -32005;
    /// `UNSUPPORTED`: the host has no such part.
    pub const UNSUPPORTED: i64 = -32004;

    pub fn new(code: i64, message: impl Into<String>) -> Self {
        ViewError { code, message: message.into() }
    }
}

impl std::fmt::Display for ViewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for ViewError {}

/// A thread-safe handle to call a plugin RPC namespace (`prefix.*`) off the
/// UI thread with cooperative cancellation (`rpc_cancel`).
pub type AsyncRpc =
    std::sync::Arc<dyn Fn(&str, J, &std::sync::atomic::AtomicBool) -> Result<J, ViewError> + Send + Sync>;

/// A plugin installation, ready to run off the UI thread
/// ([`Client::plugins_installer`]).
pub type InstallJob = Box<dyn FnOnce() -> Result<J, ViewError> + Send>;

/// What a client that holds no plugin host of its own answers.
fn no_plugin_host() -> ViewError {
    ViewError::new(ViewError::UNSUPPORTED, "this window has no plugin host of its own")
}

/// One call of the control API.
pub trait Client {
    fn call(&mut self, method: &str, params: J) -> Result<J, ViewError>;

    /// A thread-safe handle to call a plugin RPC namespace (`prefix.*`) off
    /// the UI thread with cooperative cancellation (`rpc_cancel`). Returns
    /// `None` when this client does not expose a direct plugin endpoint.
    fn plugin_rpc(&self, _prefix: &str) -> Option<AsyncRpc> {
        None
    }

    /// What the plugins dialog shows: the sets on disk and the catalog. This
    /// and the two methods below are the window's own hold on the plugin host
    /// it runs, not control calls: a client of another process's Weave has
    /// none, because only a person at that Weave can allow a plugin.
    fn plugins_overview(&mut self) -> Result<J, ViewError> {
        Err(no_plugin_host())
    }

    /// Load set *set* and what it requires; *allow* is the person's yes to
    /// everything that one set asks for.
    fn plugins_load_set(&mut self, set: &str, allow: bool) -> Result<J, ViewError> {
        let _ = (set, allow);
        Err(no_plugin_host())
    }

    /// The download and unpacking of catalog plugin *id*, to run off the UI
    /// thread; the set is loaded afterwards.
    fn plugins_installer(&mut self, id: &str) -> Result<InstallJob, ViewError> {
        let _ = id;
        Err(no_plugin_host())
    }

    /// Events pushed to this client since the last call (`weave.events`
    /// notifications); a client that does not subscribe has none.
    fn pushed(&mut self) -> Vec<J> {
        Vec::new()
    }

    /// Whether a pushed `weave.events` note said it is **incomplete**: the
    /// server's event log no longer reaches back to this client, so the events
    /// the note left out are gone for good. A view answers that by reading the
    /// whole graph again (P4); reading this clears it. Required (no default
    /// `false`) so wrapper clients cannot silently drop the flag (Q11).
    fn needs_resync(&mut self) -> bool;
}

impl<C: Client + ?Sized> Client for Box<C> {
    fn call(&mut self, method: &str, params: J) -> Result<J, ViewError> {
        (**self).call(method, params)
    }
    fn plugin_rpc(&self, prefix: &str) -> Option<AsyncRpc> {
        (**self).plugin_rpc(prefix)
    }
    fn plugins_overview(&mut self) -> Result<J, ViewError> {
        (**self).plugins_overview()
    }
    fn plugins_load_set(&mut self, set: &str, allow: bool) -> Result<J, ViewError> {
        (**self).plugins_load_set(set, allow)
    }
    fn plugins_installer(&mut self, id: &str) -> Result<InstallJob, ViewError> {
        (**self).plugins_installer(id)
    }
    fn pushed(&mut self) -> Vec<J> {
        (**self).pushed()
    }
    fn needs_resync(&mut self) -> bool {
        (**self).needs_resync()
    }
}

/// A client over a newline-delimited JSON stream (a child's stdio, TCP).
pub struct LineClient<R: BufRead, W: Write> {
    reader: R,
    writer: W,
    next: u64,
    pushed: Vec<J>,
    /// A note said the log no longer reaches back to this client (see
    /// [`Client::needs_resync`]).
    needs_resync: bool,
}

impl<R: BufRead, W: Write> LineClient<R, W> {
    pub fn new(reader: R, writer: W) -> Self {
        LineClient { reader, writer, next: 0, pushed: Vec::new(), needs_resync: false }
    }
}

impl LineClient<BufReader<std::net::TcpStream>, std::net::TcpStream> {
    /// Connect to a Weave serving TCP (`weave-control --tcp`, `weave-dev
    /// serve --tcp`, a canvas's `TcpConfig`), with no token: a server that
    /// asks for one refuses this client's first call with `-32005`
    /// ([`ViewError::UNAUTHORIZED`]).
    pub fn connect(addr: &str) -> std::io::Result<Self> {
        Self::connect_with_token(addr, None)
    }

    /// Connect with the token a server that authenticates sockets put in
    /// its token file (`weave-control --tcp` prints the path). The
    /// handshake is done here, so the client is authenticated by the time
    /// it is returned.
    pub fn connect_with_token(addr: &str, token: Option<&str>) -> std::io::Result<Self> {
        let stream = std::net::TcpStream::connect(addr)?;
        stream.set_nodelay(true)?;
        let mut client = LineClient::new(BufReader::new(stream.try_clone()?), stream);
        if let Some(token) = token {
            client
                .call("weave.handshake", json!({"client": "weave-view", "token": token}))
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e.message))?;
        }
        Ok(client)
    }
}

impl<R: BufRead, W: Write> Client for LineClient<R, W> {
    fn call(&mut self, method: &str, params: J) -> Result<J, ViewError> {
        self.next += 1;
        let id = self.next;
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        let transport = |e: std::io::Error| ViewError::new(ViewError::TRANSPORT, e.to_string());
        writeln!(self.writer, "{line}").map_err(transport)?;
        self.writer.flush().map_err(transport)?;
        loop {
            let mut text = String::new();
            if self.reader.read_line(&mut text).map_err(transport)? == 0 {
                return Err(ViewError::new(ViewError::TRANSPORT, "the server closed the connection"));
            }
            let reply: J = serde_json::from_str(&text)
                .map_err(|e| ViewError::new(ViewError::TRANSPORT, format!("not JSON: {e}")))?;
            if reply.get("method").and_then(J::as_str) == Some("weave.events") {
                if let Some(events) = reply["params"]["events"].as_array() {
                    self.pushed.extend(events.iter().cloned());
                }
                // A note that says it is incomplete cannot be made whole: the
                // events it left out left the server's log (P4). The caller
                // reads the graph again, which is the only complete answer.
                if reply["params"]["dropped"].as_bool() == Some(true) {
                    self.needs_resync = true;
                }
                continue;
            }
            if reply.get("id").and_then(J::as_u64) != Some(id) {
                continue;
            }
            if let Some(err) = reply.get("error") {
                return Err(ViewError::new(
                    err["code"].as_i64().unwrap_or(ViewError::TRANSPORT),
                    err["message"].as_str().unwrap_or_default(),
                ));
            }
            return Ok(reply.get("result").cloned().unwrap_or(J::Null));
        }
    }

    fn pushed(&mut self) -> Vec<J> {
        std::mem::take(&mut self.pushed)
    }

    fn needs_resync(&mut self) -> bool {
        std::mem::take(&mut self.needs_resync)
    }
}

/// The control API in this process, over a native document (the native
/// kernels; no Python, no Qt): what a GPUI shell runs on by itself.
#[cfg(feature = "local")]
pub struct Local {
    pub control: weave_control::Control,
    pub session: Box<dyn weave_control::Session>,
}

#[cfg(feature = "local")]
impl Local {
    /// A document over the kinds this build's host enables: `weave-control`
    /// names no catalog of its own, so `weave-host`'s full catalog (the
    /// standard library, the array and table suites, the WASM Function node)
    /// is there when something in the graph asked for it, and the core's
    /// kernels are what a shell that links only `weave-view` gets. The front
    /// end's own session serves `weave-control 1.1-draft` too
    /// (`types.connects`, the plugin methods): it is built with the draft it
    /// was written against.
    pub fn native() -> Self {
        Local {
            control: weave_control::Control::new().with_drafts(true),
            session: Box::new(weave_control::native::NativeSession::with_catalog()),
        }
    }

    /// A document over a session somebody else built: what a shell that owns
    /// kinds of its own hands the view — `weave-gpui --features silk` passes
    /// Silk's 53 kinds, 23 port types and `silk.*` namespace this way, so
    /// `weave-view` links none of Silk and its layering stays acyclic
    /// (SILK_RUST_PLAN §17.1).
    pub fn with_session(session: Box<dyn weave_control::Session>) -> Self {
        Local { control: weave_control::Control::new().with_drafts(true), session }
    }

    /// As [`Local::native`], with a plugin host: the `plugins.*` methods
    /// load the sets under *roots* (`NativeSession::with_plugins`).
    #[cfg(feature = "plugins")]
    pub fn with_plugins(
        roots: Vec<std::path::PathBuf>,
        project: Option<std::path::PathBuf>,
        grant_new: bool,
    ) -> Result<Self, String> {
        let grants = project.as_ref().map(|p| p.join(".weave").join("grants.json"));
        let session = Self::plugin_session(roots, grants, grant_new, project)?;
        Ok(Self::with_session(Box::new(session)))
    }

    /// As [`Local::with_plugins`], over the user's own plugin directory
    /// (`~/.weave/plugins`) and nothing else: what a window opened without
    /// `--plugins` runs. What the person allowed is kept beside it
    /// (`~/.weave/grants.json`, or the *project*'s when it has one), a set
    /// nobody has allowed yet waits for the plugins dialog, and nothing is
    /// downloaded until the person asks for it there.
    #[cfg(feature = "plugins")]
    pub fn with_user_plugins(project: Option<std::path::PathBuf>) -> Result<Self, String> {
        let user = weave_control::native::user_plugin_dir().and_then(|d| d.parent().map(|p| p.to_path_buf()));
        let grants = project.as_ref().map(|p| p.join(".weave")).or(user).map(|d| d.join("grants.json"));
        let mut session = Self::plugin_session(Vec::new(), grants, false, project)?;
        session.set_plugin_auto_provision(false).map_err(|e| e.message)?;
        Ok(Self::with_session(Box::new(session)))
    }

    /// The front end draws `weave-agent-ui`, still a draft, so its plugin
    /// host binds draft contracts as its control endpoint does.
    #[cfg(feature = "plugins")]
    fn plugin_session(
        roots: Vec<std::path::PathBuf>,
        grants: Option<std::path::PathBuf>,
        grant_new: bool,
        project: Option<std::path::PathBuf>,
    ) -> Result<weave_control::native::NativeSession, String> {
        weave_control::native::NativeSession::with_plugins_policy(
            roots,
            grants.as_deref(),
            grant_new,
            project,
            weave_control::native::drafts_policy(),
            |_| {},
        )
    }

    /// The `weave-agent-ui/1` surfaces and control kinds this front end
    /// draws natively, told to the session's plugin host before its sets
    /// load (`Session::set_native_ui`): only the rest are reported as
    /// fallbacks (WL328).
    pub fn set_native_ui(&mut self, surfaces: &[String], controls: &[String]) {
        self.session.set_native_ui(surfaces, controls);
    }
}

#[cfg(feature = "local")]
impl Client for Local {
    fn call(&mut self, method: &str, params: J) -> Result<J, ViewError> {
        // The window's tick (`CanvasView::start`): no server runs here to
        // answer what the session's plugins ask of their host.
        #[cfg(feature = "plugins")]
        if method == "graph.start" {
            self.control.serve_plugins(self.session.as_mut());
        }
        self.control
            .call(self.session.as_mut(), method, &params)
            .map_err(|e| ViewError::new(e.code, e.message))
    }

    fn plugins_overview(&mut self) -> Result<J, ViewError> {
        self.session.plugins_overview().map_err(|e| ViewError::new(e.code, e.message))
    }

    fn plugins_load_set(&mut self, set: &str, allow: bool) -> Result<J, ViewError> {
        self.session.plugins_load_set(set, allow).map_err(|e| ViewError::new(e.code, e.message))
    }

    fn plugins_installer(&mut self, id: &str) -> Result<InstallJob, ViewError> {
        let job = self.session.plugins_installer(id).map_err(|e| ViewError::new(e.code, e.message))?;
        Ok(Box::new(move || job().map_err(|e| ViewError::new(e.code, e.message))))
    }

    fn plugin_rpc(&self, prefix: &str) -> Option<AsyncRpc> {
        let rpc = self.session.plugin_rpc(prefix)?;
        Some(std::sync::Arc::new(move |method, params, cancelled| {
            rpc(method, &params, cancelled).map_err(|e| ViewError::new(e.code, e.message))
        }))
    }

    fn needs_resync(&mut self) -> bool {
        false
    }
}
