// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Function components (weave-fn 1.0): a Rust guest built for
//! wasm32-wasip2 (`fixtures/fn-guest`), listed and called through
//! `FunctionComponent` and the `WasmFunctionNode`, under the contract's
//! guarantees: a fresh instance per call, no environment, no files, a
//! memory cap and a timeout, and cancellation.

mod common;

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use common::{guest_target, workspace};
use weave_core::node::{Context, KernelOutput};
use weave_core::value::{Value, ValueMap};
use weave_provider::function::{FnLimits, FunctionComponent};
use weave_provider::wasm::Sandbox;

/// The fixture staged under target/p4-guests (with the workspace's lock and
/// the contract's WIT) and built for wasm32-wasip2; `None` without the
/// target.
fn component() -> Option<PathBuf> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| {
        let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fn-guest");
        let dst = guest_target().join("fn-crate");
        std::fs::create_dir_all(dst.join("src")).unwrap();
        std::fs::create_dir_all(dst.join("wit")).unwrap();
        std::fs::copy(src.join("Cargo.toml"), dst.join("Cargo.toml")).unwrap();
        std::fs::copy(src.join("src/lib.rs"), dst.join("src/lib.rs")).unwrap();
        std::fs::copy(
            workspace().join("crates/weave-contracts/contracts/weave-fn/1.0/fn.wit"),
            dst.join("wit/fn.wit"),
        )
        .unwrap();
        std::fs::copy(workspace().join("Cargo.lock"), dst.join("Cargo.lock")).unwrap();
        let out = Command::new(env!("CARGO"))
            .args(["build", "--offline", "--release", "--target", "wasm32-wasip2", "--manifest-path"])
            .arg(dst.join("Cargo.toml"))
            .env("CARGO_TARGET_DIR", guest_target())
            .output()
            .ok()?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            if err.contains("may not be installed") {
                return None;
            }
            panic!("cargo build fn-guest:\n{err}");
        }
        Some(guest_target().join("wasm32-wasip2/release/fn_guest.wasm"))
    })
    .clone()
}

fn open(limits: FnLimits) -> Option<FunctionComponent> {
    let path = component()?;
    Some(FunctionComponent::open(&path, Sandbox::default(), limits).unwrap())
}

