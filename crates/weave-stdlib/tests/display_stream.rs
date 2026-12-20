// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `GenericDisplayNode`'s streamed preview (M8 carry-over): V6's
//! `GenericDisplayNode.on_stream` showed an upstream node's chunks while it
//! still computed, and the native node does the same through
//! [`weave_core::node::Hooks::on_stream`] (§17.2).
//!
//! The upstream is a real kernel in a real [`Engine`], driven through
//! `prepare_live`/`apply_live` as a host drives it, so the preview is checked
//! mid-run, with the upstream's job held inside `compute`.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value as Json};
use weave_core::engine::{Engine, Event, NodeId};
use weave_core::node::{Context, FnKernel, Kernel, KernelOutput, LiveEffect, NodeSpec, Ui, UiEffect};
use weave_core::value::{Value, ValueMap};
use weave_stdlib::display::{convert, GenericDisplay};

const MANIFEST: &str = include_str!("../../../weave_lint/node_state_manifest.json");

/// The catalog's `GenericDisplayNode`, added as a session adds it: V6's
/// declaration carrying V6's kernel.
fn display_node(eng: &mut Engine) -> NodeId {
    let catalog = weave_stdlib::catalog();
    let entry = catalog.get("GenericDisplayNode").expect("the catalog carries GenericDisplayNode");
    eng.add_node(&entry.spec, (entry.make)())
}

/// What an upstream streams: one chunk of each shape `convert` renders apart.
fn chunks() -> Vec<Value> {
    vec![
        Value::str("chunk 1"),
        Value::from_json(&json!({"a": 1})),
        Value::list(vec![Value::Int(1), Value::str("two"), Value::None]),
        Value::Int(42),
        Value::Float(1.5),
        Value::Bool(true),
    ]
}

#[test]
fn live_stream_on_data_updates_display_mid_run() {
    let mut eng = Engine::new();
    let streamed = chunks();
    let ended = Value::from_json(&json!({"done": [1, 2]}));

    // The upstream streams the chunks, then waits: the run is held open so
    // the display can be read while it still computes.
    let (mid_tx, mid_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let fed = streamed.clone();
    let finished = ended.clone();
    let up = eng.add_node(
        &NodeSpec::new("Chunker").output("out", "any"),
        Box::new(FnKernel(move |_: &ValueMap, ctx: &mut Context| {
            for chunk in &fed {
                ctx.stream("out", chunk.clone());
            }
            let _ = mid_tx.send(());
            let _ = release_rx.lock().unwrap().recv();
            Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), finished.clone())])))
        })),
    );
    let display = display_node(&mut eng);
    eng.connect(up, "out", display, "data", true).unwrap();
    let waiting = eng.node(display).unwrap().displays()["display"].clone();
    assert_ne!(waiting, Value::str(convert(&streamed[0])), "the display starts on its V6 default");
    eng.events().record_events(true);

    let (tx, rx) = mpsc::channel();
    let mut job = eng.prepare_live(up, tx).unwrap().expect("a job for the upstream");
    let running = std::thread::spawn(move || {
        job.run();
        job
    });

    mid_rx.recv().unwrap();
    // Mid-run, before any completion: each chunk lands on the display at once,
    // in exactly the text `compute` leaves.
    for chunk in &streamed {
        let frame = rx.recv().unwrap();
        assert_eq!(frame.node, up);
        assert_eq!(frame.effect, LiveEffect::Stream { port: "out".into(), value: chunk.clone() });
        assert!(eng.apply_live(&frame).unwrap(), "a live frame of the running job applies: {frame:?}");
        assert!(eng.node(up).unwrap().is_computing(), "the upstream is still computing");
        assert_eq!(
            eng.node(display).unwrap().displays()["display"],
            Value::str(convert(chunk)),
            "the display shows {chunk:?} mid-run"
        );
    }
    assert_eq!(
        eng.events().take_events(),
        vec![Event::Display(display, "display".into()); streamed.len()],
        "the host is told the display changed for every chunk"
    );
    let preview = eng.node(display).unwrap().displays()["display"].clone();

    // The upstream ends: nothing else streams, and the preview stands until
    // the display itself runs.
    release_tx.send(()).unwrap();
    let job = running.join().unwrap();
    assert!(rx.try_recv().is_err(), "the ending is not a stream chunk");
    eng.finish(job);
    assert!(!eng.node(up).unwrap().is_computing());
    assert_eq!(
        eng.node(display).unwrap().displays()["display"],
        preview,
        "the last chunk stands until compute runs"
    );

    // The completion: `compute` shows the final value.
    eng.run(None);
    assert_eq!(
        eng.node(display).unwrap().displays()["display"],
        Value::str(convert(&ended)),
        "the finished run's value replaces the preview"
    );
}

