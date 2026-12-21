// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The WASM provider (P4): components of both weave-node revisions, built
//! from C here (zig compiles them; the Rust SDK's WASM target needs Rust's
//! wasm32 standard library, which this environment cannot download), loaded
//! through the plugin host, computed in a document, cancelled, and
//! reloaded from an edit while an evaluation runs.

mod common;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use common::cguest::{build_c_guest, build_c_guest_major, zig};
use common::*;
use weave_core::Value;
use weave_plugin::Outcome;

fn guests() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/guests")
}

fn kernels11() -> Option<PathBuf> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| {
        zig()?;
        let out = scratch("c11").join("c_kernels.wasm");
        build_c_guest(&guests().join("kernels11.c"), 1, &out);
        Some(out)
    })
    .clone()
}

fn kernels20() -> Option<PathBuf> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| {
        zig()?;
        let out = scratch("c20").join("c_kernels20.wasm");
        build_c_guest_major(&guests().join("kernels11.c"), 2, 0, &out);
        Some(out)
    })
    .clone()
}

fn kernels10() -> Option<PathBuf> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| {
        zig()?;
        let out = scratch("c10").join("old_kernels.wasm");
        build_c_guest(&guests().join("kernels10.c"), 0, &out);
        Some(out)
    })
    .clone()
}

macro_rules! need {
    ($e:expr) => {
        match $e {
            Some(v) => v,
            None => {
                eprintln!("skipped: zig is not installed (pip install ziglang)");
                return;
            }
        }
    };
}

const C_KINDS: &[&str] = &["CCount", "CLoop", "CScale"];

#[test]
fn a_1_1_component_loads_computes_and_keeps_its_state() {
    let wasm = need!(kernels11());
    let root = scratch("wasm11");
    write_set(&root, "ck", "wasm", &wasm, "weave-node 1.1", C_KINDS);
    let mut host = host();
    let (components, report) = load(&mut host, &[root]);
    let line = report.get("ck").unwrap();
    assert_eq!(line.outcome, Outcome::Loaded, "{:?}", report.summary());
    assert_eq!(components.registry.classes(), C_KINDS);
    let d = components.registry.get("CScale").unwrap().declaration.clone();
    assert_eq!((d.provider.as_str(), d.language.as_str()), ("wasm", "c"));
    assert_eq!(d.examples.len(), 1);

    let mut doc = Doc::new(&components.registry);
    let src = doc.constant(Value::list(vec![Value::Float(1.0), Value::Float(-2.0), Value::Float(0.25)]));
    let s = doc.add("CScale");
    doc.wire(&src, "out", &s, "x");
    assert_eq!(floats(&doc.request(&s, "y")), vec![2.0, -4.0, 0.5]);
    doc.set(&s, "k", Value::Float(10.0));
    assert_eq!(floats(&doc.request(&s, "y")), vec![10.0, -20.0, 2.5]);
    let num = doc.constant(Value::Float(4.0));
    let s2 = doc.add("CScale");
    doc.wire(&num, "out", &s2, "x");
    assert_eq!(doc.request(&s2, "y"), Value::Float(8.0));

    let c = doc.add("CCount");
    assert_eq!(doc.request(&c, "count"), Value::Int(1));
    let id = doc.id(&c);
    doc.engine.lock().unwrap().set_dirty(id);
    assert_eq!(doc.request(&c, "count"), Value::Int(2), "set-state came back as state");
    let saved = doc.engine.lock().unwrap().node(id).unwrap().kernel_state().to_json().unwrap();
    assert_eq!(saved, serde_json::json!({"api": 2, "state": "2"}));
    // api 1 state migrates through the component's own migrate.
    let mut old = indexmap::IndexMap::new();
    old.insert("api".to_string(), Value::Int(1));
    old.insert("state".to_string(), Value::str("count:41"));
    let mut e = doc.engine.lock().unwrap();
    e.node_mut(id).unwrap().set_kernel_state(&Value::map(old));
    e.set_dirty(id);
    drop(e);
    assert_eq!(doc.request(&c, "count"), Value::Int(42));
}

