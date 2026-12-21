// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The native library and child-process providers (P4): demo-kernels,
//! built by the SDK for each, loaded through the plugin host, computed in
//! a document, failing safely, and reloaded with evaluations in flight.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use weave_core::{Value, ValueMap};
use weave_plugin::Outcome;

/// The thread budget is one per process: the test that measures it runs
/// alone, the others side by side.
static BUDGET: std::sync::RwLock<()> = std::sync::RwLock::new(());

fn gain_case(doc: &mut Doc) {
    let src = doc.constant(Value::list(vec![Value::Float(1.0), Value::Float(2.5), Value::Float(-4.0)]));
    let g = doc.add("DemoGain");
    doc.wire(&src, "out", &g, "signal");
    assert_eq!(floats(&doc.request(&g, "out")), vec![2.0, 5.0, -8.0], "the default gain");
    doc.set(&g, "k", Value::Float(-0.5));
    assert_eq!(floats(&doc.request(&g, "out")), vec![-0.5, -1.25, 2.0]);
}

fn counter_case(doc: &mut Doc) {
    let c = doc.add("DemoCounter");
    assert_eq!(doc.request(&c, "total"), Value::Float(1.0));
    let id = doc.id(&c);
    let state = {
        let mut e = doc.engine.lock().unwrap();
        e.set_dirty(id);
        drop(e);
        assert_eq!(doc.request(&c, "total"), Value::Float(2.0), "the kernel read its saved state");
        doc.engine.lock().unwrap().node(id).unwrap().kernel_state()
    };
    let text = state.to_json().unwrap();
    assert_eq!(text["api"], 2);
    assert_eq!(text["state"], r#"{"total":2.0}"#);
    // State saved under api 1 (a bare number) migrates when it is restored.
    let mut old = indexmap::IndexMap::new();
    old.insert("api".to_string(), Value::Int(1));
    old.insert("state".to_string(), Value::str("40"));
    let mut e = doc.engine.lock().unwrap();
    e.node_mut(id).unwrap().set_kernel_state(&Value::map(old));
    e.set_dirty(id);
    drop(e);
    assert_eq!(doc.request(&c, "total"), Value::Float(41.0), "api 1's 40, migrated, plus one");
}

fn failures_case(doc: &mut Doc) {
    let f = doc.add("DemoFail");
    doc.request(&f, "out");
    assert_eq!(doc.error(&f).as_deref(), Some("DemoFail was asked to fail"));
    doc.set(&f, "panic", Value::Bool(true));
    doc.request(&f, "out");
    assert_eq!(
        doc.error(&f).as_deref(),
        Some("panic: DemoFail was asked to panic"),
        "a panic stops at the boundary"
    );
}

#[test]
fn a_native_library_loads_computes_and_keeps_failures_inside() {
    let _shared = BUDGET.read().unwrap_or_else(|e| e.into_inner());
    let root = scratch("lib");
    write_set(&root, "demo", "native", &demo_library(), "weave-node 1.3", DEMO_KINDS);
    let mut host = host();
    let (components, report) = load(&mut host, &[root]);
    let line = report.get("demo").unwrap();
    assert_eq!(line.outcome, Outcome::Loaded, "{:?}", report.summary());
    assert_eq!(line.kinds.len(), 4);
    assert_eq!(components.registry.classes(), DEMO_KINDS);
    let decl = components.registry.get("DemoGain").unwrap().declaration.clone();
    assert_eq!((decl.provider.as_str(), decl.language.as_str()), ("native", "rust"));
    assert_eq!(decl.meta.description.as_deref(), Some("Multiplies a signal by a gain."));
    let k = decl.controls.iter().find(|c| c.name.as_deref() == Some("k")).unwrap();
    assert_eq!(
        (k.kind.as_str(), k.minimum, k.maximum, k.decimals),
        ("float", Some(-100.0), Some(100.0), Some(2))
    );
    assert_eq!(decl.examples.len(), 1);
    assert!(!decl.state.signature.is_empty());

    let mut doc = Doc::new(&components.registry);
    gain_case(&mut doc);
    counter_case(&mut doc);
    failures_case(&mut doc);
}

#[test]
fn a_child_process_computes_and_a_crash_takes_only_itself_down() {
    let _shared = BUDGET.read().unwrap_or_else(|e| e.into_inner());
    let root = scratch("proc");
    write_set(&root, "demo", "process", &demo_process(), "weave-node 1.3", DEMO_KINDS);
    let mut host = host();
    let (components, report) = load(&mut host, &[root]);
    assert_eq!(report.get("demo").unwrap().outcome, Outcome::Loaded, "{:?}", report.summary());
    let mut doc = Doc::new(&components.registry);
    gain_case(&mut doc);
    counter_case(&mut doc);
    failures_case(&mut doc);

    // A large array goes through shared memory and comes back the same.
    let n = 50_000;
    let big: Vec<Value> = (0..n).map(|i| Value::Float(i as f64)).collect();
    let src = doc.constant(Value::list(big));
    let g = doc.add("DemoGain");
    doc.wire(&src, "out", &g, "signal");
    let out = floats(&doc.request(&g, "out"));
    assert_eq!(out.len(), n);
    assert_eq!(out[n - 1], 2.0 * (n - 1) as f64);

    // An abort kills the child, not Weave: the compute fails with why, and
    // the next one runs in a new process.
    let f = doc.add("DemoFail");
    doc.set(&f, "abort", Value::Bool(true));
    doc.request(&f, "out");
    let why = doc.error(&f).unwrap();
    assert!(why.contains("kernel process") && (why.contains("signal") || why.contains("exited")), "{why}");
    doc.set(&g, "k", Value::Float(3.0));
    assert_eq!(floats(&doc.request(&g, "out"))[1], 3.0, "the next compute starts a new process");
    let leftover: Vec<_> = std::fs::read_dir(weave_node::wire::shm_dir())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name().to_string_lossy().starts_with(&weave_node::wire::shm_prefix(std::process::id()))
        })
        .collect();
    assert!(leftover.is_empty(), "no shared-memory file is left behind: {leftover:?}");
}

