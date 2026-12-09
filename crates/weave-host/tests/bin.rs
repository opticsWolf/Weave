// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The `weave-control` binary this crate builds: the control API and the MCP
//! bridge over standard input and output, and the usage a bare `--help` prints.
//!
//! It lives here rather than in `weave-control` because `env!` only names a
//! binary's own package: the binary moved, so its integration test did too.

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::Value as J;

#[test]
fn the_binary_serves_stdio_and_mcp() {
    for (args, request, check) in [
        (vec![], r#"{"jsonrpc":"2.0","id":7,"method":"weave.handshake"}"#, "contract"),
        (vec!["--mcp"], r#"{"jsonrpc":"2.0","id":7,"method":"tools/list"}"#, "tools"),
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_weave-control"))
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(format!("{request}\n").as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        let reply: J = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(reply["id"], 7);
        assert!(reply["result"].get(check).is_some(), "{reply}");
    }
}

/// `cargo run -p weave-host --bin weave-control -- --help` is the whole point
/// of the crate: the binary carries its catalog without a feature flag, so the
/// usage it prints names the launch options, not a build flag.
#[test]
fn the_binary_prints_its_usage() {
    let out = Command::new(env!("CARGO_BIN_EXE_weave-control")).arg("--help").output().unwrap();
    assert!(out.status.success(), "{:?}", out.status);
    let usage = String::from_utf8(out.stdout).unwrap();
    assert!(usage.starts_with("usage: weave-control"), "{usage}");
    assert!(usage.contains("--tcp ADDR") && usage.contains("--mcp"), "{usage}");
}
