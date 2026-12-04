#![cfg(feature = "silk")]

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The GPUI shell with Silk in it (`cargo test -p weave-gpui --features silk`):
//! `weave_gpui::default_extensions()`'s three bodies, six `x-silk.*` controls
//! and two docks drawn over a real `weave-silk` session, the `silk.*` namespace
//! driven through the window's own client, and §17.3's `view.select`,
//! `view.focus` and relaunch banner.
//!
//! Everything here runs on a runtime in a directory of its own
//! (`SilkHost::new(RuntimeConfig::at(dir).environment_only())`), so no test
//! reads or writes the user's `~/.weave/silk` pools, grants or pins.
//!
//! The file is gated on the feature at the top, so `cargo test -p weave-gpui`
//! without it compiles to nothing (and links no Silk crate at all).

use std::sync::Arc;

use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext, WindowHandle};
use serde_json::{json, Value as J};
use weave_gpui::weave_gpui_ext::ExtensionRegistry;
use weave_gpui::WeaveWindow;
use weave_silk::silk_core::decision::{Decision, DecisionRequest};
use weave_silk::silk_core::toolbox::Floor;
use weave_silk::{RuntimeConfig, SilkHost, SilkRuntime};
use weave_view::Local;

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// The runtime a test's session runs on: a directory of its own, and no secrets
/// file read.
struct Silk {
    host: SilkHost,
}

