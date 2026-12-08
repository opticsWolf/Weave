// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Configure Group dialog (Qt's `GroupConfigDialog`), opened from a
//! group's header button, a double-click on its header, or a member's
//! context menu. Over the title it has three tabs:
//!
//! - **Ports**: each member port the group exposes, shown or hidden, its
//!   label ("Member · port" when left empty) and its place on its side;
//! - **Layout**: pane captions, and each split's orientation and sizes;
//! - **Members**: which members the group keeps (a removed one returns to
//!   the canvas), and Ungroup.
//!
//! OK sends everything as one `graph.apply` (one undo step). A group from
//! an older or native spec (no layout, drawn as a frame) has only the
//! Members tab, sent as a `group.update`.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::InputState;
use gpui_kit::{AnyElement, Context, Entity, SharedString, Window, div, prelude::*, px};
use lace_widgets::controls::{CheckBox, CheckState, LineEdit, Segmented, TabBar, TabWidget};
use serde_json::{Value as J, json};
use weave_view::group::{GroupSpec, Split};

use crate::{WeaveWindow, sel};

/// What the dialog's buttons run when clicked.
type ButtonAction = Box<dyn Fn(&mut WeaveWindow, &mut Context<WeaveWindow>)>;

/// The dialog's tabs, in their order.
pub const GROUP_TABS: [&str; 3] = ["Ports", "Layout", "Members"];
/// The Members tab.
pub const MEMBERS_TAB: usize = 2;

/// The dialog's state while it is open.
pub struct GroupDialog {
    /// The group.
    pub uid: String,
    title: Entity<InputState>,
    /// The title it had.
    was: String,
    /// Each member (uid, its node's title) and whether the group keeps it.
    pub members: Vec<(String, String, bool)>,
    /// The tab shown.
    pub tab: usize,
    /// The group's spec as the dialog edits it (`None`: a frame-only
    /// group, Members alone).
    pub spec: Option<GroupSpec>,
    /// The spec as it was, to send nothing when nothing changed.
    original: Option<GroupSpec>,
    /// A label field per `spec.ports` entry.
    labels: Vec<Entity<InputState>>,
    /// A title field per member, in `members` order.
    member_titles: Vec<Entity<InputState>>,
    problem: Option<String>,
}

impl GroupDialog {
    fn member_title(&self, uid: &str) -> String {
        self.members.iter().find(|m| m.0 == uid).map_or_else(|| uid.to_string(), |m| m.1.clone())
    }

    /// The entries of one side, as indices into `spec.ports`, in order.
    fn side(&self, output: bool) -> Vec<usize> {
        let Some(spec) = &self.spec else { return Vec::new() };
        let mut ix: Vec<usize> =
            (0..spec.ports.len()).filter(|&i| spec.ports[i].is_output == output).collect();
        ix.sort_by_key(|&i| spec.ports[i].order);
        ix
    }
}

impl WeaveWindow {
    /// Open the Configure Group dialog on group *uid* as it is.
    pub fn configure_group(&mut self, uid: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(raw) = self.canvas.graph.groups.iter().find(|g| g["uuid"].as_str() == Some(uid)) else {
            return;
        };
        let was = raw["title"].as_str().unwrap_or("Group").to_string();
        let members: Vec<(String, String, bool)> = raw["members"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m.as_str())
            .map(|m| {
                let title = self.canvas.graph.nodes.get(m).map_or_else(|| m.to_string(), |n| n.title.clone());
                (m.to_string(), title, true)
            })
            .collect();
        // Where the group is drawn now: its spec with the drawn origin.
        let spec = self.canvas.layout.group(uid).map(|g| {
            let mut s = g.spec.clone();
            s.pos = (g.rect.x, g.rect.y);
            s
        });
        let title_of =
            |m: &str| members.iter().find(|x| x.0 == m).map_or_else(|| m.to_string(), |x| x.1.clone());
        let labels = spec
            .iter()
            .flat_map(|s| s.ports.iter())
            .map(|e| {
                let text = e.label.clone().unwrap_or_default();
                let hint = format!("{} · {}", title_of(&e.member), e.port);
                cx.new(|cx| InputState::new(window, cx).default_value(text).placeholder(hint))
            })
            .collect();
        let member_titles = members
            .iter()
            .map(|m| {
                let text = m.1.clone();
                cx.new(|cx| InputState::new(window, cx).default_value(text))
            })
            .collect();
        let value = was.clone();
        let title = cx.new(|cx| InputState::new(window, cx).default_value(value));
        let tab = if spec.is_some() { 0 } else { MEMBERS_TAB };
        self.group_dialog = Some(GroupDialog {
            uid: uid.to_string(),
            title,
            was,
            members,
            tab,
            original: spec.clone(),
            spec,
            labels,
            member_titles,
            problem: None,
        });
        cx.notify();
    }

