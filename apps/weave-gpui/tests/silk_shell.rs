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
use serde_json::{Value as J, json};
use weave_gpui::weave_gpui_ext::ExtensionRegistry;
use weave_gpui::{CanvasController, WeaveWindow};
use weave_silk::gpui::{cached_views_for as cached_silk_views, clear_cached_views};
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
    /// Silk's 53 kinds, its 23 port types and the `silk.*` namespace.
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
    clear_cached_views();
    open_again(cx, client, extensions)
}

/// [`open`] without the clearing: a second window of one test's `App`, which
/// must keep the first window's views (that is what it is about).
fn open_again(cx: &mut TestAppContext, client: Local, extensions: ExtensionRegistry) -> Shell {
    cx.update(gpui_kit::init);
    let win: WindowHandle<WeaveWindow> = cx.add_window(move |_w, _cx| {
        WeaveWindow::open(Box::new(client)).expect("opens").with_extensions(extensions)
    });
    let view = win.root(cx).unwrap();
    let vcx = VisualTestContext::from_window(win.into(), cx);
    vcx.run_until_parked();
    Shell { view, vcx }
}

/// The window a shell is drawn in: what the Silk caches are keyed by.
fn window_of(s: &mut Shell) -> gpui_kit::WindowId {
    s.vcx.update(|window, _| window.window_handle().window_id())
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
    s.view.update(&mut s.vcx, |w, cx| CanvasController::new(w).sync(cx));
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

    // All 53 kinds are placeable: the session carries Silk, not just its views.
    let kinds = silk_kinds(&mut s);
    let expected = weave_silk::declarations().len();
    assert!(expected >= 39, "expected >= 39 Silk kinds, got {expected}");
    assert_eq!(kinds.len(), expected, "all Silk kinds, {kinds:?}");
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
    let answered =
        call(&mut s, "silk.decisions.answer", json!({"request_id": "d1", "decision": "allow_run"}));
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
    let refused =
        s.view.update(&mut s.vcx, |w, _| w.canvas.client.call("view.select", json!({"uids": ["gone"]})));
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
    assert_eq!(
        s.view.read_with(&s.vcx, |w, _| w.selected_uids()),
        vec![b.clone()],
        "the display is selected"
    );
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

// ── §18 / §20 M-S9d: the v7 fixtures, the V6 guard, and approvals ─────────

/// A file under the Weave worktree's root (`apps/weave-gpui`'s second
/// parent): Silk's fixtures and the crates' V6 fixtures both live there.
fn repo_file(rel: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(rel)
}

/// A fixture's text, read whole.
fn fixture(rel: &str) -> String {
    let path = repo_file(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Take the session into the canvas and bring the whole graph into view, as
/// `Fit` does: a fixture lays its nodes out on a canvas wider than a test
/// window.
fn fit(s: &mut Shell) {
    refresh(s);
    let view = s.view.clone();
    let fit = weave_gpui::MenuCommand::Action(weave_view::actions::FIT);
    s.vcx.update(|window, cx| view.update(cx, |w, cx| w.dispatch_menu_command(fit, window, cx)));
    s.vcx.update(|w, _| w.refresh());
    s.vcx.run_until_parked();
}

/// Sleep past the dock's snapshot window and repaint: a question opened, or
/// answered, on the runtime rather than through the window reaches the views the
/// way one asked mid-run does — a re-read of the snapshot, which is at most
/// 100 ms old by design.
fn settle(s: &mut Shell) {
    std::thread::sleep(std::time::Duration::from_millis(150));
    refresh(s);
}

/// Every node of a `session.load` or `graph.describe` answer: `(uid, kind)`.
fn nodes_of(described: &J) -> Vec<(String, String)> {
    described["nodes"]
        .as_array()
        .expect("a node list")
        .iter()
        .map(|node| {
            (
                node["uid"].as_str().expect("a uid").to_string(),
                node["kind"].as_str().expect("a kind").to_string(),
            )
        })
        .collect()
}

/// Every wire, as a sorted list of `[src, output, dst, input]`.
fn wires_of(described: &J) -> Vec<Vec<String>> {
    let mut wires: Vec<Vec<String>> = described["wires"]
        .as_array()
        .expect("a wire list")
        .iter()
        .map(|wire| {
            wire.as_array()
                .expect("a wire")
                .iter()
                .map(|part| part.as_str().expect("a wire part").to_string())
                .collect()
        })
        .collect();
    wires.sort();
    wires
}

/// Every parameter a node holds, as `node.describe` reads them.
fn params_of(s: &mut Shell, uid: &str) -> J {
    call(s, "node.describe", json!({ "uid": uid }))["params"].clone()
}

/// The `x-silk.*` control rows a kind declares, as `(field, widget kind)`.
fn silk_controls(kind: &str) -> Vec<(String, String)> {
    let declaration = weave_silk::declaration(kind).unwrap_or_else(|| panic!("{kind}: no declaration"));
    declaration
        .controls
        .iter()
        .filter(|control| control.kind.starts_with("x-silk."))
        .filter_map(|control| Some((control.name.clone()?, control.kind.clone())))
        .collect()
}

/// The four native v7 fixtures, and what each one draws beyond its nodes: its
/// Form R bodies and the Form C controls its kinds carry (§15.1's rows).
const V7_SHELLS: [(&str, &[&str], &[&str]); 4] = [
    ("prompt_agent_chat", &["silk.agent_body", "silk.prompt_composer"], &["silk.control.model_picker"]),
    (
        "toolbox_role_agent",
        &["silk.agent_body"],
        &[
            "silk.control.tool_tree",
            "silk.control.hook_popover",
            "silk.control.toolchain_list",
            "silk.control.preset_bar",
        ],
    ),
    ("orchestrator_workers", &["silk.agent_body", "silk.prompt_composer"], &[]),
    ("classifier_kg_pipeline", &[], &["silk.control.preset_bar", "silk.control.bands_table"]),
];

#[gpui_kit::test]
fn v7_silk_fixtures_open_draw_and_round_trip(cx: &mut TestAppContext) {
    let silk = Silk::new("fixtures");
    for (name, bodies, controls) in V7_SHELLS {
        let text = fixture(&format!("crates/weave-silk/tests/fixtures/v7/{name}.weave"));
        let mut s = open_silk(cx, &silk);

        // The session opens with nothing on the floor, and every node of it draws.
        let loaded = call(&mut s, "session.load", json!({ "text": text }));
        drawn_by(&mut s, name, &loaded, bodies, controls);
        let opened = call(&mut s, "graph.describe", json!({}));
        let before = (nodes_of(&opened), wires_of(&opened));
        assert!(!before.1.is_empty(), "{name}: the fixture wires its nodes");
        let values: Vec<(String, J)> = loaded["nodes"]
            .as_array()
            .expect("a node list")
            .iter()
            .map(|node| {
                let uid = node["uid"].as_str().expect("a uid").to_string();
                let params = params_of(&mut s, &uid);
                (uid, params)
            })
            .collect();

        // Saved, opened by a window of its own, and drawn again — the reopened
        // document is a document, not a list of ghosts: every node, every body
        // and every control draws here too, with no hang in the sync that reads
        // it back (M-S9d Wave 2b).
        let saved = call(&mut s, "session.save", json!({}))["text"].as_str().expect("a session").to_string();
        // The file is closed before it is opened again, as a person does.
        drop(s);
        let mut fresh = open_silk(cx, &silk);
        let reopened = call(&mut fresh, "session.load", json!({ "text": saved }));
        drawn_by(&mut fresh, name, &reopened, bodies, controls);
        // The reopened session holds the same graph: the same nodes, kind for
        // kind, the same wires port for port, and every saved value as it was.
        assert_eq!(nodes_of(&reopened), before.0, "{name}: the same nodes, kind for kind");
        let again = call(&mut fresh, "graph.describe", json!({}));
        assert_eq!(wires_of(&again), before.1, "{name}: the same wires, port for port");
        for (uid, params) in values {
            // Each read here is a frame of its own: the values the window shows
            // are the values it re-read, not a snapshot from before the redraw.
            assert_eq!(params_of(&mut fresh, &uid), params, "{name}: {uid}'s saved values");
            assert!(
                fresh.vcx.debug_bounds(leak(format!("node:{uid}"))).is_some(),
                "{name}: {uid} is still drawn after the reads"
            );
        }
    }
}

/// Two windows of one `App`, the same document — the same node uids, the same
/// `x-silk.*` rows — each drawing from its own session, and never the other's
/// views (M-S9d Wave 2b).
///
/// The Silk view caches are thread-locals keyed by what they draw (a body by its
/// node, a control by its node and field, a dock by its id). A key of the uid
/// alone is *two windows' one view*: drawing it in the second window notifies the
/// first, which draws and notifies the second back — a repaint loop that never
/// parks, and one window's edits reaching the other's session. The key carries
/// the window id for that reason ([`weave_silk::gpui::register_extensions`]'s
/// renderers), and this test is what holds it: both fits return, both windows
/// draw every node, and an edit in one window is not in the other.
#[gpui_kit::test]
fn two_windows_of_the_same_document_keep_their_own_views(cx: &mut TestAppContext) {
    let silk = Silk::new("two-windows");
    let name = "toolbox_role_agent";
    let text = fixture(&format!("crates/weave-silk/tests/fixtures/v7/{name}.weave"));
    let bodies = ["silk.agent_body"];
    let controls = [
        "silk.control.tool_tree",
        "silk.control.hook_popover",
        "silk.control.toolchain_list",
        "silk.control.preset_bar",
    ];

    // The first window opens the document and draws it.
    let mut a = open_silk(cx, &silk);
    let first = call(&mut a, "session.load", json!({ "text": text }));
    drawn_by(&mut a, name, &first, &bodies, &controls);
    let uids: Vec<String> = first["nodes"]
        .as_array()
        .expect("a node list")
        .iter()
        .map(|node| node["uid"].as_str().expect("a uid").to_string())
        .collect();

    // A second window opens the same document: the same uids, its own session
    // (and this one clears the caches the first window's views live in).
    let mut b = open_silk(cx, &silk);
    let second = call(&mut b, "session.load", json!({ "text": text }));
    drawn_by(&mut b, name, &second, &bodies, &controls);

    // The first window draws again, from views rebuilt after that clear, and
    // neither window's fit has hung on the other's repaints.
    drawn_by(&mut a, name, &first, &bodies, &controls);
    for uid in &uids {
        for (shell, which) in [(&mut a, "a"), (&mut b, "b")] {
            assert!(
                shell.vcx.debug_bounds(leak(format!("node:{uid}"))).is_some(),
                "{uid} is drawn in window {which}"
            );
            assert!(
                !shell.view.read_with(&shell.vcx, |w, _| w.canvas.is_ghost(uid)),
                "{uid} is a ghost in window {which}"
            );
        }
    }

    // Each window's views read its own session: a node added in one is not in the
    // other, and only the window that added it draws it.
    let added = call(&mut a, "node.add", json!({ "kind": "silk.chat_display", "pos": [40.0, 900.0] }))["uid"]
        .as_str()
        .expect("a uid")
        .to_string();
    fit(&mut a);
    fit(&mut b);
    let counts =
        |s: &mut Shell| call(s, "graph.describe", json!({}))["nodes"].as_array().map(Vec::len).unwrap_or(0);
    assert_eq!(counts(&mut a), uids.len() + 1, "the node is in the window that added it");
    assert_eq!(counts(&mut b), uids.len(), "and not in the other window's session");
    assert!(a.vcx.debug_bounds(leak(format!("node:{added}"))).is_some(), "window a draws it");
    assert!(b.vcx.debug_bounds(leak(format!("node:{added}"))).is_none(), "window b does not");

    // And the nodes both windows hold are still drawn, each with its own values.
    for uid in &uids {
        assert!(a.vcx.debug_bounds(leak(format!("node:{uid}"))).is_some(), "{uid} still drawn in a");
        assert!(b.vcx.debug_bounds(leak(format!("node:{uid}"))).is_some(), "{uid} still drawn in b");
    }
}

/// Closing one of two windows gives its Silk views back, and leaves the other
/// window drawing (M-S9d, the per-window cleanup).
///
/// The caches are thread-locals keyed by window, so nothing gave a closed
/// window's entries back: a shell that opened and closed documents kept every
/// closed window's transcripts, control rows, docks and — through the backend
/// each view reads — its session, until the process exited. The registry's
/// window-close hook runs `weave_silk::gpui::prune_window` when the view is
/// told its window closed, and this is what holds it: window 1's entries go,
/// window 2's stay, and window 2 still draws and still edits its own document.
///
/// What the prune frees is that module's: the keys, the `Entity` handles and the
/// `Rc` backends. A Silk view keeps itself alive (`AgentBodyView::subscribe`,
/// and every control's, captures `cx.entity()` in a subscription it stores), so
/// the graph behind a view is silk-gpui's to release;
/// `weave-silk`'s `a_host_that_prunes_while_being_dropped_does_not_panic` is
/// where a host's own release, through this same prune, is held.
#[gpui_kit::test]
fn closing_one_window_frees_its_views_and_the_other_keeps_drawing(cx: &mut TestAppContext) {
    let silk = Silk::new("window-close");
    let name = "toolbox_role_agent";
    let text = fixture(&format!("crates/weave-silk/tests/fixtures/v7/{name}.weave"));
    let bodies = ["silk.agent_body"];
    let controls = [
        "silk.control.tool_tree",
        "silk.control.hook_popover",
        "silk.control.toolchain_list",
        "silk.control.preset_bar",
    ];

    // Window 1's registry additionally counts what the window tells it: the
    // hooks are the extensions' way of hearing a window close, and Silk's
    // `prune_window` is one of them.
    let closed: Arc<std::sync::Mutex<Vec<gpui_kit::WindowId>>> = Arc::default();
    let mut counting = weave_gpui::default_extensions();
    counting.register_window_closed({
        let closed = closed.clone();
        move |window| closed.lock().expect("the lock").push(window)
    });

    // Two windows of the same document: same uids, same Form R bodies, Form C
    // controls and docks (the decision inbox opens itself), two sessions.
    let mut a = open(cx, silk.client(), counting);
    let first = call(&mut a, "session.load", json!({ "text": text }));
    drawn_by(&mut a, name, &first, &bodies, &controls);
    let mut b = open_again(cx, silk.client(), weave_gpui::default_extensions());
    let second = call(&mut b, "session.load", json!({ "text": text }));
    drawn_by(&mut b, name, &second, &bodies, &controls);
    // Window 1 draws again, from its own session's views.
    drawn_by(&mut a, name, &first, &bodies, &controls);

    let (window_a, window_b) = (window_of(&mut a), window_of(&mut b));
    assert_ne!(window_a, window_b, "two windows, two ids");
    let cached_a: usize = cached_silk_views(window_a);
    let cached_b: usize = cached_silk_views(window_b);
    assert!(cached_a >= 13, "{cached_a}: window 1 caches its bodies, controls and docks");
    assert!(cached_b >= 13, "{cached_b}: and so does window 2, under its own id");
    // Window 1 closes. GPUI runs its window-closed observers on this thread,
    // once the window is gone, and the registry's hook prunes window 1's
    // entries: every cached view, the control values, and the backend holding
    // its extension host.
    a.vcx.update(|window, _| window.remove_window());
    a.vcx.run_until_parked();
    assert_eq!(*closed.lock().expect("the lock"), [window_a], "window 1's close reached the hooks, once");

    assert_eq!(cached_silk_views(window_a), 0, "window 1's entries are gone");
    assert_eq!(
        cached_silk_views(window_b),
        cached_b,
        "window 2 keeps every entry of its own: the prefix carries the dot"
    );
    assert_eq!(cx.windows().len(), 1, "the app has one window left");

    // Window 2 still draws the document it holds, still draws what it adds, and
    // reads its own session: nothing of window 1's closed session reached it.
    let uids: Vec<String> = second["nodes"]
        .as_array()
        .expect("a node list")
        .iter()
        .map(|node| node["uid"].as_str().expect("a uid").to_string())
        .collect();
    for uid in &uids {
        let bounds = b.vcx.debug_bounds(leak(format!("node:{uid}")));
        assert!(bounds.is_some(), "{uid} is still drawn in window 2");
        assert!(!b.view.read_with(&b.vcx, |w, _| w.canvas.is_ghost(uid)), "{uid} is not a ghost in window 2");
    }
    let added = call(&mut b, "node.add", json!({ "kind": "silk.chat_display", "pos": [40.0, 900.0] }))["uid"]
        .as_str()
        .expect("a uid")
        .to_string();
    fit(&mut b);
    let drawn = b.vcx.debug_bounds(leak(format!("node:{added}")));
    assert!(drawn.is_some(), "window 2 draws after window 1 closed");
    let nodes = call(&mut b, "graph.describe", json!({}))["nodes"].as_array().map(Vec::len).unwrap_or(0);
    assert_eq!(nodes, uids.len() + 1, "window 2 still edits its own document");
    assert!(cached_silk_views(window_b) >= cached_b, "and its views are the ones it rebuilds");

    // Releasing the closed window's view is the same cleanup, not a second
    // one: the close already told the hooks, and `WeaveWindow`'s release must
    // not tell them again.
    drop(a);
    b.vcx.update(|_, _| {});
    b.vcx.run_until_parked();
    assert_eq!(*closed.lock().expect("the lock"), [window_a], "the close and the release are one cleanup");
    assert_eq!(cached_silk_views(window_a), 0, "and still nothing of window 1 is cached");

    // The caches of *this* test's app go with it rather than into the next
    // test's window (the maps are thread-locals).
    clear_cached_views();
}

/// What a `session.load` answer must be, and what the window that loaded it must
/// draw: no placeholder, no dropped wire, every node, every `x-silk.*` row as its
/// own control (never the `:opaque` fallback shell), and the fixture's Form R
/// bodies and Form C controls.
fn drawn_by(s: &mut Shell, name: &str, loaded: &J, bodies: &[&str], controls: &[&str]) {
    let nodes = loaded["nodes"].as_array().expect("a node list").clone();
    assert!(!nodes.is_empty(), "{name}: the fixture holds nodes");
    assert_eq!(loaded["dropped_wires"], json!([]), "{name}: no dropped wire");
    for node in &nodes {
        assert_eq!(node["placeholder"], json!(false), "{name}: {} is a placeholder", node["uid"]);
    }
    fit(s);
    for node in &nodes {
        let uid = node["uid"].as_str().expect("a uid");
        let kind = node["kind"].as_str().expect("a kind");
        assert!(s.vcx.debug_bounds(leak(format!("node:{uid}"))).is_some(), "{name}: {uid} ({kind}) is drawn");
        assert!(!s.view.read_with(&s.vcx, |w, _| w.canvas.is_ghost(uid)), "{name}: {uid} is a ghost");
        for (field, widget) in silk_controls(kind) {
            let fallback = format!("node-field:{uid}:{field}:opaque");
            assert!(
                s.vcx.debug_bounds(leak(fallback.clone())).is_none(),
                "{name}: {uid}.{field} ({widget}) fell back to {fallback}"
            );
        }
    }
    for body in bodies {
        assert!(s.vcx.debug_bounds(leak(body.to_string())).is_some(), "{name}: {body} is drawn");
    }
    for control in controls {
        assert!(s.vcx.debug_bounds(leak(control.to_string())).is_some(), "{name}: {control} is drawn");
    }
}

#[gpui_kit::test]
fn v6_silk_session_is_rejected_while_v6_library_still_opens(cx: &mut TestAppContext) {
    let silk = Silk::new("v6");
    let mut s = open_silk(cx, &silk);
    let agent = add(&mut s, "silk.agent", [40.0, 40.0], json!({}));
    let constant = add(&mut s, "weave.core.constant", [420.0, 40.0], json!({}));
    let before = call(&mut s, "graph.describe", json!({}));

    // A V6 Silk session: two classes v7 does not migrate.
    let legacy = json!({
        "format": "weave-document-1",
        "nodes": [
            {"id": "v6-agent", "class": "SilkAgentNode",
             "document": {"uid": "v6-agent", "class": "SilkAgentNode"}},
            {"id": "v6-gguf", "class": "GGUFLNode",
             "document": {"uid": "v6-gguf", "class": "GGUFLNode"}},
        ],
        "connections": [], "groups": [],
    })
    .to_string();
    let refused = s
        .view
        .update(&mut s.vcx, |w, _| w.canvas.client.call("session.load", json!({ "text": legacy })))
        .expect_err("a V6 Silk session is refused");
    for needle in ["SilkAgentNode", "silk.agent", "GGUFLNode", "silk.gguf_loader", "legacy-qt-v0.1"] {
        assert!(refused.message.contains(needle), "{needle} is named: {}", refused.message);
    }
    assert!(!refused.message.contains("--legacy"), "no retired flag in the refusal: {}", refused.message);

    // The canvas is exactly as it was, and both nodes are still drawn.
    refresh(&mut s);
    assert_eq!(call(&mut s, "graph.describe", json!({})), before, "a refused load touches nothing");
    assert!(s.vcx.debug_bounds(leak(format!("node:{agent}"))).is_some(), "the agent is drawn");
    assert!(s.vcx.debug_bounds(leak(format!("node:{constant}"))).is_some(), "the Constant is drawn");

    // A V6 graph that is not Silk's opens in this same Silk-enabled window.
    let library = fixture("crates/weave-stdlib/tests/fixtures/v6_library.weave");
    let loaded = call(&mut s, "session.load", json!({ "text": library }));
    let nodes = loaded["nodes"].as_array().expect("a node list");
    assert!(!nodes.is_empty(), "the library's session holds nodes");
    for node in nodes {
        assert_eq!(node["placeholder"], json!(false), "{} is a ghost", node["uid"]);
        let kind = node["kind"].as_str().expect("a kind");
        assert!(!kind.starts_with("silk."), "{kind} is not a Silk kind");
    }
    fit(&mut s);
    for node in nodes {
        let uid = node["uid"].as_str().expect("a uid");
        assert!(s.vcx.debug_bounds(leak(format!("node:{uid}"))).is_some(), "{uid} is drawn");
        assert!(!s.view.read_with(&s.vcx, |w, _| w.canvas.is_ghost(uid)), "{uid} is a ghost");
    }
}

#[gpui_kit::test]
fn approvals_work_across_agent_strip_and_decision_inbox_dock(cx: &mut TestAppContext) {
    let silk = Silk::new("approvals");
    let mut s = open_silk(cx, &silk);
    let agent = add(&mut s, "silk.agent", [40.0, 40.0], json!({}));

    // Two questions: one the agent above asks (its run is the node, so its body's
    // strip shows it), one a worker's chain asks.
    let decisions = silk.runtime();
    let agent_ticket = decisions.decisions.open(DecisionRequest {
        id: "d-agent".into(),
        run_id: agent.clone(),
        chain: vec![agent.clone()],
        tool: "write_file".into(),
        call_id: "call-1".into(),
        args_preview: "path: notes.md".into(),
        floor: Floor::Mutating,
        reason: "writing notes.md outside the run's sandbox".into(),
    });
    let worker_ticket = decisions.decisions.open(DecisionRequest {
        id: "d-worker".into(),
        run_id: "run-9".into(),
        chain: vec!["orchestrator".into(), "worker-2".into()],
        tool: "run_command".into(),
        call_id: "call-2".into(),
        args_preview: "cargo test -p weave-core".into(),
        floor: Floor::Mutating,
        reason: "a worker asks for the shell".into(),
    });
    // The two questions reach the views the way ones asked mid-run do: the
    // dock's snapshot is re-read on a write, or once it is 100 ms old.
    settle(&mut s);

    // Both rows are drawn, both questions are open, and the agent's strip shows
    // the one that belongs to it.
    assert!(s.vcx.debug_bounds("silk.decision_inbox").is_some(), "the inbox is drawn");
    assert!(s.vcx.debug_bounds("silk.inbox.d-agent").is_some(), "the agent's row");
    assert!(s.vcx.debug_bounds("silk.inbox.d-worker").is_some(), "the worker's row");
    assert_eq!(call(&mut s, "silk.decisions.list", json!({})).as_array().map(Vec::len), Some(2));
    assert!(s.vcx.debug_bounds("silk.decision_strip").is_some(), "the agent's strip is drawn");
    assert!(s.vcx.debug_bounds("silk.decision.allow_once").is_some(), "with its answers");
    assert!(s.vcx.debug_bounds("silk.decision.deny").is_some());

    // One answer through `silk.decisions.answer`: its ticket resolves, its row
    // goes, and the other question stands.
    let answered =
        call(&mut s, "silk.decisions.answer", json!({"request_id": "d-worker", "decision": "allow_run"}));
    assert_eq!(answered, json!({ "ok": true }));
    assert_eq!(worker_ticket.answered(), Some(Decision::AllowRun), "the worker's ticket saw it");
    assert_eq!(agent_ticket.answered(), None, "the agent's question is still open");
    settle(&mut s);
    assert!(s.vcx.debug_bounds("silk.inbox.d-worker").is_none(), "the answered row is gone");
    assert!(s.vcx.debug_bounds("silk.inbox.d-agent").is_some(), "the open one is drawn");
    let listed = call(&mut s, "silk.decisions.list", json!({}));
    assert_eq!(listed.as_array().expect("a list").len(), 1, "{listed}");
    assert_eq!(listed[0]["id"], "d-agent");

    // The strip drew nothing while the worker's question was answered: the
    // agent's own question is still on it, with its four answers.
    assert!(s.vcx.debug_bounds("silk.decision_strip").is_some(), "the agent's strip is still drawn");
    assert!(s.vcx.debug_bounds("silk.decision.allow_once").is_some(), "with the open question's answers");

    // The last one, answered the same way, empties both views: the row goes and
    // the strip keeps its frame with no question left to answer.
    let answered =
        call(&mut s, "silk.decisions.answer", json!({"request_id": "d-agent", "decision": "allow_once"}));
    assert_eq!(answered, json!({ "ok": true }));
    assert_eq!(agent_ticket.answered(), Some(Decision::AllowOnce), "the agent's ticket saw it");
    assert_eq!(call(&mut s, "silk.decisions.list", json!({})), json!([]), "nothing waits now");
    settle(&mut s);
    assert!(s.vcx.debug_bounds("silk.inbox.d-agent").is_none(), "the last row went");
    assert!(s.vcx.debug_bounds("silk.decision_strip").is_some(), "the strip stays");
    assert!(s.vcx.debug_bounds("silk.decision.allow_once").is_none(), "with nothing left to answer");
}

// ── layout: a node encloses what it draws, and an editable box is a box ────

/// The Silk kinds drawn with a body (Form R), with controls (Form C), and the
/// one kind whose Markdown box the tests below pin down.
const SILK_FORM_R: [&str; 3] = ["silk.agent", "silk.orchestrator", "silk.prompt"];
const SILK_FORM_C: [&str; 9] = [
    "silk.classifier",
    "silk.ensemble",
    "silk.inference_settings",
    "silk.mcp_aggregator",
    "silk.model",
    "silk.role",
    "silk.toolbox",
    "silk.toolchain",
    "silk.toolset",
];

/// The drawn bounds of *selector*, or a panic naming it.
fn bounds(s: &mut Shell, selector: String) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    let found = s.vcx.debug_bounds(leak(selector.clone()));
    found.unwrap_or_else(|| panic!("nothing drawn as {selector}"))
}

/// *b* as `(left, right, top, bottom)` in window pixels.
fn edges(b: gpui_kit::Bounds<gpui_kit::Pixels>) -> (f32, f32, f32, f32) {
    (f32::from(b.left()), f32::from(b.right()), f32::from(b.top()), f32::from(b.bottom()))
}

/// The debug selector of a silk-gpui control, from its `x-silk.*` kind.
fn control_selector(kind: &str) -> String {
    let drawn = match kind {
        "x-silk.tool_tree" => "tool_tree",
        "x-silk.hooks" => "hook_popover",
        "x-silk.preset" => "preset_bar",
        "x-silk.toolchains" => "toolchain_list",
        "x-silk.bands" => "bands_table",
        "x-silk.model_picker" => "model_picker",
        other => panic!("{other}: no selector known"),
    };
    format!("silk.control.{drawn}")
}

/// Whether *kind*'s body takes the node's whole body, leaving no form rows
/// beside it (a `Full` body renderer).
fn full_body(s: &Shell, kind: &str) -> bool {
    use weave_gpui::weave_gpui_ext::BodyPlacement;
    s.view.read_with(&s.vcx, |w, _| {
        w.extensions().body_renderer(kind).is_some_and(|b| b.placement() == BodyPlacement::Full)
    })
}

/// The keys of the rows a node's form draws, in the order it draws them.
fn field_keys(s: &Shell, uid: &str) -> Vec<String> {
    s.view.read_with(&s.vcx, |w, _| {
        w.canvas
            .form(uid)
            .map(|f| f.fields.into_iter().filter(|f| f.visible).map(|f| f.name.unwrap_or(f.kind)).collect())
            .unwrap_or_default()
    })
}

/// Centre *uid* in the canvas and drop the selection again: the canvas culls
/// what is off screen, and a selected node is drawn twice (canvas and
/// inspector), which would leave two copies of its controls in the frame.
fn show(s: &mut Shell, uid: &str) {
    call(s, "view.focus", json!({ "uid": uid }));
    refresh(s);
    s.view.update(&mut s.vcx, |w, _| w.canvas.selection.clear());
    s.vcx.update(|w, _| w.refresh());
    s.vcx.run_until_parked();
}

#[gpui_kit::test]
fn every_silk_form_r_and_form_c_node_encloses_its_controls_and_body_without_overlap(cx: &mut TestAppContext) {
    let silk = Silk::new("enclosure");
    let mut s = open_silk(cx, &silk);

    // All 53 kinds place: each far from its neighbours, so the canvas draws
    // only the one a test looks at (it culls what is off screen).
    let kinds = silk_kinds(&mut s);
    assert_eq!(kinds.len(), weave_silk::declarations().len(), "{kinds:?}");
    // Every Form R kind and every Form C kind is one of them.
    for kind in SILK_FORM_R.iter().chain(SILK_FORM_C.iter()) {
        assert!(kinds.iter().any(|k| k == kind), "{kind} is a Silk kind");
    }
    let mut placed: Vec<(String, String)> = Vec::new();
    for (i, kind) in kinds.iter().enumerate() {
        let at = [40.0 + 2400.0 * i as f64, 40.0];
        let uid = add(&mut s, kind, at, json!({}));
        placed.push((uid, kind.clone()));
    }

    // Everything wrong with every node, reported at once.
    let mut problems: Vec<String> = Vec::new();
    type Rect = (f32, f32, f32, f32);
    let outside = |problems: &mut Vec<String>, what: String, b: Rect, node: Rect, top: f32| {
        let (b_left, b_right, b_top, b_bottom) = b;
        let (left, right, _, bottom) = node;
        if b_left < left - 1.0 || b_right > right + 1.0 {
            problems
                .push(format!("{what} is outside its node across: {b_left}..{b_right} in {left}..{right}"));
        }
        if b_top < top - 1.0 {
            problems.push(format!("{what} starts above {top}: {b_top}"));
        }
        if b_bottom > bottom + 1.0 {
            problems.push(format!("{what} ends below its node: {b_bottom} > {bottom}"));
        }
    };

    for (uid, kind) in &placed {
        show(&mut s, uid);
        let node = bounds(&mut s, format!("node:{uid}"));
        let (left, right, node_top, bottom) = edges(node);
        let node_rect = (left, right, node_top, bottom);
        assert!(s.vcx.debug_bounds(leak(format!("node:{uid}"))).is_some(), "{kind} is drawn");
        let header_bottom = edges(bounds(&mut s, format!("header:{uid}"))).3;
        if header_bottom <= node_top {
            problems.push(format!("{kind}: the header is not at the top of its node"));
        }

        // Every row of its form is drawn, inside the node's box, below the
        // header, and clear of the row above it.
        let mut above: Option<(String, f32)> = None;
        let rows = if full_body(&s, kind) { Vec::new() } else { field_keys(&s, uid) };
        for key in rows {
            let row = edges(bounds(&mut s, format!("node-field:{uid}:{key}")));
            outside(&mut problems, format!("{kind}: {key}"), row, node_rect, header_bottom);
            if let Some((above_key, above_bottom)) = above.as_ref().filter(|(_, b)| *b > row.2 + 1.0) {
                problems
                    .push(format!("{kind}: {key} overlaps {above_key} above it: {above_bottom} > {}", row.2));
            }
            above = Some((key.clone(), row.3));
        }

        // A body (Form R) is inside the node too, below the rows above it.
        if SILK_FORM_R.contains(&kind.as_str()) {
            let body = edges(bounds(&mut s, format!("node-body:{uid}")));
            outside(&mut problems, format!("{kind}: its body"), body, node_rect, header_bottom);
            if let Some((above_key, above_bottom)) = above.as_ref().filter(|(_, b)| *b > body.2 + 1.0) {
                problems.push(format!("{kind}: its body overlaps {above_key}: {above_bottom} > {}", body.2));
            }
        }

        // A custom control (Form C) is inside the node, below the header and
        // inside its own row -- never centred in a field row and hanging out.
        for (field, control) in silk_controls(kind) {
            let name = control_selector(&control);
            let drawn = edges(bounds(&mut s, name.clone()));
            outside(&mut problems, format!("{kind}: {name}"), drawn, node_rect, header_bottom);
            let row = edges(bounds(&mut s, format!("node-field:{uid}:{field}")));
            if drawn.0 < row.0 - 1.0 || drawn.1 > row.1 + 1.0 {
                problems.push(format!(
                    "{kind}: {name} is outside its row across: {}..{} in {}..{}",
                    drawn.0, drawn.1, row.0, row.1
                ));
            }
            if drawn.2 < row.2 - 1.0 || drawn.3 > row.3 + 1.0 {
                problems.push(format!(
                    "{kind}: {name} is {} px too tall for its row (its preferred height is too small): {}..{} in {}..{}",
                    drawn.3 - row.3,
                    drawn.2,
                    drawn.3,
                    row.2,
                    row.3
                ));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{} parts of {} nodes draw outside themselves:\n{}",
        problems.len(),
        placed.len(),
        problems.join("\n")
    );
}

#[gpui_kit::test]
fn editable_markdown_textbox_is_always_visible_with_placeholder(cx: &mut TestAppContext) {
    let silk = Silk::new("markdown-textbox");
    let mut s = open_silk(cx, &silk);
    let uid = add(&mut s, "silk.worker", [40.0, 40.0], json!({}));
    refresh(&mut s);

    // The box is drawn before anything is clicked into it, inside the node,
    // with room in both directions.
    let node = bounds(&mut s, format!("node:{uid}"));
    let (left, right, _, bottom) = edges(node);
    let view = format!("node-field:{uid}:description:markdown:view");
    let boxed = bounds(&mut s, view.clone());
    let (b_left, b_right, b_top, b_bottom) = edges(boxed);
    assert!(b_right - b_left > 20.0 && b_bottom - b_top > 20.0, "the box has a size: {b_right} x {b_bottom}");
    assert!(b_left >= left - 1.0 && b_right <= right + 1.0, "the box is inside its node");
    assert!(b_bottom <= bottom + 1.0);

    // Empty, it shows the grey hint -- inside the box, not floating.
    assert_eq!(param(&mut s, &uid, "description"), json!(""));
    let hint = format!("node-field:{uid}:description:markdown:placeholder");
    let hinted = bounds(&mut s, hint.clone());
    let (h_left, h_right, h_top, h_bottom) = edges(hinted);
    assert!(h_left >= b_left - 1.0 && h_right <= b_right + 1.0, "the hint is inside the box across");
    assert!(h_top >= b_top - 1.0 && h_bottom <= b_bottom + 1.0, "the hint is inside the box down");

    // A click opens the source, and the hint gives way to it.
    let source = format!("node-field:{uid}:description:markdown:source");
    click(&mut s, view.clone());
    assert!(s.vcx.debug_bounds(leak(source.clone())).is_some(), "the source to edit");
    assert!(s.vcx.debug_bounds(leak(hint.clone())).is_none(), "the hint made way");

    // Typing replaces it, live and on leaving.
    s.vcx.simulate_keystrokes("ctrl-a");
    s.vcx.simulate_input("researches the web");
    s.vcx.run_until_parked();
    assert_eq!(param(&mut s, &uid, "description"), json!("researches the web"), "sent while typing");
    click(&mut s, format!("header:{uid}"));
    refresh(&mut s);
    assert!(s.vcx.debug_bounds(leak(source)).is_none(), "the source closed");
    assert_eq!(param(&mut s, &uid, "description"), json!("researches the web"), "committed on leaving");
    assert!(s.vcx.debug_bounds(leak(view.clone())).is_some(), "rendered again, in its box");
    assert!(s.vcx.debug_bounds(leak(hint)).is_none(), "and no hint once it holds text");
}
