// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! What the window does for the Plugins dialog ([`crate::plugin_dialog`]):
//! open and close it, load, allow, reload, unload and install plugins, and
//! follow the plugin host with the canvas and the plugins' own views.
//!
//! Apart from the dialog, which draws a snapshot and knows no window. Only
//! opening the dialog and following a changed plugin host need the whole
//! [`WeaveWindow`]; the rest is given the canvas or [`PluginParts`].

use std::time::Duration;

use gpui_kit::{Context, Entity, Focusable as _, Window, prelude::*};
use serde_json::{Value as J, json};
use weave_view::{CanvasView, Client as _};

use crate::plugin_dialog::{
    PluginDialog, PluginDialogAction, PluginSnapshot, PluginState, problems, short_name,
};
use crate::{SharedClient, WeaveWindow};

/// Long enough for a frame to draw what is about to happen before the window
/// starts a plugin, which it waits for.
const DRAW_FIRST: Duration = Duration::from_millis(40);

/// What a piece of the dialog's work ends in: what to say, or why not.
type Said = Result<String, String>;

/// The window parts the dialog's work reads and writes, each borrowed on its
/// own. What needs the whole window comes back to it through its context, in
/// [`WeaveWindow::change_plugins`].
struct PluginParts<'a> {
    /// The scene, and with it the client that holds the plugin host.
    canvas: &'a mut CanvasView<SharedClient>,
    /// The dialog, while it is open.
    dialog: Option<&'a Entity<PluginDialog>>,
    /// How many plugins wait for a person's OK, for the note.
    waiting: &'a mut usize,
    /// The last refusal or failure, shown as a note over the window.
    status: &'a mut Option<String>,
}

impl WeaveWindow {
    /// Run what the Plugins dialog asks for: open or close it, or change what
    /// is loaded and show how things stand then.
    pub fn plugin_dialog_action(
        &mut self,
        action: PluginDialogAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use PluginDialogAction as A;
        // The pressed button may be gone once the work is done, and the keyboard
        // with it: the dialog takes it back, so Escape still closes it.
        if let Some(dialog) = &self.plugin_dialog {
            window.focus(&dialog.focus_handle(cx), cx);
        }
        match action {
            A::Open => {
                crate::ensure_lace(&self.style.theme, cx);
                let snapshot = PluginSnapshot::of(&mut self.canvas);
                let dialog = cx.new(|cx| PluginDialog::new(snapshot, cx));
                cx.subscribe_in(&dialog, window, |w, _, a: &A, window, cx| {
                    w.plugin_dialog_action(a.clone(), window, cx);
                })
                .detach();
                window.focus(&dialog.focus_handle(cx), cx);
                self.plugin_dialog = Some(dialog);
                cx.notify();
            }
            A::Close => {
                self.plugin_dialog = None;
                self.focus_canvas(window, cx);
                cx.notify();
            }
            work => PluginParts {
                canvas: &mut self.canvas,
                dialog: self.plugin_dialog.as_ref(),
                waiting: &mut self.plugins_waiting,
                status: &mut self.status,
            }
            .run(work, window, cx),
        }
    }

    /// Do *work* on the plugin host, then have the window follow it: the
    /// graph and the kinds that can be placed, the plugins' own views, and
    /// the dialog.
    fn change_plugins(
        &mut self,
        work: impl FnOnce(&mut CanvasView<SharedClient>) -> Said,
        cx: &mut Context<Self>,
    ) {
        self.flush_all_edits(cx);
        let before = plugin_views(&mut self.canvas);
        let said = work(&mut self.canvas);
        let after = plugin_views(&mut self.canvas);
        let selected = self.canvas.selection.clone();
        let reread = self.canvas.reread();
        crate::report(&mut self.status, reread);
        self.canvas.selection = selected;
        self.canvas.selection.retain(|uid| self.canvas.graph.nodes.contains_key(uid));
        if before != after {
            // The views of the plugins that run now, and only those: a window
            // opens with no others ([`crate::default_extensions`]).
            let mut extensions = crate::default_extensions();
            for line in crate::register_agent_ui(&mut extensions, &after) {
                eprintln!("weave-gpui: agent UI: {line}");
            }
            if let Some(window) = self.host.window_id {
                self.extensions.notify_window_closed(window);
            }
            self.set_extensions(extensions);
        }
        PluginParts {
            canvas: &mut self.canvas,
            dialog: self.plugin_dialog.as_ref(),
            waiting: &mut self.plugins_waiting,
            status: &mut self.status,
        }
        .show(Some(said), cx);
    }
}

