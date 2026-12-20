// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! §17.2 and §17.3 through a real `weave_core::Engine`: a Silk kind's two live
//! seams are wired to the engine's own, so what a Prompt sends reaches an Agent,
//! and what an Agent streams reaches the Chat Display while it is still running.
//!
//! The engine is host-driven ([`Engine::set_host_driven`]), which is how a shell
//! runs one: `ui.execute()` becomes an `Execute` event for the host to schedule
//! rather than a nested run, so a test can say *whether* a pulse asked for a run
//! without a pool, a model or a thread. That is exactly the distinction §17.3
//! turns on — a queued message runs the agent, a stop does not.

use serde_json::json;
use silk_runtime::RuntimeConfig;
use weave_core::engine::{Engine, Event};
use weave_core::kernels::Catalog;
use weave_core::node::UiEffect;
use weave_core::value::Value;
use weave_silk::{SilkHost, register_catalog, register_types};

/// A runtime in a directory of its own, so no test reads the user's
/// `~/.weave/silk`.
fn host(name: &str) -> SilkHost {
    let root = std::env::temp_dir().join(format!("weave-silk-live-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("a temporary state root");
    SilkHost::new(RuntimeConfig::at(root)).expect("a runtime in a temporary directory")
}

/// An engine over Silk's 53 kinds, host-driven as a shell's is.
fn engine(host: &SilkHost) -> (Engine, Catalog) {
    let mut catalog = Catalog::builtin();
    register_catalog(&mut catalog, host.runtime().clone());
    let mut engine = Engine::new();
    register_types(&mut engine.types);
    engine.events().record_events(true);
    engine.set_host_driven(true);
    (engine, catalog)
}

/// Whether the engine asked its host to run *id* since the last call.
fn asked_to_run(engine: &mut Engine, id: weave_core::engine::NodeId) -> bool {
    engine.events().take_events().into_iter().any(|event| event == Event::Execute(id))
}

#[test]
fn a_prompt_message_pulses_the_agent_into_a_run_and_a_stop_does_not() {
    // §17.3: `silk.prompt`'s `chat` output carries a message (a queued send) or
    // an action (New chat, Stop), and only the message runs the agent. That is
    // `Hooks::wants_pulse` + `Hooks::on_pulse` on the agent's hooks.
    let host = host("pulse");
    let (mut engine, catalog) = engine(&host);
    let prompt = catalog.get("silk.prompt").expect("silk.prompt is registered");
    let prompt_id = engine.add_node(&prompt.spec, (prompt.make)());
    let agent = catalog.get("silk.agent").expect("silk.agent is registered");
    let agent_id = engine.add_node(&agent.spec, (agent.make)());
    engine.connect(prompt_id, "chat", agent_id, "run", true).expect("an exec wire: chat → run");

    // A Stop pulse: the agent takes it, and does not run (a stop must never
    // start the run it is stopping).
    engine
        .pulse_with(prompt_id, "chat", &Value::from_json(&json!({"action": "stop", "force": true})))
        .expect("the pulse lands");
    assert!(!asked_to_run(&mut engine, agent_id), "a stop does not run the agent");

    // New chat: the same, and the agent's display says the log was cleared.
    engine
        .pulse_with(prompt_id, "chat", &Value::from_json(&json!({"action": "clear"})))
        .expect("the pulse lands");
    assert!(!asked_to_run(&mut engine, agent_id), "a new chat does not run the agent");

    // A message: queued into the next run, which is `ui.execute()`.
    engine.pulse_with(prompt_id, "chat", &Value::str("what is in a.txt?")).expect("the pulse lands");
    assert!(asked_to_run(&mut engine, agent_id), "a message runs the agent");

    // A pulse with no payload at all is a bare run request, which is what a
    // Prompt's Send on an empty box would not be (it sends nothing at all).
    engine.pulse_with(prompt_id, "chat", &Value::None).expect("the pulse lands");
    assert!(asked_to_run(&mut engine, agent_id), "a bare pulse runs the agent");
}

#[test]
fn an_agents_events_reach_the_chat_display_while_it_runs() {
    // §17.2: the agent streams typed events on `events`; the Chat Display wired
    // to it reads each one as it arrives (`Hooks::wants_stream` +
    // `Hooks::on_stream`) and shows the log so far — mid-run, not at the end.
    let host = host("stream");
    let (mut engine, catalog) = engine(&host);
    let agent = catalog.get("silk.agent").expect("silk.agent is registered");
    let agent_id = engine.add_node(&agent.spec, (agent.make)());
    let display = catalog.get("silk.chat_display").expect("silk.chat_display is registered");
    let display_id = engine.add_node(&display.spec, (display.make)());
    engine.connect(agent_id, "events", display_id, "event", true).expect("an events wire: events → event");

    let turn = json!({
        "type": "chat.turn",
        "turn_id": "t1",
        "timestamp": 70_927.0,
        "user": "what is in a.txt?",
        "ai": "It says hello.",
    });
    // One live chunk, exactly as a coalesced run hands one over.
    engine
        .apply_ui(agent_id, vec![UiEffect::Stream("events".into(), Value::from_json(&turn))])
        .expect("the chunk is applied");

    let shown = engine
        .node(display_id)
        .map(|n| n.displays())
        .expect("the display has displays")
        .get("display")
        .cloned()
        .unwrap_or_default();
    let markdown = shown.to_json().and_then(|json| json.as_str().map(str::to_string)).unwrap_or_default();
    assert!(markdown.contains("what is in a.txt?"), "the turn is in the log mid-run: {markdown:?}");
    assert!(markdown.contains("It says hello."), "with the answer: {markdown:?}");
    // ... and the node it came from kept the chunk it streamed (its host reads
    // `node.live`, which is where the canvas draws a run's text).
    assert_eq!(
        engine.node_mut(agent_id).and_then(|mut n| n.take_streams()).expect("the agent has streams").len(),
        1,
        "the agent kept its chunk"
    );

    // The next turn arrives the same way, and the log grows rather than
    // restarting: a stream is a continuation, not a new page.
    let second = json!({"type": "chat.turn", "turn_id": "t2", "user": "and b.txt?", "ai": "Also hello."});
    engine
        .apply_ui(agent_id, vec![UiEffect::Stream("events".into(), Value::from_json(&second))])
        .expect("the chunk is applied");
    let grown = engine
        .node(display_id)
        .map(|n| n.displays())
        .expect("the display has displays")
        .get("display")
        .cloned()
        .unwrap_or_default()
        .to_json()
        .and_then(|json| json.as_str().map(str::to_string))
        .unwrap_or_default();
    assert!(grown.contains("what is in a.txt?") && grown.contains("and b.txt?"), "both turns: {grown:?}");
}

#[test]
fn a_node_without_an_events_input_ignores_a_live_chunk() {
    // `Hooks::wants_stream` is false for every kind that has no `events` input,
    // so a chunk aimed at one changes nothing: the default (the upstream keeps
    // its own stream) is what a plain node gets.
    let host = host("no-stream");
    let (mut engine, catalog) = engine(&host);
    let agent = catalog.get("silk.agent").expect("silk.agent is registered");
    let agent_id = engine.add_node(&agent.spec, (agent.make)());
    let task = catalog.get("silk.task").expect("silk.task is registered");
    let task_id = engine.add_node(&task.spec, (task.make)());
    let before = engine.node(task_id).expect("displays").displays().clone();

    engine
        .apply_ui(
            agent_id,
            vec![UiEffect::Stream("events".into(), Value::from_json(&json!({"type": "chat.turn"})))],
        )
        .expect("the chunk is applied");
    assert_eq!(engine.node(task_id).expect("displays").displays(), &before, "a task reads no stream");
}
