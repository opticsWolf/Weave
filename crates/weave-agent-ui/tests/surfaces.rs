// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Every surface against [`FakeAgentPlugin`], without a window: the
//! transcript on Lace's `TranscriptModel`, the other surfaces on their state,
//! and the surface plan's fallbacks.

use std::collections::BTreeMap;
use std::rc::Rc;

use lace_widgets::agent::{Attachment, Decision, EntryKind, Submission, ToolStatus, TranscriptModel};
use serde_json::json;
use weave_agent_ui::fake::{FakeAgentPlugin, plugins_list};
use weave_agent_ui::state::{self, AgentBodyState, DecisionsState, RunQueueState};
use weave_agent_ui::surfaces::{Placement, SurfacePlan, dock_id, typed_answer_namespaces};
use weave_agent_ui::transcript::Scrollback;
use weave_agent_ui::{AgentUi, ClientError, TranscriptBinding};
use weave_contracts::agent_ui::{
    self, BlobGet, Content, DecisionAnswer, DecisionsEvent, EntryBody, MAX_ANSWER_TEXT, MAX_BLOB_CHUNK,
    Method, PREVIEW_BYTES, Role, RunAction, RunState, SubmitMode, Surface, TranscriptDelta, Verdict, codes,
};
use weave_gpui_ext::ExtensionRegistry;

const NS: &str = "fakeagent";

fn fixture() -> (Rc<FakeAgentPlugin>, AgentUi<Rc<FakeAgentPlugin>>) {
    let plugin = Rc::new(FakeAgentPlugin::fixture(NS));
    let api = AgentUi::new(plugin.clone(), NS);
    (plugin, api)
}

fn message_text(model: &TranscriptModel, ix: usize) -> String {
    match &model.get(ix).expect("entry").kind {
        EntryKind::Message { text, .. } => text.clone(),
        other => panic!("entry {ix} is not a message: {other:?}"),
    }
}

/// A text of *len* bytes, multi-byte characters included, with no repeat
/// short enough to hide a dropped or doubled piece.
fn varied_text(len: usize) -> String {
    let mut out = String::with_capacity(len + 8);
    let mut n: u64 = 0;
    while out.len() < len {
        n += 1;
        out.push_str(&format!("{n:06}·é→ "));
        if n.is_multiple_of(7) {
            out.push('\n');
        }
    }
    let mut cut = len;
    while !out.is_char_boundary(cut) {
        cut -= 1;
    }
    out.truncate(cut);
    out
}

// ---------------------------------------------------------------- transcript

#[test]
fn history_page_fills_the_transcript_and_folds_results_under_calls() {
    let (plugin, api) = fixture();
    let mut model = TranscriptModel::default();
    let mut binding = TranscriptBinding::new("n-agent");
    let n = binding.load_older(&api, &mut model).unwrap();
    assert_eq!(n, 4, "user, call, result, assistant");
    assert_eq!(model.len(), 3, "the result folds under its call");
    assert_eq!(message_text(&model, 0), "Summarise the log.");
    match &model.get(1).unwrap().kind {
        EntryKind::ToolCall { name, output: Some(output), status, folded, .. } => {
            assert_eq!(name.as_ref(), "fs.read");
            assert_eq!(output.preview(), "line 1\nline 2\n");
            assert_eq!(*status, ToolStatus::Ok);
            assert!(*folded);
        }
        other => panic!("not a tool call: {other:?}"),
    }
    assert_eq!(message_text(&model, 2), "The run failed at step 3.");
    assert_eq!(binding.scrollback(), &Scrollback::Start);
    assert!(binding.session.is_some());
    assert_eq!(binding.load_older(&api, &mut model).unwrap(), 0, "nothing older");
    assert_eq!(plugin.calls_to(Method::HistoryPage).len(), 1, "no call once the start is loaded");
}

#[test]
fn scrollback_pages_by_at_most_fifty_and_keeps_order() {
    let plugin = Rc::new(FakeAgentPlugin::new(NS));
    for i in 0..120 {
        plugin.add_message("n", Role::User, &format!("m{i:03}"));
    }
    let api = AgentUi::new(plugin.clone(), NS);
    let mut model = TranscriptModel::default();
    let mut binding = TranscriptBinding::new("n");
    assert_eq!(binding.load_older(&api, &mut model).unwrap(), 50);
    assert_eq!(message_text(&model, 0), "m070");
    assert!(matches!(binding.scrollback(), Scrollback::More(_)));
    assert_eq!(binding.load_older(&api, &mut model).unwrap(), 50);
    assert_eq!(binding.load_older(&api, &mut model).unwrap(), 20);
    assert_eq!(binding.scrollback(), &Scrollback::Start);
    let texts: Vec<String> = (0..model.len()).map(|ix| message_text(&model, ix)).collect();
    let want: Vec<String> = (0..120).map(|i| format!("m{i:03}")).collect();
    assert_eq!(texts, want);
    for call in plugin.calls_to(Method::HistoryPage) {
        assert_eq!(call.params["limit"], 50);
    }
}

#[test]
fn ten_thousand_deltas_arrive_byte_exact() {
    let text = varied_text(240_000);
    let frames = FakeAgentPlugin::text_frames(&text, 20);
    assert!(frames.len() >= 10_000, "{} frames", frames.len());
    let frames = &frames[..10_000];
    let want: String = frames
        .iter()
        .map(|(_, v)| match serde_json::from_value::<TranscriptDelta>(v.clone()).unwrap() {
            TranscriptDelta::Text(t) => t,
            _ => unreachable!(),
        })
        .collect();

    let mut model = TranscriptModel::default();
    let mut binding = TranscriptBinding::new("n-agent");
    // The node's live list grows frame by frame, as `NodeView::streams` does
    // at up to 30 Hz; each build applies only what is new.
    let mut applied = 0;
    for end in (0..=frames.len()).step_by(37).chain([frames.len()]) {
        applied += binding.apply_streams(&frames[..end], &mut model);
    }
    assert_eq!(applied, 10_000);
    assert_eq!(model.len(), 1);
    assert_eq!(message_text(&model, 0), want, "byte-exact");
    assert_eq!(binding.skipped, 0);
    binding.finish_run(&mut model);
    assert!(!model.get(0).unwrap().streaming);
}

