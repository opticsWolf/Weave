// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Weave in GPUI: a painter over `weave-view`, built with GPUI Kit.
//!
//! [`WeaveWindow`] shows the graph a [`Client`] serves -- a native document
//! in this process, or any Weave serving the control API over TCP (a
//! headless Python Weave, a Qt canvas) -- and edits it through that API
//! alone. Everything that is not pixels is `weave-view`'s: the graph model
//! and its sync from events, node boxes, port spots, wires (curves or
//! orthogonal routes), culling, hit testing, the viewport, the gestures
//! (drag with snap guides, wire, band, pan), arranging, copy and paste,
//! port compatibility, the catalog a wire opens, and node forms from
//! control rows. This crate only draws them and forwards input:
//!
//! * the canvas, painted in layers: background dot grid, groups, wires,
//!   nodes, overlays (the wire being drawn, the rubber band, snap guides, the
//!   catalog). Only what is on screen is painted; while a wire is drawn, the
//!   ports it cannot reach are dimmed. Nodes are drawn as the Qt canvas
//!   draws them -- header gradient and bottom line, state slider and
//!   minimize button, typed and labelled ports, the node's form as kit
//!   widgets in its body, the resize grip -- in one of Weave's sixteen node
//!   themes ([`theme`]: Lace's Basics palettes on the Basic or Neo
//!   geometry), with the kit chrome skinned to match by `lace-gpui`;
//! * the dock ([`dock`], the kit's `DockArea`): the canvas in the centre and
//!   node panels around it, in tabs and splits -- inspectors (the selected
//!   node's [`Form`], or a pinned node's, as GPUI Kit widgets: inputs with
//!   steppers for numbers and text, checkboxes, drop-downs, buttons,
//!   progress bars, readouts, each edit one `param.set`) and per-node
//!   mirrors -- and the session layouts that put them back (Ctrl+1...9);
//! * the canvas's right-click menu, which has every command, and notes in a
//!   corner: the last refusal or failure, and plugins that wait for an OK;
//! * a compiled graph as a standalone desktop application ([`app_shell`],
//!   M7.2's `weave-dev compile --target app`): the graph's mirrored surfaces
//!   are the whole UI, in the same dock, with an app bar (title, Run, theme,
//!   extension-dock toggles) where the editor's canvas would be.
//!
//! Each part of that lives in its own module: [`edit_buffer`] (the inline
//! editors and their flush points), [`canvas_pane`] (the canvas's own hover
//! and animation state; [`CanvasRenderer`] draws the node cards and the
//! scene's strokes from the parts of a frame it borrows, never the window,
//! [`CanvasController`] runs its gestures and follows the server, and says
//! what the window must do about it in [`CanvasEffects`]),
//! [`inspector_pane`] (the panels and field forms), [`menu`] (the menus and the
//! notices, which send typed [`MenuCommand`]s the window runs through
//! `dispatch_menu_command`, in `menu_run`) and [`dock`] ([`DockHost`]: the
//! dock, its panels and the layouts). [`WeaveWindow`] is what holds them
//! together, and `render` is pure: no frame commits an edit, writes the title
//! or moves the viewport (`09` §A5.2, `R13`).
//!
//! Every element a test needs carries a debug selector (`node:<uid>`,
//! `port:<uid>:<in|out>:<name>`, `field:<name>`, `field:<name>:input`,
//! `menu:plugins`, `catalog:<kind>`, ...), so the headless tests (GPUI's test
//! platform) click what a user clicks. With GPUI Fast (the `gpui-fast`
//! feature) the window notifies whenever the model changed, which is what
//! retained mode needs.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use lyon::tessellation::{LineCap, LineJoin};

use button_look::ButtonIcon;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{Editor, EditorState, InputEvent, InputState, TextareaState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AnyElement, App, Bounds, BoxShadow, ClickEvent, Context, ElementId, Entity, Focusable as _, FontWeight,
    Hsla, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, PathStyle, Pixels,
    ScrollDelta, ScrollEvent, SharedString, StrokeOptions, Subscription, Window, canvas, div, fill,
    linear_color_stop, linear_gradient, point, prelude::*, px, size,
};
use hint::Hinted;
use lace_widgets::controls::{
    CheckBox, CheckState, ComboBox, LineEdit, ProgressBar, PushButton, SpinBox, TextEdit, ToolButton,
};
use lace_widgets::views::{ItemModel, ItemView, Mode, ModelEvent, NodeId, Value as ItemValue, ViewEvent};
use serde_json::{Value as J, json};
pub use weave_gpui_ext;
pub use weave_view;

pub mod app_shell;
pub mod button_look;
pub mod canvas_pane;
pub mod chart;
pub use weave_chart::view as chart_view;
mod column_picker;
mod disk;
pub mod dock;
pub mod edit_buffer;
pub mod file;
pub mod group_dialog;
mod hint;
pub mod icons;
pub mod inspector_pane;
pub mod map;
pub mod menu;
mod menu_run;
pub mod option_dialog;
pub mod plugin_dialog;
mod plugin_work;
pub mod pulse;
pub mod theme;
#[doc(hidden)]
pub mod theme_data;
pub mod theme_file;
pub mod title;
use weave_view::{
    Button as PointerButton, CanvasView, Client, Form, Metrics, Modifiers, Outcome, Point, Rect, actions,
    form::{DisplayFormat, Field, TreeItem, Widget, list_items, table_parts, tree_ticks},
    geometry::{NodeBox, RowSize},
    graph::NodeView,
    permissions,
};

pub use app_shell::{AppShellConfig, AppSurface, run_app};
pub use canvas_pane::summary_tip;
// The helpers a module's neighbours draw with: one name at the crate root,
// as they had before the split.
pub(crate) use canvas_pane::Stroke;
pub use canvas_pane::{CanvasController, CanvasEffect, CanvasEffects, CanvasPane, CanvasRenderer};
pub use dock::DockHost;
pub(crate) use dock::dock_parts;
use edit_buffer::EditBuffer;
pub(crate) use edit_buffer::FieldKey;
use inspector_pane::InspectorPanel;
pub(crate) use inspector_pane::{
    InspectorCtx, RowGeometry, caption_column, ensure_lace, input_text, paint_permissions, push_button,
};
pub use menu::{CanvasMenu, MenuCommand, MenuController, MenuItem, MenuTarget};
use theme::{
    NodeTheme, Rgba, blend, highlight, mix_rgb, shift, state_visual, title_on, wire_fade, with_alpha,
};

/// The height of a compiled app's bar, in pixels.
pub const TOOLBAR: f32 = 36.0;
/// The right dock's width, where panels open, in pixels.
pub const INSPECTOR: f32 = 300.0;
/// Painted beyond the canvas's edge, so a node half off screen is whole.
pub const CULL_MARGIN: f64 = 120.0;
/// The background grid's pitch (world units): the Qt canvas's dot grid.
pub const GRID: f64 = 20.0;
/// The theme a window opens with.
pub const DEFAULT_THEME: &str = "dark";
/// A node's header as the Qt canvas lays it out: the title row (icon,
/// title, state slider, minimize button), at least the theme's height.
pub const HEADER: f64 = 32.0;
/// A node's form in its body: a field row, a row of text, each further line
/// of a multi-line display, a heading row, a separator row, a Markdown box's
/// row (Qt's `MarkdownWidget` is at least 150 high), the gap above the first
/// field and the room below the last. The gaps are small, as the rows have
/// room of their own above and below.
pub use weave_view::geometry::{FIELD_ROW, HEADING_ROW, LABEL_LINE, TEXT_LINE, TEXT_ROW, TYPED_ROW};
pub const SEPARATOR_ROW: f64 = 10.0;
pub const TALL_ROW: f64 = 156.0;
pub const FORM_TOP: f64 = 6.0;
pub const FORM_BOTTOM: f64 = 6.0;
/// Smooth-scroll pixels that make one zoom notch.
pub const WHEEL_NOTCH_PX: f32 = 40.0;
/// A port label's room from its port, and the side inset of the form.
const LABEL_INSET: f64 = weave_view::geometry::PORT_LABEL_INSET;
const FORM_INSET: f64 = 14.0;
/// The node font Qt asks for, then what fontconfig gives Qt in its place
/// on Linux, then the usual sans faces; the first one installed is used.
const NODE_FONTS: [&str; 5] = ["Segoe UI", "Inter", "Noto Sans", "Cantarell", "DejaVu Sans"];
/// Qt's node fonts at 96 dpi: the title 10 pt, port labels 9 pt.
pub(crate) const TITLE_PX: f32 = 10.0 * 96.0 / 72.0;
const LABEL_PX: f32 = 9.0 * 96.0 / 72.0;
/// `StateSlider`: knob height, padding round it, width over height, the
/// edge's pen; and the minimize button's diameter.
const SLIDER_HEIGHT: f32 = 12.0;
const SLIDER_PADDING: f32 = 2.0;
const SLIDER_WIDTH_RATIO: f32 = 1.9;
const SLIDER_EDGE: f32 = 1.5;
const MINIMIZE_SIZE: f32 = 12.0;
/// Qt's `header_right_padding`: the minimize button's room from the
/// node's right edge (and its output ports).
const HEADER_RIGHT_PADDING: f32 = 15.0;
/// Qt's `header_slider_minimize_spacing` and `header_title_slider_spacing`
/// (both `header_item_spacing`).
const HEADER_ITEM_SPACING: f32 = 10.0;
/// Qt's `PORT_LABEL_GAP`: the room kept between an input's label and an
/// output's on one row, as the canvas measures it for a node's width.
const PORT_LABEL_GAP: f32 = weave_view::geometry::PORT_LABEL_GAP as f32;
/// How far a group's second outline lies inside its first (world units).
const GROUP_OUTLINE_GAP: f32 = weave_view::geometry::GROUP_OUTLINE_GAP as f32;
/// V6's `DiamondButton`: a square with corners rounded by a quarter of a
/// side, turned by 45 degrees, its tips (rounding and all) at the box's
/// edges: side = 50 / (1/sqrt 2 - 0.25 (sqrt 2 - 1)).
const DIAMOND_SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 100 100'><rect x='8.58' y='8.58' width='82.84' height='82.84' rx='20.71' fill='currentColor' transform='rotate(45 50 50)'/></svg>";
/// Qt's animation lengths: the state slider's and minimizing.
const SLIDER_SECS: f64 = 0.075;
const MINIMIZE_SECS: f64 = 0.05;
/// The schema's shadow and glow: the shadow's solid core alpha (30) and
/// its soft edge (four alpha-5 layers, faint: Qt clips them to outside);
/// the selection glow `sel_glow_offset` past the frame (six alpha-20
/// layers, 0.39 on its path) and the hover glow `hover_glow_offset` out
/// (three alpha-25 layers, 0.27), as a Gaussian's peak.
const SHADOW_CORE_ALPHA: u8 = 30;
const SHADOW_SOFT_ALPHA: u8 = 20;
const SEL_GLOW_OFFSET: f64 = 1.0;
const SEL_GLOW_ALPHA: u8 = 118;
const HOVER_GLOW_OFFSET: f64 = 3.0;
const HOVER_GLOW_ALPHA: u8 = 82;
/// Shown for a node's state on its header slider (`state_visuals`).
const STATES: [(&str, Rgba); 3] = [
    ("NORMAL", [100, 220, 100, 255]),
    ("PASSTHROUGH", [255, 180, 50, 255]),
    ("DISABLED", [220, 60, 60, 255]),
];

