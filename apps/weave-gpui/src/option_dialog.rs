// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The settings of one entry of a tick list (Qt's `PydanticConfigDialog`),
//! opened with the pencil beside the entry.
//!
//! A `tree` option may declare `settings`: ordinary control rows. Their
//! values live in another control of the node, the one the tree names in
//! `settings_in`, as `{"<option>": {"<setting>": value}}`. Only what differs
//! from a setting's default is kept there, so a default that changes later
//! reaches every node that never touched it.
//!
//! The dialog is its own entity: it edits its own state and tells the window
//! what to do with an [`OptionDialogAction`]. OK is one undo step. It holds
//! the keyboard while it is open; Escape closes it.

use std::collections::BTreeMap;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{InputState, TextareaState};
use gpui_kit::{
    AnyElement, App, Context, ElementId, Entity, EventEmitter, FocusHandle, Focusable, SharedString, Window,
    div, prelude::*, px,
};
use lace_widgets::controls::{CheckBox, CheckState, ComboBox, LineEdit, SpinBox, TextEdit};
use lace_widgets::dialogs::DialogFrame;
use serde_json::{Map, Value as J, json};
use weave_view::form::{Field, Form, TreeItem, Widget, list_items, option_key};

use crate::sel;

/// The key context the dialog's bindings live in.
pub const OPTION_DIALOG_CONTEXT: &str = "WeaveOptionDialog";

gpui_kit::actions!(weave_option_dialog, [DismissOptionDialog]);

/// Bind the dialog's keys: Escape closes it.
pub fn bind_option_dialog_keys(cx: &mut App) {
    cx.bind_keys([crate::key_binding(cx, "escape", DismissOptionDialog, OPTION_DIALOG_CONTEXT)]);
}

/// The entry a dialog is opened on.
#[derive(Clone, Debug, PartialEq)]
pub struct OptionTarget {
    /// The node.
    pub uid: String,
    /// The control that keeps the settings.
    pub store: String,
    /// The entry, with the rows of its settings.
    pub item: TreeItem,
}

/// What the window does for the dialog. The dialog emits all but `Open`.
#[derive(Clone, Debug, PartialEq)]
pub enum OptionDialogAction {
    /// Open the dialog on an entry.
    Open(OptionTarget),
    /// OK: keep these values (the ones that are not the default) for the
    /// entry, and close.
    Apply { target: OptionTarget, values: Map<String, J> },
    /// Cancel (or Escape): close, changing nothing.
    Close,
}

/// `store` with the settings of entry *key* replaced by *values*; an entry
/// with none is left out.
pub fn with_settings(store: &J, key: &str, values: Map<String, J>) -> J {
    let mut all = store.as_object().cloned().unwrap_or_default();
    if values.is_empty() {
        all.remove(key);
    } else {
        all.insert(key.to_string(), J::Object(values));
    }
    J::Object(all)
}

/// What a typed setting is edited in.
enum Editor {
    Line(Entity<InputState>),
    Lines(Entity<TextareaState>),
}

/// The dialog's state while it is open.
pub struct OptionDialog {
    target: OptionTarget,
    /// The settings as the dialog holds them.
    form: Form,
    /// The values they have when nobody changed them.
    defaults: BTreeMap<String, J>,
    editors: BTreeMap<String, Editor>,
    focus: FocusHandle,
}

impl EventEmitter<OptionDialogAction> for OptionDialog {}

impl Focusable for OptionDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The text field *f* is typed in, as its editor shows its value.
fn typed_text(f: &Field) -> Option<String> {
    Some(match &f.widget {
        Widget::Float { .. } | Widget::Int { .. } | Widget::Text { .. } => {
            crate::inspector_pane::input_text(f)
        }
        Widget::List { .. } => list_items(&f.value).join("\n"),
        _ => return None,
    })
}

/// The widget value *text* typed into *f* stands for; `None`: not a number.
fn typed_value(f: &Field, text: &str) -> Option<J> {
    match &f.widget {
        Widget::Float { .. } | Widget::Int { .. } => {
            let n = text.trim().replace(',', ".").parse::<f64>().ok().filter(|n| n.is_finite())?;
            Some(f.widget_value(&json!(n)))
        }
        Widget::List { .. } => {
            Some(json!(text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>()))
        }
        _ => Some(json!(text)),
    }
}

impl OptionDialog {
    /// The dialog on *target*, over what *store* (the settings control's
    /// value) keeps for it.
    pub fn new(target: OptionTarget, store: &J, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut form = Form::from_rows(&target.item.settings);
        let named = |form: &Form| -> Vec<String> {
            form.fields.iter().filter(|f| f.is_value()).filter_map(|f| f.name.clone()).collect()
        };
        let defaults = named(&form)
            .into_iter()
            .filter_map(|n| form.get(&n).map(|f| (n.clone(), f.param_value(&f.value))))
            .collect();
        let kept = &store[option_key(&target.item.value).as_str()];
        for name in named(&form) {
            let Some(value) = kept.get(&name) else { continue };
            let widget_value = form.get(&name).map(|f| f.widget_value(value)).unwrap_or(J::Null);
            form.edit(&name, widget_value);
        }
        let mut dialog =
            OptionDialog { target, form, defaults, editors: BTreeMap::new(), focus: cx.focus_handle() };
        dialog.make_editors(window, cx);
        dialog
    }

