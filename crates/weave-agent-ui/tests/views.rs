// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The surfaces as Weave draws them: every dock and the agent body built by
//! the registered extensions in a GPUI test window, talking to
//! [`FakeAgentPlugin`] through an `ExtensionHost` the way the shell's control
//! client does.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use gpui_kit::gpui::{Focusable, ListOffset};
use gpui_kit::{
    AnyElement, App, Render, TestAppContext, VisualTestContext, Window, WindowHandle, prelude::*,
};
use lace_widgets::agent::{EntryKind, MessageAction, TranscriptView};
use serde_json::{Value as J, json};
use weave_agent_ui::fake::{FakeAgentPlugin, option, plugins_list};
use weave_agent_ui::surfaces::dock_id;
use weave_agent_ui::views::{
    self, AgentBodyRenderer, AgentUiDock, TranscriptPanel, cached_views_for, clear_cached_views, live_for,
    prune_window,
};
use weave_agent_ui::{AgentUiClient, ClientError};
use weave_contracts::agent_ui::{
    self, Abilities, Content, EntryBody, MAX_BLOB_CHUNK, Method, PREVIEW_BYTES, Role, RunRow, RunState,
    Surface,
};
use weave_gpui_ext::{
    BodyCtx, BodyPlace, BodyRenderer, DockCtx, DockExtension, ExtensionHost, ExtensionRegistry,
};
use weave_view::{GraphModel, NodeView, ViewError};

const NS: &str = "fakeagent";

/// The shell's control client, in a test: `<ns>.*` goes to the plugin.
struct FakeHost {
    plugin: Rc<FakeAgentPlugin>,
    status: RefCell<Vec<String>>,
    /// The plugin does not answer.
    down: std::cell::Cell<bool>,
}

impl ExtensionHost for FakeHost {
    fn set_param(&self, _uid: &str, _name: &str, _value: J, _cx: &mut App) {}

    fn press_action(&self, _uid: &str, _name: &str, _cx: &mut App) {}

    fn call_control(&self, method: &str, params: J, _cx: &mut App) -> Result<J, ViewError> {
        if self.down.get() {
            return Err(ViewError::new(ViewError::TRANSPORT, "no answer"));
        }
        self.plugin.call(method, params).map_err(|e| match e {
            ClientError::Rpc { code, message } => ViewError::new(code, message),
            other => ViewError::new(ViewError::TRANSPORT, other.to_string()),
        })
    }

    fn set_status(&self, message: Option<String>, _cx: &mut App) {
        self.status.borrow_mut().extend(message);
    }
}

fn host(plugin: &Rc<FakeAgentPlugin>) -> Rc<FakeHost> {
    Rc::new(FakeHost { plugin: plugin.clone(), status: RefCell::new(Vec::new()), down: Default::default() })
}

type Build = Box<dyn Fn(&mut Window, &mut App) -> AnyElement>;

struct Harness {
    build: Build,
}

impl Render for Harness {
    fn render(&mut self, window: &mut Window, cx: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        (self.build)(window, cx)
    }
}

fn init(cx: &mut TestAppContext) {
    clear_cached_views();
    cx.update(|cx| {
        gpui_kit::init(cx);
        lace_widgets::style::install_preset("dracula", cx);
    });
}

/// Mount *build* in a window and draw it, as the shell would.
fn mount(
    cx: &mut TestAppContext,
    build: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
) -> VisualTestContext {
    init(cx);
    let window: WindowHandle<Harness> = cx.add_window(move |_, _| Harness { build: Box::new(build) });
    let vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();
    vcx
}

fn redraw(vcx: &mut VisualTestContext) {
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.run_until_parked();
}

fn node(uid: &str, state: &str) -> NodeView {
    NodeView::from_json(&json!({"uid": uid, "kind": "agent", "title": "Coder", "state": state}))
}

#[test]
fn the_agent_panels_have_an_order_and_an_icon_each() {
    let registry = registry();
    let docks: Vec<(&str, Option<&str>)> =
        registry.dock_extensions().map(|dock| (dock.title(), dock.icon())).collect();
    assert_eq!(
        docks,
        [
            ("Prompt", Some("message-plus")),
            ("Run queue", Some("list-check")),
            ("Transcript", Some("messages")),
            ("Decisions", Some("gavel")),
            ("flame_graph (fallback)", None),
        ]
    );
}

/// The prompt's text box and the run queue at the height their panel has.
#[gpui_kit::test]
fn the_prompt_fills_its_panel_and_a_low_panel_scrolls(cx: &mut TestAppContext) {
    let plugin = Rc::new(FakeAgentPlugin::new(NS));
    let host: Rc<dyn ExtensionHost> = host(&plugin);
    let registry = registry();
    let height = Rc::new(std::cell::Cell::new(400.0_f32));
    let shown = height.clone();
    let mut vcx = mount(cx, move |window, cx| {
        let mut row = gpui_kit::div().flex().w(gpui_kit::px(900.0)).h(gpui_kit::px(shown.get()));
        for surface in ["composer", "run_queue"] {
            let id = dock_id(NS, surface);
            let ctx = DockCtx::new(id.clone(), host.clone());
            let body = registry.dock_arc(&id).unwrap().build(&ctx, window, cx);
            row = row.child(gpui_kit::div().w(gpui_kit::px(450.0)).h_full().child(body));
        }
        row.into_any_element()
    });
    let frame = |vcx: &mut VisualTestContext| {
        for _ in 0..2 {
            redraw(vcx);
            vcx.update(|window, cx| window.simulate_next_frame(cx));
        }
        redraw(vcx);
        let text = vcx.debug_bounds("composer-text").expect("the text box").size.height;
        let access = vcx.debug_bounds("agent-ui.run_queue.access").expect("the second table");
        (f32::from(text), f32::from(access.size.height), f32::from(access.bottom()))
    };
    let (text, access, bottom) = frame(&mut vcx);
    assert!(text > 280.0, "{text}");
    assert!(access > 120.0 && bottom <= 400.5, "{access} {bottom}");

    height.set(90.0);
    let (text, access, bottom) = frame(&mut vcx);
    assert!(text >= 40.0, "{text}");
    assert!(access >= 79.0 && bottom > 90.0, "what does not fit is below, to scroll to: {access} {bottom}");
}

/// What the registry made of a set declaring every surface and one unknown.
fn registry() -> ExtensionRegistry {
    let mut registry = ExtensionRegistry::new();
    let list = plugins_list(
        "acme.agent",
        NS,
        &["transcript", "composer", "decisions", "run_queue", "agent_body", "flame_graph"],
        &[],
        &["agent"],
    );
    let lines = views::register_from_plugins_list(&mut registry, &list);
    assert_eq!(lines.len(), 1, "{lines:?}");
    registry
}

const DOCKS: [&str; 5] = ["transcript", "composer", "decisions", "run_queue", "flame_graph"];

/// A window that draws the agent body of *node* and every dock, as the
/// canvas and the dock area would.
fn mount_all(
    cx: &mut TestAppContext,
    plugin: &Rc<FakeAgentPlugin>,
    node: Rc<RefCell<NodeView>>,
) -> VisualTestContext {
    let registry = registry();
    let host: Rc<dyn ExtensionHost> = host(plugin);
    mount(cx, move |window, cx| {
        let body = registry.body_arc("agent").expect("the agent body is registered");
        let ctx = BodyCtx::new(node.borrow().clone(), BodyPlace::Canvas { zoom: 1.0 }, host.clone());
        let mut column = gpui_kit::div().flex().flex_col().size_full().child(body.build(&ctx, window, cx));
        for surface in DOCKS {
            let id = dock_id(NS, surface);
            let dock = registry.dock_arc(&id).expect("every declared surface has a dock");
            let ctx = DockCtx::new(id, host.clone());
            column = column.child(gpui_kit::div().h(gpui_kit::px(160.0)).child(dock.build(&ctx, window, cx)));
        }
        column.into_any_element()
    })
}

fn transcript_text(
    view: &gpui_kit::gpui::Entity<TranscriptView>,
    ix: usize,
    cx: &mut VisualTestContext,
) -> String {
    cx.update(|_, cx| match &view.read(cx).model().get(ix).expect("entry").kind {
        EntryKind::Message { text, .. } => text.clone(),
        other => panic!("{other:?}"),
    })
}