impl Silk {
    fn new(name: &str) -> Silk {
        let root = std::env::temp_dir().join(format!("weave-gpui-silk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("a temporary state root");
        let host = SilkHost::new(RuntimeConfig::at(root).environment_only()).expect("a temporary runtime");
        Silk { host }
    }

    fn runtime(&self) -> Arc<SilkRuntime> {
        self.host.runtime().clone()
    }

    /// The window's client: `weave-view`'s `Local` over a session that carries
    /// Silk's 38 kinds, its 23 port types and the `silk.*` namespace.
    fn client(&self) -> Local {
        weave_gpui::silk_client(self.runtime()).expect("a Silk session")
    }
}

struct Shell {
    view: Entity<WeaveWindow>,
    vcx: VisualTestContext,
}

/// Open a window over *client* with *extensions*, as a shell does.
fn open(cx: &mut TestAppContext, client: Local, extensions: ExtensionRegistry) -> Shell {
    // The view caches are thread-locals and every test builds an `App` of its
    // own: they are cleared first, so no `Entity` from a released app is drawn.
    weave_silk::gpui::clear_cached_views();
    cx.update(gpui_kit::init);
    let win: WindowHandle<WeaveWindow> = cx
        .add_window(move |_w, _cx| WeaveWindow::open(Box::new(client)).expect("opens").with_extensions(extensions));
    let view = win.root(cx).unwrap();
    let vcx = VisualTestContext::from_window(win.into(), cx);
    vcx.run_until_parked();
    Shell { view, vcx }
}

/// A window over a Silk session with the default extensions: what
/// `weave-gpui --features silk` opens.
fn open_silk(cx: &mut TestAppContext, silk: &Silk) -> Shell {
    open(cx, silk.client(), weave_gpui::default_extensions())
}

fn call(s: &mut Shell, method: &str, params: J) -> J {
    s.view.update(&mut s.vcx, |w, _| w.canvas.client.call(method, params)).expect(method)
}

/// Repaint and let layout settle (after an edit made outside the window).
fn refresh(s: &mut Shell) {
    s.view.update(&mut s.vcx, |w, cx| w.sync(cx));
    s.vcx.update(|w, _| w.refresh());
    s.vcx.run_until_parked();
}

fn center(s: &mut Shell, selector: String) -> gpui_kit::Point<gpui_kit::Pixels> {
    s.vcx
        .debug_bounds(leak(selector.clone()))
        .unwrap_or_else(|| panic!("nothing drawn as {selector}"))
        .center()
}

fn click(s: &mut Shell, selector: String) {
    let at = center(s, selector);
    s.vcx.simulate_click(at, Modifiers::none());
    s.vcx.run_until_parked();
}

fn add(s: &mut Shell, kind: &str, pos: [f64; 2], params: J) -> String {
    let uid = call(s, "node.add", json!({"kind": kind, "pos": pos, "params": params}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    refresh(s);
    uid
}

fn param(s: &mut Shell, uid: &str, name: &str) -> J {
    let node = call(s, "node.describe", json!({"uid": uid}));
    node["params"].as_array().unwrap().iter().find(|p| p["name"] == name).unwrap()["value"].clone()
}

/// The kinds `graph.kinds` lists for Silk.
fn silk_kinds(s: &mut Shell) -> Vec<String> {
    let kinds = call(s, "graph.kinds", json!({}));
    kinds["kinds"]
        .as_array()
        .expect("a list of declarations")
        .iter()
        .filter_map(|declaration| declaration["kind"].as_str())
        .filter(|kind| kind.starts_with("silk."))
        .map(str::to_string)
        .collect()
}

#[gpui_kit::test]
fn the_catalog_and_the_extensions_are_the_silk_ones(cx: &mut TestAppContext) {
    let silk = Silk::new("catalog");
    let mut s = open_silk(cx, &silk);

    // All 38 kinds are placeable: the session carries Silk, not just its views.
    let kinds = silk_kinds(&mut s);
    assert_eq!(kinds.len(), 38, "§15.1: 38 kinds, {kinds:?}");
    assert!(kinds.contains(&"silk.agent".to_string()) && kinds.contains(&"silk.toolbox".to_string()));

    // The registry resolves all three bodies, all six controls and both docks.
    s.view.read_with(&s.vcx, |w, _| {
        let reg = w.extensions();
        for kind in ["silk.agent", "silk.orchestrator", "silk.prompt"] {
            assert!(reg.has_body_renderer(kind), "{kind}: a body");
        }
        for kind in [
            "x-silk.tool_tree",
            "x-silk.hooks",
            "x-silk.preset",
            "x-silk.toolchains",
            "x-silk.bands",
            "x-silk.model_picker",
        ] {
            assert!(reg.has_control_renderer(kind), "{kind}: a control");
        }
        for id in ["silk.decision_inbox", "silk.grant_manager"] {
            assert!(reg.has_dock_extension(id), "{id}: a dock");
        }
    });

    // The inbox opens itself (a decision waits for a person), the grants do not.
    assert!(s.vcx.debug_bounds("ext-panel:silk.decision_inbox").is_some(), "the inbox is drawn");
    assert!(s.vcx.debug_bounds("ext-panel:silk.grant_manager").is_none(), "grants are closed until asked");
    assert!(s.vcx.debug_bounds("silk.decision_inbox").is_some(), "its own rows");
}

#[gpui_kit::test]
fn silk_form_r_and_form_c_nodes_draw_without_fallback_rows(cx: &mut TestAppContext) {
    let silk = Silk::new("nodes");
    let mut s = open_silk(cx, &silk);

    // Form R: the three bodies. Form C: the six controls, four of them on the
    // kinds below.
    let agent = add(&mut s, "silk.agent", [40.0, 40.0], json!({}));
    let prompt = add(&mut s, "silk.prompt", [420.0, 40.0], json!({}));
    let toolbox = add(&mut s, "silk.toolbox", [40.0, 420.0], json!({}));
    let ensemble = add(&mut s, "silk.ensemble", [420.0, 420.0], json!({}));

    for uid in [&agent, &prompt, &toolbox, &ensemble] {
        assert!(s.vcx.debug_bounds(leak(format!("node:{uid}"))).is_some(), "node {uid} is drawn");
    }
    assert!(s.vcx.debug_bounds("silk.agent_body").is_some(), "the agent's transcript");
    assert!(s.vcx.debug_bounds("silk.prompt_composer").is_some(), "the composer");
    assert!(s.vcx.debug_bounds("silk.prompt.input").is_some(), "with its box");

    // The registered `x-silk.*` controls draw through their link, not the
    // opaque fallback shell: `silk.control.*` is there and `<field>:opaque` is
    // not.
    for (uid, name, control) in [
        (&toolbox, "enabled_tools", "silk.control.tool_tree"),
        (&toolbox, "hooks_config", "silk.control.hook_popover"),
        (&ensemble, "preset", "silk.control.preset_bar"),
        (&ensemble, "bands", "silk.control.bands_table"),
    ] {
        assert!(s.vcx.debug_bounds(control).is_some(), "{control} is drawn");
        let fallback = format!("node-field:{uid}:{name}:opaque");
        assert!(s.vcx.debug_bounds(leak(fallback.clone())).is_none(), "{fallback}: no fallback row");
    }
}

#[gpui_kit::test]
fn the_silk_namespace_answers_through_the_windows_own_client(cx: &mut TestAppContext) {
    let silk = Silk::new("namespace");
    // A real question, held open by its ticket: dropping the ticket would
    // withdraw it (D36), so the test keeps it while the client answers.
    let ticket = silk.runtime().decisions.open(DecisionRequest {
        id: "d1".into(),
        run_id: "run-7".into(),
        chain: vec!["orchestrator".into(), "worker-2".into()],
        tool: "write_file".into(),
        call_id: "call-1".into(),
        args_preview: "path: src/main.rs".into(),
        floor: Floor::Mutating,
        reason: "writing outside the run's sandbox".into(),
    });
    let mut s = open_silk(cx, &silk);

    // The inbox draws the question, and the client lists it.
    assert!(s.vcx.debug_bounds("silk.decision_inbox").is_some());
    assert!(s.vcx.debug_bounds("silk.inbox.d1").is_some(), "the open decision is a row");
    let listed = call(&mut s, "silk.decisions.list", json!({}));
    let rows = listed.as_array().expect("a list");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], "d1");
    assert_eq!(rows[0]["tool"], "write_file");
    assert_eq!(rows[0]["floor"], "write", "the tree's badge, not the enum's name");

    // ... and answering it resolves the ticket.
    let answered = call(&mut s, "silk.decisions.answer", json!({"request_id": "d1", "decision": "allow_run"}));
    assert_eq!(answered, json!({"ok": true}));
    assert_eq!(ticket.answered(), Some(Decision::AllowRun), "the ticket saw the answer");
    assert_eq!(call(&mut s, "silk.decisions.list", json!({})), json!([]), "nothing waits now");

    // The runtime's status is the shell's too: one `Arc`, one snapshot.
    let status = call(&mut s, "silk.runtime.status", json!({}));
    assert_eq!(status["root"], json!(silk.runtime().config.root.display().to_string()));
}

#[gpui_kit::test]
fn view_select_view_focus_and_the_relaunch_banner_follow_the_events(cx: &mut TestAppContext) {
    let silk = Silk::new("view");
    let mut s = open_silk(cx, &silk);
    let a = add(&mut s, "silk.agent", [40.0, 40.0], json!({}));
    let b = add(&mut s, "silk.chat_display", [420.0, 40.0], json!({}));
    assert!(s.view.read_with(&s.vcx, |w, _| w.selected_uids().is_empty()), "nothing selected yet");

    // §17.3: `view.select` selects what it names, as a click would.
    call(&mut s, "view.select", json!({"uids": [&a]}));
    refresh(&mut s);
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.selected_uids()), vec![a.clone()], "the agent is selected");

