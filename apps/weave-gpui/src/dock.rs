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
//!
//! The dock's own state is [`DockHost`]: the `DockArea` view, Lace's skin on
//! it, the canvas panel and each node or extension panel's view.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::Icon;
use gpui_kit::component::dock::{
    BasePanel, BasePanelView, DockArea, DockAreaState, DockLayout, DockPlacement, InsertTarget, PaneRef,
    Panel as DockPanel, PanelControl, PanelEvent, PanelId, PanelInfo, PanelState, panel_handle,
};
use gpui_kit::component::input::InputState;
use gpui_kit::{
    AnyElement, App, Context, Corners, Entity, EventEmitter, FocusHandle, Focusable, SharedString,
    Subscription, WeakEntity, Window, div, px,
};
use lace_gpui::dock_icons::{set_tab_icon, tab_icon, tab_label};
use lace_gpui::geometry::{
    DockGeometryStyle, GeometryDockSkin, OutlineStyle, SplitterCap, SplitterColors, SplitterLength,
};
use lace_gpui::sidebar::Sidebars;
use lace_widgets::controls::LineEdit;
use serde_json::{Value as J, json};
use weave_view::panels::{LayoutDraft, PanelKind, Panels};

use super::*;
use crate::canvas_pane::{group_svg, node_svg, on_group_title, title_at};
use crate::map::MapView;
use crate::{INSPECTOR, WeaveWindow, sel};

/// What the layouts dialog's buttons run when clicked: the dialog's own state
/// (its draft and its name fields) is all of it that they change.
type ButtonAction = Box<dyn Fn(&mut InspectorPanel, &mut Window, &mut Context<WeaveWindow>)>;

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
        let surface = self.weave.update(cx, |w, cx| w.canvas_surface(window, cx)).ok();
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
    /// The icon on its tab, as an SVG: its node's, or an inspector's eye.
    icon: Option<Rc<[u8]>>,
    /// Whether its close button closes it: `false` in a compiled app
    /// (`--target app`), whose mirrored panels are the app's whole UI.
    pub closable: bool,
    focus: FocusHandle,
    _redraw: Subscription,
}

impl NodePanel {
    /// The icon on its tab, as an SVG.
    pub fn icon(&self) -> Option<&[u8]> {
        self.icon.as_deref()
    }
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
        // The window lends the inspector a read-only view of itself and
        // its editors; the panel's widgets answer with commands.
        let body = self
            .weave
            .update(cx, |w, cx| {
                let target = DockHost::panel_target(&w.canvas, &w.panels, &key);
                let mut ictx = crate::inspector_pane::inspector_ctx!(w, cx);
                w.inspector.panel_body(&mut ictx, &key, target, window, cx)
            })
            .ok();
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
            let _ = weave.update(cx, |w, cx| w.docks.panel_removed(&mut w.panels, &key, cx));
        });
    }
}

impl DockPanel for NodePanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let icon = tab_icon(cx.entity_id().into(), cx);
        div().debug_selector(sel(format!("tab:{}", self.key))).child(tab_label(icon, self.title.clone()))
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
        let body = self
            .weave
            .update(cx, |w, cx| {
                let host = DockHost::extension_host_over(&w.canvas.client, w.host.ext_notice.clone(), cx);
                DockHost::ext_panel_body(&w.extensions, host, &id, window, cx)
            })
            .ok();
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
            let _ = weave.update(cx, |w, cx| w.docks.ext_panel_removed(&id, cx));
        });
    }
}

impl DockPanel for ExtPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let icon = tab_icon(cx.entity_id().into(), cx);
        div().debug_selector(sel(format!("tab:ext:{}", self.id))).child(tab_label(icon, self.title.clone()))
    }

    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(self.title.clone())
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

/// The icon on a panel's tab: the eye on an inspector, whatever node it shows;
/// on a mirror its node's or its group's, as their headers show it.
fn panel_icon(canvas: &CanvasView<SharedClient>, kind: &PanelKind) -> Option<Rc<[u8]>> {
    let PanelKind::Mirror { uid } = kind else {
        return crate::icons::widget_icon("eye").map(Rc::from);
    };
    match canvas.layout.group(uid) {
        Some(group) => group_svg(canvas, &group.spec, 400),
        None => {
            let kind = &canvas.graph.nodes.get(uid)?.kind;
            let plugin = || crate::icons::plugin_of(kind).and_then(crate::icons::menu_icon);
            node_svg(canvas, kind, 400).or_else(plugin)
        }
    }
}

fn dock_placement(side: weave_gpui_ext::DockSide) -> DockPlacement {
    match side {
        weave_gpui_ext::DockSide::Left => DockPlacement::Left,
        weave_gpui_ext::DockSide::Right => DockPlacement::Right,
        weave_gpui_ext::DockSide::Bottom => DockPlacement::Bottom,
    }
}

