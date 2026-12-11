// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The session file, as the Qt canvas's File menu has it: New, Save, Save
//! As, Recent Files, Open (Ctrl+N, Ctrl+S, Ctrl+Shift+S, Ctrl+O). The
//! window title names the file and marks unsaved changes (the history's
//! clean mark: an undo back to the saved state is clean again), and New,
//! Open and closing the window ask before unsaved changes are lost.
//!
//! A file is `session.save`'s text (`weave-document-1`). The top-level
//! keys a file brings that Weave does not own (`session.load`'s
//! `sections`, such as the Qt app's) are written back on save, so a file
//! round-trips through this window unchanged -- but `"panels"`, which the
//! window writes as the Qt app does: the open panels, the session layouts
//! and the active one (`weave_view::panels::Panels::document_json`). A file
//! opens its active layout, else the panels it was saved with.

use std::path::{Path, PathBuf};

use gpui_kit::{AnyElement, App, Context, Entity, PromptLevel, Window, div, prelude::*};
use serde_json::{Value as J, json};

use crate::{DockHost, KEY_CONTEXT, Style, WeaveWindow, report, sel};

/// How many files Recent Files keeps.
pub const RECENT_MAX: usize = 10;

/// What a new file is named until it is saved.
pub const UNTITLED: &str = "Untitled";

gpui_kit::actions!(weave_file, [NewSession, OpenSession, SaveSession, SaveSessionAs]);

/// The file commands' keys, the Qt canvas's.
pub const KEYS: [(&str, &str); 4] = [
    ("New", "secondary-n"),
    ("Open…", "secondary-o"),
    ("Save", "secondary-s"),
    ("Save As…", "secondary-shift-s"),
];

/// Bind the file commands' keys anywhere in the window (a node's field
/// holding the keyboard too).
pub fn bind_file_keys(cx: &mut App) {
    cx.bind_keys([
        gpui_kit::KeyBinding::new(KEYS[0].1, NewSession, Some(KEY_CONTEXT)),
        gpui_kit::KeyBinding::new(KEYS[1].1, OpenSession, Some(KEY_CONTEXT)),
        gpui_kit::KeyBinding::new(KEYS[2].1, SaveSession, Some(KEY_CONTEXT)),
        gpui_kit::KeyBinding::new(KEYS[3].1, SaveSessionAs, Some(KEY_CONTEXT)),
    ]);
}

/// What runs once unsaved changes are saved or let go.
pub type Then = Box<dyn FnOnce(&mut WeaveWindow, &mut Window, &mut Context<WeaveWindow>) + 'static>;

/// The session file of a window.
#[derive(Clone, Debug, Default)]
pub struct SessionFile {
    /// The file the session was opened from or last saved to.
    pub path: Option<PathBuf>,
    /// The top-level keys the file brought that Weave does not own,
    /// written back on save.
    pub sections: J,
    /// Recent Files, newest first (kept in the settings).
    pub recent: Vec<PathBuf>,
    /// The person said to close without saving.
    pub(crate) closing: bool,
    /// The layouts changed since the file was saved or opened (the Qt app
    /// makes these undoable steps of the document; here they only mark it
    /// unsaved).
    pub(crate) layouts_changed: bool,
    /// The title the window shows now.
    pub(crate) title: String,
}

impl SessionFile {
    /// Put *path* first in Recent Files.
    pub fn remember(&mut self, path: &Path) {
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_path_buf());
        self.recent.truncate(RECENT_MAX);
    }

    /// Recent Files from the settings' `recent_files`.
    pub fn read_recent(&mut self, saved: &J) {
        self.recent = saved["recent_files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p.as_str().map(PathBuf::from))
            .take(RECENT_MAX)
            .collect();
    }

    /// Recent Files as the settings keep them.
    pub fn recent_json(&self) -> J {
        json!(self.recent.iter().map(|p| p.display().to_string()).collect::<Vec<_>>())
    }

    /// The window title: the file's name, `*` while the session has *unsaved*
    /// changes ([`WeaveWindow::unsaved`]).
    pub fn title_text(&self, unsaved: bool) -> String {
        let name = self
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| UNTITLED.to_string());
        format!("{name}{} — Weave", if unsaved { " *" } else { "" })
    }

    /// Show [`SessionFile::title_text`] in *window*'s title bar, when it
    /// changed.
    pub(crate) fn show_title(&mut self, window: &mut Window, unsaved: bool) {
        let title = self.title_text(unsaved);
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
    }
}

