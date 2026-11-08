// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The window's dock (the kit's `DockArea`, as Qt hosts the canvas in
//! Lace's): the canvas in the centre, and the node panels of
//! `weave_view::panels` around it -- inspectors that follow the selection
//! (or the node they are pinned to) and per-node mirrors -- which can be
//! dragged into tabs and splits, hidden, shown and closed. A session layout
//! keeps the panels and the dock's arrangement (`DockArea::dump`); applying
//! one closes every panel and puts its own back where they were. Layouts
//! are kept in the settings file, and Ctrl+1...9 (or Alt) apply them.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui_kit::component::dock::{
    panel_handle, BasePanel, BasePanelView, DockArea, DockAreaState, DockLayout, DockPlacement, DockSkin, Panel as DockPanel,
    PanelControl, PanelEvent, PanelId, PanelInfo, PanelState,
};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::{
    div, prelude::*, px, AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, SharedString, Subscription, WeakEntity,
    Window,
};
use serde_json::{json, Value as J};
use weave_view::panels::{LayoutDraft, PanelKind};

use crate::{sel, WeaveWindow, INSPECTOR};

/// The key of the canvas in a dock state.
pub const CANVAS_KEY: &str = "canvas";

/// The key of the inspector a window opens with (its fields keep their
/// plain selectors, `field:NAME`; other panels' are `KEY/field:NAME`).
pub const FIRST_INSPECTOR: &str = "inspector:Inspector";

const CANVAS_PANEL: &str = "WeaveCanvas";
const NODE_PANEL: &str = "WeaveNodePanel";

fn leaf(name: &str, key: &str) -> PanelState {
    PanelState { info: PanelInfo::panel(json!({ "key": key })), ..PanelState::new(name) }
}

/// The canvas, as the dock's centre panel: the window draws it.
pub struct CanvasPanel {
    weave: WeakEntity<WeaveWindow>,
    /// The window's canvas focus, so the dock focusing the panel focuses
    /// the canvas (its keys).
    focus: FocusHandle,
    /// Redrawn whenever the window is.
    _redraw: Subscription,
}

impl EventEmitter<PanelEvent> for CanvasPanel {}

impl Focusable for CanvasPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CanvasPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let surface = self.weave.update(cx, |w, cx| w.surface(window, cx)).ok();
        div().size_full().flex().children(surface)
    }
}

impl BasePanel for CanvasPanel {
    fn panel_name(&self) -> &'static str {
        CANVAS_PANEL
    }

    fn closable(&self, _: &App) -> bool {
        false
    }

    fn zoomable(&self, _: &App) -> bool {
        false
    }

    fn dump(&self, _: &App) -> PanelState {
        leaf(CANVAS_PANEL, CANVAS_KEY)
    }
}

impl DockPanel for CanvasPanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        "Canvas"
    }

    fn zoom_control(&self, _: &App) -> Option<PanelControl> {
        None
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }

    fn title_bar(&self, _: &App) -> bool {
        false
    }
}

/// An inspector or a mirror: the window draws its body.
pub struct NodePanel {
    weave: WeakEntity<WeaveWindow>,
    pub key: String,
    pub title: SharedString,
    focus: FocusHandle,
    _redraw: Subscription,
}

impl EventEmitter<PanelEvent> for NodePanel {}

impl Focusable for NodePanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for NodePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let key = self.key.clone();
        let body = self.weave.update(cx, |w, cx| w.panel_body(&key, window, cx)).ok();
        div().size_full().children(body)
    }
}

impl BasePanel for NodePanel {
    fn panel_name(&self) -> &'static str {
        NODE_PANEL
    }

    fn dump(&self, _: &App) -> PanelState {
        leaf(NODE_PANEL, &self.key)
    }

    /// Out of the dock: its close button, or the window taking it off (to
    /// hide it, or for a layout). The window decides which, once the dock
    /// is done.
    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let (weave, key) = (self.weave.clone(), self.key.clone());
        cx.defer(move |cx| {
            let _ = weave.update(cx, |w, cx| w.panel_removed(&key, cx));
        });
    }
}

