// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-control`: a native Weave serving its control API.
//!
//! ```text
//! weave-control [--mcp] [--tcp ADDR [TCP OPTIONS]] [--session FILE]
//!               [--plugins ROOT ... [--project DIR] [--grant-new]]
//! ```
//! Serves standard input and output (JSON-RPC, or MCP with `--mcp`), or
//! TCP connections on ADDR. ADDR must be a loopback address unless
//! `--allow-remote`; a connection there must authenticate with this
//! launch's token in its first message (`weave.handshake` for the control
//! API, `initialize`'s `_meta["weave/token"]` for MCP), and may load plugin
//! sets or call a custom namespace only when `--allow-tcp-plugins` or
//! `--allow-namespace` says so. A launch that names no token makes one and
//! writes it to a per-process token file, whose path it prints (never the
//! token).
//!
//! The graph holds the kernels [`weave_host::host_catalog`] composes: the
//! core's, the standard library's, the NumPy and Polars suites' and the WASM
//! Function node's (this crate's `full-catalog`, on by default);
//! `--session` loads a saved session first. With the `plugins` feature,
//! `--plugins` serves `weave-control 1.1-draft`'s `plugins.*` methods over the
//! sets under ROOT (`--grant-new` says yes to capabilities the project has not
//! granted; the API itself never grants one).

use weave_control::native::NativeSession;
use weave_control::server::{Protocol, Server, TcpOptions};
use weave_control::{Control, Session};

const USAGE: &str = "usage: weave-control [--mcp] [--tcp ADDR [TCP OPTIONS]] [--session FILE] [--plugins ROOT ... [--project DIR] [--grant-new]]
       weave-control plugins.install PUBLISHER/ID
       weave-control plugins.ensure SET [--plugins ROOT ...]

  --tcp ADDR              serve ADDR (loopback only unless --allow-remote)
  --allow-remote          serve a non-loopback address: a decision, not a default
  --token TOKEN           the token a connection must present (or WEAVE_CONTROL_TOKEN)
  --token-file PATH       read that token from PATH
  --no-auth               serve TCP without a token (refused with --allow-remote)
  --allow-tcp-plugins     let TCP connections call plugins.load/reload/unload
  --allow-tcp-silk        let TCP connections call the silk.* namespace
  --allow-namespace NAME  ... or any other custom namespace";

#[cfg(feature = "plugins")]
fn session(
    roots: Vec<std::path::PathBuf>,
    project: Option<std::path::PathBuf>,
    grant_new: bool,
) -> NativeSession {
    if roots.is_empty() {
        return NativeSession::with_catalog();
    }
    let grants = project.as_ref().map(|p| p.join(".weave").join("grants.json"));
    NativeSession::with_plugins(roots, grants.as_deref(), grant_new, project).unwrap_or_else(|e| {
        eprintln!("weave-control: plugins: {e}");
        std::process::exit(2)
    })
}

#[cfg(not(feature = "plugins"))]
fn session(roots: Vec<std::path::PathBuf>, _: Option<std::path::PathBuf>, _: bool) -> NativeSession {
    if !roots.is_empty() {
        eprintln!("weave-control: --plugins needs a build with the plugins feature");
        std::process::exit(2);
    }
    NativeSession::with_catalog()
}

fn die(message: &str) -> ! {
    eprintln!("weave-control: {message}");
    std::process::exit(2)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut protocol, mut tcp, mut session_file) = (Protocol::Control, None, None);
    let (mut roots, mut project, mut grant_new) = (Vec::<std::path::PathBuf>::new(), None, false);
    let mut tcp_options = TcpOptions::default();
    let mut provision = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "plugins.install" | "plugins.ensure" if provision.is_none() => {
                let id = args.next().unwrap_or_else(|| die(&format!("{arg} needs a plugin set id")));
                provision = Some((arg, id));
            }
            "--mcp" => protocol = Protocol::Mcp,
            "--tcp" => tcp = args.next(),
            "--session" => session_file = args.next(),
            "--plugins" => roots.extend(args.next().map(Into::into)),
            "--project" => project = args.next().map(std::path::PathBuf::from),
            "--grant-new" => grant_new = true,
            "--allow-remote" => tcp_options.allow_remote = true,
            "--token" => tcp_options.token = args.next(),
            "--token-file" => tcp_options.token_file = args.next().map(std::path::PathBuf::from),
            "--no-auth" => tcp_options.no_auth = true,
            "--allow-tcp-plugins" => tcp_options.allow_plugins = true,
            "--allow-tcp-silk" => tcp_options.allow_namespaces.push("silk".to_string()),
            "--allow-namespace" => match args.next() {
                Some(prefix) => tcp_options.allow_namespaces.push(prefix),
                None => die("--allow-namespace needs a namespace prefix"),
            },
            "-h" | "--help" => {
                println!("{USAGE}");
                return;
            }
            other => die(&format!("unknown argument {other}")),
        }
    }
    if let Some((method, id)) = provision {
        if roots.is_empty() {
            roots.push(std::env::current_dir().unwrap_or_else(|error| die(&error.to_string())));
        }
        let mut session = session(roots, project, grant_new);
        let outcome = if method == "plugins.install" {
            session.plugins_install(&id)
        } else {
            session.plugins_ensure(&id)
        };
        println!("{}", outcome.unwrap_or_else(|error| die(&error.to_string())));
        return;
    }
    let plugins_on = !roots.is_empty();
    let mut session = session(roots, project, grant_new);
    if let Some(path) = session_file {
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            eprintln!("weave-control: {path}: {e}");
            std::process::exit(2)
        });
        if let Err(e) = session.load(&text) {
            eprintln!("weave-control: {path}: {e}");
            std::process::exit(2);
        }
    }
    // The plugin methods are 1.1-draft: a server with plugins serves the draft.
    let mut control = if plugins_on { Control::new().with_drafts(true) } else { Control::new() };
    let mut server = Server::new();
    // Held until the server stops serving: the token file goes with it.
    let mut token_file = None;
    match tcp {
        Some(addr) => {
            let (config, launch) =
                tcp_options.config(addr.clone()).unwrap_or_else(|e| die(&format!("--tcp {addr}: {e}")));
            eprintln!("{}", launch.source.banner("weave-control"));
            token_file = launch.file;
            match server.listen_tcp(config, protocol) {
                Ok(local) => eprintln!("weave-control: listening on {local}"),
                Err(e) => die(&format!("--tcp {addr}: {e}")),
            }
        }
        None => {
            server.attach_stdio(protocol);
        }
    }
    server.serve(&mut control, &mut session, None);
    drop(token_file);
}
