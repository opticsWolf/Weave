// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The window's dock, Lace's as the Qt app hosts the canvas in it
//! (`lace-gpui`'s geometry skin over the kit's `DockArea`, with Lace's
//! auto-hide sidebars around it): the canvas in the centre, and the node
//! panels of `weave_view::panels` around it -- inspectors that follow the
//! selection (or the node they are pinned to) and per-node mirrors --
//! which can be dragged into tabs and splits, pinned to a sidebar from
//! their title bar, hidden, shown and closed. A session layout keeps the
//! panels and the dock's arrangement (`DockArea::dump`); applying one
//! closes every panel and puts its own back where they were. Layouts live
//! in the graph file (`file.rs`), and Ctrl+1...9 (or Alt) apply them.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::dock::{
    BasePanel, BasePanelView, DockArea, DockAreaState, DockLayout, DockPlacement, Panel as DockPanel,
    PanelControl, PanelEvent, PanelId, PanelInfo, PanelState, panel_handle,
};
use gpui_kit::component::input::InputState;
use gpui_kit::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, SharedString, Subscription,
    WeakEntity, Window, div, prelude::*, px,
};
use lace_gpui::geometry::{
    DockGeometryStyle, GeometryDockSkin, OutlineStyle, SplitterCap, SplitterColors, SplitterLength,
};
use lace_gpui::sidebar::Sidebars;
use lace_widgets::controls::LineEdit;
use serde_json::{Value as J, json};
use weave_view::panels::{LayoutDraft, PanelKind};

use crate::{INSPECTOR, WeaveWindow, sel};

/// What the layouts dialog's buttons run when clicked.
type ButtonAction = Box<dyn Fn(&mut WeaveWindow, &mut Window, &mut Context<WeaveWindow>)>;

/// The key of the canvas in a dock state.
pub const CANVAS_KEY: &str = "canvas";

/// The key of the inspector a window opens with (its fields keep their
/// plain selectors, `field:NAME`; other panels' are `KEY/field:NAME`).
pub const FIRST_INSPECTOR: &str = "inspector:Inspector";

const CANVAS_PANEL: &str = "WeaveCanvas";
const NODE_PANEL: &str = "WeaveNodePanel";
const EXT_PANEL: &str = "WeaveExtPanel";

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
    /// Whether its close button closes it: `false` in a compiled app
    /// (`--target app`), whose mirrored panels are the app's whole UI.
    pub closable: bool,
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

    fn closable(&self, _: &App) -> bool {
        self.closable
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

/// An extension dock panel (`weave_gpui_ext::DockExtension`).
pub struct ExtPanel {
    weave: WeakEntity<WeaveWindow>,
    pub id: String,
    pub title: SharedString,
    pub closable: bool,
    focus: FocusHandle,
    _redraw: Subscription,
}

impl EventEmitter<PanelEvent> for ExtPanel {}

impl Focusable for ExtPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ExtPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let id = self.id.clone();
        let body = self.weave.update(cx, |w, cx| w.ext_panel_body(&id, window, cx)).ok();
        div().size_full().children(body)
    }
}

impl BasePanel for ExtPanel {
    fn panel_name(&self) -> &'static str {
        EXT_PANEL
    }

    fn closable(&self, _: &App) -> bool {
        self.closable
    }

    fn dump(&self, _: &App) -> PanelState {
        leaf(EXT_PANEL, &format!("ext:{}", self.id))
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let (weave, id) = (self.weave.clone(), self.id.clone());
        cx.defer(move |cx| {
            let _ = weave.update(cx, |w, cx| w.ext_panel_removed(&id, cx));
        });
    }
}

impl DockPanel for ExtPanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().debug_selector(sel(format!("tab:ext:{}", self.id))).child(self.title.clone())
    }

    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(self.title.clone())
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

fn dock_placement(side: weave_gpui_ext::DockSide) -> DockPlacement {
    match side {
        weave_gpui_ext::DockSide::Left => DockPlacement::Left,
        weave_gpui_ext::DockSide::Right => DockPlacement::Right,
        weave_gpui_ext::DockSide::Bottom => DockPlacement::Bottom,
    }
}