    /// Give every typed setting an editor that shows its value.
    fn make_editors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editors.clear();
        for f in &self.form.fields {
            let (Some(name), Some(text)) = (f.name.clone(), typed_text(f)) else { continue };
            let several = matches!(f.widget, Widget::List { .. } | Widget::Text { multiline: true, .. });
            let hint = match &f.widget {
                Widget::Text { placeholder, .. } | Widget::List { placeholder, .. } => placeholder.clone(),
                _ => String::new(),
            };
            let editor = if several {
                Editor::Lines(cx.new(|cx| {
                    TextareaState::new(window, cx).default_value(text).placeholder(hint).context_menu(false)
                }))
            } else {
                Editor::Line(cx.new(|cx| InputState::new(window, cx).default_value(text).placeholder(hint)))
            };
            self.editors.insert(name, editor);
        }
    }

    /// Set setting *name* to a widget value (a tick, a pick).
    pub fn set(&mut self, name: &str, widget_value: J, cx: &mut Context<Self>) {
        self.form.edit(name, widget_value);
        cx.notify();
    }

    /// Back to every setting's default.
    pub fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.form = Form::from_rows(&self.target.item.settings);
        self.make_editors(window, cx);
        cx.notify();
    }

    /// Cancel: ask the window to close the dialog.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(OptionDialogAction::Close);
    }

    /// OK: ask the window to keep what differs from the defaults. A number
    /// that cannot be read keeps the value it had.
    pub fn accept(&mut self, cx: &mut Context<Self>) {
        for (name, editor) in &self.editors {
            let text = match editor {
                Editor::Line(s) => s.read(cx).value().to_string(),
                Editor::Lines(s) => s.read(cx).value().to_string(),
            };
            if let Some(value) = self.form.get(name).and_then(|f| typed_value(f, &text)) {
                self.form.edit(name, value);
            }
        }
        let values = self
            .form
            .fields
            .iter()
            .filter(|f| f.is_value())
            .filter_map(|f| Some((f.name.clone()?, f.param_value(&f.value))))
            .filter(|(name, value)| self.defaults.get(name) != Some(value))
            .collect();
        cx.emit(OptionDialogAction::Apply { target: self.target.clone(), values });
    }

    /// What setting *f* is edited with.
    fn editor(&self, f: &Field, name: &str, cx: &Context<Self>) -> Option<AnyElement> {
        let id = ElementId::Name(SharedString::from(format!("option-setting:{name}:edit")));
        let (handle, key) = (cx.entity().downgrade(), name.to_string());
        let line = || match self.editors.get(name) {
            Some(Editor::Line(state)) => Some(state),
            _ => None,
        };
        let number = |min: f64, max: f64, step: f64, decimals: usize, suffix: &str| {
            let state = line()?;
            let spin = SpinBox::new(id.clone(), f.value.as_f64().unwrap_or(0.0))
                .fill()
                .input(state)
                .range(min, max)
                .step(step)
                .decimals(decimals)
                .suffix(suffix.to_string());
            let (handle, key) = (handle.clone(), key.clone());
            Some(
                spin.on_change(move |v, _, cx| {
                    let _ = handle.update(cx, |d, cx| d.set(&key, json!(v), cx));
                })
                .into_any_element(),
            )
        };
        match &f.widget {
            Widget::Bool { text } => {
                let check = CheckBox::new(id).checked(f.value.as_bool().unwrap_or(false));
                let check = if text.is_empty() { check } else { check.label(text.clone()) };
                let check = check.on_change(move |v: CheckState, _, cx| {
                    let _ = handle.update(cx, |d, cx| d.set(&key, json!(v == CheckState::Checked), cx));
                });
                Some(check.into_any_element())
            }
            Widget::Choice { items } => {
                let current = f.value.as_i64().filter(|i| *i >= 0).map(|i| i as usize);
                let combo = ComboBox::new(id, items.iter().map(|(t, _)| SharedString::from(t.clone())))
                    .selected(current)
                    .on_select(move |i, _, cx| {
                        let _ = handle.update(cx, |d, cx| d.set(&key, json!(i), cx));
                    });
                Some(combo.into_any_element())
            }
            Widget::Float { decimals, minimum, maximum, step, suffix } => {
                number(*minimum, *maximum, *step, *decimals as usize, suffix)
            }
            Widget::Int { minimum, maximum, step, suffix } => {
                number(*minimum as f64, *maximum as f64, *step as f64, 0, suffix)
            }
            _ => match self.editors.get(name)? {
                Editor::Line(state) => Some(LineEdit::new(id, state).fill().into_any_element()),
                Editor::Lines(state) => Some(TextEdit::new(id, state).into_any_element()),
            },
        }
    }

    /// One setting: its name, its editor, and what it does.
    fn row(&self, f: &Field, cx: &Context<Self>) -> Option<AnyElement> {
        let name = f.name.as_deref()?;
        let editor = self.editor(f, name, cx)?;
        let several = matches!(self.editors.get(name), Some(Editor::Lines(_)));
        let ticked = matches!(f.widget, Widget::Bool { .. });
        let edit = div()
            .flex_1()
            .min_w_0()
            .when(several, |d| d.h(px(96.0)))
            .when(!several && !ticked, |d| d.h(gpui_kit::rems(1.5)))
            .debug_selector(sel(format!("option-setting:{name}")))
            .child(editor);
        let label = div().w(px(150.0)).flex_none().text_sm().child(SharedString::from(f.caption_text()));
        let about = f.tooltip.trim();
        let muted = cx.theme().muted_foreground;
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .map(|d| if several { d.items_start() } else { d.items_center() })
                        .child(label)
                        .child(edit),
                )
                .when(!about.is_empty(), |d| {
                    d.child(div().text_sm().text_color(muted).child(SharedString::from(about.to_string())))
                })
                .into_any_element(),
        )
    }

    /// Reset, Cancel and OK.
    fn footer(&self, cx: &Context<Self>) -> impl IntoElement {
        type Act = fn(&mut OptionDialog, &mut Window, &mut Context<OptionDialog>);
        let button = |id: &'static str, label: &str, primary: bool, act: Act| {
            let handle = cx.entity().downgrade();
            let b = if primary {
                crate::button_look::primary_button(id, label)
            } else {
                crate::lace_button(id, label)
            };
            div().debug_selector(sel(id.to_string())).child(b.on_click(move |window, cx| {
                let _ = handle.update(cx, |d, cx| act(d, window, cx));
            }))
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(button("option:reset", "Reset", false, |d, window, cx| d.reset(window, cx)))
            .child(div().flex_1())
            .child(button("option:cancel", "Cancel", false, |d, _, cx| d.cancel(cx)))
            .child(button("option:ok", "OK", true, |d, _, cx| d.accept(cx)))
    }
}