/// The sizes a window lays nodes out with under *theme*: Qt's, their
/// rows grown with the central *font_scale* so the text they hold fits.
pub fn metrics_for(theme: &NodeTheme, font_scale: f32) -> Metrics {
    let k = f64::from(font_scale.max(0.1));
    Metrics {
        node_width: 200.0,
        header: HEADER.max(theme.geometry.header_height) * k,
        port_row: if theme.neo { 28.0 } else { 26.0 } * k,
        body_padding: if theme.neo { 5.0 } else { 4.5 },
        port_radius: theme.geometry.port_radius,
        wire_slop: 5.0,
        field_row: FIELD_ROW * k,
        text_row: TEXT_ROW * k,
        text_line: TEXT_LINE * k,
        heading_row: HEADING_ROW * k,
        separator_row: SEPARATOR_ROW * k,
        tall_row: TALL_ROW * k,
        form_gap: FORM_TOP + FORM_BOTTOM,
        form_char: weave_view::form::CHAR_WIDTH * k,
        form_inset: FORM_INSET,
        spread_ports: false,
        grip: weave_view::Grip {
            radius: theme.geometry.resize_handle_radius,
            offset: theme.geometry.resize_handle_offset,
            extend: theme.geometry.resize_handle_extend,
            pad: theme.geometry.resize_handle_hover_width,
        },
    }
}

/// How far (pixels) a right press may move and still be a click.
const MENU_CLICK_SLOP: f64 = 4.0;

/// Under the error of a node that failed in the background: it does not
/// run again by itself.
const WAITING_NOTE: &str = "Waiting for an edit — Run Node to retry";

/// The key context the canvas's bindings live in.
pub const KEY_CONTEXT: &str = "WeaveCanvas";

/// Each GPUI action type with its `weave_view::actions` id: the keymap
/// binds the id's default keys to the type, and the window runs the id.
macro_rules! canvas_actions {
    ($m:ident) => {
        $m! {
            Undo => UNDO,
            Redo => REDO,
            Copy => COPY,
            Paste => PASTE,
            Duplicate => DUPLICATE,
            Delete => DELETE,
            SelectAll => SELECT_ALL,
            InvertSelection => INVERT_SELECTION,
            Group => GROUP,
            Ungroup => UNGROUP,
            Evaluate => EVALUATE,
            RunSelection => RUN,
            Fit => FIT,
            ResetZoom => RESET_ZOOM,
            Arrange => ARRANGE,
            ToggleWireStyle => WIRE_STYLE,
            Cancel => CANCEL,
            Focus => FOCUS,
            CycleGrid => GRID_TYPE,
            ToggleGridSnap => GRID_SNAP,
            ToggleAlign => ALIGN,
            Layout1 => LAYOUT_1,
            Layout2 => LAYOUT_2,
            Layout3 => LAYOUT_3,
            Layout4 => LAYOUT_4,
            Layout5 => LAYOUT_5,
            Layout6 => LAYOUT_6,
            Layout7 => LAYOUT_7,
            Layout8 => LAYOUT_8,
            Layout9 => LAYOUT_9,
        }
    };
}

/// The canvas's GPUI actions (`weave_canvas::Undo`, ...).
pub mod canvas_action {
    macro_rules! declare {
        ($($t:ident => $id:ident,)*) => { gpui_kit::actions!(weave_canvas, [$($t),*]); };
    }
    canvas_actions!(declare);
}

/// A key binding in a context, resolving `secondary-` for the running OS.
///
/// gpui-kit 1.0's `KeyBinding::new` parses without an OS and rejects the
/// `secondary-` alias; `KeyBinding::load` resolves it (Cmd on macOS, Ctrl on
/// Windows/Linux), which is what the action tables and Qt menus spell.
pub(crate) fn key_binding(
    cx: &gpui_kit::App,
    key: &str,
    action: impl gpui_kit::Action,
    context: &str,
) -> gpui_kit::KeyBinding {
    let context =
        std::rc::Rc::new(gpui_kit::KeyBindingContextPredicate::parse(context).expect("a valid key context"));
    gpui_kit::KeyBinding::load(key, Box::new(action), Some(context), false, None, cx)
        .unwrap_or_else(|error| panic!("invalid key binding {key:?}: {error}"))
}

/// Bind every canvas command's default keys (`weave_view::actions`) in
/// [`KEY_CONTEXT`].
pub fn bind_keys(cx: &mut gpui_kit::App) {
    let mut bindings = Vec::new();
    macro_rules! bind {
        ($($t:ident => $id:ident,)*) => {$(
            for key in actions::action(actions::$id).map_or(&[][..], |a| a.keys) {
                bindings.push(crate::key_binding(cx, key, canvas_action::$t, KEY_CONTEXT));
            }
        )*};
    }
    canvas_actions!(bind);
    cx.bind_keys(bindings);
    menu::bind_menu_keys(cx);
    title::bind_title_keys(cx);
    file::bind_file_keys(cx);
    group_dialog::bind_group_dialog_keys(cx);
    option_dialog::bind_option_dialog_keys(cx);
    plugin_dialog::bind_plugin_dialog_keys(cx);
    inspector_pane::bind_point_keys(cx);
}

fn hsla(c: Rgba) -> Hsla {
    lace_gpui::skin::hsla(c)
}

/// Lace's `QPushButton` labelled *label*, with the icon Weave has for it;
/// a one-character label (an arrow) keeps to its own width. The caller
/// has the Lace style installed (`ensure_lace`).
pub(crate) fn lace_button(id: impl Into<SharedString>, label: &str) -> PushButton {
    lace_button_with(id, label, ButtonIcon::of_label(label))
}

/// [`lace_button`] with *icon*, whatever its label's is.
pub(crate) fn lace_button_with(
    id: impl Into<SharedString>,
    label: &str,
    icon: Option<ButtonIcon>,
) -> PushButton {
    let button = PushButton::new(ElementId::Name(id.into()), label.to_string());
    let button = if label.chars().count() == 1 { button.min_width(0.0) } else { button };
    match icon {
        Some(icon) => button.icon(move |ink| icon.draw(ink)),
        None => button,
    }
}

/// The shade behind a dialog, which it centres. While it is up the window
/// under it gets no pointer: no wheel, click, drag or hover.
pub(crate) fn dialog_backdrop() -> gpui_kit::Div {
    div()
        .absolute()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui_kit::hsla(0.0, 0.0, 0.0, 0.35))
        .occlude()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
}

/// [`lace_button_with`] in a node, at scale *k* (zoom times font size): the icon
/// and the label are drawn together, scaled, as the button's face, centred
/// on the box Lace gives the icon, whatever its size.
pub(crate) fn node_button(
    id: impl Into<SharedString>,
    label: &str,
    icon: Option<ButtonIcon>,
    k: f32,
) -> PushButton {
    let Some(icon) = icon else { return lace_button_with(id, label, None) };
    let label = SharedString::from(label.to_string());
    PushButton::new(ElementId::Name(id.into()), "").min_width(0.0).icon(move |ink| {
        // Wide enough for any label: the button clips it.
        let (w, h) = (NODE_FACE_W * k, 24.0 * k);
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .absolute()
                    .left(gpui_kit::relative(0.5))
                    .top(gpui_kit::relative(0.5))
                    .ml(px(-w / 2.0))
                    .mt(px(-h / 2.0))
                    .w(px(w))
                    .h(px(h))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0 * k))
                    .whitespace_nowrap()
                    .child(icon.draw(ink))
                    .child(label.clone()),
            )
            .into_any_element()
    })
}

