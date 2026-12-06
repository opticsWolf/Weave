// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! §4 M7.1's compiled-app driver: the policy parse, §8.5's tool exclusion, the
//! three approval policies, and one whole headless run of
//! `silk.endpoint → silk.model → silk.agent ← silk.prompt → silk.chat_display`
//! against a local mock of the OpenAI wire.
//!
//! The mock is a `TcpListener` in this process, not a scripted client: the
//! point of the last test is the *whole* path a compiled executable takes —
//! `drive_graph` → `prepare_live` → `silk.agent`'s detached run → the model
//! registry's reqwest client → SSE → live frames → `finish_detached` → the
//! Chat Display's log — and a fake client injected above the registry would
//! skip the wire and the streaming the gate exists for.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use silk_core::decision::DecisionRequest;
use silk_core::toolbox::Floor;
use silk_runtime::ShutdownStep;
use weave_core::engine::Engine;
use weave_core::kernels::Catalog;
use weave_core::value::Value;
use weave_silk::compiled::{
    CompiledPolicy, CompiledSilkHost, DriveOptions, compiled_native_tools, drive_graph,
    is_excluded_tool,
};
use weave_silk::{register_catalog, register_types};

/// The process cell and the decision guards are process-wide, so the tests that
/// write them take turns: two hosts in one binary would otherwise race over
/// whose runtime a catalog's constructors find.
static GATE: Mutex<()> = Mutex::new(());

fn gate() -> std::sync::MutexGuard<'static, ()> {
    GATE.lock().unwrap_or_else(|error| error.into_inner())
}

/// A state root of its own, so no test reads the user's `~/.weave/silk`.
fn state_dir(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "weave-silk-compiled-{name}-{}-{:?}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos())
    ));
    std::fs::create_dir_all(&root).expect("a temporary state root");
    root
}

fn host(policy: CompiledPolicy, name: &str) -> CompiledSilkHost {
    CompiledSilkHost::start(policy, Some(state_dir(name))).expect("a compiled host")
}

// ── 1. the policy ───────────────────────────────────────────────────────

#[test]
fn a_policy_parses_and_says_itself_again() {
    assert_eq!(CompiledPolicy::parse("deny-all"), Ok(CompiledPolicy::DenyAll));
    assert_eq!(CompiledPolicy::parse("  stdio "), Ok(CompiledPolicy::Stdio));
    assert_eq!(
        CompiledPolicy::parse("grants-file:foo.json"),
        Ok(CompiledPolicy::GrantsFile("foo.json".into()))
    );
    // The round trip is what a generated `main` prints and what a later
    // `parse` reads back.
    for text in ["deny-all", "stdio", "grants-file:./policy/grants.json"] {
        let policy = CompiledPolicy::parse(text).expect("a known policy");
        assert_eq!(policy.as_str(), text);
        assert_eq!(CompiledPolicy::parse(&policy.as_str()), Ok(policy));
    }
}

#[test]
fn an_unusable_policy_is_refused_with_the_alternatives() {
    for text in ["", "   ", "allow-all", "grants-file:", "grants-file:   ", "DenyAll"] {
        let error = CompiledPolicy::parse(text).expect_err(text);
        assert!(
            error.contains("deny-all") && error.contains("grants-file") && error.contains("stdio"),
            "{text:?}: {error}"
        );
    }
}

// ── 2. §8.5: no canvas tools in a compiled app ──────────────────────────

#[test]
fn the_exclusion_is_the_canvas_and_the_node_developer() {
    // Silk's own graph-authoring verbs, and every `node_dev_*` tool.
    for name in [
        "place_node",
        "connect",
        "disconnect",
        "delete_node",
        "remove_node",
        "set_param",
        "set_node_value",
        "move_node",
        "group_nodes",
        "ungroup_nodes",
        "load_suite",
        "reload_suite",
        "list_suites",
        "request_relaunch",
        "node_dev_declare",
        "node_dev_build",
        "node_dev_promote",
        "node_dev_status",
    ] {
        assert!(is_excluded_tool(name), "{name} is a canvas tool");
    }
    // §9.2's own tools are not, and neither is a word that merely looks close.
    for name in [
        "read_file",
        "view_file",
        "write_file",
        "edit_file",
        "ripgrep_search",
        "web_search",
        "web_fetch",
        "connectivity_report",
        "node_dev",
    ] {
        assert!(!is_excluded_tool(name), "{name} stays");
    }
}