/// Write *text* to *path* through a file beside it, so a failed write
/// leaves the old file whole.
fn write_whole(path: &Path, text: &str) -> Result<(), String> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".saving");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", path.display())
    })
}

/// Say *why* the session could not be read, written or opened in the status
/// line, and redraw: what a handler that borrowed the line can do about it.
fn fail(status: &mut Option<String>, why: String, cx: &mut Context<WeaveWindow>) {
    *status = Some(why);
    cx.notify();
}

/// The toolbar's File button: the File menu, at the canvas's corner. It draws
/// from the style's theme and dispatches through the entity, never the window
/// (`N16`).
pub(crate) fn file_tool(style: &Style, cx: &mut Context<WeaveWindow>) -> AnyElement {
    let handle = cx.entity().downgrade();
    div()
        .debug_selector(sel("tool:file".into()))
        .child(crate::push_button(&style.theme, "tool:file", "File", true, cx).on_click(move |window, cx| {
            let _ = handle.update(cx, |w, cx| {
                let at = w.canvas.viewport.to_world(weave_view::Point { x: 8.0, y: 8.0 });
                let open = crate::menu::MenuOp::Open { target: crate::menu::MenuTarget::File, at };
                w.dispatch_menu_command(crate::menu::MenuCommand::Menu(open), window, cx);
            });
        }))
        .into_any_element()
}

impl WeaveWindow {
    /// Whether the session has changes the file does not: the graph's, or
    /// the layouts'.
    pub fn unsaved(&self) -> bool {
        self.canvas.graph.dirty || self.file.layouts_changed
    }

    /// Take the panels and layouts of the file's `"panels"` section (none
    /// for a file without one: the open panels stay, the layouts go), and
    /// leave the dock's arrangement of it to the window that has one
    /// ([`DockHost::apply_pending_layout`]): a window opened on a file
    /// (`--session`) reads them before its first frame, and a session opened
    /// here arranges them in the handler that opened it.
    pub fn take_file_panels(&mut self) {
        let nodes = &self.canvas.graph.nodes;
        let section = self.file.sections.get("panels").cloned().unwrap_or(J::Null);
        if let Some(dock) = self.panels.read_document(&section, |u| nodes.contains_key(u)) {
            self.docks.pending_layout = Some(dock);
        }
        self.file.layouts_changed = false;
    }

    /// Take the file's panels and arrange the dock by them: what a session
    /// opened or started afresh does, in its own handler.
    fn take_file_panels_in(&mut self, cx: &mut Context<Self>) {
        self.take_file_panels();
        DockHost::apply_pending_layout(self, cx);
    }