impl PluginParts<'_> {
    /// Run an action that works on the plugin host, or reads it again.
    fn run(mut self, action: PluginDialogAction, window: &mut Window, cx: &mut Context<WeaveWindow>) {
        use PluginDialogAction as A;
        match action {
            // The window's own: it holds the dialog.
            A::Open | A::Close => {}
            A::Rescan => self.show(None, cx),
            A::Load(id) => self.start(
                format!("Loading {}…", short_name(&id)),
                move |canvas| load_plugin(canvas, &id, false),
                window,
                cx,
            ),
            A::Allow(id) => self.start(
                format!("Loading {}…", short_name(&id)),
                move |canvas| load_plugin(canvas, &id, true),
                window,
                cx,
            ),
            A::Reload { id, components } => self.start(
                format!("Reloading {}…", short_name(&id)),
                move |canvas| reload_plugin(canvas, &id, &components),
                window,
                cx,
            ),
            A::Unload(id) => self.start(
                format!("Unloading {}…", short_name(&id)),
                move |canvas| unload_plugin(canvas, &id),
                window,
                cx,
            ),
            A::Install(id) => self.install(id, window, cx),
        }
    }

    /// Say what is about to happen, let a frame draw it, then do it here: the
    /// plugin host lives on this thread, and starting a plugin may take a
    /// second or two.
    fn start(
        &mut self,
        doing: String,
        work: impl FnOnce(&mut CanvasView<SharedClient>) -> Said + 'static,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) {
        if !self.busy(doing, cx) {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DRAW_FIRST).await;
            let _ = this.update(cx, |w, cx| w.change_plugins(work, cx));
        })
        .detach();
    }

    /// Download plugin *id* off this thread, then load it. A running older
    /// version stops first, since its files are about to be replaced, and
    /// runs again if the download fails.
    fn install(&mut self, id: String, window: &mut Window, cx: &mut Context<WeaveWindow>) {
        let name = short_name(&id);
        if !self.busy(format!("Downloading {name}…"), cx) {
            return;
        }
        let was_running = self.dialog.is_some_and(|d| {
            let mut plugins = d.read(cx).snapshot.plugins.iter();
            plugins.any(|p| p.id == id && p.state == PluginState::Loaded)
        });
        if was_running && let Err(why) = unload_plugin(self.canvas, &id) {
            self.show(Some(Err(why)), cx);
            return;
        }
        let job = match self.canvas.client.plugins_installer(&id) {
            Ok(job) => job,
            Err(e) => {
                self.show(Some(Err(e.message)), cx);
                return;
            }
        };
        let download = cx.background_executor().spawn(async move { job() });
        cx.spawn_in(window, async move |this, cx| {
            let installed = download.await;
            let _ = this.update(cx, |w, cx| {
                w.change_plugins(
                    move |canvas| match installed {
                        Ok(_) => load_plugin(canvas, &id, false),
                        Err(e) => {
                            if was_running {
                                let _ = load_plugin(canvas, &id, false);
                            }
                            Err(format!("{name} was not installed: {}", e.message))
                        }
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    /// Show what the dialog waits for; `false` while it waits already.
    fn busy(&self, doing: String, cx: &mut Context<WeaveWindow>) -> bool {
        let Some(dialog) = self.dialog else { return false };
        dialog.update(cx, |d, cx| {
            if d.busy.is_some() {
                return false;
            }
            d.busy = Some(doing);
            cx.notify();
            true
        })
    }

    /// Give the open dialog the plugins as they are now, and *said*.
    fn show(&mut self, said: Option<Said>, cx: &mut Context<WeaveWindow>) {
        cx.notify();
        let snapshot = PluginSnapshot::of(self.canvas);
        *self.waiting = snapshot.waiting();
        let Some(dialog) = self.dialog else {
            // Closed meanwhile: a failure still has to reach the person.
            if let Some(Err(why)) = said {
                *self.status = Some(why);
            }
            return;
        };
        dialog.update(cx, |d, cx| {
            d.snapshot = snapshot;
            d.busy = None;
            d.notice = said.map(|said| match said {
                Ok(said) => (true, said),
                Err(why) => (false, why),
            });
            cx.notify();
        });
    }
}

/// The loaded plugins that bring views of their own, as `plugins.list`
/// says them.
fn plugin_views(canvas: &mut CanvasView<SharedClient>) -> J {
    let list = canvas.client.call("plugins.list", json!({})).unwrap_or_default();
    let sets = list["sets"].as_array().into_iter().flatten().filter(|s| !s["ui"].is_null());
    json!({"sets": sets.collect::<Vec<_>>()})
}

/// Load plugin *id*; *allow* is the person's OK, given on its button.
fn load_plugin(canvas: &mut CanvasView<SharedClient>, id: &str, allow: bool) -> Said {
    let report = canvas.client.plugins_load_set(id, allow).map_err(|e| e.message)?;
    let name = short_name(id);
    let sets: Vec<&J> = report["sets"].as_array().into_iter().flatten().collect();
    let loaded: Vec<String> = sets
        .iter()
        .filter(|s| s["outcome"] == "loaded")
        .map(|s| short_name(s["id"].as_str().unwrap_or_default()))
        .collect();
    let own = sets.iter().find(|s| s["id"] == id);
    if own.is_none_or(|s| s["outcome"] != "refused") {
        return Ok(match loaded.as_slice() {
            [] => format!("{name} already runs."),
            _ => format!("Loaded {}.", loaded.join(", ")),
        });
    }
    let rules: Vec<&str> = own
        .into_iter()
        .flat_map(|s| s["findings"].as_array().into_iter().flatten())
        .filter(|f| f["severity"] == "error")
        .filter_map(|f| f["rule"].as_str())
        .collect();
    // Waiting for a person or for another plugin is no failure.
    if rules.iter().all(|r| *r == "WL314") {
        Ok(format!("{name} is installed and needs your OK."))
    } else if allow && rules.iter().all(|r| *r == "WL306") {
        Ok(format!("{name} is allowed, and waits for the plugins it uses."))
    } else {
        Err(format!("{name} did not load: see its row."))
    }
}

/// Reload *components* of plugin *id* from their files.
fn reload_plugin(canvas: &mut CanvasView<SharedClient>, id: &str, components: &[String]) -> Said {
    for component in components {
        let params = json!({"set": id, "component": component});
        let done = canvas.client.call("plugins.reload", params).map_err(|e| e.message)?;
        for report in done["reports"].as_array().into_iter().flatten() {
            if report["outcome"] == "refused" {
                let why = problems(&report["findings"], &[]);
                let why = why.first().map(|p| p.example.clone()).unwrap_or_default();
                return Err(format!("{} keeps its old build: {why}", short_name(id)));
            }
        }
    }
    Ok(format!("Reloaded {}.", short_name(id)))
}

/// Unload plugin *id*, until Weave starts again.
fn unload_plugin(canvas: &mut CanvasView<SharedClient>, id: &str) -> Said {
    let done = canvas.client.call("plugins.unload", json!({"set": id})).map_err(|e| e.message)?;
    let name = short_name(id);
    let back = "It loads again the next time Weave starts.";
    Ok(match done["open"].as_u64().unwrap_or(0) {
        0 => format!("Unloaded {name}. {back}"),
        1 => format!("Unloaded {name}. {back} Its node in the graph stays."),
        n => format!("Unloaded {name}. {back} Its {n} nodes in the graph stay."),
    })
}