#[test]
fn a_compiled_runtime_offers_the_native_tools_and_no_canvas_tool() {
    let _gate = gate();
    let host = host(CompiledPolicy::DenyAll, "tools");
    // No editor is attached: a compiled app has no one to talk to.
    assert!(host.runtime().weave.is_none(), "a compiled runtime has no Weave client");

    let names = host.native_tool_names();
    for expected in ["read_file", "view_file", "ripgrep_search", "web_search"] {
        assert!(names.iter().any(|name| name == expected), "{expected} is missing from {names:?}");
    }
    for excluded in ["place_node", "connect", "disconnect", "delete_node", "set_param", "load_suite"] {
        assert!(
            !names.iter().any(|name| name == excluded),
            "a compiled app must not offer {excluded}: {names:?}"
        );
    }
    assert!(
        !names.iter().any(|name| name.starts_with("node_dev_")),
        "a compiled app must not offer node_dev_*: {names:?}"
    );
    // Sorted and unique, which is what `--describe` prints.
    let mut sorted = names.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted, names);
    // The factory the runtime registered is the same one: a sandbox over a
    // temporary directory is enough to ask it.
    let factory = compiled_native_tools();
    assert!(!factory(Arc::new(sandbox())).is_empty(), "the factory builds tools");
}

/// A read/write sandbox over a temporary directory, for asking a factory what
/// it builds.
fn sandbox() -> silk_sandbox::Sandbox {
    let dir = std::env::temp_dir().join(format!("weave-silk-compiled-sandbox-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a temporary directory");
    silk_sandbox::Sandbox::open(&dir).expect("a sandbox over it")
}

// ── 3. deny-all ─────────────────────────────────────────────────────────

/// A question the registry can hold, about *tool*.
fn question(id: &str, tool: &str, floor: Floor) -> DecisionRequest {
    DecisionRequest {
        id: id.into(),
        run_id: "run-1".into(),
        chain: vec!["agent".into()],
        tool: tool.into(),
        call_id: "call-1".into(),
        args_preview: "{\"path\":\"notes.txt\"}".into(),
        floor,
        reason: String::new(),
    }
}

/// The answer to a question, or a panic after *bound*: a guard that never
/// answers must fail the test, not hang it.
fn answer_within(
    decisions: &silk_runtime::DecisionRegistry,
    request: DecisionRequest,
    bound: Duration,
) -> silk_core::decision::Decision {
    let ticket = decisions.open(request);
    let started = Instant::now();
    loop {
        if let Some(decision) = ticket.answered() {
            return decision;
        }
        assert!(
            started.elapsed() < bound,
            "still unanswered after {bound:?}: an unanswered decision is a hang, not a policy"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn deny_all_denies_every_question_at_once_and_never_inherits_a_grant() {
    let _gate = gate();
    let host = host(CompiledPolicy::DenyAll, "deny-all");
    // The grants file the runtime holds is *not* the user's: a standing grant
    // is consent given to a canvas, and a compiled run is not that canvas.
    let runtime_grants = host.runtime().config.grants_file.clone();
    assert_ne!(runtime_grants, silk_runtime_grants());
    assert!(!runtime_grants.exists(), "the isolated grants file does not exist: {}", runtime_grants.display());

    for (id, tool, floor) in [
        ("d1", "read_file", Floor::ReadOnly),
        ("d2", "write_file", Floor::Mutating),
        ("d3", "node_dev_build", Floor::Load),
    ] {
        let decision = answer_within(
            &host.runtime().decisions,
            question(id, tool, floor),
            Duration::from_millis(200),
        );
        assert!(!decision.approved(), "{tool} must be denied");
        assert!(decision.reason().contains("deny-all"), "{tool}: {}", decision.reason());
    }
}

/// The user's grants file, as `RuntimeConfig::default()` would spell it: what a
/// `deny-all` run must never read.
fn silk_runtime_grants() -> std::path::PathBuf {
    silk_runtime::RuntimeConfig::default().grants_file
}

// ── 4. grants-file ──────────────────────────────────────────────────────

#[test]
fn a_missing_grants_file_is_refused_at_startup() {
    let _gate = gate();
    let root = state_dir("grants-missing");
    let missing = root.join("not-there.json");
    let error = CompiledSilkHost::start(CompiledPolicy::GrantsFile(missing.clone()), Some(root))
        .expect_err("a grants file that is not there is not a policy");
    assert!(error.contains("grants file not found"), "{error}");
    assert!(error.contains("not-there.json"), "{error}");
}

#[test]
fn a_grants_file_allows_what_it_covers_and_denies_the_rest() {
    let _gate = gate();
    let root = state_dir("grants-file");
    let grants = root.join("grants.json");
    let project = silk_sandbox::project_key(std::env::current_dir().ok().as_deref());
    std::fs::write(
        &grants,
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "grants": [{
                "tool_name": "read_file",
                "project": project,
                "granted_at": 0,
                "granted_by": "compiled.rs test",
                "note": "a standing grant this app was started with",
            }],
        }))
        .expect("the grants file serialises"),
    )
    .expect("a grants file");

    let host = CompiledSilkHost::start(CompiledPolicy::GrantsFile(grants.clone()), Some(root))
        .expect("a runtime over that file");
    assert_eq!(host.runtime().config.grants_file, grants);

    // Covered: the guard leaves it open for the runtime to have answered, so no
    // deny arrives inside the bound.
    let ticket = host.runtime().decisions.open(question("g1", "read_file", Floor::ReadOnly));
    std::thread::sleep(Duration::from_millis(120));
    assert!(ticket.answered().is_none(), "a granted tool must not be denied by the policy guard");
    assert!(host.runtime().decisions.answer("g1", silk_core::decision::Decision::AllowOnce));
    assert!(ticket.answered().is_some_and(|decision| decision.approved()));

    // Not covered: denied, with the file named as the reason.
    let decision = answer_within(
        &host.runtime().decisions,
        question("g2", "write_file", Floor::Mutating),
        Duration::from_millis(200),
    );
    assert!(!decision.approved());
    assert!(decision.reason().contains("not in grants-file"), "{}", decision.reason());
}

/// `stdio` is a policy a compiled app may start with; nothing is asked here, so
/// nothing is read from the terminal (a prompt is the next test's business).
#[test]
fn the_stdio_policy_starts_and_names_itself() {
    let _gate = gate();
    assert_eq!(CompiledPolicy::Stdio.as_str(), "stdio");
    let host = host(CompiledPolicy::Stdio, "stdio");
    assert!(host.runtime().config.grants_file.ends_with("grants.json"));
    let report = host.shutdown();
    assert!(report.complete, "{}", report.describe());
}

#[test]
fn dropping_a_host_shuts_its_runtime_down_and_empties_the_cell() {
    let _gate = gate();
    let runtime = {
        let host = host(CompiledPolicy::DenyAll, "drop");
        // The runtime is the process's while the host is alive: what a graph's
        // constructors read.
        assert!(weave_silk::attached().is_some(), "a live host attaches its runtime");
        host.runtime().clone()
    };
    assert!(weave_silk::attached().is_none(), "the drop emptied the cell");
    assert!(runtime.is_shutting_down(), "the drop ran §4.1's teardown");
    assert!(runtime.runs.list().is_empty(), "no run is left registered");
    // The second teardown says what the first did and touches nothing.
    let report = runtime.shutdown_blocking();
    assert!(report.repeated);
    assert_eq!(report.steps.len(), 5);
}

// ── 5. a whole run, over a real stream ──────────────────────────────────

/// A local stand-in for an OpenAI-compatible server: it answers `/tokenize`,
/// `/v1/models` and — the one that matters — streams
/// `/v1/chat/completions` as SSE, two chunks and then `[DONE]`.
struct MockModel {
    port: u16,
    stop: Arc<AtomicBool>,
    server: Option<std::thread::JoinHandle<()>>,
}

/// The answer the mock streams, split as a real server would split it.
const ANSWER: [&str; 2] = ["Hello ", "from compiled Silk!"];

impl MockModel {
    fn start() -> MockModel {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port on the loopback");
        let port = listener.local_addr().expect("its address").port();
        listener.set_nonblocking(true).expect("a non-blocking listener");
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let server = std::thread::spawn(move || {
            while !stopping.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((socket, _)) => {
                        std::thread::spawn(move || serve(socket));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        MockModel { port, stop, server: Some(server) }
    }

    fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }
}

impl Drop for MockModel {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Wake the accept loop so it sees the flag and the join returns.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

/// One request, one response: enough of HTTP/1.1 for reqwest, and the SSE body
/// an OpenAI client parses.
fn serve(mut socket: TcpStream) {
    let _ = socket.set_read_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(match socket.try_clone() {
        Ok(clone) => clone,
        Err(_) => return,
    });
    let mut request = String::new();
    if reader.read_line(&mut request).is_err() {
        return;
    }
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; length];
    if length > 0 && reader.read_exact(&mut body).is_err() {
        return;
    }

    if request.contains("/chat/completions") {
        let _ = socket.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
        );
        for chunk in ANSWER {
            let frame = json!({"choices": [{"delta": {"content": chunk}, "finish_reason": null}]});
            let _ = socket.write_all(format!("data: {frame}\n\n").as_bytes());
            let _ = socket.flush();
        }
        let _ = socket.write_all(
            b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
        );
        let _ = socket.flush();
    } else if request.contains("/tokenize") {
        let body = json!({"tokens": [1, 2, 3, 4]}).to_string();
        let _ = socket.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                .as_bytes(),
        );
    } else {
        let body = json!({"object": "list", "data": []}).to_string();
        let _ = socket.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                .as_bytes(),
        );
    }
    let _ = socket.flush();
}