    /// Empty the graph: `session.clear`, or, from a host without it
    /// (weave-control 1.0), every node removed.
    fn clear_graph(&mut self) -> Result<(), String> {
        if self.canvas.client.call("session.clear", json!({})).is_ok() {
            return Ok(());
        }
        let uids: Vec<String> = self.canvas.graph.nodes.keys().cloned().collect();
        if !uids.is_empty() {
            self.canvas.client.call("node.remove", json!({"uids": uids})).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Show the session the server holds now, from scratch.
    fn switched(&mut self, cx: &mut Context<Self>) {
        let r = self.canvas.reread();
        report(&mut self.status, r);
        // What was drawn for the old session's nodes.
        self.edits.clear();
        self.inspector.forget();
        self.cards.forget();
        self.cards.title_edit = None;
        self.menus.dismiss();
        // The old session's nodes are gone: their mirrors and pins close here,
        // in the handler that replaced the graph, and not in a frame (`W4.2`).
        DockHost::retain_panel_nodes(&self.canvas, &mut self.panels);
        if self.screen().w > 0.0 {
            let screen = self.screen();
            self.canvas.fit(screen);
        }
        cx.notify();
    }

    /// Start a new, empty session (no file yet). Unsaved changes are lost:
    /// [`WeaveWindow::new_session_asking`] asks first. A flush point: what an
    /// editor still holds goes before the graph it is editing does (`09`
    /// §A5.2).
    pub fn new_session(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        self.flush_all_edits(cx);
        self.clear_graph()?;
        self.file.path = None;
        self.file.sections = J::Null;
        self.status = None;
        self.switched(cx);
        self.take_file_panels_in(cx);
        Ok(())
    }

    /// Open the session file at *path* in place of this one. A file that
    /// is not a session leaves this one as it is. Unsaved changes are lost:
    /// [`WeaveWindow::open_asking`] asks first. The reload is a flush point:
    /// what an editor still holds goes before the graph it read is replaced
    /// (`09` §A5.2).
    pub fn open_path(&mut self, path: &Path, cx: &mut Context<Self>) -> Result<(), String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let session: J = serde_json::from_str(&text)
            .map_err(|e| format!("{}: not a session file ({e})", path.display()))?;
        if !session["nodes"].is_array() {
            return Err(format!("{}: not a session file (no node list)", path.display()));
        }
        self.flush_all_edits(cx);
        self.clear_graph()?;
        let loaded = self.canvas.client.call("session.load", json!({"text": text}));
        let loaded = match loaded {
            Ok(l) => l,
            Err(e) => {
                // The graph is empty now: a new session, not the old file.
                self.file.path = None;
                self.file.sections = J::Null;
                self.switched(cx);
                self.take_file_panels_in(cx);
                return Err(format!("{}: {e}", path.display()));
            }
        };
        self.file.path = Some(path.to_path_buf());
        self.file.sections = loaded["sections"].clone();
        self.file.remember(path);
        self.minimap_command(crate::map::MapCommand::SaveSettings);
        let dropped = loaded["dropped_wires"].as_array().map_or(0, Vec::len)
            + loaded["dropped_groups"].as_array().map_or(0, Vec::len);
        self.status =
            (dropped > 0).then(|| format!("{}: {dropped} wire(s) or group(s) did not load", path.display()));
        self.switched(cx);
        self.take_file_panels_in(cx);
        Ok(())
    }

    /// Save the session to *path* (it becomes the file), and mark it clean.
    pub fn save_to(&mut self, path: &Path, cx: &mut Context<Self>) -> Result<(), String> {
        let mut sections = match &self.file.sections {
            J::Object(_) => self.file.sections.clone(),
            _ => json!({}),
        };
        sections["panels"] = self.panels.document_json(self.docks.dock_state(cx));
        let saved = self
            .canvas
            .client
            .call("session.save", json!({"sections": sections}))
            .map_err(|e| e.to_string())?;
        let text = saved["text"].as_str().ok_or("session.save gave no text")?;
        write_whole(path, text)?;
        self.canvas.client.call("history.mark_clean", json!({})).map_err(|e| e.to_string())?;
        self.file.sections = sections;
        self.file.layouts_changed = false;
        self.file.path = Some(path.to_path_buf());
        self.file.remember(path);
        self.minimap_command(crate::map::MapCommand::SaveSettings);
        self.sync_canvas(cx);
        cx.notify();
        Ok(())
    }

    /// Run *then* now if nothing is unsaved; else ask Save, Don't Save or
    /// Cancel, and run it after a save or a Don't Save.
    pub fn ask_unsaved(&mut self, then: Then, window: &mut Window, cx: &mut Context<Self>) {
        if !self.unsaved() {
            then(self, window, cx);
            return;
        }
        let name = self
            .file
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map_or(UNTITLED.into(), |n| n.to_string_lossy());
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Save the changes to {name}?"),
            Some("They are lost if you don't save them."),
            &["Save", "Don't Save", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Ok(answer) = answer.await else { return };
            let _ = this.update_in(cx, move |w, window, cx| match answer {
                0 => w.save_then(Some(then), window, cx),
                1 => then(w, window, cx),
                _ => {}
            });
        })
        .detach();
    }