/// The side of a button's icon at scale 1, px (Lace's own).
pub(crate) const BUTTON_ICON: f32 = 14.0;
/// The width a node button's icon and label are centred in, at scale 1.
const NODE_FACE_W: f32 = 1200.0;

/// Qt's RoundCap/RoundJoin pen for a stroke *width* wide.
fn round_stroke(width: f32) -> PathBuilder {
    PathBuilder::stroke(px(width)).with_style(PathStyle::Stroke(StrokeOptions {
        line_width: width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..StrokeOptions::default()
    }))
}

/// The extensions a window opens with: none compiled in. Agent surfaces
/// come from loaded plugin sets ([`register_agent_ui`]); no Silk crate is
/// linked, and an unknown control kind keeps its opaque fallback.
pub fn default_extensions() -> weave_gpui_ext::ExtensionRegistry {
    weave_gpui_ext::ExtensionRegistry::new()
}

/// Weave's native agent surfaces (`weave-agent-ui`) for every loaded set
/// that declares them, from a `plugins.list` answer: each declared dock
/// surface and agent body bound to the set's RPC namespace, unknown surfaces
/// as named fallback docks. Returns the load-report lines (refused bindings,
/// fallbacks), which the shell prints; nothing falls back silently.
///
/// The host's own report (`plugins.load`) agrees once the session was told
/// [`native_agent_surfaces`] (`set_native_ui`, before the load): only an
/// unknown surface is reported as a fallback (WL328) there too.
pub fn register_agent_ui(
    registry: &mut weave_gpui_ext::ExtensionRegistry,
    plugins_list: &serde_json::Value,
) -> Vec<String> {
    weave_agent_ui::register_from_plugins_list(registry, plugins_list)
}

/// Tell every loaded set that draws a native `decisions` surface that this
/// Weave can show a typed answer, before any panel is opened: a plugin that
/// asks a question early should not wait for someone to open Decisions.
/// Each call runs on its own background thread through the client's
/// `plugin_rpc`, and its answer is ignored, so a plugin that starts slowly or
/// never answers never delays the window. Returns the namespaces it told.
pub fn announce_agent_ui(client: &mut dyn Client, plugins_list: &serde_json::Value) -> Vec<String> {
    let mut told = Vec::new();
    for namespace in weave_agent_ui::typed_answer_namespaces(plugins_list) {
        let Some(rpc) = client.plugin_rpc(&namespace) else {
            continue;
        };
        let method = format!("{namespace}.decision.list");
        let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let spawned =
            std::thread::Builder::new().name(format!("announce-agent-ui-{namespace}")).spawn(move || {
                let _ = rpc(&method, json!({"typed_answers": true}), &cancelled);
            });
        if spawned.is_ok() {
            told.push(namespace);
        }
    }
    told
}

/// The `weave-agent-ui/1` surfaces [`register_agent_ui`] draws natively, by
/// wire name: what a shell tells its session's plugin host before loading
/// sets, so those surfaces are not WL328 fallbacks in the host's report.
pub fn native_agent_surfaces() -> Vec<String> {
    weave_agent_ui::native_surface_names()
}

/// A Weave window: canvas, inspector.
pub struct WeaveWindow {
    pub canvas: CanvasView<SharedClient>,
    /// The canvas pane: where it was laid out, what the pointer is over, the
    /// animations its frames ease, the title being renamed in place, and
    /// whether to centre the graph once laid out.
    pub cards: CanvasPane,
    /// The last refusal or failure, shown as a note over the window.
    pub status: Option<String>,
    /// The last gesture's outcome (tests read it).
    pub last_outcome: Option<Outcome>,
    /// The menus ([`MenuController`]): the open one (a right-click's, or the
    /// catalog a wire let go over nothing opens), its own input and focus,
    /// and the right-click state.
    pub menus: MenuController,
    pub renders: usize,
    /// How the canvas and the chrome are drawn: the node theme, the font and
    /// its scale, and the themes loaded from files.
    pub style: Style,
    /// The inline editors: text inputs, code, multi-line text, Markdown.
    pub edits: EditBuffer,
    /// The node panels ([`InspectorPanel`]): their tree and table views, the
    /// layouts dialog.
    pub inspector: InspectorPanel,
    /// What ties this view to the window it draws in: the focus, the window
    /// and its close observer, the subscriptions.
    pub(crate) host: WindowHost,
    /// The minimap in its corner, and the settings file it is kept in.
    pub minimap: map::Minimap,
    /// The node panels and the session layouts.
    pub panels: weave_view::panels::Panels,
    /// The dock ([`DockHost`]): the canvas, the panels' views, Lace's skin and
    /// sidebars on it, the extension docks that are open, and an arrangement
    /// waiting for a window.
    pub docks: DockHost,
    /// Registered GPUI extensions (custom controls, node bodies, dock panels).
    pub(crate) extensions: weave_gpui_ext::ExtensionRegistry,
    /// The Configure Group dialog, while it is open (tests read it).
    pub group_dialog: Option<Entity<group_dialog::GroupDialog>>,
    /// The settings of a tick list's entry, while they are open.
    pub option_dialog: Option<Entity<option_dialog::OptionDialog>>,
    /// The Plugins dialog, while it is open.
    pub plugin_dialog: Option<Entity<plugin_dialog::PluginDialog>>,
    /// How many installed plugins wait for a person's OK: a note says so.
    pub plugins_waiting: usize,
    /// §17.3: an agent's restart request and what a person answered.
    pub(crate) relaunch: Relaunch,
    /// The session file: where it is, Recent Files, the title shown.
    pub file: file::SessionFile,
    /// M7.2: the compiled app this window is, when `--target app` opened it:
    /// its title and the surfaces its dock is built from. `None` is Weave's
    /// own editor window, canvas and all.
    pub(crate) app: Option<app_shell::AppShellConfig>,
}

/// How a window draws: the node theme, the font and its scale, panel accents,
/// and the themes loaded from files (all kept in the settings).
pub struct Style {
    /// The node theme the canvas is drawn in.
    pub theme: NodeTheme,
    /// The node font (`NODE_FONTS`), once a theme is applied.
    pub font: Option<SharedString>,
    /// Themes loaded from files, and the files (kept in the settings).
    pub file_themes: Vec<NodeTheme>,
    pub theme_files: Vec<std::path::PathBuf>,
    /// The theme the settings file last kept.
    pub saved_theme: Option<String>,
    /// The central font scale (the Styles menu's Font Size), kept in the
    /// settings; [`WeaveWindow::set_font_scale`] applies it.
    pub font_scale: f32,
    /// Panels draw a node's widgets in its header colour (V6's node
    /// palette), as the canvas does; off by default, kept in the settings.
    pub panel_accent: bool,
    /// Lace's modern look (brighter accents, soft depth on its controls), on
    /// any theme; off by default, kept in the settings.
    pub modern_look: bool,
}

impl Style {
    fn new(theme: NodeTheme) -> Self {
        Style {
            theme,
            font: None,
            file_themes: Vec::new(),
            theme_files: Vec::new(),
            saved_theme: None,
            font_scale: 1.0,
            panel_accent: false,
            modern_look: false,
        }
    }

    /// Run style command *command* on the style it changes: the theme in use,
    /// the themes loaded from files, the panel accents, the grid and the wire
    /// style. What only the window can do with it -- skin the chrome from the
    /// theme, install a font scale, ask for a theme file, keep the settings --
    /// comes back as a [`StyleEffect`] (`N16`), as a canvas handler's own
    /// answers do ([`CanvasEffects`]).
    pub(crate) fn apply_command(
        &mut self,
        canvas: &mut CanvasView<SharedClient>,
        command: &menu::StyleCommand,
    ) -> StyleEffect {
        use menu::StyleCommand as C;
        match command {
            C::Theme(name) => {
                StyleEffect { theme: Some(name.clone()), save_settings: true, ..StyleEffect::PLAIN }
            }
            C::LoadThemeAsking => StyleEffect { ask_for_theme_file: true, ..StyleEffect::PLAIN },
            // See [`theme_file`]: draw in it and keep it for later sessions;
            // `false`, and why in the status line, if it would not load.
            C::LoadThemeFile(path) => match theme_file::load(path) {
                Ok(theme) => {
                    let name = theme.name.clone();
                    self.file_themes.retain(|t| t.name != name);
                    self.file_themes.push(theme);
                    if !self.theme_files.iter().any(|p| p == path) {
                        self.theme_files.push(path.clone());
                    }
                    StyleEffect { theme: Some(name), save_settings: true, ..StyleEffect::PLAIN }
                }
                Err(e) => StyleEffect { status: Some(e), ran: false, ..StyleEffect::PLAIN },
            },
            C::Grid(g) => {
                canvas.grid_type = *g;
                StyleEffect { save_settings: true, ..StyleEffect::PLAIN }
            }
            C::PanelAccent => {
                self.panel_accent = !self.panel_accent;
                StyleEffect { save_settings: true, ..StyleEffect::PLAIN }
            }
            C::ModernLook => {
                self.modern_look = !self.modern_look;
                // The theme again: installing it is what applies the look.
                StyleEffect {
                    theme: Some(self.theme.name.clone()),
                    save_settings: true,
                    ..StyleEffect::PLAIN
                }
            }
            C::Wires(wires) => {
                canvas.set_wire_style(*wires);
                StyleEffect { save_settings: true, ..StyleEffect::PLAIN }
            }
            C::FontScale(scale) => StyleEffect { font_scale: Some(*scale), ..StyleEffect::PLAIN },
            C::NextPalette => {
                let names = theme::BASIC_NAMES;
                let i = names.iter().position(|n| *n == self.theme.lace).map_or(0, |i| (i + 1) % names.len());
                let name = if self.theme.neo { format!("{}_neo", names[i]) } else { names[i].to_string() };
                StyleEffect { theme: Some(name), ..StyleEffect::PLAIN }
            }
        }
    }
}