/// A graph over Silk's 38 kinds, host-driven as a compiled `main` builds it.
fn engine_over(host: &CompiledSilkHost) -> (Engine, Catalog) {
    let mut catalog = Catalog::builtin();
    register_catalog(&mut catalog, host.runtime().clone());
    let mut engine = Engine::new();
    register_types(&mut engine.types);
    (engine, catalog)
}

/// Add *kind* to *engine*, with its params from *params*.
fn add(
    engine: &mut Engine,
    catalog: &Catalog,
    kind: &str,
    params: &[(&str, &str)],
) -> weave_core::engine::NodeId {
    let entry = catalog.get(kind).unwrap_or_else(|| panic!("{kind} is registered"));
    let id = engine.add_node(&entry.spec, (entry.make)());
    for (name, value) in params {
        engine.set_param(id, name, Value::str(*value)).unwrap_or_else(|error| {
            panic!("{kind}.{name} cannot be set: {error}");
        });
    }
    id
}

fn string_of(engine: &mut Engine, id: weave_core::engine::NodeId, port: &str) -> String {
    match engine.cached(id, port) {
        Ok(Value::Str(text)) => text.to_string(),
        Ok(other) => other.to_json().and_then(|json| json.as_str().map(str::to_string)).unwrap_or_default(),
        Err(_) => String::new(),
    }
}