impl Render for OptionDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<AnyElement> =
            self.form.fields.iter().filter(|f| f.visible).filter_map(|f| self.row(f, cx)).collect();
        let handle = cx.entity().downgrade();
        let muted = cx.theme().muted_foreground;
        let about = self.target.item.doc.trim().to_string();
        // A long form scrolls: the buttons always stay in the window.
        let room = (window.viewport_size().height - px(260.0)).max(px(120.0));
        crate::dialog_backdrop()
            .key_context(OPTION_DIALOG_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|d, _: &DismissOptionDialog, _, cx| d.cancel(cx)))
            .child(
                DialogFrame::new(format!("Settings: {}", self.target.item.label))
                    .width(px(520.0))
                    .selector("option-dialog")
                    .on_close(move |_, cx| {
                        let _ = handle.update(cx, |d, cx| d.cancel(cx));
                    })
                    .when(!about.is_empty(), |d| {
                        d.child(div().text_sm().text_color(muted).child(SharedString::from(about)))
                    })
                    .child(
                        div()
                            .id("option:rows")
                            .max_h(room)
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .children(rows),
                    )
                    .child(self.footer(cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_kept_per_entry_and_an_empty_set_is_left_out() {
        let one = with_settings(&J::Null, "budget", Map::from_iter([("max".to_string(), json!(5))]));
        assert_eq!(one, json!({"budget": {"max": 5}}));
        let two = with_settings(&one, "mask", Map::from_iter([("with".to_string(), json!("*"))]));
        assert_eq!(two, json!({"budget": {"max": 5}, "mask": {"with": "*"}}));
        assert_eq!(with_settings(&two, "budget", Map::new()), json!({"mask": {"with": "*"}}));
    }

    #[test]
    fn typed_settings_are_read_back_as_their_kind() {
        let f = weave_view::form::field(
            &json!({"kind": "int", "name": "n", "minimum": 1, "maximum": 9, "default": 3}),
        );
        assert_eq!(typed_value(&f, " 5 "), Some(json!(5)));
        assert_eq!(typed_value(&f, "50"), Some(json!(9)), "kept in its range");
        assert_eq!(typed_value(&f, "five"), None);
        let f = weave_view::form::field(&json!({"kind": "list", "name": "l", "default": ["a", "b"]}));
        assert_eq!(typed_text(&f).as_deref(), Some("a\nb"));
        assert_eq!(typed_value(&f, "a, b\n\n c "), Some(json!(["a, b", "c"])), "one entry per line");
    }
}