#[gpui_kit::test]
fn every_surface_draws_and_binds_over_its_namespace(cx: &mut TestAppContext) {
    let plugin = Rc::new(FakeAgentPlugin::fixture(NS));
    let mut n = node("n-agent", "computing");
    n.streams = FakeAgentPlugin::text_frames("Reading the log…", 4);
    n.displays.insert(
        agent_ui::DECISIONS_DISPLAY.into(),
        serde_json::to_value(plugin.decisions_event("n-agent")).unwrap(),
    );
    let shared = Rc::new(RefCell::new(n));
    let mut vcx = mount_all(cx, &plugin, shared.clone());
    redraw(&mut vcx);

    for selector in [
        "agent-ui.body",
        "agent-ui.transcript",
        "agent-ui.composer",
        "agent-ui.decisions",
        "agent-ui.run_queue",
    ] {
        assert!(vcx.debug_bounds(selector).is_some(), "{selector} draws");
    }
    let fallback = format!("agent-ui:{}:dock-opaque", dock_id(NS, "flame_graph"));
    assert!(
        vcx.debug_bounds(Box::leak(fallback.into_boxed_str())).is_some(),
        "the unknown surface's named fallback draws"
    );

    for method in [Method::HistoryPage, Method::DecisionList, Method::RunList, Method::GrantList] {
        assert!(!plugin.calls_to(method).is_empty(), "{method:?} was called on bind");
    }
    let window = vcx.window_handle().window_id();
    assert_eq!(
        plugin.calls_to(Method::RunList).len(),
        1,
        "all surfaces share one read; generation {}",
        live_for(window, NS).generation
    );
    let live = live_for(window, NS);
    assert_eq!(live.focus.as_deref(), Some("n-agent"));

    let transcript = views::transcript_panel(window, &dock_id(NS, "transcript")).unwrap();
    let view = vcx.update(|_, cx| transcript.read(cx).view().clone());
    assert_eq!(vcx.update(|_, cx| view.read(cx).model().len()), 4, "three history rows and the live message");
    assert_eq!(transcript_text(&view, 3, &mut vcx), "Reading the log…");

    let composer = views::composer_panel(window, &dock_id(NS, "composer")).unwrap();
    assert_eq!(vcx.update(|_, cx| composer.read(cx).uid().map(str::to_string)), Some("n-agent".into()));
    assert!(vcx.update(|_, cx| composer.read(cx).running()));
    let prompt = vcx.update(|_, cx| composer.read(cx).composer().clone());
    vcx.update(|window, cx| {
        prompt.update(cx, |c, cx| {
            c.set_text("Also run the tests", window, cx);
            c.submit(window, cx);
        })
    });
    vcx.run_until_parked();
    assert_eq!(plugin.submitted().len(), 1);
    assert_eq!(plugin.submitted()[0].text, "Also run the tests");
    assert!(vcx.update(|_, cx| composer.read(cx).status().unwrap_or_default().starts_with("Queued")));
    // Stop, then the escalation.
    vcx.update(|_, cx| composer.update(cx, |c, cx| c.cancel(cx)));
    vcx.run_until_parked();
    vcx.update(|_, cx| composer.update(cx, |c, cx| c.cancel(cx)));
    vcx.run_until_parked();
    let cancelled = plugin.cancelled();
    assert_eq!(cancelled.len(), 2);
    assert!(!cancelled[0].force && cancelled[1].force);

    let decisions = views::decisions_panel(window, &dock_id(NS, "decisions")).unwrap();
    assert_eq!(vcx.update(|_, cx| decisions.read(cx).state().len()), 1);
    vcx.update(|_, cx| decisions.update(cx, |d, cx| d.resolve("d-1", agent_ui::Verdict::Allow, cx)));
    vcx.run_until_parked();
    assert_eq!(plugin.resolved().len(), 1);

    let queue = views::run_queue_panel(window, &dock_id(NS, "run_queue")).unwrap();
    assert_eq!(vcx.update(|_, cx| queue.read(cx).state().runs.len()), 2);
    vcx.update(|_, cx| queue.update(cx, |q, cx| q.stop_row(0, cx)));
    vcx.run_until_parked();
    vcx.update(|_, cx| queue.update(cx, |q, cx| q.toggle_row(2, cx)));
    vcx.run_until_parked();
    assert_eq!(plugin.actions().len(), 1);
    assert_eq!(plugin.calls_to(Method::GrantSet).len(), 1);

    // The plugin's decision display drops the answered decision.
    shared.borrow_mut().displays.insert(
        agent_ui::DECISIONS_DISPLAY.into(),
        serde_json::to_value(plugin.decisions_event("n-agent")).unwrap(),
    );
    vcx.update(|window, _| window.refresh());
    redraw(&mut vcx);
    assert!(vcx.update(|_, cx| decisions.read(cx).state().is_empty()));

    // The window closes: its views and buffers go with it.
    assert!(cached_views_for(window) > 0);
    prune_window(window);
    assert_eq!(cached_views_for(window), 0);
}

/// Older pages come as the first entries come near; no button asks for them.
#[gpui_kit::test]
fn the_transcript_loads_older_entries_as_it_is_scrolled_up(cx: &mut TestAppContext) {
    init(cx);
    let plugin = Rc::new(FakeAgentPlugin::new(NS));
    for i in 0..120 {
        plugin.add_message("n", Role::User, &format!("m{i:03}"));
    }
    let host = host(&plugin);
    let shared: Rc<dyn ExtensionHost> = host.clone();
    let (panel, vcx) = cx.add_window_view(|_, cx| TranscriptPanel::new(shared, NS, cx));
    let view = vcx.update(|_, cx| panel.read(cx).view().clone());
    let settle = |vcx: &mut VisualTestContext| {
        for _ in 0..4 {
            redraw(vcx);
        }
        vcx.update(|_, cx| view.read(cx).model().len())
    };
    let scroll_to_first = |vcx: &mut VisualTestContext| {
        let first = ListOffset { item_ix: 0, offset_in_item: gpui_kit::px(0.0) };
        vcx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.list_state().scroll_to(first);
                cx.notify();
            })
        });
    };
    vcx.update(|_, cx| panel.update(cx, |p, cx| p.sync("n", &[], cx)));
    assert_eq!(settle(vcx), 50, "only the latest page while its end is read");

    // A page that does not arrive is said, and asked for again on request.
    host.down.set(true);
    scroll_to_first(vcx);
    assert_eq!(settle(vcx), 50);
    assert!(vcx.debug_bounds("agent-ui-load-again").is_some(), "a page failed");
    host.down.set(false);
    assert_eq!(settle(vcx), 50, "it does not keep asking");
    vcx.update(|_, cx| panel.update(cx, |p, cx| p.load_older(cx)));
    assert_eq!(settle(vcx), 100, "one page, not all of them");
    assert!(vcx.debug_bounds("agent-ui-load-again").is_none());
    assert_eq!(transcript_text(&view, 50, vcx), "m070");

    scroll_to_first(vcx);
    assert_eq!(settle(vcx), 120);
    assert_eq!(transcript_text(&view, 0, vcx), "m000");
    scroll_to_first(vcx);
    assert_eq!(settle(vcx), 120, "the start is loaded");
    assert_eq!(plugin.calls_to(Method::HistoryPage).len(), 3);
}

#[gpui_kit::test]
fn ten_thousand_deltas_reach_the_transcript_view_byte_exact(cx: &mut TestAppContext) {
    let plugin = Rc::new(FakeAgentPlugin::new(NS));
    plugin.add_message("n-agent", Role::User, "go");
    let mut text = String::new();
    let mut i = 0u64;
    while text.len() < 260_000 {
        i += 1;
        text.push_str(&format!("{i:06}·é→ "));
    }
    let frames = FakeAgentPlugin::text_frames(&text, 20);
    let frames: Vec<(String, J)> = frames.into_iter().take(10_000).collect();
    assert_eq!(frames.len(), 10_000);
    let want: String = frames
        .iter()
        .map(|(_, v)| match serde_json::from_value(v.clone()).unwrap() {
            agent_ui::TranscriptDelta::Text(t) => t,
            _ => unreachable!(),
        })
        .collect();

    let shared = Rc::new(RefCell::new(node("n-agent", "computing")));
    let mut vcx = mount_all(cx, &plugin, shared.clone());
    // The node's live list grows as the stream does; the window redraws
    // (at most 30 Hz in the shell) and each build applies what is new.
    for end in (0..=frames.len()).step_by(400).chain([frames.len()]) {
        shared.borrow_mut().streams = frames[..end].to_vec();
        vcx.update(|window, _| window.refresh());
        redraw(&mut vcx);
    }
    let window = vcx.window_handle().window_id();
    let transcript = views::transcript_panel(window, &dock_id(NS, "transcript")).unwrap();
    let view = vcx.update(|_, cx| transcript.read(cx).view().clone());
    assert_eq!(vcx.update(|_, cx| view.read(cx).model().len()), 2);
    assert_eq!(transcript_text(&view, 1, &mut vcx), want, "byte-exact in the view");
}

