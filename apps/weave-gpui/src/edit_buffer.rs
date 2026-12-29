// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The window's inline editors: the text input a row shows, the code editor a
//! code field shows (or its diff, read-only), the box a multi-line text field
//! shows, and the Markdown field being written in source instead of read
//! rendered. Each is one widget entity, keyed by its [`FieldKey`]; edits go to
//! the server one `param.set` per field, at the flush points
//! ([`WeaveWindow::flush_pending_edits`] and [`WeaveWindow::flush_all_edits`]),
//! never per frame.

use std::collections::BTreeSet;

use gpui_kit::component::input::AnyInputState;
use lace_viz_gpui::px::PxStyle;

use super::*;
use crate::chart::ChartShot;

/// The place of a field that shows in a node's own body.
const NODE_PLACE: &str = "node";

/// Which place a field's editors belong to: the node's own body, or one of the
/// window's panels (a dock panel's key).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum EditorPart {
    Node,
    Panel(String),
}

impl EditorPart {
    /// The part named *place*: `"node"` is the node's own body, anything else
    /// a panel's key.
    pub(crate) fn at(place: &str) -> Self {
        if place == NODE_PLACE { EditorPart::Node } else { EditorPart::Panel(place.to_string()) }
    }

    /// The place's name, as the shell's selectors spell it.
    pub(crate) fn place(&self) -> &str {
        match self {
            EditorPart::Node => NODE_PLACE,
            EditorPart::Panel(key) => key,
        }
    }
}

/// The key of a field's editors: the node (or group) *uid*, the field, and the
/// place it shows in. One key per editor, so the old tuple's index order can no
/// longer be confused, and a place that is the node's own body allocates
/// nothing.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct FieldKey {
    pub(crate) uid: String,
    pub(crate) field: String,
    pub(crate) part: EditorPart,
}

impl FieldKey {
    /// A field of node *uid*, wherever *place* shows it.
    pub(crate) fn at(uid: &str, field: &str, place: &str) -> Self {
        Self { uid: uid.to_string(), field: field.to_string(), part: EditorPart::at(place) }
    }

    /// Whether this is node *uid*'s field *field*, in any place.
    pub(crate) fn is_field(&self, uid: &str, field: &str) -> bool {
        self.uid == uid && self.field == field
    }

    /// Whether this key belongs to the node's own body.
    pub(crate) fn is_node(&self) -> bool {
        self.part == EditorPart::Node
    }

    /// Whether this key belongs to the place named *place*.
    pub(crate) fn at_place(&self, place: &str) -> bool {
        self.part == EditorPart::at(place)
    }
}

impl From<&FieldKey> for FieldKey {
    fn from(key: &FieldKey) -> Self {
        key.clone()
    }
}

impl From<&(String, String, String)> for FieldKey {
    /// The `(uid, field, place)` key the shell's callers and its tests spell.
    fn from((uid, field, place): &(String, String, String)) -> Self {
        FieldKey::at(uid, field, place)
    }
}

/// The window's inline editors and what they hold, by [`FieldKey`].
#[derive(Default)]
pub struct EditBuffer {
    /// The text inputs, per field and place.
    pub(crate) inputs: BTreeMap<FieldKey, Entity<InputState>>,
    /// The Markdown fields being edited: their source in a text area. The
    /// others show rendered.
    pub(crate) markdown_edits: BTreeMap<FieldKey, Entity<TextareaState>>,
    /// The code editors and listings, per field and place.
    pub(crate) code_editors: BTreeMap<FieldKey, Entity<EditorState>>,
    /// The boxes of multi-line text fields, per field and place.
    pub(crate) text_areas: BTreeMap<FieldKey, Entity<TextareaState>>,
    /// The multi-line boxes edited since their text was last committed.
    pub(crate) text_dirty: BTreeSet<FieldKey>,
    /// The code editors edited since their text was last committed.
    pub(crate) code_dirty: BTreeSet<FieldKey>,
    /// Cached parsed charts and hover state, per field and place.
    pub(crate) charts: BTreeMap<FieldKey, crate::chart::ChartSlot>,
    /// Shared view state (zoom, hidden series, toggles) per `(uid, field)`.
    pub(crate) chart_views:
        BTreeMap<(String, String), std::rc::Rc<std::cell::RefCell<crate::chart_view::ChartViewState>>>,
    /// The currently active node chart on the canvas (at most one).
    pub(crate) active_chart: Option<FieldKey>,
    /// The chart currently running a pointer drag (node or panel).
    pub(crate) dragging_chart: Option<FieldKey>,
    /// What the editors report to the window through (kept while they live).
    subscriptions: Vec<Subscription>,
}

impl EditBuffer {
    /// Number of cached chart slots held for node `uid` (used by tests).
    #[doc(hidden)]
    pub fn chart_count_for(&self, uid: &str) -> usize {
        self.charts.keys().filter(|k| k.uid == uid).count()
    }

    /// The shared view state of `(uid, field)`, if any.
    #[doc(hidden)]
    pub fn chart_view_state(&self, uid: &str, field: &str) -> Option<crate::chart_view::ChartViewState> {
        self.chart_views.get(&(uid.to_string(), field.to_string())).map(|v| v.borrow().clone())
    }

    /// Whether node chart `(uid, field)` is active on the canvas.
    #[doc(hidden)]
    pub fn is_chart_active(&self, uid: &str, field: &str) -> bool {
        self.active_chart.as_ref().is_some_and(|k| k.is_node() && k.uid == uid && k.field == field)
    }

    /// Last hover tooltip text for chart `(uid, field)` at `place`.
    #[doc(hidden)]
    pub fn chart_last_tip(&self, uid: &str, field: &str, place: &str) -> Option<String> {
        self.charts.get(&FieldKey::at(uid, field, place)).and_then(|s| s.last_tip())
    }