/// Move the tab of *panel*, just added in *placement*, before the first of
/// *after* in its tab group, if one is there.
fn put_before(
    area: &mut DockArea,
    placement: DockPlacement,
    panel: PanelId,
    after: &[PanelId],
    window: &mut Window,
    cx: &mut Context<DockArea>,
) {
    let Some(tree) = area.layout(placement) else { return };
    let Some(node) = tree.find_panel_node(panel) else { return };
    let ix = tree.find_node(node).and_then(|found| match found.kind() {
        PaneRef::Tabs { panels, .. } => panels.iter().position(|held| after.contains(held)),
        PaneRef::Split { .. } => None,
    });
    if ix.is_some() {
        area.move_panel(panel, InsertTarget::Tabs { node, ix, activate: true }, window, cx);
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

/// The dock host: the kit `DockArea` in Lace's geometry skin and the sidebars
/// round it, the canvas panel, the view of each node or extension panel by key,
/// which extension docks are open, and an arrangement waiting for a window.
///
/// It borrows the rest of the window field by field and never as a whole
/// (`N2`): its own state's queries and changes are methods, the arrangement
/// and the panel and layout commands are methods or associated functions over
/// the parts they read (`DockParts`, the canvas, the panels, the file), and
/// the only work that needs the window itself -- arranging the dock in a
/// `&mut Window` -- waits in `pending_layout` for
/// [`DockHost::apply_pending_layout`].
#[derive(Default)]
pub struct DockHost {
    /// The dock: the canvas, and the panels' views by key.
    pub(crate) dock: Option<Entity<DockArea>>,
    /// Lace's skin on it.
    pub(crate) dock_skin: Option<Rc<GeometryDockSkin>>,
    /// Lace's sidebars, drawn in the dock's place.
    pub(crate) sidebars: Option<Entity<Sidebars>>,
    pub(crate) canvas_panel: Option<Entity<CanvasPanel>>,
    pub(crate) panel_views: HashMap<String, Entity<NodePanel>>,
    pub(crate) ext_panel_views: HashMap<String, Entity<ExtPanel>>,
    /// Whether each extension dock is open, by its id.
    pub(crate) ext_open: std::collections::BTreeMap<String, bool>,
    /// A dock arrangement waiting for the window that arranges it: a session
    /// file's panels, read before there is a window (`main.rs`), so
    /// `first_frame` applies it; a layout a handler applied
    /// ([`DockHost::apply_layout`]); or one a handler applied while the window
    /// was busy with its own update, which gets one deferred attempt and no
    /// more (`DockHost::apply_pending_layout`, `N6`). Every other way in (New,
    /// Open, a layout) arranges the dock itself, in its handler: `render`
    /// arranges nothing (`W4.2`).
    ///
    /// While it waits, the frame's placement pass adds no panel
    /// ([`DockHost::place`]): the arrangement it waits for decides where the
    /// panels go, so nothing is put in the right dock only to be moved again
    /// (`N7`).
    pub(crate) pending_layout: Option<J>,
}

/// The window parts a dock arrangement reads and writes, each borrowed on its
/// own: the panels it places, the extensions whose docks it hosts, the canvas
/// focus its centre panel takes, and whether the window is a compiled app's.
///
/// The dock arranges itself through these and never through the window it
/// draws in (`N2`). The one part it cannot borrow is the `&mut Window` an
/// arrangement needs -- a `DockArea` places a panel as the frame that draws it
/// measures it -- so a handler without one hands its arrangement to
/// [`DockHost::apply_pending_layout`].
pub(crate) struct DockParts<'a> {
    /// The node panels and the session layouts.
    pub panels: &'a mut Panels,
    /// The nodes and groups whose icons the panels' tabs carry.
    pub canvas: &'a CanvasView<SharedClient>,
    /// The registered extensions, whose dock panels the dock hosts.
    pub extensions: &'a weave_gpui_ext::ExtensionRegistry,
    /// The window's canvas focus: the dock's centre panel takes it, so the
    /// dock focusing the panel focuses the canvas and its keys.
    pub focus: &'a mut Option<FocusHandle>,
    /// Whether the window is a compiled app's (`--target app`, M7.2).
    pub is_app: bool,
}

/// Window *w*'s [`DockParts`], each field borrowed on its own.
///
/// It expands where the borrow is taken, so no function and no struct in the
/// dock ever holds the window (`N2`) -- as `inspector_ctx!` does for the
/// panels' own views.
macro_rules! dock_parts {
    ($w:expr) => {
        $crate::dock::DockParts {
            panels: &mut $w.panels,
            canvas: &$w.canvas,
            extensions: &$w.extensions,
            focus: &mut $w.host.focus,
            is_app: $w.app.is_none(),
        }
    };
}
pub(crate) use dock_parts;

impl DockHost {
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

    // ── The views ────────────────────────────────────────────────────────

    /// Panel *key*'s view, made on first sight: the window draws its body.
    pub(crate) fn panel_view(
        &mut self,
        parts: &mut DockParts<'_>,
        this: &Entity<WeaveWindow>,
        key: &str,
        app: &mut App,
    ) -> Entity<NodePanel> {
        if let Some(v) = self.panel_views.get(key) {
            return v.clone();
        }
        let (weave, observed) = (this.downgrade(), this.clone());
        let title = parts.panels.get(key).map(|p| p.title.clone()).unwrap_or_default();
        // A compiled app's mirrored panels are its whole UI: they are never
        // closed away, so their title bars offer no close button.
        let closable = !parts.is_app;
        let v = app.new(|cx| NodePanel {
            weave,
            key: key.to_string(),
            title: title.into(),
            icon: None,
            closable,
            focus: cx.focus_handle(),
            _redraw: cx.observe(&observed, |_, _, cx| cx.notify()),
        });
        // Its title bar's pin button sends it to a sidebar.
        if let Some(s) = &self.sidebars {
            s.update(app, |s, _| s.pinnable(&v, None));
        }
        self.panel_views.insert(key.to_string(), v.clone());
        v
    }

    /// Extension *ext*'s dock panel's view, made on first sight.
    pub(crate) fn ext_panel_view(
        &mut self,
        this: &Entity<WeaveWindow>,
        ext: &dyn weave_gpui_ext::DockExtension,
        app: &mut App,
    ) -> Entity<ExtPanel> {
        let id = ext.id();
        if let Some(v) = self.ext_panel_views.get(id) {
            return v.clone();
        }
        let (weave, observed) = (this.downgrade(), this.clone());
        let v = app.new(|cx| ExtPanel {
            weave,
            id: id.to_string(),
            title: SharedString::from(ext.title().to_string()),
            closable: ext.closable(),
            focus: cx.focus_handle(),
            _redraw: cx.observe(&observed, |_, _, cx| cx.notify()),
        });
        if let Some(s) = &self.sidebars {
            s.update(app, |s, _| s.pinnable(&v, None));
        }
        // Its own icon, or its plugin's.
        let plugin = || crate::icons::plugin_of(id).and_then(crate::icons::menu_icon);
        if let Some(svg) = ext.icon().and_then(|stem| crate::icons::header_icon(stem, 400)).or_else(plugin) {
            set_tab_icon(&v, Some(Icon::empty().data(&svg)), app);
        }
        self.ext_panel_views.insert(id.to_string(), v.clone());
        v
    }

    /// Bring *view*'s tab in step with its panel: its *title*, and its icon
    /// ([`panel_icon`]).
    fn sync_tab(parts: &DockParts<'_>, view: &Entity<NodePanel>, title: String, app: &mut App) {
        if view.read(app).title.as_ref() != title {
            view.update(app, |v, cx| {
                v.title = title.into();
                cx.notify();
            });
        }
        let icon = parts.panels.get(&view.read(app).key).and_then(|p| panel_icon(parts.canvas, &p.kind));
        if view.read(app).icon != icon {
            set_tab_icon(view, icon.as_deref().map(|svg| Icon::empty().data(svg)), app);
            view.update(app, |v, _| v.icon = icon);
        }
    }

    /// The dock, made on the first frame: the canvas in the centre, the
    /// sidebars around it.
    fn ensure_dock(
        &mut self,
        parts: &mut DockParts<'_>,
        this: &Entity<WeaveWindow>,
        window: &mut Window,
        app: &mut App,
    ) -> Entity<DockArea> {
        if let Some(d) = &self.dock {
            return d.clone();
        }
        let focus = parts.focus.get_or_insert_with(|| app.focus_handle()).clone();
        let (weave, area_this) = (this.downgrade(), this.clone());
        let canvas = app.new(|cx| CanvasPanel {
            weave,
            focus,
            _redraw: cx.observe(&area_this, |_, _, cx| cx.notify()),
        });
        let (area, skin) = GeometryDockSkin::dock_area("weave", Some(1), dock_style(app), window, app);
        skin.set_close_button_visible(true, app);
        let handle = panel_handle(canvas.clone());
        area.update(app, |a, cx| {
            let center = DockLayout::tabs().panel_view(handle, cx);
            a.set_center(center, window, cx);
        });
        let sidebars = app.new(|cx| Sidebars::new(area.clone(), &skin, cx));
        self.canvas_panel = Some(canvas);
        self.dock = Some(area.clone());
        self.dock_skin = Some(skin);
        self.sidebars = Some(sidebars);
        area
    }

    /// The dock a compiled app (`--target app`, M7.2) draws: **no canvas
    /// panel at all** — the app's mirrored surfaces are its whole centre —
    /// and the extension docks around them.
    fn ensure_app_dock(
        &mut self,
        parts: &mut DockParts<'_>,
        this: &Entity<WeaveWindow>,
        window: &mut Window,
        app: &mut App,
    ) -> Entity<DockArea> {
        if let Some(d) = &self.dock {
            return d.clone();
        }
        let (area, skin) = GeometryDockSkin::dock_area("weave-app", Some(1), dock_style(app), window, app);
        skin.set_close_button_visible(true, app);
        let center = self.app_center_layout(parts, this, app);
        area.update(app, |a, cx| a.set_center(center, window, cx));
        let sidebars = app.new(|cx| Sidebars::new(area.clone(), &skin, cx));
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
    fn app_center_layout(
        &mut self,
        parts: &mut DockParts<'_>,
        this: &Entity<WeaveWindow>,
        app: &mut App,
    ) -> DockLayout {
        let keys: Vec<(String, Option<String>)> = parts
            .panels
            .panels
            .iter()
            .filter(|p| !p.hidden)
            .map(|p| (p.key.clone(), p.section.clone()))
            .collect();
        let mut sections: Vec<(Option<String>, Vec<Entity<NodePanel>>)> = Vec::new();
        for (key, section) in keys {
            let view = self.panel_view(parts, this, &key, app);
            match sections.iter_mut().find(|(s, _)| *s == section) {
                Some((_, views)) => views.push(view),
                None => sections.push((section, vec![view])),
            }
        }
        if sections.len() <= 1 {
            let views = sections.into_iter().next().map(|(_, v)| v).unwrap_or_default();
            return app_pane(&views, app);
        }
        let mut split = DockLayout::h_split();
        for (_, views) in sections {
            split = split.child(app_pane(&views, app), None);
        }
        split
    }

    // ── The arrangement ──────────────────────────────────────────────────

    /// The dock's arrangement of the panels as the handlers left them: hidden
    /// and closed panels leave it, shown ones not in it join the right dock, a
    /// title follows its panel's.
    ///
    /// This is the one piece of dock work `render` does, and it is idempotent:
    /// over settled state a frame arranges nothing (`W4.2`). The panel state
    /// the graph decides is a handler's ([`DockHost::retain_panel_nodes`]);
    /// this only places what the handlers left.
    ///
    /// It stays in the frame rather than moving to the handlers that change
    /// [`weave_view::panels::Panels`], and that is the `G1`/`W4.2` decision,
    /// not an oversight (`N7`). Two reasons, both `gpui-kit`'s:
    ///
    /// - Placing a panel is `DockArea` work that needs `&mut Window`
    ///   (`add_panel_view`, `remove_panel`, `remove_dock`) and settles over
    ///   the frames that measure the panels it places. A handler reached from
    ///   `poll`, an edit or a client's call has no window to give it; the
    ///   frame that draws the dock is the one place every change has one.
    /// - Doing it here decides nothing: the state it reads is written by the
    ///   handlers, and over settled state this pass changes nothing at all
    ///   (`a_frame_with_no_event_changes_no_panel_or_dock_state`).
    ///
    /// What it must not do is *guess*: while an arrangement waits for the
    /// window (`pending_layout`, `N6`), a newly shown panel is left where it
    /// is instead of being dropped into the right dock and moved again -- see
    /// [`DockHost::place_panels`].
    pub(crate) fn place(
        &mut self,
        parts: &mut DockParts<'_>,
        this: &Entity<WeaveWindow>,
        window: &mut Window,
        app: &mut App,
    ) {
        let area = self.ensure_dock(parts, this, window, app);
        self.place_panels(parts, this, &area, window, app);
    }

    /// The arrangement itself, in the dock *area*.
    fn place_panels(
        &mut self,
        parts: &mut DockParts<'_>,
        this: &Entity<WeaveWindow>,
        area: &Entity<DockArea>,
        window: &mut Window,
        app: &mut App,
    ) {
        // An arrangement is waiting for the window (`N6`): the panels it
        // places are its call, so a panel it has not placed yet waits with it
        // rather than flashing into the right dock for a frame (`N7`). Hiding
        // and closing still happen now -- a panel that is gone is gone.
        let arranging = self.pending_layout.is_some();
        let views: Vec<(String, Entity<NodePanel>)> =
            self.panel_views.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        for (key, view) in views {
            let shown = parts.panels.get(&key).is_some_and(|p| !p.hidden);
            let id = PanelId::from(view.entity_id());
            if !shown && self.in_dock(id, app) {
                self.unpin(id, window, app);
                area.update(app, |a, cx| a.remove_panel(view.clone(), window, cx));
            }
            // A view whose panel has gone has nothing left to place: the
            // panel's state was closed by the handler that closed it.
            if parts.panels.get(&key).is_none() {
                self.panel_views.remove(&key);
            }
        }
        let ext_views: Vec<(String, Entity<ExtPanel>)> =
            self.ext_panel_views.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        for (id, view) in ext_views {
            // A panel whose extension has gone has no views left to keep;
            // whether it belongs in the dock is `sync_ext_docks`' call.
            if !parts.extensions.has_dock_extension(&id) {
                let pid = PanelId::from(view.entity_id());
                if self.in_dock(pid, app) {
                    self.unpin(pid, window, app);
                    area.update(app, |a, cx| a.remove_panel(view.clone(), window, cx));
                }
                self.ext_panel_views.remove(&id);
            }
        }
        // A dock left with nothing in it goes, rather than stand empty.
        self.retire_empty_docks(area, window, app);
        let shown: Vec<(String, String)> = parts
            .panels
            .panels
            .iter()
            .filter(|p| !p.hidden)
            .map(|p| (p.key.clone(), p.title.clone()))
            .collect();
        for (key, title) in shown {
            let view = self.panel_view(parts, this, &key, app);
            Self::sync_tab(parts, &view, title, app);
            if !self.in_dock(PanelId::from(view.entity_id()), app) {
                let handle = panel_handle(view);
                if !arranging {
                    area.update(app, |a, cx| {
                        a.add_panel_view(handle, DockPlacement::Right, Some(px(INSPECTOR)), window, cx)
                    });
                }
            }
        }
        self.sync_ext_docks(parts, this, area, window, app);
    }

    /// The docks left with nothing in them go, rather than stand empty.
    fn retire_empty_docks(&self, area: &Entity<DockArea>, window: &mut Window, app: &mut App) {
        area.update(app, |a, cx| {
            for placement in DOCKS {
                if a.has_dock(placement) && a.is_empty(placement, cx) {
                    a.remove_dock(placement, window, cx);
                }
            }
        });
    }

    /// The extension docks in step with [`DockHost::ext_open`]: a closed
    /// one leaves the dock, an open one joins the side its extension asks for.
    /// The compiled app ([`DockHost::place_app`]) and the editor share it, so a
    /// `silk.*` dock toggles the same way in both.
    pub(crate) fn sync_ext_docks(
        &mut self,
        parts: &mut DockParts<'_>,
        this: &Entity<WeaveWindow>,
        area: &Entity<DockArea>,
        window: &mut Window,
        app: &mut App,
    ) {
        let ext_views: Vec<(String, Entity<ExtPanel>)> =
            self.ext_panel_views.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        for (id, view) in ext_views {
            let registered = parts.extensions.has_dock_extension(&id);
            let shown = registered && self.ext_open.get(&id).copied().unwrap_or(false);
            let pid = PanelId::from(view.entity_id());
            if !shown && self.in_dock(pid, app) {
                self.unpin(pid, window, app);
                area.update(app, |a, cx| a.remove_panel(view.clone(), window, cx));
            }
            if !registered {
                self.ext_panel_views.remove(&id);
            }
        }
        self.retire_empty_docks(area, window, app);
        let exts: Vec<Arc<dyn weave_gpui_ext::DockExtension>> =
            parts.extensions.dock_extensions().cloned().collect();
        for (at, ext) in exts.iter().enumerate() {
            if !self.ext_open.get(ext.id()).copied().unwrap_or(false) {
                continue;
            }
            let view = self.ext_panel_view(this, ext.as_ref(), app);
            let title = ext.title().to_string();
            if view.read(app).title.as_ref() != title {
                view.update(app, |v, cx| {
                    v.title = title.into();
                    cx.notify();
                });
            }
            if !self.in_dock(PanelId::from(view.entity_id()), app) {
                let placement = dock_placement(ext.placement());
                let (id, handle) = (PanelId::from(view.entity_id()), panel_handle(view));
                let after: Vec<PanelId> = exts[at + 1..]
                    .iter()
                    .filter_map(|later| self.ext_panel_views.get(later.id()))
                    .map(|later| PanelId::from(later.entity_id()))
                    .collect();
                area.update(app, |a, cx| {
                    a.add_panel_view(handle, placement, Some(px(INSPECTOR)), window, cx);
                    put_before(a, placement, id, &after, window, cx);
                });
            }
        }
    }

    /// Bring a compiled app's dock in step with its panels and extension
    /// docks: the mirrored panels join the centre (a surface added after the
    /// first frame too), and the `silk.*` docks their sides, as the editor's
    /// do.
    pub(crate) fn place_app(
        &mut self,
        parts: &mut DockParts<'_>,
        this: &Entity<WeaveWindow>,
        window: &mut Window,
        app: &mut App,
    ) {
        let area = self.ensure_app_dock(parts, this, window, app);
        let shown: Vec<(String, String)> = parts
            .panels
            .panels
            .iter()
            .filter(|p| !p.hidden)
            .map(|p| (p.key.clone(), p.title.clone()))
            .collect();
        for (key, title) in shown {
            let view = self.panel_view(parts, this, &key, app);
            Self::sync_tab(parts, &view, title, app);
            if !self.in_dock(PanelId::from(view.entity_id()), app) {
                let handle = panel_handle(view);
                area.update(app, |a, cx| a.add_panel_view(handle, DockPlacement::Center, None, window, cx));
            }
        }
        self.sync_ext_docks(parts, this, &area, window, app);
    }

    /// Arrange the dock as *dock* (a `DockArea::dump`) says, with the
    /// panels that are shown.
    fn arrange_dock(
        &mut self,
        parts: &mut DockParts<'_>,
        this: &Entity<WeaveWindow>,
        area: &Entity<DockArea>,
        dock: J,
        window: &mut Window,
        app: &mut App,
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
            self.unpin(id, window, app);
        }
        let mut views: HashMap<String, Arc<dyn BasePanelView>> = HashMap::new();
        if let Some(c) = &self.canvas_panel {
            views.insert(CANVAS_KEY.to_string(), panel_handle(c.clone()));
        }
        let keys: Vec<String> =
            parts.panels.panels.iter().filter(|p| !p.hidden).map(|p| p.key.clone()).collect();
        for key in keys {
            let v = self.panel_view(parts, this, &key, app);
            views.insert(key, panel_handle(v));
        }
        let mut saved_keys = HashSet::new();
        collect_panel_keys(&state.center, &mut saved_keys);
        for d in [&state.left_dock, &state.right_dock, &state.bottom_dock].into_iter().flatten() {
            collect_panel_keys(d.panel(), &mut saved_keys);
        }
        let exts: Vec<Arc<dyn weave_gpui_ext::DockExtension>> =
            parts.extensions.dock_extensions().cloned().collect();
        for ext in exts {
            let ext_key = format!("ext:{}", ext.id());
            let in_saved_state = saved_keys.contains(&ext_key);
            self.ext_open.insert(ext.id().to_string(), in_saved_state);
            if in_saved_state {
                let v = self.ext_panel_view(this, ext.as_ref(), app);
                views.insert(ext_key, panel_handle(v));
            }
        }
        let mut used = HashSet::new();
        area.update(app, |a, cx| {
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

    /// Arrange the dock as *dock* says, in the window the caller already
    /// holds: the dock, its panels' views, and then the arrangement of them.
    pub(crate) fn apply_dock_layout_in(
        &mut self,
        parts: &mut DockParts<'_>,
        this: &Entity<WeaveWindow>,
        dock: J,
        window: &mut Window,
        app: &mut App,
    ) {
        let area = self.ensure_dock(parts, this, window, app);
        self.arrange_dock(parts, this, &area, dock, window, app);
        self.place_panels(parts, this, &area, window, app);
    }

    /// Arrange the dock by the arrangement waiting for it, when one waits: a
    /// layout a handler applied ([`DockHost::apply_layout`]), or a session
    /// file's `"panels"` section read before there was anywhere to arrange it
    /// (`file.rs`, `main.rs`).
    ///
    /// This is the one piece of the dock's work that needs the whole window.
    /// Arranging it is `DockArea` work in `&mut Window`, and a dock command is
    /// reached from a key action, a menu or a panel's own callback, which have
    /// the view but not the window it draws in (`W4.2`); everything else the
    /// dock does borrows its fields one at a time (`DockParts`).
    ///
    /// A layout that arrives before the first frame waits for it; one that
    /// arrives while the window is busy with its own update waits for one
    /// task. Neither waits for a *frame*, and neither can wait for ever
    /// (`N6`).
    pub fn apply_pending_layout(win: &mut WeaveWindow, cx: &mut Context<WeaveWindow>) {
        let Some(dock) = win.docks.pending_layout.take() else { return };
        // No window at all means this handler ran before the first frame: the
        // frame that learns the window applies what waits here
        // (`WeaveWindow::first_frame`), and **nothing** is spawned for it -- no
        // task can make a window, so a task that waited for one would only
        // spawn its successor (`N6`).
        let Some(handle) = win.host.window else {
            win.docks.pending_layout = Some(dock);
            return;
        };
        let this = cx.entity();
        let view = &mut *win;
        let arranged = dock.clone();
        let applied = cx
            .update_window(handle, move |_root, window, app| {
                view.docks.apply_dock_layout_in(&mut dock_parts!(view), &this, arranged, window, app);
            })
            .is_ok();
        if applied {
            return;
        }
        // A window that cannot be updated means this handler runs inside that
        // window's own update (a click on a layout) or the window has gone. The
        // first case gets one deferred attempt, which the attempt itself makes
        // final: a window that has gone must not queue arrangements for ever,
        // and a layout it can never be given is dropped.
        win.docks.pending_layout = Some(dock);
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |w, cx| {
                let Some(dock) = w.docks.pending_layout.take() else { return };
                let Some(handle) = w.host.window else {
                    w.docks.pending_layout = Some(dock);
                    return;
                };
                let this = cx.entity();
                let view = &mut *w;
                let _ = cx.update_window(handle, move |_root, window, app| {
                    view.docks.apply_dock_layout_in(&mut dock_parts!(view), &this, dock, window, app);
                });
            });
        })
        .detach();
    }

    // ── The panels' state ────────────────────────────────────────────────

    /// Bring the window's panel **state** in step with the graph: the mirrors
    /// and pins of nodes and groups that have gone close.
    ///
    /// This is a state change, so it runs where the state changes -- the
    /// sync's [`CanvasEffect::RetainPanels`] -- and never in `render` (`W4.2`):
    /// a frame nobody asked for changes nothing.
    pub(crate) fn retain_panel_nodes(
        canvas: &CanvasView<SharedClient>,
        panels: &mut weave_view::panels::Panels,
    ) {
        let (nodes, layout) = (&canvas.graph.nodes, &canvas.layout);
        panels.retain_nodes(|u| nodes.contains_key(u) || layout.group(u).is_some());
    }

    /// Panel *key* left the dock. Its close button closes it; the window's
    /// own removals (hiding, a layout) find it hidden, closed or back.
    pub(crate) fn panel_removed(&mut self, panels: &mut Panels, key: &str, cx: &mut Context<WeaveWindow>) {
        let Some(view) = self.panel_views.get(key) else { return };
        let shown = panels.get(key).is_some_and(|p| !p.hidden);
        if shown && !self.in_dock(PanelId::from(view.entity_id()), cx) {
            panels.close(key);
            self.panel_views.remove(key);
            cx.notify();
        }
    }

    /// Extension dock panel *id* left the dock: it closes, as a panel does.
    pub(crate) fn ext_panel_removed(&mut self, id: &str, cx: &mut Context<WeaveWindow>) {
        let Some(view) = self.ext_panel_views.get(id) else { return };
        let shown = self.ext_open.get(id).copied().unwrap_or(false);
        if shown && !self.in_dock(PanelId::from(view.entity_id()), cx) {
            self.ext_open.insert(id.to_string(), false);
            cx.notify();
        }
    }

    pub fn toggle_ext_panel(
        &mut self,
        extensions: &weave_gpui_ext::ExtensionRegistry,
        id: &str,
        cx: &mut Context<WeaveWindow>,
    ) {
        if !extensions.has_dock_extension(id) {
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

    pub fn add_inspector(panels: &mut Panels, cx: &mut Context<WeaveWindow>) -> String {
        let key = panels.add_inspector();
        cx.notify();
        key
    }

    /// Node (or group) *uid*'s mirror: shown, or made.
    pub fn mirror_node(
        canvas: &CanvasView<SharedClient>,
        panels: &mut Panels,
        uid: &str,
        cx: &mut Context<WeaveWindow>,
    ) -> String {
        let title = match (canvas.graph.nodes.get(uid), canvas.layout.group(uid)) {
            (Some(n), _) => n.title.clone(),
            (None, Some(g)) => g.title.clone(),
            _ => uid.to_string(),
        };
        let (key, _) = panels.mirror(uid, &title);
        cx.notify();
        key
    }

    /// The group the selection is, when it is exactly one group's
    /// members and nothing more.
    pub fn selected_group(canvas: &CanvasView<SharedClient>) -> Option<String> {
        let sel = &canvas.selection;
        let first = sel.iter().next()?;
        let g = canvas.layout.group_of(first)?;
        (g.members.len() == sel.len() && g.members.iter().all(|u| sel.contains(u))).then(|| g.uid.clone())
    }

    /// How many things the selection is: each group it touches once, each
    /// node in no group once.
    pub fn selection_units(canvas: &CanvasView<SharedClient>) -> usize {
        let mut groups = std::collections::BTreeSet::new();
        let mut loose = 0;
        for u in &canvas.selection {
            match canvas.layout.group_of(u) {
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
    pub fn panel_target(canvas: &CanvasView<SharedClient>, panels: &Panels, key: &str) -> Option<String> {
        let p = panels.get(key)?;
        let selection: Vec<String> = canvas.selection.iter().cloned().collect();
        p.shows(&selection).map(String::from).or_else(|| match &p.kind {
            PanelKind::Inspector { pinned: None } => DockHost::selected_group(canvas),
            _ => None,
        })
    }

    pub fn close_panel(panels: &mut Panels, key: &str, cx: &mut Context<WeaveWindow>) {
        panels.close(key);
        cx.notify();
    }

    /// Pin inspector *key* to the node it shows, or unpin it.
    pub fn toggle_pin(
        canvas: &CanvasView<SharedClient>,
        panels: &mut Panels,
        key: &str,
        cx: &mut Context<WeaveWindow>,
    ) {
        let Some(p) = panels.get(key) else { return };
        let pin = match &p.kind {
            PanelKind::Inspector { pinned: None } => DockHost::panel_target(canvas, panels, key),
            _ => None,
        };
        panels.pin(key, pin);
        cx.notify();
    }

    // ── Layouts ──────────────────────────────────────────────────────────

    /// Keep the panels as a new layout, "Layout N"; its name.
    pub fn add_layout(
        &self,
        panels: &mut Panels,
        file: &mut file::SessionFile,
        cx: &mut Context<WeaveWindow>,
    ) -> Option<String> {
        let name = panels.unused_layout_name("Layout");
        let dock = self.dock_state(cx);
        let added = panels.add_layout(&name, dock);
        file.layouts_changed |= added;
        cx.notify();
        added.then_some(name)
    }

    /// Keep the panels over the active layout.
    pub fn replace_layout(
        &self,
        panels: &mut Panels,
        file: &mut file::SessionFile,
        cx: &mut Context<WeaveWindow>,
    ) {
        let Some(name) = panels.active.clone() else { return };
        let dock = self.dock_state(cx);
        file.layouts_changed |= panels.replace_layout(&name, dock);
        cx.notify();
    }

    /// Apply layout *name*: every panel closes, its own come back where
    /// they were, and the arrangement it keeps waits for the window
    /// ([`DockHost::apply_pending_layout`]). Chrome, like the viewport: the
    /// file is not changed by it (the next save records it as the active
    /// layout).
    pub fn apply_layout(
        &mut self,
        canvas: &CanvasView<SharedClient>,
        panels: &mut Panels,
        name: &str,
        cx: &mut Context<WeaveWindow>,
    ) -> bool {
        let nodes = &canvas.graph.nodes;
        let Some(layout) = panels.apply_layout(name, |u| nodes.contains_key(u)) else { return false };
        self.pending_layout = Some(layout.dock);
        cx.notify();
        true
    }

    /// The same, for the layout at *index*.
    pub fn apply_layout_at(
        &mut self,
        canvas: &CanvasView<SharedClient>,
        panels: &mut Panels,
        index: usize,
        cx: &mut Context<WeaveWindow>,
    ) -> bool {
        match panels.layout_at(index).map(String::from) {
            Some(name) => self.apply_layout(canvas, panels, &name, cx),
            None => false,
        }
    }

    // ── Manage Layouts ───────────────────────────────────────────────────

    /// Open the Manage Layouts dialog on the layouts as they are.
    pub fn manage_layouts(
        panels: &Panels,
        inspector: &mut InspectorPanel,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) {
        let draft = LayoutDraft::of(panels);
        DockHost::set_draft(inspector, draft, window, cx);
    }

    fn set_draft(
        inspector: &mut InspectorPanel,
        draft: LayoutDraft,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) {
        inspector.layout_names = draft
            .entries
            .iter()
            .map(|(name, _, _)| {
                let name = name.clone();
                cx.new(|cx| InputState::new(window, cx).default_value(name))
            })
            .collect();
        inspector.layout_draft = Some(draft);
        inspector.layout_problem = None;
        cx.notify();
    }

    /// The draft with the names as typed.
    fn typed_draft(inspector: &InspectorPanel, cx: &App) -> Option<LayoutDraft> {
        let mut d = inspector.layout_draft.clone()?;
        for (i, input) in inspector.layout_names.iter().enumerate() {
            d.rename(i, input.read(cx).value().as_ref());
        }
        Some(d)
    }

    fn edit_draft(
        inspector: &mut InspectorPanel,
        edit: impl FnOnce(&mut LayoutDraft),
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) {
        let Some(mut d) = DockHost::typed_draft(inspector, cx) else { return };
        edit(&mut d);
        DockHost::set_draft(inspector, d, window, cx);
    }

    /// Keep the dialog's list (one step), unless a name is empty or taken.
    pub fn accept_layouts(
        inspector: &mut InspectorPanel,
        panels: &mut Panels,
        file: &mut file::SessionFile,
        cx: &mut Context<WeaveWindow>,
    ) -> bool {
        let Some(d) = DockHost::typed_draft(inspector, cx) else { return false };
        if let Some(problem) = d.problem() {
            inspector.layout_problem = Some(problem);
            cx.notify();
            return false;
        }
        let before = (panels.layouts.clone(), panels.active.clone());
        panels.edit_layouts(&d.entries);
        file.layouts_changed |= before != (panels.layouts.clone(), panels.active.clone());
        inspector.layout_draft = None;
        inspector.layout_names.clear();
        cx.notify();
        true
    }

    pub fn cancel_layouts(inspector: &mut InspectorPanel, cx: &mut Context<WeaveWindow>) {
        inspector.layout_draft = None;
        inspector.layout_names.clear();
        cx.notify();
    }

    /// Whether the Manage Layouts dialog is open (tests read it).
    pub fn managing_layouts(inspector: &InspectorPanel) -> bool {
        inspector.layout_draft.is_some()
    }

    /// The dialog over the window, while it is open.
    pub(crate) fn layouts_dialog(
        inspector: &mut InspectorPanel,
        style: &Style,
        cx: &mut Context<WeaveWindow>,
    ) -> Option<AnyElement> {
        let draft = inspector.layout_draft.clone()?;
        let handle = cx.entity().downgrade();
        ensure_lace(&style.theme, cx);
        let button = |id: String, label: &str, on: ButtonAction| {
            let h = handle.clone();
            div().debug_selector(sel(id.clone())).child(crate::lace_button(id, label).on_click(
                move |window, cx| {
                    let _ = h.update(cx, |w, cx| on(&mut w.inspector, window, cx));
                },
            ))
        };
        let n = draft.entries.len();
        let mut list = div().flex().flex_col().gap_1();
        for (i, input) in inspector.layout_names.iter().enumerate() {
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
                            Box::new(move |i2, win, cx| {
                                DockHost::edit_draft(i2, |d| d.shift(i, -1), win, cx)
                            }),
                        ))
                    })
                    .when(i + 1 < n, |r| {
                        r.child(button(
                            format!("layout-row:{i}:down"),
                            "↓",
                            Box::new(move |i2, win, cx| DockHost::edit_draft(i2, |d| d.shift(i, 1), win, cx)),
                        ))
                    })
                    .when(n < weave_view::panels::MAX_LAYOUTS, |r| {
                        r.child(button(
                            format!("layout-row:{i}:copy"),
                            "Duplicate",
                            Box::new(move |i2, win, cx| {
                                DockHost::edit_draft(i2, |d| d.duplicate(i), win, cx)
                            }),
                        ))
                    })
                    .child(button(
                        format!("layout-row:{i}:remove"),
                        "Remove",
                        Box::new(move |i2, win, cx| DockHost::edit_draft(i2, |d| d.remove(i), win, cx)),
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
        let (ok, cancel, close) = (handle.clone(), handle.clone(), handle.clone());
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .children(
                inspector
                    .layout_problem
                    .clone()
                    .map(|p| div().flex_1().text_color(cx.theme().danger).child(SharedString::from(p))),
            )
            .child(div().flex_1())
            .child(div().debug_selector(sel("layouts:cancel".into())).child(
                crate::lace_button("layouts:cancel", "Cancel").on_click(move |_, cx| {
                    let _ = cancel.update(cx, |w, cx| DockHost::cancel_layouts(&mut w.inspector, cx));
                }),
            ))
            .child(div().debug_selector(sel("layouts:ok".into())).child(
                crate::button_look::primary_button("layouts:ok", "OK").on_click(move |_, cx| {
                    let _ = ok.update(cx, |w, cx| {
                        DockHost::accept_layouts(&mut w.inspector, &mut w.panels, &mut w.file, cx);
                    });
                }),
            ));
        Some(
            crate::dialog_backdrop()
                .child(
                    lace_widgets::dialogs::DialogFrame::new("Manage Layouts")
                        .width(px(460.0))
                        .selector("layouts-dialog")
                        .on_close(move |_, cx| {
                            let _ = close.update(cx, |w, cx| DockHost::cancel_layouts(&mut w.inspector, cx));
                        })
                        .child(list)
                        .child(footer),
                )
                .into_any_element(),
        )
    }
}

impl CanvasRenderer<'_> {
    /// Group member *node* drawn as a pane of its group: a caption (its
    /// icon and title, in its own header colour, red while it failed),
    /// then its form; no ports (the group's alias ports stand for them).
    pub(crate) fn pane_element(
        &mut self,
        b: &weave_view::NodeBox,
        node: &NodeView,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
        shown_fields: &mut Vec<(String, String)>,
    ) -> AnyElement {
        let vp = self.canvas.viewport;
        let m = self.canvas.metrics;
        let z = vp.zoom as f32;
        let t = self.style.theme.clone();
        let uid = node.uid.clone();
        let mut r = vp.rect_to_screen(b.rect);
        (r.x, r.y, r.w, r.h) = (r.x.round(), r.y.round(), r.w.round(), r.h.round());
        let (w, h) = (r.w as f32, r.h as f32);
        let header_base = t.header(node.color);
        let (overlay, opacity) = state_visual(&node.state, node.error.is_some() && !node.error_upstream);
        let hovered = self.cards.hovered.as_deref() == Some(uid.as_str());
        let edge = highlight(header_base, -25, -25);
        let cap_h = (b.header.h as f32 * z).round();
        let u0 = uid.clone();
        let el = div().id(SharedString::from(format!("node:{uid}")));
        let mut el = self
            .over_canvas(el, cx)
            .absolute()
            .left(px(r.x as f32))
            .top(px(r.y as f32))
            .w(px(w))
            .h(px(h))
            .debug_selector(sel(format!("node:{uid}")))
            .opacity(opacity)
            .when_some(self.style.font.clone(), |d, f| d.font_family(f))
            .on_hover(cx.listener(move |this, over: &bool, window, cx| {
                if *over {
                    this.cards.hovered = Some(u0.clone());
                } else if this.cards.hovered.as_deref() == Some(u0.as_str()) {
                    this.cards.hovered = None;
                }
                CanvasController::new(this).on_canvas_hover(over, window, cx);
                cx.notify();
            }))
            .child(if cap_h > 0.0 {
                // Captions on: each pane its own box, lined round.
                div()
                    .absolute()
                    .size_full()
                    .rounded(px(4.0 * z))
                    .bg(hsla(blend(highlight(t.body_bg, if hovered { 4 } else { -4 }, 0), overlay)))
                    .border(px(1.0))
                    .border_color(hsla(with_alpha(edge, 140)))
                    .debug_selector(sel(format!("pane:{uid}")))
            } else {
                // Without: no line, the group's body shows through, tinted
                // only by the member's state (passthrough, disabled).
                div()
                    .absolute()
                    .size_full()
                    .rounded(px(4.0 * z))
                    .bg(hsla(overlay))
                    .debug_selector(sel(format!("pane:{uid}")))
            });
        if cap_h > 0.0 {
            let failed = node.error.is_some();
            let ink = if failed { [255, 90, 90, 255] } else { title_on(t.title_ink, header_base) };
            let tip = node.error.clone().map(SharedString::from);
            el = el.child(
                div()
                    .id(SharedString::from(format!("caption:{uid}")))
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(w))
                    .h(px(cap_h))
                    .rounded_t(px(4.0 * z))
                    .bg(hsla(blend(with_alpha(header_base, 150), overlay)))
                    .flex()
                    .items_center()
                    .gap(px(6.0 * z))
                    .px(px(8.0 * z))
                    .text_size(px(LABEL_PX * 1.1 * z * self.style.font_scale))
                    .text_color(hsla(ink))
                    .debug_selector(sel(format!("caption:{uid}")))
                    .children(
                        self.header_icon(node, ink, false, z)
                            .map(|i| div().flex_none().ml(px(-2.0 * z)).child(i)),
                    )
                    // A double-click renames it here, as a node's header.
                    .child(self.cards.title_field(&uid, hsla(ink), false, z, cx).unwrap_or_else(|| {
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .debug_selector(sel(format!("title:{uid}")))
                            .child(SharedString::from(node.title.clone()))
                            .into_any_element()
                    }))
                    .when_some(tip, |d, tip| {
                        d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    }),
            );
        }
        if self.canvas.ghost_note(&uid).is_none() {
            let top = cap_h + ((m.body_padding + FORM_TOP) as f32 * z);
            let natural = b.header.h + 2.0 * m.body_padding + node.form_height;
            if let Some(form) = self.node_form(node, top, b.rect.h - natural, window, cx, shown_fields) {
                el = el.child(form);
            }
        }
        el.into_any_element()
    }
}

impl WeaveWindow {
    /// The canvas: the grid, groups, wires, nodes, minimap and menus, and
    /// the pointer gestures over them (the dock's centre panel draws it).
    ///
    /// Placement only (`R13`, `AM-12`): the viewport is not touched here. The
    /// canvas's prepaint records where it was laid out, and while the graph
    /// still waits to be centred it schedules
    /// [`CanvasController::center_when_settled`] for after the frame.
    pub(crate) fn canvas_surface(
        &mut self,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        let shown = self.canvas.visible(self.screen(), CULL_MARGIN);
        // The scene and the cards are a renderer's pass over the parts of the
        // window it reads, borrowed field by field; it is gone before the
        // minimap and the menus, which need the window itself, are drawn.
        let (scene, nodes, (resizing, gutter)) = {
            let mut paint = CanvasRenderer::new(self);
            let scene = paint.canvas_scene(&shown);
            let cursor = (paint.resizing(), paint.gutter_cursor());
            let nodes = paint.nodes(&shown.boxes, window, cx);
            (scene, nodes, cursor)
        };
        let area = self.cards.area.clone();
        let center = self.cards.center_on_open.then(|| cx.weak_entity());
        let painter = canvas(
            move |bounds, _window, cx| {
                area.set(bounds);
                if let Some(view) = center {
                    cx.defer(move |cx| {
                        view.update(cx, |w, cx| CanvasController::new(w).center_when_settled(cx)).ok();
                    });
                }
                bounds
            },
            move |bounds, _prepaint, window, _cx| scene.paint(bounds, window),
        )
        .absolute()
        .size_full();

        let on_map_press = cx.listener(|this, ev: &MouseDownEvent, window, cx| {
            let (p, screen) = (this.cards.local(ev.position), this.screen());
            let view = MapView { screen, canvas: &this.canvas, theme: &this.style.theme, font: None };
            if let Some(commands) = this.minimap.press(p, mods(&ev.modifiers).control, &view) {
                commands.into_iter().for_each(|c| this.minimap_command(c));
                this.focus_canvas(window, cx);
                cx.notify();
                cx.stop_propagation();
            }
        });
        let view = MapView {
            screen: self.screen(),
            canvas: &self.canvas,
            theme: &self.style.theme,
            font: self.style.font.clone(),
        };
        let minimap = self.minimap.overlay(&view, window, on_map_press);
        let ready = self.menus.ready(window, cx);
        let catalog = self.menus.overlay(&menu::MenuSnapshot::of(self), window, cx);
        canvas_input(div().id("canvas"), resizing, gutter, cx)
            .debug_selector(sel("canvas".into()))
            .relative()
            .flex_1()
            .h_full()
            .overflow_hidden()
            .bg(hsla(self.style.theme.canvas_bg))
            .on_hover(
                cx.listener(|this, ev, window, cx| {
                    CanvasController::new(this).on_canvas_hover(ev, window, cx)
                }),
            )
            .child(painter)
            .children(nodes)
            .children(minimap)
            .children(ready)
            .children(catalog)
            .on_modifiers_changed(cx.listener(|this, ev: &gpui_kit::ModifiersChangedEvent, _w, cx| {
                this.canvas.modifiers = mods(&ev.modifiers);
                cx.notify();
            }))
            .into_any_element()
    }
}

/// The canvas's pointer on *el*: its presses, moves, wheel and grip cursors.
/// The canvas has it, and so does each card on it: a card keeps the pointer
/// from what it covers, the canvas included, so it takes the canvas's part.
fn canvas_input(
    el: gpui_kit::Stateful<gpui_kit::Div>,
    resizing: bool,
    gutter: Option<bool>,
    cx: &mut Context<WeaveWindow>,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    el.when(resizing, |s| s.cursor_nwse_resize())
        // A group's splitter handle: along its axis.
        .when_some(
            gutter,
            |s, horizontal| {
                if horizontal { s.cursor_col_resize() } else { s.cursor_row_resize() }
            },
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev, window, cx| {
                let effects = CanvasController::new(this).on_canvas_left_down(ev, window, cx);
                this.edits.retain_active_chart(&this.canvas.selection);
                this.apply_canvas_effects(effects, Some(window), cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, ev, window, cx| {
                let effects = CanvasController::new(this).on_canvas_right_down(ev, window, cx);
                this.edits.retain_active_chart(&this.canvas.selection);
                this.apply_canvas_effects(effects, Some(window), cx);
            }),
        )
        .on_mouse_up(
            MouseButton::Right,
            cx.listener(|this, ev, window, cx| {
                let effects = CanvasController::new(this).on_canvas_right_up(ev, window, cx);
                this.apply_canvas_effects(effects, Some(window), cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(|this, ev, window, cx| {
                CanvasController::new(this).on_canvas_middle_down(ev, window, cx)
            }),
        )
        .on_mouse_move(cx.listener(|this, ev, window, cx| {
            let effects = CanvasController::new(this).on_canvas_move(ev, window, cx);
            this.apply_canvas_effects(effects, Some(window), cx);
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, ev, window, cx| {
                let effects = CanvasController::new(this).on_canvas_left_up(ev, window, cx);
                this.edits.retain_active_chart(&this.canvas.selection);
                this.apply_canvas_effects(effects, Some(window), cx);
            }),
        )
        .on_mouse_up(
            MouseButton::Middle,
            cx.listener(|this, ev, window, cx| {
                CanvasController::new(this).on_canvas_middle_up(ev, window, cx)
            }),
        )
        .on_scroll(
            cx.listener(|this, ev, window, cx| CanvasController::new(this).on_canvas_wheel(ev, window, cx)),
        )
}

impl CanvasRenderer<'_> {
    /// Whether a resize grip is under the pointer, or held.
    fn resizing(&self) -> bool {
        self.cards.grip_hovered.is_some() || matches!(self.canvas.gesture, weave_view::Gesture::Resize { .. })
    }

    /// Card *el* over the canvas: nothing under it sees the pointer, and the
    /// canvas's gestures go on over it.
    pub(crate) fn over_canvas(
        &self,
        el: gpui_kit::Stateful<gpui_kit::Div>,
        cx: &mut Context<WeaveWindow>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        canvas_input(el.occlude(), self.resizing(), self.gutter_cursor(), cx)
    }

    /// What the paint step strokes, layer by layer.
    fn canvas_scene(&self, shown: &weave_view::Visible) -> CanvasScene {
        let vp = self.canvas.viewport;
        let th = &self.style.theme;
        let world_view = vp.rect_to_world(self.cards.screen());
        let groups =
            shown.groups.iter().map(|&i| vp.rect_to_screen(self.canvas.layout.groups[i].1)).collect();
        let mut strokes = self.wire_strokes(shown);
        if let Some(b) = self.canvas.band() {
            strokes.push(band_stroke(b, th.sel_border));
        }
        strokes.extend(self.guide_strokes(world_view));
        // The grid, as Qt's `GridRenderer` draws it (none when too dense).
        let grid_type = self.canvas.grid_type;
        let (grid_xs, grid_ys) = weave_view::grid::lines(world_view, self.canvas.grid, grid_type);
        CanvasScene {
            vp,
            z: vp.zoom as f32,
            groups,
            dots: grid_type.dots(),
            grid_xs,
            grid_ys,
            grid_color: hsla(th.grid_color),
            group_color: hsla(with_alpha(th.sel_border, 170)),
            dashed: self.pending_stroke().into_iter().collect(),
            strokes,
        }
    }

    /// Wires in their source port's type colour, each over its shadow and
    /// its outline (Qt's trace); one whose port has gone is drawn in red
    /// to its node's edge.
    fn wire_strokes(&self, shown: &weave_view::Visible) -> Vec<Stroke> {
        let detached = self.canvas.detached_wire().cloned();
        let mut strokes: Vec<Stroke> = Vec::new();
        for &i in &shown.wires {
            let w = &self.canvas.layout.wires[i];
            // A wire picked up by its input end is drawn as the pending wire.
            if detached.as_ref() != Some(&w.wire) {
                strokes.extend(self.wire_stroke(w));
            }
        }
        strokes
    }

    /// One wire's shadow, outline and trace.
    fn wire_stroke(&self, w: &weave_view::geometry::WireCurve) -> [Stroke; 3] {
        let (th, z) = (&self.style.theme, self.canvas.viewport.zoom as f32);
        let g = th.geometry;
        let line = w.polyline(weave_view::geometry::CURVE_STEPS);
        let src = self.canvas.graph.nodes.get(&w.wire.src);
        // A wire from a passthrough, disabled or real failed node takes its
        // tint and fades with it.
        let overlay =
            src.map_or([0; 4], |n| state_visual(&n.state, n.error.is_some() && !n.error_upstream).0);
        let fade = |c: Rgba| with_alpha(c, (c[3] as f64 * wire_fade(overlay)).round() as u8);
        let color = if w.dangling {
            [255, 70, 70, 255]
        } else {
            let datatype = src
                .and_then(|n| n.outputs.iter().find(|p| p.name == w.wire.output))
                .map(|p| p.datatype.clone())
                .unwrap_or_default();
            fade(blend(th.port_color(&datatype), overlay))
        };
        let width = g.trace_width as f32 * z;
        [
            // Qt's shadow pen is a pixel wider than the trace.
            Stroke {
                line: line.clone(),
                color: fade(th.trace_shadow),
                width: width + z,
                offset: (1.5 * z, 2.5 * z),
            },
            Stroke {
                line: line.clone(),
                color: fade(th.trace_outline),
                width: width + 2.0 * g.trace_outline_width as f32 * z,
                offset: (0.0, 0.0),
            },
            Stroke { line, color, width, offset: (0.0, 0.0) },
        ]
    }

    /// The wire being drawn: Qt's `DragTrace`, a dashed pen (`drag_style`)
    /// in the wire style. Let go over nothing, it stays drawn to where it
    /// was let go while the menu it opened is up.
    fn pending_stroke(&self) -> Option<Stroke> {
        let dropped = match self.menus.menu().map(|m| (&m.target, m.at)) {
            Some((menu::MenuTarget::Drop { node, port, output }, at)) => {
                self.canvas.loose_wire(node, port, *output, at)
            }
            _ => None,
        };
        let line = self.canvas.pending_wire().or(dropped)?;
        let z = self.canvas.viewport.zoom as f32;
        Some(Stroke {
            line,
            color: self.style.theme.drag_color,
            width: self.style.theme.geometry.drag_width as f32 * z,
            offset: (0.0, 0.0),
        })
    }

    /// The snap guides, across the visible world.
    fn guide_strokes(&self, world_view: Rect) -> Vec<Stroke> {
        let color = with_alpha(self.style.theme.sel_border, 200);
        self.canvas
            .guides
            .iter()
            .map(|gd| {
                let line = if gd.vertical {
                    vec![Point::new(gd.at, world_view.y), Point::new(gd.at, world_view.y + world_view.h)]
                } else {
                    vec![Point::new(world_view.x, gd.at), Point::new(world_view.x + world_view.w, gd.at)]
                };
                Stroke { line, color, width: 1.0, offset: (0.0, 0.0) }
            })
            .collect()
    }
}

impl CanvasController<'_> {
    /// Centre the view on the graph once the canvas has a size and keeps it
    /// a frame (the dock settles its splits over the first frames).
    ///
    /// Run after a frame, never in one: the canvas's prepaint schedules it
    /// while `center_on_open` is set, with the size it was just laid out at
    /// (`R13`, `AM-12`). It asks for the next frame only while the size is
    /// one it could centre on: a canvas laid out at no size at all (a
    /// collapsed centre split, or a window not laid out yet) waits for the
    /// frame that gives it one instead of drawing empty frames forever (N11).
    pub(crate) fn center_when_settled(&mut self, cx: &mut Context<WeaveWindow>) {
        if !self.cards.center_on_open {
            return;
        }
        let screen = self.cards.screen();
        if !(screen.w > 0.0 && screen.h > 0.0) {
            // Nothing to centre on, and nothing this frame could settle: the
            // graph is centred when the canvas next has a size, which is a
            // frame the dock asks for itself.
            self.cards.open_size = None;
            return;
        }
        let settled = self.cards.open_size.replace((screen.w, screen.h)) == Some((screen.w, screen.h));
        if !settled {
            // The canvas was laid out on this frame: centre after the next
            // that has the same size.
            cx.notify();
            return;
        }
        if let Some(b) = self.canvas.layout.bounds() {
            let zoom = self.canvas.viewport.zoom;
            self.canvas.viewport.pan = Point::new(
                screen.w / 2.0 - (b.x + b.w / 2.0) * zoom,
                screen.h / 2.0 - (b.y + b.h / 2.0) * zoom,
            );
        }
        self.cards.center_on_open = false;
        cx.notify();
    }

    /// Off the canvas, no grip is under the pointer. Over a card it has only
    /// left the canvas's own ground.
    pub(crate) fn on_canvas_hover(
        &mut self,
        over: &bool,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) {
        let over = *over || self.cards.area.get().contains(&window.mouse_position());
        if !over && (self.cards.grip_hovered.take().is_some() | self.cards.gutter_hovered.take().is_some()) {
            cx.notify();
        }
    }

    /// A left press on the canvas: the keyboard and the selection, and the
    /// gesture it starts.
    ///
    /// The press asks the window for the keyboard and for the editors' flush
    /// ([`CanvasEffect::Focus`], [`CanvasEffect::CommitHeldEdits`]) as it
    /// moves the selection: an edit left without the keyboard is committed
    /// with it, a headless click sending no blur (`09` §A5.2).
    ///
    /// They are asked before the gesture runs, and the double-click adds its
    /// own to the same list (`N18`): a press that renames a title still takes
    /// the keyboard and still commits what an editor held.
    fn on_canvas_left_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> CanvasEffects {
        let mut effects = CanvasEffects::default();
        effects.push(CanvasEffect::Focus);
        effects.push(CanvasEffect::CommitHeldEdits);
        let p = self.cards.local(ev.position);
        // A click outside the menu closes it (its own entries handle their
        // clicks first).
        let had_menu = self.menus.menu().is_some();
        self.menus.dismiss();
        if had_menu {
            cx.notify();
            return effects;
        }
        if ev.click_count >= 2 && self.canvas_double_click(p, ev, &mut effects, window, cx) {
            return effects;
        }
        self.canvas.pointer_down(p, PointerButton::Left, mods(&ev.modifiers));
        cx.notify();
        effects
    }

    /// A left double-click at *p*: what it asks of the window goes after what
    /// the press already asked for in *effects*, and it answers whether it
    /// took the press (one it did not take starts no gesture).
    fn canvas_double_click(
        &mut self,
        p: Point,
        ev: &MouseDownEvent,
        effects: &mut CanvasEffects,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> bool {
        let ctrl = ev.modifiers.control || ev.modifiers.platform;
        match self.canvas.hit(p) {
            // A double-click on a port takes its wires off (Qt's
            // `_clear_port_connections`).
            weave_view::Hit::Port { node, name, output } => {
                self.canvas.cancel();
                let r = self.canvas.disconnect_port(&node, &name, output);
                self.report(r);
                cx.notify();
                return true;
            }
            // Ctrl + double-click clones the node (Qt's `_execute_clone`).
            weave_view::Hit::Node { uid, .. } if ctrl => {
                self.canvas.cancel();
                let r = self.canvas.clone_node(&uid);
                self.report(r);
                cx.notify();
                return true;
            }
            _ => {}
        }
        // A group's header: a double-click on its title renames it there;
        // elsewhere on it, nothing (its diamond configures it).
        if let Some(g) = self.group_header_at(p) {
            self.canvas.cancel();
            if on_group_title(self.canvas, self.style, &g, p, window) {
                effects.push(CanvasEffect::Rename(g));
            }
            return true;
        }
        // A double-click on a title renames the node there.
        if let Some(uid) = title_at(self.canvas, p) {
            self.canvas.cancel();
            effects.push(CanvasEffect::Rename(uid));
            return true;
        }
        false
    }

    /// The group whose header is under *p*.
    fn group_header_at(&self, p: Point) -> Option<String> {
        let world = self.canvas.viewport.to_world(p);
        match self.canvas.hit(p) {
            weave_view::Hit::Node { uid, header: true } => {
                self.canvas.layout.group_of(&uid).filter(|g| g.header.contains(world)).map(|g| g.uid.clone())
            }
            _ => None,
        }
    }

    fn on_canvas_right_down(
        &mut self,
        ev: &MouseDownEvent,
        _: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> CanvasEffects {
        let mut effects = CanvasEffects::default();
        effects.push(CanvasEffect::Focus);
        effects.push(CanvasEffect::CommitHeldEdits);
        let p = self.cards.local(ev.position);
        self.menus.dismiss();
        // Ctrl + right double-click frames the node there, or everything
        // (Qt's `_focus_on_item`).
        if ev.click_count >= 2 && (ev.modifiers.control || ev.modifiers.platform) {
            self.menus.right_down = None;
            self.canvas.selection = match self.canvas.hit(p) {
                weave_view::Hit::Node { uid, .. } => [uid].into_iter().collect(),
                _ => Default::default(),
            };
            let screen = self.cards.screen();
            self.canvas.focus_selection(screen);
            cx.notify();
            return effects;
        }
        self.menus.right_down = Some(p);
        // A right drag on the empty canvas pans, as in Qt.
        self.canvas.pointer_down(p, PointerButton::Right, mods(&ev.modifiers));
        cx.notify();
        effects
    }

    fn on_canvas_right_up(
        &mut self,
        ev: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> CanvasEffects {
        let mut effects = CanvasEffects::default();
        let p = self.cards.local(ev.position);
        *self.last_outcome = Some(self.canvas.pointer_up(p));
        // A click, not a drag: the menu for what is under it (not with
        // Ctrl, which Qt keeps for framing).
        let ctrl = ev.modifiers.control || ev.modifiers.platform;
        if self.menus.right_down.take().is_some_and(|d| (d.x - p.x).hypot(d.y - p.y) < MENU_CLICK_SLOP)
            && !ctrl
        {
            // The press's form row (a field's own menu) goes with the command:
            // [`WeaveWindow::apply_canvas_effects`] clears it once the menu has
            // read it, as dispatching here did.
            effects.push(CanvasEffect::Menu(menu::MenuCommand::ContextMenu(p)));
        } else {
            self.menus.right_field = None;
            self.menus.right_chart = None;
        }
        cx.notify();
        effects
    }

    fn on_canvas_middle_down(&mut self, ev: &MouseDownEvent, _: &mut Window, cx: &mut Context<WeaveWindow>) {
        let p = self.cards.local(ev.position);
        self.canvas.pointer_down(p, PointerButton::Middle, mods(&ev.modifiers));
        cx.notify();
    }

    fn on_canvas_move(
        &mut self,
        ev: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> CanvasEffects {
        let mut effects = CanvasEffects::default();
        self.canvas.modifiers = mods(&ev.modifiers);
        let p = self.cards.local(ev.position);
        let (was, due) = (self.minimap.state.minimized(), self.minimap.state.due());
        let view = MapView {
            screen: self.cards.screen(),
            canvas: &*self.canvas,
            theme: &self.style.theme,
            font: None,
        };
        if let Some(commands) = self.minimap.pointer_move(p, &view) {
            commands.into_iter().for_each(|c| effects.push(CanvasEffect::Minimap(c)));
            self.cards.grip_hovered = None;
            cx.notify();
        } else if !matches!(self.canvas.gesture, weave_view::Gesture::Idle) {
            self.canvas.pointer_move(p);
            cx.notify();
        } else if self.hover_grips(p)
            || self.minimap.state.minimized() != was
            || self.minimap.state.due() != due
        {
            cx.notify();
        }
        effects
    }

    /// Light up the grip or gutter under *p*, by the canvas's own hit test
    /// so it lights up wherever a press would take it; true when it changed.
    fn hover_grips(&mut self, p: Point) -> bool {
        let grip = self.canvas.grip_at(p);
        let gutter = if grip.is_none() { self.canvas.gutter_at(p) } else { None };
        if grip == self.cards.grip_hovered && gutter == self.cards.gutter_hovered {
            return false;
        }
        self.cards.grip_hovered = grip;
        self.cards.gutter_hovered = gutter;
        true
    }

    fn on_canvas_left_up(
        &mut self,
        ev: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> CanvasEffects {
        let mut effects = CanvasEffects::default();
        if let Some(commands) = self.minimap.release(self.cards.screen()) {
            commands.into_iter().for_each(|c| effects.push(CanvasEffect::Minimap(c)));
            cx.notify();
            return effects;
        }
        let p = self.cards.local(ev.position);
        let outcome = self.canvas.pointer_up(p);
        match &outcome {
            Outcome::Refused(e) => *self.status = Some(e.to_string()),
            Outcome::Dropped { node, port, output, at } => {
                let target = MenuTarget::Drop { node: node.clone(), port: port.clone(), output: *output };
                let open = menu::MenuOp::Open { target, at: *at };
                effects.push(CanvasEffect::Menu(menu::MenuCommand::Menu(open)));
            }
            _ => {}
        }
        *self.last_outcome = Some(outcome);
        cx.notify();
        effects
    }

    fn on_canvas_middle_up(&mut self, ev: &MouseUpEvent, _: &mut Window, cx: &mut Context<WeaveWindow>) {
        let p = self.cards.local(ev.position);
        *self.last_outcome = Some(self.canvas.pointer_up(p));
        cx.notify();
    }

    fn on_canvas_wheel(&mut self, ev: &ScrollEvent, _: &mut Window, cx: &mut Context<WeaveWindow>) {
        // Qt zooms one step a wheel event, in when the wheel turns up (a
        // positive delta); smooth scrolling adds up to steps.
        let notches = match ev.delta {
            ScrollDelta::Lines(l) | ScrollDelta::Pages(l) if l.y != 0.0 => l.y.signum() as i32,
            ScrollDelta::Lines(_) | ScrollDelta::Pages(_) => 0,
            ScrollDelta::Pixels(p) => {
                self.cards.wheel_rest += f32::from(p.y);
                let n = (self.cards.wheel_rest / WHEEL_NOTCH_PX).trunc();
                self.cards.wheel_rest -= n * WHEEL_NOTCH_PX;
                n as i32
            }
        };
        if notches != 0 {
            let p = self.cards.local(ev.position);
            self.canvas.scroll(p, notches);
            cx.notify();
        }
    }
}

impl DockHost {
    /// An extension dock panel's body: what its extension builds, or the
    /// refusal that stands in for it.
    pub(crate) fn ext_panel_body(
        extensions: &weave_gpui_ext::ExtensionRegistry,
        host: Rc<dyn weave_gpui_ext::ExtensionHost>,
        id: &str,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        let mut body = div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            // No fill of its own: the dock paints the theme's panel colour
            // behind every pane, as Lace's do.
            .text_color(cx.theme().foreground)
            .debug_selector(sel(format!("ext-panel:{id}")));
        match extensions.resolve_dock_or_fallback(id, cx.theme().muted_foreground, &format!("ext-panel:{id}"))
        {
            Ok(ext) => {
                let ctx = weave_gpui_ext::DockCtx::new(id, host);
                body = body.child(ext.build(&ctx, window, cx));
            }
            Err(fallback) => body = body.child(fallback),
        }
        body.into_any_element()
    }

    /// Show every registered `silk.*` dock: the next frame's placement pass
    /// (`place`) brings them into the dock.
    pub(crate) fn show_all_ext_panels(docks: &mut DockHost) {
        for v in docks.ext_open.values_mut() {
            *v = true;
        }
    }

    /// Close every registered `silk.*` dock (`show_all_ext_panels`, reversed).
    pub(crate) fn hide_all_ext_panels(docks: &mut DockHost) {
        for v in docks.ext_open.values_mut() {
            *v = false;
        }
    }

    /// The host over the parts a canvas frame reads: the client and the notice
    /// channel, and the entity an extension calls back into. A frame holds the
    /// window, so it cannot borrow it for the host ([`CanvasRenderer`]).
    pub(crate) fn extension_host_over(
        client: &SharedClient,
        notice: Rc<std::cell::RefCell<Option<String>>>,
        cx: &Context<WeaveWindow>,
    ) -> Rc<dyn weave_gpui_ext::ExtensionHost> {
        Rc::new(WeaveHost { window: cx.entity().downgrade(), client: client.shared(), notice })
    }
}

/// What the canvas's paint step draws, worked out before it runs (the
/// paint closure owns it).
struct CanvasScene {
    vp: weave_view::Viewport,
    z: f32,
    /// Group outlines, in screen space.
    groups: Vec<Rect>,
    /// Grid dots (at line crossings) or grid lines.
    dots: bool,
    grid_xs: weave_view::grid::GridLines,
    grid_ys: weave_view::grid::GridLines,
    grid_color: Hsla,
    group_color: Hsla,
    dashed: Vec<Stroke>,
    strokes: Vec<Stroke>,
}

/// The rubber band's outline.
fn band_stroke(b: Rect, color: Rgba) -> Stroke {
    let corners = vec![
        Point::new(b.x, b.y),
        Point::new(b.x + b.w, b.y),
        Point::new(b.x + b.w, b.y + b.h),
        Point::new(b.x, b.y + b.h),
        Point::new(b.x, b.y),
    ];
    Stroke { line: corners, color, width: 1.0, offset: (0.0, 0.0) }
}

/// A path through *line*'s points (each mapped by *at*).
fn trace(mut b: PathBuilder, line: &[Point], at: impl Fn(Point) -> gpui_kit::Point<Pixels>) -> PathBuilder {
    for (i, p) in line.iter().enumerate() {
        if i == 0 {
            b.move_to(at(*p));
        } else {
            b.line_to(at(*p));
        }
    }
    b
}

// Qt's pens scale with the zoom and antialias, so a pen thinner than a
// pixel draws fainter, not thinner: a quad that small would snap to whole
// pixels unevenly (the grid shimmers). Each mark keeps a floor size, its
// color faded by the share of it the pen covers. Sizes are in device pixels
// (*sf* per logical one) and whole: a fractional pen would land on the
// pixel grid differently for each line and at each pan (the width
// flickers). The fraction the rounding drops comes back as alpha.
impl CanvasScene {
    /// A grid dot's size in device pixels, and its color.
    fn dot_w(&self, major: bool, sf: f32) -> (f32, Hsla) {
        let w = if major { weave_view::grid::DOT_MAJOR_WIDTH } else { weave_view::grid::DOT_WIDTH };
        let (d, floor) = (w as f32 * self.z * sf, 1.5f32 * sf);
        let mut c = self.grid_color;
        if d < floor {
            c.a *= (d / floor) * (d / floor);
        }
        let d = d.max(floor);
        let n = d.round().max(1.0);
        c.a *= ((d / n) * (d / n)).min(1.0);
        (n, c)
    }

    /// A grid line's width in device pixels, and its color.
    fn line_w(&self, major: bool, sf: f32) -> (f32, Hsla) {
        let w = if major { weave_view::grid::LINE_MAJOR_WIDTH } else { weave_view::grid::LINE_WIDTH };
        let d = w as f32 * self.z * sf;
        let n = d.round().max(1.0);
        let mut c = self.grid_color;
        c.a *= (d / n).min(1.0);
        (n, c)
    }

    /// Paint the grid, group outlines and strokes into *bounds*.
    fn paint(self, bounds: Bounds<Pixels>, window: &mut Window) {
        let sf = window.scale_factor().max(0.5);
        self.paint_grid(bounds, sf, window);
        let o = bounds.origin;
        for r in &self.groups {
            let mut b = PathBuilder::stroke(px(1.5));
            let sat = |x: f64, y: f64| point(o.x + px(x as f32), o.y + px(y as f32));
            b.move_to(sat(r.x, r.y));
            b.line_to(sat(r.x + r.w, r.y));
            b.line_to(sat(r.x + r.w, r.y + r.h));
            b.line_to(sat(r.x, r.y + r.h));
            b.close();
            if let Ok(path) = b.build() {
                window.paint_path(path, self.group_color);
            }
        }
        let vp = self.vp;
        let at = move |p: Point| {
            let s = vp.to_screen(p);
            point(o.x + px(s.x as f32), o.y + px(s.y as f32))
        };
        for s in &self.dashed {
            // Qt's DashLine: 4 widths on, 2 off.
            let wd = s.width.max(0.5);
            let b = round_stroke(wd).dash_array(&[px(4.0 * wd), px(2.0 * wd)]);
            if let Ok(path) = trace(b, &s.line, at).build() {
                window.paint_path(path, hsla(s.color));
            }
        }
        for s in &self.strokes {
            let d = point(px(s.offset.0), px(s.offset.1));
            if let Ok(path) = trace(round_stroke(s.width.max(0.5)), &s.line, |p| at(p) + d).build() {
                window.paint_path(path, hsla(s.color));
            }
        }
    }

    /// Paint the grid's dots or lines.
    ///
    /// All of it goes into one scene layer. Outside a layer GPUI gives every
    /// quad its own draw order by inserting it into the scene's bounds tree,
    /// and a dot grid is up to [`weave_view::grid::MAX_DOTS`] quads a frame:
    /// that per-quad insert (and the thousands of draw batches the orders
    /// split into) is what made panning over dots stutter. Inside the layer
    /// each quad takes the layer's order, so the insert happens once and the
    /// dots draw as one instanced batch. The grid is painted first, so the
    /// layer sits under the groups, wires and nodes exactly as the loose
    /// quads did.
    fn paint_grid(&self, bounds: Bounds<Pixels>, sf: f32, window: &mut Window) {
        window.paint_layer(bounds, |window| self.paint_grid_marks(bounds, sf, window));
    }

    fn paint_grid_marks(&self, bounds: Bounds<Pixels>, sf: f32, window: &mut Window) {
        let o = bounds.origin;
        let vp = self.vp;
        let at = move |p: Point| {
            let s = vp.to_screen(p);
            point(o.x + px(s.x as f32), o.y + px(s.y as f32))
        };
        // A mark *n* device pixels wide centred on *c* starts on a whole
        // device pixel, so equal pens look equal everywhere.
        let edge = move |c: Pixels, n: f32| px((f32::from(c) * sf - n / 2.0).round() / sf);
        if self.dots {
            // A dot sits where a column and a row cross and is an accent dot
            // only where an accent column meets an accent row. The pen size,
            // color and device-pixel edges depend only on the line, so work
            // them out once per axis instead of once per dot.
            let (n_minor, c_minor) = self.dot_w(false, sf);
            let (n_major, c_major) = self.dot_w(true, sf);
            let (d_minor, d_major) = (px(n_minor / sf), px(n_major / sf));
            let (size_minor, size_major) = (size(d_minor, d_minor), size(d_major, d_major));
            let (corners_minor, corners_major) = (Corners::all(d_minor / 2.0), Corners::all(d_major / 2.0));
            let columns: Vec<(Pixels, Pixels, bool)> = self
                .grid_xs
                .iter()
                .map(|&(x, accent)| {
                    let c = at(Point::new(x, 0.0)).x;
                    (edge(c, n_minor), edge(c, n_major), accent)
                })
                .collect();
            let rows: Vec<(Pixels, Pixels, bool)> = self
                .grid_ys
                .iter()
                .map(|&(y, accent)| {
                    let c = at(Point::new(0.0, y)).y;
                    (edge(c, n_minor), edge(c, n_major), accent)
                })
                .collect();
            for &(x_minor, x_major, x_accent) in &columns {
                if x_accent {
                    for &(y_minor, y_major, y_accent) in &rows {
                        if y_accent {
                            window.paint_quad(
                                fill(Bounds::new(point(x_major, y_major), size_major), c_major)
                                    .corner_radii(corners_major),
                            );
                        } else {
                            window.paint_quad(
                                fill(Bounds::new(point(x_minor, y_minor), size_minor), c_minor)
                                    .corner_radii(corners_minor),
                            );
                        }
                    }
                } else {
                    for &(y_minor, _, _) in &rows {
                        window.paint_quad(
                            fill(Bounds::new(point(x_minor, y_minor), size_minor), c_minor)
                                .corner_radii(corners_minor),
                        );
                    }
                }
            }
            return;
        }
        let (top, bottom) = (o.y, o.y + bounds.size.height);
        let (left, right) = (o.x, o.x + bounds.size.width);
        for &(x, major) in &self.grid_xs {
            let (c, (n, color)) = (at(Point::new(x, 0.0)).x, self.line_w(major, sf));
            window
                .paint_quad(fill(Bounds::new(point(edge(c, n), top), size(px(n / sf), bottom - top)), color));
        }
        for &(y, major) in &self.grid_ys {
            let (c, (n, color)) = (at(Point::new(0.0, y)).y, self.line_w(major, sf));
            window.paint_quad(fill(
                Bounds::new(point(left, edge(c, n)), size(right - left, px(n / sf))),
                color,
            ));
        }
    }
}
