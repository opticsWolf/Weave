#![cfg(feature = "silk")]
// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A compiled Silk app (`weave-dev compile --target app --features silk`,
//! M7.2): the M7.2 gate's headless shell test for Silk.
//!
//! `cargo test -p weave-gpui --features silk --test silk_app_shell`: a
//! *compiled* Silk session -- `weave_silk::finish_compiled_session` over
//! `host_catalog()` and `attach_to_catalog`, so §8.5's canvas-editing and
//! `node_dev_*` tools are held back -- opened through
//! [`WeaveWindow::open_app`] with `default_extensions()`'s Silk bodies,
//! controls and docks:
//!
//! * no canvas chrome, only the app bar;
//! * the mirrored Silk nodes draw `silk.agent_body` and
//!   `silk.prompt_composer`, and the decision inbox dock draws the open
//!   `DecisionRequest` as `silk.inbox.<id>`;
//! * the app bar's `app-dock:silk.grant_manager` toggle brings the grant
//!   manager dock up;
//! * `silk.catalog.tools`, through the window's own client, offers no
//!   excluded tool at all;
//! * closing the window prunes every cached Silk view
//!   (`prune_window`) and `SilkHost::shutdown` reports complete.
//!
//! Everything runs on a runtime in a directory of its own
//! (`SilkHost::new(RuntimeConfig::at(dir).environment_only())`), so no test
//! reads or writes the user's `~/.weave/silk` pools, grants or pins.

use std::sync::Arc;

use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext, WindowHandle};
use serde_json::{Value as J, json};
use weave_control::native::NativeSession;
use weave_gpui::{AppShellConfig, AppSurface, CanvasController, WeaveWindow};
use weave_silk::gpui::{cached_views_for as cached_silk_views, clear_cached_views};
use weave_silk::silk_core::decision::DecisionRequest;
use weave_silk::silk_core::toolbox::Floor;
use weave_silk::{RuntimeConfig, SilkHost, SilkRuntime, finish_compiled_session};
use weave_view::{Client, Local};

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// The runtime a test's session runs on: a directory of its own.
struct Silk {
    host: SilkHost,
}