    /// Drop every editor: the session they drew has gone.
    pub(crate) fn clear(&mut self) {
        self.inputs.clear();
        self.markdown_edits.clear();
        self.code_editors.clear();
        self.text_areas.clear();
        self.text_dirty.clear();
        self.code_dirty.clear();
        self.charts.clear();
        self.chart_views.clear();
        self.active_chart = None;
        self.dragging_chart = None;
    }

    /// True when any node chart recorded a press that should bubble to the canvas.
    pub fn has_pending_chart_activate(&self) -> bool {
        self.charts.values().any(|s| s.has_pending_activate())
    }

    /// Clears pending click-to-activate presses on all charts.
    pub(crate) fn clear_pending_chart_activate(&self) {
        for s in self.charts.values() {
            s.clear_pending_activate();
        }
    }

    /// True when any chart (node or panel) is running a pointer drag.
    pub fn has_active_chart_drag(&self) -> bool {
        self.dragging_chart.as_ref().is_some_and(|k| self.charts.get(k).is_some_and(|s| s.has_drag()))
    }

    /// Forward a window-space pointer move to the dragging chart, if any.
    /// If no mouse button is pressed (released outside window / focus lost),
    /// finishes the drag cleanly instead.
    pub(crate) fn chart_drag_move(&self, window_pos: [f32; 2], pressed: bool) -> bool {
        let Some(k) = &self.dragging_chart else { return false };
        let Some(slot) = self.charts.get(k) else { return false };
        if !pressed {
            return slot.drag_finish();
        }
        slot.drag_move(window_pos)
    }

    /// Finish a running chart drag on button release anywhere.
    pub(crate) fn chart_drag_finish(&mut self) -> bool {
        let Some(k) = self.dragging_chart.take() else { return false };
        self.charts.get(&k).is_some_and(|s| s.drag_finish())
    }

    /// Handle Escape: cancels a running chart drag first; otherwise ends an
    /// active node chart (ignoring a stale one whose node lost selection).
    /// Returns `true` when consumed.
    pub fn chart_escape(&mut self, selection: &BTreeSet<String>) -> bool {
        self.retain_active_chart(selection);
        if let Some(k) = self.dragging_chart.take()
            && self.charts.get(&k).is_some_and(|s| s.drag_cancel())
        {
            return true;
        }
        self.active_chart.take().is_some()
    }

    /// Clears `active_chart` if its node is no longer selected.
    pub(crate) fn retain_active_chart(&mut self, selection: &BTreeSet<String>) {
        if self.active_chart.as_ref().is_some_and(|k| k.is_node() && !selection.contains(&k.uid)) {
            self.active_chart = None;
        }
    }

    /// Deactivates the active node chart if a press fell outside its bounds.
    pub(crate) fn chart_press_at(&mut self, window_pos: [f32; 2]) -> bool {
        let Some(k) = self.active_chart.as_ref() else { return false };
        let inside = self.charts.get(k).is_some_and(|s| s.contains_window_point(window_pos));
        if !inside {
            self.active_chart = None;
            return true;
        }
        false
    }

    /// Drops `active_chart` / `dragging_chart` if their slot was removed.
    pub(crate) fn sync_chart_refs(&mut self) {
        if self.active_chart.as_ref().is_some_and(|k| !self.charts.contains_key(k)) {
            self.active_chart = None;
        }
        if self.dragging_chart.as_ref().is_some_and(|k| !self.charts.contains_key(k)) {
            self.dragging_chart = None;
        }
    }

    /// Runs a chart context menu command on the slot (or shared view state).
    /// Returns `Some(tsv)` when `CopyData` should write to the clipboard.
    pub(crate) fn apply_chart_command(
        &self,
        uid: &str,
        field: &str,
        place: &str,
        command: crate::chart_view::ChartMenuCommand,
    ) -> (bool, Option<String>) {
        let key = FieldKey::at(uid, field, place);
        let Some(slot) = self.charts.get(&key) else { return (false, None) };
        if command == crate::chart_view::ChartMenuCommand::CopyData {
            return (false, Some(slot.tsv_data()));
        }
        (slot.apply_menu_command(command), None)
    }

    /// The chart of a field as a picture shows it, in the theme's colours;
    /// `None` without data.
    pub(crate) fn chart_shot(&self, uid: &str, field: &str, place: &str, cx: &App) -> Option<ChartShot> {
        self.charts.get(&FieldKey::at(uid, field, place))?.shot(&PxStyle::from_theme(cx.theme()))
    }

    /// The text box of *key*, whichever kind it is.
    fn any_text_box(&self, key: &FieldKey) -> Option<AnyInputState> {
        let line = self.inputs.get(key).cloned().map(AnyInputState::from);
        line.or_else(|| self.text_areas.get(key).cloned().map(AnyInputState::from))
            .or_else(|| self.code_editors.get(key).cloned().map(AnyInputState::from))
    }

    /// Cut, Copy, Paste or Select All in the text box of *key*:
    /// it takes the keyboard back and runs the kit's own action, so the
    /// edit is the text box's (committed on Enter or on leaving it).
    ///
    /// It runs the editor it holds and nothing else, so it is the buffer's own
    /// (`N16`).
    pub(crate) fn text_edit(
        &mut self,
        key: &FieldKey,
        edit: menu::TextEdit,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) {
        use gpui_kit::component::input::{Copy, Cut, Paste, SelectAll};
        let Some(state) = self.any_text_box(key) else { return };
        let focus = state.focus_handle(cx);
        window.focus(&focus, cx);
        let action: Box<dyn gpui_kit::Action> = match edit {
            menu::TextEdit::Cut => Box::new(Cut),
            menu::TextEdit::Copy => Box::new(Copy),
            menu::TextEdit::Paste => Box::new(Paste),
            menu::TextEdit::SelectAll => Box::new(SelectAll),
        };
        focus.dispatch_action(action.as_ref(), window, cx);
        cx.notify();
    }