#[gpui_kit::test]
fn a_one_mebibyte_result_expands_through_bounded_chunks_in_the_view(cx: &mut TestAppContext) {
    init(cx);
    let plugin = Rc::new(FakeAgentPlugin::new(NS));
    let mut big = String::new();
    let mut i = 0u64;
    while big.len() < (1 << 20) {
        i += 1;
        big.push_str(&format!("line {i:07}\n"));
    }
    big.truncate(1 << 20);
    plugin.add_tool_call("n", "c1", "dump", "{}");
    let result = plugin.add_tool_result("n", "c1", "dump", &big, false);
    assert!(matches!(&result.body, EntryBody::ToolResult { content: Content::Blob(_), .. }));
    let host: Rc<dyn ExtensionHost> = host(&plugin);
    let (panel, vcx) = cx.add_window_view(|_, cx| TranscriptPanel::new(host, NS, cx));
    vcx.update(|_, cx| panel.update(cx, |p, cx| p.sync("n", &[], cx)));
    vcx.run_until_parked();
    let page = plugin.calls_to(Method::HistoryPage);
    assert!(page[0].bytes < 3 * PREVIEW_BYTES, "history.page moved {} bytes", page[0].bytes);
    assert!(plugin.calls_to(Method::BlobGet).is_empty());

    let view = vcx.update(|_, cx| panel.read(cx).view().clone());
    let id = vcx.update(|_, cx| view.read(cx).model().get(0).unwrap().id);
    // Expand, then "Load more" until complete: each asks the panel for one
    // chunk, which it answers with one blob.get.
    for _ in 0..8 {
        vcx.update(|_, cx| view.update(cx, |v, cx| v.set_folded(id, false, cx).unwrap()));
        vcx.run_until_parked();
        let done = vcx.update(|_, cx| match &view.read(cx).model().get(0).unwrap().kind {
            EntryKind::ToolCall { output: Some(o), .. } => o.is_complete(),
            _ => false,
        });
        if done {
            break;
        }
    }
    let gets = plugin.calls_to(Method::BlobGet);
    assert_eq!(gets.len(), 4, "1 MiB in four 256 KiB chunks");
    assert!(gets.iter().all(|c| c.params["len"].as_u64().unwrap() <= MAX_BLOB_CHUNK));
    let loaded = vcx.update(|_, cx| match &view.read(cx).model().get(0).unwrap().kind {
        EntryKind::ToolCall { output: Some(o), .. } => o.loaded().to_vec(),
        _ => Vec::new(),
    });
    assert_eq!(loaded, big.as_bytes(), "byte-exact");
    assert_eq!(vcx.update(|_, cx| panel.read(cx).binding().unwrap().cache.fetches), 4);
    vcx.update(|window, cx| window.draw(cx).clear(cx));
}

#[gpui_kit::test]
fn an_unknown_surface_dock_is_the_named_fallback(cx: &mut TestAppContext) {
    let dock = AgentUiDock::unknown(dock_id(NS, "flame_graph"), NS, "flame_graph");
    assert_eq!(dock.surface(), None);
    assert_eq!(dock.title(), "flame_graph (fallback)");
    let native = AgentUiDock::native(dock_id(NS, "decisions"), NS, Surface::Decisions);
    assert!(native.default_open());
    let plugin = Rc::new(FakeAgentPlugin::fixture(NS));
    let host: Rc<dyn ExtensionHost> = host(&plugin);
    let mut vcx = mount(cx, move |window, cx| {
        let ctx = DockCtx::new(dock.id().to_string(), host.clone());
        dock.build(&ctx, window, cx)
    });
    redraw(&mut vcx);
    assert!(vcx.debug_bounds("agent-ui:agent-ui/fakeagent/flame_graph:dock-opaque").is_some());
    assert!(plugin.calls().is_empty(), "a fallback calls nothing");
}

#[gpui_kit::test]
fn the_agent_body_draws_from_its_node_and_feeds_the_live_buffer(cx: &mut TestAppContext) {
    let plugin = Rc::new(FakeAgentPlugin::fixture(NS));
    let renderer = AgentBodyRenderer::new("agent", NS);
    let h = host(&plugin);
    let host: Rc<dyn ExtensionHost> = h.clone();
    let mut vcx = mount(cx, move |window, cx| {
        let ctx = BodyCtx::new(node("n-review", "ok"), BodyPlace::Canvas { zoom: 1.0 }, host.clone());
        renderer.build(&ctx, window, cx)
    });
    redraw(&mut vcx);
    let bounds = vcx.debug_bounds("agent-ui.body").expect("the body draws");
    assert!(bounds.size.width > gpui_kit::px(0.0));
    // The body shares the window's run-list read for its model/context line.
    assert_eq!(plugin.calls_to(Method::RunList).len(), 1);
    assert_eq!(plugin.calls().len(), 1);
    let window = vcx.window_handle().window_id();
    assert_eq!(live_for(window, NS).nodes["n-review"].state, "ok");
    assert_eq!(live_for(window, NS).name_of("n-review"), "Coder", "docks call it by its title");
    assert!(h.status.borrow().is_empty());
}

#[gpui_kit::test]
fn a_question_draws_a_typed_card_keeps_its_draft_across_refresh_and_refuses_bad_answers(
    cx: &mut TestAppContext,
) {
    let plugin = Rc::new(FakeAgentPlugin::new(NS));
    plugin.add_question("q-1", "n-agent", "Which branch?", &["main", "release"]);
    let shared = Rc::new(RefCell::new(node("n-agent", "computing")));
    let mut vcx = mount_all(cx, &plugin, shared);
    redraw(&mut vcx);
    let window = vcx.window_handle().window_id();
    let panel = views::decisions_panel(window, &dock_id(NS, "decisions")).unwrap();
    assert_eq!(vcx.update(|_, cx| panel.read(cx).state().len()), 1);
    assert!(plugin.typed_answers_seen());
    assert!(vcx.debug_bounds("agent-ui.question-q-1").is_some());
    let draft = vcx.update(|_, cx| panel.read(cx).draft("q-1")).expect("draft field created");
    vcx.update(|window, cx| draft.update(cx, |s, cx| s.set_value("release", window, cx)));
    // A poll/refresh while it is pending keeps what was typed.
    vcx.update(|_, cx| panel.update(cx, |p, cx| p.refresh(cx)));
    vcx.run_until_parked();
    redraw(&mut vcx);
    assert_eq!(vcx.update(|_, cx| draft.read(cx).value().to_string()), "release");

    // Blank text is not an answer; the field stays and says why.
    vcx.update(|window, cx| draft.update(cx, |s, cx| s.set_value("  \n ", window, cx)));
    vcx.update(|_, cx| panel.update(cx, |p, cx| p.submit_answer("q-1", cx)));
    vcx.run_until_parked();
    assert!(vcx.update(|_, cx| panel.read(cx).answer_error("q-1").is_some()));
    assert!(plugin.answered().is_empty());
    assert_eq!(vcx.update(|_, cx| draft.read(cx).value().to_string()), "  \n ");

    // Over-limit text is refused, never cut, and stays in the field.
    let long = "x".repeat(agent_ui::MAX_ANSWER_TEXT + 1);
    vcx.update(|window, cx| draft.update(cx, |s, cx| s.set_value(long.clone(), window, cx)));
    vcx.update(|_, cx| panel.update(cx, |p, cx| p.submit_answer("q-1", cx)));
    vcx.run_until_parked();
    let error =
        vcx.update(|_, cx| panel.read(cx).answer_error("q-1").map(str::to_string)).unwrap_or_default();
    assert!(error.contains(&agent_ui::MAX_ANSWER_TEXT.to_string()), "{error}");
    assert!(plugin.answered().is_empty());
    assert_eq!(vcx.update(|_, cx| draft.read(cx).value().to_string()), long);

    // A real answer goes through decision.answer and shows as answered.
    vcx.update(|window, cx| draft.update(cx, |s, cx| s.set_value("release", window, cx)));
    vcx.update(|_, cx| panel.update(cx, |p, cx| p.submit_answer("q-1", cx)));
    vcx.run_until_parked();
    assert_eq!(
        plugin.answered(),
        vec![("q-1".to_string(), weave_contracts::agent_ui::DecisionAnswer::Text { text: "release".into() })]
    );
    assert!(vcx.update(|_, cx| panel.read(cx).state().answered.contains_key("q-1")));

    // A choice button goes straight to a text answer.
    plugin.add_question("q-2", "n-agent", "Pick one", &["one", "two"]);
    vcx.executor().advance_clock(std::time::Duration::from_millis(1100));
    vcx.run_until_parked();
    redraw(&mut vcx);
    vcx.update(|_, cx| panel.update(cx, |p, cx| p.choose("q-2", "two", cx)));
    vcx.run_until_parked();
    assert_eq!(
        plugin.answered().last(),
        Some(&("q-2".to_string(), weave_contracts::agent_ui::DecisionAnswer::Text { text: "two".into() }))
    );
}

