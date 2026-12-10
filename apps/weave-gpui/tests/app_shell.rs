// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A compiled Weave graph as a standalone GPUI desktop application (M7.2,
//! `weave-dev compile --target app`): the M7.2 gate's headless shell test.
//!
//! Everything here runs in GPUI's test platform -- real layout, real hit
//! testing, simulated input -- on a native document in this process, with no
//! `silk` feature at all (`cargo test -p weave-gpui --test app_shell`):
//!
//! * no canvas chrome is ever built: no `canvas`, no `tool:*` of the editor's
//!   toolbar, no `rev N *`, only the app bar;
//! * every mirrored surface is a panel of its own, drawn from the graph's
//!   forms, so a parameter edited there commits, `Run` evaluates, a
//!   `MarkdownDisplayNode`'s display updates and a `TextFileSaveNode`'s
//!   `Action` button writes its file;
//! * a two-section app (`--auto-surface`'s `inputs` + `outputs`) is a
//!   two-pane horizontal split, each section stacked in `order`;
//! * the window closes cleanly: `Window::remove_window` and a parked app.

use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext, WindowHandle};
use serde_json::{Value as J, json};
use weave_gpui::{AppShellConfig, AppSurface, CanvasController, WeaveWindow};
use weave_view::{Client, Local};

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

struct Shell {
    view: Entity<WeaveWindow>,
    vcx: VisualTestContext,
}

/// Open *config*'s compiled app over *client*: what a generated `main` does,
/// without the window loop.
fn open_app(cx: &mut TestAppContext, client: Box<dyn Client>, config: AppShellConfig) -> Shell {
    cx.update(gpui_kit::init);
    let win: WindowHandle<WeaveWindow> =
        cx.add_window(move |_w, _cx| WeaveWindow::open_app(client, config).expect("a compiled app opens"));
    let view = win.root(cx).unwrap();
    let vcx = VisualTestContext::from_window(win.into(), cx);
    vcx.run_until_parked();
    Shell { view, vcx }
}

fn call(s: &mut Shell, method: &str, params: J) -> J {
    s.view
        .update(&mut s.vcx, |w, _| w.canvas.client.call(method, params))
        .unwrap_or_else(|e| panic!("{method}: {e}"))
}

/// Repaint and let layout settle.
fn refresh(s: &mut Shell) {
    s.view.update(&mut s.vcx, |w, cx| CanvasController::new(w).sync(cx));
    s.vcx.update(|w, _| w.refresh());
    s.vcx.run_until_parked();
}

/// A node of the session behind the window's client; its uid.
fn add(client: &mut dyn Client, kind: &str, pos: [f64; 2], params: J) -> String {
    client.call("node.add", json!({ "kind": kind, "pos": pos, "params": params })).expect("node.add")["uid"]
        .as_str()
        .expect("a uid")
        .to_string()
}

fn wire(client: &mut dyn Client, src: &str, output: &str, dst: &str, input: &str) {
    client
        .call("wire.connect", json!({ "src": src, "output": output, "dst": dst, "input": input }))
        .expect("wire.connect");
}

/// A field of node *uid*'s form, by name.
fn field_of(s: &mut Shell, uid: &str, name: &str) -> weave_view::form::Field {
    s.view.read_with(&s.vcx, |w, _| {
        w.canvas
            .form(uid)
            .unwrap_or_else(|| panic!("{uid}: no form"))
            .fields
            .into_iter()
            .find(|f| f.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("{uid}: no field {name}"))
    })
}

/// Click what *selector* names.
fn click(s: &mut Shell, selector: String) {
    let at = s
        .vcx
        .debug_bounds(leak(selector.clone()))
        .unwrap_or_else(|| panic!("nothing drawn as {selector}"))
        .center();
    s.vcx.simulate_click(at, Modifiers::none());
    s.vcx.run_until_parked();
    // The button's click asks the view for another frame: draw it.
    s.vcx.update(|w, _| w.refresh());
    s.vcx.run_until_parked();
}

fn assert_no_canvas_chrome(s: &mut Shell) {
    for selector in [
        "canvas",
        "tool:undo",
        "tool:redo",
        "tool:fit",
        "tool:arrange",
        "tool:wires",
        "tool:copy",
        "tool:paste",
        "tool:delete",
        "tool:theme",
        "inspector",
    ] {
        assert!(s.vcx.debug_bounds(selector).is_none(), "{selector}: drawn in a compiled app");
    }
    assert!(s.vcx.debug_bounds("app-bar").is_some(), "the app bar is the chrome");
    assert!(s.vcx.debug_bounds("app-title").is_some());
    assert!(s.vcx.debug_bounds("app-run").is_some());
    assert!(s.vcx.debug_bounds("app-theme").is_some());
}