    /// The source of Markdown field (*uid*, *name*) at *place* while it is
    /// being edited, and whether its text area has the keyboard.
    pub fn markdown_source(
        &self,
        uid: &str,
        name: &str,
        place: &str,
        window: &Window,
        cx: &gpui_kit::App,
    ) -> Option<(String, bool)> {
        text_and_focus(self.markdown_edits.get(&FieldKey::at(uid, name, place)).cloned(), window, cx)
    }

    /// The text of multi-line field (*uid*, *name*)'s box at *place*, and
    /// whether the box has the keyboard.
    pub fn text_area_text(
        &self,
        uid: &str,
        name: &str,
        place: &str,
        window: &Window,
        cx: &gpui_kit::App,
    ) -> Option<(String, bool)> {
        text_and_focus(self.text_areas.get(&FieldKey::at(uid, name, place)).cloned(), window, cx)
    }

    /// The text of code field (*uid*, *name*)'s editor at *place*, and
    /// whether the editor has the keyboard.
    pub fn code_text(
        &self,
        uid: &str,
        name: &str,
        place: &str,
        window: &Window,
        cx: &gpui_kit::App,
    ) -> Option<(String, bool)> {
        text_and_focus(self.code_editors.get(&FieldKey::at(uid, name, place)).cloned(), window, cx)
    }
}

/// The grey hint an empty editable Markdown box shows: the row's own
/// `placeholder` when it names one, else what to do with the box.
fn markdown_placeholder(f: &Field) -> String {
    f.schema
        .as_ref()
        .and_then(|s| s.get("placeholder"))
        .and_then(J::as_str)
        .filter(|p| !p.is_empty())
        .map_or_else(|| "Click to edit Markdown...".to_string(), str::to_string)
}

/// Lace's theme-derived Markdown style, with inline code and fenced code block
/// sizes scaled by `scale` so they zoom alongside body text (which uses `rem`).
fn markdown_style(theme: &gpui_kit::component::theme::Theme, scale: f32) -> gpui_kit::base::TextViewStyle {
    let style = lace_gpui::markdown::code_style_for_theme(theme);
    if (scale - 1.0).abs() <= f32::EPSILON || !scale.is_finite() || scale <= 0.0 {
        return style;
    }
    let palette = lace_gpui::markdown::palette_for_theme(theme);
    let inline = gpui_kit::StyleRefinement::default()
        .font_family(palette.mono_font.clone())
        .text_size(palette.inline_mono_size * scale)
        .px(px(4.0 * scale))
        .py(px(1.0 * scale))
        .rounded(palette.radius_small * scale)
        .border_1()
        .border_color(palette.border);
    let block = gpui_kit::StyleRefinement::default()
        .font_family(palette.mono_font)
        .text_size(palette.mono_size * scale)
        .line_height(gpui_kit::relative(1.6))
        .px(palette.padding_x * scale)
        .pb(palette.padding_y * scale)
        .rounded(palette.radius * scale);
    style.with_inline_code_style(inline).with_code_block(block)
}

/// What an editor shows, and whether the keyboard is in it: the one question a
/// test asks of a Markdown source ([`EditBuffer::markdown_source`]), a
/// multi-line box ([`EditBuffer::text_area_text`]) and a code editor
/// ([`EditBuffer::code_text`]).
///
/// The three maps hold two state types, so this reads through the kit's
/// [`AnyInputState`], which holds either; a caller passes its own entity.
fn text_and_focus(
    editor: Option<impl Into<AnyInputState>>,
    window: &Window,
    cx: &gpui_kit::App,
) -> Option<(String, bool)> {
    let editor: AnyInputState = editor?.into();
    Some((editor.value(cx).to_string(), editor.focus_handle(cx).is_focused(window)))
}

/// The inline editors as the window shows them: one row's widget, a Markdown
/// field in source, a code or diff box, a multi-line text box -- and the flush
/// points that turn what they hold into `param.set`s.
impl WeaveWindow {
    /// A form edit: the field's widget value, sent as its parameter value.
    pub fn edit_field(&mut self, uid: &str, field: &Field, widget_value: J, cx: &mut Context<Self>) {
        let Some(name) = field.name.clone() else { return };
        let value = field.param_value(&field.widget_value(&field.param_value(&widget_value)));
        let r = self.canvas.set_param(uid, &name, value);
        report(&mut self.status, r);
        cx.notify();
    }

    /// Commit what a text input holds (enter, or leaving it).
    fn commit_input(&mut self, uid: &str, key: &str, text: &str, cx: &mut Context<Self>) {
        self.send_input(uid, key, text, true, cx);
    }

    /// Send what a text input holds while it is typed in (Qt's
    /// `textChanged`): the node updates live, and one run of typing folds
    /// into one undo step (the history's merge window, as a slider drag).
    fn live_input(&mut self, uid: &str, key: &str, text: &str, cx: &mut Context<Self>) {
        self.send_input(uid, key, text, false, cx);
    }

    /// [`commit_input`](Self::commit_input), or (not *finished*) a live
    /// edit, which a path's history does not remember yet.
    fn send_input(&mut self, uid: &str, key: &str, text: &str, finished: bool, cx: &mut Context<Self>) {
        let Some(f) =
            self.canvas.form(uid).and_then(|f| f.fields.into_iter().find(|f| f.name.as_deref() == Some(key)))
        else {
            return;
        };
        let value = match &f.widget {
            Widget::Float { .. } => match text.trim().parse::<f64>() {
                Ok(v) => json!(v),
                Err(_) => {
                    self.status = Some(format!("{key}: {text:?} is not a number"));
                    cx.notify();
                    return;
                }
            },
            Widget::Int { .. } => match text.trim().parse::<i64>() {
                Ok(v) => json!(v),
                Err(_) => {
                    self.status = Some(format!("{key}: {text:?} is not a whole number"));
                    cx.notify();
                    return;
                }
            },
            _ => json!(text),
        };
        if value != f.value {
            self.edit_field(uid, &f, value, cx);
        }
        // Typing finished: a path field with a history remembers it, as
        // Qt's picker does on `editingFinished`, changed or not.
        if finished && matches!(f.widget, Widget::Path { history, .. } if history > 0) {
            let (uid, name, path) = (uid.to_string(), key.to_string(), text.to_string());
            self.inspector_command(inspector_pane::InspectorCommand::RememberPath { uid, name, path }, cx);
        }
    }

