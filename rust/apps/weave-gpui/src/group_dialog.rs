// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Configure Group dialog (Qt's `GroupConfigDialog`, from a group
//! member's context menu): the group's title, which members it keeps, and
//! Ungroup. OK sends what changed as one `group.update`, one undo step.
//!
//! Qt's Ports and Layout tabs are not here: this window draws a group as a
//! frame round its members, not as one node with the ports and panes they
//! configure, and a group made here has neither in its spec.

use gpui_kit::component::input::InputState;
use gpui_kit::component::ActiveTheme as _;
use lace_widgets::controls::LineEdit;
use gpui_kit::{div, prelude::*, px, AnyElement, Context, Entity, SharedString, Window};

use crate::{sel, WeaveWindow};

/// The dialog's state while it is open.
pub struct GroupDialog {
    /// The group.
    pub uid: String,
    title: Entity<InputState>,
    /// The title it had.
    was: String,
    /// Each member (uid, its node's title) and whether the group keeps it.
    pub members: Vec<(String, String, bool)>,
    problem: Option<String>,
}

impl WeaveWindow {
    /// Open the Configure Group dialog on group *uid* as it is.
    pub fn configure_group(&mut self, uid: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(spec) = self.canvas.graph.groups.iter().find(|g| g["uuid"].as_str() == Some(uid)) else { return };
        let was = spec["title"].as_str().unwrap_or("Group").to_string();
        let members = spec["members"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m.as_str())
            .map(|m| {
                let title = self.canvas.graph.nodes.get(m).map_or_else(|| m.to_string(), |n| n.title.clone());
                (m.to_string(), title, true)
            })
            .collect();
        let value = was.clone();
        let title = cx.new(|cx| InputState::new(window, cx).default_value(value));
        self.group_dialog = Some(GroupDialog { uid: uid.to_string(), title, was, members, problem: None });
        cx.notify();
    }

    /// The group the dialog is open on (tests read it).
    pub fn configuring_group(&self) -> Option<&GroupDialog> {
        self.group_dialog.as_ref()
    }

    /// Keep or give back member *i*.
    pub fn toggle_group_member(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.group_dialog {
            if let Some(m) = d.members.get_mut(i) {
                m.2 = !m.2;
                d.problem = None;
            }
        }
        cx.notify();
    }

    /// Apply the dialog (one `group.update`) and close it, unless fewer
    /// than two members would be left.
    pub fn accept_group(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(d) = &mut self.group_dialog else { return false };
        let kept: Vec<String> = d.members.iter().filter(|m| m.2).map(|m| m.0.clone()).collect();
        if kept.len() < 2 {
            d.problem = Some("A group keeps two members or more: Ungroup dissolves it.".into());
            cx.notify();
            return false;
        }
        let typed = d.title.read(cx).value().trim().to_string();
        let title = (!typed.is_empty() && typed != d.was).then_some(typed);
        let members = (kept.len() < d.members.len()).then_some(kept);
        let uid = d.uid.clone();
        self.group_dialog = None;
        if title.is_some() || members.is_some() {
            let r = self.canvas.update_group(&uid, title.as_deref(), members.as_deref());
            self.report(r);
        }
        cx.notify();
        true
    }

    pub fn cancel_group(&mut self, cx: &mut Context<Self>) {
        self.group_dialog = None;
        cx.notify();
    }

    /// The dialog's Ungroup: dissolve the group and close.
    pub fn dissolve_group(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = self.group_dialog.take() {
            let r = self.canvas.remove_group(&d.uid);
            self.report(r);
        }
        cx.notify();
    }

    /// The dialog over the window, while it is open.
    pub(crate) fn group_dialog_element(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.group_dialog.as_ref()?;
        self.ensure_lace(cx);
        let d = self.group_dialog.as_ref()?;
        let handle = cx.entity().downgrade();
        let button = |id: String, label: &str, primary: bool, on: Box<dyn Fn(&mut WeaveWindow, &mut Context<WeaveWindow>)>| {
            let h = handle.clone();
            let b = crate::lace_button(id.clone(), label);
            let b = if primary { b.default_button() } else { b };
            div().debug_selector(sel(id)).child(b.on_click(move |_, cx| {
                let _ = h.update(cx, |w, cx| on(w, cx));
            }))
        };
        let muted = cx.theme().muted_foreground;
        let mut members = div().flex().flex_col().gap_1();
        for (i, (_, title, keep)) in d.members.iter().enumerate() {
            let toggle = if *keep { "Remove" } else { "Keep" };
            members = members.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .debug_selector(sel(format!("group-member:{i}")))
                    .child(
                        div()
                            .flex_1()
                            .when(!*keep, |r| r.text_color(muted).line_through())
                            .child(SharedString::from(title.clone())),
                    )
                    .child(button(
                        format!("group-member:{i}:toggle"),
                        toggle,
                        false,
                        Box::new(move |w, cx| w.toggle_group_member(i, cx)),
                    )),
            );
        }
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .child(button("group:ungroup".into(), "Ungroup", false, Box::new(|w, cx| w.dissolve_group(cx))))
            .children(d.problem.clone().map(|p| div().flex_1().text_color(cx.theme().danger).child(SharedString::from(p))))
            .child(div().flex_1())
            .child(button("group:cancel".into(), "Cancel", false, Box::new(|w, cx| w.cancel_group(cx))))
            .child(button(
                "group:ok".into(),
                "OK",
                true,
                Box::new(|w, cx| {
                    w.accept_group(cx);
                }),
            ));
        let heading = format!("Configure {}", d.was);
        Some(
            div()
                .absolute()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui_kit::hsla(0.0, 0.0, 0.0, 0.35))
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w(px(420.0))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .p_4()
                        .rounded_md()
                        .border_1()
                        .border_color(cx.theme().border)
                        .bg(cx.theme().popover)
                        .text_color(cx.theme().popover_foreground)
                        .shadow_lg()
                        .debug_selector(sel("group-dialog".into()))
                        .child(div().font_weight(gpui_kit::FontWeight::BOLD).child(SharedString::from(heading)))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().w(px(52.0)).text_sm().child("Title"))
                                .child(
                                    div()
                                        .flex_1()
                                        .h(gpui_kit::rems(1.5))
                                        .debug_selector(sel("group:title".into()))
                                        .child(LineEdit::new(SharedString::from("group:title:edit"), &d.title).fill()),
                                ),
                        )
                        .child(div().text_sm().text_color(muted).child("Members (a removed one returns to the canvas)"))
                        .child(members)
                        .child(footer),
                )
                .into_any_element(),
        )
    }
}
