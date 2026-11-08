// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Renaming a node in place, as Qt's `EditableTitle` does: a double-click
//! on its title opens a field there with the title selected; Enter or a
//! click elsewhere keeps the new one (one `node.rename`, one undo step),
//! Esc drops it.

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::Sizable as _;
use gpui_kit::{div, prelude::*, AnyElement, Context, Entity, SharedString, Subscription, Window};
use serde_json::json;

use crate::{sel, WeaveWindow};

/// The key context of the title field.
pub const TITLE_CONTEXT: &str = "WeaveTitle";

gpui_kit::actions!(weave_title, [TitleCancel]);

pub fn bind_title_keys(cx: &mut gpui_kit::App) {
    let context = format!("{TITLE_CONTEXT} > Input");
    cx.bind_keys([gpui_kit::KeyBinding::new("escape", TitleCancel, Some(context.as_str()))]);
}

/// A title being edited: the node, its field, what the field reports.
pub struct TitleEdit {
    pub uid: String,
    pub input: Entity<InputState>,
    _subscription: Subscription,
}

impl WeaveWindow {
    /// Open the title field on node *uid*.
    pub fn edit_title(&mut self, uid: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.canvas.graph.nodes.get(uid) else { return };
        let title = node.title.clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(title));
        let sub = cx.subscribe_in(&input, window, |this, _state, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_title(window, cx),
            _ => {}
        });
        input.update(cx, |s, cx| {
            s.focus(window, cx);
            s.select_all(window, cx);
        });
        self.title_edit = Some(TitleEdit { uid: uid.to_string(), input, _subscription: sub });
        cx.notify();
    }

    /// Keep the edited title (an empty or unchanged one is dropped).
    pub fn commit_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.title_edit.take() else { return };
        let text = edit.input.read(cx).value().trim().to_string();
        let old = self.canvas.graph.nodes.get(&edit.uid).map(|n| n.title.clone());
        if !text.is_empty() && old.as_deref() != Some(text.as_str()) {
            let r = self.canvas.client.call("node.rename", json!({"uid": edit.uid, "title": text}));
            self.report(r);
            let r = self.canvas.sync();
            self.report(r);
        }
        self.focus_canvas(window, cx);
        cx.notify();
    }

    /// Drop the edit.
    pub fn cancel_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.title_edit = None;
        self.focus_canvas(window, cx);
        cx.notify();
    }

    /// The field in place of node *uid*'s title, if it is being renamed.
    pub(crate) fn title_field(&self, uid: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let edit = self.title_edit.as_ref().filter(|e| e.uid == uid)?;
        Some(
            div()
                .flex_1()
                .min_w_0()
                .key_context(TITLE_CONTEXT)
                .debug_selector(sel(format!("title-edit:{uid}")))
                .on_action(cx.listener(|this, _: &TitleCancel, window, cx| this.cancel_title(window, cx)))
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(Input::new(&edit.input).xsmall())
                .into_any_element(),
        )
    }

    /// What the title field holds (tests read it).
    pub fn title_value(&self, cx: &gpui_kit::App) -> Option<String> {
        self.title_edit.as_ref().map(|e| e.input.read(cx).value().to_string())
    }

    /// The title being edited, if any (tests read it).
    pub fn editing_title(&self) -> Option<SharedString> {
        self.title_edit.as_ref().map(|e| SharedString::from(e.uid.clone()))
    }
}
