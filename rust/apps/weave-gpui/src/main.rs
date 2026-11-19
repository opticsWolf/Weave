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

use std::time::Duration;

use gpui_kit::{px, size, App, AppContext, Bounds, WindowBounds, WindowOptions};
use serde_json::json;
use weave_gpui::WeaveWindow;
use weave_view::{Client, LineClient, Local};

#[cfg(feature = "plugins")]
fn local_with_plugins(roots: Vec<std::path::PathBuf>, project: Option<std::path::PathBuf>, grant_new: bool) -> Box<dyn Client> {
    Box::new(Local::with_plugins(roots, project, grant_new).unwrap_or_else(|e| {
        eprintln!("weave-gpui: plugins: {e}");
        std::process::exit(1)
    }))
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

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut connect, mut session) = (None, None);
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
            "--theme" => theme = args.next(),
            "--plugins" => roots.extend(args.next().map(Into::into)),
            "--project" => project = args.next().map(std::path::PathBuf::from),
            "--grant-new" => grant_new = true,
            "-h" | "--help" => {
                println!("weave-gpui [--connect HOST:PORT | --legacy [--load MODULE ...]] [--session FILE] [--theme NAME] [--plugins ROOT ... [--project DIR] [--grant-new] [--python EXE]]");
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
        None if roots.is_empty() => Box::new(Local::native()),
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
    let _ = client.call("events.subscribe", json!({"since": 0}));
    if let Some(t) = theme.as_deref().filter(|t| weave_gpui::theme::NodeTheme::by_name(t).is_none()) {
        if !t.ends_with(".json") {
            eprintln!("weave-gpui: no theme {t:?} (themes: {}; or a theme file)", weave_gpui::theme::theme_names().join(", "));
            std::process::exit(2);
        }
    }
    let mut window = WeaveWindow::open(client).unwrap_or_else(|e| {
        eprintln!("weave-gpui: {e}");
        std::process::exit(1)
    });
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
        window.center_on_open = true;
        let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
        // GPUI Kit's window: its Root holds the kit's overlays (dialogs,
        // notifications, menus) above the Weave window.
        gpui_kit::open_window(
            WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() },
            cx,
            move |win, cx| {
                let view = cx.new(move |cx| {
                    window.start_polling(Duration::from_millis(50), cx);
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
}
