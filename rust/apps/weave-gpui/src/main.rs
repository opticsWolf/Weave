// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-gpui [--connect HOST:PORT | --legacy [--load MODULE ...]]
//! [--session FILE] [--theme NAME] [--plugins ROOT ... [--project DIR]
//! [--grant-new] [--python EXE]]`
//!
//! `--legacy` opens the session on a Qt canvas, offscreen, in a Python
//! process of its own (`python -m weave.control serve --canvas`), for graphs
//! whose nodes are still Qt node classes: `--python EXE` (else
//! `$WEAVE_PYTHON`, else `python`) runs it, and needs PySide6 and
//! `weave_rs`; `--load MODULE` imports more node classes there (Weave's own
//! suites always load); `--plugins` are that host's. It stops with the
//! window.
//!
//! Python node sets run in workers on the app's own runtime when it has
//! one (`runtime/python` and `runtime/site-packages` next to the
//! executable), so no system Python is needed; `--python EXE` names
//! another, and without either `$WEAVE_PYTHON` or the one on `PATH` runs
//! them.
//!
//! Without `--connect`, a native document in this process (the native
//! kernels); with it, whatever Weave serves the control API there -- a
//! headless one (`python -m weave.control serve --tcp 127.0.0.1:7341`) or
//! a Qt canvas serving TCP. `--session` loads a saved session first.
//! `--plugins` (built with the `plugins` feature) loads the plugin sets
//! under ROOT into the window's own session; `--grant-new` says yes to
//! capabilities the project has not granted. `--theme` picks one of the
//! sixteen node themes (`dark`, `dark_neo`, `midnight`, ...; default
//! `dark`), or a theme file (`--theme FILE.json`); the toolbar switches
//! palette and geometry live, and the canvas menu's Themes entry picks a
//! theme or loads a file. Without `--theme`, the last one chosen.
//!
//! `--evaluate OUT` opens no window: it evaluates the session (in
//! parallel, in the same host, plugin sets and Python workers the window
//! would use), writes it to OUT as Save would, prints `graph.evaluate`'s
//! report, and exits 0 when no node failed or was left dirty. A packaged
//! app is checked with it (`tools/smoke_bundled.py`).

use std::time::Duration;

use gpui_kit::{px, size, App, AppContext, Bounds, WindowBounds, WindowOptions};
use serde_json::json;
use weave_gpui::WeaveWindow;
use weave_view::{Client, LineClient, Local};

#[cfg(all(feature = "plugins", feature = "silk"))]
fn local_with_plugins(roots: Vec<std::path::PathBuf>, project: Option<std::path::PathBuf>, grant_new: bool) -> Box<dyn Client> {
    Box::new(weave_gpui::silk_client_with_plugins(roots, project, grant_new).unwrap_or_else(|e| {
        eprintln!("weave-gpui: plugins: {e}");
        std::process::exit(1)
    }))
}

#[cfg(all(feature = "plugins", not(feature = "silk")))]
fn local_with_plugins(roots: Vec<std::path::PathBuf>, project: Option<std::path::PathBuf>, grant_new: bool) -> Box<dyn Client> {
    Box::new(Local::with_plugins(roots, project, grant_new).unwrap_or_else(|e| {
        eprintln!("weave-gpui: plugins: {e}");
        std::process::exit(1)
    }))
}

/// The window's own document: Silk's session over the process's runtime in a
/// build with `--features silk`, else the native one (`Local::native`).
fn local_client() -> Box<dyn Client> {
    #[cfg(feature = "silk")]
    match weave_gpui::silk_default_client() {
        Ok(local) => return Box::new(local),
        // Silk's state root is the one thing that can refuse; the canvas still
        // opens over the host's own kinds, and says why Silk's are not there.
        Err(error) => eprintln!("weave-gpui: silk: {error}"),
    }
    Box::new(Local::native())
}

/// §4.1's shutdown, in order, for the runtime the window's session ran on.
fn shutdown_silk() {
    #[cfg(feature = "silk")]
    if let Some(report) = weave_silk::runtime::shutdown_attached() {
        eprintln!("weave-gpui: silk shut down in {} ms ({} steps)", report.elapsed_ms, report.steps.len());
    }
}

/// The interpreter the plugin sets' Python workers run with, and where it
/// came from: `--python EXE`, else the runtime the app carries next to its
/// executable (`runtime/python`, `runtime/site-packages`), else
/// `$WEAVE_PYTHON` or the one on `PATH`.
#[cfg(feature = "plugins")]
fn choose_python(explicit: Option<std::path::PathBuf>) -> String {
    use weave_view::python::{bundled_python, python, set_python};
    if let Some(exe) = explicit {
        set_python(exe, None);
        return format!("{} (--python)", python().0.display());
    }
    let app_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(std::path::Path::to_path_buf));
    if let Some((exe, path)) = app_dir.as_deref().and_then(bundled_python) {
        set_python(exe, path);
        return format!("{} (bundled)", python().0.display());
    }
    let from = if std::env::var_os("WEAVE_PYTHON").is_some() { "$WEAVE_PYTHON" } else { "PATH" };
    format!("{} ({from})", python().0.display())
}