    /// Save to the file, or ask for one (Save As) when there is none; then
    /// run *then*, unless the save failed or was cancelled.
    pub fn save_then(&mut self, then: Option<Then>, window: &mut Window, cx: &mut Context<Self>) {
        match self.file.path.clone() {
            Some(path) => match self.save_to(&path, cx) {
                Ok(()) => {
                    if let Some(then) = then {
                        then(self, window, cx);
                    }
                }
                Err(e) => fail(&mut self.status, e, cx),
            },
            None => self.save_as_then(then, window, cx),
        }
    }

    /// Ask where to save, save there, then run *then*.
    pub fn save_as_then(&mut self, then: Option<Then>, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self
            .file
            .path
            .as_ref()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .or_else(|| self.file.recent.first().and_then(|p| p.parent().map(Path::to_path_buf)))
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        let suggested = self
            .file
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map_or_else(|| format!("{UNTITLED}.json"), |n| n.to_string_lossy().into_owned());
        let chosen = cx.prompt_for_new_path(&dir, Some(&suggested));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut path))) = chosen.await else { return };
            if path.extension().is_none() {
                path.set_extension("json");
            }
            let _ = this.update_in(cx, move |w, window, cx| match w.save_to(&path, cx) {
                Ok(()) => {
                    if let Some(then) = then {
                        then(w, window, cx);
                    }
                }
                Err(e) => fail(&mut w.status, e, cx),
            });
        })
        .detach();
    }

    /// New, asking about unsaved changes first.
    pub fn new_session_asking(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_unsaved(
            Box::new(|w, _, cx| {
                if let Err(e) = w.new_session(cx) {
                    fail(&mut w.status, e, cx);
                }
            }),
            window,
            cx,
        );
    }

    /// Open *path*, asking about unsaved changes first.
    pub fn open_path_asking(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_unsaved(
            Box::new(move |w, _, cx| {
                if let Err(e) = w.open_path(&path, cx) {
                    fail(&mut w.status, e, cx);
                }
            }),
            window,
            cx,
        );
    }

    /// Open…: ask about unsaved changes, then for a file.
    pub fn open_asking(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_unsaved(
            Box::new(|_, window, cx| {
                let paths = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some("Open".into()),
                });
                cx.spawn_in(window, async move |this, cx| {
                    let Ok(Ok(Some(paths))) = paths.await else { return };
                    let Some(path) = paths.into_iter().next() else { return };
                    let _ = this.update(cx, |w, cx| {
                        if let Err(e) = w.open_path(&path, cx) {
                            fail(&mut w.status, e, cx);
                        }
                    });
                })
                .detach();
            }),
            window,
            cx,
        );
    }

    /// Whether the window may close now: yes with nothing unsaved (or once
    /// the person has answered); else ask, and close after a save or a
    /// Don't Save.
    pub fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.file.closing || !self.unsaved() {
            return true;
        }
        self.ask_unsaved(
            Box::new(|w, window, _| {
                w.file.closing = true;
                window.remove_window();
            }),
            window,
            cx,
        );
        false
    }

    /// Ask before *view*'s window closes on unsaved changes.
    pub fn guard_close(view: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let view = view.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            view.update(cx, |w, cx| w.should_close(window, cx)).unwrap_or(true)
        });
    }
}