#[gpui_kit::test]
fn answering_two_questions_keeps_both_guards_and_a_double_click_sends_once(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Condvar, Mutex};
    use weave_view::AsyncRpc;

    struct QuestionsHost {
        decisions: Vec<J>,
        calls: Arc<Mutex<Vec<(String, J)>>>,
        started: Arc<(Mutex<usize>, Condvar)>,
        release: Arc<(Mutex<bool>, Condvar)>,
        cancelled: Arc<Mutex<Vec<String>>>,
        finished: Arc<Mutex<Vec<String>>>,
    }

    impl ExtensionHost for QuestionsHost {
        fn set_param(&self, _uid: &str, _name: &str, _value: J, _cx: &mut App) {}
        fn press_action(&self, _uid: &str, _name: &str, _cx: &mut App) {}
        fn call_control(&self, _method: &str, _params: J, _cx: &mut App) -> Result<J, ViewError> {
            panic!("the decisions panel uses plugin_rpc when it is available");
        }
        fn plugin_rpc(&self, _prefix: &str) -> Option<AsyncRpc> {
            let decisions = self.decisions.clone();
            let calls = self.calls.clone();
            let started = self.started.clone();
            let release = self.release.clone();
            let cancelled = self.cancelled.clone();
            let finished = self.finished.clone();
            Some(Arc::new(move |method, params, flag| {
                if method.ends_with(".decision.list") {
                    return Ok(json!({"decisions": decisions.clone()}));
                }
                if method.ends_with(".decision.answer") {
                    let id = params["id"].as_str().unwrap_or_default().to_string();
                    calls.lock().unwrap().push((id.clone(), params.clone()));
                    {
                        let (lock, wake) = &*started;
                        *lock.lock().unwrap() += 1;
                        wake.notify_all();
                    }
                    {
                        let (lock, wake) = &*release;
                        let mut go = lock.lock().unwrap();
                        while !*go {
                            go = wake.wait(go).unwrap();
                        }
                    }
                    if flag.load(Ordering::Acquire) {
                        cancelled.lock().unwrap().push(id);
                        return Err(ViewError::new(-32800, "cancelled"));
                    }
                    finished.lock().unwrap().push(id);
                    return Ok(json!({}));
                }
                Ok(json!({}))
            }))
        }
        fn set_status(&self, _message: Option<String>, _cx: &mut App) {}
    }

    let fixture = FakeAgentPlugin::new(NS);
    let q1 = fixture.add_question("q-1", "n-agent", "First?", &["one", "two"]);
    let q2 = fixture.add_question("q-2", "n-agent", "Second?", &["three", "four"]);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let started = Arc::new((Mutex::new(0usize), Condvar::new()));
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let cancelled = Arc::new(Mutex::new(Vec::new()));
    let finished = Arc::new(Mutex::new(Vec::new()));
    let host: Rc<dyn ExtensionHost> = Rc::new(QuestionsHost {
        decisions: vec![json!(q1), json!(q2)],
        calls: calls.clone(),
        started: started.clone(),
        release: release.clone(),
        cancelled: cancelled.clone(),
        finished: finished.clone(),
    });
    let registry = registry();
    let mut vcx = mount(cx, move |window, cx| {
        let id = dock_id(NS, "decisions");
        let dock = registry.dock_arc(&id).expect("the decisions dock");
        let ctx = DockCtx::new(id.clone(), host.clone());
        gpui_kit::div().size_full().child(dock.build(&ctx, window, cx)).into_any_element()
    });
    redraw(&mut vcx);
    let window = vcx.window_handle().window_id();
    let panel = views::decisions_panel(window, &dock_id(NS, "decisions")).expect("decisions panel");
    let wait_state = |vcx: &mut VisualTestContext, want: usize, what: &str| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            redraw(vcx);
            if vcx.update(|_, cx| panel.read(cx).state().len()) == want {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "{what}");
            vcx.executor().advance_clock(std::time::Duration::from_millis(20));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    wait_state(&mut vcx, 2, "both questions listed");
    let wait_started = |want: usize| {
        let (lock, wake) = &*started;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut count = lock.lock().unwrap();
        while *count < want {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!left.is_zero(), "only {count} answers started");
            let (next, _) = wake.wait_timeout(count, left).unwrap();
            count = next;
        }
    };

    vcx.update(|_, cx| panel.update(cx, |p, cx| p.choose("q-1", "one", cx)));
    wait_started(1);
    assert_eq!(calls.lock().unwrap().len(), 1);
    // A second click on the same question while its answer is on its way
    // does not send again.
    vcx.update(|_, cx| panel.update(cx, |p, cx| p.choose("q-1", "one", cx)));
    assert_eq!(calls.lock().unwrap().len(), 1, "a double click sends one answer");

    // Answering another question does not drop the first question's guard.
    vcx.update(|_, cx| panel.update(cx, |p, cx| p.choose("q-2", "three", cx)));
    wait_started(2);
    assert_eq!(
        calls.lock().unwrap().iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(),
        vec!["q-1".to_string(), "q-2".to_string()]
    );
    {
        let (lock, wake) = &*release;
        *lock.lock().unwrap() = true;
        wake.notify_all();
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    loop {
        redraw(&mut vcx);
        let answered = vcx.update(|_, cx| panel.read(cx).state().answered.len());
        if answered == 2 {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "both answers answered: {answered}");
        vcx.executor().advance_clock(std::time::Duration::from_millis(20));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(cancelled.lock().unwrap().is_empty(), "neither answer call was cancelled");
    assert_eq!(finished.lock().unwrap().len(), 2, "both calls reached the plugin");
}

#[gpui_kit::test]
fn a_question_removed_by_its_display_drops_its_draft_and_error(cx: &mut TestAppContext) {
    let plugin = Rc::new(FakeAgentPlugin::new(NS));
    plugin.add_question("q-draft", "n-agent", "Which branch?", &["main"]);
    let shared = Rc::new(RefCell::new(node("n-agent", "computing")));
    shared.borrow_mut().displays.insert(
        agent_ui::DECISIONS_DISPLAY.into(),
        serde_json::to_value(plugin.decisions_event("n-agent")).unwrap(),
    );
    let mut vcx = mount_all(cx, &plugin, shared.clone());
    redraw(&mut vcx);
    let window = vcx.window_handle().window_id();
    let panel = views::decisions_panel(window, &dock_id(NS, "decisions")).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while vcx.update(|_, cx| panel.read(cx).draft("q-draft").is_none()) {
        assert!(std::time::Instant::now() < deadline, "the question card never drew its draft");
        redraw(&mut vcx);
    }
    vcx.update(|_, cx| panel.update(cx, |p, cx| p.submit_answer("q-draft", cx)));
    assert!(vcx.update(|_, cx| panel.read(cx).answer_error("q-draft").is_some()));

    // The node's decisions display removes it without a refresh.
    shared.borrow_mut().displays.insert(
        agent_ui::DECISIONS_DISPLAY.into(),
        serde_json::to_value(weave_contracts::agent_ui::DecisionsEvent {
            uid: "n-agent".into(),
            pending: Vec::new(),
        })
        .unwrap(),
    );
    vcx.update(|window, _| window.refresh());
    redraw(&mut vcx);
    assert!(vcx.update(|_, cx| panel.read(cx).state().is_empty()));
    assert!(vcx.update(|_, cx| panel.read(cx).draft("q-draft")).is_none(), "its draft is gone");
    assert!(
        vcx.update(|_, cx| panel.read(cx).answer_error("q-draft").map(str::to_string)).is_none(),
        "its error is gone"
    );
}

/// A gate is no agent: it has no body to feed the live buffer, and its
/// question must reach the panel all the same.
#[gpui_kit::test]
fn a_decision_no_agent_node_shows_reaches_the_panel(cx: &mut TestAppContext) {
    let asked = FakeAgentPlugin::fixture(NS).decisions_event("n-agent").pending.remove(0);
    let plugin = Rc::new(FakeAgentPlugin::new(NS));
    let mut vcx = mount_all(cx, &plugin, Rc::new(RefCell::new(node("n-agent", "ok"))));
    redraw(&mut vcx);
    let window = vcx.window_handle().window_id();
    let panel = views::decisions_panel(window, &dock_id(NS, "decisions")).unwrap();
    assert_eq!(vcx.update(|_, cx| panel.read(cx).state().len()), 0);
    plugin.add_decision(asked);
    vcx.executor().advance_clock(std::time::Duration::from_millis(1100));
    vcx.run_until_parked();
    assert_eq!(vcx.update(|_, cx| panel.read(cx).state().len()), 1);
}

#[gpui_kit::test]
fn async_plugin_rpc_does_not_block_render_and_cancels_on_drop(cx: &mut TestAppContext) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct BlockingHost {
        started: Arc<AtomicBool>,
        cancelled: Arc<AtomicBool>,
    }

    impl ExtensionHost for BlockingHost {
        fn set_param(&self, _uid: &str, _name: &str, _value: J, _cx: &mut App) {}
        fn press_action(&self, _uid: &str, _name: &str, _cx: &mut App) {}
        fn call_control(&self, _method: &str, _params: J, _cx: &mut App) -> Result<J, ViewError> {
            panic!("render path must not invoke synchronous call_control when plugin_rpc is available");
        }
        fn plugin_rpc(&self, _prefix: &str) -> Option<weave_view::AsyncRpc> {
            let started = Arc::clone(&self.started);
            let cancelled = Arc::clone(&self.cancelled);
            Some(Arc::new(move |_method, _params, flag| {
                started.store(true, Ordering::Release);
                while !flag.load(Ordering::Acquire) {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                cancelled.store(true, Ordering::Release);
                Err(ViewError::new(-32800, "cancelled"))
            }))
        }
        fn set_status(&self, _message: Option<String>, _cx: &mut App) {}
    }

    let started = Arc::new(AtomicBool::new(false));
    let cancelled = Arc::new(AtomicBool::new(false));
    let host: Rc<dyn ExtensionHost> =
        Rc::new(BlockingHost { started: Arc::clone(&started), cancelled: Arc::clone(&cancelled) });

    let shared = Rc::new(RefCell::new(node("n-slow", "computing")));
    let registry = registry();
    let mut vcx = mount(cx, move |window, cx| {
        let mut root = gpui_kit::div().size_full();
        let n = shared.borrow().clone();
        if let Some(body) = registry.body_renderer(&n.kind) {
            let ctx = BodyCtx::new(n.clone(), BodyPlace::Canvas { zoom: 1.0 }, Rc::clone(&host));
            root = root.child(body.build(&ctx, window, cx));
        }
        let id = dock_id(NS, "decisions");
        if let Some(dock) = registry.dock_extension(&id) {
            let ctx = DockCtx::new(id, Rc::clone(&host));
            root = root.child(dock.build(&ctx, window, cx));
        }
        root.into_any_element()
    });
    let window = vcx.window_handle().window_id();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !started.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(started.load(Ordering::Acquire), "background plugin_rpc should have started");
    assert!(!cancelled.load(Ordering::Acquire), "call should stay live while window is open");

    // Closing/pruning the window drops the panel and its CallGuard -> cancels rpc.
    prune_window(window);
    vcx.update(|window, _| window.remove_window());
    drop(vcx);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !cancelled.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(cancelled.load(Ordering::Acquire), "dropping panel must cancel in-flight plugin_rpc");
}

#[gpui_kit::test]
fn composer_submit_without_run_or_queue_triggers_node(cx: &mut TestAppContext) {
    struct TriggerHost {
        triggers: Rc<RefCell<Vec<(String, J)>>>,
    }

    impl ExtensionHost for TriggerHost {
        fn set_param(&self, _uid: &str, _name: &str, _value: J, _cx: &mut App) {}
        fn press_action(&self, _uid: &str, _name: &str, _cx: &mut App) {}
        fn call_control(&self, method: &str, params: J, _cx: &mut App) -> Result<J, ViewError> {
            if method == format!("{NS}.prompt.submit") {
                return Ok(json!({}));
            }
            if method == "graph.start" {
                self.triggers.borrow_mut().push((method.to_string(), params));
                return Ok(json!({}));
            }
            Ok(json!({}))
        }
        fn set_status(&self, _message: Option<String>, _cx: &mut App) {}
    }

    init(cx);
    let triggers = Rc::new(RefCell::new(Vec::new()));
    let host: Rc<dyn ExtensionHost> = Rc::new(TriggerHost { triggers: Rc::clone(&triggers) });
    let (panel, vcx) = cx.add_window_view(|window, cx| views::ComposerPanel::new(host, NS, window, cx));
    vcx.update(|_, cx| panel.update(cx, |p, cx| p.sync(Some("n-fresh"), false, cx)));
    let prompt = vcx.update(|_, cx| panel.read(cx).composer().clone());
    vcx.update(|window, cx| {
        prompt.update(cx, |c, cx| {
            c.set_text("Start fresh", window, cx);
            c.submit(window, cx);
        });
    });
    vcx.run_until_parked();
    let recorded = triggers.borrow();
    assert_eq!(recorded.len(), 1, "expected one start for a fresh run: {recorded:?}");
    assert_eq!(recorded[0].0, "graph.start");
    assert_eq!(recorded[0].1, json!({ "run": ["n-fresh"] }));
}

/// A plugin only knows nodes that have called it: the first message to an
/// agent that never ran runs it once, then goes out again.
#[gpui_kit::test]
fn the_first_prompt_to_an_unknown_agent_introduces_it_and_is_sent_again(cx: &mut TestAppContext) {
    struct ShyHost {
        calls: Rc<RefCell<Vec<String>>>,
        knows_after: usize,
    }

    impl ExtensionHost for ShyHost {
        fn set_param(&self, _uid: &str, _name: &str, _value: J, _cx: &mut App) {}
        fn press_action(&self, _uid: &str, _name: &str, _cx: &mut App) {}
        fn call_control(&self, method: &str, _params: J, _cx: &mut App) -> Result<J, ViewError> {
            self.calls.borrow_mut().push(method.to_string());
            let sent = self.calls.borrow().iter().filter(|m| m.ends_with("prompt.submit")).count();
            if method.ends_with("prompt.submit") && sent <= self.knows_after {
                return Err(ViewError { code: -32020, message: "no such node".into() });
            }
            Ok(json!({ "queued": "next" }))
        }
        fn set_status(&self, _message: Option<String>, _cx: &mut App) {}
    }

    init(cx);
    for (knows_after, sends) in [(2, 3), (1000, 41)] {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let host: Rc<dyn ExtensionHost> = Rc::new(ShyHost { calls: Rc::clone(&calls), knows_after });
        let (panel, vcx) = cx.add_window_view(|window, cx| views::ComposerPanel::new(host, NS, window, cx));
        vcx.update(|_, cx| panel.update(cx, |p, cx| p.sync(Some("n1"), false, cx)));
        let prompt = vcx.update(|_, cx| panel.read(cx).composer().clone());
        vcx.update(|window, cx| {
            prompt.update(cx, |c, cx| {
                c.set_text("Hello", window, cx);
                c.submit(window, cx);
            });
        });
        for _ in 0..45 {
            vcx.run_until_parked();
            vcx.executor().advance_clock(std::time::Duration::from_millis(200));
        }
        vcx.run_until_parked();
        let calls = calls.borrow();
        assert_eq!(calls.iter().filter(|m| m.ends_with("prompt.submit")).count(), sends, "{calls:?}");
        assert_eq!(calls.iter().filter(|m| *m == "graph.start").count(), 1, "{calls:?}");
        let status = vcx.update(|_, cx| panel.read(cx).status().unwrap_or_default().to_string());
        assert_eq!(status.contains("no such node"), knows_after > 9, "{status}");
    }
}

/// Two agents and a note, as the window's graph.
fn team(states: [&str; 2], frames: [Vec<(String, J)>; 2]) -> GraphModel {
    let mut graph = GraphModel::new();
    for ((uid, title), (state, frames)) in
        [("n-1", "Writer"), ("n-2", "Checker")].into_iter().zip(states.into_iter().zip(frames))
    {
        let mut node = NodeView::from_json(&json!({
            "uid": uid, "kind": "agent", "title": title, "state": state,
            "outputs": [{"name": agent_ui::TRANSCRIPT_PORT, "type": "any"}],
        }));
        node.streams = frames;
        graph.nodes.insert(uid.into(), node);
    }
    graph
        .nodes
        .insert("n-3".into(), NodeView::from_json(&json!({"uid": "n-3", "kind": "note", "title": "Note"})));
    graph
}

/// The docks alone over a graph: no agent is on screen.
fn mount_docks(
    cx: &mut TestAppContext,
    plugin: &Rc<FakeAgentPlugin>,
    shown: Rc<RefCell<(GraphModel, BTreeSet<String>)>>,
) -> VisualTestContext {
    mount_docks_with_host(cx, shown, host(plugin))
}

fn mount_docks_with_host(
    cx: &mut TestAppContext,
    shown: Rc<RefCell<(GraphModel, BTreeSet<String>)>>,
    host: Rc<dyn ExtensionHost>,
) -> VisualTestContext {
    let registry = registry();
    mount(cx, move |window, cx| {
        let (graph, selected) = &*shown.borrow();
        registry.notify_graph_shown(window.window_handle().window_id(), graph, selected);
        let mut column = gpui_kit::div().flex().flex_col().size_full();
        for surface in ["transcript", "composer"] {
            let id = dock_id(NS, surface);
            let ctx = DockCtx::new(id.clone(), host.clone());
            let dock = registry.dock_arc(&id).unwrap().build(&ctx, window, cx);
            column = column.child(gpui_kit::div().h(gpui_kit::px(200.0)).child(dock));
        }
        column.into_any_element()
    })
}

/// The agents the Transcript and the Prompt show after a redraw.
fn shown_agents(vcx: &mut VisualTestContext) -> (String, String) {
    vcx.update(|window, _| window.refresh());
    redraw(vcx);
    let window = vcx.window_handle().window_id();
    let transcript = views::transcript_panel(window, &dock_id(NS, "transcript")).unwrap();
    let composer = views::composer_panel(window, &dock_id(NS, "composer")).unwrap();
    vcx.update(|_, cx| {
        (
            transcript.read(cx).binding().map(|b| b.uid.clone()).unwrap_or_default(),
            composer.read(cx).uid().unwrap_or_default().to_string(),
        )
    })
}

fn both(uid: &str) -> (String, String) {
    (uid.into(), uid.into())
}

#[gpui_kit::test]
fn the_panes_follow_the_agent_that_is_chosen(cx: &mut TestAppContext) {
    let plugin = Rc::new(FakeAgentPlugin::fixture(NS));
    let frames = |text: &str| FakeAgentPlugin::text_frames(text, 4);
    let shown = Rc::new(RefCell::new((team(["idle", "idle"], [vec![], vec![]]), BTreeSet::new())));
    let mut vcx = mount_docks(cx, &plugin, shown.clone());
    let select = |uids: &[&str]| shown.borrow_mut().1 = uids.iter().map(|u| u.to_string()).collect();
    let work = |states, frames| shown.borrow_mut().0 = team(states, frames);

    // Nothing chosen: the first by name, then the one that starts to work.
    assert_eq!(shown_agents(&mut vcx), both("n-2"));
    assert!(vcx.debug_bounds("agent-ui.transcript.agents").is_some(), "two agents make a list");
    work(["computing", "idle"], [frames("On it."), vec![]]);
    assert_eq!(shown_agents(&mut vcx), both("n-1"), "an agent off screen is followed too");
    // A second agent at work does not take the panes from the first.
    work(["computing", "computing"], [frames("On it."), frames("Me too.")]);
    assert_eq!(shown_agents(&mut vcx), both("n-1"));

    // One selected agent is shown; a note, or several agents, change nothing.
    select(&["n-2"]);
    assert_eq!(shown_agents(&mut vcx), both("n-2"));
    select(&["n-3"]);
    assert_eq!(shown_agents(&mut vcx), both("n-2"));
    select(&["n-1", "n-2"]);
    assert_eq!(shown_agents(&mut vcx), both("n-2"));

    // A pin holds against the selection, a pick in the list does not mind it.
    let window = vcx.window_handle().window_id();
    views::update_live(window, NS, |live| live.set_pinned(true));
    select(&["n-1"]);
    assert_eq!(shown_agents(&mut vcx), both("n-2"));
    views::update_live(window, NS, |live| live.pick("n-1"));
    assert_eq!(shown_agents(&mut vcx), both("n-1"));

    // The shown agent is deleted: the pin goes with it.
    shown.borrow_mut().0.nodes.remove("n-1");
    assert_eq!(shown_agents(&mut vcx), both("n-2"));
    assert!(!live_for(window, NS).choice().pinned);
    assert!(vcx.debug_bounds("agent-ui.transcript.agents").is_none(), "one agent needs no list");
}

#[gpui_kit::test]
fn a_message_being_written_stays_with_its_agent(cx: &mut TestAppContext) {
    let plugin = Rc::new(FakeAgentPlugin::fixture(NS));
    let shown = Rc::new(RefCell::new((
        team(["idle", "idle"], [vec![], vec![]]),
        BTreeSet::from(["n-1".to_string()]),
    )));
    let mut vcx = mount_docks(cx, &plugin, shown.clone());
    assert_eq!(shown_agents(&mut vcx), both("n-1"));
    let window = vcx.window_handle().window_id();
    let panel = views::composer_panel(window, &dock_id(NS, "composer")).unwrap();
    let prompt = vcx.update(|_, cx| panel.read(cx).composer().clone());
    let write = |vcx: &mut VisualTestContext, text: &str| {
        vcx.update(|window, cx| prompt.update(cx, |c, cx| c.set_text(text, window, cx)));
    };
    write(&mut vcx, "Shorten the second part");
    shown.borrow_mut().1 = BTreeSet::from(["n-2".to_string()]);
    assert_eq!(shown_agents(&mut vcx), ("n-2".into(), "n-1".into()), "only the transcript moves");
    write(&mut vcx, "");
    assert_eq!(shown_agents(&mut vcx), both("n-2"), "and the prompt once it is empty");
    // Picked in a list, it moves with its text.
    write(&mut vcx, "Shorten the second part");
    views::update_live(window, NS, |live| live.pick("n-1"));
    assert_eq!(shown_agents(&mut vcx), both("n-1"));
}

/// Bytes that begin as a PNG of 640 × 480 does, *len* of them.
fn png(len: usize) -> Vec<u8> {
    let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13];
    bytes.extend(b"IHDR");
    bytes.extend([0, 0, 2, 128, 0, 0, 1, 224, 8, 6, 0, 0, 0, 0, 0, 0, 0]);
    bytes.extend((bytes.len()..len).map(|n| (n % 251) as u8));
    bytes
}

