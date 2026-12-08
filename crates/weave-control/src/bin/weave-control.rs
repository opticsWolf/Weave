// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-control`: a native Weave serving its control API.
//!
//! ```text
//! weave-control [--mcp] [--tcp ADDR] [--session FILE] [--plugins ROOT ... [--project DIR] [--grant-new]]
//! ```
//! Serves standard input and output (JSON-RPC, or MCP with `--mcp`), or
//! TCP connections on ADDR. The graph holds the kernels compiled into the
//! core; `--session` loads a saved session first. With the `plugins`
//! feature, `--plugins` serves `weave-control 1.1-draft`'s `plugins.*`
//! methods over the sets under ROOT (`--grant-new` says yes to capabilities
//! the project has not granted; the API itself never grants one).

use weave_control::native::NativeSession;
use weave_control::server::{Protocol, Server};
use weave_control::{Control, Session};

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

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut protocol, mut tcp, mut session_file) = (Protocol::Control, None, None);
    let (mut roots, mut project, mut grant_new) = (Vec::<std::path::PathBuf>::new(), None, false);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--mcp" => protocol = Protocol::Mcp,
            "--tcp" => tcp = args.next(),
            "--session" => session_file = args.next(),
            "--plugins" => roots.extend(args.next().map(Into::into)),
            "--project" => project = args.next().map(std::path::PathBuf::from),
            "--grant-new" => grant_new = true,
            "-h" | "--help" => {
                println!("usage: weave-control [--mcp] [--tcp ADDR] [--session FILE] [--plugins ROOT ... [--project DIR] [--grant-new]]");
                return;
            }
            other => {
                eprintln!("weave-control: unknown argument {other}");
                std::process::exit(2);
            }
        }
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
    match tcp {
        Some(addr) => match server.listen_tcp(&addr, protocol) {
            Ok(local) => eprintln!("weave-control: listening on {local}"),
            Err(e) => {
                eprintln!("weave-control: {addr}: {e}");
                std::process::exit(2)
            }
        },
        None => {
            server.attach_stdio(protocol);
        }
    }
    server.serve(&mut control, &mut session, None);
}
