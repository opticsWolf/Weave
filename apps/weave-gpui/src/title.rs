// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Renaming a node in place, as Qt's `EditableTitle` does: a double-click
//! on its title opens a field there with the title selected; Enter or a
//! click elsewhere keeps the new one (one `node.rename`, one undo step),
//! Esc drops it.

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, Hsla, SharedString, Subscription, Window, div, prelude::*, px,
};
use serde_json::json;

use crate::canvas_pane::CanvasPane;
use crate::{TITLE_PX, WeaveWindow, report, sel};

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
    /// Open the title field on node (or group) *uid*.
    pub fn edit_title(&mut self, uid: &str, window: &mut Window, cx: &mut Context<Self>) {
        let title = match (self.canvas.graph.nodes.get(uid), self.canvas.layout.group(uid)) {
            (Some(n), _) => n.title.clone(),
            (None, Some(g)) => g.title.clone(),
            _ => return,
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(title));
        let sub = cx.subscribe_in(&input, window, |this, _state, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_title(window, cx),
            _ => {}
        });
        input.update(cx, |s, cx| {
            s.focus(window, cx);
            s.select_all(window, cx);
        });
        self.cards.title_edit = Some(TitleEdit { uid: uid.to_string(), input, _subscription: sub });
        cx.notify();
    }

    /// Keep the edited title (an empty or unchanged one is dropped).
    pub fn commit_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.cards.title_edit.take() else { return };
        let text = edit.input.read(cx).value().trim().to_string();
        let group = self
            .canvas
            .layout
            .group(&edit.uid)
            .filter(|_| !self.canvas.graph.nodes.contains_key(&edit.uid))
            .cloned();
        let old = match &group {
            Some(g) => Some(g.title.clone()),
            None => self.canvas.graph.nodes.get(&edit.uid).map(|n| n.title.clone()),
        };
        if !text.is_empty() && old.as_deref() != Some(text.as_str()) {
            if let Some(g) = group {
                // A group: its spec with the new title, one undo step.
                let mut spec = g.spec.clone();
                spec.title = text;
                spec.pos = (g.rect.x, g.rect.y);
                let r = self.canvas.replace_group(spec.to_json(), "Rename group");
                report(&mut self.status, r);
            } else {
                let r = self.canvas.client.call("node.rename", json!({"uid": edit.uid, "title": text}));
                report(&mut self.status, r);
                let r = self.canvas.sync();
                report(&mut self.status, r);
            }
        }
        self.focus_canvas(window, cx);
        cx.notify();
    }

    /// Drop the edit.
    pub fn cancel_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cards.title_edit = None;
        self.focus_canvas(window, cx);
        cx.notify();
    }
}

impl CanvasPane {
    /// The field in place of node *uid*'s title, if it is being renamed:
    /// the title's own text (*color*, bold when *bold*, at zoom *z*) on the
    /// header, no box of its own, only a faint dashed outline.
    ///
    /// It reads the pane's own in-place edit; its keys and its closing are
    /// the window's (`title.rs`).
    /// What the title field holds (tests read it).
    pub fn title_value(&self, cx: &gpui_kit::App) -> Option<String> {
        self.title_edit.as_ref().map(|e| e.input.read(cx).value().to_string())
    }

    /// The title being edited, if any (tests read it).
    pub fn editing_title(&self) -> Option<SharedString> {
        self.title_edit.as_ref().map(|e| SharedString::from(e.uid.clone()))
    }

    pub(crate) fn title_field(
        &self,
        uid: &str,
        color: Hsla,
        bold: bool,
        z: f32,
        cx: &mut Context<WeaveWindow>,
    ) -> Option<AnyElement> {
        let edit = self.title_edit.as_ref().filter(|e| e.uid == uid)?;
        let size = TITLE_PX * z;
        let line = (size * 1.4).round();
        Some(
            div()
                .flex_1()
                .min_w_0()
                .h(px(line + 2.0))
                .flex()
                .items_center()
                .border_1()
                .border_dashed()
                .border_color(color.opacity(0.45))
                .rounded(px(3.0 * z))
                .bg(color.opacity(0.06))
                .key_context(TITLE_CONTEXT)
                .debug_selector(sel(format!("title-edit:{uid}")))
                .on_action(cx.listener(|this, _: &TitleCancel, window, cx| this.cancel_title(window, cx)))
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Input::new(&edit.input)
                        .appearance(false)
                        .h(px(line))
                        .line_height(px(line))
                        .px(px(2.0 * z))
                        .py(px(0.0))
                        .text_size(px(size))
                        .text_color(color)
                        .font_weight(if bold { FontWeight::BOLD } else { FontWeight::NORMAL }),
                )
                .into_any_element(),
        )
    }
}
