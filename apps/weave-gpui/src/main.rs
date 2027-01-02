// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-gpui [--connect HOST:PORT] [--session FILE] [--theme NAME]
//! [--plugins ROOT ... [--grant-new] | --no-plugins] [--project DIR]
//! [--python EXE]`
//!
//! Python node sets run in workers on the app's own runtime when it has
//! one (`runtime/python` and `runtime/site-packages` next to the
//! executable), so no system Python is needed; `--python EXE` names
//! another, and without either `$WEAVE_PYTHON` or the one on `PATH` runs
//! them.
//!
//! Without `--connect`, a native document in this process (the native
//! kernels); with it, whatever Weave serves the control API there -- a
//! headless one (`weave-control --tcp 127.0.0.1:7341`, or `weave-dev serve
//! --tcp 127.0.0.1:7341` with plugin sets loaded), authenticated with
//! `--connect-token TOKEN` (or `--connect-token-file PATH`, or
//! `$WEAVE_CONTROL_TOKEN_FILE`, or `$WEAVE_CONTROL_TOKEN`) when that server
//! asks for a token. `$WEAVE_CONTROL_TOKEN_FILE` is the name Silk knows it by,
//! so one path in it serves both.
//! `--session` loads a saved session first.
//! Built with the `plugins` feature, the window loads the plugins installed
//! for this user (`~/.weave/plugins`) into its own session, those the person
//! allowed in the Plugins dialog (the canvas's right-click menu);
//! `--no-plugins` loads none. `--plugins` loads the sets under ROOT too, and
//! `--grant-new` says yes to capabilities the project has not granted.
//! `--theme` picks one of the sixteen node themes (`dark`, `dark_neo`,
//! `midnight`, ...; default `dark`), or a theme file (`--theme FILE.json`);
//! the canvas menu's Themes entry picks one live or loads a file. Without `--theme`, the last
//! one chosen.
//!
//! `--evaluate OUT` opens no window: it evaluates the session (in
//! parallel, in the same host, plugin sets and Python workers the window
//! would use), writes it to OUT as Save would, prints `graph.evaluate`'s
//! report, and exits 0 when no node failed or was left dirty. A packaged
//! app is checked with it (`tools/smoke_bundled.py`).

use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::{App, AppContext, Bounds, WindowBounds, WindowOptions, px, size};
use serde_json::json;
use weave_gpui::WeaveWindow;
use weave_view::{Client, LineClient, Local};

#[cfg(feature = "plugins")]
fn local_with_plugins(
    roots: Vec<std::path::PathBuf>,
    project: Option<std::path::PathBuf>,
    grant_new: bool,
) -> Box<dyn Client> {
    let mut local = Local::with_plugins(roots, project, grant_new).unwrap_or_else(|e| {
        eprintln!("weave-gpui: plugins: {e}");
        std::process::exit(1)
    });
    // The agent surfaces this window draws (`register_agent_ui`) are native,
    // so the host's load report names only the unknown ones (WL328).
    local.set_native_ui(&weave_gpui::native_agent_surfaces(), &[]);
    Box::new(local)
}

/// The window's own document without plugins: the native session
/// (`Local::native`). Silk and every other agent come in as plugin sets,
/// never linked.
fn local_client() -> Box<dyn Client> {
    Box::new(Local::native())
}

/// The window's own document with the user's installed plugins, or without a
/// plugin host when that cannot be set up (a grants file that does not read).
#[cfg(feature = "plugins")]
fn local_with_user_plugins(project: Option<std::path::PathBuf>) -> (Box<dyn Client>, bool) {
    match Local::with_user_plugins(project) {
        Ok(mut local) => {
            local.set_native_ui(&weave_gpui::native_agent_surfaces(), &[]);
            (Box::new(local), true)
        }
        Err(e) => {
            eprintln!("weave-gpui: plugins: {e}");
            (local_client(), false)
        }
    }
}