    // ... and a selection naming a node that is gone is refused, not drawn.
    let refused = s.view.update(&mut s.vcx, |w, _| w.canvas.client.call("view.select", json!({"uids": ["gone"]})));
    let refused = refused.expect_err("an unknown uid is refused");
    assert!(refused.message.contains("gone"), "{}", refused.message);
    refresh(&mut s);
    assert_eq!(
        s.view.read_with(&s.vcx, |w, _| w.selected_uids()),
        vec![a.clone()],
        "the selection the last good call made stands"
    );

    // `view.focus` selects the node and brings it into view.
    call(&mut s, "view.focus", json!({"uid": &b}));
    refresh(&mut s);
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.selected_uids()), vec![b.clone()], "the display is selected");
    assert!(s.vcx.debug_bounds(leak(format!("node:{b}"))).is_some(), "and drawn");

    // §17.3 / D79: a relaunch request is a banner, never a restart.
    call(&mut s, "app.request_relaunch", json!({"reason": "load new WASM suite"}));
    refresh(&mut s);
    assert_eq!(
        s.view.read_with(&s.vcx, |w, _| w.relaunch_banner().map(str::to_string)),
        Some("load new WASM suite".to_string())
    );
    assert!(s.vcx.debug_bounds("banner:relaunch").is_some(), "the banner is drawn");
    assert!(s.vcx.debug_bounds("banner:relaunch:restart").is_some());
    assert!(s.vcx.debug_bounds("banner:relaunch:dismiss").is_some());

    // Not now: it goes, and nothing was asked of the launcher.
    click(&mut s, "banner:relaunch:dismiss".into());
    assert!(s.view.read_with(&s.vcx, |w, _| w.relaunch_banner().is_none()), "Not now drops the banner");
    assert!(s.view.read_with(&s.vcx, |w, _| w.relaunch_intent().is_none()), "and records nothing");
    assert!(s.vcx.debug_bounds("banner:relaunch").is_none(), "the banner is gone");

    // Restart: the intent is recorded (a launcher restarts Weave) and the
    // banner goes — no window is closed and nothing is spawned here.
    call(&mut s, "app.request_relaunch", json!({"reason": "load new WASM suite"}));
    refresh(&mut s);
    click(&mut s, "banner:relaunch:restart".into());
    assert!(s.view.read_with(&s.vcx, |w, _| w.relaunch_banner().is_none()), "Restart drops the banner");
    assert_eq!(
        s.view.read_with(&s.vcx, |w, _| w.relaunch_intent().map(str::to_string)),
        Some("load new WASM suite".to_string()),
        "and records why"
    );
    assert!(s.vcx.debug_bounds("banner:relaunch").is_none());
}

