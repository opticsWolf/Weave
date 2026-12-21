// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-conform`: the conformance lint (weave-lint tier 2) on built
//! plugin components.
//!
//! ```text
//! weave-conform SET_DIR... [--component ID] [--runs N] [--tolerance X]
//!               [--time-ms MS] [--memory-mb MB] [--fuel N|none] [--json] [--drafts]
//! ```
//!
//! Exit status: 0 with no error finding, 1 with one, 2 when a set cannot be
//! read or a component does not start.

use std::path::PathBuf;
use std::time::Duration;

use weave_provider::conform::{Options, conform_set, lines};

fn main() {
    let mut args = std::env::args().skip(1);
    let mut sets: Vec<PathBuf> = Vec::new();
    let mut opts = Options::default();
    let (mut component, mut json, mut drafts) =
        (None, false, std::env::var("WEAVE_CONTRACT_DRAFTS").as_deref() == Ok("1"));
    let usage = "usage: weave-conform SET_DIR... [--component ID] [--runs N] [--tolerance X] [--time-ms MS] \
                 [--memory-mb MB] [--fuel N|none] [--json] [--drafts]";
    while let Some(a) = args.next() {
        let mut value = || {
            args.next().unwrap_or_else(|| {
                eprintln!("{usage}");
                std::process::exit(2)
            })
        };
        match a.as_str() {
            "--component" => component = Some(value()),
            "--runs" => opts.runs = value().parse().unwrap_or(3),
            "--tolerance" => opts.tolerance = value().parse().unwrap_or(1e-12),
            "--time-ms" => opts.time = Duration::from_millis(value().parse().unwrap_or(10_000)),
            "--memory-mb" => opts.memory = value().parse::<usize>().unwrap_or(1024) << 20,
            "--fuel" => opts.fuel = value().parse().ok(),
            "--json" => json = true,
            "--drafts" => drafts = true,
            "-h" | "--help" => {
                println!("{usage}");
                return;
            }
            other => sets.push(PathBuf::from(other)),
        }
    }
    if sets.is_empty() {
        eprintln!("{usage}");
        std::process::exit(2);
    }
    let policy = weave_contracts::Policy { drafts };
    let mut all = Vec::new();
    let mut broken = false;
    for set in &sets {
        match conform_set(set, component.as_deref(), &opts, policy) {
            Ok(found) => all.extend(found),
            Err(e) => {
                eprintln!("{}: {e}", set.display());
                broken = true;
            }
        }
    }
    if json {
        println!("{}", weave_provider::conform::to_json(&all));
    } else {
        for l in lines(&all) {
            println!("{l}");
        }
    }
    let errors = all.iter().any(|f| f.severity == weave_lint::Severity::Error);
    std::process::exit(if broken {
        2
    } else if errors {
        1
    } else {
        0
    });
}