impl DockPanel for NodePanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().debug_selector(sel(format!("tab:{}", self.key))).child(self.title.clone())
    }

    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(self.title.clone())
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

/// A dock state's tree as a layout of the panels in *views*, each once
/// (`used`); what it names that is not there is left out.
fn rebuild(state: &PanelState, views: &HashMap<String, Arc<dyn BasePanelView>>, used: &mut HashSet<String>, cx: &App) -> Option<DockLayout> {
    match &state.info {
        PanelInfo::Stack { sizes, .. } => {
            let mut split = if state.info.axis() == Some(gpui_kit::Axis::Vertical) { DockLayout::v_split() } else { DockLayout::h_split() };
            let mut any = false;
            for (i, child) in state.children.iter().enumerate() {
                if let Some(l) = rebuild(child, views, used, cx) {
                    let size = sizes.get(i).copied().filter(|s| *s > px(0.0));
                    split = split.child(l, size);
                    any = true;
                }
            }
            any.then_some(split)
        }
        PanelInfo::Tabs { active_index } => {
            let mut tabs = DockLayout::tabs();
            let mut n = 0;
            for child in &state.children {
                let Some(key) = child.info_key() else { continue };
                if let Some(v) = views.get(&key).filter(|_| used.insert(key.clone())) {
                    tabs = tabs.panel_view(v.clone(), cx);
                    n += 1;
                }
            }
            (n > 0).then(|| tabs.active_index((*active_index).min(n - 1)))
        }
        PanelInfo::Panel(_) => {
            let key = state.info_key()?;
            let v = views.get(&key).filter(|_| used.insert(key.clone()))?;
            Some(DockLayout::tabs().panel_view(v.clone(), cx))
        }
    }
}

trait InfoKey {
    fn info_key(&self) -> Option<String>;
}

impl InfoKey for PanelState {
    fn info_key(&self) -> Option<String> {
        match &self.info {
            PanelInfo::Panel(v) => v["key"].as_str().map(String::from),
            _ => None,
        }
    }
}

const DOCKS: [DockPlacement; 3] = [DockPlacement::Left, DockPlacement::Right, DockPlacement::Bottom];

impl WeaveWindow {
    /// The dock, made on the first frame: the canvas in the centre.
    fn ensure_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<DockArea> {
        if let Some(d) = &self.dock {
            return d.clone();
        }
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        let (weave, this) = (cx.entity().downgrade(), cx.entity());
        let canvas = cx.new(|cx| CanvasPanel { weave, focus, _redraw: cx.observe(&this, |_, _, cx| cx.notify()) });
        let (area, skin) = DockSkin::dock_area("weave", Some(1), window, cx);
        skin.set_close_button_visible(true, cx);
        let handle = panel_handle(canvas.clone());
        area.update(cx, |a, cx| {
            let center = DockLayout::tabs().panel_view(handle, cx);
            a.set_center(center, window, cx);
        });
        self.canvas_panel = Some(canvas);
        self.dock = Some(area.clone());
        area
    }

    fn in_dock(&self, id: PanelId, cx: &App) -> bool {
        self.dock.as_ref().is_some_and(|d| d.read(cx).panel(id).is_some())
    }

    fn panel_view(&mut self, key: &str, cx: &mut Context<Self>) -> Entity<NodePanel> {
        if let Some(v) = self.panel_views.get(key) {
            return v.clone();
        }
        let (weave, this) = (cx.entity().downgrade(), cx.entity());
        let title = self.panels.get(key).map(|p| p.title.clone()).unwrap_or_default();
        let v = cx.new(|cx| NodePanel {
            weave,
            key: key.to_string(),
            title: title.into(),
            focus: cx.focus_handle(),
            _redraw: cx.observe(&this, |_, _, cx| cx.notify()),
        });
        self.panel_views.insert(key.to_string(), v.clone());
        v
    }

