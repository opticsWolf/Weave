// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-run graph.json [--parallel] [--threads N]` -- run a graph file
//! with no Python, then print every output of every node as JSON.
//!
//! Every class in the file needs a native kernel (see `Catalog`); others
//! are loaded as plain nodes and reported on stderr.

use std::process::ExitCode;

use serde_json::{Map, json};
use weave_core::{Engine, kernels::Catalog, serial};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(path) = args.iter().find(|a| !a.starts_with("--") && a.parse::<usize>().is_err()) else {
        eprintln!("usage: weave-run graph.json [--parallel] [--threads N]");
        return ExitCode::from(2);
    };
    let parallel = args.iter().any(|a| a == "--parallel");
    let threads =
        args.iter().position(|a| a == "--threads").and_then(|i| args.get(i + 1)).and_then(|n| n.parse().ok());

    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let data: serde_json::Value = match serde_json::from_str(&text) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut engine = Engine::new();
    let (ids, warnings) = match serial::load(&mut engine, &data, &Catalog::builtin()) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    for w in warnings {
        eprintln!("warning: {w}");
    }
    if parallel {
        engine.run_parallel(None, threads);
    } else {
        engine.run(None);
    }

    let mut out = Map::new();
    let mut failed = false;
    for id in ids {
        let uid = engine.node(id).map(|n| n.uid()).unwrap_or_default().to_string();
        let mut ports = Map::new();
        for (name, _) in engine.node(id).map(|n| n.outputs()).unwrap_or_default() {
            let v = engine.node(id).map(|n| n.cached(&name)).unwrap_or_default();
            ports.insert(name, v.to_json().unwrap_or(json!("<opaque>")));
        }
        let mut entry =
            json!({"title": engine.node(id).map(|n| n.title()).unwrap_or_default(), "outputs": ports});
        if let Ok(Some(err)) = engine.node(id).map(|n| n.last_error()) {
            entry["error"] = json!(err.message);
            if err.upstream {
                entry["upstream"] = json!(true);
            }
            failed = true;
        }
        out.insert(uid, entry);
    }
    println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