#[test]
fn a_library_built_against_another_revision_is_refused_naming_both() {
    let _shared = BUDGET.read().unwrap_or_else(|e| e.into_inner());
    let root = scratch("rev");
    write_set(&root, "demo", "native", &demo_library(), "weave-node 1.0", DEMO_KINDS);
    let mut host = host();
    let (components, report) = load(&mut host, &[root]);
    let line = report.get("demo").unwrap();
    assert_eq!(line.outcome, Outcome::Refused);
    let msg = &line.findings.iter().find(|f| f.rule == "WL315").unwrap().message;
    assert!(msg.contains("weave-node 1.0") && msg.contains("weave-node 1.3"), "{msg}");
    assert!(components.registry.classes().is_empty());
}

/// Reload during an evaluation: the running job finishes on the old build,
/// nothing starts while the swap waits, and the node then runs the new one.
fn reload_waits_for_the_running_evaluation(provider: &str, artefact: std::path::PathBuf) {
    let root = scratch(&format!("busy-{provider}"));
    let set = write_set(&root, "demo", provider, &artefact, "weave-node 1.3", DEMO_KINDS);
    let mut host = host();
    let (mut components, report) = load(&mut host, &[root]);
    assert_eq!(report.get("demo").unwrap().outcome, Outcome::Loaded, "{:?}", report.summary());
    let mut doc = Doc::new(&components.registry);
    components.attach(doc.engine.clone());
    let spin = doc.add("DemoSpin");
    doc.set(&spin, "delay_ms", Value::Int(800));
    let id = doc.id(&spin);
    let before = components.backend("demo.kernels").unwrap().describe();

    // An evaluation in flight on another thread.
    let job = doc.engine.lock().unwrap().prepare(id).unwrap().unwrap();
    let engine = doc.engine.clone();
    let worker = std::thread::spawn(move || {
        let mut job = job;
        job.run();
        engine.lock().unwrap().finish(job);
    });
    std::thread::sleep(Duration::from_millis(50));
    // A new build appears (here: the same bytes touched into a new file),
    // and reloads while the job runs.
    let bin = set.join("bin").join(artefact.file_name().unwrap());
    let mut bytes = std::fs::read(&bin).unwrap();
    bytes.extend_from_slice(b"\0"); // a different digest, the same code
    std::fs::write(&bin, bytes).unwrap();
    assert_eq!(components.changed(), vec![("local/demo".to_string(), "demo.kernels".to_string())]);
    let t = Instant::now();
    let r = host.reload("demo", "demo.kernels", &mut components);
    let waited = t.elapsed();
    assert_eq!(r.outcome, Outcome::Loaded, "{:?}", r.findings);
    assert_eq!(r.swapped, 1);
    assert!(waited >= Duration::from_millis(250), "the swap waited for the job ({waited:?})");
    worker.join().unwrap();
    let after = components.backend("demo.kernels").unwrap().describe();
    assert_eq!(before, after, "same source path");
    assert!(components.changed().is_empty());
    // The old job's result was applied, and the swap left the node dirty
    // for the new build.
    let e = doc.engine.lock().unwrap();
    assert!(e.node(id).unwrap().is_dirty());
    assert!(!e.is_held("DemoSpin"));
    drop(e);
    doc.set(&spin, "delay_ms", Value::Int(0));
    assert_eq!(doc.request(&spin, "version"), Value::Int(1));
    assert!(doc.error(&spin).is_none());
}