#[test]
fn a_component_lists_its_functions_and_answers_a_call() {
    let Some(c) = open(FnLimits::default()) else { return };
    let names: Vec<&str> = c.functions().iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["add", "echo", "fail", "spin", "grow", "env", "files", "calls"]);
    let files = &c.functions()[6];
    assert!(files.side_effects && files.description == "lists the root directory");
    assert_eq!(c.functions()[0].params_schema, r#"{"type":"object"}"#);
    assert_eq!(c.call("add", r#"{"a": 2, "b": 0.5}"#, None).unwrap(), r#"{"sum":2.5}"#);
    assert_eq!(c.call("fail", "{}", None).unwrap_err(), "nope");
    let missing = c.call("mul", "{}", None).unwrap_err();
    assert!(missing.starts_with("the component has no function \"mul\"; it has add, echo"), "{missing}");
}

#[test]
fn every_call_runs_in_a_fresh_sandboxed_instance() {
    let Some(c) = open(FnLimits::default()) else { return };
    let before = c.made.load(Ordering::Relaxed);
    for _ in 0..3 {
        assert_eq!(c.call("calls", "{}", None).unwrap(), "1", "no call sees an earlier one's memory");
    }
    assert_eq!(c.made.load(Ordering::Relaxed) - before, 3);
    std::env::set_var("WEAVE_FN_TEST_SECRET", "x");
    assert_eq!(c.call("env", "{}", None).unwrap(), r#"{"vars":0}"#, "no ambient environment");
    assert_eq!(c.call("files", "{}", None).unwrap(), r#"{"root":false}"#, "no files without a grant");
}

#[test]
fn a_granted_directory_is_all_a_call_sees() {
    let Some(path) = component() else { return };
    let dir = std::env::temp_dir().join(format!("weave-fn-grant-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sandbox = Sandbox { dirs: vec![(dir.clone(), "/".into(), false)], net: None };
    let c = FunctionComponent::open(&path, sandbox, FnLimits::default()).unwrap();
    assert_eq!(c.call("files", "{}", None).unwrap(), r#"{"root":true}"#);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn memory_and_time_are_capped() {
    let Some(c) = open(FnLimits { time: Duration::from_millis(300), memory: 64 << 20 }) else { return };
    assert_eq!(c.call("grow", "{}", None).unwrap_err(), "memory budget exceeded");
    let t = Instant::now();
    assert_eq!(c.call("spin", "{}", None).unwrap_err(), "time budget exceeded");
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    // The component is still usable after a trap.
    assert_eq!(c.call("echo", r#"{"k":1}"#, None).unwrap(), r#"{"k":1}"#);
}

#[test]
fn a_raised_cancel_flag_stops_a_call() {
    let Some(c) = open(FnLimits::default()) else { return };
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        flag.store(true, Ordering::Relaxed);
    });
    let t = Instant::now();
    assert_eq!(c.call("spin", "{}", Some(cancel)).unwrap_err(), "cancelled");
    assert!(t.elapsed() < Duration::from_secs(5));
    stopper.join().unwrap();
}

fn run_node(inputs: &[(&str, Value)]) -> (Result<ValueMap, String>, Vec<(String, Value)>) {
    let entry = weave_provider::function::entries().pop().unwrap();
    assert_eq!(entry.kind, "WasmFunctionNode");
    let mut kernel = (entry.make)();
    let names = entry.spec.outputs.iter().map(|p| p.name.clone()).collect();
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), names);
    let given: ValueMap = inputs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    let result = kernel.compute(&given, &mut ctx).map_err(|e| e.message).map(|o| match o {
        KernelOutput::Map(m) => m,
        other => panic!("{other:?}"),
    });
    (result, ctx.displays().to_vec())
}

fn shown(displays: &[(String, Value)], name: &str) -> String {
    match displays.iter().rev().find(|(k, _)| k == name) {
        Some((_, Value::Str(s))) => s.to_string(),
        other => panic!("{name}: {other:?}"),
    }
}

#[test]
fn the_node_calls_a_function_with_its_args() {
    let (result, displays) = run_node(&[]);
    assert!(matches!(result.unwrap()["result"], Value::None));
    assert_eq!(shown(&displays, "status"), "Pick a component.");

    let Some(path) = component() else { return };
    let path = Value::str(path.to_string_lossy());
    let mut args = indexmap::IndexMap::new();
    args.insert("a".to_string(), Value::Int(40));
    args.insert("b".to_string(), Value::Int(2));
    let (result, displays) = run_node(&[("component", path.clone()), ("args", Value::map(args))]);
    let out = result.unwrap();
    assert_eq!(out["result"].to_json().unwrap(), serde_json::json!({"sum": 42.0}));
    assert!(shown(&displays, "status").starts_with("add: answered in "), "{displays:?}");
    let listing = shown(&displays, "functions");
    assert!(listing.starts_with("add: a + b\necho: the arguments back\n"), "{listing}");
    assert!(listing.contains("files (side effects): lists the root directory"), "{listing}");

    let (result, _) = run_node(&[("component", path.clone()), ("function", Value::str("echo")), ("args", Value::str(r#"[1, "x"]"#))]);
    assert_eq!(result.unwrap()["result"].to_json().unwrap(), serde_json::json!([1, "x"]));

    let (result, displays) = run_node(&[("component", path), ("function", Value::str("fail"))]);
    assert_eq!(result.unwrap_err(), "nope");
    assert_eq!(shown(&displays, "status"), "Failed: nope");
}

#[test]
fn the_node_declaration_is_whole() {
    let d = weave_provider::function::declaration();
    assert_eq!(d.kind, "WasmFunctionNode");
    assert_eq!(d.state.signature, d.signature());
    let persisted: Vec<&str> =
        d.controls.iter().filter(|c| c.persisted == Some(true)).filter_map(|c| c.name.as_deref()).collect();
    assert_eq!(persisted, ["component", "function"]);
}

/// Silk's ToolLoader fixture (the Silk submodule's
/// `crates/silk-tools/tests/fixtures/fn-guest`, with its own lock), built
/// against Weave's copy of the contract; `None` without the submodule or
/// the target.
fn silk_component() -> Option<PathBuf> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| {
        let src = workspace().join("../weave/plugins/silk/crates/silk-tools/tests/fixtures/fn-guest");
        if !src.join("Cargo.lock").is_file() {
            eprintln!("skipped: the Silk submodule is not checked out");
            return None;
        }
        let dst = guest_target().join("silk-fn-crate");
        std::fs::create_dir_all(dst.join("src")).unwrap();
        std::fs::create_dir_all(dst.join("wit")).unwrap();
        for f in ["Cargo.toml", "Cargo.lock", "src/lib.rs"] {
            std::fs::copy(src.join(f), dst.join(f)).unwrap();
        }
        std::fs::copy(
            workspace().join("crates/weave-contracts/contracts/weave-fn/1.0/fn.wit"),
            dst.join("wit/fn.wit"),
        )
        .unwrap();
        let target = guest_target().join("silk");
        let out = Command::new(env!("CARGO"))
            .args(["build", "--offline", "--release", "--target", "wasm32-wasip2", "--manifest-path"])
            .arg(dst.join("Cargo.toml"))
            .env("CARGO_TARGET_DIR", &target)
            .output()
            .ok()?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            if err.contains("may not be installed") {
                return None;
            }
            panic!("cargo build Silk's fn-guest:\n{err}");
        }
        Some(target.join("wasm32-wasip2/release/fn_guest.wasm"))
    })
    .clone()
}

/// The M-S3 gate's Weave half: the component Silk loads as tools is a
/// Weave node too, under one contract.
#[test]
fn silks_tool_component_runs_as_a_weave_node() {
    let Some(path) = silk_component() else { return };
    let path = Value::str(path.to_string_lossy());
    let mut args = indexmap::IndexMap::new();
    args.insert("a".to_string(), Value::Int(40));
    args.insert("b".to_string(), Value::Int(2));
    let (result, displays) = run_node(&[("component", path.clone()), ("args", Value::map(args))]);
    assert_eq!(result.unwrap()["result"].to_json().unwrap(), serde_json::json!({"sum": 42.0}));
    let listing = shown(&displays, "functions");
    assert!(listing.contains("read: reads a file") && listing.contains("write (side effects): writes a file"), "{listing}");

    // Weave's node grants no files and no environment.
    let (result, _) = run_node(&[("component", path.clone()), ("function", Value::str("env"))]);
    assert_eq!(result.unwrap()["result"].to_json().unwrap(), serde_json::json!({"vars": 0}));
    let (result, _) = run_node(&[("component", path), ("function", Value::str("net"))]);
    assert!(result.unwrap_err().starts_with("no network"));
}