impl Silk {
    fn new(name: &str) -> Silk {
        let root = std::env::temp_dir().join(format!("weave-gpui-silk-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("a temporary state root");
        let host = SilkHost::new(RuntimeConfig::at(root).environment_only()).expect("a temporary runtime");
        Silk { host }
    }

    fn runtime(&self) -> Arc<SilkRuntime> {
        self.host.runtime().clone()
    }
}

/// A compiled app's client: `weave-view`'s [`Local`] over a session finished
/// by [`finish_compiled_session`] -- the same catalog a shell builds, the
/// compiled `silk.*` namespace.
fn compiled_client(runtime: Arc<SilkRuntime>) -> Local {
    let mut catalog = weave_control::native::host_catalog();
    weave_silk::attach_to_catalog(&mut catalog, runtime.clone());
    let mut declarations: Vec<weave_core::declaration::Declaration> = catalog
        .kinds()
        .into_iter()
        .filter_map(|kind| catalog.get(kind))
        .map(|entry| entry.declaration.clone())
        .collect();
    declarations.sort_by(|a, b| a.kind.cmp(&b.kind));
    let session = finish_compiled_session(NativeSession::new(Arc::new(catalog), declarations), runtime)
        .expect("a compiled Silk session");
    Local::with_session(Box::new(session))
}

struct Shell {
    view: Entity<WeaveWindow>,
    vcx: VisualTestContext,
}

fn open_app(cx: &mut TestAppContext, client: Box<dyn Client>, config: AppShellConfig) -> Shell {
    // The Silk view caches are thread-locals and every test builds an `App`
    // of its own: they are cleared first, as the editor's Silk tests do.
    clear_cached_views();
    cx.update(gpui_kit::init);
    let win: WindowHandle<WeaveWindow> = cx.add_window(move |_w, _cx| {
        WeaveWindow::open_app(client, config)
            .expect("a compiled Silk app opens")
            .with_extensions(weave_gpui::default_extensions())
    });
    let view = win.root(cx).unwrap();
    let vcx = VisualTestContext::from_window(win.into(), cx);
    vcx.run_until_parked();
    Shell { view, vcx }
}

fn window_of(s: &mut Shell) -> gpui_kit::WindowId {
    s.vcx.update(|window, _| window.window_handle().window_id())
}

fn call(s: &mut Shell, method: &str, params: J) -> J {
    s.view
        .update(&mut s.vcx, |w, _| w.canvas.client.call(method, params))
        .unwrap_or_else(|e| panic!("{method}: {e}"))
}

fn refresh(s: &mut Shell) {
    s.view.update(&mut s.vcx, |w, cx| CanvasController::new(w).sync(cx));
    s.vcx.update(|w, _| w.refresh());
    s.vcx.run_until_parked();
}

fn click(s: &mut Shell, selector: String) {
    let at = s
        .vcx
        .debug_bounds(leak(selector.clone()))
        .unwrap_or_else(|| panic!("nothing drawn as {selector}"))
        .center();
    s.vcx.simulate_click(at, Modifiers::none());
    s.vcx.run_until_parked();
    s.vcx.update(|w, _| w.refresh());
    s.vcx.run_until_parked();
}

fn add(client: &mut dyn Client, kind: &str, pos: [f64; 2]) -> String {
    client.call("node.add", json!({ "kind": kind, "pos": pos })).expect("node.add")["uid"]
        .as_str()
        .expect("a uid")
        .to_string()
}

/// Every native tool `silk.catalog.tools` lists.
fn native_tools(s: &mut Shell) -> Vec<String> {
    let tools = call(s, "silk.catalog.tools", json!({}));
    tools["groups"]
        .as_array()
        .expect("tool groups")
        .iter()
        .filter(|group| group["name"] == json!("native"))
        .flat_map(|group| group["tools"].as_array().into_iter().flatten())
        .map(|tool| tool["name"].as_str().expect("a tool name").to_string())
        .collect()
}

#[gpui_kit::test]
fn compiled_silk_app_draws_its_bodies_docks_and_no_canvas_chrome(cx: &mut TestAppContext) {
    let silk = Silk::new("app");
    let mut client = compiled_client(silk.runtime());

    // A mirrored v7 Silk graph: the endpoint and model the agent talks
    // through, the agent, its prompt, a chat display and a toolbox.
    let endpoint = add(&mut client, "silk.endpoint", [40.0, 40.0]);
    let model = add(&mut client, "silk.model", [40.0, 180.0]);
    let agent = add(&mut client, "silk.agent", [40.0, 320.0]);
    let prompt = add(&mut client, "silk.prompt", [420.0, 40.0]);
    let chat = add(&mut client, "silk.chat_display", [420.0, 320.0]);
    let toolbox = add(&mut client, "silk.toolbox", [800.0, 40.0]);

    // A pending question on the runtime, so the decision inbox dock has one:
    // dropping the ticket would withdraw it (D36), so it lives this far.
    let ticket = silk.runtime().decisions.open(DecisionRequest {
        id: "d-app".into(),
        run_id: "run-app".into(),
        chain: vec!["orchestrator".into(), "worker-1".into()],
        tool: "write_file".into(),
        call_id: "call-1".into(),
        args_preview: "path: out/report.md".into(),
        floor: Floor::Mutating,
        reason: "writing outside the run's sandbox".into(),
    });

    // Two sections of two: every mirrored panel is visible at once.
    let config = AppShellConfig {
        title: "Silk Researcher".into(),
        surfaces: vec![
            AppSurface {
                uid: prompt.clone(),
                title: "Prompt".into(),
                section: Some("chat".into()),
                order: 0,
            },
            AppSurface { uid: agent.clone(), title: "Agent".into(), section: Some("chat".into()), order: 1 },
            AppSurface {
                uid: chat.clone(),
                title: "Transcript".into(),
                section: Some("views".into()),
                order: 2,
            },
            AppSurface {
                uid: toolbox.clone(),
                title: "Tools".into(),
                section: Some("views".into()),
                order: 3,
            },
        ],
        show_ext_docks: true,
    };
    let mut s = open_app(cx, Box::new(client), config);

    // Zero canvas chrome: the canvas panel is never built in an app.
    assert!(s.vcx.debug_bounds("canvas").is_none(), "no canvas in a compiled app");
    assert!(s.vcx.debug_bounds("tool:undo").is_none(), "no editor toolbar");
    assert!(s.vcx.debug_bounds("tool:arrange").is_none(), "no canvas actions");
    assert!(s.vcx.debug_bounds("app-bar").is_some(), "the app bar is the chrome");
    for uid in [&endpoint, &model, &agent, &prompt, &chat, &toolbox] {
        assert!(
            s.vcx.debug_bounds(leak(format!("node:{uid}"))).is_none(),
            "node:{uid}: no canvas node either"
        );
    }
    for uid in [&prompt, &agent, &chat, &toolbox] {
        assert!(
            s.vcx.debug_bounds(leak(format!("panel:mirror:{uid}"))).is_some(),
            "panel:mirror:{uid} is drawn"
        );
    }

    // Silk's bodies and the inbox, drawn by `default_extensions()`'s
    // renderers over the compiled session's runtime.
    assert!(s.vcx.debug_bounds("silk.agent_body").is_some(), "the agent's transcript");
    assert!(s.vcx.debug_bounds("silk.prompt_composer").is_some(), "the composer");
    assert!(s.vcx.debug_bounds("silk.decision_inbox").is_some(), "the inbox dock");
    assert!(s.vcx.debug_bounds("silk.inbox.d-app").is_some(), "the open decision is a row");
    assert_eq!(ticket.id(), "d-app");

    // The grant manager starts closed; the app bar's toggle brings it up.
    assert!(s.vcx.debug_bounds("silk.grant_manager").is_none(), "grants are closed until asked");
    click(&mut s, "app-dock:silk.grant_manager".into());
    refresh(&mut s);
    assert!(
        s.view.read_with(&s.vcx, |w, _| w.app_config().is_some_and(|app| app.show_ext_docks)),
        "the app offers its extension docks"
    );
    assert!(s.vcx.debug_bounds("silk.grant_manager").is_some(), "the grant manager dock is drawn");

    // §8.5: the compiled catalog offers no canvas-editing and no
    // `node_dev_*` tool, through the window's own client.
    let tools = native_tools(&mut s);
    assert!(!tools.is_empty(), "the compiled catalog still lists Silk's native tools");
    let excluded: Vec<&String> = tools.iter().filter(|name| weave_silk::is_excluded_tool(name)).collect();
    assert!(excluded.is_empty(), "canvas-editing or node_dev_* tools offered: {excluded:?}");

    // Closing the window prunes every view Silk cached for it.
    let window_id = window_of(&mut s);
    s.vcx.update(|window, _| window.remove_window());
    s.vcx.run_until_parked();
    assert_eq!(cached_silk_views(window_id), 0, "prune_window released the window's views");
    assert!(cx.windows().is_empty(), "the compiled Silk app's window closed");

    // And the runtime shuts down in §4.1's order, completely.
    let report = silk.host.shutdown();
    assert!(report.complete, "SilkRuntime::shutdown finished: {:?}", report.unfinished());
    assert_eq!(report.steps.len(), 5, "§4.1's five steps, in order");
    drop(ticket);
}
