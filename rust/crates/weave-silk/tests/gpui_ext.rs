// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! §17.1 item 4: the three bodies, six `x-silk.*` controls and two docks are
//! registered in Weave's `ExtensionRegistry`, and each one draws under GPUI's own
//! test platform through `HostSilkBackend` — every read and write is one `silk.*`
//! call on the shell's host, which this file's `RecordingHost` records.
//!
//! The views belong to `silk-gpui` and their behaviour is asserted there. What is
//! new here is the *wiring*: the registry resolves each kind, a renderer builds a
//! view for it, the view draws, and the view asked the host for the `silk.*`
//! methods §17.1 promises.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::{
    AnyElement, App, Render, TestAppContext, VisualTestContext, Window, WindowHandle, prelude::*,
};
use serde_json::{Value as J, json};
use silk_gpui::{RunAction, SilkUiBackend};
use weave_gpui_ext::{
    BodyCtx, BodyPlace, BodyPlacement, BodyRenderer, ControlRenderer, DockCtx, DockExtension, DockSide,
    ExtensionHost, ExtensionRegistry, FieldCtx,
};
use weave_silk::gpui::{
    AGENT, BANDS, DECISION_INBOX, GRANT_MANAGER, HOOKS, HostSilkBackend, MODELS, ORCHESTRATOR, PRESET,
    PROMPT, SilkBodyRenderer, SilkControlRenderer, SilkDockExtension, TOOL_TREE, TOOLCHAINS,
    register_extensions,
};
use weave_view::{NodeView, ViewError, form::field};

/// The host a window in this test talks to: it answers the `silk.*` methods the
/// way the namespace does, and records every call, so a test can say what a view
/// asked for.
#[derive(Default)]
struct RecordingHost {
    calls: RefCell<Vec<(String, J)>>,
    params: RefCell<Vec<(String, String, J)>>,
}

impl RecordingHost {
    fn methods(&self) -> Vec<String> {
        self.calls.borrow().iter().map(|(method, _)| method.clone()).collect()
    }

    fn called(&self, method: &str) -> bool {
        self.methods().iter().any(|called| called == method)
    }
}

impl ExtensionHost for RecordingHost {
    fn set_param(&self, uid: &str, name: &str, value: J, _cx: &mut App) {
        self.params.borrow_mut().push((uid.to_string(), name.to_string(), value));
    }

    fn press_action(&self, uid: &str, name: &str, _cx: &mut App) {
        self.params.borrow_mut().push((uid.to_string(), name.to_string(), json!("pressed")));
    }

    fn call_control(&self, method: &str, params: J, _cx: &mut App) -> Result<J, ViewError> {
        self.calls.borrow_mut().push((method.to_string(), params.clone()));
        Ok(match method {
            "silk.queue" => json!({
                "pending": [{"id": "7", "text": "and then write the test", "mode": "queue"}],
                "children": [{"id": "worker-2", "label": "worker-2", "state": "running"}],
                "running": true,
            }),
            "silk.decisions.list" => json!([{
                "id": "d1",
                "uid": "agent-1",
                "agent": "Planner",
                "tool": "write_file",
                "args_preview": "path: src/main.rs",
                "reason": "writing outside the run's sandbox",
                "chain": ["orchestrator", "agent-1"],
                "floor": "write",
            }]),
            "silk.grants.list" => json!([{
                "id": "/tmp/project::write_file",
                "subject": "/tmp/project",
                "scope": "write_file",
                "node": J::Null,
                "granted_by": "human",
                "expires": J::Null,
            }]),
            "silk.pins.list" => json!([{
                "id": "build/counter.wasm",
                "label": "build/counter.wasm",
                "sha256": "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
                "node": J::Null,
                "pinned_at": "1700000000",
            }]),
            "silk.catalog.tools" => json!({
                "groups": [{
                    "name": "Files",
                    "tools": [
                        {"name": "read_file", "about": "reads a file", "floor": "read", "enabled": true},
                        {"name": "write_file", "about": "writes a file", "floor": "write", "enabled": true},
                    ],
                }],
                "servers": [{"name": "github", "tools": []}],
            }),
            "silk.catalog.hooks" => json!([{
                "id": "after_run",
                "name": "After run",
                "about": "fires for every run",
                "schema": {"type": "object", "properties": {}},
            }]),
            "view.focus" => json!({"ok": true}),
            other => json!({"ok": true, "method": other, "stopped": [], "pending": []}),
        })
    }