#[cfg(not(feature = "plugins"))]
fn choose_python(explicit: Option<std::path::PathBuf>) -> String {
    if explicit.is_some() {
        eprintln!("weave-gpui: --python needs a build with the plugins feature; ignored");
    }
    String::new()
}

#[cfg(not(feature = "plugins"))]
fn local_with_plugins(_: Vec<std::path::PathBuf>, _: Option<std::path::PathBuf>, _: bool) -> Box<dyn Client> {
    eprintln!("weave-gpui: --plugins needs a build with the plugins feature (cargo run -p weave-gpui --features plugins)");
    std::process::exit(2)
}

/// `--evaluate OUT`: evaluate, write the session to *out* (with the file's
/// own *sections*, as Save does), and say how it went (the exit code).
/// Prints the evaluation's report, then each node's computed outputs
/// (`{uid: {output: value}}`), a line of JSON each.
fn evaluate_to(client: &mut dyn Client, out: &str, sections: serde_json::Value) -> i32 {
    let report = match client.call("graph.evaluate", json!({"parallel": true})) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("weave-gpui: evaluate: {e}");
            return 1;
        }
    };
    println!("{report}");
    let mut values = serde_json::Map::new();
    if let Ok(graph) = client.call("graph.describe", json!({})) {
        for node in graph["nodes"].as_array().into_iter().flatten() {
            let uid = node["uid"].as_str().unwrap_or_default();
            let mut ports = serde_json::Map::new();
            for port in node["outputs"].as_array().into_iter().flatten() {
                let name = port["name"].as_str().unwrap_or_default();
                if let Ok(cached) = client.call("node.cached", json!({"uid": uid, "port": name})) {
                    ports.insert(name.to_string(), cached["value"].clone());
                }
            }
            values.insert(uid.to_string(), ports.into());
        }
    }
    println!("{}", serde_json::Value::Object(values));
    let params = if sections.is_object() { json!({"sections": sections}) } else { json!({}) };
    let text = match client.call("session.save", params) {
        Ok(saved) => saved["text"].as_str().unwrap_or_default().to_string(),
        Err(e) => {
            eprintln!("weave-gpui: save: {e}");
            return 1;
        }
    };
    if let Err(e) = std::fs::write(out, text) {
        eprintln!("weave-gpui: cannot write {out}: {e}");
        return 1;
    }
    let failed = report["errors"].as_array().is_some_and(|e| !e.is_empty())
        || report["dirty"].as_array().is_some_and(|d| !d.is_empty());
    i32::from(failed)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut connect, mut session) = (None, None);
    let mut evaluate: Option<String> = None;
    let mut theme: Option<String> = None;
    let (mut roots, mut project, mut grant_new) = (Vec::<std::path::PathBuf>::new(), None, false);
    let mut python_exe: Option<std::path::PathBuf> = None;
    let (mut legacy, mut load) = (false, Vec::<String>::new());
    while let Some(a) = args.next() {
        match a.as_str() {
            "--connect" => connect = args.next(),
            "--legacy" => legacy = true,
            "--load" => load.extend(args.next()),
            "--python" => python_exe = args.next().map(Into::into),
            "--session" => session = args.next(),
            "--evaluate" => evaluate = args.next(),
            "--theme" => theme = args.next(),
            "--plugins" => roots.extend(args.next().map(Into::into)),
            "--project" => project = args.next().map(std::path::PathBuf::from),
            "--grant-new" => grant_new = true,
            "-h" | "--help" => {
                println!("weave-gpui [--connect HOST:PORT | --legacy [--load MODULE ...]] [--session FILE] [--evaluate OUT] [--theme NAME] [--plugins ROOT ... [--project DIR] [--grant-new] [--python EXE]]");
                println!("themes: {}", weave_gpui::theme::theme_names().join(", "));
                return;
            }
            other => {
                eprintln!("weave-gpui: unknown argument {other:?}");
                std::process::exit(2);
            }
        }
    }
    if legacy && connect.is_some() {
        eprintln!("weave-gpui: --legacy starts its own host; it does not go with --connect");
        std::process::exit(2);
    }
    if !load.is_empty() && !legacy {
        eprintln!("weave-gpui: --load is for --legacy's Qt canvas host");
        std::process::exit(2);
    }
    // `--legacy`: a Qt canvas host of the window's own, kept while it runs.
    let mut qt_host = None;
    if legacy {
        let options = weave_gpui::legacy::HostOptions {
            python: weave_gpui::legacy::HostOptions::python_from(python_exe.clone()),
            load,
            plugins: roots.clone(),
            project: project.clone(),
            grant_new,
            dir: None,
        };
        eprintln!("weave-gpui: starting a Qt canvas host ({})", options.python.to_string_lossy());
        let host = weave_gpui::legacy::QtHost::start(&options).unwrap_or_else(|e| {
            eprintln!("weave-gpui: {e}");
            std::process::exit(1)
        });
        eprintln!("weave-gpui: the Qt canvas host listens on {}", host.addr);
        connect = Some(host.addr.clone());
        qt_host = Some(host);
    }
    let mut client: Box<dyn Client> = match connect {
        Some(addr) => Box::new(LineClient::connect(&addr).unwrap_or_else(|e| {
            eprintln!("weave-gpui: cannot connect to {addr}: {e}");
            std::process::exit(1)
        })),
        None if roots.is_empty() => local_client(),
        None => local_with_plugins(roots.clone(), project, grant_new),
    };
    if !roots.is_empty() {
        // Before the sets load: a Python set's workers start with them
        // (the Qt canvas host runs its sets itself).
        let python = if qt_host.is_some() { String::new() } else { choose_python(python_exe) };
        if !python.is_empty() {
            eprintln!("weave-gpui: Python workers run {python}");
        }
        match client.call("plugins.load", json!({})) {
            Ok(r) => eprintln!("weave-gpui: plugins loaded {}, refused {}", r["loaded"], r["refused"]),
            Err(e) => eprintln!("weave-gpui: plugins: {e}"),
        }
    }
    let mut opened = None;
    if let Some(path) = session {
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            eprintln!("weave-gpui: cannot read {path}: {e}");
            std::process::exit(1)
        });
        match client.call("session.load", json!({"text": text})) {
            Ok(loaded) => opened = Some((std::path::PathBuf::from(path), loaded["sections"].clone())),
            Err(e) => {
                eprintln!("weave-gpui: {path}: {e}");
                std::process::exit(1);
            }
        }
    }
    if let Some(out) = evaluate {
        let sections = opened.map(|(_, s)| s).unwrap_or_default();
        let code = evaluate_to(client.as_mut(), &out, sections);
        // The Qt canvas host stops as the window would close, and so does Silk.
        drop(qt_host);
        shutdown_silk();
        std::process::exit(code);
    }
    let _ = client.call("events.subscribe", json!({"since": 0}));
    if let Some(t) = theme.as_deref().filter(|t| weave_gpui::theme::NodeTheme::by_name(t).is_none()) {
        if !t.ends_with(".json") {
            eprintln!("weave-gpui: no theme {t:?} (themes: {}; or a theme file)", weave_gpui::theme::theme_names().join(", "));
            std::process::exit(2);
        }
    }
    let window = WeaveWindow::open(client)
        .unwrap_or_else(|e| {
            eprintln!("weave-gpui: {e}");
            std::process::exit(1)
        })
        .with_extensions(weave_gpui::default_extensions());
    let mut window = window;
    // The minimap's corner and pin, as the last window left them.
    if let Some(path) = weave_gpui::map::default_settings_path() {
        window.use_settings(path);
    }
    // `--session FILE` is the window's file: Save writes it back.
    if let Some((path, sections)) = opened {
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        window.file.remember(&path);
        window.file.path = Some(path);
        window.file.sections = sections;
        window.take_file_panels();
    }
    // `--theme` first, then the settings' theme, then dark; `--theme
    // FILE.json` loads a theme file.
    let theme = theme.or_else(|| window.saved_theme.clone()).unwrap_or_else(|| weave_gpui::DEFAULT_THEME.to_string());
    // The Qt canvas host lives as long as the app: never dropped (which
    // would stop it), it stops by itself once the window's connection has
    // gone, with the app.
    std::mem::forget(qt_host);
    gpui_kit::application().run(move |cx: &mut App| {
        gpui_kit::init(cx);
        weave_gpui::bind_keys(cx);
        // The node theme and, from the same Lace palette, the kit's chrome.
        if theme.ends_with(".json") {
            match weave_gpui::theme_file::load(std::path::Path::new(&theme)) {
                Ok(t) => {
                    let name = t.name.clone();
                    window.file_themes.push(t);
                    window.set_theme(&name, cx);
                }
                Err(e) => {
                    eprintln!("weave-gpui: theme file {e}");
                    window.set_theme(weave_gpui::DEFAULT_THEME, cx);
                }
            }
        } else if !window.set_theme(&theme, cx) {
            window.set_theme(weave_gpui::DEFAULT_THEME, cx);
        }
        // The font size the settings kept, over the theme just installed.
        let scale = window.font_scale;
        window.font_scale = 1.0;
        window.set_font_scale(scale, cx);
        window.center_on_open = true;
        let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
        // GPUI Kit's window: its Root holds the kit's overlays (dialogs,
        // notifications, menus) above the Weave window.
        gpui_kit::open_window(
            WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() },
            cx,
            move |win, cx| {
                let view = cx.new(move |cx| {
                    window.start_polling(Duration::from_millis(25), cx);
                    window
                });
                // Closing with unsaved changes asks first.
                WeaveWindow::guard_close(&view, win, cx);
                view
            },
        )
        .expect("a window");
        cx.activate(true);
    });
    // The window closed: §4.1's shutdown, in order and bounded, before the
    // process goes.
    shutdown_silk();
}