/// What running a [`menu::StyleCommand`] asks of the window besides the style:
/// the theme to draw in, the font scale to install, whether the settings keep
/// the change, and the theme file to ask for. The style changes where the
/// command runs ([`Style::apply_command`]); the rest is the window's.
#[derive(Clone, Debug)]
pub(crate) struct StyleEffect {
    /// Draw in this theme once the style holds it: the kit's chrome, the
    /// canvas's metrics and the dock's skin follow it.
    pub(crate) theme: Option<String>,
    /// Draw at this central font scale.
    pub(crate) font_scale: Option<f32>,
    /// Keep what the command changed in the settings file (the grid, the wire
    /// style, the panel accents, the theme's name).
    pub(crate) save_settings: bool,
    /// Ask for a theme file, and draw in it once it loads.
    pub(crate) ask_for_theme_file: bool,
    /// Why a theme file would not load: the status line's.
    pub(crate) status: Option<String>,
    /// Whether the command ran at all (`false` for a theme file that would not
    /// load).
    pub(crate) ran: bool,
}

impl StyleEffect {
    /// It ran, and nothing but the style changed.
    const PLAIN: StyleEffect = StyleEffect {
        theme: None,
        font_scale: None,
        save_settings: false,
        ask_for_theme_file: false,
        status: None,
        ran: true,
    };
}

/// What ties a window's view to the window it draws in.
#[derive(Default)]
pub(crate) struct WindowHost {
    pub(crate) subscriptions: Vec<Subscription>,
    /// The canvas's focus: its key bindings act while it holds it.
    pub(crate) focus: Option<gpui_kit::FocusHandle>,
    /// The window this view draws in, kept from its first frame: the extensions'
    /// per-window caches are keyed by it ([`WeaveWindow::observe_window_close`]).
    pub(crate) window_id: Option<gpui_kit::WindowId>,
    /// That window's handle, kept from the same frame: a flush point or a
    /// title change reached from a handler without a `&mut Window` of its own
    /// (a poll, an edit) reads the keyboard and writes the title through it.
    pub(crate) window: Option<gpui_kit::AnyWindowHandle>,
    /// The app's window-closed observer, while this view is waiting for one.
    pub(crate) window_closed: Option<Subscription>,
    /// Whether the window's cached extension views were released already: the
    /// close event and a later release are one cleanup, never two.
    pub(crate) pruned: Rc<Cell<bool>>,
    /// The last extension control call's refusal, for the status note: written by
    /// the host from inside a render, read by [`WeaveWindow::poll_canvas`].
    pub(crate) ext_notice: Rc<std::cell::RefCell<Option<String>>>,
}

/// §17.3: why an agent asked for a restart (`app.request_relaunch`), shown as a
/// banner until a person answers it, and what the banner's Restart recorded.
/// Weave never restarts by itself (D79): a launcher watches the intent.
#[derive(Default)]
pub(crate) struct Relaunch {
    pub(crate) banner: Option<String>,
    pub(crate) intent: Option<String>,
}

/// Tell every extension that the window *window_id* closed, once.
///
/// A window is cleaned up by whichever comes first: GPUI's window-closed
/// observers (a live window, and a `TestAppContext` window removed with
/// `Window::remove_window`), or the release of the view itself
/// ([`Drop`] for `WeaveWindow`, which an app torn down with windows still open
/// takes). Both are the same cleanup, so the flag makes them one.
fn prune_window_once(
    extensions: &weave_gpui_ext::ExtensionRegistry,
    pruned: &Cell<bool>,
    window_id: gpui_kit::WindowId,
) {
    if !pruned.replace(true) {
        extensions.notify_window_closed(window_id);
    }
}

impl Drop for WeaveWindow {
    fn drop(&mut self) {
        // The view is going without a close event — the app is being torn down,
        // or a host released it after the window had gone. Its cached extension
        // views go with it rather than outliving it in the thread-locals.
        if let Some(window_id) = self.host.window_id.take() {
            prune_window_once(&self.extensions, &self.host.pruned, window_id);
        }
    }
}

fn sel(s: String) -> impl FnOnce() -> String {
    move || s
}

fn mods(m: &gpui_kit::Modifiers) -> Modifiers {
    Modifiers { shift: m.shift, control: m.control || m.platform }
}

/// The window's control client, shared with the extension host.
///
/// An extension draws **inside** the window's own render, while `WeaveWindow` is
/// leased (`ExtPanel::render` calls back into it): a `call_control` from there
/// cannot touch the window entity, so the host asks the document through this
/// handle instead and leaves following it to the next [`WeaveWindow::poll_canvas`] (a
/// live window's 25 ms frame) or the caller's own sync.
#[derive(Clone)]
pub struct SharedClient {
    client: Rc<std::cell::RefCell<Box<dyn Client>>>,
}

impl SharedClient {
    /// *client*, shared with the host of the window that draws from it.
    pub fn new(client: Box<dyn Client>) -> Self {
        SharedClient { client: Rc::new(std::cell::RefCell::new(client)) }
    }

    /// The handle itself, for a host.
    pub fn shared(&self) -> Rc<std::cell::RefCell<Box<dyn Client>>> {
        self.client.clone()
    }

    /// One control call: the trait's, named again here so a file that draws the
    /// window need not import `weave_view::Client` to ask the document.
    pub fn call(&mut self, method: &str, params: J) -> Result<J, weave_view::ViewError> {
        self.client.borrow_mut().call(method, params)
    }

    /// The events a client pushed, as the trait reports them.
    pub fn pushed(&mut self) -> Vec<J> {
        self.client.borrow_mut().pushed()
    }
}

impl Client for SharedClient {
    fn call(&mut self, method: &str, params: J) -> Result<J, weave_view::ViewError> {
        self.client.borrow_mut().call(method, params)
    }

    fn pushed(&mut self) -> Vec<J> {
        self.client.borrow_mut().pushed()
    }

    fn needs_resync(&mut self) -> bool {
        self.client.borrow_mut().needs_resync()
    }

    fn plugins_overview(&mut self) -> Result<J, weave_view::ViewError> {
        self.client.borrow_mut().plugins_overview()
    }

    fn plugins_load_set(&mut self, set: &str, allow: bool) -> Result<J, weave_view::ViewError> {
        self.client.borrow_mut().plugins_load_set(set, allow)
    }

    fn plugins_installer(&mut self, id: &str) -> Result<weave_view::InstallJob, weave_view::ViewError> {
        self.client.borrow_mut().plugins_installer(id)
    }
}

struct WeaveHost {
    window: gpui_kit::WeakEntity<WeaveWindow>,
    /// The window's client: control calls do not need the window entity (see
    /// [`SharedClient`]).
    client: Rc<std::cell::RefCell<Box<dyn Client>>>,
    /// The last control call's refusal, for the status note: the window itself
    /// cannot be written from inside its own render.
    notice: Rc<std::cell::RefCell<Option<String>>>,
}

impl weave_gpui_ext::ExtensionHost for WeaveHost {
    fn set_param(&self, uid: &str, name: &str, value: J, cx: &mut App) {
        let _ = self.window.update(cx, |w, cx| {
            let r = w.canvas.set_param(uid, name, value);
            report(&mut w.status, r);
            cx.notify();
        });
    }

    fn press_action(&self, uid: &str, name: &str, cx: &mut App) {
        let (uid, name) = (uid.to_string(), name.to_string());
        let _ = self.window.update(cx, |w, cx| {
            w.inspector_command(inspector_pane::InspectorCommand::Press { uid, name }, cx);
        });
    }

    /// One control call, answered by the shared client: safe from inside a
    /// render, where the window entity is leased.
    fn call_control(&self, method: &str, params: J, _cx: &mut App) -> Result<J, weave_view::ViewError> {
        let r = self.client.borrow_mut().call(method, params);
        let refused = r.as_ref().err().map(std::string::ToString::to_string);
        *self.notice.borrow_mut() = refused;
        r
    }

    fn plugin_rpc(&self, prefix: &str) -> Option<weave_view::AsyncRpc> {
        self.client.borrow().plugin_rpc(prefix)
    }

    fn set_status(&self, message: Option<String>, cx: &mut App) {
        let _ = self.window.update(cx, |w, cx| {
            w.status = message;
            cx.notify();
        });
    }
}