/// A dock state's tree as a layout of the panels in *views*, each once
/// (`used`); what it names that is not there is left out.
fn rebuild(
    state: &PanelState,
    views: &HashMap<String, Arc<dyn BasePanelView>>,
    used: &mut HashSet<String>,
    cx: &App,
) -> Option<DockLayout> {
    match &state.info {
        PanelInfo::Stack { sizes, .. } => {
            let mut split = if state.info.axis() == Some(gpui_kit::Axis::Vertical) {
                DockLayout::v_split()
            } else {
                DockLayout::h_split()
            };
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

fn collect_panel_keys(state: &PanelState, out: &mut HashSet<String>) {
    if let Some(key) = state.info_key() {
        out.insert(key);
    }
    for child in &state.children {
        collect_panel_keys(child, out);
    }
}

const DOCKS: [DockPlacement; 3] = [DockPlacement::Left, DockPlacement::Right, DockPlacement::Bottom];

/// Lace's dock look, from the theme the kit wears now: a 7px seam in the
/// window colour between rounded, outlined panels, and a full-length
/// splitter that shows on hover (Lace-gpui's flagship geometry).
pub fn dock_style(cx: &App) -> DockGeometryStyle {
    let theme = cx.theme();
    DockGeometryStyle::new()
        .gap(px(7.0))
        .gap_outer(px(6.0))
        .panel_radius(theme.radius_lg)
        .outline(OutlineStyle::themed(px(1.0)))
        .splitter(|s| {
            s.thickness(px(3.0)).length(SplitterLength::Percent(1.0)).cap(SplitterCap::Rounded).colors(
                SplitterColors::default()
                    .idle(theme.colors.background)
                    .hovered(theme.colors.primary)
                    .dragging(theme.colors.primary),
            )
        })
}

/// One section's panels, as a compiled app lays them out: stacked so all of
/// them are visible (a single panel is one tab group), or tabs once there are
/// more than three — past that a stack squeezes each form too thin to use.
fn app_pane(views: &[Entity<NodePanel>], cx: &App) -> DockLayout {
    if let [one] = views {
        return DockLayout::tabs().panel_view(panel_handle(one.clone()), cx);
    }
    if views.len() <= 3 {
        let mut split = DockLayout::v_split();
        for view in views {
            split = split.child(DockLayout::tabs().panel_view(panel_handle(view.clone()), cx), None);
        }
        return split;
    }
    let mut tabs = DockLayout::tabs();
    for view in views {
        tabs = tabs.panel_view(panel_handle(view.clone()), cx);
    }
    tabs
}

impl WeaveWindow {
    /// The dock, made on the first frame: the canvas in the centre, the
    /// sidebars around it.
    fn ensure_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<DockArea> {
        if let Some(d) = &self.dock {
            return d.clone();
        }
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        let (weave, this) = (cx.entity().downgrade(), cx.entity());
        let canvas =
            cx.new(|cx| CanvasPanel { weave, focus, _redraw: cx.observe(&this, |_, _, cx| cx.notify()) });
        let (area, skin) = GeometryDockSkin::dock_area("weave", Some(1), dock_style(cx), window, cx);
        skin.set_close_button_visible(true, cx);
        let handle = panel_handle(canvas.clone());
        area.update(cx, |a, cx| {
            let center = DockLayout::tabs().panel_view(handle, cx);
            a.set_center(center, window, cx);
        });
        let sidebars = cx.new(|cx| Sidebars::new(area.clone(), &skin, cx));
        self.canvas_panel = Some(canvas);
        self.dock = Some(area.clone());
        self.dock_skin = Some(skin);
        self.sidebars = Some(sidebars);
        area
    }

    /// Restyle the dock for the theme the kit wears now.
    pub(crate) fn restyle_dock(&self, cx: &mut App) {
        if let Some(skin) = &self.dock_skin {
            skin.set_style(dock_style(cx), cx);
        }
    }

    fn pinned(&self, id: PanelId, cx: &App) -> bool {
        self.sidebars.as_ref().is_some_and(|s| s.read(cx).is_pinned(id))
    }

    /// In the dock, or pinned out of it to a sidebar.
    fn in_dock(&self, id: PanelId, cx: &App) -> bool {
        self.dock.as_ref().is_some_and(|d| d.read(cx).panel(id).is_some()) || self.pinned(id, cx)
    }

    /// Put a pinned panel back in the dock (to take it out, or lay the dock
    /// out anew).
    fn unpin(&self, id: PanelId, window: &mut Window, cx: &mut App) {
        if let Some(s) = self.sidebars.clone().filter(|s| s.read(cx).is_pinned(id)) {
            s.update(cx, |s, cx| s.unpin(id, window, cx));
        }
    }

    pub(crate) fn panel_view(&mut self, key: &str, cx: &mut Context<Self>) -> Entity<NodePanel> {
        if let Some(v) = self.panel_views.get(key) {
            return v.clone();
        }
        let (weave, this) = (cx.entity().downgrade(), cx.entity());
        let title = self.panels.get(key).map(|p| p.title.clone()).unwrap_or_default();
        // A compiled app's mirrored panels are its whole UI: they are never
        // closed away, so their title bars offer no close button.
        let closable = self.app.is_none();
        let v = cx.new(|cx| NodePanel {
            weave,
            key: key.to_string(),
            title: title.into(),
            closable,
            focus: cx.focus_handle(),
            _redraw: cx.observe(&this, |_, _, cx| cx.notify()),
        });
        // Its title bar's pin button sends it to a sidebar.
        if let Some(s) = &self.sidebars {
            s.update(cx, |s, _| s.pinnable(&v, None));
        }
        self.panel_views.insert(key.to_string(), v.clone());
        v
    }

    pub(crate) fn ext_panel_view(
        &mut self,
        ext: &dyn weave_gpui_ext::DockExtension,
        cx: &mut Context<Self>,
    ) -> Entity<ExtPanel> {
        let id = ext.id();
        if let Some(v) = self.ext_panel_views.get(id) {
            return v.clone();
        }
        let (weave, this) = (cx.entity().downgrade(), cx.entity());
        let v = cx.new(|cx| ExtPanel {
            weave,
            id: id.to_string(),
            title: SharedString::from(ext.title().to_string()),
            closable: ext.closable(),
            focus: cx.focus_handle(),
            _redraw: cx.observe(&this, |_, _, cx| cx.notify()),
        });
        if let Some(s) = &self.sidebars {
            s.update(cx, |s, _| s.pinnable(&v, None));
        }
        self.ext_panel_views.insert(id.to_string(), v.clone());
        v
    }

    /// Bring the dock in step with the panels: a layout being applied
    /// arranges it first; then hidden and closed panels leave it, and shown
    /// ones not in it join the right dock.
    pub(crate) fn sync_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let area = self.ensure_dock(window, cx);
        // Mirrors and pins of nodes and groups that have gone close.
        let (nodes, layout) = (&self.canvas.graph.nodes, &self.canvas.layout);
        self.panels.retain_nodes(|u| nodes.contains_key(u) || layout.group(u).is_some());
        if let Some(dock) = self.pending_layout.take() {
            self.arrange_dock(&area, dock, window, cx);
        }
        let views: Vec<(String, Entity<NodePanel>)> =
            self.panel_views.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        for (key, view) in views {
            let shown = self.panels.get(&key).is_some_and(|p| !p.hidden);
            let id = PanelId::from(view.entity_id());
            if !shown && self.in_dock(id, cx) {
                self.unpin(id, window, cx);
                area.update(cx, |a, cx| a.remove_panel(view.clone(), window, cx));
            }
            if self.panels.get(&key).is_none() {
                self.panel_views.remove(&key);
            }
        }
        let ext_views: Vec<(String, Entity<ExtPanel>)> =
            self.ext_panel_views.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        for (id, view) in ext_views {
            // A panel whose extension has gone has no views left to keep;
            // whether it belongs in the dock is `sync_ext_docks`' call.
            if !self.extensions.has_dock_extension(&id) {
                let pid = PanelId::from(view.entity_id());
                if self.in_dock(pid, cx) {
                    self.unpin(pid, window, cx);
                    area.update(cx, |a, cx| a.remove_panel(view.clone(), window, cx));
                }
                self.ext_panel_views.remove(&id);
            }
        }
        // A dock left with nothing in it goes, rather than stand empty.
        self.retire_empty_docks(&area, window, cx);
        let shown: Vec<(String, String)> = self
            .panels
            .panels
            .iter()
            .filter(|p| !p.hidden)
            .map(|p| (p.key.clone(), p.title.clone()))
            .collect();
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
                area.update(cx, |a, cx| {
                    a.add_panel_view(handle, DockPlacement::Right, Some(px(INSPECTOR)), window, cx)
                });
            }
        }
        self.sync_ext_docks(&area, window, cx);
    }

    /// The docks left with nothing in them go, rather than stand empty.
    fn retire_empty_docks(&self, area: &Entity<DockArea>, window: &mut Window, cx: &mut Context<Self>) {
        area.update(cx, |a, cx| {
            for placement in DOCKS {
                if a.has_dock(placement) && a.is_empty(placement, cx) {
                    a.remove_dock(placement, window, cx);
                }
            }
        });
    }

    /// The extension docks in step with [`WeaveWindow::ext_open`]: a closed
    /// one leaves the dock, an open one joins the side its extension asks for.
    /// The compiled app (`sync_app_dock`) and the editor share it, so a
    /// `silk.*` dock toggles the same way in both.
    pub(crate) fn sync_ext_docks(
        &mut self,
        area: &Entity<DockArea>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ext_views: Vec<(String, Entity<ExtPanel>)> =
            self.ext_panel_views.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        for (id, view) in ext_views {
            let registered = self.extensions.has_dock_extension(&id);
            let shown = registered && self.ext_open.get(&id).copied().unwrap_or(false);
            let pid = PanelId::from(view.entity_id());
            if !shown && self.in_dock(pid, cx) {
                self.unpin(pid, window, cx);
                area.update(cx, |a, cx| a.remove_panel(view.clone(), window, cx));
            }
            if !registered {
                self.ext_panel_views.remove(&id);
            }
        }
        self.retire_empty_docks(area, window, cx);
        let exts: Vec<Arc<dyn weave_gpui_ext::DockExtension>> =
            self.extensions.dock_extensions().cloned().collect();
        for ext in exts {
            if !self.ext_open.get(ext.id()).copied().unwrap_or(false) {
                continue;
            }
            let view = self.ext_panel_view(ext.as_ref(), cx);
            let title = ext.title().to_string();
            if view.read(cx).title.as_ref() != title {
                view.update(cx, |v, cx| {
                    v.title = title.into();
                    cx.notify();
                });
            }
            if !self.in_dock(PanelId::from(view.entity_id()), cx) {
                let placement = dock_placement(ext.placement());
                let handle = panel_handle(view);
                area.update(cx, |a, cx| a.add_panel_view(handle, placement, Some(px(INSPECTOR)), window, cx));
            }
        }
    }

    /// The dock a compiled app (`--target app`, M7.2) draws: **no canvas
    /// panel at all** — the app's mirrored surfaces are its whole centre —
    /// and the extension docks around them.
    fn ensure_app_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<DockArea> {
        if let Some(d) = &self.dock {
            return d.clone();
        }
        let (area, skin) = GeometryDockSkin::dock_area("weave-app", Some(1), dock_style(cx), window, cx);
        skin.set_close_button_visible(true, cx);
        let center = self.app_center_layout(cx);
        area.update(cx, |a, cx| a.set_center(center, window, cx));
        let sidebars = cx.new(|cx| Sidebars::new(area.clone(), &skin, cx));
        self.dock = Some(area.clone());
        self.dock_skin = Some(skin);
        self.sidebars = Some(sidebars);
        area
    }

    /// The app's surfaces as panes: one `h_split` across the sections, in
    /// first-seen order, each section a `v_split` down its own panels (tabs
    /// past three, so a long list is not squeezed). Every mirrored panel is
    /// visible and clickable from the first frame, which is what
    /// `--auto-surface`'s two-pane `inputs` / `outputs` form asks for.
    fn app_center_layout(&mut self, cx: &mut Context<Self>) -> DockLayout {
        let keys: Vec<(String, Option<String>)> = self
            .panels
            .panels
            .iter()
            .filter(|p| !p.hidden)
            .map(|p| (p.key.clone(), p.section.clone()))
            .collect();
        let mut sections: Vec<(Option<String>, Vec<Entity<NodePanel>>)> = Vec::new();
        for (key, section) in keys {
            let view = self.panel_view(&key, cx);
            match sections.iter_mut().find(|(s, _)| *s == section) {
                Some((_, views)) => views.push(view),
                None => sections.push((section, vec![view])),
            }
        }
        if sections.len() <= 1 {
            let views = sections.into_iter().next().map(|(_, v)| v).unwrap_or_default();
            return app_pane(&views, cx);
        }
        let mut split = DockLayout::h_split();
        for (_, views) in sections {
            split = split.child(app_pane(&views, cx), None);
        }
        split
    }

    /// Bring a compiled app's dock in step with its panels and extension
    /// docks: the mirrored panels join the centre (a surface added after the
    /// first frame too), and the `silk.*` docks their sides, as the editor's
    /// do.
    pub(crate) fn sync_app_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let area = self.ensure_app_dock(window, cx);
        // Mirrors of nodes that have gone close.
        let (nodes, layout) = (&self.canvas.graph.nodes, &self.canvas.layout);
        self.panels.retain_nodes(|u| nodes.contains_key(u) || layout.group(u).is_some());
        let shown: Vec<(String, String)> = self
            .panels
            .panels
            .iter()
            .filter(|p| !p.hidden)
            .map(|p| (p.key.clone(), p.title.clone()))
            .collect();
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
                area.update(cx, |a, cx| a.add_panel_view(handle, DockPlacement::Center, None, window, cx));
            }
        }
        self.sync_ext_docks(&area, window, cx);
    }

    /// Lay the dock out as *dock* (a `DockArea::dump`) says, with the
    /// panels that are shown.
    fn arrange_dock(
        &mut self,
        area: &Entity<DockArea>,
        dock: J,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(state) = serde_json::from_value::<DockAreaState>(dock) else { return };
        // The layout places every panel; none stays in a sidebar.
        let pinned: Vec<PanelId> = self
            .panel_views
            .values()
            .map(|v| PanelId::from(v.entity_id()))
            .chain(self.ext_panel_views.values().map(|v| PanelId::from(v.entity_id())))
            .collect();
        for id in pinned {
            self.unpin(id, window, cx);
        }
        let mut views: HashMap<String, Arc<dyn BasePanelView>> = HashMap::new();
        if let Some(c) = &self.canvas_panel {
            views.insert(CANVAS_KEY.to_string(), panel_handle(c.clone()));
        }
        let keys: Vec<String> =
            self.panels.panels.iter().filter(|p| !p.hidden).map(|p| p.key.clone()).collect();
        for key in keys {
            let v = self.panel_view(&key, cx);
            views.insert(key, panel_handle(v));
        }
        let mut saved_keys = HashSet::new();
        collect_panel_keys(&state.center, &mut saved_keys);
        for d in [&state.left_dock, &state.right_dock, &state.bottom_dock].into_iter().flatten() {
            collect_panel_keys(d.panel(), &mut saved_keys);
        }
        let exts: Vec<Arc<dyn weave_gpui_ext::DockExtension>> =
            self.extensions.dock_extensions().cloned().collect();
        for ext in exts {
            let ext_key = format!("ext:{}", ext.id());
            let in_saved_state = saved_keys.contains(&ext_key);
            self.ext_open.insert(ext.id().to_string(), in_saved_state);
            if in_saved_state {
                let v = self.ext_panel_view(ext.as_ref(), cx);
                views.insert(ext_key, panel_handle(v));
            }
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
            if !used.contains(CANVAS_KEY)
                && let Some(c) = views.get(CANVAS_KEY)
            {
                a.add_panel_view(c.clone(), DockPlacement::Center, None, window, cx);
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

    pub(crate) fn ext_panel_removed(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(view) = self.ext_panel_views.get(id) else { return };
        let shown = self.ext_open.get(id).copied().unwrap_or(false);
        if shown && !self.in_dock(PanelId::from(view.entity_id()), cx) {
            self.ext_open.insert(id.to_string(), false);
            cx.notify();
        }
    }

    pub fn toggle_ext_panel(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.extensions.has_dock_extension(id) {
            return;
        }
        let open = self.ext_open.get(id).copied().unwrap_or(false);
        self.ext_open.insert(id.to_string(), !open);
        cx.notify();
    }

    pub fn ext_panel_entity(&self, id: &str) -> Option<Entity<ExtPanel>> {
        self.ext_panel_views.get(id).cloned()
    }

    /// The dock's arrangement, as a layout keeps it.
    pub fn dock_state(&self, cx: &App) -> J {
        self.dock.as_ref().and_then(|d| serde_json::to_value(d.read(cx).dump(cx)).ok()).unwrap_or(J::Null)
    }

    /// The dock (tests read it).
    pub fn dock(&self) -> Option<&Entity<DockArea>> {
        self.dock.as_ref()
    }

    /// The dock's sidebars, which the window draws in its place (tests
    /// read them).
    pub fn sidebars(&self) -> Option<&Entity<Sidebars>> {
        self.sidebars.as_ref()
    }

    /// The dock's Lace skin (tests read its style).
    pub fn dock_skin(&self) -> Option<&Rc<GeometryDockSkin>> {
        self.dock_skin.as_ref()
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

    /// Node (or group) *uid*'s mirror: shown, or made.
    pub fn mirror_node(&mut self, uid: &str, cx: &mut Context<Self>) -> String {
        let title = match (self.canvas.graph.nodes.get(uid), self.canvas.layout.group(uid)) {
            (Some(n), _) => n.title.clone(),
            (None, Some(g)) => g.title.clone(),
            _ => uid.to_string(),
        };
        let (key, _) = self.panels.mirror(uid, &title);
        cx.notify();
        key
    }

    /// The group the selection is, when it is exactly one group's
    /// members and nothing more.
    pub fn selected_group(&self) -> Option<String> {
        let sel = &self.canvas.selection;
        let first = sel.iter().next()?;
        let g = self.canvas.layout.group_of(first)?;
        (g.members.len() == sel.len() && g.members.iter().all(|u| sel.contains(u))).then(|| g.uid.clone())
    }

    /// How many things the selection is: each group it touches once, each
    /// node in no group once.
    pub fn selection_units(&self) -> usize {
        let mut groups = std::collections::BTreeSet::new();
        let mut loose = 0;
        for u in &self.canvas.selection {
            match self.canvas.layout.group_of(u) {
                Some(g) => {
                    groups.insert(g.uid.clone());
                }
                None => loose += 1,
            }
        }
        groups.len() + loose
    }

    /// What inspector *key* shows for the selection: its pin or mirror,
    /// the one node selected, or the group the selection is.
    pub fn panel_target(&self, key: &str) -> Option<String> {
        let p = self.panels.get(key)?;
        let selection: Vec<String> = self.canvas.selection.iter().cloned().collect();
        p.shows(&selection).map(String::from).or_else(|| match &p.kind {
            PanelKind::Inspector { pinned: None } => self.selected_group(),
            _ => None,
        })
    }

    pub fn close_panel(&mut self, key: &str, cx: &mut Context<Self>) {
        self.panels.close(key);
        cx.notify();
    }

    /// Pin inspector *key* to the node it shows, or unpin it.
    pub fn toggle_pin(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(p) = self.panels.get(key) else { return };
        let pin = match &p.kind {
            PanelKind::Inspector { pinned: None } => self.panel_target(key),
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
        self.file.layouts_changed |= added;
        cx.notify();
        added.then_some(name)
    }

    /// Keep the panels over the active layout.
    pub fn replace_layout(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.panels.active.clone() else { return };
        let dock = self.dock_state(cx);
        self.file.layouts_changed |= self.panels.replace_layout(&name, dock);
        cx.notify();
    }

    /// Apply layout *name*: every panel closes, its own come back where
    /// they were (on the next frame, which has the window). Chrome, like
    /// the viewport: the file is not changed by it (the next save records
    /// it as the active layout).
    pub fn apply_layout(&mut self, name: &str, cx: &mut Context<Self>) -> bool {
        let nodes = &self.canvas.graph.nodes;
        let Some(layout) = self.panels.apply_layout(name, |u| nodes.contains_key(u)) else { return false };
        self.pending_layout = Some(layout.dock);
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

    fn edit_draft(
        &mut self,
        edit: impl FnOnce(&mut LayoutDraft),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        let before = (self.panels.layouts.clone(), self.panels.active.clone());
        self.panels.edit_layouts(&d.entries);
        self.file.layouts_changed |= before != (self.panels.layouts.clone(), self.panels.active.clone());
        self.layout_draft = None;
        self.layout_names.clear();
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
        self.ensure_lace(cx);
        let button = |id: String, label: &str, on: ButtonAction| {
            let h = handle.clone();
            div().debug_selector(sel(id.clone())).child(crate::lace_button(id, label).on_click(
                move |window, cx| {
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
                    .child(
                        div()
                            .w(px(52.0))
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(SharedString::from(hint)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h(gpui_kit::rems(1.5))
                            .debug_selector(sel(format!("layout-row:{i}:name")))
                            .child(
                                LineEdit::new(SharedString::from(format!("layout-row:{i}:edit")), input)
                                    .fill(),
                            ),
                    )
                    .when(i > 0, |r| {
                        r.child(button(
                            format!("layout-row:{i}:up"),
                            "↑",
                            Box::new(move |w, win, cx| w.edit_draft(|d| d.shift(i, -1), win, cx)),
                        ))
                    })
                    .when(i + 1 < n, |r| {
                        r.child(button(
                            format!("layout-row:{i}:down"),
                            "↓",
                            Box::new(move |w, win, cx| w.edit_draft(|d| d.shift(i, 1), win, cx)),
                        ))
                    })
                    .when(n < weave_view::panels::MAX_LAYOUTS, |r| {
                        r.child(button(
                            format!("layout-row:{i}:copy"),
                            "Duplicate",
                            Box::new(move |w, win, cx| w.edit_draft(|d| d.duplicate(i), win, cx)),
                        ))
                    })
                    .child(button(
                        format!("layout-row:{i}:remove"),
                        "Remove",
                        Box::new(move |w, win, cx| w.edit_draft(|d| d.remove(i), win, cx)),
                    )),
            );
        }
        if n == 0 {
            list = list.child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child("No layouts yet: Layouts ▸ Add Layout keeps one."),
            );
        }
        let (ok, cancel) = (handle.clone(), handle.clone());
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .children(
                self.layout_problem
                    .clone()
                    .map(|p| div().flex_1().text_color(cx.theme().danger).child(SharedString::from(p))),
            )
            .child(div().flex_1())
            .child(div().debug_selector(sel("layouts:cancel".into())).child(
                crate::lace_button("layouts:cancel", "Cancel").on_click(move |_, cx| {
                    let _ = cancel.update(cx, |w, cx| w.cancel_layouts(cx));
                }),
            ))
            .child(div().debug_selector(sel("layouts:ok".into())).child(
                crate::lace_button("layouts:ok", "OK").default_button().on_click(move |_, cx| {
                    let _ = ok.update(cx, |w, cx| {
                        w.accept_layouts(cx);
                    });
                }),
            ));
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