#[test]
fn entries_keep_the_time_they_were_made() {
    let entry = |id: &str, at: Option<&str>, body: serde_json::Value| {
        let entry = json!({"id": id, "role": "user", "at": at, "body": body});
        ("transcript".to_string(), json!({"kind": "entry", "entry": entry}))
    };
    let said = |text: &str| json!({"type": "message", "content": {"kind": "inline", "text": text}});
    let mut model = TranscriptModel::default();
    let mut binding = TranscriptBinding::new("n-agent");
    let frames = [
        entry("a", Some("1970-01-01T00:01:40.250Z"), said("Hi")),
        entry("b", None, said("no time")),
        entry("c", Some("yesterday"), said("no such time")),
        ("transcript".to_string(), json!("Hello")),
    ];
    assert_eq!(binding.apply_streams(&frames, &mut model), 4, "{} skipped", binding.skipped);
    let times: Vec<Option<i64>> = model.iter().map(|e| e.at).collect();
    assert_eq!(times[..3], [Some(100), None, None]);
    assert!(times[3].is_some_and(|at| at > 1_700_000_000), "live text is written now");

    // The run is over: the answer is complete, and a last piece of it that
    // comes late still joins it.
    binding.finish_run(&mut model);
    assert!(!model.get(3).unwrap().streaming);
    let mut late = frames.to_vec();
    late.push(("transcript".to_string(), json!(" there")));
    binding.apply_streams(&late, &mut model);
    assert_eq!(model.len(), 4);
    assert_eq!(message_text(&model, 3), "Hello there");
}