#[test]
fn a_2_0_component_loads_computes_and_keeps_its_state() {
    let wasm = need!(kernels20());
    let root = scratch("wasm20");
    write_set(&root, "ck", "wasm", &wasm, "weave-node 2.0", C_KINDS);
    let mut host = host();
    let (components, report) = load(&mut host, &[root]);
    assert_eq!(report.get("ck").unwrap().outcome, Outcome::Loaded, "{:?}", report.summary());
    assert_eq!(components.registry.classes(), C_KINDS);
    let d = components.registry.get("CScale").unwrap().declaration.clone();
    assert_eq!((d.provider.as_str(), d.language.as_str()), ("wasm", "c"));

    let mut doc = Doc::new(&components.registry);
    let src = doc.constant(Value::list(vec![Value::Float(1.0), Value::Float(-2.0), Value::Float(0.25)]));
    let s = doc.add("CScale");
    doc.wire(&src, "out", &s, "x");
    assert_eq!(floats(&doc.request(&s, "y")), vec![2.0, -4.0, 0.5]);

    let c = doc.add("CCount");
    assert_eq!(doc.request(&c, "count"), Value::Int(1));
    let id = doc.id(&c);
    doc.engine.lock().unwrap().set_dirty(id);
    assert_eq!(doc.request(&c, "count"), Value::Int(2));
}

#[test]
fn a_component_is_the_revision_its_manifest_names_or_it_is_refused() {
    let wasm = need!(kernels11());
    let root = scratch("wasm-rev");
    write_set(&root, "ck", "wasm", &wasm, "weave-node 1.0", C_KINDS);
    let mut host = host();
    let (_, report) = load(&mut host, &[root]);
    let line = report.get("ck").unwrap();
    assert_eq!(line.outcome, Outcome::Refused);
    let msg = &line.findings.iter().find(|f| f.rule == "WL315").unwrap().message;
    assert!(msg.contains("weave-node 1.1") && msg.contains("weave-node 1.0"), "{msg}");
}

#[test]
fn a_1_0_component_still_binds_and_reads_arrays_as_arrow_ipc() {
    let wasm = need!(kernels10());
    let root = scratch("wasm10");
    write_set(&root, "old", "wasm", &wasm, "weave-node 1.0", &["OldAdd", "OldBytes"]);
    let mut host = host();
    let (components, report) = load(&mut host, &[root]);
    assert_eq!(report.get("old").unwrap().outcome, Outcome::Loaded, "{:?}", report.summary());
    let d = components.registry.get("OldAdd").unwrap().declaration.clone();
    assert_eq!(d.inputs.len(), 2);
    let mut doc = Doc::new(&components.registry);
    let (a, b) = (doc.constant(Value::Float(1.5)), doc.constant(Value::Float(2.25)));
    let add = doc.add("OldAdd");
    doc.wire(&a, "out", &add, "a");
    doc.wire(&b, "out", &add, "b");
    assert_eq!(doc.request(&add, "sum"), Value::Float(3.75));

    let values: Vec<f64> = (0..37).map(|i| i as f64 * 0.5).collect();
    let src = doc.constant(Value::Array(std::sync::Arc::new(weave_array::Array::vector(values.clone()))));
    let bytes = doc.add("OldBytes");
    doc.wire(&src, "out", &bytes, "x");
    let ipc = weave_provider::wasm::ipc_stream(&weave_array::Array::vector(values.clone())).unwrap();
    assert_eq!(doc.request(&bytes, "ipc_len"), Value::Int(ipc.len() as i64));
    let sum: i64 = ipc.iter().map(|b| *b as i64).sum();
    assert_eq!(doc.request(&bytes, "checksum"), Value::Int(sum), "the guest read the whole stream");
    // And the stream is Arrow's: arrow-rs reads it back to the same values.
    let mut reader = arrow_ipc::reader::StreamReader::try_new(std::io::Cursor::new(ipc), None).unwrap();
    let batch = reader.next().unwrap().unwrap();
    let col = batch.column(0).as_any().downcast_ref::<arrow_array::Float64Array>().unwrap();
    assert_eq!(col.values().to_vec(), values);
    assert_eq!(batch.schema().field(0).name(), "value");
}

