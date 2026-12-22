// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The surfaces as Weave draws them: every dock and the agent body built by
//! the registered extensions in a GPUI test window, talking to
//! [`FakeAgentPlugin`] through an `ExtensionHost` the way the shell's control
//! client does.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{
    AnyElement, App, Render, TestAppContext, VisualTestContext, Window, WindowHandle, prelude::*,
};
use lace_widgets::agent::{EntryKind, TranscriptView};
use serde_json::{Value as J, json};
use weave_agent_ui::fake::{FakeAgentPlugin, plugins_list};
use weave_agent_ui::surfaces::dock_id;
use weave_agent_ui::views::{
    self, AgentBodyRenderer, AgentUiDock, TranscriptPanel, cached_views_for, clear_cached_views, live_for,
    prune_window,
};
use weave_agent_ui::{AgentUiClient, ClientError};
use weave_contracts::agent_ui::{
    self, Content, EntryBody, MAX_BLOB_CHUNK, Method, PREVIEW_BYTES, Role, Surface,
};
use weave_gpui_ext::{
    BodyCtx, BodyPlace, BodyRenderer, DockCtx, DockExtension, ExtensionHost, ExtensionRegistry,
};
use weave_view::{NodeView, ViewError};

const NS: &str = "fakeagent";

/// The shell's control client, in a test: `<ns>.*` goes to the plugin.
struct FakeHost {
    plugin: Rc<FakeAgentPlugin>,
    status: RefCell<Vec<String>>,
}

impl ExtensionHost for FakeHost {
    fn set_param(&self, _uid: &str, _name: &str, _value: J, _cx: &mut App) {}

    fn press_action(&self, _uid: &str, _name: &str, _cx: &mut App) {}

    fn call_control(&self, method: &str, params: J, _cx: &mut App) -> Result<J, ViewError> {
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
    Rc::new(FakeHost { plugin: plugin.clone(), status: RefCell::new(Vec::new()) })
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
    // The body itself makes no call: it draws from the node.
    assert!(plugin.calls().is_empty());
    let window = vcx.window_handle().window_id();
    assert_eq!(live_for(window, NS).nodes["n-review"].state, "ok");
    assert!(h.status.borrow().is_empty());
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
            if method == "node.trigger" {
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
    assert_eq!(recorded.len(), 1, "expected node.trigger for fresh run: {recorded:?}");
    assert_eq!(recorded[0].0, "node.trigger");
    assert_eq!(recorded[0].1, json!({ "uid": "n-fresh" }));
}