#[gpui_kit::test]
fn a_picture_loads_in_pieces_once_it_is_shown(cx: &mut TestAppContext) {
    init(cx);
    let plugin = Rc::new(FakeAgentPlugin::new(NS));
    let picture = plugin.picture("plot.png", &png(600_000));
    let gone = agent_ui::Picture { blob: agent_ui::BlobHash::from_bytes([7; 32]), ..picture.clone() };
    let text = |text: &str| EntryBody::Message { content: Content::inline(text), citations: vec![] };
    plugin.add_shown("n", Role::User, text(""), vec![picture.clone(), gone]);
    plugin.add_tool_call("n", "c1", "view_file", "{}");
    let result = EntryBody::ToolResult {
        call: "c1".into(),
        tool: "view_file".into(),
        is_error: false,
        content: Content::inline("plot.png"),
    };
    plugin.add_shown("n", Role::Tool, result, vec![picture.clone()]);
    let host: Rc<dyn ExtensionHost> = host(&plugin);
    let (panel, vcx) = cx.add_window_view(|_, cx| TranscriptPanel::new(host, NS, cx));
    vcx.update(|_, cx| panel.update(cx, |p, cx| p.sync("n", &[], cx)));
    redraw(vcx);
    redraw(vcx);
    let view = vcx.update(|_, cx| panel.read(cx).view().clone());
    vcx.update(|_, cx| {
        let view = view.read(cx);
        let shown: Vec<usize> = view.model().iter().map(|e| e.pictures.len()).collect();
        assert_eq!(shown, [2, 1], "the result's picture is under its call");
        assert!(!view.model().get(0).unwrap().streaming, "a picture alone is a whole message");
        assert!(view.has_picture(picture.blob.as_str()));
    });
    let gets = plugin.calls_to(Method::BlobGet);
    let of = |hash: &str| gets.iter().filter(|c| c.params["hash"] == hash).count();
    assert_eq!(of(picture.blob.as_str()), 3, "600 kB in pieces, once for all its cards");
    assert_eq!(gets.len(), 4, "and one try for the picture that is gone");
}