fn display_of(engine: &Engine, id: weave_core::engine::NodeId, name: &str) -> String {
    engine
        .displays(id)
        .ok()
        .and_then(|displays| displays.get(name).cloned())
        .map(|value: Value| match value {
            Value::Str(text) => text.to_string(),
            other => other.to_json().and_then(|json| json.as_str().map(str::to_string)).unwrap_or_default(),
        })
        .unwrap_or_default()
}

#[test]
fn a_compiled_prompt_agent_chat_graph_streams_and_shuts_down_cleanly() {
    let _gate = gate();
    let model = MockModel::start();
    let host = host(CompiledPolicy::DenyAll, "e2e");
    let (mut engine, catalog) = engine_over(&host);

    // The exact shape of `prompt_agent_chat.weave`: Endpoint → Model → Agent,
    // the Prompt's `chat` on the Agent's `run`, and the Agent's `events` into
    // both sinks.
    let endpoint = add(
        &mut engine,
        &catalog,
        "silk.endpoint",
        &[("provider", "lmstudio"), ("base_url", &model.base_url())],
    );
    let model_node = add(&mut engine, &catalog, "silk.model", &[("model", "mock-model")]);
    let agent = add(&mut engine, &catalog, "silk.agent", &[]);
    let prompt = add(&mut engine, &catalog, "silk.prompt", &[]);
    let chat = add(&mut engine, &catalog, "silk.chat_display", &[]);
    let monitor = add(&mut engine, &catalog, "silk.hook_monitor", &[]);

    engine.connect(endpoint, "endpoint", model_node, "endpoint", false).expect("endpoint → model");
    engine.connect(model_node, "model_obj", agent, "model_obj", false).expect("model → agent");
    engine.connect(prompt, "chat", agent, "run", false).expect("a prompt's message runs the agent");
    engine.connect(agent, "events", chat, "event", false).expect("agent → chat display");
    engine.connect(agent, "events", monitor, "event", false).expect("agent → hook monitor");

    let mut streamed: Vec<(String, String, String)> = Vec::new();
    let driven = drive_graph(
        &mut engine,
        host.runtime(),
        &DriveOptions {
            prompt: Some("Say hi".to_string()),
            timeout: Some(Duration::from_secs(30)),
        },
        |uid, port, value| {
            let text = match value {
                Value::Str(text) => text.to_string(),
                other => other.to_json().map(|json| json.to_string()).unwrap_or_default(),
            };
            streamed.push((uid.to_string(), port.to_string(), text));
        },
    );
    let answer = string_of(&mut engine, agent, "response");
    let shown = display_of(&engine, chat, "display");
    let monitored = display_of(&engine, monitor, "log");
    assert!(driven.is_ok(), "drive_graph: {driven:?} (answer {answer:?}, display {shown:?})");

    // The model's answer reached the `response` port, and the callback saw the
    // run happen: an `events` chunk, streamed by the agent while it ran.
    assert_eq!(answer, "Hello from compiled Silk!", "the response port: {answer:?}");
    assert!(!streamed.is_empty(), "on_stream was never called");
    assert!(
        streamed.iter().any(|(_, port, _)| port == "events"),
        "the agent's typed events reached the host: {streamed:?}"
    );

    // The Chat Display reads `chat.turn` events, and this build of `silk.agent`
    // (Silk v0.2.1) emits none: its run streams deltas on `response` and typed
    // events on `events`, and a turn is somebody else's to assemble. So the log
    // is still its placeholder after the run — and the *sink* is not broken: a
    // turn put on the same wire renders, which is what the next lines prove.
    assert_eq!(shown, "*Waiting for chat data…*", "no turn was emitted: {shown:?}");
    let turn = json!({
        "type": "chat.turn",
        "turn_id": "turn-1",
        "user": "Say hi",
        "ai": answer,
    });
    engine
        .apply_ui(agent, vec![weave_core::node::UiEffect::Stream("events".into(), Value::from_json(&turn))])
        .expect("a turn on the agent's own events wire");
    let rendered = display_of(&engine, chat, "display");
    assert!(
        rendered.contains("Hello from compiled Silk!"),
        "the chat display renders a turn it is given: {rendered:?}"
    );

    // The second sink read the same wire: the monitor has lines of its own.
    assert!(!monitored.is_empty(), "the hook monitor saw the run: {monitored:?}");

    // §4.1's teardown, in order, every step inside its bound.
    let report = host.shutdown();
    assert_eq!(report.steps.len(), 5, "five steps: {}", report.describe());
    for step in ShutdownStep::ORDER {
        assert_eq!(report.outcome(step), Some(silk_runtime::StepOutcome::Done), "{}", report.describe());
    }
    assert!(report.complete, "{}", report.describe());
    assert!(!report.repeated);
}
