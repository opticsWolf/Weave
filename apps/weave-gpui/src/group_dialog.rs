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
//!
//! The dialog is its own entity: it edits its own state, and tells the
//! window what to do with a [`GroupDialogAction`] event (apply, dissolve,
//! close). It never sees the window; the window opens it from a read-only
//! [`GroupSnapshot`] of the canvas. It holds the keyboard while it is open:
//! Escape closes it, and the window gives the focus back to the canvas.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::InputState;
use gpui_kit::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla, SharedString, Window, div,
    prelude::*, px,
};
use lace_widgets::controls::{CheckBox, CheckState, LineEdit, Segmented, TabBar, TabWidget};
use serde_json::{Value as J, json};
use weave_view::CanvasView;
use weave_view::group::{GroupSpec, Split};

use crate::{SharedClient, sel};

/// What the dialog's buttons run when clicked.
type ButtonAction = Box<dyn Fn(&mut GroupDialog, &mut Context<GroupDialog>)>;

/// The dialog's tabs, in their order.
pub const GROUP_TABS: [&str; 3] = ["Ports", "Layout", "Members"];
/// The Members tab.
pub const MEMBERS_TAB: usize = 2;
/// The key context the dialog's bindings live in.
pub const GROUP_DIALOG_CONTEXT: &str = "WeaveGroupDialog";

gpui_kit::actions!(weave_group_dialog, [DismissGroupDialog]);

/// Bind the dialog's keys: Escape closes it.
pub fn bind_group_dialog_keys(cx: &mut App) {
    cx.bind_keys([gpui_kit::KeyBinding::new("escape", DismissGroupDialog, Some(GROUP_DIALOG_CONTEXT))]);
}

/// The refusal OK shows when fewer than two members would be kept.
const TOO_FEW: &str = "A group keeps two members or more: Ungroup dissolves it.";

/// What the window does for the dialog: open it, or what one of its
/// buttons asked for. The dialog emits all but `Open`.
#[derive(Clone, Debug, PartialEq)]
pub enum GroupDialogAction {
    /// Open the dialog on group *uid* as it is.
    Open(String),
    /// OK: send the edit, and close.
    Apply(GroupEdit),
    /// Ungroup: dissolve group *uid*, and close.
    Dissolve(String),
    /// Cancel (or Escape): close, sending nothing.
    Close,
}

/// The edit OK sends.
#[derive(Clone, Debug, PartialEq)]
pub enum GroupEdit {
    /// A laid-out group: its new spec (`None`: unchanged) and the members
    /// renamed, as one step.
    Spec { spec: Option<J>, renames: Vec<J> },
    /// A frame-only group: the renames, then its own title and members
    /// (each `None` when unchanged).
    Frame { uid: String, renames: Vec<J>, title: Option<String>, members: Option<Vec<String>> },
}

/// A group as the canvas holds it when the dialog opens on it: what the
/// dialog reads, and all it reads.
pub struct GroupSnapshot {
    uid: String,
    title: String,
    /// Each member: its uid and its node's title.
    members: Vec<(String, String)>,
    /// Its spec where it is drawn now (`None`: a frame-only group).
    spec: Option<GroupSpec>,
}

impl GroupSnapshot {
    /// Group *uid* of *canvas*, or `None` when there is no such group.
    pub fn of(canvas: &CanvasView<SharedClient>, uid: &str) -> Option<Self> {
        let raw = canvas.graph.groups.iter().find(|g| g["uuid"].as_str() == Some(uid))?;
        let members = raw["members"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m.as_str())
            .map(|m| {
                let title = canvas.graph.nodes.get(m).map_or_else(|| m.to_string(), |n| n.title.clone());
                (m.to_string(), title)
            })
            .collect();
        // Where the group is drawn now: its spec with the drawn origin.
        let spec = canvas.layout.group(uid).map(|g| {
            let mut s = g.spec.clone();
            s.pos = (g.rect.x, g.rect.y);
            s
        });
        let title = raw["title"].as_str().unwrap_or("Group").to_string();
        Some(GroupSnapshot { uid: uid.to_string(), title, members, spec })
    }
}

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
    /// The dialog's focus: its keys act while it (or a field in it) holds it.
    focus: FocusHandle,
}

impl EventEmitter<GroupDialogAction> for GroupDialog {}

impl Focusable for GroupDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl GroupDialog {
    /// The dialog over *group*, as it is.
    pub fn new(group: GroupSnapshot, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let GroupSnapshot { uid, title: was, members, spec } = group;
        let members: Vec<(String, String, bool)> = members.into_iter().map(|(u, t)| (u, t, true)).collect();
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
        GroupDialog {
            uid,
            title,
            was,
            members,
            tab,
            original: spec.clone(),
            spec,
            labels,
            member_titles,
            problem: None,
            focus: cx.focus_handle(),
        }
    }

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