#[gpui_kit::test]
fn attached_files_go_with_the_prompt(cx: &mut TestAppContext) {
    let plugin = Rc::new(FakeAgentPlugin::fixture(NS));
    let shown = Rc::new(RefCell::new((
        team(["idle", "idle"], [vec![], vec![]]),
        BTreeSet::from(["n-1".to_string()]),
    )));
    let mut vcx = mount_docks(cx, &plugin, shown.clone());
    let window = vcx.window_handle().window_id();
    let panel = views::composer_panel(window, &dock_id(NS, "composer")).unwrap();
    let prompt = vcx.update(|_, cx| panel.read(cx).composer().clone());
    let folder = std::env::temp_dir().join(format!("weave-agent-ui-files-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let file = |name: &str, bytes: &[u8]| {
        let path = folder.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    };
    let picture = png(300_000);
    let paths = vec![
        file("plot.dat", &picture),
        file("short.txt", b"short"),
        file("long.txt", &[b'x'; 5000]),
        file("tool.exe", &[0, 1, 2]),
    ];
    vcx.update(|_, cx| panel.update(cx, |p, cx| p.attach_files(paths, cx)));
    vcx.run_until_parked();
    let status = |vcx: &mut VisualTestContext| {
        vcx.update(|_, cx| panel.read(cx).status().unwrap_or_default().to_string())
    };
    assert!(status(&mut vcx).contains("tool.exe is neither"), "{}", status(&mut vcx));
    // A prompt with files stays with its agent as a written one does.
    shown.borrow_mut().1 = BTreeSet::from(["n-2".to_string()]);
    assert_eq!(shown_agents(&mut vcx), ("n-2".into(), "n-1".into()));

    vcx.update(|window, cx| prompt.update(cx, |c, cx| c.submit(window, cx)));
    vcx.run_until_parked();
    let sent = plugin.submitted().pop().expect("the prompt");
    assert_eq!((sent.uid.as_str(), sent.text.as_str()), ("n-1", ""));
    let names: Vec<_> = sent.attachments.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["plot.dat", "short.txt", "long.txt"]);
    let blob = |ix: usize| match &sent.attachments[ix].content {
        Content::Blob(blob) => (blob.mime.clone(), plugin.blob(&blob.blob).expect("held")),
        other => panic!("{other:?}"),
    };
    assert_eq!(blob(0), ("image/png".into(), picture), "a picture by its bytes, not its name");
    assert_eq!(sent.attachments[1].content, Content::inline("short"));
    assert_eq!(blob(2), ("text/plain".into(), vec![b'x'; 5000]));
    assert_eq!(plugin.calls_to(Method::BlobPut).len(), 3);
    assert!(vcx.update(|_, cx| prompt.read(cx).model().attachments().is_empty()));
    std::fs::remove_dir_all(&folder).unwrap();
}

#[gpui_kit::test]
fn prompt_options_context_and_body_use_the_shared_run_row(cx: &mut TestAppContext) {
    let plugin = Rc::new(FakeAgentPlugin::fixture(NS));
    let shared = Rc::new(RefCell::new(node("n-agent", "computing")));
    let mut vcx = mount_all(cx, &plugin, shared);
    redraw(&mut vcx);
    let window = vcx.window_handle().window_id();
    let composer = views::composer_panel(window, &dock_id(NS, "composer")).unwrap();
    assert_eq!(vcx.update(|_, cx| composer.read(cx).options().len()), 2);
    assert_eq!(vcx.update(|_, cx| composer.read(cx).row().and_then(|row| row.context).unwrap().used), 30_802);
    assert!(vcx.debug_bounds("agent-ui.context").is_some());
    assert!(vcx.debug_bounds("agent-ui.body.detail").is_some());

    vcx.update(|_, cx| composer.update(cx, |panel, cx| panel.set_option("model", "small", cx)));
    vcx.run_until_parked();
    redraw(&mut vcx);
    let actions = plugin.actions();
    assert!(actions.iter().any(|action| matches!(
        &action.action,
        agent_ui::RunAction::SetOption { option, value } if option == "model" && value == "small"
    )));
    let value = vcx.update(|_, cx| composer.read(cx).row().unwrap().options[0].value.clone());
    assert_eq!(value, "small", "the shared refresh shows the new value");

    vcx.update(|_, cx| composer.update(cx, |panel, cx| panel.set_option("missing", "x", cx)));
    vcx.run_until_parked();
    assert!(vcx.update(|_, cx| composer.read(cx).status().unwrap_or_default().contains("no option")));
    assert_eq!(vcx.update(|_, cx| composer.read(cx).row().unwrap().options[0].value.clone()), "small");
}