/// Measure extension bodies and controls for *canvas*, in the world units its
/// metrics are in: a renderer's preferred sizes are logical pixels at font
/// scale 1, as the node row constants are, so each is scaled by *font_scale*.
///
/// It reads the registry and the style's font scale and nothing else, so it is
/// a function over those, not a method of the window (`N16`).
fn install_measures(
    canvas: &mut CanvasView<SharedClient>,
    extensions: &weave_gpui_ext::ExtensionRegistry,
    font_scale: f32,
) {
    let fs = f64::from(font_scale.max(0.1));
    let reg = extensions.clone();
    canvas.set_body_measure(Some(std::sync::Arc::new(move |node| {
        let body = reg.body_for(node)?;
        // Enforce a positive floor when a BodyRenderer keeps the default
        // `preferred_height() == 0.0` so `node-body:{uid}` remains enclosed
        // inside `NodeBox.rect`.
        let h = body.preferred_height(node);
        let h = if h > 0.0 { h } else { FIELD_ROW * 2.0 };
        Some(weave_view::BodyExtent {
            height: h * fs,
            width: body.preferred_width(node) * fs,
            full: body.placement() == weave_gpui_ext::BodyPlacement::Full,
        })
    })));
    let reg = extensions.clone();
    canvas.set_control_measure(Some(std::sync::Arc::new(move |f: &Field| {
        let control = reg.control_arc(&f.kind)?;
        let (height, width) = (control.preferred_height(f) * fs, control.preferred_width(f) * fs);
        Some((control.row_size(f), height, width))
    })));
}

/// Show *r* in the status line *status*: the refusal or failure in it, or the
/// value when there is one.
///
/// A handler that can reach a status line borrows it on its own, so this is a
/// function over the line and not a method of the window (`N16`).
pub(crate) fn report<T>(status: &mut Option<String>, r: Result<T, weave_view::ViewError>) -> Option<T> {
    match r {
        Ok(v) => {
            *status = None;
            Some(v)
        }
        Err(e) => {
            *status = Some(e.to_string());
            None
        }
    }
}

impl WeaveWindow {
    pub fn new(mut canvas: CanvasView<SharedClient>) -> Self {
        let theme = NodeTheme::by_name(DEFAULT_THEME).expect("a basic theme");
        canvas.set_metrics(metrics_for(&theme, 1.0));
        // Dropped nodes land on the grid, as Qt's `snapping_enabled`.
        canvas.grid_snap = true;
        WeaveWindow {
            canvas,
            cards: CanvasPane {
                area: Rc::new(Cell::new(Bounds::default())),
                wheel_rest: 0.0,
                open_size: None,
                hovered: None,
                grip_hovered: None,
                gutter_hovered: None,
                slides: HashMap::new(),
                folds: HashMap::new(),
                pulses: HashMap::new(),
                pulse: pulse::Waveform::Orbital,
                center_on_open: false,
                title_edit: None,
            },
            status: None,
            last_outcome: None,
            menus: MenuController::default(),
            renders: 0,
            style: Style::new(theme),
            edits: EditBuffer::default(),
            inspector: InspectorPanel::default(),
            host: WindowHost::default(),
            minimap: map::Minimap::default(),
            panels: weave_view::panels::Panels::with_inspector(),
            docks: DockHost::default(),
            extensions: weave_gpui_ext::ExtensionRegistry::new(),
            group_dialog: None,
            option_dialog: None,
            plugin_dialog: None,
            plugins_waiting: 0,
            relaunch: Relaunch::default(),
            file: file::SessionFile::default(),
            app: None,
        }
    }

    /// Open what *client* serves.
    /// A window over *client* (in process, or over the wire).
    pub fn open(client: Box<dyn Client>) -> Result<Self, weave_view::ViewError> {
        Ok(Self::new(CanvasView::open(SharedClient::new(client))?))
    }

    pub fn with_extensions(mut self, extensions: weave_gpui_ext::ExtensionRegistry) -> Self {
        self.set_extensions(extensions);
        self
    }

    pub fn set_extensions(&mut self, extensions: weave_gpui_ext::ExtensionRegistry) {
        let mut open = BTreeMap::new();
        let show_docks = self.app.as_ref().is_none_or(|app| app.show_ext_docks);
        for ext in extensions.dock_extensions() {
            let id = ext.id().to_string();
            let was = self.docks.ext_open.get(&id).copied().unwrap_or_else(|| ext.default_open());
            // A compiled app with no extension docks shows none of them,
            // whatever its registry opens by default.
            open.insert(id, was && show_docks);
        }
        self.docks.ext_open = open;
        self.extensions = extensions;
        // The window-close hook is the registry's: a new registry means a new
        // hook, so the next frame registers again (`observe_window_close`).
        self.host.window_closed = None;
        install_measures(&mut self.canvas, &self.extensions, self.style.font_scale);
    }