    fn set_status(&self, _message: Option<String>, _cx: &mut App) {}
}

/// A window holding any element, so what a renderer builds is laid out and can be
/// found by its debug selector.
type Build = Box<dyn Fn(&mut Window, &mut App) -> AnyElement>;

struct Harness {
    build: Build,
}

impl Render for Harness {
    fn render(&mut self, window: &mut Window, cx: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        (self.build)(window, cx)
    }
}

/// Mount *build* in a window and drive it, as a shell would.
///
/// The view caches are thread-locals, and every `#[gpui_kit::test]` in this
/// binary builds an `App` of its own: they are cleared first, so no `Entity`
/// from the previous test's app is drawn again.
fn mount(
    cx: &mut TestAppContext,
    build: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
) -> VisualTestContext {
    weave_silk::gpui::clear_cached_views();
    cx.update(gpui_kit::init);
    let window: WindowHandle<Harness> = cx.add_window(move |_window, _cx| Harness { build: Box::new(build) });
    let vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();
    vcx
}

/// A node as the canvas describes it.
fn node(uid: &str, kind: &str) -> NodeView {
    NodeView::from_json(&json!({"uid": uid, "kind": kind, "title": kind}))
}

/// A control row a renderer can draw.
fn control_field(kind: &str, name: &str, value: J) -> weave_view::Field {
    field(&json!({"kind": kind, "name": name, "default": value, "value": value}))
}

fn host() -> Rc<RecordingHost> {
    Rc::new(RecordingHost::default())
}

#[test]
fn the_registry_has_every_silk_extension() {
    let mut registry = ExtensionRegistry::new();
    register_extensions(&mut registry);

    for kind in [AGENT, ORCHESTRATOR, PROMPT] {
        assert!(registry.has_body_renderer(kind), "{kind}: a body");
    }
    for kind in [TOOL_TREE, HOOKS, PRESET, TOOLCHAINS, BANDS, MODELS] {
        assert!(registry.has_control_renderer(kind), "{kind}: a control");
    }
    for id in [DECISION_INBOX, GRANT_MANAGER] {
        assert!(registry.has_dock_extension(id), "{id}: a dock");
    }

    // The three bodies sit where §17.1 says: the agent and orchestrator below
    // the form, the composer filling the node.
    assert_eq!(registry.body_renderer(AGENT).unwrap().placement(), BodyPlacement::BelowForm);
    assert_eq!(registry.body_renderer(ORCHESTRATOR).unwrap().placement(), BodyPlacement::BelowForm);
    assert_eq!(registry.body_renderer(PROMPT).unwrap().placement(), BodyPlacement::Full);

    // ... and the docks on the right, the inbox open because a question waits.
    let inbox = registry.dock_extension(DECISION_INBOX).expect("the inbox");
    assert_eq!(inbox.title(), "Decisions");
    assert_eq!(inbox.placement(), DockSide::Right);
    assert!(inbox.default_open(), "a decision opens its own inbox");
    let grants = registry.dock_extension(GRANT_MANAGER).expect("the grant manager");
    assert_eq!(grants.placement(), DockSide::Right);
    assert!(!grants.default_open(), "grants are read when someone looks");
    assert_eq!(registry.dock_extensions().count(), 2);
}