#[cfg(not(feature = "plugins"))]
fn local_with_user_plugins(_: Option<std::path::PathBuf>) -> (Box<dyn Client>, bool) {
    (local_client(), false)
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
    eprintln!(
        "weave-gpui: --plugins needs a build with the plugins feature (cargo run -p weave-gpui --features plugins)"
    );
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

/// The token the server `--connect` names asks for, from the first place that
/// has one: `--connect-token`, the file `--connect-token-file` names,
/// `$WEAVE_CONTROL_TOKEN_FILE`, then `$WEAVE_CONTROL_TOKEN`. A file is trimmed,
/// and one that holds no token is an error: it was named, so an empty one is
/// a mistake to report rather than a token to go without.
///
/// `$WEAVE_CONTROL_TOKEN_FILE` is Silk's name for a token file, so a Silk user
/// who points `--connect` at a Weave server gives it the path once, in the
/// variable Silk and Weave both read (`P11`).
fn remote_token(
    flag: Option<String>,
    file: Option<std::path::PathBuf>,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Option<String>, String> {
    if let Some(token) = flag {
        return Ok(Some(token));
    }
    if let Some(path) = file {
        return read_token_file(&path, "--connect-token-file").map(Some);
    }
    // A blank variable names no file, as a blank `$WEAVE_CONTROL_TOKEN` names
    // no token.
    let named = env("WEAVE_CONTROL_TOKEN_FILE").filter(|p| !p.trim().is_empty());
    if let Some(path) = named {
        return read_token_file(std::path::Path::new(path.trim()), "$WEAVE_CONTROL_TOKEN_FILE").map(Some);
    }
    let token = env("WEAVE_CONTROL_TOKEN").unwrap_or_default();
    let token = token.trim();
    Ok((!token.is_empty()).then(|| token.to_string()))
}

/// The token in *path*, trimmed; *from* says how it was asked for, so an error
/// names the flag or variable to fix.
fn read_token_file(path: &std::path::Path, from: &str) -> Result<String, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{from} {}: {e}", path.display()))?;
    let token = text.trim();
    if token.is_empty() {
        return Err(format!("{from} {}: an empty token file", path.display()));
    }
    Ok(token.to_string())
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut connect, mut session) = (None, None);
    let (mut connect_token, mut connect_token_file) = (None, None);
    let mut evaluate: Option<String> = None;
    let mut theme: Option<String> = None;
    let (mut roots, mut project, mut grant_new) = (Vec::<std::path::PathBuf>::new(), None, false);
    let mut python_exe: Option<std::path::PathBuf> = None;
    let mut no_plugins = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--connect" => connect = args.next(),
            "--connect-token" => connect_token = args.next(),
            "--connect-token-file" => connect_token_file = args.next().map(std::path::PathBuf::from),
            "--python" => python_exe = args.next().map(Into::into),
            "--session" => session = args.next(),
            "--evaluate" => evaluate = args.next(),
            "--theme" => theme = args.next(),
            "--plugins" => roots.extend(args.next().map(Into::into)),
            "--project" => project = args.next().map(std::path::PathBuf::from),
            "--grant-new" => grant_new = true,
            "--no-plugins" => no_plugins = true,
            "-h" | "--help" => {
                println!(
                    "weave-gpui [--connect HOST:PORT [--connect-token TOKEN | --connect-token-file PATH]] [--session FILE] [--evaluate OUT] [--theme NAME] [--plugins ROOT ... [--grant-new] | --no-plugins] [--project DIR] [--python EXE]"
                );
                println!(
                    "the token --connect asks for: --connect-token TOKEN, --connect-token-file PATH, $WEAVE_CONTROL_TOKEN_FILE, or $WEAVE_CONTROL_TOKEN"
                );
                println!("themes: {}", weave_gpui::theme::theme_names().join(", "));
                return;
            }
            other => {
                eprintln!("weave-gpui: unknown argument {other:?}");
                std::process::exit(2);
            }
        }
    }
    if no_plugins && !roots.is_empty() {
        eprintln!("weave-gpui: --plugins and --no-plugins: give one or the other");
        std::process::exit(2);
    }
    // Whether this window runs a plugin host of its own.
    let mut hosts_plugins = false;
    let mut client: Box<dyn Client> = match connect {
        Some(addr) => {
            let token = remote_token(connect_token, connect_token_file, |key| std::env::var(key).ok())
                .unwrap_or_else(|e| {
                    eprintln!("weave-gpui: {e}");
                    std::process::exit(1)
                });
            Box::new(LineClient::connect_with_token(&addr, token.as_deref()).unwrap_or_else(|e| {
                eprintln!("weave-gpui: cannot connect to {addr}: {e}");
                std::process::exit(1)
            }))
        }
        None if no_plugins => local_client(),
        None if roots.is_empty() => {
            let (client, hosts) = local_with_user_plugins(project);
            hosts_plugins = hosts;
            client
        }
        None => {
            hosts_plugins = true;
            local_with_plugins(roots.clone(), project, grant_new)
        }
    };
    if hosts_plugins {
        // Before the sets load: a Python set's workers start with them.
        let python = choose_python(python_exe);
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
        std::process::exit(code);
    }
    let _ = client.call("events.subscribe", json!({"since": 0}));
    if let Some(t) = theme.as_deref().filter(|t| weave_gpui::theme::NodeTheme::by_name(t).is_none())
        && !t.ends_with(".json")
    {
        eprintln!(
            "weave-gpui: no theme {t:?} (themes: {}; or a theme file)",
            weave_gpui::theme::theme_names().join(", ")
        );
        std::process::exit(2);
    }
    let mut extensions = weave_gpui::default_extensions();
    // A loaded set that declares `weave-agent-ui` surfaces gets Weave's own
    // views for them, bound to its namespace (a server's sets as well as the
    // window's own).
    match client.call("plugins.list", json!({})) {
        Ok(list) => {
            for line in weave_gpui::register_agent_ui(&mut extensions, &list) {
                eprintln!("weave-gpui: agent UI: {line}");
            }
            weave_gpui::announce_agent_ui(client.as_mut(), &list);
        }
        Err(e) if !roots.is_empty() => eprintln!("weave-gpui: plugins.list: {e}"),
        Err(_) => {}
    }
    let window = WeaveWindow::open(client)
        .unwrap_or_else(|e| {
            eprintln!("weave-gpui: {e}");
            std::process::exit(1)
        })
        .with_extensions(extensions);
    let mut window = window;
    window.plugins_waiting = weave_gpui::plugin_dialog::PluginSnapshot::of(&mut window.canvas).waiting();
    // The minimap's corner and pin, as the last window left them.
    if let Some(path) = weave_gpui::map::default_settings_path() {
        window.minimap_command(weave_gpui::map::MapCommand::UseSettings(path));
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
    let theme = theme
        .or_else(|| window.style.saved_theme.clone())
        .unwrap_or_else(|| weave_gpui::DEFAULT_THEME.to_string());
    gpui_kit::application().run(move |cx: &mut App| {
        gpui_kit::init(cx);
        weave_gpui::bind_keys(cx);
        // The node theme and, from the same Lace palette, the kit's chrome.
        if theme.ends_with(".json") {
            match weave_gpui::theme_file::load(std::path::Path::new(&theme)) {
                Ok(t) => {
                    let name = t.name.clone();
                    window.style.file_themes.push(t);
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
        let scale = window.style.font_scale;
        window.style.font_scale = 1.0;
        window.set_font_scale(scale, cx);
        window.cards.center_on_open = true;
        let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
        // GPUI Kit's window: its Root holds the kit's overlays (dialogs,
        // notifications, menus) above the Weave window.
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..lace_widgets::controls::TitleBar::window_options()
            },
            cx,
            move |win, cx| {
                let view = cx.new(move |cx| {
                    weave_gpui::CanvasController::start_polling(Duration::from_millis(25), cx);
                    window
                });
                // Closing with unsaved changes asks first.
                WeaveWindow::guard_close(&view, win, cx);
                view
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch folder for one test, removed with it.
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("weave-gpui-token-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// [`remote_token`] as the window asks it, with an environment of the pairs
    /// given rather than this process's own: no test sets a global variable.
    fn token(
        flag: Option<&str>,
        file: Option<&std::path::Path>,
        env: &[(&str, &str)],
    ) -> Result<Option<String>, String> {
        let env: Vec<(String, String)> =
            env.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect();
        remote_token(flag.map(str::to_string), file.map(std::path::Path::to_path_buf), |name| {
            env.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
        })
    }

    #[test]
    fn a_token_comes_from_the_flag_then_the_files_then_the_variables() {
        let dir = scratch("order");
        let flag_file = dir.join("flag.token");
        std::fs::write(&flag_file, "  from-flag-file\n").unwrap();
        let env_file = dir.join("env.token");
        std::fs::write(&env_file, " from-env-file \r\n").unwrap();
        let env_path = env_file.to_string_lossy().into_owned();
        let both = [("WEAVE_CONTROL_TOKEN_FILE", env_path.as_str()), ("WEAVE_CONTROL_TOKEN", "from-token")];

        // `--connect-token` first, untrimmed: the flag says what it means.
        assert_eq!(token(Some("from-flag"), Some(&flag_file), &both), Ok(Some("from-flag".to_string())));
        // Then `--connect-token-file`, trimmed as a token.
        assert_eq!(token(None, Some(&flag_file), &both), Ok(Some("from-flag-file".to_string())));
        // Then `$WEAVE_CONTROL_TOKEN_FILE`, the name Silk gives it too (`P11`).
        assert_eq!(token(None, None, &both), Ok(Some("from-env-file".to_string())));
        // Then `$WEAVE_CONTROL_TOKEN`; a blank one is no token, and neither
        // variable set is none at all.
        assert_eq!(
            token(None, None, &[("WEAVE_CONTROL_TOKEN", " from-token ")]),
            Ok(Some("from-token".to_string()))
        );
        assert_eq!(token(None, None, &[("WEAVE_CONTROL_TOKEN", "  ")]), Ok(None));
        assert_eq!(
            token(None, None, &[("WEAVE_CONTROL_TOKEN_FILE", " ")]),
            Ok(None),
            "a blank path names no file"
        );
        assert_eq!(token(None, None, &[]), Ok(None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_named_token_file_that_is_missing_or_empty_says_which_one() {
        let dir = scratch("unreadable");
        let empty = dir.join("empty.token");
        std::fs::write(&empty, " \n\t\n").unwrap();
        let missing = dir.join("missing.token");
        let empty_path = empty.to_string_lossy().into_owned();
        let missing_path = missing.to_string_lossy().into_owned();

        // A file the variable names is reported, not skipped for the token
        // beside it: it was named, so its being wrong is what to fix.
        let err = token(
            None,
            None,
            &[("WEAVE_CONTROL_TOKEN_FILE", missing_path.as_str()), ("WEAVE_CONTROL_TOKEN", "from-token")],
        )
        .unwrap_err();
        assert!(err.contains("$WEAVE_CONTROL_TOKEN_FILE"), "it names the variable: {err}");
        assert!(err.contains("missing.token"), "and the file: {err}");

        let err = token(None, None, &[("WEAVE_CONTROL_TOKEN_FILE", &empty_path)]).unwrap_err();
        assert!(err.contains("$WEAVE_CONTROL_TOKEN_FILE") && err.contains("an empty token file"), "{err}");
        // The flag's file reads the same way.
        let err = token(None, Some(&empty), &[]).unwrap_err();
        assert!(err.contains("--connect-token-file") && err.contains("an empty token file"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