#[test]
fn a_tensor_and_complex_values_go_to_arrow_ipc_as_their_extension_types() {
    let t = weave_array::Array::from_vec((0..12).map(|i| i as f32).collect::<Vec<_>>(), vec![3, 4]).unwrap();
    let ipc = weave_provider::wasm::ipc_stream(&t).unwrap();
    let mut reader = arrow_ipc::reader::StreamReader::try_new(std::io::Cursor::new(ipc), None).unwrap();
    let batch = reader.next().unwrap().unwrap();
    let field = batch.schema().field(0).clone();
    assert_eq!(
        field.metadata().get("ARROW:extension:name").map(String::as_str),
        Some("arrow.fixed_shape_tensor")
    );
    assert_eq!(batch.num_rows(), 3);
}

#[test]
fn cancelling_stops_a_kernel_that_never_asks() {
    let wasm = need!(kernels11());
    let root = scratch("wasm-cancel");
    write_set(&root, "ck", "wasm", &wasm, "weave-node 1.1", C_KINDS);
    let mut host = host();
    let (components, _) = load(&mut host, &[root]);
    let mut doc = Doc::new(&components.registry);
    let l = doc.add("CLoop");
    doc.set(&l, "spins", Value::Int(-1));
    let id = doc.id(&l);
    let job = doc.engine.lock().unwrap().prepare(id).unwrap().unwrap();
    let flag = doc.engine.lock().unwrap().node(id).unwrap().cancel_flag();
    let engine = doc.engine.clone();
    let t = Instant::now();
    let worker = std::thread::spawn(move || {
        let mut job = job;
        job.run();
        engine.lock().unwrap().finish(job);
    });
    std::thread::sleep(Duration::from_millis(100));
    flag.store(true, std::sync::atomic::Ordering::Relaxed);
    worker.join().unwrap();
    let took = t.elapsed();
    assert!(took < Duration::from_secs(2), "{took:?}");
    assert_eq!(doc.error(&l).as_deref(), Some("cancelled"));
    // A trapped instance is not reused; the next evaluation gets a fresh one.
    doc.set(&l, "spins", Value::Int(2));
    assert_eq!(doc.request(&l, "done"), Value::Int(2));
}