#[gpui_kit::test]
fn an_agent_body_draws_and_reads_its_queue_through_the_host(cx: &mut TestAppContext) {
    let host = host();
    let renderer = SilkBodyRenderer::agent();
    let n = node("agent-1", AGENT);
    let mut vcx = mount(cx, {
        let host: Rc<dyn ExtensionHost> = host.clone();
        let n = n.clone();
        move |window, cx| {
            let ctx = BodyCtx::new(n.clone(), BodyPlace::Canvas { zoom: 1.0 }, host.clone());
            renderer.build(&ctx, window, cx)
        }
    });
    assert!(vcx.debug_bounds("silk.agent_body").is_some(), "the body draws");
    assert!(vcx.debug_bounds("silk.stop").is_some(), "with its stop button");
    assert!(vcx.debug_bounds("silk.decision_strip").is_some(), "and its decision strip");

    // The body's queue and its strip come from the namespace, not from a guess.
    assert!(host.called("silk.queue"), "{:?}", host.methods());
    assert!(host.called("silk.decisions.list"));
    let calls = host.calls.borrow();
    let queue = calls
        .iter()
        .find(|(method, _)| method == "silk.queue")
        .map(|(_, params)| params.clone())
        .expect("the queue was asked for");
    assert_eq!(queue["uid"], "agent-1", "the body asks for its own node");
}

#[gpui_kit::test]
fn the_orchestrator_and_prompt_bodies_draw(cx: &mut TestAppContext) {
    let host = host();
    let host_dyn: Rc<dyn ExtensionHost> = host.clone();
    let orchestrator = SilkBodyRenderer::orchestrator();
    let n = node("orch-1", ORCHESTRATOR);
    let mut vcx = mount(cx, move |window, cx| {
        let ctx = BodyCtx::new(n.clone(), BodyPlace::Panel { key: "orch-1".into() }, host_dyn.clone());
        orchestrator.build(&ctx, window, cx)
    });
    assert!(vcx.debug_bounds("silk.agent_body").is_some(), "the orchestrator draws the same view");

    let prompt = SilkBodyRenderer::prompt();
    let n = node("prompt-1", PROMPT);
    let mut vcx = mount(cx, move |window, cx| {
        let ctx = BodyCtx::new(n.clone(), BodyPlace::Canvas { zoom: 1.0 }, host.clone());
        prompt.build(&ctx, window, cx)
    });
    assert!(vcx.debug_bounds("silk.prompt_composer").is_some(), "the composer draws");
    assert!(vcx.debug_bounds("silk.prompt.input").is_some());
}

