//! `weave-control`: a native Weave serving its control API.
//!
//! ```text
//! weave-control [--mcp] [--tcp ADDR] [--session FILE]
//! ```
//! Serves standard input and output (JSON-RPC, or MCP with `--mcp`), or
//! TCP connections on ADDR. The graph holds the kernels compiled into the
//! core; `--session` loads a saved session first.

use weave_control::native::NativeSession;
use weave_control::server::{Protocol, Server};
use weave_control::{Control, Session};

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut protocol, mut tcp, mut session_file) = (Protocol::Control, None, None);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--mcp" => protocol = Protocol::Mcp,
            "--tcp" => tcp = args.next(),
            "--session" => session_file = args.next(),
            "-h" | "--help" => {
                println!("usage: weave-control [--mcp] [--tcp ADDR] [--session FILE]");
                return;
            }
            other => {
                eprintln!("weave-control: unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    let mut session = NativeSession::with_catalog();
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
    let mut control = Control::new();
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
