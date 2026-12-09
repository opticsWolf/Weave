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

/// Q1: a stdio client that writes large requests, closes stdin, and only starts
/// reading stdout after the TCP writer grace would have elapsed must still
/// receive every queued reply (never dropped by a detached writer on exit).
#[test]
fn stdio_client_that_closes_stdin_before_reading_gets_every_reply() {
    use std::io::Read;
    use std::time::Duration;

    let mut child = Command::new(env!("CARGO_BIN_EXE_weave-control"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        for id in 1..=3 {
            writeln!(stdin, r#"{{"jsonrpc":"2.0","id":{id},"method":"graph.kinds"}}"#).unwrap();
        }
        stdin.flush().unwrap();
    }
    // Pause well past the TCP writer grace (500 ms + 600 ms) before reading stdout.
    std::thread::sleep(Duration::from_millis(1500));
    let mut stdout = String::new();
    child.stdout.take().unwrap().read_to_string(&mut stdout).unwrap();
    let status = child.wait().unwrap();
    assert!(status.success(), "{status:?}");
    let replies: Vec<J> = stdout.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(replies.len(), 3, "expected all 3 replies, got {}", replies.len());
    for (idx, reply) in replies.iter().enumerate() {
        assert_eq!(reply["id"], (idx + 1) as i64);
        assert!(reply["result"]["kinds"].is_array(), "{reply}");
    }
}