#[gpui_kit::test]
fn each_x_silk_control_draws_and_writes_through_the_host(cx: &mut TestAppContext) {
    // One control at a time, on a node of its own, so a cached row cannot hide a
    // second control's failure.
    let cases: [(&'static str, &'static str, J, &'static str); 6] = [
        (TOOL_TREE, "tools", json!({}), "silk.control.tool_tree"),
        (HOOKS, "hooks", json!({}), "silk.control.hook_popover"),
        (PRESET, "preset", json!({"presets": ["fast", "careful"]}), "silk.control.preset_bar"),
        (TOOLCHAINS, "toolchains", json!({"toolchains": []}), "silk.control.toolchain_list"),
        (
            BANDS,
            "bands",
            json!({"bands": [{"name": "low", "low": 0.0, "high": 0.5}]}),
            "silk.control.bands_table",
        ),
        (MODELS, "model", json!({"model": "qwen3-8b"}), "silk.control.model_picker"),
    ];
    for (kind, name, value, selector) in cases {
        let host = host();
        let renderer = SilkControlRenderer::new(kind);
        let f = control_field(kind, name, value);
        let mut vcx = mount(cx, {
            let host: Rc<dyn ExtensionHost> = host.clone();
            move |window, cx| {
                let ctx = FieldCtx::new(
                    "n1",
                    AGENT,
                    f.clone(),
                    BTreeMap::new(),
                    None,
                    None,
                    "inspector",
                    1.0,
                    host.clone(),
                );
                renderer.build(&ctx, window, cx)
            }
        });
        assert!(vcx.debug_bounds(selector).is_some(), "{kind} draws ({selector})");
        // Every control refreshes from the namespace's catalogs before it draws,
        // which is the same call `ExtensionHost::call_control` would make.
        assert!(host.called("silk.catalog.hooks"), "{kind}: {:?}", host.methods());
        assert!(host.called("silk.queue"), "{kind}: {:?}", host.methods());
    }
}

#[gpui_kit::test]
fn both_docks_draw_and_read_their_rows(cx: &mut TestAppContext) {
    let host = host();
    let inbox = SilkDockExtension::decision_inbox();
    let mut vcx = mount(cx, {
        let host: Rc<dyn ExtensionHost> = host.clone();
        move |window, cx| {
            let ctx = DockCtx::new(DECISION_INBOX, host.clone());
            inbox.build(&ctx, window, cx)
        }
    });
    assert!(vcx.debug_bounds("silk.decision_inbox").is_some(), "the inbox draws");
    assert!(vcx.debug_bounds("silk.inbox.d1").is_some(), "with the open decision");
    assert!(host.called("silk.decisions.list"));

    let grant_host = self::host();
    let manager = SilkDockExtension::grant_manager();
    let mut vcx = mount(cx, {
        let host: Rc<dyn ExtensionHost> = grant_host.clone();
        move |window, cx| {
            let ctx = DockCtx::new(GRANT_MANAGER, host.clone());
            manager.build(&ctx, window, cx)
        }
    });
    assert!(vcx.debug_bounds("silk.grant_manager").is_some(), "the grant manager draws");
    assert!(vcx.debug_bounds("silk.grant./tmp/project::write_file").is_some(), "with its grant");
    assert!(grant_host.called("silk.grants.list"));
    assert!(grant_host.called("silk.pins.list"), "and the pins: {:?}", grant_host.methods());
}

#[gpui_kit::test]
fn a_write_goes_out_as_the_method_it_names(cx: &mut TestAppContext) {
    // The backend's write half, over the same host: one `silk.*` call each, and
    // the subscribers woken so the views showing the thing written repaint.
    let host = host();
    let host_dyn: Rc<dyn ExtensionHost> = host.clone();
    let backend = cx.update(|cx| HostSilkBackend::shared(host_dyn, cx));
    let woken = Rc::new(RefCell::new(0usize));
    let counter = woken.clone();
    let _subscription =
        cx.update(|cx| backend.subscribe(cx, Box::new(move |_cx| *counter.borrow_mut() += 1)));
    cx.update(|cx| {
        backend
            .run_action("agent-1", RunAction::Queue { text: "and then the test".into() }, cx)
            .expect("the host answers");
        backend.stop_all(cx).expect("the host answers");
    });
    // An event is a GPUI effect, so it reaches the subscribers on the next flush.
    cx.run_until_parked();
    assert!(host.called("silk.run_action"));
    assert!(host.called("silk.stop_all"));
    assert!(*woken.borrow() >= 2, "every write woke the subscribers, {} times", woken.borrow());
}

#[gpui_kit::test]
fn a_read_serves_the_snapshot_a_renderer_refreshed(cx: &mut TestAppContext) {
    let host = host();
    let host_dyn: Rc<dyn ExtensionHost> = host.clone();
    let backend = cx.update(|cx| HostSilkBackend::shared(host_dyn, cx));
    cx.update(|cx| backend.refresh(Some("agent-1"), cx));

    // `SilkUiBackend`'s reads take `&App`, so they answer from the snapshot; the
    // `*_now` readers ask with a `&mut App` and are what a renderer uses.
    cx.update(|cx| {
        let queue = backend.queue_now("agent-1", cx);
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].text, "and then write the test");
        let workers = backend.workers_now("agent-1", cx);
        assert_eq!(workers.len(), 1);
        assert_eq!(workers[0].label, "worker-2");
        assert_eq!(backend.decisions_now(cx).len(), 1);
        assert_eq!(backend.grants_now(cx).len(), 1);
        assert_eq!(backend.pins_now(cx).len(), 1);
        assert_eq!(backend.hook_catalog_now(cx).len(), 1);
        let catalog = backend.tool_catalog_now("agent-1", cx);
        assert_eq!(catalog.enabled(), ["read_file", "write_file"]);
    });
    // ... and the trait's `&App` reads see the same snapshot.
    cx.update(|cx| {
        assert_eq!(backend.decisions(cx).len(), 1);
        assert_eq!(backend.grants(cx).len(), 1);
        assert_eq!(backend.pins(cx).len(), 1);
        assert_eq!(backend.hook_catalog(cx).len(), 1);
        assert_eq!(backend.tool_catalog("agent-1", cx).enabled(), ["read_file", "write_file"]);
    });
}