    /// Everything that needs a window, done once: the close this view has to
    /// hear about, the window it draws in (`observe_window_close`), and the
    /// window's title.
    ///
    /// `render` runs this while `window_closed` is `None` and never again, so
    /// it is one lazy one-shot rather than per-frame work (`09` §A9-3): no
    /// frame after the first commits an edit or writes the title. A view that
    /// has not drawn yet has no window at all, which is why these live here
    /// and not in the constructor.
    fn first_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.observe_window_close(window, cx);
        // Questions are asked in the window, in its theme.
        inspector_pane::ensure_lace(&self.style.theme, cx);
        lace_widgets::dialogs::init(cx);
        if self.app.is_some() {
            // A compiled app has no saved dock arrangement to apply: its
            // mirrored panels are its whole centre, which `place_app`
            // builds from them.
            self.docks.pending_layout = None;
            self.show_app_title(window);
            return;
        }
        // A session file read before this window had one (`main.rs`) has a
        // dock arrangement waiting: this is the window it waits for.
        if let Some(dock) = self.docks.pending_layout.take() {
            let this = cx.entity();
            self.docks.apply_dock_layout_in(&mut dock_parts!(self), &this, dock, window, cx);
        }
        // The window's title, once: every later change goes through
        // `refresh_title`, from the handler that made it.
        self.file.show_title(window, self.unsaved());
        // The dock's first arrangement: the panel state the graph decides,
        // then the panels it holds, placed in the window that now exists.
        // After this one-shot, every arrangement is a handler's
        // (`apply_pending_layout`), and a frame only places what they left
        // (`DockHost::place`, W4.2).
        DockHost::retain_panel_nodes(&self.canvas, &mut self.panels);
        let this = cx.entity();
        self.docks.place(&mut dock_parts!(self), &this, window, cx);
    }

    /// Keep the window this view draws in, and hear when it closes.
    ///
    /// An extension caches what it builds per window — `weave-agent-ui` keeps an `Entity`
    /// per body, control and dock, each with the host session behind it — so a
    /// window that closes has to say so, or a shell that opens and closes
    /// documents keeps every closed window's views and sessions until the
    /// process exits. The registry's window-close hooks are extension-agnostic
    /// (`weave_gpui_ext::ExtensionRegistry::register_window_closed`);
    /// `weave-agent-ui` registers its `prune_window` with them.
    ///
    /// GPUI runs `App::on_window_closed` observers on this thread, once, after
    /// the window is gone from the app and never inside a frame — in a live
    /// window (`main.rs`) and in a `TestAppContext` alike.
    ///
    /// This is the view's **one** lazy one-shot, and it registers everything
    /// that needs a window: `render` calls it while `window_closed` is `None`
    /// and never again (`09` §A9-3). A close is also a flush point: what an
    /// editor still holds leaves for the server before the window's views are
    /// released (`09` §A5.2 — zero lost edits).
    fn observe_window_close(&mut self, window: &Window, cx: &mut Context<Self>) {
        let window_id = window.window_handle().window_id();
        self.host.window_id = Some(window_id);
        self.host.window = Some(window.window_handle());
        let extensions = self.extensions.clone();
        let pruned = self.host.pruned.clone();
        let view = cx.weak_entity();
        self.host.window_closed = Some(cx.on_window_closed(move |cx, closed| {
            // This view hears every window's close; only its own is its own.
            if closed == window_id {
                // A close is a flush point: what an editor still holds goes
                // before the window's views are released.
                view.update(cx, |w, cx| w.flush_all_edits(cx)).ok();
                prune_window_once(&extensions, &pruned, closed);
            }
        }));
    }

    pub fn extensions(&self) -> &weave_gpui_ext::ExtensionRegistry {
        &self.extensions
    }

    /// The canvas area, in its own pixels.
    pub(crate) fn screen(&self) -> Rect {
        self.cards.screen()
    }

    /// One poll, in the window, as a live window runs it: the status note
    /// from the frame before (an extension's control call could not write it
    /// from inside a render), the editors' flush (`09` §A5.2 -- a poll reads the
    /// graph, so what an editor still holds goes first), then the server, and
    /// what the canvas asks of the window in turn ([`CanvasEffects`]).
    pub fn poll_canvas(&mut self, cx: &mut Context<Self>) {
        if let Some(notice) = self.host.ext_notice.borrow_mut().take() {
            self.status = Some(notice);
        }
        self.flush_pending_edits(cx);
        let effects = CanvasController::new(self).poll(cx);
        self.apply_canvas_effects(effects, None, cx);
    }

    /// Follow the server in the window, after a command that read or replaced
    /// the graph: what the editors hold goes first (`09` §A5.2), then the
    /// canvas, then what it asks of the window.
    pub fn sync_canvas(&mut self, cx: &mut Context<Self>) {
        self.flush_pending_edits(cx);
        let effects = CanvasController::new(self).sync(cx);
        self.apply_canvas_effects(effects, None, cx);
    }

    /// Do what a canvas handler asked for and could not do itself
    /// ([`CanvasEffects`]): give the canvas the keyboard, commit what the
    /// editors hold, name the window, take the panels of nodes that have gone
    /// out of the dock, run a menu command, keep the settings, rename a node in
    /// place.
    ///
    /// *window* is the one the handler was dispatched in; a poll has none, and
    /// the effects a poll produces never need one.
    pub(crate) fn apply_canvas_effects(
        &mut self,
        effects: CanvasEffects,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        for effect in effects {
            match effect {
                CanvasEffect::Focus => {
                    if let Some(window) = window.as_mut() {
                        self.focus_canvas(window, cx);
                    }
                }
                // A press has the window it was dispatched in; a poll has only
                // the handle it was opened with.
                CanvasEffect::CommitHeldEdits => match window.as_mut() {
                    Some(window) => self.flush_pending_edits_in(window, cx),
                    None => self.flush_pending_edits(cx),
                },
                CanvasEffect::CommitAllEdits => self.flush_all_edits(cx),
                CanvasEffect::RefreshTitle => self.refresh_title(cx),
                CanvasEffect::RetainPanels => DockHost::retain_panel_nodes(&self.canvas, &mut self.panels),
                CanvasEffect::Menu(command) => {
                    if let Some(window) = window.as_mut() {
                        self.dispatch_menu_command(command, window, cx);
                        // The right press's form row is spent with the menu it
                        // asked for, as it was while the press was handled.
                        self.menus.right_field = None;
                        self.menus.right_chart = None;
                    }
                }
                CanvasEffect::Minimap(command) => self.minimap_command(command),
                // After the press: the window's own focus handling would take
                // the field's focus back.
                CanvasEffect::Rename(uid) => {
                    if let Some(window) = window.as_mut() {
                        cx.defer_in(window, move |this, window, cx| this.edit_title(&uid, window, cx));
                    }
                }
            }
        }
    }

    /// Do what a style command asked for and could not do itself
    /// ([`StyleEffect`], [`Style::apply_command`]): draw in the theme it named
    /// (the kit's chrome, the canvas's metrics and the dock's skin follow it),
    /// install the font scale, ask for the theme file, say why one would not
    /// load, and keep what the settings keep.
    pub(crate) fn apply_style_effect(
        &mut self,
        effect: StyleEffect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(scale) = effect.font_scale {
            self.set_font_scale(scale, cx);
        }
        // A theme the style holds is drawn in, and the settings keep it; a
        // name it has no theme for draws nothing, and keeps nothing either.
        let applied = match &effect.theme {
            Some(name) => self.set_theme(name, cx),
            None => true,
        };
        if effect.ask_for_theme_file {
            menu_run::load_theme_asking(window, cx);
        }
        if let Some(why) = effect.status {
            self.status = Some(why);
        }
        if applied && effect.save_settings {
            self.minimap_command(map::MapCommand::SaveSettings);
        }
    }

    /// Why an agent asked Weave to restart, while the banner is up (§17.3).
    pub fn relaunch_banner(&self) -> Option<&str> {
        self.relaunch.banner.as_deref()
    }

    /// What the banner's Restart recorded: the reason the agent gave, once a
    /// person said yes. `None` until then.
    pub fn relaunch_intent(&self) -> Option<&str> {
        self.relaunch.intent.as_deref()
    }

    /// The uids the canvas has selected, in order (a shell test's assertion).
    pub fn selected_uids(&self) -> Vec<String> {
        self.canvas.selection.iter().cloned().collect()
    }

    /// Run what the Configure Group dialog asks for ([`group_dialog`]): open
    /// it on a group, or apply, dissolve or close it. The dialog owns its own
    /// state; while it is open it holds the keyboard, and when it closes the
    /// canvas has it again.
    pub fn group_dialog_action(
        &mut self,
        action: group_dialog::GroupDialogAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use group_dialog::{GroupDialog, GroupDialogAction as A, GroupEdit, GroupSnapshot};
        let r = match action {
            A::Open(uid) => {
                let Some(group) = GroupSnapshot::of(&self.canvas, &uid) else { return };
                ensure_lace(&self.style.theme, cx);
                let dialog = cx.new(|cx| GroupDialog::new(group, window, cx));
                cx.subscribe_in(&dialog, window, |w, _, a: &A, window, cx| {
                    w.group_dialog_action(a.clone(), window, cx);
                })
                .detach();
                window.focus(&dialog.focus_handle(cx), cx);
                self.group_dialog = Some(dialog);
                cx.notify();
                return;
            }
            A::Apply(GroupEdit::Spec { spec, renames }) => {
                self.canvas.replace_group_and(spec, renames, "Configure group")
            }
            // A frame-only group: the renames, then its own change.
            A::Apply(GroupEdit::Frame { uid, renames, title, members }) => {
                self.canvas.replace_group_and(None, renames, "Rename members").and_then(|()| {
                    if title.is_some() || members.is_some() {
                        self.canvas.update_group(&uid, title.as_deref(), members.as_deref()).map(|_| ())
                    } else {
                        Ok(())
                    }
                })
            }
            A::Dissolve(uid) => self.canvas.remove_group(&uid).map(|_| ()),
            A::Close => {
                self.group_dialog = None;
                self.focus_canvas(window, cx);
                cx.notify();
                return;
            }
        };
        self.group_dialog = None;
        report(&mut self.status, r);
        self.focus_canvas(window, cx);
        cx.notify();
    }

    /// Run what the settings dialog of a tick list's entry asks for
    /// ([`option_dialog`]): open it on an entry, keep what was set, or close.
    pub fn option_dialog_action(
        &mut self,
        action: option_dialog::OptionDialogAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use option_dialog::{OptionDialog, OptionDialogAction as A};
        let store_of = |w: &Self, t: &option_dialog::OptionTarget| {
            w.canvas.form(&t.uid).and_then(|f| f.get(&t.store).cloned())
        };
        match action {
            A::Open(target) => {
                let Some(store) = store_of(self, &target) else { return };
                ensure_lace(&self.style.theme, cx);
                let dialog = cx.new(|cx| OptionDialog::new(target, &store.value, window, cx));
                cx.subscribe_in(&dialog, window, |w, _, a: &A, window, cx| {
                    w.option_dialog_action(a.clone(), window, cx);
                })
                .detach();
                window.focus(&dialog.focus_handle(cx), cx);
                self.option_dialog = Some(dialog);
                cx.notify();
                return;
            }
            A::Apply { target, values } => {
                // Over what is kept now, not what was when the dialog opened.
                if let Some(store) = store_of(self, &target) {
                    let key = weave_view::form::option_key(&target.item.value);
                    let value = option_dialog::with_settings(&store.value, &key, values);
                    if value != store.value {
                        self.edit_field(&target.uid, &store, value, cx);
                    }
                }
            }
            A::Close => {}
        }
        self.option_dialog = None;
        self.focus_canvas(window, cx);
        cx.notify();
    }

    /// Run what the inspector ([`inspector_pane`]) asks for: send an edit,
    /// press an action, pin a panel, remember a path; anything its own views
    /// reported goes back to it, and what that asks for in turn is run here
    /// too. The inspector never sees the window: it draws from a read-only
    /// view of it and reaches it only through this.
    pub fn inspector_command(&mut self, command: inspector_pane::InspectorCommand, cx: &mut Context<Self>) {
        use inspector_pane::InspectorCommand as C;
        let mut queue = std::collections::VecDeque::from([command]);
        while let Some(command) = queue.pop_front() {
            match command {
                C::SetParam { uid, field, value } => self.edit_field(&uid, &field, value, cx),
                C::Press { uid, name } => {
                    let r = self.canvas.press(&uid, &name);
                    report(&mut self.status, r);
                    let r = self.canvas.sync();
                    report(&mut self.status, r);
                }
                C::FocusNode(uid) => {
                    if self.canvas.graph.nodes.contains_key(&uid) {
                        self.canvas.selection = self.canvas.layout.whole_groups([uid.clone()]);
                        self.edits.retain_active_chart(&self.canvas.selection);
                        self.canvas.raise_selected(&uid);
                        let screen = self.cards.screen();
                        match self.canvas.layout.node(&uid).map(|b| b.rect) {
                            Some(rect) => self
                                .canvas
                                .center_on(Point::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0), screen),
                            None => self.canvas.focus_selection(screen),
                        }
                        self.canvas.generation += 1;
                    }
                }
                C::RememberPath { uid, name, path } if !path.trim().is_empty() => {
                    let r = self.canvas.remember_path(&uid, &name, &path);
                    report(&mut self.status, r);
                }
                C::RememberPath { .. } => {}
                C::TogglePin(key) => DockHost::toggle_pin(&self.canvas, &mut self.panels, &key, cx),
                C::BeginDrag { uid, commit } => {
                    let r = self.canvas.begin_drag(&uid, commit);
                    report(&mut self.status, r);
                }
                C::Slide { uid, field, value } if self.canvas.is_held() => {
                    let value = field.param_value(&field.widget_value(&field.param_value(&value)));
                    if self.canvas.is_dragging(&uid) {
                        let r = self.canvas.drag_to(field.name.as_deref().unwrap_or_default(), value);
                        report(&mut self.status, r);
                    }
                }
                C::Slide { uid, field, value } => self.edit_field(&uid, &field, value, cx),
                // Every component hears of every release: one with nothing
                // held is no news.
                C::EndDrag if !self.canvas.is_held() => return,
                C::EndDrag => {
                    let r = self.canvas.end_drag();
                    report(&mut self.status, r);
                }
                C::CancelDrag => {
                    let r = self.canvas.cancel_drag();
                    report(&mut self.status, r);
                }
                C::ViewState { uid, control, name, value } => {
                    self.canvas.set_view_state(&uid, &control, &name, value);
                }
                C::Choose { uid, choice } => {
                    let r = self.canvas.choose(&uid, &choice);
                    report(&mut self.status, r);
                }
                // The innermost one pressed comes first: a graph's point
                // before its row, a member before its group.
                C::FieldMenu { uid: node, name: field, place, without } => {
                    let press = menu::FieldPress { node, field, place, without };
                    self.menus.right_field.get_or_insert(press);
                }
                C::PanelMenu { shown, at } => {
                    self.menus.right_panel.get_or_insert(menu::PanelPress { shown, at });
                }
                other => {
                    let emit = inspector_pane::Emitter::of(cx);
                    queue.extend(self.inspector.handle(other, &self.canvas, &emit, cx));
                }
            }
        }
        cx.notify();
    }

    /// Run what a menu, a notice, the relaunch banner or a canvas key asks
    /// for ([`menu`]): the one way a [`MenuCommand`] reaches the window. What
    /// an editor still holds is committed first, once, whatever the command
    /// -- a menu entry reads or replaces the graph, so a pending edit must not
    /// be lost to it (`09` §A5.2); the menus themselves never flush. `false`
    /// for an unknown canvas command or a theme file that would not load.
    pub fn dispatch_menu_command(
        &mut self,
        command: MenuCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.flush_all_edits(cx);
        let done = menu_run::run(self, command, window, cx);
        self.edits.retain_active_chart(&self.canvas.selection);
        cx.notify();
        done
    }

    /// Give the canvas the keyboard (a click on it, a menu closed).
    pub fn focus_canvas(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.host.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        window.focus(&focus, cx);
    }

    /// Whether the keyboard is the canvas's, or that of something on it, as
    /// of the frame last drawn: what lights up its frame (tests read it).
    // The 76th function that can reach the whole window, one above the guide
    // value of `win_coupling.py`. To look at in a later clean-up: it needs
    // only `host.focus`.
    pub fn canvas_focused(&self, window: &Window, cx: &App) -> bool {
        self.host.focus.as_ref().is_some_and(|f| f.contains_focused(window, cx))
    }

    /// Draw every widget, menu and panel at central font scale *scale*
    /// (clamped to Lace's range), and keep it in the settings. The canvas's
    /// nodes draw their text at it too, times the zoom, their rows grown
    /// to fit.
    pub fn set_font_scale(&mut self, scale: f32, cx: &mut App) {
        let (lo, hi) = lace_widgets::FONT_SCALE_RANGE;
        let scale = scale.clamp(lo, hi);
        lace_widgets::set_font_scale(scale, cx);
        if self.style.font_scale != scale {
            self.style.font_scale = scale;
            self.canvas.set_metrics(metrics_for(&self.style.theme, scale));
            // Rows and bodies grow with it, so their measures do too.
            install_measures(&mut self.canvas, &self.extensions, self.style.font_scale);
            self.minimap_command(map::MapCommand::SaveSettings);
        }
    }

    /// Draw in theme *name* (`dark`, `dark_neo`, ...; see
    /// [`theme::theme_names`], and the files loaded): the canvas and the kit
    /// chrome, which `lace-gpui` skins from the same Lace palette. `false`
    /// for a name that is none of them.
    pub fn set_theme(&mut self, name: &str, cx: &mut App) -> bool {
        let file = self.style.file_themes.iter().find(|t| t.name == name).cloned();
        let Some(theme) = file.or_else(|| NodeTheme::by_name(name)) else { return false };
        lace_gpui::skin::set_modern_look(self.style.modern_look, cx);
        lace_gpui::skin::apply_spec(&theme.chrome, cx);
        lace_widgets::install(
            lace_widgets::LaceStyle::new(&theme.chrome, &lace_gpui::engine::build(&theme.chrome)),
            cx,
        );
        if self.style.font.is_none() {
            let installed = cx.text_system().all_font_names();
            self.style.font =
                NODE_FONTS.iter().find(|f| installed.iter().any(|n| n == *f)).map(|f| SharedString::from(*f));
        }
        self.canvas.set_metrics(metrics_for(&theme, self.style.font_scale));
        self.style.theme = theme;
        install_measures(&mut self.canvas, &self.extensions, self.style.font_scale);
        self.docks.restyle_dock(cx);
        true
    }

    /// Run what the minimap asks for ([`map`]): pan, snap, reset, fit, or
    /// keep the window's settings (its own, the grid, wires, theme, font
    /// scale and recent files) in, or read them from, the settings file.
    /// The caller redraws.
    pub fn minimap_command(&mut self, command: map::MapCommand) {
        use map::MapCommand as C;
        let screen = self.screen();
        match command {
            C::CenterOn(world) => self.canvas.center_on(world, screen),
            C::ResetZoom => self.canvas.reset_zoom(screen),
            C::Fit => self.canvas.fit(screen),
            C::ToggleSnap => {
                self.canvas.grid_snap = !self.canvas.grid_snap;
                self.minimap_command(C::SaveSettings);
            }
            C::ToggleAlign => {
                self.canvas.snap = !self.canvas.snap;
                self.minimap_command(C::SaveSettings);
            }
            C::SaveSettings => self.minimap.save_settings(json!({
                "grid_type": self.canvas.grid_type.name(),
                "grid_snap": self.canvas.grid_snap,
                "auto_align": self.canvas.snap,
                "wire_style": self.canvas.wire_style.name(),
                "theme": self.style.theme.name,
                "font_scale": self.style.font_scale,
                "panel_node_accent": self.style.panel_accent,
                "modern_look": self.style.modern_look,
                "theme_files": self.style.theme_files.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                "recent_files": self.file.recent_json(),
            })),
            C::UseSettings(path) => {
                let themes = path.with_file_name("themes");
                let saved = self.minimap.load_settings(path);
                if let Some(g) = saved["grid_type"].as_str().and_then(weave_view::grid::GridType::from_name) {
                    self.canvas.grid_type = g;
                }
                if let Some(on) = saved["grid_snap"].as_bool() {
                    self.canvas.grid_snap = on;
                }
                if let Some(on) = saved["auto_align"].as_bool() {
                    self.canvas.snap = on;
                }
                if let Some(w) = saved["wire_style"].as_str().and_then(weave_view::WireStyle::from_name) {
                    self.canvas.set_wire_style(w);
                }
                for file in map::settings_theme_files(&saved, &themes) {
                    match theme_file::load(&file) {
                        Ok(theme) => {
                            self.style.file_themes.retain(|t| t.name != theme.name);
                            self.style.file_themes.push(theme);
                            self.style.theme_files.push(file);
                        }
                        Err(e) => eprintln!("weave-gpui: theme file {e}"),
                    }
                }
                self.style.saved_theme = saved["theme"].as_str().map(String::from);
                if let Some(s) = saved["font_scale"].as_f64() {
                    self.style.font_scale = s as f32;
                }
                self.style.panel_accent = saved["panel_node_accent"].as_bool().unwrap_or(false);
                self.style.modern_look = saved["modern_look"].as_bool().unwrap_or(false);
                // Layouts live in the graph file (`file.rs`), as the Qt app
                // keeps them; a settings file from before keeps its `layouts`
                // unread.
                self.file.read_recent(&saved);
            }
        }
    }
}