#[gpui_kit::test]
fn an_agent_that_has_not_run_is_asked_once_for_each_settings(cx: &mut TestAppContext) {
    let plugin = Rc::new(FakeAgentPlugin::new(NS));
    plugin.set_agent_options("n-1", vec![option("model", "Model", &["Large"])]);
    let shown = Rc::new(RefCell::new((
        team(["idle", "idle"], [vec![], vec![]]),
        BTreeSet::from(["n-1".to_string()]),
    )));
    let mut vcx = mount_docks(cx, &plugin, shown.clone());
    redraw(&mut vcx);
    redraw(&mut vcx);
    let window = vcx.window_handle().window_id();
    let composer = views::composer_panel(window, &dock_id(NS, "composer")).unwrap();
    assert_eq!(vcx.update(|_, cx| composer.read(cx).options().len()), 1);
    assert_eq!(vcx.update(|_, cx| composer.read(cx).options()[0].value.clone()), "large");
    let calls = plugin.calls_to(Method::AgentOptions);
    assert_eq!(calls.len(), 1, "an unchanged graph does not ask again");
    assert_eq!(calls[0].params["uid"], "n-1");
    assert_eq!(calls[0].params["kind"], "agent");

    shown.borrow_mut().0.nodes.get_mut("n-1").unwrap().params = vec![weave_view::graph::ParamView {
        name: "model".into(),
        role: "input".into(),
        value: json!("node"),
        enabled: true,
        backs_input: false,
        recent: None,
    }];
    vcx.update(|window, _| window.refresh());
    redraw(&mut vcx);
    redraw(&mut vcx);
    let calls = plugin.calls_to(Method::AgentOptions);
    assert_eq!(calls.len(), 2, "new settings are a new question");
    assert_eq!(calls[1].params["settings"]["model"], "node");
}

#[gpui_kit::test]
fn node_settings_survives_an_older_options_answer(cx: &mut TestAppContext) {
    let plugin = Rc::new(FakeAgentPlugin::new(NS));
    plugin.set_agent_options("n-1", vec![option("model", "Model", &["Large"])]);
    let shown = Rc::new(RefCell::new((
        team(["idle", "idle"], [vec![], vec![]]),
        BTreeSet::from(["n-1".to_string()]),
    )));
    let mut vcx = mount_docks(cx, &plugin, shown);
    redraw(&mut vcx);
    let window = vcx.window_handle().window_id();
    let composer = views::composer_panel(window, &dock_id(NS, "composer")).unwrap();
    assert_eq!(vcx.update(|_, cx| composer.read(cx).options()[0].value.clone()), "large");

    vcx.update(|_, cx| composer.update(cx, |panel, cx| panel.set_option("model", "", cx)));
    vcx.run_until_parked();
    redraw(&mut vcx);
    assert_eq!(vcx.update(|_, cx| composer.read(cx).options()[0].value.clone()), "");
    assert_eq!(plugin.calls_to(Method::AgentOptions).len(), 1, "the old answer is not asked again");
}