#[gpui_kit::test]
fn mirrored_compute_action_and_display_app(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("weave-gpui-app-shell-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a temporary directory");
    let target = dir.join("saved.txt");

    // A mirrored pure-compute graph: a StringInputNode, a TextFileSaveNode
    // wired from it with a file to write, and a MarkdownDisplayNode of the
    // same text (M7.2's "inputs + Action saver + Display").
    let mut client = Local::native();
    let input = add(&mut client, "StringInputNode", [40.0, 40.0], json!({ "internal_text": "first" }));
    let save = add(
        &mut client,
        "TextFileSaveNode",
        [40.0, 240.0],
        json!({ "filepath": target.display().to_string() }),
    );
    let display = add(&mut client, "MarkdownDisplayNode", [40.0, 440.0], json!({}));
    wire(&mut client, &input, "text", &save, "text");
    wire(&mut client, &input, "text", &display, "markdown");

    let config = AppShellConfig {
        title: "Compiled Notes".into(),
        surfaces: vec![
            AppSurface { uid: input.clone(), title: "Text".into(), section: Some("inputs".into()), order: 0 },
            AppSurface { uid: save.clone(), title: "Save".into(), section: Some("inputs".into()), order: 1 },
            AppSurface {
                uid: display.clone(),
                title: "Preview".into(),
                section: Some("outputs".into()),
                order: 2,
            },
        ],
        show_ext_docks: false,
    };
    let mut s = open_app(cx, Box::new(client), config);

    // No canvas chrome at all: the app is its mirrored panels and the app bar.
    assert_no_canvas_chrome(&mut s);
    for uid in [&input, &save, &display] {
        assert!(
            s.vcx.debug_bounds(leak(format!("panel:mirror:{uid}"))).is_some(),
            "panel:mirror:{uid} is drawn"
        );
    }
    assert!(s.view.read_with(&s.vcx, |w, _| w.app_config().is_some()), "the window is the app");

    // The StringInputNode's parameter edited through the mirrored form: the
    // graph holds the new text.
    let text = field_of(&mut s, &input, "internal_text");
    s.view.update(&mut s.vcx, |w, cx| w.edit_field(&input, &text, json!("Hello compiled app"), cx));
    let node = call(&mut s, "node.describe", json!({ "uid": input }));
    assert_eq!(node["params"][0]["name"], json!("internal_text"));
    assert!(node["params"].to_string().contains("Hello compiled app"), "{}", node["params"]);

    // `Run` evaluates: the display the mirror draws is the edited text.
    click(&mut s, "app-run".into());
    refresh(&mut s);
    assert_eq!(
        field_of(&mut s, &display, "rendered_html").value,
        json!("Hello compiled app"),
        "the display followed the edit through the graph"
    );
    assert!(
        s.vcx.debug_bounds(leak(format!("mirror:{display}/field:rendered_html:markdown"))).is_some(),
        "the display row is drawn in its mirror"
    );

    // The saver's `Action` button, clicked in its mirrored form, writes the
    // file the graph was compiled with.
    let button = leak(format!("mirror:{save}/field:btn_save:press"));
    assert!(s.vcx.debug_bounds(button).is_some(), "the Action button is drawn");
    click(&mut s, format!("mirror:{save}/field:btn_save:press"));
    let mut written = None;
    for _ in 0..60 {
        if let Ok(text) = std::fs::read_to_string(&target) {
            written = Some(text);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
        refresh(&mut s);
    }
    assert_eq!(written.as_deref(), Some("Hello compiled app"), "{target:?}: the saver's file");

    // The window closes cleanly: no panic, and the app is gone.
    s.vcx.update(|window, _| window.remove_window());
    s.vcx.run_until_parked();
    assert!(cx.windows().is_empty(), "the compiled app's window closed");
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn two_pane_auto_surface_layout_and_section_order(cx: &mut TestAppContext) {
    // `--auto-surface`'s two-pane form: the inputs on the left, the displays
    // on the right, each in its own section's order.
    let mut client = Local::native();
    let first = add(&mut client, "StringInputNode", [40.0, 40.0], json!({ "internal_text": "one" }));
    let second = add(&mut client, "StringInputNode", [40.0, 240.0], json!({ "internal_text": "two" }));
    let display = add(&mut client, "MarkdownDisplayNode", [40.0, 440.0], json!({}));
    wire(&mut client, &first, "text", &display, "markdown");

    // The surfaces are given out of order on purpose: the app sorts them by
    // `(order, the order they came in)` and lays their sections out.
    let config = AppShellConfig {
        title: "Two panes".into(),
        surfaces: vec![
            AppSurface {
                uid: display.clone(),
                title: "Preview".into(),
                section: Some("outputs".into()),
                order: 2,
            },
            AppSurface {
                uid: second.clone(),
                title: "Second".into(),
                section: Some("inputs".into()),
                order: 1,
            },
            AppSurface {
                uid: first.clone(),
                title: "First".into(),
                section: Some("inputs".into()),
                order: 0,
            },
        ],
        show_ext_docks: false,
    };
    let mut s = open_app(cx, Box::new(client), config);
    assert_no_canvas_chrome(&mut s);

    let bounds = |s: &mut Shell, uid: &str| {
        s.vcx
            .debug_bounds(leak(format!("panel:mirror:{uid}")))
            .unwrap_or_else(|| panic!("panel:mirror:{uid} is drawn"))
    };
    let (left, right) = (bounds(&mut s, &first), bounds(&mut s, &display));
    assert!(left.origin.x < right.origin.x, "the inputs pane is left of the displays'");
    let second_pane = bounds(&mut s, &second);
    assert_eq!(left.origin.x, second_pane.origin.x, "one section is one pane");
    assert_eq!(left.size.width, second_pane.size.width, "and one width");
    let (first_row, second_row) = (bounds(&mut s, &first), bounds(&mut s, &second));
    assert!(first_row.origin.y < second_row.origin.y, "order 0 sits above order 1");
    assert_eq!(
        s.view.read_with(&s.vcx, |w, _| w.panels.panels.iter().map(|p| p.title.clone()).collect::<Vec<_>>()),
        vec!["First", "Second", "Preview"],
        "the panels are in `(order, given)` order"
    );

    s.vcx.update(|window, _| window.remove_window());
    s.vcx.run_until_parked();
    assert!(cx.windows().is_empty(), "the two-pane app's window closed");
}

// ── W4.2: a compiled app's frame commits nothing either ─────────────────────

/// A client over the document in this process that records what the shell
/// asked it, in order: a frame must send nothing at all.
struct Recorded {
    inner: Box<dyn Client>,
    calls: Calls,
}

type Calls = std::rc::Rc<std::cell::RefCell<Vec<(String, J)>>>;

impl Client for Recorded {
    fn call(&mut self, method: &str, params: J) -> Result<J, weave_view::ViewError> {
        self.calls.borrow_mut().push((method.to_string(), params.clone()));
        self.inner.call(method, params)
    }

    fn pushed(&mut self) -> Vec<J> {
        self.inner.pushed()
    }

    fn needs_resync(&mut self) -> bool {
        self.inner.needs_resync()
    }
}

/// How many `param.set` calls went out for *name* since *from*.
fn sets_since(calls: &Calls, from: usize, name: &str) -> usize {
    calls.borrow()[from..].iter().filter(|(m, p)| m == "param.set" && p["name"] == json!(name)).count()
}

#[gpui_kit::test]
fn a_frame_commits_nothing_in_a_compiled_app_either(cx: &mut TestAppContext) {
    let mut client = Local::native();
    let input = add(&mut client, "StringInputNode", [40.0, 40.0], json!({ "internal_text": "first" }));
    let config = AppShellConfig {
        title: "Typed".into(),
        surfaces: vec![AppSurface { uid: input.clone(), title: "Text".into(), section: None, order: 0 }],
        show_ext_docks: false,
    };
    let calls: Calls = Default::default();
    let recorded: Box<dyn Client> = Box::new(Recorded { inner: Box::new(client), calls: calls.clone() });
    let mut s = open_app(cx, recorded, config);
    // No bundled kind declares a code field: the mirrored row becomes one, so
    // the edit is one the shell tracks (`code_dirty`) until it is committed.
    let kind = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&input].kind.clone());
    s.view.update(&mut s.vcx, |w, _| {
        let decl = w.canvas.kinds.get_mut(&kind).expect("the kind is listed");
        let row = decl["controls"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|c| c["name"] == "internal_text")
            .unwrap();
        row["kind"] = json!("code");
        row["language"] = json!("rust");
    });
    refresh(&mut s);
    let field = format!("mirror:{input}/field:internal_text:code");
    assert!(s.vcx.debug_bounds(leak(field.clone())).is_some(), "the mirrored editor");
    // Type into it: the text goes live, and the edit stays open.
    click(&mut s, field);
    s.vcx.simulate_keystrokes("ctrl-a");
    s.vcx.simulate_input("typed");
    s.vcx.run_until_parked();
    // The server's copy changes under the open field (another client), and the
    // poll reads it: only a commit can put what was typed back.
    call(&mut s, "param.set", json!({ "uid": input, "name": "internal_text", "value": "server" }));
    refresh(&mut s);
    assert_eq!(
        field_of(&mut s, &input, "internal_text").value,
        json!("server"),
        "the graph follows the server"
    );
    // Two full frames mid-gesture: no frame commits an edit here either.
    let before = calls.borrow().len();
    s.vcx.update(|w, _| w.refresh());
    s.vcx.run_until_parked();
    s.vcx.update(|w, _| w.refresh());
    s.vcx.run_until_parked();
    assert_eq!(
        sets_since(&calls, before, "internal_text"),
        0,
        "a frame committed an edit: {:?}",
        &calls.borrow()[before..]
    );
    // `Run` is a flush point: the field's text goes first, then the graph runs.
    click(&mut s, "app-run".into());
    assert_eq!(sets_since(&calls, before, "internal_text"), 1, "the run flushed the edit");
    assert_eq!(field_of(&mut s, &input, "internal_text").value, json!("typed"), "the edit is persisted");
    s.vcx.update(|window, _| window.remove_window());
    s.vcx.run_until_parked();
    assert!(cx.windows().is_empty(), "the compiled app's window closed");
}