/// The panels' right-click menus on the window's *root*: each press starts
/// afresh, and a click let go where a panel was pressed opens the menu of
/// what was there.
pub(crate) fn panel_menus(root: gpui_kit::Div, cx: &mut Context<WeaveWindow>) -> gpui_kit::Div {
    root.capture_any_mouse_down(cx.listener(|this, ev: &MouseDownEvent, _, cx| {
        // Clear pending inactive-chart presses before any chart or form row sees this press.
        this.edits.clear_pending_chart_activate();
        if ev.button == MouseButton::Right {
            this.menus.right_field = None;
            this.menus.right_chart = None;
            this.menus.right_panel = None;
        }
        if this.menus.menu().is_none() {
            let pos = [f32::from(ev.position.x), f32::from(ev.position.y)];
            if this.edits.chart_press_at(pos) {
                cx.notify();
            }
        }
    }))
    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
        if this.edits.has_active_chart_drag() {
            let pos = [f32::from(ev.position.x), f32::from(ev.position.y)];
            let pressed = ev.pressed_button.is_some();
            if this.edits.chart_drag_move(pos, pressed) {
                cx.notify();
            }
            if !pressed {
                let _ = this.edits.dragging_chart.take();
            }
        }
    }))
    .on_mouse_up(
        MouseButton::Left,
        cx.listener(|this, _, _, cx| {
            this.edits.clear_pending_chart_activate();
            if this.edits.has_active_chart_drag() && this.edits.chart_drag_finish() {
                cx.notify();
            }
        }),
    )
    .on_mouse_up(
        MouseButton::Middle,
        cx.listener(|this, _, _, cx| {
            if this.edits.has_active_chart_drag() && this.edits.chart_drag_finish() {
                cx.notify();
            }
        }),
    )
    .on_mouse_up_out(
        MouseButton::Left,
        cx.listener(|this, _, _, cx| {
            if this.edits.has_active_chart_drag() && this.edits.chart_drag_finish() {
                cx.notify();
            }
        }),
    )
    .on_mouse_up_out(
        MouseButton::Middle,
        cx.listener(|this, _, _, cx| {
            if this.edits.has_active_chart_drag() && this.edits.chart_drag_finish() {
                cx.notify();
            }
        }),
    )
    .on_key_down(cx.listener(|this, ev: &gpui_kit::KeyDownEvent, _, cx| {
        if this.menus.menu().is_none()
            && ev.keystroke.key == "escape"
            && this.edits.chart_escape(&this.canvas.selection)
        {
            cx.stop_propagation();
            cx.notify();
        }
    }))
    .on_mouse_up(
        MouseButton::Right,
        cx.listener(|this, ev: &MouseUpEvent, window, cx| {
            let Some(menu::PanelPress { shown, at }) = this.menus.right_panel.take() else { return };
            let (dx, dy) = (f64::from(ev.position.x) - at.x, f64::from(ev.position.y) - at.y);
            if dx.hypot(dy) < MENU_CLICK_SLOP {
                this.dispatch_menu_command(MenuCommand::PanelMenu { shown, at }, window, cx);
            }
            this.menus.right_field = None;
            this.menus.right_chart = None;
        }),
    )
}