    /// Start editing Markdown field (*uid*, *f*) at *place*: its source in a
    /// text area with the keyboard; leaving the area commits it, and so does
    /// Escape (`09` §A5.2: closing the source never drops what was typed).
    pub fn edit_markdown(
        &mut self,
        uid: &str,
        f: &Field,
        place: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = f.name.clone() else { return };
        let slot = FieldKey::at(uid, &name, place);
        let text = input_text(f);
        // No kit menu: opening it would take the keyboard, which closes
        // the source (`close_markdown_edit`).
        let placeholder = markdown_placeholder(f);
        let state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(SharedString::from(placeholder))
                .default_value(text)
                .context_menu(false)
        });
        let s = slot.clone();
        let sub = cx.subscribe_in(&state, window, move |this, state, ev: &InputEvent, window, cx| match ev {
            // Live while typed in; leaving shows it rendered again.
            InputEvent::Change if state.read(cx).focus_handle(cx).is_focused(window) => {
                let text = state.read(cx).value().to_string();
                this.live_input(&s.uid, &s.field, &text, cx);
            }
            InputEvent::Blur => this.close_markdown_edit(&s, cx),
            _ => {}
        });
        self.host.subscriptions.push(sub);
        // Escape closes the source too, committed like a blur: a text area
        // handles no key of its own, so the window's keystrokes are where it
        // is heard.
        let escaped = slot.clone();
        let sub = cx.observe_keystrokes(move |this, ev: &gpui_kit::KeystrokeEvent, _, cx| {
            if ev.keystroke.key.as_str() != "escape" || !this.edits.markdown_edits.contains_key(&escaped) {
                return;
            }
            this.close_markdown_edit(&escaped, cx);
        });
        self.host.subscriptions.push(sub);
        let focus = state.read(cx).focus_handle(cx);
        self.edits.markdown_edits.insert(slot, state);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Commit the Markdown source in *slot* and show it rendered again.
    fn close_markdown_edit(&mut self, slot: &FieldKey, cx: &mut Context<Self>) {
        let Some(state) = self.edits.markdown_edits.remove(slot) else { return };
        let text = state.read(cx).value().to_string();
        self.commit_input(&slot.uid, &slot.field, &text, cx);
        cx.notify();
    }

    /// Commit the text of the multi-line box in *slot*, if it was edited.
    fn commit_text_area(&mut self, slot: &FieldKey, cx: &mut Context<Self>) {
        if !self.edits.text_dirty.remove(slot) {
            return;
        }
        let Some(state) = self.edits.text_areas.get(slot) else { return };
        let text = state.read(cx).value().to_string();
        self.commit_input(&slot.uid, &slot.field, &text, cx);
    }

    /// Commit the code editor in *slot*'s text, if it was edited.
    fn commit_code(&mut self, slot: &FieldKey, cx: &mut Context<Self>) {
        if !self.edits.code_dirty.remove(slot) {
            return;
        }
        let Some(state) = self.edits.code_editors.get(slot) else { return };
        let text = state.read(cx).value().to_string();
        self.commit_input(&slot.uid, &slot.field, &text, cx);
        cx.notify();
    }

    /// Commit every edit the window still holds and no longer has the
    /// keyboard: the Markdown sources (closed, and shown rendered again), the
    /// code editors and the multi-line boxes, as their fields' values.
    ///
    /// Every explicit state change that reads or replaces the graph runs this
    /// first (`09` §A5.2 — zero lost edits): save and save-as, undo and redo,
    /// evaluate and `graph.start`, a selection change, a window close, a
    /// session switch or reconnect, and a graph reload that takes the node an
    /// editor is typing into away. What is *still* being typed in is left
    /// alone — the keyboard holds it, and its own events commit it (Blur,
    /// Enter, and Escape for a Markdown source) — so a flush never folds a
    /// run of typing into two undo steps, and no render ever commits.
    ///
    /// The window is read through [`WeaveWindow::flush_pending_edits`]'s own
    /// handle, for the handlers that have no window of their own (a poll, a
    /// menu entry). One that runs inside the window's own update cannot open it
    /// again, so it uses [`WeaveWindow::flush_pending_edits_in`] instead.
    pub(crate) fn flush_pending_edits(&mut self, cx: &mut Context<Self>) {
        let window = self.host.window;
        let mut held = |cx: &mut Context<Self>, handle: gpui_kit::FocusHandle| -> bool {
            window
                .and_then(|window| window.update(cx, |_, window, _| handle.is_focused(window)).ok())
                .unwrap_or(false)
        };
        self.commit_pending(cx, &mut held);
    }

    /// Commit every edit the window holds, the one being typed in included: a
    /// command the person asked for (save, undo and redo, evaluate, opening or
    /// closing a session) is a break in typing, so the editor's text is
    /// finished and settled with it. A poll is not (`flush_pending_edits`):
    /// committing a run of typing would fold it into two undo steps and move
    /// the cursor under the typist.
    pub(crate) fn flush_all_edits(&mut self, cx: &mut Context<Self>) {
        let mut held = |_: &mut Context<Self>, _: gpui_kit::FocusHandle| false;
        self.commit_pending(cx, &mut held);
    }

    /// [`WeaveWindow::flush_pending_edits`], in a window the caller already
    /// has: the canvas's own press handlers flush in the window they are
    /// dispatching in.
    pub(crate) fn flush_pending_edits_in(&mut self, window: &Window, cx: &mut Context<Self>) {
        let mut held = |_: &mut Context<Self>, handle: gpui_kit::FocusHandle| handle.is_focused(window);
        self.commit_pending(cx, &mut held);
    }

    /// The flush itself, with *held* saying whether an editor still has the
    /// keyboard.
    fn commit_pending(
        &mut self,
        cx: &mut Context<Self>,
        held: &mut dyn FnMut(&mut Context<Self>, gpui_kit::FocusHandle) -> bool,
    ) {
        let left: Vec<FieldKey> = self
            .edits
            .markdown_edits
            .iter()
            .filter(|(_, state)| {
                let handle = state.read(cx).focus_handle(cx);
                !held(cx, handle)
            })
            .map(|(slot, _)| slot.clone())
            .collect();
        for slot in left {
            self.close_markdown_edit(&slot, cx);
        }
        let left: Vec<FieldKey> = self
            .edits
            .code_dirty
            .iter()
            .filter(|slot| match self.edits.code_editors.get(*slot) {
                None => true,
                Some(state) => {
                    let handle = state.read(cx).focus_handle(cx);
                    !held(cx, handle)
                }
            })
            .cloned()
            .collect();
        for slot in left {
            self.commit_code(&slot, cx);
        }
        let left: Vec<FieldKey> = self
            .edits
            .text_dirty
            .iter()
            .filter(|slot| match self.edits.text_areas.get(*slot) {
                None => true,
                Some(state) => {
                    let handle = state.read(cx).focus_handle(cx);
                    !held(cx, handle)
                }
            })
            .cloned()
            .collect();
        for slot in left {
            self.commit_text_area(&slot, cx);
        }
    }

    /// Show the window's title in its title bar, when it changed: the app's
    /// own for a compiled app (`--target app`), or the file's name and `*`
    /// ([`WeaveWindow::title_text`]).
    ///
    /// The handlers that change what the title says call this — a save, a
    /// session switch, an edit that makes the file unsaved — and the first
    /// frame names the window once; a render never does (`09` §A5.2).
    pub(crate) fn refresh_title(&mut self, cx: &mut gpui_kit::App) {
        let Some(window) = self.host.window else { return };
        let title = match &self.app {
            Some(app) => app.title.clone(),
            None => self.file.title_text(self.unsaved()),
        };
        if title == self.file.title {
            return;
        }
        self.file.title = title.clone();
        window
            .update(cx, |_, window, _| {
                window.set_window_title(&title);
                // The title bar in the window says the same.
                window.refresh();
            })
            .ok();
    }
}