#[test]
fn a_library_reload_waits_for_the_evaluation_in_flight() {
    let _shared = BUDGET.read().unwrap_or_else(|e| e.into_inner());
    reload_waits_for_the_running_evaluation("native", demo_library());
}

#[test]
fn a_process_reload_waits_for_the_evaluation_in_flight() {
    let _shared = BUDGET.read().unwrap_or_else(|e| e.into_inner());
    reload_waits_for_the_running_evaluation("process", demo_process());
}

#[test]
fn an_allowance_sizes_the_kernels_pool_and_is_reserved_from_the_budget() {
    let _alone = BUDGET.write().unwrap_or_else(|e| e.into_inner());
    let root = scratch("threads");
    write_set(&root, "demo", "native", &demo_library(), "weave-node 1.3", DEMO_KINDS);
    let mut one = host();
    let mut components = weave_provider::Components::default();
    components.threads = 1;
    let report = one.load(&[root], &mut components, &mut weave_plugin::Always(true));
    assert_eq!(report.get("demo").unwrap().outcome, Outcome::Loaded);
    let mut doc = Doc::new(&components.registry);
    let spin = doc.add("DemoSpin");
    assert_eq!(doc.request(&spin, "allowance"), Value::Int(1));
    assert_eq!(doc.request(&spin, "threads"), Value::Int(1));

    // The same build, loaded again with the whole budget: every core.
    let root = scratch("threads-all");
    write_set(&root, "demo2", "native", &demo_library(), "weave-node 1.3", &[]);
    let mut host = host();
    let (components, _) = load(&mut host, &[root]);
    let total = weave_core::budget::total() as i64;
    let mut doc = Doc::new(&components.registry);
    let spin = doc.add("DemoSpin");
    doc.set(&spin, "work", Value::Int(20_000_000));
    assert_eq!(doc.request(&spin, "allowance"), Value::Int(total));
    assert_eq!(doc.request(&spin, "threads"), Value::Int(total), "it used every thread of its allowance");

    // Two of them at once take turns: never more reserved than the budget.
    // (An earlier test's evaluation may still be finishing on its thread.)
    settle();
    let b = doc.add("DemoSpin");
    doc.set(&b, "work", Value::Int(20_000_000));
    doc.set(&spin, "tag", Value::Int(7));
    let sampling = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let peak = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (s, p) = (sampling.clone(), peak.clone());
    let sampler = std::thread::spawn(move || {
        while s.load(std::sync::atomic::Ordering::Relaxed) {
            p.fetch_max(weave_core::budget::reserved(), std::sync::atomic::Ordering::Relaxed);
            std::thread::sleep(Duration::from_micros(200));
        }
    });
    doc.engine.lock().unwrap().run_parallel(None, None);
    sampling.store(false, std::sync::atomic::Ordering::Relaxed);
    sampler.join().unwrap();
    let peak = peak.load(std::sync::atomic::Ordering::Relaxed);
    assert!(peak >= 1 && peak <= total as usize, "peak reservation {peak} of {total}");
    settle();
    assert_eq!(weave_core::budget::reserved(), 0);
    let _ = ValueMap::new();
}