    /// The group the dialog is open on (tests read it).
    pub fn configuring_group(&self) -> Option<&GroupDialog> {
        self.group_dialog.as_ref()
    }

    fn edit_group_dialog(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut GroupDialog)) {
        if let Some(d) = &mut self.group_dialog {
            f(d);
            d.problem = None;
        }
        cx.notify();
    }

    /// Show tab *i* (a frame-only group has Members alone).
    pub fn set_group_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        self.edit_group_dialog(cx, |d| {
            if i < GROUP_TABS.len() && (d.spec.is_some() || i == MEMBERS_TAB) {
                d.tab = i;
            }
        });
    }

    /// Keep or give back member *i*.
    pub fn toggle_group_member(&mut self, i: usize, cx: &mut Context<Self>) {
        self.edit_group_dialog(cx, |d| {
            if let Some(m) = d.members.get_mut(i) {
                m.2 = !m.2;
            }
        });
    }

    /// Show or hide exposed port *i* (an index into the spec's ports).
    pub fn toggle_group_port(&mut self, i: usize, cx: &mut Context<Self>) {
        self.edit_group_dialog(cx, |d| {
            if let Some(e) = d.spec.as_mut().and_then(|s| s.ports.get_mut(i)) {
                e.visible = !e.visible;
            }
        });
    }

    /// Move exposed port *i* one place up (or down) its side.
    pub fn move_group_port(&mut self, i: usize, up: bool, cx: &mut Context<Self>) {
        self.edit_group_dialog(cx, |d| {
            let Some(output) = d.spec.as_ref().and_then(|s| s.ports.get(i)).map(|e| e.is_output) else {
                return;
            };
            let mut side = d.side(output);
            let Some(at) = side.iter().position(|&x| x == i) else { return };
            let to = if up { at.checked_sub(1) } else { Some(at + 1).filter(|&t| t < side.len()) };
            let Some(to) = to else { return };
            side.swap(at, to);
            let spec = d.spec.as_mut().expect("a side has a spec");
            for (order, &ix) in side.iter().enumerate() {
                spec.ports[ix].order = order as i64;
            }
        });
    }

    /// Captions over the panes, or none.
    pub fn toggle_group_captions(&mut self, cx: &mut Context<Self>) {
        self.edit_group_dialog(cx, |d| {
            if let Some(s) = &mut d.spec {
                s.captions = !s.captions;
            }
        });
    }

    /// Split *k* (in `Split::splits` order) side by side or stacked.
    pub fn set_group_split(&mut self, k: usize, horizontal: bool, cx: &mut Context<Self>) {
        self.edit_group_dialog(cx, |d| {
            let Some(s) = &mut d.spec else { return };
            let Some((path, ..)) = s.layout.splits().into_iter().nth(k) else { return };
            if let Some(Split::Split { horizontal: h, .. }) = s.layout.at_mut(&path)
                && *h != horizontal
            {
                *h = horizontal;
                // The panes now share the other axis: fit the group again.
                s.size = (0.0, 0.0);
            }
        });
    }

    /// Give split *k*'s panes equal shares.
    pub fn even_group_split(&mut self, k: usize, cx: &mut Context<Self>) {
        self.edit_group_dialog(cx, |d| {
            let Some(s) = &mut d.spec else { return };
            let Some((path, ..)) = s.layout.splits().into_iter().nth(k) else { return };
            if let Some(Split::Split { sizes, .. }) = s.layout.at_mut(&path) {
                sizes.iter_mut().for_each(|x| *x = 1);
            }
        });
    }

    /// Apply the dialog and close it, unless fewer than two members would
    /// be left.
    pub fn accept_group(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(d) = &mut self.group_dialog else { return false };
        let kept: Vec<String> = d.members.iter().filter(|m| m.2).map(|m| m.0.clone()).collect();
        if kept.len() < 2 {
            d.problem = Some("A group keeps two members or more: Ungroup dissolves it.".into());
            cx.notify();
            return false;
        }
        let typed = d.title.read(cx).value().trim().to_string();
        // Members renamed in the Members tab (an emptied field keeps its title).
        let renames: Vec<J> = d
            .members
            .iter()
            .zip(&d.member_titles)
            .filter_map(|(m, field)| {
                let text = field.read(cx).value().trim().to_string();
                (!text.is_empty() && text != m.1)
                    .then(|| json!({"op": "set_title", "uid": m.0, "title": text}))
            })
            .collect();
        let r = match d.spec.clone() {
            Some(mut spec) => {
                if !typed.is_empty() {
                    spec.title = typed;
                }
                for (e, field) in spec.ports.iter_mut().zip(&d.labels) {
                    let text = field.read(cx).value().trim().to_string();
                    e.label = (!text.is_empty()).then_some(text);
                }
                let Some(spec) = spec.keeping(&kept) else {
                    d.problem = Some("A group keeps two members or more: Ungroup dissolves it.".into());
                    cx.notify();
                    return false;
                };
                let same = d.original.as_ref().is_some_and(|o| o.to_json() == spec.to_json());
                self.group_dialog = None;
                let spec = (!same).then(|| spec.to_json());
                self.canvas.replace_group_and(spec, renames, "Configure group")
            }
            None => {
                let title = (!typed.is_empty() && typed != d.was).then_some(typed);
                let members = (kept.len() < d.members.len()).then_some(kept);
                let uid = d.uid.clone();
                self.group_dialog = None;
                // A frame-only group: the renames, then its own change.
                let renamed = self.canvas.replace_group_and(None, renames, "Rename members");
                if renamed.is_err() {
                    renamed
                } else if title.is_some() || members.is_some() {
                    self.canvas.update_group(&uid, title.as_deref(), members.as_deref()).map(|_| ())
                } else {
                    Ok(())
                }
            }
        };
        self.report(r);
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
        let button = |id: String, label: &str, primary: bool, on: ButtonAction| {
            let h = handle.clone();
            let b = crate::lace_button(id.clone(), label);
            let b = if primary { b.default_button() } else { b };
            div().debug_selector(sel(id)).child(b.on_click(move |_, cx| {
                let _ = h.update(cx, |w, cx| on(w, cx));
            }))
        };
        let muted = cx.theme().muted_foreground;
        let heading_style = |text: &str| {
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::BOLD)
                .child(SharedString::from(text.to_string()))
        };
        let note = |text: &str| div().text_sm().text_color(muted).child(SharedString::from(text.to_string()));

        let pane: AnyElement = match d.tab {
            0 => {
                let spec = d.spec.as_ref()?;
                let mut col = div().flex().flex_col().gap_1();
                for (output, name) in [(false, "Inputs"), (true, "Outputs")] {
                    let side = d.side(output);
                    col = col.child(heading_style(name));
                    if side.is_empty() {
                        col = col.child(note("None"));
                    }
                    let last = side.len().saturating_sub(1);
                    for (at, &i) in side.iter().enumerate() {
                        let e = &spec.ports[i];
                        let gone = !d.members.iter().any(|m| m.0 == e.member && m.2);
                        let h = handle.clone();
                        let check = CheckBox::new(SharedString::from(format!("group-port:{i}:shown")))
                            .checked(e.visible)
                            .on_change(move |_: CheckState, _, cx| {
                                let _ = h.update(cx, |w, cx| w.toggle_group_port(i, cx));
                            });
                        let name = format!("{} · {}", d.member_title(&e.member), e.port);
                        col = col.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .debug_selector(sel(format!("group-port:{i}")))
                                .when(gone, |r| r.opacity(0.5))
                                .child(
                                    div().debug_selector(sel(format!("group-port:{i}:visible"))).child(check),
                                )
                                .child(
                                    div()
                                        .w(px(130.0))
                                        .text_sm()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .when(!e.visible, |r| r.text_color(muted))
                                        .child(SharedString::from(name)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .h(gpui_kit::rems(1.5))
                                        .debug_selector(sel(format!("group-port:{i}:label")))
                                        .child(
                                            LineEdit::new(
                                                SharedString::from(format!("group-port:{i}:edit")),
                                                &d.labels[i],
                                            )
                                            .fill(),
                                        ),
                                )
                                .child(div().when(at == 0, |r| r.opacity(0.4)).child(button(
                                    format!("group-port:{i}:up"),
                                    "↑",
                                    false,
                                    Box::new(move |w, cx| w.move_group_port(i, true, cx)),
                                )))
                                .child(div().when(at == last, |r| r.opacity(0.4)).child(button(
                                    format!("group-port:{i}:down"),
                                    "↓",
                                    false,
                                    Box::new(move |w, cx| w.move_group_port(i, false, cx)),
                                ))),
                        );
                    }
                }
                col.child(note("An empty label shows \"Member · port\".")).into_any_element()
            }
            1 => {
                let spec = d.spec.as_ref()?;
                let h = handle.clone();
                let captions = CheckBox::new(SharedString::from("group:captions:check"))
                    .label("Captions over the panes")
                    .checked(spec.captions)
                    .on_change(move |_: CheckState, _, cx| {
                        let _ = h.update(cx, |w, cx| w.toggle_group_captions(cx));
                    });
                let mut col = div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().debug_selector(sel("group:captions".into())).child(captions));
                let splits = spec.layout.splits();
                if splits.is_empty() {
                    col = col.child(note("One pane: nothing to split."));
                }
                for (k, (path, horizontal, n)) in splits.into_iter().enumerate() {
                    let h = handle.clone();
                    let seg = Segmented::new(
                        SharedString::from(format!("group-split:{k}:axis")),
                        ["Side by side", "Stacked"],
                    )
                    .selected(if horizontal { 0 } else { 1 })
                    .on_select(move |ix, _, cx| {
                        let _ = h.update(cx, |w, cx| w.set_group_split(k, ix == 0, cx));
                    });
                    let name = if path.is_empty() {
                        format!("Outer split, {n} panes")
                    } else {
                        format!("Split {}, {n} panes", k + 1)
                    };
                    col = col.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .debug_selector(sel(format!("group-split:{k}")))
                            .child(div().flex_1().text_sm().child(SharedString::from(name)))
                            .child(seg)
                            .child(button(
                                format!("group-split:{k}:even"),
                                "Even",
                                false,
                                Box::new(move |w, cx| w.even_group_split(k, cx)),
                            )),
                    );
                }
                col.child(note("Changing a split's direction fits the group to its panes again."))
                    .into_any_element()
            }
            _ => {
                let mut col =
                    div().flex().flex_col().gap_1().child(note("A removed member returns to the canvas."));
                for (i, ((_, title, keep), field)) in d.members.iter().zip(&d.member_titles).enumerate() {
                    let toggle = if *keep { "Remove" } else { "Keep" };
                    // A kept member's title is a field (it renames the node);
                    // a removed one's is struck through.
                    let name = if *keep {
                        div().flex_1().min_w_0().debug_selector(sel(format!("group-member:{i}:title"))).child(
                            LineEdit::new(SharedString::from(format!("group-member:{i}:title:edit")), field)
                                .fill(),
                        )
                    } else {
                        div()
                            .flex_1()
                            .text_color(muted)
                            .line_through()
                            .child(SharedString::from(title.clone()))
                    };
                    col = col.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .debug_selector(sel(format!("group-member:{i}")))
                            .child(name)
                            .child(button(
                                format!("group-member:{i}:toggle"),
                                toggle,
                                false,
                                Box::new(move |w, cx| w.toggle_group_member(i, cx)),
                            )),
                    );
                }
                col.into_any_element()
            }
        };
        let h = handle.clone();
        let mut bar = TabBar::new(SharedString::from("group:tabs"), GROUP_TABS).current(d.tab).on_select(
            move |i, _, cx| {
                let _ = h.update(cx, |w, cx| w.set_group_tab(i, cx));
            },
        );
        if d.spec.is_none() {
            bar = bar.disable_tab(0).disable_tab(1);
        }
        let tabs = div().h(px(340.0)).debug_selector(sel("group:tabs".into())).child(TabWidget::new(
            bar,
            div()
                .id("group:pane")
                .size_full()
                .overflow_y_scroll()
                .debug_selector(sel(format!("group-tab:{}", GROUP_TABS[d.tab].to_lowercase())))
                .child(pane),
        ));

        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .child(button("group:ungroup".into(), "Ungroup", false, Box::new(|w, cx| w.dissolve_group(cx))))
            .children(
                d.problem
                    .clone()
                    .map(|p| div().flex_1().text_color(cx.theme().danger).child(SharedString::from(p))),
            )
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
                        .w(px(520.0))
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
                        .child(
                            div().font_weight(gpui_kit::FontWeight::BOLD).child(SharedString::from(heading)),
                        )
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
                                        .child(
                                            LineEdit::new(SharedString::from("group:title:edit"), &d.title)
                                                .fill(),
                                        ),
                                ),
                        )
                        .child(tabs)
                        .child(footer),
                )
                .into_any_element(),
        )
    }
}
