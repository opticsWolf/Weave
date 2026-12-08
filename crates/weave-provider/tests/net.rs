// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `net` grants, host by host (`weave_provider::net`): a WASM component
//! looks a name up and connects, under each kind of grant.

mod common;

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use common::cguest::{build_c_guest_in, net_world, zig};
use common::*;
use weave_core::Value;

fn net_wasm() -> Option<PathBuf> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| {
        zig()?;
        let dir = scratch("net-guest");
        let wit = net_world(&dir.join("wit"));
        let out = dir.join("net.wasm");
        build_c_guest_in(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/guests/net.c"), &wit, &out);
        Some(out)
    })
    .clone()
}

/// What CNet gets to (see `tests/guests/net.c`) for *name*:*port* under the
/// grant `net = [grant...]` (none: no `net` line).
fn reach(grant: &[&str], name: &str, port: u16) -> f64 {
    let wasm = net_wasm().unwrap();
    let root = scratch("net-set");
    let set = write_set(&root, "nt", "wasm", &wasm, "weave-node 1.1", &["CNet"]);
    if !grant.is_empty() {
        let list = grant.iter().map(|g| format!("{g:?}")).collect::<Vec<_>>().join(", ");
        let m = std::fs::read_to_string(set.join("weave-plugin.toml")).unwrap();
        std::fs::write(
            set.join("weave-plugin.toml"),
            m.replace("threads = true", &format!("threads = true\nnet = [{list}]")),
        )
        .unwrap();
    }
    let mut h = host();
    let mut c = weave_provider::Components::default();
    let report = h.load(&[root], &mut c, &mut weave_plugin::Always(true));
    assert_eq!(report.get("nt").unwrap().outcome, weave_plugin::Outcome::Loaded, "{:?}", report.summary());
    let mut doc = Doc::new(&c.registry);
    let n = doc.add("CNet");
    doc.set(&n, "host", Value::Str(name.into()));
    doc.set(&n, "port", Value::Int(port as i64));
    match doc.request(&n, "code") {
        Value::Float(f) => f,
        other => panic!("CNet gave {other:?}: {:?}", doc.error(&n)),
    }
}

const CONNECTED: f64 = 0.0;
const LOOKUP_REFUSED: f64 = 1.0;
const SANDBOX_REFUSED: f64 = 2.0;
const NOTHING_LISTENING: f64 = 3.0;

#[test]
fn a_component_reaches_the_hosts_its_set_was_granted_and_no_others() {
    if net_wasm().is_none() {
        return eprintln!("skipped: no zig");
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let at_port = format!("localhost:{port}");
    let other_port = format!("localhost:{}", if port == 65535 { 1 } else { port + 1 });
    for (grant, host, expect) in [
        // Nothing granted: not even the lookup.
        (&[][..], "localhost", LOOKUP_REFUSED),
        // A name: its lookup and its addresses, on any port or the one named.
        (&["localhost"][..], "localhost", CONNECTED),
        (&[at_port.as_str()][..], "localhost", CONNECTED),
        (&[other_port.as_str()][..], "localhost", SANDBOX_REFUSED),
        // Another name: the lookup is refused.
        (&["example.invalid"][..], "localhost", LOOKUP_REFUSED),
        // An address the component names itself reaches nothing unless it
        // is granted as an address.
        (&["localhost"][..], "127.0.0.1", SANDBOX_REFUSED),
        (&["127.0.0.1"][..], "127.0.0.1", CONNECTED),
        (&["127.0.0.0/8"][..], "127.0.0.1", CONNECTED),
        (&["10.0.0.0/8"][..], "127.0.0.1", SANDBOX_REFUSED),
        // Anything.
        (&["*"][..], "localhost", CONNECTED),
    ] {
        assert_eq!(reach(grant, host, port), expect, "net = {grant:?}, {host}:{port}");
    }
    // Granted but closed is the network's answer, not the sandbox's.
    drop(listener);
    assert_eq!(reach(&["localhost"], "localhost", port), NOTHING_LISTENING);
}