/// The editors themselves, made on first use and kept in step with their
/// fields: what the inspector's rows draw. Their events come back to the
/// window, whose flush points commit them. The caller has the Lace style
/// installed (`inspector_pane::ensure_lace`).
impl EditBuffer {
    /// The text input of (*uid*, *field*), made the first time it is shown
    /// and kept in step with the server while it is not being typed in.
    pub(crate) fn input_for(
        &mut self,
        uid: &str,
        f: &Field,
        place: &str,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> Entity<InputState> {
        let key = f.name.clone().unwrap_or_default();
        let text = input_text(f);
        if let Some(state) = self.inputs.get(&FieldKey::at(uid, &key, place)).cloned() {
            let focused = state.read(cx).focus_handle(cx).is_focused(window);
            if !focused && state.read(cx).value().as_ref() != text {
                state.update(cx, |s, cx| s.set_value(text, window, cx));
            }
            return state;
        }
        // The field's menu holds the text box's edits too, so the kit's own
        // right-click menu would be a second one.
        let placeholder = match &f.widget {
            Widget::Text { placeholder, .. } | Widget::Path { placeholder, .. } => placeholder.clone(),
            _ => String::new(),
        };
        let state = cx.new(|cx| {
            InputState::new(window, cx).default_value(text).placeholder(placeholder).context_menu(false)
        });
        // A number's text is committed by its spin box (`spin_box`), which
        // also steps it; every other text box commits here.
        if !matches!(f.widget, Widget::Float { .. } | Widget::Int { .. }) {
            let (u, k) = (uid.to_string(), key.clone());
            let sub = cx.subscribe_in(&state, window, move |this, state, ev: &InputEvent, window, cx| {
                let text = state.read(cx).value().to_string();
                match ev {
                    // Live while typed in; a change made from the server's
                    // value (not focused) sends nothing back.
                    InputEvent::Change if state.read(cx).focus_handle(cx).is_focused(window) => {
                        this.live_input(&u, &k, &text, cx)
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_input(&u, &k, &text, cx),
                    _ => {}
                }
            });
            self.subscriptions.push(sub);
        }
        self.inputs.insert(FieldKey::at(uid, &key, place), state.clone());
        state
    }

    /// A chart or plot field as a drawn chart, its hover state and layout kept per
    /// field and place, and its view state shared per `(uid, field)`.
    /// `scale` is the canvas zoom, `1.0` in a panel.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn chart_box(
        &mut self,
        id: String,
        uid: &str,
        f: &Field,
        place: &str,
        height: Pixels,
        scale: f32,
        node_selected: bool,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        let plot = matches!(f.widget, Widget::Display { format: DisplayFormat::Plot, .. });
        let field_name = f.name.as_deref().unwrap_or_default();
        let key = FieldKey::at(uid, field_name, place);
        let is_panel = place != "node";
        let is_active = !is_panel && node_selected && self.active_chart.as_ref() == Some(&key);
        let view = self.chart_views.entry((uid.to_string(), field_name.to_string())).or_default().clone();
        let slot = self.charts.entry(key.clone()).or_default();
        crate::chart::chart_box(
            id,
            slot,
            view,
            &f.value,
            plot,
            height,
            scale,
            is_panel,
            is_active,
            |w: &WeaveWindow| w.menus.menu().is_some(),
            move |w: &mut WeaveWindow, ev, _window, cx| match ev {
                crate::chart::ChartEvent::Activate => {
                    w.edits.active_chart = Some(key.clone());
                    cx.notify();
                }
                crate::chart::ChartEvent::DragStarted => {
                    w.edits.dragging_chart = Some(key.clone());
                }
                crate::chart::ChartEvent::DragFinished => {
                    if w.edits.dragging_chart.as_ref() == Some(&key) {
                        w.edits.dragging_chart = None;
                    }
                }
                crate::chart::ChartEvent::RightClick(info) => {
                    w.menus.right_chart = Some(menu::ChartPress {
                        node: key.uid.clone(),
                        field: key.field.clone(),
                        place: key.part.place().to_string(),
                        info,
                    });
                }
            },
            cx,
        )
    }

    /// Markdown, rendered with Lace's Mordant-backed `MarkdownView`: GFM
    /// tables and task lists, footnotes, math and frontmatter enabled, raw
    /// HTML literal and remote images blocked. For an editable field, clicking
    /// opens its source in a text area; leaving or Escape commits and renders
    /// it again. A Markdown display renders only, with its text selectable.
    /// `height` fixes the box (on a node); without, it grows with the text
    /// (in a panel). `scale` sizes inline code and code blocks with the
    /// canvas zoom (body text scales through `rem`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn markdown_box(
        &mut self,
        id: String,
        uid: &str,
        f: &Field,
        place: &str,
        height: Option<Pixels>,
        scale: f32,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        let editable = matches!(f.widget, Widget::Markdown) && f.name.is_some() && f.enabled;
        let slot = FieldKey::at(uid, f.name.as_deref().unwrap_or_default(), place);
        let frame = div().w_full().debug_selector(sel(id.clone()));
        let frame = match height {
            Some(h) => frame.h(h),
            None => frame.min_h(px(80.0)),
        };
        if let Some(state) = self.markdown_edits.get(&slot).filter(|_| editable) {
            let area = TextEdit::new(ElementId::Name(SharedString::from(format!("{id}:source:edit"))), state);
            return frame
                .child(div().size_full().debug_selector(sel(format!("{id}:source"))).child(area))
                .into_any_element();
        }
        let text = input_text(f);
        let shown = if text.trim().is_empty() && editable {
            // The hint stays inside the box, grey, until the source has a
            // first character.
            div()
                .id(SharedString::from(format!("{id}:placeholder")))
                .debug_selector(sel(format!("{id}:placeholder")))
                .italic()
                .text_color(cx.theme().muted_foreground)
                .child(SharedString::from(markdown_placeholder(f)))
                .into_any_element()
        } else {
            build_markdown_view(SharedString::from(format!("{id}:text")), text, scale, !editable, cx.theme())
                .into_any_element()
        };
        let view = div()
            .id(SharedString::from(format!("{id}:view")))
            .size_full()
            .overflow_y_scroll()
            .debug_selector(sel(format!("{id}:view")))
            .child(shown);
        let view = if editable {
            // An editable field is a text box whether or not it has the
            // keyboard: an input's fill, border, corners and padding, as the
            // line edits and text areas beside it are drawn.
            let (u, fc, p) = (uid.to_string(), f.clone(), place.to_string());
            view.bg(cx.theme().input_background())
                .border_1()
                .border_color(cx.theme().input)
                .rounded(cx.theme().radius)
                .px(px(8.0))
                .py(px(6.0))
                .cursor_text()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                        this.edit_markdown(&u, &fc, &p, window, cx)
                    }),
                )
        } else {
            view
        };
        frame.child(view).into_any_element()
    }

    /// Source code, as Qt's `CodeWidget` shows it: a `code` field in an
    /// editor with line numbers, highlighted in its language, committed
    /// when the editor loses the keyboard; a code or diff display in the
    /// same editor, read-only. `height` fixes the box.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn code_box(
        &mut self,
        id: String,
        uid: &str,
        f: &Field,
        place: &str,
        height: Pixels,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        let editable = matches!(f.widget, Widget::Code { .. }) && f.name.is_some() && f.enabled;
        let state = self.code_editor_for(uid, f, place, editable, window, cx);
        div()
            .w_full()
            .h(height)
            .debug_selector(sel(id))
            .child(Editor::new(&state).small().readonly(!editable).h(gpui_kit::relative(1.0)))
            .into_any_element()
    }

    /// The editor of code field (*uid*, *f*) at *place*, made on first use
    /// and kept in step with the field's value while it holds no edits.
    fn code_editor_for(
        &mut self,
        uid: &str,
        f: &Field,
        place: &str,
        editable: bool,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> Entity<EditorState> {
        let slot = FieldKey::at(uid, f.name.as_deref().unwrap_or_default(), place);
        let text = input_text(f);
        let language = match &f.widget {
            Widget::Code { language } | Widget::Display { format: DisplayFormat::Code { language }, .. } => {
                language.as_str()
            }
            Widget::Display { format: DisplayFormat::Diff, .. } => "diff",
            _ => "",
        };
        if let Some(state) = self.code_editors.get(&slot).cloned() {
            let held = editable
                && (self.code_dirty.contains(&slot) || state.read(cx).focus_handle(cx).is_focused(window));
            if !held && state.read(cx).value().as_ref() != text {
                state.update(cx, |s, cx| s.set_value(text, window, cx));
            }
            if state.read(cx).language_name().as_ref() != language {
                state.update(cx, |s, cx| s.set_highlighter(language.to_string(), cx));
            }
            return state;
        }
        // No kit menu: the field's menu is the one here.
        let state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(language.to_string())
                .default_value(text)
                .context_menu(false)
        });
        if editable {
            let s = slot.clone();
            let sub =
                cx.subscribe_in(&state, window, move |this, state, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => {
                        this.edits.code_dirty.insert(s.clone());
                        // Live while typed in, as a text box.
                        if state.read(cx).focus_handle(cx).is_focused(window) {
                            let text = state.read(cx).value().to_string();
                            this.live_input(&s.uid, &s.field, &text, cx);
                        }
                    }
                    InputEvent::Blur => this.commit_code(&s, cx),
                    _ => {}
                });
            self.subscriptions.push(sub);
        }
        self.code_editors.insert(slot, state.clone());
        state
    }

    pub(crate) fn live_text_area_value(&self, uid: &str, f: &Field, place: &str, cx: &App) -> String {
        let slot = FieldKey::at(uid, f.name.as_deref().unwrap_or_default(), place);
        match self.text_areas.get(&slot) {
            Some(state) => state.read(cx).value().to_string(),
            None => input_text(f),
        }
    }

    /// A multi-line text field, as Qt's `QTextEdit`: plain text in a box
    /// of `height` where Enter starts a new line, committed when the box
    /// loses the keyboard.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn text_area_box(
        &mut self,
        id: String,
        uid: &str,
        f: &Field,
        place: &str,
        height: Pixels,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        let slot = FieldKey::at(uid, f.name.as_deref().unwrap_or_default(), place);
        let text = input_text(f);
        let state = match self.text_areas.get(&slot).cloned() {
            Some(state) => {
                let held =
                    self.text_dirty.contains(&slot) || state.read(cx).focus_handle(cx).is_focused(window);
                if !held && state.read(cx).value().as_ref() != text {
                    state.update(cx, |s, cx| s.set_value(text, window, cx));
                }
                state
            }
            None => {
                let placeholder = match &f.widget {
                    Widget::Text { placeholder, .. } => placeholder.clone(),
                    _ => String::new(),
                };
                // No kit menu: the field's menu is the one here.
                let state = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .default_value(text)
                        .placeholder(placeholder)
                        .context_menu(false)
                });
                let s = slot.clone();
                let sub = cx.subscribe_in(&state, window, move |this, state, ev: &InputEvent, window, cx| {
                    match ev {
                        // Live while typed in, as a line edit.
                        InputEvent::Change if state.read(cx).focus_handle(cx).is_focused(window) => {
                            let text = state.read(cx).value().to_string();
                            this.live_input(&s.uid, &s.field, &text, cx);
                        }
                        InputEvent::Change => {
                            this.edits.text_dirty.insert(s.clone());
                        }
                        InputEvent::Blur => this.commit_text_area(&s, cx),
                        _ => {}
                    }
                });
                self.subscriptions.push(sub);
                self.text_areas.insert(slot, state.clone());
                state
            }
        };
        div()
            .w_full()
            .h(height)
            .debug_selector(sel(id.clone()))
            .child({
                TextEdit::new(ElementId::Name(SharedString::from(format!("{id}:edit"))), &state)
                    .disabled(!f.enabled)
            })
            .into_any_element()
    }
}

