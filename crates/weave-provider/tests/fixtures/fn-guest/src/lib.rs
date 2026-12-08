// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A weave-fn 1.0 component whose functions probe what the host gives a
//! call: arithmetic on JSON arguments, an error, a loop that never ends,
//! memory past the cap, the environment, the filesystem, memory left by an
//! earlier call, and a trap.
//!
//! Its functions are the ones `contracts/weave-fn/1.0/conformance.json`
//! names, so the same scenarios run against Silk's fixture of this guest.

use std::sync::atomic::{AtomicU32, Ordering};

wit_bindgen::generate!({ path: "wit", world: "tool-component" });

struct FnGuest;

static CALLS: AtomicU32 = AtomicU32::new(0);

fn decl(name: &str, description: &str, side_effects: bool) -> FnDecl {
    FnDecl {
        name: name.into(),
        description: description.into(),
        params_schema_json: r#"{"type":"object"}"#.into(),
        returns_schema_json: "{}".into(),
        side_effects,
    }
}

impl Guest for FnGuest {
    fn list_functions() -> Vec<FnDecl> {
        vec![
            decl("add", "a + b", false),
            decl("echo", "the arguments back", false),
            decl("fail", "always fails", false),
            decl("spin", "never returns", false),
            decl("grow", "asks for 256 MiB", false),
            decl("env", "counts environment variables", false),
            decl("files", "lists the root directory", true),
            decl("calls", "how many calls this instance has seen", false),
            decl("panic", "panics in the guest", false),
        ]
    }

    fn call(name: String, args_json: String) -> Result<String, String> {
        let calls = CALLS.fetch_add(1, Ordering::Relaxed) + 1;
        let args: serde_json::Value = serde_json::from_str(&args_json).map_err(|e| e.to_string())?;
        match name.as_str() {
            "add" => {
                let n = |k: &str| args[k].as_f64().ok_or(format!("{k} is not a number"));
                Ok(serde_json::json!({ "sum": n("a")? + n("b")? }).to_string())
            }
            "echo" => Ok(args.to_string()),
            "fail" => Err("nope".into()),
            "spin" => {
                let mut x: u64 = 0;
                loop {
                    x = std::hint::black_box(x.wrapping_add(1));
                }
            }
            "grow" => {
                let v = vec![1u8; 256 << 20];
                Ok(v.len().to_string())
            }
            "env" => Ok(serde_json::json!({ "vars": std::env::vars().count() }).to_string()),
            "files" => Ok(serde_json::json!({ "root": std::fs::read_dir("/").is_ok() }).to_string()),
            "calls" => Ok(calls.to_string()),
            "panic" => panic!("the guest panicked on purpose"),
            other => Err(format!("no function {other}")),
        }
    }
}

export!(FnGuest);