impl Render for WeaveWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Telemetry only (the tests count frames); nothing the frame shows
        // depends on it.
        self.renders += 1;

        // The one lazy one-shot: the first frame is where this view learns the
        // window it draws in and names it (`first_frame`). No frame at all
        // commits an edit, writes the title or decides a dock change: the
        // handlers that change them do (W4.2).
        if self.host.window_closed.is_none() {
            self.first_frame(window, cx);
        }
        self.extensions.notify_graph_shown(
            window.window_handle().window_id(),
            &self.canvas.graph,
            &self.canvas.selection,
        );
        // M7.2: a compiled app is no editor. Its own frame -- the app bar and
        // the mirrored panels' dock, with no canvas in it -- replaces the
        // canvas's actions and the file commands below.
        if self.app.is_some() {
            return self.render_app(window, cx);
        }
        // The keymap: each canvas command's keys act while the canvas holds
        // the focus (not while a node's or a panel's input does).
        let focus = self.host.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        if window.focused(cx).is_none() {
            window.focus(&focus, cx);
        }
        // The dock's placement pass: gpui-kit places a panel as the frame that
        // draws it measures it, and settles an arrangement over several frames,
        // so this is the one piece of dock work left in a frame. It decides
        // nothing and changes no state -- every panel, layout and `silk.*` dock
        // is put there by a handler (`Panels`, `apply_layout`, `ext_open`),
        // and `DockHost::place` only places what those handlers already hold,
        // which over settled state is nothing at all (W4.2). Moving it into
        // the handlers is not possible while a placement needs the `&mut
        // Window` that handlers without one (`poll`, an edit, a client's call)
        // do not have; see `DockHost::place` (N7).
        let this = cx.entity();
        self.docks.place(&mut dock_parts!(self), &this, window, cx);
        let notices = menu::Notices::of(self);
        // §17.3: an agent's restart request, above the dock until a person
        // answers it (never acted on by itself, D79).
        let banner = notices.banner(cx);
        let notes = notices.notes(cx);
        let dock = self.docks.sidebars.clone();
        let dialog = DockHost::layouts_dialog(&mut self.inspector, &self.style, cx);
        let group_dialog = self.group_dialog.clone();
        let option_dialog = self.option_dialog.clone();
        let plugin_dialog = self.plugin_dialog.clone();
        // A dialog shades what is under the title bar: the window can still
        // be moved.
        let body = div()
            .relative()
            .flex_1()
            .w_full()
            .min_h_0()
            .flex()
            .flex_col()
            .children(banner)
            .child(div().flex_1().w_full().min_h_0().children(dock))
            .children(notes)
            .children(dialog)
            .children(group_dialog)
            .children(option_dialog)
            .children(plugin_dialog);
        let mut root = div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .key_context(KEY_CONTEXT)
            .track_focus(&focus)
            .child(self.file.title_bar(self.unsaved()))
            .child(body)
            .children(self.menus.window_overlay(&menu::MenuSnapshot::of(self), window, cx));
        root = panel_menus(root, cx);
        macro_rules! on {
            ($($t:ident => $id:ident,)*) => {$(
                let f = focus.clone();
                root = root.on_action(cx.listener(move |this, _: &canvas_action::$t, window, cx| {
                    if f.is_focused(window) {
                        if actions::$id == actions::CANCEL
                            && this.edits.chart_escape(&this.canvas.selection)
                        {
                            cx.notify();
                            return;
                        }
                        this.dispatch_menu_command(MenuCommand::Action(actions::$id), window, cx);
                        this.edits.retain_active_chart(&this.canvas.selection);
                    } else {
                        cx.propagate();
                    }
                }));
            )*};
        }
        canvas_actions!(on);
        // The file commands act wherever the keyboard is in the window, and
        // each is a flush point: what an editor still holds is saved, opened
        // over or replaced as part of the command (`09` §A5.2).
        root.on_action(cx.listener(|this, _: &file::NewSession, window, cx| {
            this.flush_all_edits(cx);
            this.new_session_asking(window, cx);
        }))
        .on_action(cx.listener(|this, _: &file::OpenSession, window, cx| {
            this.flush_all_edits(cx);
            this.open_asking(window, cx);
        }))
        .on_action(cx.listener(|this, _: &file::SaveSession, window, cx| {
            this.flush_all_edits(cx);
            this.save_then(None, window, cx);
            this.refresh_title(cx);
        }))
        .on_action(cx.listener(|this, _: &file::SaveSessionAs, window, cx| {
            this.flush_all_edits(cx);
            this.save_as_then(None, window, cx);
            this.refresh_title(cx);
        }))
        .into_any_element()
    }
}

#[cfg(test)]
mod announce_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};
    use weave_view::{AsyncRpc, ViewError};

    struct HangingClient {
        rpc: Option<AsyncRpc>,
    }

    impl weave_view::Client for HangingClient {
        fn call(&mut self, method: &str, _params: J) -> Result<J, ViewError> {
            panic!("announcement must not wait on synchronous call: {method}");
        }

        fn plugin_rpc(&self, _prefix: &str) -> Option<AsyncRpc> {
            self.rpc.clone()
        }

        fn needs_resync(&mut self) -> bool {
            false
        }
    }

    fn wait_flag(flag: &(Mutex<bool>, Condvar), timeout: Duration) -> bool {
        let (lock, wake) = flag;
        let mut set = lock.lock().unwrap();
        let deadline = Instant::now() + timeout;
        while !*set {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            let (next, _) = wake.wait_timeout(set, left).unwrap();
            set = next;
        }
        true
    }

    #[test]
    fn announce_agent_ui_returns_without_waiting_for_a_plugin_that_never_answers() {
        let started = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let finished = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(Mutex::new(Vec::<(String, J)>::new()));
        let (started_in, release_in, finished_in, calls_in) =
            (started.clone(), release.clone(), finished.clone(), calls.clone());
        let rpc: AsyncRpc = Arc::new(move |method, params, _cancelled| {
            calls_in.lock().unwrap().push((method.to_string(), params));
            {
                let (lock, wake) = &*started_in;
                *lock.lock().unwrap() = true;
                wake.notify_all();
            }
            let deadline = Instant::now() + Duration::from_secs(3);
            let (lock, wake) = &*release_in;
            let mut released = lock.lock().unwrap();
            while !*released {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                let (next, _) = wake.wait_timeout(released, left).unwrap();
                released = next;
            }
            finished_in.store(true, Ordering::Release);
            Ok(serde_json::json!({}))
        });
        let mut client = HangingClient { rpc: Some(rpc) };
        let list = serde_json::json!({"sets": [{
            "id": "acme/agent",
            "ui": {
                "namespace": "fakeagent",
                "contract": "weave-agent-ui/1",
                "surfaces": ["decisions"],
                "controls": []
            },
            "kinds": []
        }]});
        let began = Instant::now();
        let told = announce_agent_ui(&mut client, &list);
        let elapsed = began.elapsed();
        assert_eq!(told, vec!["fakeagent".to_string()]);
        assert!(elapsed < Duration::from_secs(1), "announcement waited on the plugin: {elapsed:?}");
        assert!(wait_flag(&started, Duration::from_secs(2)), "the background RPC never started");
        let calls = calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].0, "fakeagent.decision.list");
        assert_eq!(calls[0].1, serde_json::json!({"typed_answers": true}));
        {
            let (lock, wake) = &*release;
            *lock.lock().unwrap() = true;
            wake.notify_all();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while !finished.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(finished.load(Ordering::Acquire), "the background RPC did not finish after release");
    }
}