#[gpui_kit::test]
fn a_saved_silk_node_reopens_without_its_extensions(cx: &mut TestAppContext) {
    let silk = Silk::new("fallback");
    let mut s = open_silk(cx, &silk);
    let value = json!({"enabled": ["read_file"], "search": "read"});
    let uid = add(&mut s, "silk.toolbox", [40.0, 40.0], json!({"enabled_tools": value.clone()}));
    assert!(s.vcx.debug_bounds("silk.control.tool_tree").is_some(), "the link draws it here");
    let saved = call(&mut s, "session.save", json!({}))["text"].as_str().expect("a session").to_string();

    // The same document in a window with no Silk renderers: the row is the
    // opaque fallback shell, and it draws rather than panics.
    let mut plain = open(cx, Silk::new("fallback-plain").client(), ExtensionRegistry::new());
    call(&mut plain, "session.load", json!({"text": saved}));
    refresh(&mut plain);
    assert!(plain.vcx.debug_bounds(leak(format!("node:{uid}"))).is_some(), "the node is drawn");
    assert!(plain.vcx.debug_bounds("silk.control.tool_tree").is_none(), "no Silk control without Silk");
    let fallback = format!("node-field:{uid}:enabled_tools:opaque");
    assert!(plain.vcx.debug_bounds(leak(fallback.clone())).is_some(), "{fallback}: the fallback row");
    assert_eq!(param(&mut plain, &uid, "enabled_tools"), value, "the saved value survives");
}