    fn edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Self)) {
        f(self);
        self.problem = None;
        cx.notify();
    }

    /// Show tab *i* (a frame-only group has Members alone).
    pub fn set_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        self.edit(cx, |d| {
            if i < GROUP_TABS.len() && (d.spec.is_some() || i == MEMBERS_TAB) {
                d.tab = i;
            }
        });
    }

    /// Keep or give back member *i*.
    pub fn toggle_member(&mut self, i: usize, cx: &mut Context<Self>) {
        self.edit(cx, |d| {
            if let Some(m) = d.members.get_mut(i) {
                m.2 = !m.2;
            }
        });
    }

    /// Show or hide exposed port *i* (an index into the spec's ports).
    pub fn toggle_port(&mut self, i: usize, cx: &mut Context<Self>) {
        self.edit(cx, |d| {
            if let Some(e) = d.spec.as_mut().and_then(|s| s.ports.get_mut(i)) {
                e.visible = !e.visible;
            }
        });
    }

    /// Move exposed port *i* one place up (or down) its side.
    pub fn move_port(&mut self, i: usize, up: bool, cx: &mut Context<Self>) {
        self.edit(cx, |d| {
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
    pub fn toggle_captions(&mut self, cx: &mut Context<Self>) {
        self.edit(cx, |d| {
            if let Some(s) = &mut d.spec {
                s.captions = !s.captions;
            }
        });
    }

    /// Split *k* (in `Split::splits` order) side by side or stacked.
    pub fn set_split(&mut self, k: usize, horizontal: bool, cx: &mut Context<Self>) {
        self.edit(cx, |d| {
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
    pub fn even_split(&mut self, k: usize, cx: &mut Context<Self>) {
        self.edit(cx, |d| {
            let Some(s) = &mut d.spec else { return };
            let Some((path, ..)) = s.layout.splits().into_iter().nth(k) else { return };
            if let Some(Split::Split { sizes, .. }) = s.layout.at_mut(&path) {
                sizes.iter_mut().for_each(|x| *x = 1);
            }
        });
    }

    /// OK: ask the window to apply the dialog (and close it), unless fewer
    /// than two members would be left, which it shows instead.
    pub fn accept(&mut self, cx: &mut Context<Self>) -> bool {
        match self.edit_to_send(cx) {
            Some(edit) => {
                cx.emit(GroupDialogAction::Apply(edit));
                true
            }
            None => {
                self.problem = Some(TOO_FEW.into());
                cx.notify();
                false
            }
        }
    }

    /// Cancel: ask the window to close the dialog.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(GroupDialogAction::Close);
    }

    /// Ungroup: ask the window to dissolve the group and close.
    pub fn dissolve(&mut self, cx: &mut Context<Self>) {
        cx.emit(GroupDialogAction::Dissolve(self.uid.clone()));
    }

    /// What OK sends, or `None` when fewer than two members would be kept.
    fn edit_to_send(&self, cx: &App) -> Option<GroupEdit> {
        let kept: Vec<String> = self.members.iter().filter(|m| m.2).map(|m| m.0.clone()).collect();
        if kept.len() < 2 {
            return None;
        }
        let typed = self.title.read(cx).value().trim().to_string();
        // Members renamed in the Members tab (an emptied field keeps its title).
        let renames: Vec<J> = self
            .members
            .iter()
            .zip(&self.member_titles)
            .filter_map(|(m, field)| {
                let text = field.read(cx).value().trim().to_string();
                (!text.is_empty() && text != m.1)
                    .then(|| json!({"op": "set_title", "uid": m.0, "title": text}))
            })
            .collect();
        let Some(mut spec) = self.spec.clone() else {
            let title = (!typed.is_empty() && typed != self.was).then_some(typed);
            let members = (kept.len() < self.members.len()).then_some(kept);
            return Some(GroupEdit::Frame { uid: self.uid.clone(), renames, title, members });
        };
        if !typed.is_empty() {
            spec.title = typed;
        }
        for (e, field) in spec.ports.iter_mut().zip(&self.labels) {
            let text = field.read(cx).value().trim().to_string();
            e.label = (!text.is_empty()).then_some(text);
        }
        let spec = spec.keeping(&kept)?;
        let same = self.original.as_ref().is_some_and(|o| o.to_json() == spec.to_json());
        Some(GroupEdit::Spec { spec: (!same).then(|| spec.to_json()), renames })
    }

    /// One of the dialog's buttons, under the selector *id*.
    fn button(
        id: String,
        label: &str,
        primary: bool,
        on: ButtonAction,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let handle = cx.entity().downgrade();
        let b = crate::lace_button(id.clone(), label);
        let b = if primary { b.default_button() } else { b };
        div().debug_selector(sel(id)).child(b.on_click(move |_, cx| {
            let _ = handle.update(cx, |d, cx| on(d, cx));
        }))
    }

    /// The tab's pane.
    fn pane(&self, cx: &Context<Self>) -> Option<AnyElement> {
        Some(match self.tab {
            0 => self.ports_pane(cx)?,
            1 => self.layout_pane(cx)?,
            _ => self.members_pane(cx),
        })
    }

    /// Ports: each side's exposed ports, in order.
    fn ports_pane(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let spec = self.spec.as_ref()?;
        let muted = cx.theme().muted_foreground;
        let mut col = div().flex().flex_col().gap_1();
        for (output, name) in [(false, "Inputs"), (true, "Outputs")] {
            let side = self.side(output);
            col = col.child(heading(name));
            if side.is_empty() {
                col = col.child(note("None", muted));
            }
            let last = side.len().saturating_sub(1);
            for (at, &i) in side.iter().enumerate() {
                col = col.child(self.port_row(spec, i, at == 0, at == last, cx));
            }
        }
        Some(col.child(note("An empty label shows \"Member · port\".", muted)).into_any_element())
    }

    /// One exposed port: shown, its name, its label, and up and down.
    fn port_row(
        &self,
        spec: &GroupSpec,
        i: usize,
        first: bool,
        last: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let e = &spec.ports[i];
        let gone = !self.members.iter().any(|m| m.0 == e.member && m.2);
        let h = cx.entity().downgrade();
        let check = CheckBox::new(SharedString::from(format!("group-port:{i}:shown")))
            .checked(e.visible)
            .on_change(move |_: CheckState, _, cx| {
                let _ = h.update(cx, |d, cx| d.toggle_port(i, cx));
            });
        let name = format!("{} · {}", self.member_title(&e.member), e.port);
        let label = LineEdit::new(SharedString::from(format!("group-port:{i}:edit")), &self.labels[i]).fill();
        div()
            .flex()
            .items_center()
            .gap_2()
            .debug_selector(sel(format!("group-port:{i}")))
            .when(gone, |r| r.opacity(0.5))
            .child(div().debug_selector(sel(format!("group-port:{i}:visible"))).child(check))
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
                    .child(label),
            )
            .child(div().when(first, |r| r.opacity(0.4)).child(Self::button(
                format!("group-port:{i}:up"),
                "↑",
                false,
                Box::new(move |d, cx| d.move_port(i, true, cx)),
                cx,
            )))
            .child(div().when(last, |r| r.opacity(0.4)).child(Self::button(
                format!("group-port:{i}:down"),
                "↓",
                false,
                Box::new(move |d, cx| d.move_port(i, false, cx)),
                cx,
            )))
            .into_any_element()
    }

    /// Layout: captions, and each split.
    fn layout_pane(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let spec = self.spec.as_ref()?;
        let muted = cx.theme().muted_foreground;
        let h = cx.entity().downgrade();
        let captions = CheckBox::new(SharedString::from("group:captions:check"))
            .label("Captions over the panes")
            .checked(spec.captions)
            .on_change(move |_: CheckState, _, cx| {
                let _ = h.update(cx, |d, cx| d.toggle_captions(cx));
            });
        let mut col = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().debug_selector(sel("group:captions".into())).child(captions));
        let splits = spec.layout.splits();
        if splits.is_empty() {
            col = col.child(note("One pane: nothing to split.", muted));
        }
        for (k, (path, horizontal, n)) in splits.into_iter().enumerate() {
            let name = if path.is_empty() {
                format!("Outer split, {n} panes")
            } else {
                format!("Split {}, {n} panes", k + 1)
            };
            col = col.child(Self::split_row(k, name, horizontal, cx));
        }
        Some(
            col.child(note("Changing a split's direction fits the group to its panes again.", muted))
                .into_any_element(),
        )
    }

    /// One split: its name, its direction, and Even.
    fn split_row(k: usize, name: String, horizontal: bool, cx: &Context<Self>) -> AnyElement {
        let h = cx.entity().downgrade();
        let seg =
            Segmented::new(SharedString::from(format!("group-split:{k}:axis")), ["Side by side", "Stacked"])
                .selected(if horizontal { 0 } else { 1 })
                .on_select(move |ix, _, cx| {
                    let _ = h.update(cx, |d, cx| d.set_split(k, ix == 0, cx));
                });
        div()
            .flex()
            .items_center()
            .gap_2()
            .debug_selector(sel(format!("group-split:{k}")))
            .child(div().flex_1().text_sm().child(SharedString::from(name)))
            .child(seg)
            .child(Self::button(
                format!("group-split:{k}:even"),
                "Even",
                false,
                Box::new(move |d, cx| d.even_split(k, cx)),
                cx,
            ))
            .into_any_element()
    }

    /// Members: each member, kept (its title a field) or given back.
    fn members_pane(&self, cx: &Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let mut col =
            div().flex().flex_col().gap_1().child(note("A removed member returns to the canvas.", muted));
        for (i, ((_, title, keep), field)) in self.members.iter().zip(&self.member_titles).enumerate() {
            let toggle = if *keep { "Remove" } else { "Keep" };
            // A kept member's title is a field (it renames the node);
            // a removed one's is struck through.
            let name = if *keep {
                div().flex_1().min_w_0().debug_selector(sel(format!("group-member:{i}:title"))).child(
                    LineEdit::new(SharedString::from(format!("group-member:{i}:title:edit")), field).fill(),
                )
            } else {
                div().flex_1().text_color(muted).line_through().child(SharedString::from(title.clone()))
            };
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .debug_selector(sel(format!("group-member:{i}")))
                    .child(name)
                    .child(Self::button(
                        format!("group-member:{i}:toggle"),
                        toggle,
                        false,
                        Box::new(move |d, cx| d.toggle_member(i, cx)),
                        cx,
                    )),
            );
        }
        col.into_any_element()
    }

    /// The tab bar over the shown tab's pane.
    fn tabs(&self, pane: AnyElement, cx: &Context<Self>) -> impl IntoElement {
        let h = cx.entity().downgrade();
        let mut bar = TabBar::new(SharedString::from("group:tabs"), GROUP_TABS).current(self.tab).on_select(
            move |i, _, cx| {
                let _ = h.update(cx, |d, cx| d.set_tab(i, cx));
            },
        );
        if self.spec.is_none() {
            bar = bar.disable_tab(0).disable_tab(1);
        }
        div().h(px(340.0)).debug_selector(sel("group:tabs".into())).child(TabWidget::new(
            bar,
            div()
                .id("group:pane")
                .size_full()
                .overflow_y_scroll()
                .debug_selector(sel(format!("group-tab:{}", GROUP_TABS[self.tab].to_lowercase())))
                .child(pane),
        ))
    }

    /// The title field.
    fn title_row(&self) -> impl IntoElement {
        div().flex().items_center().gap_2().child(div().w(px(52.0)).text_sm().child("Title")).child(
            div()
                .flex_1()
                .h(gpui_kit::rems(1.5))
                .debug_selector(sel("group:title".into()))
                .child(LineEdit::new(SharedString::from("group:title:edit"), &self.title).fill()),
        )
    }

    /// Ungroup, the refusal if any, Cancel and OK.
    fn footer(&self, cx: &Context<Self>) -> impl IntoElement {
        let danger = cx.theme().danger;
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(Self::button("group:ungroup".into(), "Ungroup", false, Box::new(Self::dissolve), cx))
            .children(
                self.problem.clone().map(|p| div().flex_1().text_color(danger).child(SharedString::from(p))),
            )
            .child(div().flex_1())
            .child(Self::button("group:cancel".into(), "Cancel", false, Box::new(Self::cancel), cx))
            .child(Self::button(
                "group:ok".into(),
                "OK",
                true,
                Box::new(|d, cx| {
                    d.accept(cx);
                }),
                cx,
            ))
    }
}

/// A pane's bold heading.
fn heading(text: &str) -> impl IntoElement {
    div().text_sm().font_weight(gpui_kit::FontWeight::BOLD).child(SharedString::from(text.to_string()))
}

/// A muted line of help.
fn note(text: &str, muted: Hsla) -> impl IntoElement {
    div().text_sm().text_color(muted).child(SharedString::from(text.to_string()))
}

impl Render for GroupDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = self.pane(cx).unwrap_or_else(|| div().into_any_element());
        let heading = format!("Configure {}", self.was);
        let theme = cx.theme();
        let (border, popover, popover_fg) = (theme.border, theme.popover, theme.popover_foreground);
        div()
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui_kit::hsla(0.0, 0.0, 0.0, 0.35))
            .key_context(GROUP_DIALOG_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|d, _: &DismissGroupDialog, _, cx| d.cancel(cx)))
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
                    .border_color(border)
                    .bg(popover)
                    .text_color(popover_fg)
                    .shadow_lg()
                    .debug_selector(sel("group-dialog".into()))
                    .child(div().font_weight(gpui_kit::FontWeight::BOLD).child(SharedString::from(heading)))
                    .child(self.title_row())
                    .child(self.tabs(pane, cx))
                    .child(self.footer(cx)),
            )
    }
}