/// Build the Mordant-backed `MarkdownView` used by [`EditBuffer::markdown_box`],
/// with safe defaults: GFM, bare-URL linkify, footnotes, math and frontmatter
/// enabled; raw HTML literal, `trusted_document` off, and remote image fetching
/// disabled.
fn build_markdown_view(
    id: impl Into<ElementId>,
    text: String,
    scale: f32,
    selectable: bool,
    theme: &gpui_kit::component::theme::Theme,
) -> lace_gpui::markdown::MarkdownView {
    use lace_gpui::markdown::{MarkdownView, MediaPolicy};
    use std::sync::Arc;

    let style = markdown_style(theme, scale);
    MarkdownView::new(id, text)
        .gfm(true)
        .footnotes(true)
        .math(true)
        .frontmatter(true)
        .raw_html(false)
        .linkify(true)
        .media_policy(MediaPolicy::default())
        .trusted_document(false)
        // MediaPolicy::default() allows http/https images; override
        // so graphs never fetch remote images. Returning an error (not None)
        // triggers gpui-base's BrokenImage fallback, which shows the alt text.
        .image_source(|_| {
            gpui_kit::ImageSource::Custom(Arc::new(|_, _| {
                Some(Err(gpui_kit::ImageCacheError::Asset("remote images are disabled".into())))
            }))
        })
        .style(style)
        .selectable(selectable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[test]
    fn markdown_style_scales_code_sizes_with_zoom() {
        let theme = gpui_kit::component::theme::Theme::default();
        let at_1x = markdown_style(&theme, 1.0);
        let at_2x = markdown_style(&theme, 2.0);
        let s1 = at_1x.code_block().text.font_size.unwrap().to_pixels(px(16.0));
        let s2 = at_2x.code_block().text.font_size.unwrap().to_pixels(px(16.0));
        assert!((f32::from(s2) - f32::from(s1) * 2.0).abs() < 0.01, "s1={s1:?} s2={s2:?}");
    }

    #[gpui_kit::test]
    fn markdown_view_parses_table_footnote_math_code_and_keeps_raw_html_inert(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
        });
        let source = "\
---
title: Demo
---

| Col | Val |
|-----|-----|
| A   | 1   |

Text[^1] and $x^2$.

```rust
let a = 1;
```

<script>alert(1)</script>

![img](https://example.invalid/never.png)

[^1]: Footnote text.
";
        let state = cx.update(|cx| {
            let theme = cx.theme().clone();
            let view = build_markdown_view("test-md", source.to_string(), 1.0, true, &theme);
            view.create_state(cx)
        });
        cx.run_until_parked();
        state.read_with(cx, |st, _| {
            let rendered = st.rendered_text();
            assert_eq!(rendered.source(), source);
            let plain = rendered.as_str();
            assert!(plain.contains("Col") && plain.contains("Val"), "{plain}");
            assert!(plain.contains("Footnote text."), "{plain}");
            assert!(plain.contains("let a = 1;"), "{plain}");
            assert!(plain.contains("<script>alert(1)</script>"), "{plain}");
        });
    }

    #[gpui_kit::test]
    fn markdown_view_preserves_frontmatter_edge_cases_and_linkifies_bare_urls(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
        });
        let cases = [
            ("---\ntitle: x\n\nno end", &["title: x", "no end"][..]),
            ("---\nplain text\n---\n\nBody", &["plain text", "Body"][..]),
            ("---\ntitle: x\n\nnot yaml\n---\n\nBody", &["title: x", "not yaml", "Body"][..]),
            ("---\ntitle: \"unclosed\n---\n\nBody", &["unclosed", "Body"][..]),
            ("---\n- item\n---\n\nBody", &["item", "Body"][..]),
            ("---\n\nAfter rule", &["After rule"][..]),
            ("---", &[][..]),
            ("---\r\ntitle: x\r\n\r\nno end\r\n", &["title: x", "no end"][..]),
            ("---\r\ntitle: x\r\n\r\nnot yaml\r\n---\r\n\r\nBody\r\n", &["title: x", "not yaml", "Body"][..]),
            ("---\nt: >\"\n---\n\nBody", &["Body"][..]),
            ("---\npath: \"C:\\\\\"\n---\n\nBody", &["Body"][..]),
            ("---\nt: !foo!bar\n---\n\nBody", &["Body"][..]),
        ];
        for (i, (source, expected)) in cases.iter().enumerate() {
            let state = cx.update(|cx| {
                let theme = cx.theme().clone();
                let view =
                    build_markdown_view(format!("fm-case-{i}"), (*source).to_string(), 1.0, true, &theme);
                view.create_state(cx)
            });
            cx.run_until_parked();
            state.read_with(cx, |st, _| {
                let plain = st.rendered_text().as_str().to_string();
                assert!(!plain.contains("Error parsing YAML metadata"), "source={source:?} plain={plain:?}");
                assert!(
                    !plain.contains("YAML metadata must be a mapping"),
                    "source={source:?} plain={plain:?}"
                );
                for needle in *expected {
                    assert!(
                        plain.contains(needle),
                        "missing {needle:?} for source={source:?} plain={plain:?}"
                    );
                }
            });
        }

        // Valid CRLF frontmatter keeps its body.
        let valid_crlf = "---\r\ntitle: Hello\r\n---\r\n\r\nBody\r\n";
        let state = cx.update(|cx| {
            let theme = cx.theme().clone();
            let view = build_markdown_view("fm-valid-crlf", valid_crlf.to_string(), 1.0, true, &theme);
            view.create_state(cx)
        });
        cx.run_until_parked();
        state.read_with(cx, |st, _| {
            let plain = st.rendered_text().as_str().to_string();
            assert!(plain.contains("Body"), "{plain:?}");
            assert!(!plain.contains("Error parsing YAML metadata"), "{plain:?}");
        });

        // Bare URLs linkify with safe protocols only; MediaPolicy rejects ftp/javascript.
        let bare = "see https://example.com/a and www.example.com and ftp://example.com/b and [bad](javascript:alert(1))";
        let state = cx.update(|cx| {
            let theme = cx.theme().clone();
            let view = build_markdown_view("bare-links", bare.to_string(), 1.0, true, &theme);
            view.create_state(cx)
        });
        cx.run_until_parked();
        state.read_with(cx, |st, _| {
            let plain = st.rendered_text().as_str().to_string();
            assert!(plain.contains("https://example.com/a"), "{plain:?}");
            assert!(plain.contains("www.example.com"), "{plain:?}");
            assert!(plain.contains("ftp://example.com/b"), "{plain:?}");
            assert!(plain.contains("bad"), "{plain:?}");
        });
        let policy = lace_gpui::markdown::MediaPolicy::default();
        assert!(policy.allows_link("https://example.com/a"));
        assert!(policy.allows_link("http://www.example.com"));
        assert!(!policy.allows_link("ftp://example.com/b"));
        assert!(!policy.allows_link("javascript:alert(1)"));
    }

    #[gpui_kit::test]
    fn markdown_view_shows_alt_text_when_image_is_blocked(cx: &mut TestAppContext) {
        struct Holder {
            with_alt: lace_gpui::markdown::MarkdownView,
            with_alt_state: Entity<gpui_kit::base::TextViewState>,
            without_alt: lace_gpui::markdown::MarkdownView,
            without_alt_state: Entity<gpui_kit::base::TextViewState>,
        }
        impl Render for Holder {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .w(px(640.0))
                    .h(px(400.0))
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(8.0))
                    .child(
                        div()
                            .debug_selector(|| "img-with-alt".to_string())
                            .child(self.with_alt.render_state(&self.with_alt_state, cx)),
                    )
                    .child(
                        div()
                            .debug_selector(|| "img-without-alt".to_string())
                            .child(self.without_alt.render_state(&self.without_alt_state, cx)),
                    )
            }
        }
        cx.update(|cx| {
            gpui_kit::component::init(cx);
        });
        let theme = cx.update(|cx| cx.theme().clone());
        let with_alt = build_markdown_view(
            "blocked-img-alt",
            "![diagram alt text](https://example.invalid/pic.png)".to_string(),
            1.0,
            true,
            &theme,
        );
        let without_alt = build_markdown_view(
            "blocked-img-empty",
            "![](https://example.invalid/pic.png)".to_string(),
            1.0,
            true,
            &theme,
        );
        let with_alt_state = cx.update(|cx| with_alt.create_state(cx));
        let without_alt_state = cx.update(|cx| without_alt.create_state(cx));
        cx.run_until_parked();
        let window =
            cx.add_window(|_, _| Holder { with_alt, with_alt_state, without_alt, without_alt_state });
        let mut vcx = gpui_kit::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|w, _| w.refresh());
        vcx.run_until_parked();
        let with_bounds = vcx.debug_bounds("img-with-alt").expect("with-alt bounds");
        let without_bounds = vcx.debug_bounds("img-without-alt").expect("without-alt bounds");
        assert!(
            with_bounds.size.width > without_bounds.size.width,
            "blocked image should paint alt text: with={with_bounds:?} without={without_bounds:?}"
        );
    }
}