/// Waits (up to 30 s) for every reservation in this process to end.
fn settle() {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while weave_core::budget::reserved() > 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A copy of demo-kernels to edit: its own workspace, the SDK by path.
fn editable_demo(dir: &std::path::Path) -> std::path::PathBuf {
    let src = workspace().join("plugins/demo-kernels");
    std::fs::create_dir_all(dir.join("src/bin")).unwrap();
    for f in ["src/lib.rs", "src/parity.rs", "src/bin/process.rs"] {
        std::fs::copy(src.join(f), dir.join(f)).unwrap();
    }
    let sdk = workspace().join("sdk/rust/weave-node");
    std::fs::write(
        dir.join("Cargo.toml"),
        format!(
            "[package]\nname = \"demo-kernels\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\ncrate-type = [\"cdylib\", \"rlib\"]\n\n\
             [features]\nlibrary = []\nprocess = []\ncheck-wasm = []\n\n[dependencies]\n\
             weave-node = {{ path = {:?}, features = [\"rayon\"] }}\nrayon = \"1\"\n\n\
             [[bin]]\nname = \"demo-kernels-process\"\npath = \"src/bin/process.rs\"\nrequired-features = [\"process\"]\n\n\
             [workspace]\n",
            sdk.display().to_string()
        ),
    )
    .unwrap();
    // The workspace's lock file, so the copy builds the same dependency versions.
    std::fs::copy(workspace().join("Cargo.lock"), dir.join("Cargo.lock")).unwrap();
    dir.join("Cargo.toml")
}

/// The P4 gate, native half: the same crate, edited, rebuilds and reloads
/// as a native library during an evaluation, uses every thread of its
/// allowance, and the history is intact.
#[test]
fn an_edited_crate_reloads_as_a_native_library_during_an_evaluation() {
    let _shared = BUDGET.read().unwrap_or_else(|e| e.into_inner());
    let work = scratch("lib-edit");
    let manifest = editable_demo(&work.join("crate"));
    // Both builds write demo_kernels to the same output name as the other
    // fixtures, but only these builds should see this test's source edit.
    let target = work.join("build");
    let args = ["--lib", "--features", "library", "--target-dir", target.to_str().unwrap()];
    cargo_build(&manifest, &args);
    let built = target.join("debug").join(lib_name("demo_kernels"));
    let root = work.join("sets");
    let set = write_set(&root, "demo", "native", &built, "weave-node 1.3", DEMO_KINDS);
    let artefact = set.join("bin").join(lib_name("demo_kernels"));
    let mut host = host();
    let (mut components, report) = load(&mut host, &[root]);
    assert_eq!(report.get("demo").unwrap().outcome, Outcome::Loaded, "{:?}", report.summary());
    let mut doc = Doc::new(&components.registry);
    components.attach(doc.engine.clone());
    let spin = doc.add("DemoSpin");
    assert_eq!(doc.request(&spin, "version"), Value::Int(1));
    doc.set(&spin, "delay_ms", Value::Int(1500));
    doc.set(&spin, "work", Value::Int(20_000_000));
    doc.settle();
    let undo_before = doc.doc.history().undo_len();
    let id = doc.id(&spin);
    let job = doc.engine.lock().unwrap().prepare(id).unwrap().unwrap();
    let engine = doc.engine.clone();
    let worker = std::thread::spawn(move || {
        let mut job = job;
        job.run();
        engine.lock().unwrap().finish(job);
    });

    let t = Instant::now();
    let lib = manifest.parent().unwrap().join("src/lib.rs");
    let text = std::fs::read_to_string(&lib)
        .unwrap()
        .replace("self.version = self.tag;", "self.version = self.tag + 100;");
    std::fs::write(&lib, text).unwrap();
    let build = cargo_build(&manifest, &args);
    std::fs::copy(&built, &artefact).unwrap();
    assert_eq!(components.changed().len(), 1);
    let r = host.reload("demo", "demo.kernels", &mut components);
    let edit_to_reload = t.elapsed();
    worker.join().unwrap();
    assert_eq!(r.outcome, Outcome::Loaded, "{:?}", r.findings);
    assert_eq!(r.swapped, 1);
    eprintln!(
        "\nlibrary edit to reload: {:.0} ms (cargo build {:.0} ms, reload {:.1} ms incl. waiting for the \
               running evaluation)",
        edit_to_reload.as_secs_f64() * 1e3,
        build.as_secs_f64() * 1e3,
        r.millis
    );

    doc.set(&spin, "delay_ms", Value::Int(0));
    assert_eq!(doc.request(&spin, "version"), Value::Int(101), "the edited build runs");
    let total = weave_core::budget::total() as i64;
    assert_eq!(doc.request(&spin, "allowance"), Value::Int(total));
    assert_eq!(doc.request(&spin, "threads"), Value::Int(total), "all cores within the allowance");
    doc.settle();
    assert_eq!(
        doc.doc.history().undo_len(),
        undo_before + 1,
        "only the delay edit; the reload is not a step"
    );
    assert!(doc.undo());
    assert_eq!(
        doc.engine.lock().unwrap().node(id).and_then(|n| n.param("delay_ms")).unwrap(),
        Value::Int(1500)
    );
    assert!(doc.redo());
    assert_eq!(doc.request(&spin, "version"), Value::Int(101));
}