    /// Bring the dock in step with the panels: a layout being applied
    /// arranges it first; then hidden and closed panels leave it, and shown
    /// ones not in it join the right dock.
    pub(crate) fn sync_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let area = self.ensure_dock(window, cx);
        let nodes = &self.canvas.graph.nodes;
        if self.panels.retain_nodes(|u| nodes.contains_key(u)) {
            self.save_settings();
        }
        if let Some(dock) = self.pending_layout.take() {
            self.arrange_dock(&area, dock, window, cx);
        }
        let views: Vec<(String, Entity<NodePanel>)> = self.panel_views.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        for (key, view) in views {
            let shown = self.panels.get(&key).is_some_and(|p| !p.hidden);
            if !shown && self.in_dock(PanelId::from(view.entity_id()), cx) {
                area.update(cx, |a, cx| a.remove_panel(view.clone(), window, cx));
            }
            if self.panels.get(&key).is_none() {
                self.panel_views.remove(&key);
            }
        }
        // A dock left with nothing in it goes, rather than stand empty.
        area.update(cx, |a, cx| {
            for placement in DOCKS {
                if a.has_dock(placement) && a.is_empty(placement, cx) {
                    a.remove_dock(placement, window, cx);
                }
            }
        });
        let shown: Vec<(String, String)> =
            self.panels.panels.iter().filter(|p| !p.hidden).map(|p| (p.key.clone(), p.title.clone())).collect();
        for (key, title) in shown {
            let view = self.panel_view(&key, cx);
            if view.read(cx).title.as_ref() != title {
                view.update(cx, |v, cx| {
                    v.title = title.into();
                    cx.notify();
                });
            }
            if !self.in_dock(PanelId::from(view.entity_id()), cx) {
                let handle = panel_handle(view);
                area.update(cx, |a, cx| a.add_panel_view(handle, DockPlacement::Right, Some(px(INSPECTOR)), window, cx));
            }
        }
    }

    /// Lay the dock out as *dock* (a `DockArea::dump`) says, with the
    /// panels that are shown.
    fn arrange_dock(&mut self, area: &Entity<DockArea>, dock: J, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(state) = serde_json::from_value::<DockAreaState>(dock) else { return };
        let mut views: HashMap<String, Arc<dyn BasePanelView>> = HashMap::new();
        if let Some(c) = &self.canvas_panel {
            views.insert(CANVAS_KEY.to_string(), panel_handle(c.clone()));
        }
        let keys: Vec<String> = self.panels.panels.iter().filter(|p| !p.hidden).map(|p| p.key.clone()).collect();
        for key in keys {
            let v = self.panel_view(&key, cx);
            views.insert(key, panel_handle(v));
        }
        let mut used = HashSet::new();
        area.update(cx, |a, cx| {
            let center = rebuild(&state.center, &views, &mut used, cx);
            if let Some(center) = center {
                a.set_center(center, window, cx);
            }
            for placement in DOCKS {
                let saved = [&state.left_dock, &state.right_dock, &state.bottom_dock]
                    .into_iter()
                    .flatten()
                    .find(|d| d.placement() == placement);
                match saved.and_then(|d| Some((d, rebuild(d.panel(), &views, &mut used, cx)?))) {
                    Some((d, layout)) => {
                        a.set_dock(placement, layout, window, cx);
                        a.set_dock_size(placement, d.size(), window, cx);
                        if a.is_dock_open(placement) != d.open() {
                            a.toggle_dock(placement, window, cx);
                        }
                    }
                    None => a.remove_dock(placement, window, cx),
                }
            }
            // The canvas always has a place.
            if !used.contains(CANVAS_KEY) {
                if let Some(c) = views.get(CANVAS_KEY) {
                    a.add_panel_view(c.clone(), DockPlacement::Center, None, window, cx);
                }
            }
        });
    }

    /// Panel *key* left the dock. Its close button closes it; the window's
    /// own removals (hiding, a layout) find it hidden, closed or back.
    pub(crate) fn panel_removed(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(view) = self.panel_views.get(key) else { return };
        let shown = self.panels.get(key).is_some_and(|p| !p.hidden);
        if shown && !self.in_dock(PanelId::from(view.entity_id()), cx) {
            self.panels.close(key);
            self.panel_views.remove(key);
            cx.notify();
        }
    }

    /// The dock's arrangement, as a layout keeps it.
    pub fn dock_state(&self, cx: &App) -> J {
        self.dock.as_ref().and_then(|d| serde_json::to_value(d.read(cx).dump(cx)).ok()).unwrap_or(J::Null)
    }

    /// The dock (tests read it).
    pub fn dock(&self) -> Option<&Entity<DockArea>> {
        self.dock.as_ref()
    }

    /// Panel *key*'s view, while it has one (tests read it).
    pub fn panel_entity(&self, key: &str) -> Option<Entity<NodePanel>> {
        self.panel_views.get(key).cloned()
    }

    // ── Panel commands ───────────────────────────────────────────────────

    pub fn add_inspector(&mut self, cx: &mut Context<Self>) -> String {
        let key = self.panels.add_inspector();
        cx.notify();
        key
    }

    /// Node *uid*'s mirror: shown, or made.
    pub fn mirror_node(&mut self, uid: &str, cx: &mut Context<Self>) -> String {
        let title = self.canvas.graph.nodes.get(uid).map_or_else(|| uid.to_string(), |n| n.title.clone());
        let (key, _) = self.panels.mirror(uid, &title);
        cx.notify();
        key
    }

    pub fn close_panel(&mut self, key: &str, cx: &mut Context<Self>) {
        self.panels.close(key);
        cx.notify();
    }

    /// Pin inspector *key* to the node it shows, or unpin it.
    pub fn toggle_pin(&mut self, key: &str, cx: &mut Context<Self>) {
        let selection: Vec<String> = self.canvas.selection.iter().cloned().collect();
        let Some(p) = self.panels.get(key) else { return };
        let pin = match &p.kind {
            PanelKind::Inspector { pinned: None } => p.shows(&selection).map(String::from),
            _ => None,
        };
        self.panels.pin(key, pin);
        cx.notify();
    }

    // ── Layouts ──────────────────────────────────────────────────────────

    /// Keep the panels as a new layout, "Layout N"; its name.
    pub fn add_layout(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let name = self.panels.unused_layout_name("Layout");
        let dock = self.dock_state(cx);
        let added = self.panels.add_layout(&name, dock);
        self.save_settings();
        cx.notify();
        added.then_some(name)
    }

    /// Keep the panels over the active layout.
    pub fn replace_layout(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.panels.active.clone() else { return };
        let dock = self.dock_state(cx);
        self.panels.replace_layout(&name, dock);
        self.save_settings();
        cx.notify();
    }

    /// Apply layout *name*: every panel closes, its own come back where
    /// they were (on the next frame, which has the window).
    pub fn apply_layout(&mut self, name: &str, cx: &mut Context<Self>) -> bool {
        let nodes = &self.canvas.graph.nodes;
        let Some(layout) = self.panels.apply_layout(name, |u| nodes.contains_key(u)) else { return false };
        self.pending_layout = Some(layout.dock);
        self.save_settings();
        cx.notify();
        true
    }

    pub fn apply_layout_at(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        match self.panels.layout_at(index).map(String::from) {
            Some(name) => self.apply_layout(&name, cx),
            None => false,
        }
    }

    // ── Manage Layouts ───────────────────────────────────────────────────

    /// Open the Manage Layouts dialog on the layouts as they are.
    pub fn manage_layouts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let draft = LayoutDraft::of(&self.panels);
        self.set_draft(draft, window, cx);
    }

    fn set_draft(&mut self, draft: LayoutDraft, window: &mut Window, cx: &mut Context<Self>) {
        self.layout_names = draft
            .entries
            .iter()
            .map(|(name, _, _)| {
                let name = name.clone();
                cx.new(|cx| InputState::new(window, cx).default_value(name))
            })
            .collect();
        self.layout_draft = Some(draft);
        self.layout_problem = None;
        cx.notify();
    }

    /// The draft with the names as typed.
    fn typed_draft(&self, cx: &App) -> Option<LayoutDraft> {
        let mut d = self.layout_draft.clone()?;
        for (i, input) in self.layout_names.iter().enumerate() {
            d.rename(i, input.read(cx).value().as_ref());
        }
        Some(d)
    }

    fn edit_draft(&mut self, edit: impl FnOnce(&mut LayoutDraft), window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut d) = self.typed_draft(cx) else { return };
        edit(&mut d);
        self.set_draft(d, window, cx);
    }

    /// Keep the dialog's list (one step), unless a name is empty or taken.
    pub fn accept_layouts(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(d) = self.typed_draft(cx) else { return false };
        if let Some(problem) = d.problem() {
            self.layout_problem = Some(problem);
            cx.notify();
            return false;
        }
        self.panels.edit_layouts(&d.entries);
        self.layout_draft = None;
        self.layout_names.clear();
        self.save_settings();
        cx.notify();
        true
    }

    pub fn cancel_layouts(&mut self, cx: &mut Context<Self>) {
        self.layout_draft = None;
        self.layout_names.clear();
        cx.notify();
    }

    /// Whether the Manage Layouts dialog is open (tests read it).
    pub fn managing_layouts(&self) -> bool {
        self.layout_draft.is_some()
    }

    /// The dialog over the window, while it is open.
    pub(crate) fn layouts_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let draft = self.layout_draft.clone()?;
        let handle = cx.entity().downgrade();
        let button = |id: String, label: &str, on: Box<dyn Fn(&mut WeaveWindow, &mut Window, &mut Context<WeaveWindow>)>| {
            let h = handle.clone();
            div().debug_selector(sel(id.clone())).child(Button::new(SharedString::from(id)).xsmall().label(label.to_string()).on_click(
                move |_, window, cx| {
                    let _ = h.update(cx, |w, cx| on(w, window, cx));
                },
            ))
        };
        let n = draft.entries.len();
        let mut list = div().flex().flex_col().gap_1();
        for (i, input) in self.layout_names.iter().enumerate() {
            let hint = format!("{}{}", crate::menu::key_hint("secondary-"), i + 1);
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .debug_selector(sel(format!("layout-row:{i}")))
                    .child(div().w(px(52.0)).text_xs().text_color(cx.theme().muted_foreground).child(SharedString::from(hint)))
                    .child(div().flex_1().debug_selector(sel(format!("layout-row:{i}:name"))).child(Input::new(input).xsmall()))
                    .when(i > 0, |r| r.child(button(format!("layout-row:{i}:up"), "↑", Box::new(move |w, win, cx| w.edit_draft(|d| d.shift(i, -1), win, cx)))))
                    .when(i + 1 < n, |r| r.child(button(format!("layout-row:{i}:down"), "↓", Box::new(move |w, win, cx| w.edit_draft(|d| d.shift(i, 1), win, cx)))))
                    .when(n < weave_view::panels::MAX_LAYOUTS, |r| {
                        r.child(button(format!("layout-row:{i}:copy"), "Duplicate", Box::new(move |w, win, cx| w.edit_draft(|d| d.duplicate(i), win, cx))))
                    })
                    .child(button(format!("layout-row:{i}:remove"), "Remove", Box::new(move |w, win, cx| w.edit_draft(|d| d.remove(i), win, cx)))),
            );
        }
        if n == 0 {
            list = list.child(div().text_color(cx.theme().muted_foreground).child("No layouts yet: Layouts ▸ Add Layout keeps one."));
        }
        let (ok, cancel) = (handle.clone(), handle.clone());
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .children(self.layout_problem.clone().map(|p| div().flex_1().text_color(cx.theme().danger).child(SharedString::from(p))))
            .child(div().flex_1())
            .child(div().debug_selector(sel("layouts:cancel".into())).child(Button::new("layouts:cancel").small().label("Cancel").on_click(
                move |_, _, cx| {
                    let _ = cancel.update(cx, |w, cx| w.cancel_layouts(cx));
                },
            )))
            .child(div().debug_selector(sel("layouts:ok".into())).child(Button::new("layouts:ok").small().primary().label("OK").on_click(
                move |_, _, cx| {
                    let _ = ok.update(cx, |w, cx| {
                        w.accept_layouts(cx);
                    });
                },
            )));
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
                        .w(px(460.0))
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
                        .debug_selector(sel("layouts-dialog".into()))
                        .child(div().font_weight(gpui_kit::FontWeight::BOLD).child("Manage Layouts"))
                        .child(list)
                        .child(footer),
                )
                .into_any_element(),
        )
    }
}