#[test]
fn live_entries_and_updates_land_in_place() {
    let (plugin, api) = fixture();
    let mut model = TranscriptModel::default();
    let mut binding = TranscriptBinding::new("n-agent");
    binding.load_older(&api, &mut model).unwrap();

    let call = plugin.add_tool_call("n-agent", "c2", "shell", "{\"cmd\": \"ls\"}");
    let mut frames = vec![FakeAgentPlugin::entry_frame(call)];
    frames.extend(FakeAgentPlugin::text_frames("Looking", 3));
    let result = plugin.add_tool_result("n-agent", "c2", "shell", "a\nb\n", false);
    frames.push(FakeAgentPlugin::entry_frame(result));
    frames.push(("other".into(), json!(1)));
    assert_eq!(
        binding.apply_streams(&frames, &mut model),
        frames.len() - 1,
        "other ports are not the transcript's"
    );
    // call, then a streamed message, then the result folds under the call.
    assert_eq!(model.len(), 5);
    match &model.get(3).unwrap().kind {
        EntryKind::ToolCall { name, output: Some(o), status, .. } => {
            assert_eq!(name.as_ref(), "shell");
            assert_eq!(o.preview(), "a\nb\n");
            assert_eq!(*status, ToolStatus::Ok);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(message_text(&model, 4), "Looking");

    // A new run: the list starts again.
    let again = FakeAgentPlugin::text_frames("Next", 2);
    assert_eq!(binding.apply_streams(&again, &mut model), 2);
    assert_eq!(message_text(&model, 5), "Next");
}

#[test]
fn a_one_mebibyte_result_moves_a_preview_and_then_bounded_chunks() {
    let plugin = Rc::new(FakeAgentPlugin::new(NS));
    let big = varied_text(1 << 20);
    plugin.add_message("n", Role::User, "dump it");
    plugin.add_tool_call("n", "c1", "dump", "{}");
    let result = plugin.add_tool_result("n", "c1", "dump", &big, false);
    let EntryBody::ToolResult { content: Content::Blob(blob), .. } = &result.body else {
        panic!("a 1 MiB result is offloaded");
    };
    assert_eq!(blob.size, big.len() as u64);
    assert!(blob.preview.len() <= PREVIEW_BYTES);
    let api = AgentUi::new(plugin.clone(), NS);

    let mut model = TranscriptModel::default();
    let mut binding = TranscriptBinding::new("n");
    binding.load_older(&api, &mut model).unwrap();
    let page = plugin.calls_to(Method::HistoryPage);
    assert_eq!(page.len(), 1);
    assert!(
        page[0].bytes < 3 * PREVIEW_BYTES,
        "history.page moved {} bytes: only the 4 KiB preview",
        page[0].bytes
    );
    assert!(plugin.calls_to(Method::BlobGet).is_empty(), "nothing fetched while folded");

    let id = model.get(1).unwrap().id;
    binding.expand(&api, id, &mut model).unwrap();
    let mut rounds = 0;
    while !binding.load_more(&api, id, &mut model).unwrap() {
        rounds += 1;
        assert!(rounds < 16);
    }
    let gets = plugin.calls_to(Method::BlobGet);
    assert_eq!(gets.len(), 4, "1 MiB in 256 KiB chunks");
    for call in &gets {
        assert!(call.params["len"].as_u64().unwrap() <= MAX_BLOB_CHUNK);
    }
    let EntryKind::ToolCall { output: Some(output), .. } = &model.get(1).unwrap().kind else { panic!() };
    assert!(output.is_complete());
    assert_eq!(output.loaded(), big.as_bytes(), "byte-exact");
    assert_eq!(output.expanded_text(), big);

    // Collapse and re-expand: the cache answers, no new blob.get.
    model.set_folded(id, true).unwrap();
    model.release_chunks(id).unwrap();
    binding.expand(&api, id, &mut model).unwrap();
    while !binding.load_more(&api, id, &mut model).unwrap() {}
    assert_eq!(plugin.calls_to(Method::BlobGet).len(), 4, "served from the per-hash cache");
    assert!(binding.cache.hits >= 4);

    // Far from what is visible: the bytes and their cached chunks go.
    let freed = binding.release_far(500..510, 50, &mut model);
    assert_eq!(freed, big.len());
    assert_eq!(binding.cache.bytes(), 0);
}

#[test]
fn blob_cache_stays_within_its_budget() {
    let plugin = Rc::new(FakeAgentPlugin::new(NS));
    let big = varied_text(3 << 20);
    plugin.add_tool_call("n", "c1", "dump", "{}");
    plugin.add_tool_result("n", "c1", "dump", &big, false);
    let api = AgentUi::new(plugin.clone(), NS);
    let mut model = TranscriptModel::default();
    let mut binding = TranscriptBinding::new("n");
    binding.load_older(&api, &mut model).unwrap();
    let id = model.get(0).unwrap().id;
    binding.expand(&api, id, &mut model).unwrap();
    while !binding.load_more(&api, id, &mut model).unwrap() {}
    assert_eq!(plugin.calls_to(Method::BlobGet).len(), 12);
    assert!(binding.cache.bytes() <= weave_agent_ui::BlobCache::DEFAULT_BUDGET);
}

#[test]
fn the_client_refuses_out_of_bounds_requests_and_reports_contract_codes() {
    let (plugin, api) = fixture();
    let content = plugin.content(&varied_text(10_000), "text/plain");
    let Content::Blob(blob) = content else { panic!() };
    let too_big = BlobGet { hash: blob.blob.clone(), offset: 0, len: MAX_BLOB_CHUNK + 1 };
    assert!(matches!(api.blob_get(&too_big), Err(ClientError::Limit { .. })));
    assert!(plugin.calls_to(Method::BlobGet).is_empty(), "refused before sending");
    let all = api.blob_all(&blob.blob, blob.size).unwrap();
    assert_eq!(all.len(), 10_000);
    let unknown = BlobGet { hash: weave_agent_ui::fake::blob_key(b"nope"), offset: 0, len: 10 };
    match api.blob_get(&unknown) {
        Err(ClientError::Rpc { code, .. }) => assert_eq!(code, codes::UNKNOWN_BLOB),
        other => panic!("{other:?}"),
    }
}

// ---------------------------------------------------------------- composer

#[test]
fn composer_submits_queues_and_cancels() {
    let (plugin, api) = fixture();
    let submission = Submission {
        text: "Fix the bug".into(),
        mode: Some(1),
        attachments: vec![Attachment::new("a", "notes.md").detail("hi")],
    };
    let done = state::submit(&api, "n-agent", &submission).unwrap();
    assert!(done.queued.is_some(), "a running node queues a Queue submission");
    let sent = &plugin.submitted()[0];
    assert_eq!(sent.mode, SubmitMode::Queue);
    assert_eq!(sent.attachments[0].name, "notes.md");
    assert_eq!(sent.attachments[0].content, Content::inline("hi"));

    let steer = Submission { text: "now".into(), mode: Some(2), attachments: vec![] };
    let done = state::submit(&api, "n-agent", &steer).unwrap();
    assert!(done.run.is_some());

    state::cancel(&api, "n-agent", false).unwrap();
    state::cancel(&api, "n-agent", true).unwrap();
    let cancelled = plugin.cancelled();
    assert_eq!(cancelled.len(), 2);
    assert!(!cancelled[0].force && cancelled[1].force);
    match state::cancel(&api, "n-agent", false) {
        Err(ClientError::Rpc { code, .. }) => assert_eq!(code, codes::REFUSED),
        other => panic!("an idle run refuses: {other:?}"),
    }
    assert_eq!(state::submit_mode_label(state::SUBMIT_MODES[3]), "Interrupt");
}

// ---------------------------------------------------------------- decisions

#[test]
fn decisions_list_resolve_and_follow_the_display_event() {
    let (plugin, api) = fixture();
    let mut decisions = DecisionsState::default();
    decisions.refresh(&api).unwrap();
    assert_eq!(decisions.len(), 1);
    let card = state::card_request(decisions.pending().next().unwrap());
    assert_eq!(card.title.as_ref(), "fs.write");
    assert_eq!(card.kind.as_deref(), Some("coder"), "who asks, not the id of a node");

    decisions.resolve(&api, "d-1", state::verdict(Decision::Always), None).unwrap();
    assert_eq!(plugin.resolved(), vec![("d-1".to_string(), Verdict::Always)]);
    assert_eq!(
        decisions.resolved.get("d-1"),
        Some(&Verdict::Always),
        "shown resolved until the event drops it"
    );
    assert!(plugin.grants().iter().any(|g| g.subject == "fs.write" && g.id == "g-fs.write"));

    // The plugin's `decisions` display for the node, now empty.
    let mut displays = BTreeMap::new();
    displays.insert(
        agent_ui::DECISIONS_DISPLAY.to_string(),
        serde_json::to_value(plugin.decisions_event("n-agent")).unwrap(),
    );
    assert!(decisions.apply_displays(&displays));
    assert!(decisions.is_empty());
    assert!(decisions.resolved.is_empty());

    decisions.apply_event(DecisionsEvent {
        uid: "n-review".into(),
        pending: vec![weave_contracts::agent_ui::DecisionRequest {
            id: "d-2".into(),
            uid: "n-review".into(),
            agent: "reviewer".into(),
            tool: "net.get".into(),
            args: Content::inline("{}"),
            reason: String::new(),
            chain: vec![],
            preview: None,
            question: None,
        }],
    });
    assert_eq!(decisions.len(), 1);
    match decisions.resolve(&api, "d-2", Verdict::Deny, None) {
        Err(ClientError::Rpc { code, .. }) => {
            assert_eq!(code, codes::REFUSED, "the plugin never asked for d-2")
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn questions_answer_with_text_and_refuse_blank_overlong_and_crossing() {
    let (plugin, api) = fixture();
    let question = plugin.add_question("q-1", "n-agent", "Which branch?", &["main", "release"]);
    assert!(question.is_question());
    let mut decisions = DecisionsState::default();
    decisions.refresh(&api).unwrap();
    assert_eq!(decisions.len(), 2);
    assert!(plugin.typed_answers_seen(), "the panel's list announces typed answers");
    let listed = decisions.pending().find(|d| d.id == "q-1").unwrap();
    assert!(state::is_question(listed));
    assert_eq!(state::question_text(listed).as_deref(), Some("Which branch?"));

    // A blank or over-long answer is never sent as one, and the question stays.
    for text in ["".to_string(), " \n\t ".to_string(), "x".repeat(MAX_ANSWER_TEXT + 1)] {
        assert!(state::answer_text(&text).is_err());
        let err = decisions.answer(&api, "q-1", DecisionAnswer::Text { text });
        assert!(err.is_err(), "an invalid answer is refused");
        assert!(plugin.answered().is_empty());
        assert!(decisions.pending().any(|d| d.id == "q-1"));
    }

    // Resolve and answer never cross: an approval is not a question and a
    // question is not an approval.
    match decisions.resolve(&api, "q-1", Verdict::Allow, None) {
        Err(ClientError::Rpc { code, .. }) => assert_eq!(code, codes::REFUSED),
        other => panic!("resolve on a question: {other:?}"),
    }
    match decisions.answer(&api, "d-1", DecisionAnswer::Declined) {
        Err(ClientError::Rpc { code, .. }) => assert_eq!(code, codes::REFUSED),
        other => panic!("answer on an approval: {other:?}"),
    }
    assert!(decisions.pending().any(|d| d.id == "d-1"));
    assert!(decisions.pending().any(|d| d.id == "q-1"));

    decisions.answer(&api, "q-1", DecisionAnswer::Text { text: "release".into() }).unwrap();
    assert_eq!(plugin.answered(), vec![("q-1".to_string(), DecisionAnswer::Text { text: "release".into() })]);
    assert_eq!(decisions.answered.get("q-1"), Some(&DecisionAnswer::Text { text: "release".into() }));
    decisions.refresh(&api).unwrap();
    assert!(!decisions.pending().any(|d| d.id == "q-1"));
    assert!(!decisions.answered.contains_key("q-1"), "pruned once the plugin drops it");

    plugin.add_question("q-2", "n-agent", "Another?", &[]);
    decisions.refresh(&api).unwrap();
    decisions.answer(&api, "q-2", DecisionAnswer::Declined).unwrap();
    assert!(plugin.answered().iter().any(|(id, a)| id == "q-2" && *a == DecisionAnswer::Declined));

    // The body says the question's prompt, never "allow ...?".
    let mut displays = BTreeMap::new();
    let event = plugin.decisions_event("n-agent");
    let mut question_only = event.clone();
    question_only.pending.retain(|d| d.id == "q-2");
    assert!(question_only.pending.is_empty(), "q-2 was answered and is gone");
    plugin.add_question("q-3", "n-other", "Pick a colour", &[]);
    displays.insert(
        agent_ui::DECISIONS_DISPLAY.to_string(),
        serde_json::to_value(plugin.decisions_event("n-other")).unwrap(),
    );
    let body = AgentBodyState::from_node("computing", None, &[], &displays);
    assert_eq!(body.question.as_deref(), Some("Pick a colour"));
    assert!(body.status_line().unwrap_or_default().contains("Pick a colour"));
}

#[test]
fn the_window_tells_decision_sets_it_shows_typed_answers_without_a_panel() {
    let list = plugins_list("acme.agent", NS, &["transcript", "decisions"], &[], &["agent"]);
    assert_eq!(typed_answer_namespaces(&list), vec![NS.to_string()]);
    let none = plugins_list("acme.agent", NS, &["transcript"], &[], &["agent"]);
    assert!(typed_answer_namespaces(&none).is_empty());
}

// ---------------------------------------------------------------- run queue

#[test]
fn run_queue_lists_runs_stops_with_escalation_and_toggles_access() {
    let (plugin, api) = fixture();
    let mut queue = RunQueueState::default();
    queue.refresh(&api).unwrap();
    assert_eq!(queue.runs.len(), 2);
    assert_eq!(queue.focus.as_deref(), Some("n-agent"));
    assert_eq!(queue.grants.len(), 3, "global rows and the focused node's tool row");
    assert_eq!(
        state::outcome_label(queue.run("n-review").unwrap().outcome.as_ref()),
        "rounds exhausted (40)"
    );

    queue.stop(&api, "n-agent").unwrap();
    assert_eq!(queue.run("n-agent").unwrap().state, RunState::Stopping);
    queue.stop(&api, "n-agent").unwrap();
    assert_eq!(queue.run("n-agent").unwrap().state, RunState::Idle);
    let actions: Vec<RunAction> = plugin.actions().into_iter().map(|a| a.action).collect();
    assert_eq!(actions, vec![RunAction::SoftStop, RunAction::ForceStop]);

    queue.set_grant(&api, "p-1", true).unwrap();
    assert!(queue.grants.iter().find(|g| g.id == "p-1").unwrap().enabled);
    queue.set_grant(&api, "t-fs.read", false).unwrap();
    let set = plugin.calls_to(Method::GrantSet);
    assert_eq!(set[1].params["uid"], "n-agent", "a tool row is set for its node");

    queue.act(&api, "n-agent", RunAction::Continue).unwrap();
    assert_eq!(state::run_state_label(queue.run("n-agent").unwrap().state), "running");
}

// ---------------------------------------------------------------- agent body

#[test]
fn agent_body_shows_status_latest_output_and_quick_actions() {
    let frames = FakeAgentPlugin::text_frames(&varied_text(5_000), 50);
    let mut displays = BTreeMap::new();
    let plugin = FakeAgentPlugin::fixture(NS);
    displays.insert(
        agent_ui::DECISIONS_DISPLAY.to_string(),
        serde_json::to_value(plugin.decisions_event("n-agent")).unwrap(),
    );
    let body = AgentBodyState::from_node("computing", Some(40), &frames, &displays);
    assert!(body.running);
    assert_eq!(body.frames, frames.len());
    assert!(body.latest.len() <= state::LATEST_TAIL);
    let words: Vec<String> = varied_text(5_000).split_whitespace().map(String::from).collect();
    assert!(words.join(" ").ends_with(&body.latest));
    let asks = &plugin.decisions_event("n-agent").pending[0].tool;
    assert_eq!(body.status_line().unwrap(), format!("Waiting for you: allow {asks}?"));
    assert_eq!(body.quick_actions()[0].1, RunAction::SoftStop);

    let idle = AgentBodyState::from_node("ok", None, &[], &BTreeMap::new());
    assert!(!idle.running);
    assert_eq!(idle.status_line(), None, "the node shows its own state");
    // As Weave describes them: states in capitals, 0 for a node that never ran.
    let fresh = AgentBodyState::from_node("NORMAL", Some(0), &[], &BTreeMap::new());
    assert!(!fresh.running);
    assert_eq!(fresh.status_line(), None);
    let done = AgentBodyState::from_node("NORMAL", Some(30), &[], &BTreeMap::new());
    assert_eq!(done.status_line(), None, "a finished run leaves its last progress behind");
    let busy = AgentBodyState::from_node("COMPUTING", Some(0), &[], &BTreeMap::new());
    assert!(busy.running && state::is_running("COMPUTING"));
    assert_eq!(busy.status_line().unwrap(), "Working…");
    let share = AgentBodyState::from_node("COMPUTING", Some(40), &[], &BTreeMap::new());
    assert_eq!(share.status_line().unwrap(), "Working · 40%");
    assert_eq!(idle.quick_actions()[0], ("Continue", RunAction::Continue));
}

#[test]
fn an_agent_body_shows_what_the_agent_does_and_no_raw_data() {
    let entry = |id: &str, role: Role, body: EntryBody| {
        let entry = agent_ui::Entry { id: id.into(), role, at: None, body, pictures: vec![] };
        serde_json::to_value(agent_ui::TranscriptEvent::Entry { entry }).unwrap()
    };
    let result = |is_error: bool| EntryBody::ToolResult {
        call: "c".into(),
        tool: "read_file".into(),
        is_error,
        content: Content::inline("{raw}"),
    };
    let mut frames = Vec::new();
    let mut latest = |value: serde_json::Value| {
        frames.push((agent_ui::TRANSCRIPT_PORT.to_string(), value));
        AgentBodyState::from_node("COMPUTING", None, &frames, &BTreeMap::new()).latest
    };
    let words = EntryBody::Message { content: Content::inline("draw it"), citations: Vec::new() };
    assert_eq!(latest(entry("1", Role::User, words)), "", "not the person's own words");
    assert_eq!(latest(serde_json::json!("I'll ")), "I'll ");
    assert_eq!(latest(serde_json::json!("look.")), "I'll look.");
    let call =
        EntryBody::ToolCall { call: "c".into(), tool: "read_file".into(), args: Content::inline("{}") };
    assert_eq!(latest(entry("2", Role::Assistant, call)), "Calls read_file");
    assert_eq!(latest(entry("3", Role::Tool, result(false))), "Calls read_file", "no raw result");
    assert_eq!(latest(entry("4", Role::Tool, result(true))), "read_file failed");
    assert_eq!(latest(serde_json::json!("Done.")), "Done.", "text after a call starts afresh");
    assert_eq!(
        latest(serde_json::json!(
            " See `a`:\n\n```mermaid\nflowchart LR\n```\n\n## Next\n- **one**\n| x | y |"
        )),
        "Done. See a: Next one",
        "running words, no marks and no code"
    );
}

// ---------------------------------------------------------------- plan and fallbacks

#[test]
fn a_plan_binds_native_surfaces_and_names_every_fallback() {
    let list = plugins_list(
        "acme.agent",
        NS,
        &["transcript", "composer", "decisions", "run_queue", "agent_body", "controls", "flame_graph"],
        &["x-acme.model_picker"],
        &["agent"],
    );
    let (plans, refused) = SurfacePlan::from_plugins_list(&list);
    assert!(refused.is_empty());
    let plan = &plans[0];
    assert_eq!(plan.docks().count(), 5, "four native docks and the unknown one");
    assert!(plan.has_body());
    assert_eq!(
        plan.surfaces[0].placement,
        Placement::Dock { id: dock_id(NS, "transcript"), surface: Surface::Transcript }
    );
    assert_eq!(plan.surfaces[5].placement, Placement::Form);
    assert_eq!(plan.surfaces[6].placement, Placement::UnknownDock { id: dock_id(NS, "flame_graph") });
    assert_eq!(plan.controls[0].placement, Placement::OpaqueControl);
    let lines: Vec<String> = plan.report.iter().map(ToString::to_string).collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains("flame_graph") && lines[0].contains("unknown-dock fallback"), "{}", lines[0]);
    assert!(lines[1].contains("x-acme.model_picker") && lines[1].contains("opaque fallback"), "{}", lines[1]);
}

#[test]
fn registration_installs_docks_bodies_and_reports_fallbacks() {
    let list = plugins_list(
        "acme.agent",
        NS,
        &["transcript", "decisions", "agent_body", "flame_graph"],
        &[],
        &["agent"],
    );
    let mut registry = ExtensionRegistry::new();
    let lines = weave_agent_ui::register_from_plugins_list(&mut registry, &list);
    assert!(registry.has_dock_extension(&dock_id(NS, "transcript")));
    assert!(registry.has_dock_extension(&dock_id(NS, "decisions")));
    assert!(
        registry.has_dock_extension(&dock_id(NS, "flame_graph")),
        "the unknown surface still gets its named dock"
    );
    assert!(!registry.has_dock_extension(&dock_id(NS, "composer")), "only declared surfaces");
    assert!(registry.has_body_renderer("agent"));
    assert_eq!(registry.window_closed_hooks(), 1);
    assert_eq!(lines.len(), 1);
    assert!(lines[0].starts_with("acme.agent ui.surfaces:"), "{}", lines[0]);

    // A kind another extension draws keeps its body, with a line saying so.
    let mut taken = ExtensionRegistry::new();
    taken.register_body(weave_agent_ui::views::AgentBodyRenderer::new("agent", "other"));
    let lines = weave_agent_ui::register_from_plugins_list(&mut taken, &list);
    assert!(lines.iter().any(|l| l.contains("already draws this body")), "{lines:?}");
}

/// `plugins.list` names a kind with its set (`acme/agent:chat`); a node
/// carries the bare name, and the body must be found by that one. It draws
/// only on the nodes that stream a transcript.
#[test]
fn the_body_is_found_by_the_name_a_node_carries() {
    let list = plugins_list("acme/agent", NS, &["agent_body"], &[], &["acme/agent:chat", "acme/agent:tool"]);
    let mut registry = ExtensionRegistry::new();
    weave_agent_ui::register_from_plugins_list(&mut registry, &list);
    let node = |kind: &str, outputs: serde_json::Value| {
        weave_view::NodeView::from_json(
            &json!({"uid": "n1", "kind": kind, "title": "N", "state": "ok", "outputs": outputs}),
        )
    };
    let chat = node("chat", json!([{"name": "transcript", "datatype": "list"}]));
    let tool = node("tool", json!([{"name": "tools", "datatype": "list"}]));
    assert_eq!(chat.outputs.len(), 1, "the test's node has its port");
    assert!(registry.body_for(&chat).is_some());
    assert!(registry.body_for(&tool).is_none(), "nothing to stream, so no body");
}

#[test]
fn an_unknown_contract_is_refused_not_guessed() {
    let mut list = plugins_list("acme.agent", NS, &["transcript"], &[], &[]);
    list["sets"][0]["ui"]["contract"] = json!("weave-agent-ui/2");
    let (plans, refused) = SurfacePlan::from_plugins_list(&list);
    assert!(plans.is_empty());
    assert_eq!(refused.len(), 1);
    assert!(refused[0].to_string().contains("unsupported"));
    let mut registry = ExtensionRegistry::new();
    let lines = weave_agent_ui::register_from_plugins_list(&mut registry, &list);
    assert_eq!(lines.len(), 1);
    assert_eq!(registry.window_closed_hooks(), 0);
}

#[test]
fn non_streaming_and_user_messages_stay_closed_for_live_deltas() {
    use lace_widgets::agent::{EntryKind, Role as LaceRole, TranscriptModel};
    use weave_agent_ui::TranscriptBinding;
    use weave_contracts::agent_ui::{Entry, TranscriptDelta, TranscriptEvent};

    let mut binding = TranscriptBinding::new("n1");
    let mut model = TranscriptModel::new();

    // A user message with text must not absorb later assistant stream deltas.
    let user_entry = Entry {
        id: "u1".into(),
        role: Role::User,
        at: None,
        body: EntryBody::Message { content: Content::inline("Question"), citations: Vec::new() },
        pictures: Vec::new(),
    };
    binding.apply_delta(&TranscriptDelta::Event(TranscriptEvent::Entry { entry: user_entry }), &mut model);
    binding.apply_delta(&TranscriptDelta::Text("Answer".into()), &mut model);

    // A finished (non-empty) assistant message must also stay closed.
    let done_entry = Entry {
        id: "a1".into(),
        role: Role::Assistant,
        at: None,
        body: EntryBody::Message { content: Content::inline("Done."), citations: Vec::new() },
        pictures: Vec::new(),
    };
    binding.apply_delta(&TranscriptDelta::Event(TranscriptEvent::Entry { entry: done_entry }), &mut model);
    binding.apply_delta(&TranscriptDelta::Text("Next turn".into()), &mut model);

    assert_eq!(binding.skipped, 0);
    let messages: Vec<(LaceRole, String)> = model
        .iter()
        .filter_map(|e| match &e.kind {
            EntryKind::Message { role, text } => Some((*role, text.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        messages,
        vec![
            (LaceRole::User, "Question".to_string()),
            (LaceRole::Assistant, "Answer".to_string()),
            (LaceRole::Assistant, "Done.".to_string()),
            (LaceRole::Assistant, "Next turn".to_string()),
        ]
    );
}

#[test]
fn blob_cache_is_lru_and_ignores_oversized_chunks_without_evicting() {
    use weave_agent_ui::BlobCache;
    use weave_contracts::agent_ui::BlobHash;

    let h = |c: char| BlobHash::parse(&c.to_string().repeat(64)).unwrap();
    let (a, b, c) = (h('a'), h('b'), h('c'));
    let mut cache = BlobCache::new(10);
    cache.insert(a.clone(), 0, vec![1; 5]);
    cache.insert(b.clone(), 0, vec![2; 5]);
    assert_eq!(cache.bytes(), 10);

    // Oversized insert must not evict existing entries.
    cache.insert(c.clone(), 0, vec![9; 11]);
    assert_eq!(cache.bytes(), 10);
    assert!(cache.get(&a, 0).is_some(), "oversized insert must not evict a");
    assert!(cache.get(&b, 0).is_some(), "oversized insert must not evict b");

    // Touch `a` so `b` becomes least recently used, then insert `c`.
    assert!(cache.get(&a, 0).is_some());
    cache.insert(c.clone(), 0, vec![3; 5]);
    assert!(cache.get(&a, 0).is_some(), "recently read a must remain cached");
    assert!(cache.get(&b, 0).is_none(), "least recently used b must be evicted");
    assert!(cache.get(&c, 0).is_some());
}

#[test]
fn live_detects_same_length_run_reset_and_bounds_stream_window() {
    use lace_widgets::agent::{EntryKind, TranscriptModel};
    use std::collections::BTreeMap;
    use weave_agent_ui::TranscriptBinding;
    use weave_agent_ui::views::{Live, MAX_LIVE_FRAMES};

    let mut live = Live::default();
    let mut binding = TranscriptBinding::new("n1");
    let mut model = TranscriptModel::new();
    let displays = BTreeMap::new();

    // First run with 2 frames.
    let run1 = vec![("transcript".into(), json!("first ")), ("transcript".into(), json!("run"))];
    live.observe("n1", "computing", &run1, &displays);
    let node1 = &live.nodes["n1"];
    let epoch1 = node1.run_epoch;
    binding.apply_stream_window(epoch1, node1.stream_base, &node1.streams, &mut model);

    // Second run with the SAME length (2) but different content.
    let run2 = vec![("transcript".into(), json!("second ")), ("transcript".into(), json!("attempt"))];
    live.observe("n1", "computing", &run2, &displays);
    let node2 = &live.nodes["n1"];
    assert_eq!(node2.run_epoch, epoch1 + 1, "same-length reset must bump run_epoch");
    binding.apply_stream_window(node2.run_epoch, node2.stream_base, &node2.streams, &mut model);

    let texts: Vec<String> = model
        .iter()
        .filter_map(|e| match &e.kind {
            EntryKind::Message { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["first run", "second attempt"]);

    // Exceed MAX_LIVE_FRAMES and verify LiveNode.streams stays bounded.
    let many: Vec<(String, serde_json::Value)> =
        (0..MAX_LIVE_FRAMES + 500).map(|i| ("transcript".into(), json!(format!("{i}")))).collect();
    live.observe("n1", "computing", &many, &displays);
    let node3 = &live.nodes["n1"];
    assert_eq!(node3.streams.len(), MAX_LIVE_FRAMES);
    assert_eq!(node3.stream_base, 500);
    assert_eq!(node3.total_frames, MAX_LIVE_FRAMES + 500);
}

/// A fork keeps what came before the entry, gives the entry's text back, and
/// leaves the first conversation whole; a rewind only cuts the current one.
#[test]
fn a_conversation_forks_rewinds_and_switches() {
    use weave_contracts::agent_ui::{HistoryPageParams, SessionEdit, SessionOp, SessionTreeParams};
    let plugin = Rc::new(FakeAgentPlugin::new(NS));
    for (role, text) in
        [(Role::User, "one"), (Role::Assistant, "first"), (Role::User, "two"), (Role::Assistant, "second")]
    {
        plugin.add_message("n", role, text);
    }
    let client = AgentUi::new(plugin.clone(), NS);
    let page = |session: Option<String>| {
        let params = HistoryPageParams { uid: "n".into(), session, before: None, limit: None };
        client.history_page(&params).unwrap().entries
    };
    let edit = |edit| client.session_edit(&SessionEdit { uid: "n".into(), edit });
    let all = page(None);
    let main = client.session_tree(&SessionTreeParams { uid: "n".into() }).unwrap();
    assert_eq!(main.branches.len(), 1);

    let forked = edit(SessionOp::Fork { entry: all[2].id.clone() }).unwrap();
    assert_eq!(forked.draft.as_deref(), Some("two"));
    assert_eq!(forked.tree.branches.len(), 2);
    assert_ne!(forked.tree.current, main.current);
    assert_eq!(forked.tree.branches[0].shared.as_ref(), Some(&all[1].id));
    assert_eq!(page(None), all[..2]);

    edit(SessionOp::Switch { session: main.current.clone() }).unwrap();
    assert_eq!(page(None), all);
    // An answer's entry keeps its whole turn.
    let back = edit(SessionOp::Rewind { entry: all[1].id.clone() }).unwrap();
    assert_eq!((back.draft, back.tree.current), (None, main.current.clone()));
    assert_eq!(page(None), all[..2]);
    assert!(edit(SessionOp::Remove { session: main.current }).is_err());
    let left = edit(SessionOp::Remove { session: forked.tree.current }).unwrap();
    assert_eq!(left.tree.branches.len(), 1);
}

#[test]
fn context_options_summaries_and_reply_quotes_are_plain_testable_data() {
    use weave_agent_ui::fake::option;
    use weave_contracts::agent_ui::{AgentOption, ContextUse, RunRow};

    for (tokens, want) in
        [(950, "950"), (30_802, "31k"), (1_000_000, "1M"), (1_250_000, "1.3M"), (999_600, "1M")]
    {
        assert_eq!(state::format_tokens(tokens), want, "{tokens}");
    }
    let context = ContextUse { used: 30_802, size: Some(1_000_000) };
    assert_eq!(state::context_text(&context), "31k / 1M · 3 %");
    assert_eq!(state::context_text(&ContextUse { used: 30_802, size: None }), "31k");
    assert_eq!(state::context_ratio(&ContextUse { used: 1, size: None }), None);
    assert_eq!(state::context_text(&ContextUse { used: 1, size: Some(1_000_000) }), "1 / 1M · <1 %");
    assert_eq!(state::context_text(&ContextUse { used: 0, size: Some(1_000_000) }), "0 / 1M · 0 %");

    let mut row = RunRow {
        options: vec![AgentOption {
            id: "model".into(),
            label: String::new(),
            value: String::new(),
            choices: Vec::new(),
        }],
        ..RunRow::default()
    };
    let asked = vec![option("model", "Model", &["Large", "Small"]), option("effort", "Effort", &["High"])];
    row.options = state::merged_options(Some(&row), Some(&asked));
    assert_eq!(row.options[0].label, "Model");
    assert_eq!(row.options[0].value, "large");
    assert_eq!(row.options[0].choices.len(), 2);
    assert_eq!(row.options[1].id, "effort");
    row.model = Some("Large".into());
    row.context = Some(context);
    assert_eq!(state::run_summary(Some(&row)), "Large · high · 31k / 1M · 3 %");
    assert_eq!(state::run_summary(None), "");

    let lines: Vec<String> = (1..=12).map(|line| line.to_string()).collect();
    assert_eq!(
        state::reply_quote(&lines.join("\n")),
        "> 1\n> 2\n> 3\n> 4\n> 5\n> 6\n> 7\n> 8\n> 9\n> 10\n> …\n\n"
    );
    assert_eq!(state::reply_quote("one\ntwo"), "> one\n> two\n\n");
}

fn wire_message(id: &str, at: Option<&str>, text: &str) -> agent_ui::Entry {
    agent_ui::Entry {
        id: id.into(),
        role: Role::Assistant,
        at: at.map(str::to_string),
        body: EntryBody::Message { content: Content::inline(text), citations: Vec::new() },
        pictures: Vec::new(),
    }
}

#[test]
fn finished_pages_restore_ids_and_times_without_reapplying_frames() {
    let plugin = Rc::new(FakeAgentPlugin::new(NS));
    let user = agent_ui::Entry {
        role: Role::User,
        ..wire_message("final-u", Some("1970-01-01T00:01:40Z"), "Question")
    };
    let call = agent_ui::Entry {
        id: "final-call".into(),
        role: Role::Assistant,
        at: Some("1970-01-01T00:01:41Z".into()),
        body: EntryBody::ToolCall { call: "c1".into(), tool: "fs.read".into(), args: Content::inline("{}") },
        pictures: Vec::new(),
    };
    let result = agent_ui::Entry {
        id: "final-result".into(),
        role: Role::Tool,
        at: Some("1970-01-01T00:01:42Z".into()),
        body: EntryBody::ToolResult {
            call: "c1".into(),
            tool: "fs.read".into(),
            is_error: false,
            content: Content::inline("result\n"),
        },
        pictures: Vec::new(),
    };
    let answer = wire_message("final-a", Some("1970-01-01T00:01:43Z"), "Answer");
    for entry in [user, call, result, answer] {
        plugin.add_stored("n", entry);
    }
    let api = AgentUi::new(plugin.clone(), NS);
    let page = api
        .history_page(&agent_ui::HistoryPageParams {
            uid: "n".into(),
            session: None,
            before: None,
            limit: None,
        })
        .unwrap();

    let live_user = agent_ui::Entry { role: Role::User, ..wire_message("live-u", None, "Question  ") };
    let live_call = agent_ui::Entry {
        id: "live-call".into(),
        role: Role::Assistant,
        at: None,
        body: EntryBody::ToolCall { call: "c1".into(), tool: "fs.read".into(), args: Content::inline("{}") },
        pictures: Vec::new(),
    };
    let live_result = agent_ui::Entry {
        id: "live-result".into(),
        role: Role::Tool,
        at: None,
        body: EntryBody::ToolResult {
            call: "c1".into(),
            tool: "fs.read".into(),
            is_error: false,
            content: Content::inline("result"),
        },
        pictures: Vec::new(),
    };
    let mut frames = vec![
        FakeAgentPlugin::entry_frame(live_user),
        FakeAgentPlugin::entry_frame(live_call),
        FakeAgentPlugin::entry_frame(live_result),
    ];
    frames.extend(FakeAgentPlugin::text_frames("Answer", 3));
    let mut model = TranscriptModel::default();
    let mut binding = TranscriptBinding::new("n");
    binding.apply_streams(&frames, &mut model);
    binding.finish_run(&mut model);
    assert_eq!(model.len(), 3, "the result folds under its call");
    let call_row = model.get(1).unwrap().id;
    model.set_folded(call_row, false).unwrap();

    assert!(binding.reconcile_finished(&page, &mut model), "all ends match");
    assert_eq!(model.len(), 3);
    assert!(
        !match &model.get(1).unwrap().kind {
            EntryKind::ToolCall { folded, .. } => *folded,
            _ => true,
        },
        "reconciliation does not refold the row"
    );
    let times: Vec<Option<i64>> = model.iter().map(|entry| entry.at).collect();
    assert_eq!(times, [Some(100), Some(101), Some(103)]);
    assert_eq!(binding.wire_for_message(model.get(0).unwrap().id), Some("final-u"));
    assert_eq!(binding.wire_for_message(model.get(2).unwrap().id), Some("final-a"));
    assert_eq!(binding.entry_for("final-result"), Some(call_row));

    // Clearing for an edit keeps the stream position: old frames do not come
    // back onto the reloaded page, and the next run still arrives.
    binding.clear_history();
    model.clear();
    binding.apply_page(&page, &mut model);
    binding.apply_stream_window(0, 0, &frames, &mut model);
    assert_eq!(model.len(), 3, "no frame is applied twice");
    let next = FakeAgentPlugin::text_frames("Next", 2);
    binding.apply_stream_window(1, 0, &next, &mut model);
    assert_eq!(model.len(), 4);
    assert_eq!(message_text(&model, 3), "Next");
}

#[test]
fn a_finished_page_that_does_not_match_asks_for_a_reload() {
    let plugin = Rc::new(FakeAgentPlugin::new(NS));
    plugin.add_stored("n", wire_message("final-1", None, "one"));
    plugin.add_stored("n", wire_message("final-2", None, "two"));
    let api = AgentUi::new(plugin.clone(), NS);
    let page = api
        .history_page(&agent_ui::HistoryPageParams {
            uid: "n".into(),
            session: None,
            before: None,
            limit: None,
        })
        .unwrap();
    let mut model = TranscriptModel::default();
    let mut binding = TranscriptBinding::new("n");
    binding.apply_delta(
        &TranscriptDelta::Event(agent_ui::TranscriptEvent::Entry {
            entry: wire_message("live-2", None, "two"),
        }),
        &mut model,
    );
    assert!(!binding.reconcile_finished(&page, &mut model), "one entry never arrived live");
    assert_eq!(
        binding.wire_for_message(model.get(0).unwrap().id),
        Some("live-2"),
        "no partial match is applied"
    );
}

#[test]
fn calls_that_ran_side_by_side_keep_their_rows_after_the_run() {
    let entry = |id: &str, role, body| agent_ui::Entry {
        id: id.into(),
        role,
        at: Some("2027-01-01T10:00:00Z".into()),
        body,
        pictures: Vec::new(),
    };
    let run = |prefix: &str| -> Vec<agent_ui::Entry> {
        let call = |id: &str| {
            let body =
                EntryBody::ToolCall { call: id.into(), tool: "fs.read".into(), args: Content::inline("{}") };
            entry(&format!("{prefix}{id}"), Role::Assistant, body)
        };
        let result = |id: &str| {
            let body = EntryBody::ToolResult {
                call: id.into(),
                tool: "fs.read".into(),
                is_error: false,
                content: Content::inline("ok"),
            };
            entry(&format!("{prefix}{id}-result"), Role::Tool, body)
        };
        vec![call("c1"), call("c2"), result("c1"), result("c2")]
    };
    let mut model = TranscriptModel::new();
    let mut binding = TranscriptBinding::new("n");
    let frames: Vec<_> = run("live-").into_iter().map(FakeAgentPlugin::entry_frame).collect();
    binding.apply_stream_window(0, 0, &frames, &mut model);
    assert_eq!(model.len(), 2);
    let page = agent_ui::HistoryPage { session: "s".into(), entries: run("kept-"), before: None };
    assert!(binding.reconcile_finished(&page, &mut model), "no reload");
    assert_eq!(binding.entry_for("kept-c1-result"), binding.entry_for("live-c1"));
    assert_eq!(binding.entry_for("kept-c2"), binding.entry_for("live-c2"));
    assert_eq!(model.len(), 2);
}