#[gpui_kit::test]
fn a_late_options_answer_never_lands_in_another_agents_prompt(cx: &mut TestAppContext) {
    use std::sync::{Arc, Mutex};

    struct LateHost {
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl ExtensionHost for LateHost {
        fn set_param(&self, _uid: &str, _name: &str, _value: J, _cx: &mut App) {}
        fn press_action(&self, _uid: &str, _name: &str, _cx: &mut App) {}
        fn call_control(&self, _method: &str, _params: J, _cx: &mut App) -> Result<J, ViewError> {
            Ok(json!({}))
        }
        fn plugin_rpc(&self, _prefix: &str) -> Option<weave_view::AsyncRpc> {
            let calls = self.calls.clone();
            Some(Arc::new(move |method, params, _flag| {
                if method.ends_with("run.list") {
                    return Ok(json!({"runs": []}));
                }
                if method.ends_with("history.page") {
                    return Err(ViewError::new(agent_ui::codes::NOT_FOUND, "no history"));
                }
                if method.ends_with("session.tree") {
                    return Ok(json!({"current": "conv", "branches": []}));
                }
                if method.ends_with("agent.options") {
                    let uid = params["uid"].as_str().unwrap_or_default().to_string();
                    calls.lock().unwrap().push(uid.clone());
                    if uid == "n-2" {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    let value = if uid == "n-1" { "first" } else { "second" };
                    return Ok(json!({"options": [{
                        "id": "model",
                        "label": "Model",
                        "value": value,
                        "choices": [{"value": value, "label": value}],
                    }]}));
                }
                Ok(json!({}))
            }))
        }
        fn set_status(&self, _message: Option<String>, _cx: &mut App) {}
    }

    let calls = Arc::new(Mutex::new(Vec::new()));
    let host: Rc<dyn ExtensionHost> = Rc::new(LateHost { calls: calls.clone() });
    let shown = Rc::new(RefCell::new((
        team(["idle", "idle"], [vec![], vec![]]),
        BTreeSet::from(["n-1".to_string()]),
    )));
    let mut vcx = mount_docks_with_host(cx, shown.clone(), host);
    let window = vcx.window_handle().window_id();
    let composer = views::composer_panel(window, &dock_id(NS, "composer")).unwrap();
    // The host answers from a real thread, so its answers are waited for.
    let wait_for_option = |vcx: &mut VisualTestContext| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let value =
                vcx.update(|_, cx| composer.read(cx).options().first().map(|option| option.value.clone()));
            if value.is_some() || std::time::Instant::now() >= deadline {
                return value;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            vcx.executor().advance_clock(std::time::Duration::from_millis(20));
            redraw(vcx);
        }
    };
    assert_eq!(wait_for_option(&mut vcx).as_deref(), Some("first"));

    // Start the slow second question with one draw, then go back before it
    // answers. run_until_parked lets that late answer arrive under n-1.
    shown.borrow_mut().1 = BTreeSet::from(["n-2".to_string()]);
    vcx.update(|window, _| window.refresh());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    shown.borrow_mut().1 = BTreeSet::from(["n-1".to_string()]);
    vcx.update(|window, _| window.refresh());
    redraw(&mut vcx);
    std::thread::sleep(std::time::Duration::from_millis(80));
    vcx.executor().advance_clock(std::time::Duration::from_millis(20));
    redraw(&mut vcx);
    assert_eq!(vcx.update(|_, cx| composer.read(cx).options()[0].value.clone()), "first");

    shown.borrow_mut().1 = BTreeSet::from(["n-2".to_string()]);
    vcx.update(|window, _| window.refresh());
    redraw(&mut vcx);
    wait_for_option(&mut vcx);
    let state = vcx.update(|_, cx| {
        (
            composer.read(cx).uid().map(str::to_string),
            composer.read(cx).options().first().map(|option| option.value.clone()),
            composer.read(cx).options_loading(),
        )
    });
    let log = calls.lock().unwrap().clone();
    assert_eq!(state.1.as_deref(), Some("second"), "state: {state:?}; calls: {log:?}");
    assert_eq!(log.iter().filter(|uid| *uid == "n-2").count(), 1, "the answer is reused, not asked again");
}

fn conversation_row(state: RunState) -> RunRow {
    RunRow {
        uid: "n-agent".into(),
        label: "Coder".into(),
        state,
        options: vec![option("model", "Model", &["Large"])],
        abilities: Abilities { fork: true, rewind: true, as_text: false },
        ..RunRow::default()
    }
}

fn conversation_plugin(state: RunState) -> Rc<FakeAgentPlugin> {
    let plugin = Rc::new(FakeAgentPlugin::new(NS));
    for (role, text) in
        [(Role::User, "one"), (Role::Assistant, "first"), (Role::User, "two"), (Role::Assistant, "second")]
    {
        plugin.add_message("n-agent", role, text);
    }
    plugin.set_runs(vec![conversation_row(state)]);
    plugin
}

#[gpui_kit::test]
fn message_actions_fork_switch_rewind_reply_and_refuse_while_running(cx: &mut TestAppContext) {
    let plugin = conversation_plugin(RunState::Idle);
    let shared = Rc::new(RefCell::new(node("n-agent", "ok")));
    let mut vcx = mount_all(cx, &plugin, shared.clone());
    redraw(&mut vcx);
    let settle = |vcx: &mut VisualTestContext| {
        for _ in 0..3 {
            redraw(vcx);
        }
    };
    let window = vcx.window_handle().window_id();
    let panel = views::transcript_panel(window, &dock_id(NS, "transcript")).unwrap();
    let view = vcx.update(|_, cx| panel.read(cx).view().clone());
    let composer = views::composer_panel(window, &dock_id(NS, "composer")).unwrap();
    let prompt = vcx.update(|_, cx| composer.read(cx).composer().clone());
    let actions = vcx.update(|_, cx| panel.read(cx).message_actions());
    assert!(actions.copy && actions.reply && actions.fork && actions.rewind);
    let wire_at = |vcx: &mut VisualTestContext, ix: usize| {
        let entry = vcx.update(|_, cx| view.read(cx).model().get(ix).unwrap().id);
        vcx.update(|_, cx| panel.read(cx).binding().unwrap().wire_for_message(entry).unwrap().to_string())
    };

    let forked = wire_at(&mut vcx, 2);
    let entry = vcx.update(|_, cx| view.read(cx).model().get(2).unwrap().id);
    vcx.update(|_, cx| panel.update(cx, |panel, cx| panel.message_action(entry, MessageAction::Fork, cx)));
    settle(&mut vcx);
    assert!(matches!(
        &plugin.edits().last().unwrap().edit,
        agent_ui::SessionOp::Fork { entry } if *entry == forked
    ));
    assert_eq!(vcx.update(|_, cx| view.read(cx).model().len()), 2, "the new branch is shown");
    assert_eq!(vcx.update(|_, cx| view.read(cx).branches().len()), 2);
    assert_eq!(vcx.update(|_, cx| prompt.read(cx).text(cx)), "two", "the cut user text fills Prompt");

    let switch = vcx
        .update(|_, cx| view.read(cx).branches().iter().find(|branch| !branch.current).unwrap().id.clone());
    vcx.update(|_, cx| panel.update(cx, |panel, cx| panel.branch_clicked(switch.clone(), cx)));
    settle(&mut vcx);
    assert!(matches!(
        &plugin.edits().last().unwrap().edit,
        agent_ui::SessionOp::Switch { session } if *session == switch
    ));
    assert_eq!(vcx.update(|_, cx| view.read(cx).model().len()), 4, "the first branch is back");

    let entry = vcx.update(|_, cx| view.read(cx).model().get(1).unwrap().id);
    vcx.update(|_, cx| panel.update(cx, |panel, cx| panel.message_action(entry, MessageAction::Rewind, cx)));
    settle(&mut vcx);
    assert_eq!(vcx.update(|_, cx| view.read(cx).model().len()), 2);
    assert_eq!(
        vcx.update(|_, cx| panel.read(cx).message().unwrap_or_default().to_string()),
        "The agent forgot what came after. Files it changed stay as they are."
    );

    vcx.update(|window, cx| prompt.update(cx, |prompt, cx| prompt.set_text("", window, cx)));
    let entry = vcx.update(|_, cx| view.read(cx).model().get(1).unwrap().id);
    vcx.update(|_, cx| panel.update(cx, |panel, cx| panel.message_action(entry, MessageAction::Reply, cx)));
    vcx.run_until_parked();
    let immediate =
        vcx.update(|_, cx| (prompt.read(cx).text(cx), panel.read(cx).message().map(str::to_string)));
    assert_eq!(immediate.0, "> first\n\n", "reply message: {:?}", immediate.1);
    settle(&mut vcx);
    assert_eq!(vcx.update(|_, cx| prompt.read(cx).text(cx)), "> first\n\n");
    assert!(vcx.update(|window, cx| prompt.read(cx).focus_handle(cx).is_focused(window)));

    plugin.set_runs(vec![conversation_row(RunState::Running)]);
    shared.borrow_mut().state = "computing".into();
    vcx.update(|window, _| window.refresh());
    redraw(&mut vcx);
    let actions = vcx.update(|_, cx| panel.read(cx).message_actions());
    assert!(actions.copy && actions.reply && !actions.fork && !actions.rewind);
    let switch = vcx
        .update(|_, cx| view.read(cx).branches().iter().find(|branch| !branch.current).unwrap().id.clone());
    let edits = plugin.edits().len();
    vcx.update(|_, cx| panel.update(cx, |panel, cx| panel.branch_clicked(switch, cx)));
    assert_eq!(
        vcx.update(|_, cx| panel.read(cx).message().unwrap_or_default().to_string()),
        "Stop the agent to change to another fork."
    );
    assert_eq!(plugin.edits().len(), edits, "a running branch switch is not sent");

    let entry = vcx.update(|_, cx| view.read(cx).model().get(0).unwrap().id);
    vcx.update(|_, cx| panel.update(cx, |panel, cx| panel.message_action(entry, MessageAction::Fork, cx)));
    vcx.run_until_parked();
    assert!(vcx.update(|_, cx| panel.read(cx).message().unwrap_or_default().contains("running")));
    assert_eq!(vcx.update(|_, cx| view.read(cx).model().len()), 2, "an error clears nothing");
    assert_eq!(plugin.edits().len(), edits, "the fake plugin refuses the edit");
}

#[gpui_kit::test]
fn settling_takes_final_ids_and_times_once_without_reloading_matching_rows(cx: &mut TestAppContext) {
    init(cx);
    let plugin = Rc::new(FakeAgentPlugin::new(NS));
    let stored = |id: &str, role: Role, text: &str, at: u64| agent_ui::Entry {
        id: id.into(),
        role,
        at: Some(format!("1970-01-01T00:{:02}:{:02}Z", at / 60, at % 60)),
        body: EntryBody::Message { content: Content::inline(text), citations: Vec::new() },
        pictures: Vec::new(),
    };
    plugin.add_stored("n", stored("final-old", Role::User, "old", 100));
    let host: Rc<dyn ExtensionHost> = host(&plugin);
    let (panel, vcx) = cx.add_window_view(|_, cx| TranscriptPanel::new(host, NS, cx));
    vcx.update(|_, cx| panel.update(cx, |panel, cx| panel.sync("n", &[], cx)));
    vcx.update(|_, cx| panel.update(cx, |panel, cx| panel.sync_running(true, cx)));
    vcx.run_until_parked();
    let view = vcx.update(|_, cx| panel.read(cx).view().clone());
    assert_eq!(vcx.update(|_, cx| view.read(cx).model().len()), 1);

    let live = agent_ui::Entry {
        id: "live-new".into(),
        role: Role::Assistant,
        at: None,
        body: EntryBody::Message { content: Content::inline("new"), citations: Vec::new() },
        pictures: Vec::new(),
    };
    let frames = vec![FakeAgentPlugin::entry_frame(live)];
    vcx.update(|_, cx| panel.update(cx, |panel, cx| panel.sync("n", &frames, cx)));
    assert_eq!(vcx.update(|_, cx| view.read(cx).model().len()), 2);
    plugin.add_stored("n", stored("final-new", Role::Assistant, "new", 101));
    let before = plugin.calls_to(Method::HistoryPage).len();

    vcx.update(|_, cx| panel.update(cx, |panel, cx| panel.sync_running(false, cx)));
    vcx.run_until_parked();
    assert_eq!(vcx.update(|_, cx| view.read(cx).model().len()), 2, "matching rows stay in place");
    assert_eq!(vcx.update(|_, cx| view.read(cx).model().get(1).unwrap().at), Some(101));
    let entry = vcx.update(|_, cx| view.read(cx).model().get(1).unwrap().id);
    let wire =
        vcx.update(|_, cx| panel.read(cx).binding().unwrap().wire_for_message(entry).map(str::to_string));
    assert_eq!(wire.as_deref(), Some("final-new"));
    assert_eq!(plugin.calls_to(Method::HistoryPage).len(), before + 1);

    vcx.update(|_, cx| panel.update(cx, |panel, cx| panel.sync_running(false, cx)));
    redraw(vcx);
    assert_eq!(plugin.calls_to(Method::HistoryPage).len(), before + 1, "only the transition reads");
    let next = FakeAgentPlugin::text_frames("next", 2);
    vcx.update(|_, cx| panel.update(cx, |panel, cx| panel.sync_running(true, cx)));
    vcx.update(|_, cx| panel.update(cx, |panel, cx| panel.sync_window("n", 1, 0, &next, cx)));
    assert_eq!(vcx.update(|_, cx| view.read(cx).model().len()), 3, "the next run still arrives");
}

#[gpui_kit::test]
fn a_finished_run_is_shown_once_when_its_agent_is_shown_again(cx: &mut TestAppContext) {
    let plugin = Rc::new(FakeAgentPlugin::fixture(NS));
    let body = EntryBody::Message { content: Content::inline("On it."), citations: Vec::new() };
    let entry =
        agent_ui::Entry { id: "t-1".into(), role: Role::Assistant, at: None, body, pictures: Vec::new() };
    plugin.add_stored("n-1", entry);
    let frames = FakeAgentPlugin::text_frames("On it.", 4);
    let shown = Rc::new(RefCell::new((
        team(["done", "idle"], [frames, vec![]]),
        BTreeSet::from(["n-1".to_string()]),
    )));
    let mut vcx = mount_docks(cx, &plugin, shown.clone());
    let window = |vcx: &mut VisualTestContext| vcx.window_handle().window_id();
    let rows = |vcx: &mut VisualTestContext| {
        vcx.run_until_parked();
        let panel = views::transcript_panel(window(vcx), &dock_id(NS, "transcript")).unwrap();
        vcx.update(|_, cx| panel.read(cx).view().read(cx).model().len())
    };
    assert_eq!(shown_agents(&mut vcx), both("n-1"));
    assert_eq!(rows(&mut vcx), 1);
    shown.borrow_mut().1 = BTreeSet::from(["n-2".to_string()]);
    assert_eq!(shown_agents(&mut vcx), both("n-2"));
    shown.borrow_mut().1 = BTreeSet::from(["n-1".to_string()]);
    assert_eq!(shown_agents(&mut vcx), both("n-1"));
    assert_eq!(rows(&mut vcx), 1, "the history has the run already");
}