#[test]
fn stream_on_other_port_is_ignored() {
    let hooks = GenericDisplay.hooks().expect("GenericDisplayNode has hooks for its preview");
    assert!(hooks.wants_stream(), "the engine forwards chunks to it");
    assert!(!hooks.wants_finished(), "it has no after-run hook");
    assert!(!hooks.wants_pulse(), "an exec wire keeps the default handling");

    // A chunk on a port the node has no input for shows nothing.
    let mut ui = Ui::new(ValueMap::new(), ValueMap::new());
    hooks.on_stream("other", &Value::str("ignored"), &mut ui).unwrap();
    assert!(ui.effects().is_empty(), "no display effect: {:?}", ui.effects());

    // The `data` port does, rendered as V6's `_build_display_text` did.
    hooks.on_stream("data", &Value::Int(42), &mut ui).unwrap();
    assert_eq!(ui.effects(), &[UiEffect::Display("display".into(), Value::str("42"))]);

    // The port is read before the value is shown: `convert`, not the raw value.
    for value in chunks() {
        let mut ui = Ui::new(ValueMap::new(), ValueMap::new());
        hooks.on_stream("data", &value, &mut ui).unwrap();
        assert_eq!(
            ui.effects(),
            &[UiEffect::Display("display".into(), Value::str(convert(&value)))],
            "{value:?}"
        );
    }
}

#[test]
fn existing_v6_session_unaffected() {
    // What a node saves is V6's: the hook added here is main-thread only, so
    // a V6 session's `GenericDisplayNode` state still matches the manifest.
    let manifest: Json = serde_json::from_str(MANIFEST).unwrap();
    for kind in ["GenericDisplayNode", "TypeAdapterNode"] {
        let decl = weave_stdlib::declaration(kind);
        let recorded = manifest["classes"][kind]["declaration_signature"].as_str();
        assert_eq!(recorded, Some(decl.signature().as_str()), "{kind}: saved state is unchanged");
    }

    // A run that streams nothing shows `compute`'s text, exactly as before,
    // and leaves the node's stream list empty.
    let mut eng = Engine::new();
    let source = eng.add_node(
        &NodeSpec::new("Source").output("out", "any"),
        Box::new(FnKernel(|_: &ValueMap, _: &mut Context| {
            Ok(KernelOutput::Map(ValueMap::from([(
                "out".to_string(),
                Value::from_json(&json!({"a": [1, 2, 3]})),
            )])))
        })),
    );
    let display = display_node(&mut eng);
    eng.connect(source, "out", display, "data", true).unwrap();
    for _ in 0..2 {
        eng.set_dirty(display);
        eng.run(None);
        assert_eq!(
            eng.node(display).unwrap().displays()["display"],
            Value::str(convert(&Value::from_json(&json!({"a": [1, 2, 3]})))),
            "compute's text"
        );
        assert!(
            eng.node_mut(display).and_then(|mut n| n.take_streams()).unwrap().is_empty(),
            "the hooks stream nothing"
        );
    }

    // The `TypeAdapter` still types its input from the value, unchanged.
    let adapter = eng.add_node(
        &weave_stdlib::catalog().get("TypeAdapterNode").expect("the catalog carries TypeAdapterNode").spec,
        Box::new(weave_stdlib::display::TypeAdapter),
    );
    eng.evaluate(adapter).unwrap();
    assert_eq!(eng.node(adapter).unwrap().displays()["type"], Value::str("any"));
}