/// The P4 gate, for a WASM node: an edit to its source reloads in under
/// two seconds, during an evaluation, with the document's history intact.
#[test]
fn an_edit_reloads_a_running_component_and_undo_still_works() {
    need!(zig());
    let work = scratch("wasm-edit");
    let src = work.join("kernels.c");
    std::fs::copy(guests().join("kernels11.c"), &src).unwrap();
    let built = work.join("c_kernels.wasm");
    build_c_guest(&src, 1, &built);
    let root = work.join("sets");
    let set = write_set(&root, "ck", "wasm", &built, "weave-node 1.1", C_KINDS);
    let artefact = set.join("bin/c_kernels.wasm");
    let mut host = host();
    let (mut components, report) = load(&mut host, &[root]);
    assert_eq!(report.get("ck").unwrap().outcome, Outcome::Loaded, "{:?}", report.summary());
    let mut doc = Doc::new(&components.registry);
    components.attach(doc.engine.clone());
    let l = doc.add("CLoop");
    doc.set(&l, "spins", Value::Int(3));
    assert_eq!(doc.request(&l, "version"), Value::Int(1));
    doc.settle();
    let undo_before = doc.doc.history().undo_len();

    // A long evaluation in flight.
    doc.set(&l, "spins", Value::Int(300));
    let id = doc.id(&l);
    let job = doc.engine.lock().unwrap().prepare(id).unwrap().unwrap();
    let engine = doc.engine.clone();
    let worker = std::thread::spawn(move || {
        let mut job = job;
        let t = Instant::now();
        job.run();
        let ran = t.elapsed();
        engine.lock().unwrap().finish(job);
        ran
    });

    // The edit: VERSION 1 -> 2, built into the set's artefact, noticed by
    // the watcher, reloaded.
    let t = Instant::now();
    let text = std::fs::read_to_string(&src).unwrap().replace("#define VERSION 1", "#define VERSION 2");
    std::fs::write(&src, text).unwrap();
    let build = build_c_guest(&src, 1, &artefact);
    let changed = components.changed();
    assert_eq!(changed, vec![("ck".to_string(), "ck.kernels".to_string())]);
    let r = host.reload("ck", "ck.kernels", &mut components);
    let edit_to_reload = t.elapsed();
    let ran = worker.join().unwrap();
    assert_eq!(r.outcome, Outcome::Loaded, "{:?}", r.findings);
    assert_eq!(r.swapped, 1);
    eprintln!(
        "\nwasm edit to reload: {:.0} ms (build {:.0} ms, reload {:.1} ms incl. waiting for the running \
               evaluation, which ran {:.0} ms)",
        edit_to_reload.as_secs_f64() * 1e3,
        build.as_secs_f64() * 1e3,
        r.millis,
        ran.as_secs_f64() * 1e3
    );
    assert!(edit_to_reload < Duration::from_secs(2), "edit to reload took {edit_to_reload:?}");

    // The running evaluation finished on the old build; the node now runs
    // the new one.
    assert_eq!(doc.request(&l, "version"), Value::Int(2));
    assert_eq!(doc.request(&l, "done"), Value::Int(300));
    // The reload is not an undo step, and undo still works across it.
    doc.settle();
    assert_eq!(doc.doc.history().undo_len(), undo_before + 1, "only the spins edit");
    assert!(doc.undo());
    assert_eq!(doc.request(&l, "done"), Value::Int(3), "undone to 3 spins, on the new build");
    assert_eq!(doc.request(&l, "version"), Value::Int(2));
    assert!(doc.redo());
    assert_eq!(doc.engine.lock().unwrap().node(id).and_then(|n| n.param("spins")).unwrap(), Value::Int(300));
    // New nodes get the new build too.
    let fresh = doc.add("CLoop");
    assert_eq!(doc.request(&fresh, "version"), Value::Int(2));
}

#[test]
fn a_build_that_does_not_start_keeps_the_running_one() {
    let wasm = need!(kernels11());
    let root = scratch("wasm-bad");
    let set = write_set(&root, "ck", "wasm", &wasm, "weave-node 1.1", C_KINDS);
    let mut host = host();
    let (mut components, _) = load(&mut host, &[root]);
    let mut doc = Doc::new(&components.registry);
    components.attach(doc.engine.clone());
    let s = doc.add("CScale");
    let n = doc.constant(Value::Float(1.0));
    doc.wire(&n, "out", &s, "x");
    assert_eq!(doc.request(&s, "y"), Value::Float(2.0));
    std::fs::write(set.join("bin/c_kernels.wasm"), b"\0asm not a component").unwrap();
    assert_eq!(components.changed().len(), 1);
    let r = host.reload("ck", "ck.kernels", &mut components);
    assert_eq!(r.outcome, Outcome::Refused);
    assert!(r.findings.iter().any(|f| f.rule == "WL315"), "{:?}", r.findings);
    doc.set(&s, "k", Value::Float(5.0));
    assert_eq!(doc.request(&s, "y"), Value::Float(5.0), "the old build still runs");
}
