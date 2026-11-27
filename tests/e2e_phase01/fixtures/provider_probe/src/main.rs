// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Opaque-box binary probing `weave_provider::Place::plugin_data()`,
//! `weave_provider::wasm::Sandbox::from_capabilities()`, and
//! `weave_core::declaration::Declaration::to_spec()` with real process env vars.

use std::path::Path;

use serde_json::json;
use weave_core::declaration::Declaration;
use weave_plugin::Capabilities;
use weave_provider::wasm::Sandbox;
use weave_provider::Place;

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(cmd) = args.next() else {
        eprintln!("usage: e2e-provider-probe <plugin-data|sandbox-home|decl-to-spec> ...");
        std::process::exit(2);
    };

    match cmd.as_str() {
        "plugin-data" => {
            let set_id = args.next().unwrap_or_else(|| {
                eprintln!("plugin-data requires <set_id>");
                std::process::exit(2);
            });
            let place = Place {
                set_id,
                ..Default::default()
            };
            let plugin_data = place
                .plugin_data()
                .map(|p| p.to_string_lossy().into_owned());
            println!("{}", json!({ "plugin_data": plugin_data }));
        }
        "sandbox-home" => {
            let mut caps = Capabilities::default();
            for entry in args {
                caps.fs.insert(entry);
            }
            let sb = Sandbox::from_capabilities(&caps, None, None);
            let dirs: Vec<_> = sb
                .dirs
                .iter()
                .map(|(host, guest, writable)| {
                    json!({
                        "host": host.to_string_lossy(),
                        "guest": guest,
                        "writable": writable,
                    })
                })
                .collect();
            println!("{}", json!({ "dirs": dirs }));
        }
        "decl-to-spec" => {
            let path = args.next().unwrap_or_else(|| {
                eprintln!("decl-to-spec requires <json_path>");
                std::process::exit(2);
            });
            let raw = std::fs::read_to_string(Path::new(&path)).unwrap_or_else(|e| {
                eprintln!("failed to read {path}: {e}");
                std::process::exit(1);
            });
            let decl: Declaration = serde_json::from_str(&raw).unwrap_or_else(|e| {
                eprintln!("invalid declaration JSON: {e}");
                std::process::exit(1);
            });
            if let Err(e) = decl.validate() {
                eprintln!("declaration validation failed: {e:?}");
                std::process::exit(1);
            }
            let spec = decl.to_spec();
            let params: Vec<_> = spec
                .params
                .iter()
                .map(|p| {
                    json!({
                        "name": p.name,
                        "role": p.role.name(),
                        "persist": p.persist,
                        "default": p.default.to_json(),
                    })
                })
                .collect();
            println!(
                "{}",
                json!({
                    "signature": decl.signature(),
                    "params": params,
                })
            );
        }
        other => {
            eprintln!("unknown subcommand: {other}");
            std::process::exit(2);
        }
    }
}
