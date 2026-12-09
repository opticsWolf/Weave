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
//! * the toolbar (kit buttons): undo, redo, evaluate, fit, arrange, wire
//!   style, copy, paste, delete, and the theme (palette, Basic or Neo).
//! * a compiled graph as a standalone desktop application ([`app_shell`],
//!   M7.2's `weave-dev compile --target app`): the graph's mirrored surfaces
//!   are the whole UI, in the same dock, with an app bar (title, Run, theme,
//!   extension-dock toggles) where the editor's toolbar and canvas would be.
//!
//! Every element a test needs carries a debug selector (`node:<uid>`,
//! `port:<uid>:<in|out>:<name>`, `field:<name>`, `field:<name>:input`,
//! `tool:undo`, `catalog:<kind>`, ...), so the headless tests (GPUI's test
//! platform) click what a user clicks. With GPUI Fast (the `gpui-fast`
//! feature) the window notifies whenever the model changed, which is what
//! retained mode needs.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use lyon::tessellation::{LineCap, LineJoin};

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{Editor, EditorState, InputEvent, InputState, TextareaState};
use gpui_kit::component::text::TextView;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AnyElement, App, Bounds, BoxShadow, ClickEvent, Context, ElementId, Entity, Focusable as _, FontWeight,
    Hsla, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, PathStyle, Pixels,
    ScrollDelta, ScrollWheelEvent, SharedString, StrokeOptions, Subscription, Window, canvas, div, fill,
    linear_color_stop, linear_gradient, point, prelude::*, px, size,
};
use lace_widgets::controls::{
    CheckBox, CheckState, ComboBox, LineEdit, ProgressBar, PushButton, Separator, SpinBox, TextEdit,
    ToolButton,
};
use lace_widgets::views::{ItemModel, ItemView, Mode, ModelEvent, NodeId, Value as ItemValue, ViewEvent};
use serde_json::{Value as J, json};
pub use weave_gpui_ext;
pub use weave_view;

pub mod app_shell;
pub mod dock;
pub mod file;
pub mod group_dialog;
pub mod icons;
pub mod map;
pub mod menu;
pub mod pulse;
pub mod theme;
#[doc(hidden)]
pub mod theme_data;
pub mod theme_file;
pub mod title;
use weave_view::{
    Button as PointerButton, CanvasView, Client, Form, Metrics, Modifiers, Outcome, Point, Rect, actions,
    field_menu::{self, FieldCommand},
    form::{DisplayFormat, Field, TreeItem, Widget, list_items, plot_series, table_parts, tree_ticks},
    geometry::{NodeBox, RowSize},
    graph::NodeView,
    permissions,
};

pub use app_shell::{AppShellConfig, AppSurface, run_app};
pub use menu::{CanvasMenu, MenuItem, MenuTarget};
use theme::{
    NodeTheme, Rgba, blend, highlight, mix_rgb, shift, state_visual, title_on, wire_fade, with_alpha,
};

/// The toolbar's height, in pixels.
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
/// A node's form in its body: a field row, a separator row, a Markdown
/// box's row (Qt's `MarkdownWidget` is at least 150 high), the gap above
/// the first field and the room below the last.
pub const FIELD_ROW: f64 = 34.0;
pub const SEPARATOR_ROW: f64 = 8.0;
pub const TALL_ROW: f64 = 156.0;
pub const FORM_TOP: f64 = 14.0;
pub const FORM_BOTTOM: f64 = 10.0;
/// Below this zoom a node's form is not drawn (its widgets keep their size).
pub const FORM_MIN_ZOOM: f64 = 0.55;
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
        separator_row: SEPARATOR_ROW * k,
        tall_row: TALL_ROW * k,
        form_gap: FORM_TOP + FORM_BOTTOM,
        // A 12 px caption character, on average (Segoe UI).
        form_char: 6.5 * k,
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

/// Bind every canvas command's default keys (`weave_view::actions`) in
/// [`KEY_CONTEXT`].
pub fn bind_keys(cx: &mut gpui_kit::App) {
    let mut bindings = Vec::new();
    macro_rules! bind {
        ($($t:ident => $id:ident,)*) => {$(
            for key in actions::action(actions::$id).map_or(&[][..], |a| a.keys) {
                bindings.push(gpui_kit::KeyBinding::new(key, canvas_action::$t, Some(KEY_CONTEXT)));
            }
        )*};
    }
    canvas_actions!(bind);
    cx.bind_keys(bindings);
    menu::bind_menu_keys(cx);
    title::bind_title_keys(cx);
    file::bind_file_keys(cx);
}

fn hsla(c: Rgba) -> Hsla {
    lace_gpui::skin::hsla(c)
}

/// The icon Qt's `SyncButton` shows for a button labelled *label*
/// (`SEMANTIC_MAP`), for a Lace button: drawn in the face's text colour
/// unless the map tints it (Save green, Stop red).
/// A caption as a node shows it: ending in a colon.
fn caption_text(c: &str) -> String {
    if c.ends_with(':') { c.to_string() } else { format!("{c}:") }
}

/// How a node's form rows are drawn: the canvas zoom, each tall row's
/// share of the node's spare height, and the caption column's width.
#[derive(Clone, Copy)]
struct RowGeometry {
    zoom: f32,
    extra: f32,
    column: Pixels,
}

/// The width of a node's caption column at zoom *z*: its widest caption
/// among the visible *fields* in a caption column, measured in the node's
/// 12 px text (Qt's `QFormLayout` label column).
fn caption_column(fields: &[Field], z: f32, window: &mut Window) -> Pixels {
    let font = window.text_style().font();
    let size = px(12.0 * z);
    fields
        .iter()
        .filter(|f| f.visible && f.in_caption_column())
        .filter_map(|f| f.caption.as_deref())
        .map(|c| {
            let text = caption_text(c);
            let run = gpui_kit::TextRun {
                len: text.len(),
                font: font.clone(),
                color: gpui_kit::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window.text_system().layout_line(&text, size, &[run], None).width
        })
        .fold(px(0.0), |a, b| if b > a { b } else { a })
        // Rounded up, so a caption never wraps for a fraction of a pixel.
        .ceil()
}

/// Lace's `QPushButton` labelled *label*, with `SyncButton`'s icon for it;
/// a one-character label (an arrow) keeps to its own width. The caller
/// has the Lace style installed (`WeaveWindow::ensure_lace`).
pub(crate) fn lace_button(id: impl Into<SharedString>, label: &str) -> PushButton {
    let button = PushButton::new(ElementId::Name(id.into()), label.to_string());
    let button = if label.chars().count() == 1 { button.min_width(0.0) } else { button };
    match label_glyph(label) {
        Some(glyph) => button.icon(glyph),
        None => button,
    }
}

/// The glyph for a button labelled *label* (Qt's `SEMANTIC_MAP`), or for
/// `icon:<stem>`, that widget icon itself.
fn label_glyph(label: &str) -> Option<impl Fn(Hsla) -> AnyElement + 'static> {
    let (stem, tint) =
        icons::button_icon(label).or_else(|| label.strip_prefix("icon:").map(|s| (s, None)))?;
    let svg = icons::widget_icon(stem)?;
    Some(move |ink: Hsla| {
        let c: Hsla = tint.map_or(ink, |t| gpui_kit::rgb(t).into());
        gpui_kit::svg().data(svg).flex_none().size(px(14.0)).text_color(c).into_any_element()
    })
}

/// A Lace `PushButton` labelled *label*, under the debug selector *selector*
/// (the button's own element id is `selector:button`), wired to *on* on the
/// window *handle*: one of the relaunch banner's two answers (§17.3).
fn banner_button(
    selector: &str,
    label: &str,
    handle: gpui_kit::WeakEntity<WeaveWindow>,
    on: fn(&mut WeaveWindow),
) -> AnyElement {
    let button = lace_button(format!("{selector}:button"), label).on_click(move |_, cx| {
        let _ = handle.update(cx, |w, cx| {
            on(w);
            cx.notify();
        });
    });
    div().debug_selector(sel(selector.to_string())).child(button).into_any_element()
}

/// Qt's `PortLabel` text: the port and its type.
/// Qt's RoundCap/RoundJoin pen for a stroke *width* wide.
fn round_stroke(width: f32) -> PathBuilder {
    PathBuilder::stroke(px(width)).with_style(PathStyle::Stroke(
        StrokeOptions::default()
            .with_line_width(width)
            .with_line_cap(LineCap::Round)
            .with_line_join(LineJoin::Round),
    ))
}

/// Qt's OutQuad easing between two values over *secs*.
#[derive(Clone, Copy, Debug)]
struct Tween {
    from: f64,
    to: f64,
    start: Instant,
    secs: f64,
}

impl Tween {
    fn still(at: f64) -> Self {
        Tween { from: at, to: at, start: Instant::now(), secs: 0.0 }
    }

    fn progress(&self, now: Instant) -> f64 {
        if self.secs <= 0.0 {
            return 1.0;
        }
        let t = (now.saturating_duration_since(self.start).as_secs_f64() / self.secs).min(1.0);
        1.0 - (1.0 - t) * (1.0 - t)
    }

    fn value(&self, now: Instant) -> f64 {
        self.from + (self.to - self.from) * self.progress(now)
    }

    fn running(&self, now: Instant) -> bool {
        self.progress(now) < 1.0
    }

    /// Head for *to* from wherever it is now.
    fn retarget(&mut self, to: f64, secs: f64, now: Instant) {
        if to != self.to {
            *self = Tween { from: self.value(now), to, start: now, secs };
        }
    }
}

/// A node's height between minimized and expanded (Qt's 50 ms animation),
/// with what it looked like expanded, drawn while it folds away.
struct Fold {
    minimized: bool,
    collapsed: bool,
    height: Tween,
    expanded: Option<(NodeBox, NodeView)>,
    last: Option<(NodeBox, NodeView)>,
}

/// The port type index a summary port is drawn in: Qt's visual-only
/// `Dummy` (`port_registry.py`), not one a port can have.
const SUMMARY_PORT_TYPE: usize = 1;

/// The extensions a window opens with: Silk's, in a build with `--features
/// silk` (silk-gpui's three bodies, six `x-silk.*` controls and two docks), and
/// none in a build without it.
///
/// `weave-gpui --features silk` passes this to [`WeaveWindow::with_extensions`];
/// a build without the feature gets an empty registry, so no Silk crate is
/// linked at all and every `x-silk.*` row keeps its opaque fallback.
pub fn default_extensions() -> weave_gpui_ext::ExtensionRegistry {
    #[allow(unused_mut)]
    let mut registry = weave_gpui_ext::ExtensionRegistry::new();
    #[cfg(feature = "silk")]
    weave_silk::gpui::register_extensions(&mut registry);
    registry
}

/// The process's Silk runtime (`~/.weave/silk`), built once and kept (§4.1):
/// what [`silk_client`] builds the window's session over.
///
/// A test builds its own instead — `SilkHost::new(RuntimeConfig::at(dir)
/// .environment_only())` — so it never reads the user's pools, grants or pins.
#[cfg(feature = "silk")]
pub fn silk_runtime() -> Result<std::sync::Arc<weave_silk::SilkRuntime>, String> {
    weave_silk::runtime::process_host().map_err(|error| error.to_string())
}

/// The window's own client, with Silk in it (§17.1 item 1): `weave-view`'s
/// [`weave_view::Local`] over a session that carries Silk's 38 kinds, its 23
/// port types and the `silk.*` namespace — `weave_silk::native_session` — so
/// `weave-view` itself links no Silk and the crates stay acyclic.
///
/// *runtime* is the caller's: a shell passes [`silk_runtime`], a test a
/// temporary one it keeps alive for the session's lifetime.
#[cfg(feature = "silk")]
pub fn silk_client(runtime: std::sync::Arc<weave_silk::SilkRuntime>) -> Result<weave_view::Local, String> {
    let session = weave_silk::native_session(runtime).map_err(|error| error.message)?;
    Ok(weave_view::Local::with_session(Box::new(session)))
}

/// [`silk_client`] over the process's runtime: what `weave-gpui --features silk`
/// opens when it serves its own document.
#[cfg(feature = "silk")]
pub fn silk_default_client() -> Result<weave_view::Local, String> {
    silk_client(silk_runtime()?)
}

/// [`silk_client`] with a plugin host too: a plugin set's nodes and Silk's are
/// nodes of one graph (both features on).
#[cfg(all(feature = "silk", feature = "plugins"))]
pub fn silk_client_with_plugins(
    roots: Vec<std::path::PathBuf>,
    project: Option<std::path::PathBuf>,
    grant_new: bool,
) -> Result<weave_view::Local, String> {
    let session = weave_silk::native_plugins_session(roots, project, grant_new)?;
    Ok(weave_view::Local::with_session(Box::new(session)))
}

/// What a summary port's tooltip says: the ports it stands for, one a
/// line, wired ones marked.
pub fn summary_tip(output: bool, ports: &[weave_view::graph::PortView]) -> String {
    let head = if output { "Outputs" } else { "Inputs" };
    let lines: Vec<String> = ports
        .iter()
        .map(|p| format!("{} {}", if p.connected { "●" } else { "○" }, port_label(&p.name, &p.datatype)))
        .collect();
    format!("{head}\n{}", lines.join("\n"))
}

/// How a port looks while a wire is drawn (Qt's `set_connection_state`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PortWire {
    /// No wire drawn, the wire's own port, or one it can reach.
    Plain,
    /// The port the wire would end on now.
    Snapped,
    /// One it cannot end on.
    Unreachable,
}

/// A port's label beside its node: `name (type)`, as the canvas measures the
/// room it keeps for one (`weave_view::geometry::labels_least_width`).
fn port_label(name: &str, datatype: &str) -> String {
    weave_view::geometry::port_label(name, datatype)
}

/// A line the canvas strokes: a wire's shadow, outline or core, a guide.
struct Stroke {
    line: Vec<Point>,
    color: Rgba,
    width: f32,
    offset: (f32, f32),
}

/// A Weave window: toolbar, canvas, inspector.
pub struct WeaveWindow {
    pub canvas: CanvasView<SharedClient>,
    /// Where the canvas area was laid out (window pixels), for pointer input.
    pub area: Rc<Cell<Bounds<Pixels>>>,
    /// Smooth (trackpad) scrolling not yet a whole zoom notch, pixels.
    wheel_rest: f32,
    /// The last refusal or failure, shown in the toolbar.
    pub status: Option<String>,
    /// The last gesture's outcome (tests read it).
    pub last_outcome: Option<Outcome>,
    /// The open menu: a right-click's, or the catalog a wire let go over
    /// nothing opens.
    pub menu: Option<CanvasMenu>,
    menu_input: Option<Entity<InputState>>,
    menu_subscription: Option<Subscription>,
    menu_focus: Option<gpui_kit::FocusHandle>,
    /// Where the right button went down (a click there opens a menu).
    right_down: Option<Point>,
    /// The form row (node, field) the right button went down on.
    right_field: Option<(String, String)>,
    pub renders: usize,
    /// The node theme the canvas is drawn in.
    pub theme: NodeTheme,
    /// Centre the graph at zoom 1 once the canvas has a size (as the Qt
    /// view opens); a live window sets it, the headless tests keep the
    /// view's origin.
    pub center_on_open: bool,
    open_size: Option<(f64, f64)>,
    /// The text inputs, per (node, field, where: `node` or a panel's key).
    inputs: BTreeMap<(String, String, String), Entity<InputState>>,
    /// The Markdown fields being edited, per (node, field, where): their
    /// source in a text area. The others show rendered.
    markdown_edits: BTreeMap<(String, String, String), Entity<TextareaState>>,
    /// The code editors and listings, per (node, field, where).
    code_editors: BTreeMap<(String, String, String), Entity<EditorState>>,
    /// The boxes of multi-line text fields, per (node, field, where).
    text_areas: BTreeMap<(String, String, String), Entity<TextareaState>>,
    /// The multi-line boxes edited since their text was last committed.
    text_dirty: std::collections::BTreeSet<(String, String, String)>,
    /// The code editors edited since their text was last committed.
    code_dirty: std::collections::BTreeSet<(String, String, String)>,
    /// The tree and table views, per (node, field, where).
    item_views: BTreeMap<(String, String, String), ItemSlot>,
    /// The folders open in each (node, field)'s permission tree, one set
    /// for every place it shows (the node, its panels), so they open and
    /// close together.
    tree_open: HashMap<(String, String), Opened>,
    subscriptions: Vec<Subscription>,
    /// The node under the pointer (its hover glow).
    hovered: Option<String>,
    /// The node whose resize grip is under the pointer.
    grip_hovered: Option<String>,
    /// The group splitter handle under the pointer: (group, handle).
    gutter_hovered: Option<(String, usize)>,
    /// The canvas's focus: its key bindings act while it holds it.
    focus: Option<gpui_kit::FocusHandle>,
    /// The node font (`NODE_FONTS`), once a theme is applied.
    font: Option<SharedString>,
    /// Each node's state slider knob (0 normal, 1 passthrough, 2 disabled)
    /// and its height, eased as Qt eases them.
    slides: HashMap<String, Tween>,
    folds: HashMap<String, Fold>,
    /// When each computing node's pulse started.
    pulses: HashMap<String, Instant>,
    /// The waveform computing nodes pulse with (Qt's `pulse_waveform`).
    pub pulse: pulse::Waveform,
    /// The node title being renamed in place.
    title_edit: Option<title::TitleEdit>,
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
    /// The group member whose caption the open menu's Set Header Color
    /// colours (right-clicked with its caption showing).
    color_member: Option<String>,
    /// The minimap in its corner.
    pub minimap: weave_view::minimap::Minimap,
    /// The settings file the minimap's corner and pin are kept in.
    pub settings: Option<std::path::PathBuf>,
    /// The node panels and the session layouts.
    pub panels: weave_view::panels::Panels,
    /// The dock: the canvas, and the panels' views by key.
    dock: Option<Entity<gpui_kit::component::dock::DockArea>>,
    /// Lace's skin on it, and its sidebars (drawn in its place).
    dock_skin: Option<std::rc::Rc<lace_gpui::geometry::GeometryDockSkin>>,
    sidebars: Option<Entity<lace_gpui::sidebar::Sidebars>>,
    canvas_panel: Option<Entity<dock::CanvasPanel>>,
    panel_views: HashMap<String, Entity<dock::NodePanel>>,
    /// Registered GPUI extensions (custom controls, node bodies, dock panels).
    pub(crate) extensions: weave_gpui_ext::ExtensionRegistry,
    /// The window this view draws in, kept from its first frame: the extensions'
    /// per-window caches are keyed by it ([`WeaveWindow::observe_window_close`]).
    window_id: Option<gpui_kit::WindowId>,
    /// That window's handle, kept from the same frame: a flush point or a
    /// title change reached from a handler without a `&mut Window` of its own
    /// (a poll, an edit) reads the keyboard and writes the title through it.
    window: Option<gpui_kit::AnyWindowHandle>,
    /// The app's window-closed observer, while this view is waiting for one.
    window_closed: Option<Subscription>,
    /// Whether the window's cached extension views were released already: the
    /// close event and a later release are one cleanup, never two.
    pruned: Rc<Cell<bool>>,
    pub(crate) ext_open: BTreeMap<String, bool>,
    pub(crate) ext_panel_views: HashMap<String, Entity<dock::ExtPanel>>,
    /// A layout's dock arrangement, applied on the next frame.
    pub(crate) pending_layout: Option<J>,
    /// The Manage Layouts dialog: its list, its name fields, what is wrong.
    layout_draft: Option<weave_view::panels::LayoutDraft>,
    layout_names: Vec<Entity<InputState>>,
    layout_problem: Option<String>,
    /// The Configure Group dialog, while it is open.
    group_dialog: Option<group_dialog::GroupDialog>,
    /// §17.3: why an agent asked for a restart (`app.request_relaunch`), shown
    /// as a banner until a person answers it. Weave never restarts by itself
    /// (D79).
    pub(crate) relaunch_banner: Option<String>,
    /// What the banner's Restart recorded, once a person pressed it: the reason
    /// the agent gave. A launcher watches it; the window itself does not spawn
    /// anything.
    pub(crate) relaunch_intent: Option<String>,
    /// The last extension control call's refusal, for the toolbar: written by
    /// the host from inside a render, read by [`WeaveWindow::poll`].
    ext_notice: Rc<std::cell::RefCell<Option<String>>>,
    /// The session file: where it is, Recent Files, the title shown.
    pub file: file::SessionFile,
    /// M7.2: the compiled app this window is, when `--target app` opened it:
    /// its title and the surfaces its dock is built from. `None` is Weave's
    /// own editor window, canvas and all.
    pub(crate) app: Option<app_shell::AppShellConfig>,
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
        if let Some(window_id) = self.window_id.take() {
            prune_window_once(&self.extensions, &self.pruned, window_id);
        }
    }
}

fn sel(s: String) -> impl FnOnce() -> String {
    move || s
}

fn mods(m: &gpui_kit::Modifiers) -> Modifiers {
    Modifiers { shift: m.shift, control: m.control || m.platform }
}

/// A field's value as its text input shows it.
/// A tree or table view of a field: what it was built from, and the
/// tree items' values by row id.
struct ItemSlot {
    shown: J,
    widget: Widget,
    model: Entity<ItemModel>,
    view: Entity<ItemView>,
    values: Vec<J>,
    /// Edits go to the server (a named, enabled field).
    live: bool,
    /// A `list`'s add field, kept over rebuilds.
    entry: Option<Entity<InputState>>,
    /// The row to make current when the view is next built.
    follow: Option<usize>,
    /// Empty the add field on the next render (an item was added).
    clear_entry: bool,
}

/// What a `list` field's buttons do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListOp {
    /// Add the add field's text as the last item.
    Add,
    /// Remove the current item.
    Remove,
    /// Move the current item by this many rows.
    Move(i64),
    /// Pick a file or folder (the list's `browse`) and add its path.
    Browse,
}

/// A JSON cell as an item-view value (anything but a scalar as its text).
fn item_value(v: &J) -> ItemValue {
    match v {
        J::Null => ItemValue::Empty,
        J::Bool(b) => ItemValue::Bool(*b),
        J::Number(n) => {
            n.as_i64().map_or_else(|| ItemValue::Float(n.as_f64().unwrap_or(0.0)), ItemValue::Int)
        }
        J::String(s) => ItemValue::from(s.as_str()),
        other => ItemValue::from(weave_view::form::py_str(other)),
    }
}

/// An item-view value as a JSON cell.
fn item_json(v: &ItemValue) -> J {
    match v {
        ItemValue::Empty => J::Null,
        ItemValue::Bool(b) => json!(b),
        ItemValue::Int(i) => json!(i),
        ItemValue::Float(f) => json!(f),
        ItemValue::Text(s) => json!(s.as_ref()),
    }
}

/// *values*[*id*] = *v*, growing *values* as needed.
fn put_value(values: &mut Vec<J>, id: NodeId, v: J) {
    if values.len() <= id {
        values.resize(id + 1, J::Null);
    }
    values[id] = v;
}

/// The row a permission tree puts under a folder not listed yet, so it
/// can be opened (its value is null).
const UNLISTED: &str = "\u{2026}";

/// Folder *parent*'s rows, from its listing: each entry's name, its path
/// as the row's value, and a folder an [`UNLISTED`] row of its own.
fn fill_folder(m: &mut ItemModel, values: &mut Vec<J>, parent: NodeId, entries: Vec<(String, String, bool)>) {
    for c in m.children(Some(parent)).to_vec() {
        m.remove(c);
    }
    for (name, path, dir) in entries {
        let id = m.add_row(Some(parent), vec![ItemValue::from(name.as_str())]);
        m.set_editable(id, false);
        put_value(values, id, J::String(path));
        if dir {
            let below = m.add_row(Some(id), vec![ItemValue::from(UNLISTED)]);
            m.set_editable(below, false);
            put_value(values, below, J::Null);
        }
    }
}

/// Which folders of a permission tree are open: those opened, and those
/// closed (a root is open until it is closed, a folder below closed until
/// it is opened).
#[derive(Clone, Debug, Default, PartialEq)]
struct Opened {
    open: std::collections::BTreeSet<String>,
    closed: std::collections::BTreeSet<String>,
}

impl Opened {
    /// Whether folder *path* is open; *root*s start open.
    fn is_open(&self, path: &str, root: bool) -> bool {
        if root { !self.closed.contains(path) } else { self.open.contains(path) }
    }

    fn set(&mut self, path: &str, on: bool) {
        let (add, drop) =
            if on { (&mut self.open, &mut self.closed) } else { (&mut self.closed, &mut self.open) };
        add.insert(path.to_string());
        drop.remove(path);
    }
}

/// The folders under *parent* that *open* names, listed and opened, and
/// theirs below them: a permission tree opened as another place shows it.
fn open_saved(
    canvas: &mut CanvasView<SharedClient>,
    uid: &str,
    field: &str,
    m: &mut ItemModel,
    values: &mut Vec<J>,
    parent: NodeId,
    open: &Opened,
) {
    for id in m.children(Some(parent)).to_vec() {
        let Some(J::String(path)) = values.get(id).cloned() else { continue };
        if !open.is_open(&path, false) || m.children(Some(id)).is_empty() {
            continue;
        }
        let unlisted = m.children(Some(id)).first().is_some_and(|c| values.get(*c).is_none_or(J::is_null));
        if unlisted {
            let entries = canvas.list_folder(uid, field, &path).unwrap_or_default();
            fill_folder(m, values, id, entries);
        }
        m.set_expanded(id, true);
        open_saved(canvas, uid, field, m, values, id, open);
    }
}

/// The folders open and closed in tree *m*, and *before*'s for folders it
/// does not hold (not listed here yet): what every place showing it should
/// open.
fn open_folders(m: &ItemModel, values: &[J], before: &Opened) -> Opened {
    let mut out = before.clone();
    for (id, v) in values.iter().enumerate() {
        let J::String(path) = v else { continue };
        let Some(n) = m.node(id) else { continue };
        if !n.children.is_empty() {
            out.set(path, n.expanded);
        }
    }
    out
}

/// Every path row's box from the *rules* (and *ceiling*), as Qt's
/// permission tree shows them: unchecked blocked, partial read, checked
/// read and write. Not *live*: shown, not clickable.
fn paint_permissions(
    m: &mut ItemModel,
    values: &[J],
    rules: &J,
    ceiling: Option<&weave_view::permissions::Modes>,
    live: bool,
) {
    let modes = permissions::modes_of(rules);
    for (id, v) in values.iter().enumerate() {
        let J::String(path) = v else { continue };
        if !m.contains(id) {
            continue;
        }
        let state = match permissions::effective(&modes, ceiling, path).as_str() {
            "read_write" => CheckState::Checked,
            "read" => CheckState::Partial,
            _ => CheckState::Unchecked,
        };
        m.set_checkable(id, Some(state));
        m.set_enabled(id, live);
    }
}

/// The smallest and largest x and y over every finite point of *series*
/// (none: nothing to draw).
fn plot_extent(series: &[(Vec<f64>, Vec<f64>)]) -> Option<(f64, f64, f64, f64)> {
    let mut points =
        series.iter().flat_map(|(xs, ys)| xs.iter().zip(ys)).filter(|(x, y)| x.is_finite() && y.is_finite());
    let (&x, &y) = points.next()?;
    Some(points.fold((x, x, y, y), |(a, b, c, d), (&x, &y)| (a.min(x), b.max(x), c.min(y), d.max(y))))
}

/// A plot label: a number in at most four significant decimals.
fn short_num(v: f64) -> String {
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_string() }
}

fn input_text(f: &Field) -> String {
    match (&f.widget, &f.value) {
        (Widget::Float { decimals, .. }, v) => {
            format!("{:.*}", *decimals as usize, v.as_f64().unwrap_or(0.0))
        }
        (Widget::Int { .. }, v) => v.as_i64().unwrap_or(0).to_string(),
        (_, J::String(s)) => s.clone(),
        (_, other) => weave_view::form::py_str(other),
    }
}

/// The grey hint an empty editable Markdown box shows: the row's own
/// `placeholder` when it names one, else what to do with the box.
fn markdown_placeholder(f: &Field) -> String {
    f.schema
        .as_ref()
        .and_then(|s| s.get("placeholder"))
        .and_then(J::as_str)
        .filter(|p| !p.is_empty())
        .map_or_else(|| "Click to edit Markdown...".to_string(), str::to_string)
}

/// The window's control client, shared with the extension host.
///
/// An extension draws **inside** the window's own render, while `WeaveWindow` is
/// leased (`ExtPanel::render` calls back into it): a `call_control` from there
/// cannot touch the window entity, so the host asks the document through this
/// handle instead and leaves following it to the next [`WeaveWindow::poll`] (a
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
}

struct WeaveHost {
    window: gpui_kit::WeakEntity<WeaveWindow>,
    /// The window's client: control calls do not need the window entity (see
    /// [`SharedClient`]).
    client: Rc<std::cell::RefCell<Box<dyn Client>>>,
    /// The last control call's refusal, for the toolbar: the window itself
    /// cannot be written from inside its own render.
    notice: Rc<std::cell::RefCell<Option<String>>>,
}

impl weave_gpui_ext::ExtensionHost for WeaveHost {
    fn set_param(&self, uid: &str, name: &str, value: J, cx: &mut App) {
        let _ = self.window.update(cx, |w, cx| {
            let r = w.canvas.set_param(uid, name, value);
            w.report(r);
            cx.notify();
        });
    }

    fn press_action(&self, uid: &str, name: &str, cx: &mut App) {
        let _ = self.window.update(cx, |w, cx| {
            w.press(uid, name, cx);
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

    fn set_status(&self, message: Option<String>, cx: &mut App) {
        let _ = self.window.update(cx, |w, cx| {
            w.status = message;
            cx.notify();
        });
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
            area: Rc::new(Cell::new(Bounds::default())),
            wheel_rest: 0.0,
            status: None,
            last_outcome: None,
            menu: None,
            menu_input: None,
            menu_subscription: None,
            menu_focus: None,
            right_down: None,
            right_field: None,
            renders: 0,
            theme,
            center_on_open: false,
            open_size: None,
            inputs: BTreeMap::new(),
            markdown_edits: BTreeMap::new(),
            code_editors: BTreeMap::new(),
            text_areas: BTreeMap::new(),
            text_dirty: Default::default(),
            code_dirty: Default::default(),
            item_views: BTreeMap::new(),
            tree_open: HashMap::new(),
            subscriptions: Vec::new(),
            hovered: None,
            grip_hovered: None,
            gutter_hovered: None,
            focus: None,
            font: None,
            slides: HashMap::new(),
            folds: HashMap::new(),
            title_edit: None,
            pulses: HashMap::new(),
            pulse: pulse::Waveform::Orbital,
            minimap: weave_view::minimap::Minimap::default(),
            file_themes: Vec::new(),
            theme_files: Vec::new(),
            saved_theme: None,
            font_scale: 1.0,
            panel_accent: false,
            color_member: None,
            settings: None,
            panels: weave_view::panels::Panels::with_inspector(),
            dock: None,
            dock_skin: None,
            sidebars: None,
            canvas_panel: None,
            panel_views: HashMap::new(),
            extensions: weave_gpui_ext::ExtensionRegistry::new(),
            window_id: None,
            window: None,
            window_closed: None,
            pruned: Rc::new(Cell::new(false)),
            ext_open: BTreeMap::new(),
            ext_panel_views: HashMap::new(),
            pending_layout: None,
            layout_draft: None,
            layout_names: Vec::new(),
            layout_problem: None,
            group_dialog: None,
            relaunch_banner: None,
            relaunch_intent: None,
            ext_notice: Rc::new(std::cell::RefCell::new(None)),
            file: file::SessionFile::default(),
            app: None,
        }
    }

    /// Draw every widget, menu and panel at central font scale *scale*
    /// (clamped to Lace's range), and keep it in the settings. The canvas's
    /// nodes draw their text at it too, times the zoom, their rows grown
    /// to fit.
    pub fn set_font_scale(&mut self, scale: f32, cx: &mut gpui_kit::App) {
        let (lo, hi) = lace_widgets::FONT_SCALE_RANGE;
        let scale = scale.clamp(lo, hi);
        lace_widgets::set_font_scale(scale, cx);
        if self.font_scale != scale {
            self.font_scale = scale;
            self.canvas.set_metrics(metrics_for(&self.theme, scale));
            // Rows and bodies grow with it, so their measures do too.
            self.install_measures();
            self.save_settings();
        }
    }

    /// Draw in theme *name* (`dark`, `dark_neo`, ...; see
    /// [`theme::theme_names`]): the canvas and the kit chrome, which
    /// `lace-gpui` skins from the same Lace palette. `false` for a name
    /// that is not one of the sixteen.
    pub fn set_theme(&mut self, name: &str, cx: &mut gpui_kit::App) -> bool {
        let file = self.file_themes.iter().find(|t| t.name == name).cloned();
        let Some(theme) = file.or_else(|| NodeTheme::by_name(name)) else { return false };
        lace_gpui::skin::apply_spec(&theme.chrome, cx);
        lace_widgets::install(
            lace_widgets::LaceStyle::new(&theme.chrome, &lace_gpui::engine::build(&theme.chrome)),
            cx,
        );
        if self.font.is_none() {
            let installed = cx.text_system().all_font_names();
            self.font =
                NODE_FONTS.iter().find(|f| installed.iter().any(|n| n == *f)).map(|f| SharedString::from(*f));
        }
        self.canvas.set_metrics(metrics_for(&theme, self.font_scale));
        self.theme = theme;
        self.install_measures();
        self.restyle_dock(cx);
        true
    }

    /// Every theme the window can draw in: the sixteen, then those loaded
    /// from files.
    pub fn theme_names(&self) -> Vec<String> {
        let mut names: Vec<String> = theme::theme_names();
        for t in &self.file_themes {
            if !names.contains(&t.name) {
                names.push(t.name.clone());
            }
        }
        names
    }

    /// Load the theme file at *path* (see [`theme_file`]), draw in it and
    /// keep it for later sessions; its name, or why not.
    pub fn load_theme_file(
        &mut self,
        path: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let theme = theme_file::load(path)?;
        let name = theme.name.clone();
        self.file_themes.retain(|t| t.name != name);
        self.file_themes.push(theme);
        if !self.theme_files.iter().any(|p| p == path) {
            self.theme_files.push(path.to_path_buf());
        }
        self.set_theme(&name, cx);
        self.save_settings();
        cx.notify();
        Ok(name)
    }

    /// Draw in theme *name*, as a menu picks it, and keep the choice.
    pub fn choose_theme(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.set_theme(name, cx) {
            self.save_settings();
        }
        cx.notify();
    }

    /// The next Lace palette, on the same geometry.
    pub fn next_palette(&mut self, cx: &mut Context<Self>) {
        let names = theme::BASIC_NAMES;
        let i = names.iter().position(|n| *n == self.theme.lace).map_or(0, |i| (i + 1) % names.len());
        let name = if self.theme.neo { format!("{}_neo", names[i]) } else { names[i].to_string() };
        self.set_theme(&name, cx);
        cx.notify();
    }

    /// Basic <-> Neo, on the same palette.
    pub fn toggle_geometry(&mut self, cx: &mut Context<Self>) {
        let name = if self.theme.neo { self.theme.lace.clone() } else { format!("{}_neo", self.theme.lace) };
        self.set_theme(&name, cx);
        cx.notify();
    }

    /// A node's state slider: NORMAL -> PASSTHROUGH -> DISABLED -> NORMAL.
    pub fn cycle_state(&mut self, uid: &str, cx: &mut Context<Self>) {
        let Some(node) = self.canvas.graph.nodes.get(uid) else { return };
        let i = STATES.iter().position(|(s, _)| *s == node.state).map_or(0, |i| (i + 1) % STATES.len());
        let r = self.canvas.client.call("node.set_state", json!({"uid": uid, "state": STATES[i].0}));
        self.report(r);
        let r = self.canvas.sync();
        self.report(r);
        cx.notify();
    }

    /// How wide *text* is drawn at *size* (in the canvas font).
    fn text_width(&self, text: &str, size: Pixels, bold: bool, window: &Window) -> f32 {
        let mut style = window.text_style();
        if let Some(f) = &self.font {
            style.font_family = f.clone();
        }
        if bold {
            style.font_weight = FontWeight::BOLD;
        }
        let run = style.to_run(text.len());
        f32::from(
            window.text_system().shape_line(SharedString::from(text.to_string()), size, &[run], None).width,
        )
    }

    /// The width each side's port labels may take on a node *w* wide (Qt's
    /// `_fit_port_labels`): none (`None`) when both sides fit beside the
    /// middle gap; else each its share of the room by its widest label,
    /// never under its shortest elision.
    fn label_rooms(&self, node: &NodeView, w: f32, z: f32, window: &Window) -> (Option<f32>, Option<f32>) {
        let size = px(LABEL_PX * z * self.font_scale);
        let inset = LABEL_INSET as f32 * z;
        let widest = |ports: &[weave_view::graph::PortView]| {
            ports
                .iter()
                .map(|p| {
                    self.text_width(&port_label(&p.name, &p.datatype), size, p.connected, window) + inset
                })
                .fold(0.0f32, f32::max)
        };
        let (in_full, out_full) = (widest(&node.inputs), widest(&node.outputs));
        let room = (w - PORT_LABEL_GAP * z).max(0.0);
        if in_full + out_full <= room || in_full + out_full <= 0.0 {
            return (None, None);
        }
        // The shortest elision: a letter or two and the ellipsis.
        let floor = |full: f32| full.min(inset + 2.0 * LABEL_PX * z);
        let (in_floor, out_floor) = (floor(in_full), floor(out_full));
        let mut in_room = in_floor.max(room * in_full / (in_full + out_full));
        let mut out_room = room - in_room;
        if out_room < out_floor {
            out_room = out_floor;
            in_room = in_floor.max(room - out_floor);
        }
        ((in_room - inset).max(0.0).into(), (out_room - inset).max(0.0).into())
    }

    /// A node's minimize button, Qt's two steps (`_step_minimize`): a full
    /// node folds its ports into the summary ports, one with its ports
    /// folded minimizes, a minimized one comes back in full. With Shift
    /// (`_toggle_ports_collapsed`) only the ports fold or unfold; a
    /// minimized node comes back with its ports folded.
    pub fn toggle_minimized(&mut self, uid: &str, shift: bool, cx: &mut Context<Self>) {
        let Some(node) = self.canvas.graph.nodes.get(uid) else { return };
        let (method, params) = match (node.minimized, node.ports_collapsed, shift) {
            (true, _, false) => {
                ("node.collapse_ports", json!({"uid": uid, "collapsed": false, "minimized": false}))
            }
            (true, _, true) => {
                ("node.collapse_ports", json!({"uid": uid, "collapsed": true, "minimized": false}))
            }
            (false, collapsed, true) => ("node.collapse_ports", json!({"uid": uid, "collapsed": !collapsed})),
            (false, false, false) => ("node.collapse_ports", json!({"uid": uid, "collapsed": true})),
            (false, true, false) => ("node.minimize", json!({"uid": uid, "minimized": true})),
        };
        let r = self.canvas.client.call(method, params);
        self.report(r);
        let r = self.canvas.sync();
        self.report(r);
        cx.notify();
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
            let was = self.ext_open.get(&id).copied().unwrap_or_else(|| ext.default_open());
            // A compiled app with no extension docks shows none of them,
            // whatever its registry opens by default.
            open.insert(id, was && show_docks);
        }
        self.ext_open = open;
        self.extensions = extensions;
        // The window-close hook is the registry's: a new registry means a new
        // hook, so the next frame registers again (`observe_window_close`).
        self.window_closed = None;
        self.install_measures();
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
        // The window's title, once: every later change goes through
        // `refresh_title`, from the handler that made it.
        if self.app.is_some() {
            self.show_app_title(window);
        } else {
            self.show_title(window);
        }
    }

    /// Keep the window this view draws in, and hear when it closes.
    ///
    /// An extension caches what it builds per window — Silk keeps an `Entity`
    /// per body, control and dock, each with the host session behind it — so a
    /// window that closes has to say so, or a shell that opens and closes
    /// documents keeps every closed window's views and sessions until the
    /// process exits. The registry's window-close hooks are Silk-agnostic
    /// (`weave_gpui_ext::ExtensionRegistry::register_window_closed`); Silk
    /// registers `weave_silk::gpui::prune_window` with them.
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
        self.window_id = Some(window_id);
        self.window = Some(window.window_handle());
        let extensions = self.extensions.clone();
        let pruned = self.pruned.clone();
        let view = cx.weak_entity();
        self.window_closed = Some(cx.on_window_closed(move |cx, closed| {
            // This view hears every window's close; only its own is its own.
            if closed == window_id {
                // A close is a flush point: what an editor still holds goes
                // before the window's views are released.
                view.update(cx, |w, cx| w.flush_all_edits(cx)).ok();
                prune_window_once(&extensions, &pruned, closed);
            }
        }));
    }

    /// Measure extension bodies and controls for the canvas, in the world
    /// units its metrics are in: a renderer's preferred sizes are logical
    /// pixels at font scale 1, as the node row constants are, so each is
    /// scaled by the window's font scale.
    fn install_measures(&mut self) {
        let fs = f64::from(self.font_scale.max(0.1));
        let reg = self.extensions.clone();
        self.canvas.set_body_measure(Some(std::sync::Arc::new(move |node| {
            let body = reg.body_renderer(&node.kind)?;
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
        let reg = self.extensions.clone();
        self.canvas.set_control_measure(Some(std::sync::Arc::new(move |f: &Field| {
            let control = reg.control_arc(&f.kind)?;
            let (height, width) = (control.preferred_height(f) * fs, control.preferred_width(f) * fs);
            Some((control.row_size(f), height, width))
        })));
    }

    pub fn extensions(&self) -> &weave_gpui_ext::ExtensionRegistry {
        &self.extensions
    }

    /// Show every registered `silk.*` dock: the next frame's placement pass
    /// (`sync_dock`) brings them into the dock.
    pub(crate) fn show_all_ext_panels(&mut self) {
        for v in self.ext_open.values_mut() {
            *v = true;
        }
    }

    /// Close every registered `silk.*` dock (`show_all_ext_panels`, reversed).
    pub(crate) fn hide_all_ext_panels(&mut self) {
        for v in self.ext_open.values_mut() {
            *v = false;
        }
    }

    fn extension_host(&self, cx: &Context<Self>) -> Rc<dyn weave_gpui_ext::ExtensionHost> {
        Rc::new(WeaveHost {
            window: cx.entity().downgrade(),
            client: self.canvas.client.shared(),
            notice: self.ext_notice.clone(),
        })
    }

    pub(crate) fn ext_panel_body(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut body = div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .debug_selector(sel(format!("ext-panel:{id}")));
        match self.extensions.resolve_dock_or_fallback(
            id,
            cx.theme().muted_foreground,
            &format!("ext-panel:{id}"),
        ) {
            Ok(ext) => {
                let ctx = weave_gpui_ext::DockCtx::new(id, self.extension_host(cx));
                body = body.child(ext.build(&ctx, window, cx));
            }
            Err(fallback) => body = body.child(fallback),
        }
        body.into_any_element()
    }

    fn build_field_ctx(
        &self,
        uid: &str,
        f: &Field,
        place: &str,
        zoom: f32,
        cx: &Context<Self>,
    ) -> weave_gpui_ext::FieldCtx {
        let (node_kind, displays) = self
            .canvas
            .graph
            .nodes
            .get(uid)
            .map(|n| (n.kind.clone(), n.displays.clone()))
            .unwrap_or_default();
        let scope = f.name.as_deref().and_then(|n| displays.get(n).cloned());
        let default = f.name.as_deref().and_then(|n| {
            self.canvas
                .kinds
                .get(&node_kind)
                .and_then(|decl| Form::from_declaration(decl).get(n).map(|d| d.value.clone()))
        });
        weave_gpui_ext::FieldCtx::new(
            uid,
            node_kind,
            f.clone(),
            displays,
            scope,
            default,
            place,
            zoom,
            self.extension_host(cx),
        )
    }

    /// A window pixel as a point in the canvas area.
    fn local(&self, p: gpui_kit::Point<Pixels>) -> Point {
        let o = self.area.get().origin;
        Point::new(f64::from(f32::from(p.x - o.x)), f64::from(f32::from(p.y - o.y)))
    }

    /// Whether node *uid*'s resize grip is lit: under the pointer, or
    /// being dragged.
    pub fn grip_lit(&self, uid: &str) -> bool {
        self.grip_hovered.as_deref() == Some(uid)
            || matches!(&self.canvas.gesture, weave_view::canvas::Gesture::Resize { uid: u, .. } if u == uid)
    }

    /// Whether group *uid*'s splitter handle *i* is lit: under the
    /// pointer, or being dragged.
    pub fn gutter_lit(&self, uid: &str, i: usize) -> bool {
        if self.gutter_hovered.as_ref().is_some_and(|(g, j)| g == uid && *j == i) {
            return true;
        }
        let Some(shown) = self.canvas.layout.group(uid).and_then(|g| g.gutters.get(i)) else { return false };
        matches!(&self.canvas.gesture, weave_view::Gesture::Gutter { group, gutter, .. }
            if group == uid && gutter.path == shown.path && gutter.index == shown.index)
    }

    fn gutter_dragged(&self) -> bool {
        matches!(self.canvas.gesture, weave_view::Gesture::Gutter { .. })
    }

    /// The axis of the splitter handle under the pointer or being dragged
    /// (`true`: panes side by side, the cursor left-right).
    fn gutter_cursor(&self) -> Option<bool> {
        if let weave_view::Gesture::Gutter { gutter, .. } = &self.canvas.gesture {
            return Some(gutter.horizontal);
        }
        let (g, i) = self.gutter_hovered.as_ref()?;
        self.canvas.layout.group(g)?.gutters.get(*i).map(|x| x.horizontal)
    }

    /// The canvas area point a world point is drawn at, in window pixels.
    pub fn window_point(&self, world: Point) -> gpui_kit::Point<Pixels> {
        let s = self.canvas.viewport.to_screen(world);
        let o = self.area.get().origin;
        point(o.x + px(s.x as f32), o.y + px(s.y as f32))
    }

    /// A computing node's pulse, *secs* in, round a *w* by *h* node in
    /// *color* (its header's): the glow under the body, then the border
    /// `sel_border_offset` out; orbital adds a spot running round the edge.
    fn pulse_glow(&self, uid: &str, secs: f64, color: Rgba, w: f32, h: f32, z: f32) -> Vec<AnyElement> {
        use pulse::Waveform;
        let g = self.theme.geometry;
        let radius = g.radius as f32 * z;
        let t = (secs / pulse::PERIOD_SECS).rem_euclid(1.0);
        let (phase, band) = if self.pulse == Waveform::Orbital {
            let b = pulse::orbital_breath(t);
            (b, 4.0 + b * 8.0)
        } else {
            let p = self.pulse.phase(secs);
            (p, pulse::width(p))
        };
        let mut out = Vec::new();
        let band = band as f32 * z;
        if phase > 0.001 || self.pulse == Waveform::Orbital {
            // Qt's eight stacked strokes add up to about twice their
            // tightest one's opacity at the edge.
            let alpha = (2.0
                * (pulse::OPACITY.0 as f64 + phase * (pulse::OPACITY.1 - pulse::OPACITY.0) as f64))
                .min(255.0) as u8;
            out.push(
                div()
                    .debug_selector(sel(format!("pulse:{uid}")))
                    .absolute()
                    .size_full()
                    .rounded(px(radius))
                    .shadow(vec![BoxShadow {
                        color: hsla(with_alpha(color, alpha)),
                        offset: point(px(0.0), px(0.0)),
                        blur_radius: px(band / 4.0),
                        spread_radius: px(band / 4.0),
                        inset: false,
                    }])
                    .into_any_element(),
            );
        }
        if self.pulse == Waveform::Orbital {
            // A comet: a bright head and a fading tail, clockwise.
            for k in 0..14 {
                let (x, y) = pulse::around(w as f64, h as f64, radius as f64, t - k as f64 * 0.01);
                let d = (1.4 * band * (1.0 - k as f32 * 0.05)).max(2.0);
                let a = (255.0 * (1.0 - k as f32 / 14.0)) as u8;
                out.push(
                    div()
                        .absolute()
                        .left(px(x as f32 - d / 2.0))
                        .top(px(y as f32 - d / 2.0))
                        .size(px(d))
                        .rounded_full()
                        .shadow(vec![BoxShadow {
                            color: hsla(with_alpha(highlight(color, 30, 0), a)),
                            offset: point(px(0.0), px(0.0)),
                            blur_radius: px(d / 2.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                        .into_any_element(),
                );
            }
        }
        let sw = pulse::BORDER.0 as f32 * z;
        let off = g.sel_border_offset as f32 * z + sw / 2.0;
        let alpha = (pulse::BORDER.1 as f64 * (0.5 + 0.5 * phase)) as u8;
        out.push(
            div()
                .absolute()
                .left(px(-off))
                .top(px(-off))
                .w(px(w + 2.0 * off))
                .h(px(h + 2.0 * off))
                .rounded(px(radius + off))
                .border(px(sw.max(1.0)))
                .border_color(hsla(with_alpha(color, alpha)))
                .into_any_element(),
        );
        out
    }

    /// The kind's icon left of node *node*'s title, tinted *ink*, as tall
    /// as the title's line and `header_item_spacing / 3` before it.
    fn header_icon(&self, node: &NodeView, ink: Rgba, bold: bool, z: f32) -> Option<AnyElement> {
        let stem = self.canvas.kinds.get(&node.kind)?["meta"]["icon"].as_str()?.to_string();
        let svg = icons::header_icon(&stem, if bold { 700 } else { 400 })?;
        let side = (TITLE_PX * 1.3 * self.font_scale).round() * z;
        Some(
            gpui_kit::svg()
                .data(&svg)
                .debug_selector(sel(format!("icon:{}", node.uid)))
                .flex_none()
                .size(px(side))
                // The row's gap is 8; Qt leaves a third of its 10 here.
                .mr(px((10.0 / 3.0 - 8.0) * z))
                .text_color(hsla(ink))
                .into_any_element(),
        )
    }

    /// The node whose title (its header, short of the slider and the
    /// minimize button) is under canvas point *p*.
    fn title_at(&self, p: Point) -> Option<String> {
        let uid = match self.canvas.hit(p) {
            weave_view::Hit::Node { uid, .. } => uid,
            _ => return None,
        };
        let b = self.canvas.layout.node(&uid)?;
        let head = self.canvas.viewport.rect_to_screen(b.header);
        // A group member's caption has no controls: all of it is the title.
        if self.canvas.layout.group_of(&uid).is_some() {
            return (head.h > 0.0 && head.contains(p)).then_some(uid);
        }
        let controls = (HEADER_RIGHT_PADDING
            + MINIMIZE_SIZE
            + 2.0 * HEADER_ITEM_SPACING
            + SLIDER_HEIGHT * SLIDER_WIDTH_RATIO) as f64
            * self.canvas.viewport.zoom;
        (head.contains(p) && p.x < head.x + head.w - controls).then_some(uid)
    }

    /// Whether screen point *p* is on group *g*'s icon or title text (as
    /// its header lays them out: 10 px in, the icon, 6 px, the title).
    fn on_group_title(&self, g: &str, p: Point, window: &Window) -> bool {
        let Some(gb) = self.canvas.layout.group(g) else { return false };
        let z = self.canvas.viewport.zoom as f32;
        let head = self.canvas.viewport.rect_to_screen(gb.header);
        let icon = (TITLE_PX * 1.3 * self.font_scale).round() * z;
        let selected = gb.members.iter().all(|u| self.canvas.selection.contains(u));
        let text = self.text_width(&gb.title, px(TITLE_PX * z * self.font_scale), selected, window);
        let controls = (HEADER_RIGHT_PADDING
            + 2.0 * MINIMIZE_SIZE
            + 3.0 * HEADER_ITEM_SPACING
            + SLIDER_HEIGHT * SLIDER_WIDTH_RATIO)
            * z;
        let end =
            (head.x as f32 + 10.0 * z + icon + 6.0 * z + text).min(head.x as f32 + head.w as f32 - controls);
        head.contains(p) && (p.x as f32) < end
    }

    /// The canvas area, in its own pixels.
    pub(crate) fn screen(&self) -> Rect {
        let b = self.area.get();
        Rect::new(0.0, 0.0, f64::from(f32::from(b.size.width)), f64::from(f32::from(b.size.height)))
    }

    pub(crate) fn report<T>(&mut self, r: Result<T, weave_view::ViewError>) -> Option<T> {
        match r {
            Ok(v) => {
                self.status = None;
                Some(v)
            }
            Err(e) => {
                self.status = Some(e.to_string());
                None
            }
        }
    }

    /// Follow the server (another client's edits, evaluations).
    pub fn sync(&mut self, cx: &mut Context<Self>) {
        // A session another client switched, a server that reconnected to
        // another, or a graph reload that takes the node an editor is typing
        // into away: what that editor holds goes first, before the view
        // changes under it (`09` §A5.2). The live window polls, so this is
        // where a lost blur would otherwise lose an edit.
        self.flush_pending_edits(cx);
        let generation = self.canvas.generation;
        let synced = self.canvas.sync();
        let stale = self.report(synced);
        let asked = stale.as_ref().is_some_and(|stale| self.follow_view(stale));
        // A reload that replaced the graph (another client's session, a
        // reconnected server) may have taken the node an editor is typing into
        // away: what it still holds goes now, rather than with a view that is
        // already gone (`09` §A5.2).
        if stale.as_ref().is_some_and(|stale| stale.graph) {
            self.flush_all_edits(cx);
        }
        self.refresh_title(cx);
        if asked || self.canvas.generation != generation {
            // GPUI Fast reuses what did not change: say that this did.
            cx.notify();
        }
    }

    /// §17.3: what a control client asked the front end to do, from the events
    /// the sync just read. `true` when the canvas changed.
    ///
    /// * `view.select` — select these nodes (the groups they are in come with
    ///   them, as a click's selection does);
    /// * `view.focus` — select one node and bring it into view;
    /// * `app.relaunch_requested` — say so in a banner, and *never* restart by
    ///   itself (D79): a person answers it.
    fn follow_view(&mut self, stale: &weave_view::graph::Stale) -> bool {
        let mut changed = false;
        if let Some(uids) = &stale.view_select {
            let known: Vec<String> =
                uids.iter().filter(|uid| self.canvas.graph.nodes.contains_key(*uid)).cloned().collect();
            self.canvas.selection = self.canvas.layout.whole_groups(known);
            changed = true;
        }
        if let Some(uid) = &stale.view_focus
            && self.canvas.graph.nodes.contains_key(uid)
        {
            self.canvas.selection = self.canvas.layout.whole_groups([uid.clone()]);
            let screen = self.screen();
            match self.canvas.layout.node(uid).map(|b| b.rect) {
                // Centre it, keeping the zoom a person chose: an agent pointing
                // at a node must not undo their view.
                Some(rect) => {
                    self.canvas.center_on(Point::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0), screen)
                }
                None => self.canvas.focus_selection(screen),
            }
            changed = true;
        }
        if let Some(reason) = &stale.relaunch_requested {
            self.relaunch_banner = Some(reason.clone());
            changed = true;
        }
        if changed {
            self.canvas.generation += 1;
        }
        changed
    }

    /// Why an agent asked Weave to restart, while the banner is up (§17.3).
    pub fn relaunch_banner(&self) -> Option<&str> {
        self.relaunch_banner.as_deref()
    }

    /// What the banner's Restart recorded: the reason the agent gave, once a
    /// person said yes. `None` until then.
    pub fn relaunch_intent(&self) -> Option<&str> {
        self.relaunch_intent.as_deref()
    }

    /// The banner's **Not now**: drop it, and keep working.
    pub fn dismiss_relaunch_banner(&mut self) {
        self.relaunch_banner = None;
    }

    /// The banner's **Restart**: a person said yes, so the intent is recorded
    /// and the banner goes. Nothing is spawned and nothing is closed here — a
    /// launcher restarts Weave (`--evaluate`, a packaged app's updater), which
    /// is what keeps a test that presses it honest.
    fn accept_relaunch(&mut self) {
        if let Some(reason) = self.relaunch_banner.take() {
            self.status = Some(format!("Restart asked for: {reason}. Save, then reopen Weave."));
            self.relaunch_intent = Some(reason);
        }
    }

    /// The uids the canvas has selected, in order (a shell test's assertion).
    pub fn selected_uids(&self) -> Vec<String> {
        self.canvas.selection.iter().cloned().collect()
    }

    /// One poll: move the server's background evaluation on (what turned
    /// dirty evaluates by itself, as in Qt), then follow the server.
    ///
    /// A control call an extension made while drawing (`silk.decisions.list`, a
    /// run action) could not write the toolbar from inside the render; its
    /// refusal lands here, the frame after.
    pub fn poll(&mut self, cx: &mut Context<Self>) {
        if let Some(notice) = self.ext_notice.borrow_mut().take() {
            self.status = Some(notice);
        }
        let r = self.canvas.start();
        self.report(r);
        self.sync(cx);
    }

    /// Poll the server every *interval* (a live window).
    pub fn start_polling(&self, interval: Duration, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(interval).await;
                if this.update(cx, |w, cx| w.poll(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        // Undo undoes what was typed, so what was typed goes first.
        self.flush_all_edits(cx);
        let r = self.canvas.undo();
        self.report(r);
        self.refresh_title(cx);
        cx.notify();
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        self.flush_all_edits(cx);
        let r = self.canvas.redo();
        self.report(r);
        self.refresh_title(cx);
        cx.notify();
    }

    pub fn evaluate(&mut self, cx: &mut Context<Self>) {
        // `graph.start` reads the graph's values: the pending ones count.
        self.flush_all_edits(cx);
        let r = self.canvas.evaluate();
        self.report(r);
        self.refresh_title(cx);
        cx.notify();
    }

    pub fn fit(&mut self, cx: &mut Context<Self>) {
        let screen = self.screen();
        self.canvas.fit(screen);
        cx.notify();
    }

    pub fn arrange(&mut self, cx: &mut Context<Self>) {
        let r = self.canvas.arrange();
        self.report(r);
        cx.notify();
    }

    pub fn toggle_wires(&mut self, cx: &mut Context<Self>) {
        let next = self.canvas.wire_style.next();
        self.canvas.set_wire_style(next);
        self.save_settings();
        cx.notify();
    }

    pub fn copy(&mut self, cx: &mut Context<Self>) {
        let r = self.canvas.copy();
        self.report(r);
        cx.notify();
    }

    /// Paste the copy beside the selection's place (or the view's corner).
    pub fn paste(&mut self, cx: &mut Context<Self>) {
        let at = self
            .canvas
            .selection
            .iter()
            .filter_map(|u| self.canvas.graph.nodes.get(u))
            .map(|n| Point::new(n.pos.0 + 40.0, n.pos.1 + 40.0))
            .next()
            .unwrap_or_else(|| self.canvas.viewport.to_world(Point::new(40.0, 40.0)));
        let r = self.canvas.paste(at);
        self.report(r);
        cx.notify();
    }

    pub fn delete(&mut self, cx: &mut Context<Self>) {
        let r = self.canvas.remove_selected();
        self.report(r);
        cx.notify();
    }

    /// Run the canvas command *id* (`weave_view::actions`): what its key,
    /// its menu entry and its toolbar button do. `false` for an unknown id.
    pub fn run_action(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        match id {
            actions::UNDO => self.undo(cx),
            actions::REDO => self.redo(cx),
            actions::COPY => self.copy(cx),
            actions::PASTE => self.paste(cx),
            actions::DELETE => self.delete(cx),
            actions::EVALUATE => self.evaluate(cx),
            actions::RUN => {
                let r = self.canvas.run_selected();
                self.report(r);
            }
            actions::FIT => self.fit(cx),
            actions::ARRANGE => self.arrange(cx),
            actions::WIRE_STYLE => self.toggle_wires(cx),
            actions::DUPLICATE => {
                let r = self.canvas.duplicate();
                self.report(r);
            }
            actions::SELECT_ALL => self.canvas.select_all(),
            actions::GROUP => {
                let r = self.canvas.group_selected();
                self.report(r);
            }
            actions::UNGROUP => {
                let r = self.canvas.ungroup_selected();
                self.report(r);
            }
            actions::RESET_ZOOM => {
                let screen = self.screen();
                self.canvas.reset_zoom(screen);
            }
            actions::FOCUS => {
                let screen = self.screen();
                self.canvas.focus_selection(screen);
            }
            actions::GRID_TYPE => {
                self.canvas.grid_type = self.canvas.grid_type.next();
                self.save_settings();
            }
            actions::GRID_SNAP => {
                self.canvas.grid_snap = !self.canvas.grid_snap;
                self.save_settings();
            }
            actions::CANCEL => {
                self.canvas.cancel();
                self.menu = None;
                self.menu_input = None;
                self.menu_subscription = None;
            }
            id => match actions::LAYOUTS.iter().position(|l| *l == id) {
                Some(i) => return self.apply_layout_at(i, cx),
                None => return false,
            },
        }
        cx.notify();
        true
    }

    /// The menu a right-click at the canvas point *p* opens: a node's (it
    /// becomes the selection unless it is in it), a port's, a wire's, or
    /// the canvas's own.
    pub fn context_menu(&mut self, p: Point, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.canvas.viewport.to_world(p);
        // Pressed on a form row: that field's own menu.
        if let Some((node, field)) = self.right_field.take()
            && self.menu_field(&node, &field).is_some()
        {
            let can_paste = cx.read_from_clipboard().and_then(|c| c.text()).is_some_and(|t| !t.is_empty());
            let text = self.inputs.get(&(node.clone(), field.clone(), "node".to_string())).map(|state| {
                let s = state.read(cx);
                let caps = s.context_menu_capabilities();
                menu::TextBox {
                    editable: caps.is_editable(),
                    copyable: caps.is_copyable(),
                    has_text: !s.value().is_empty(),
                }
            });
            let row = self.selected_path(&node, &field, cx);
            self.open_menu(MenuTarget::Field { node, field, can_paste, text, row }, at, window, cx);
            return;
        }
        // On a group member with its caption showing (not on the group's
        // own header): Set Header Color colours that member's caption.
        self.color_member = match self.canvas.hit(p) {
            weave_view::Hit::Node { uid, .. } => self
                .canvas
                .layout
                .group_of(&uid)
                .filter(|g| g.spec.captions && !g.minimized && !g.header.contains(at))
                .map(|_| uid),
            _ => None,
        };
        let target = match self.canvas.hit(p) {
            weave_view::Hit::Port { node, name, output } => MenuTarget::Port { node, port: name, output },
            weave_view::Hit::Node { uid, .. } => {
                if !self.canvas.selection.contains(&uid) {
                    self.canvas.selection = self.canvas.layout.whole_groups([uid.clone()]);
                }
                MenuTarget::Node(uid)
            }
            weave_view::Hit::Wire(w) => MenuTarget::Wire(w),
            // A group's frame: its members' menu (Qt's group is one node,
            // with a node's menu).
            weave_view::Hit::Group(g) => {
                let members: Vec<String> = self
                    .canvas
                    .graph
                    .groups
                    .iter()
                    .find(|s| s["uuid"].as_str() == Some(g.as_str()))
                    .and_then(|s| s["members"].as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|m| m.as_str().map(str::to_string))
                    .collect();
                match members.first().cloned() {
                    Some(first) => {
                        self.canvas.selection = members.into_iter().collect();
                        MenuTarget::Node(first)
                    }
                    None => MenuTarget::Canvas,
                }
            }
            _ => MenuTarget::Canvas,
        };
        self.open_menu(target, at, window, cx);
    }

    /// Give the canvas the keyboard (a click on it, a toolbar button).
    pub fn focus_canvas(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        window.focus(&focus, cx);
    }

    fn field_wired(&self, uid: &str, name: &str) -> bool {
        self.canvas.graph.nodes.get(uid).is_some_and(|n| {
            n.inputs.iter().any(|p| p.connected && p.name == name)
                && n.params.iter().any(|p| p.backs_input && p.name == name)
        })
    }

    /// Field *name* of node *uid* as its menu sees it (greyed out while a
    /// wire feeds it, as the row is), and as the kind declares it (its
    /// value the default).
    pub fn menu_field(&self, uid: &str, name: &str) -> Option<(Field, Option<Field>)> {
        let node = self.canvas.graph.nodes.get(uid)?;
        let mut field = self.canvas.form(uid)?.get(name)?.clone();
        field.enabled &= !self.field_wired(uid, name);
        let default = self
            .canvas
            .kinds
            .get(&node.kind)
            .and_then(|decl| Form::from_declaration(decl).get(name).cloned());
        if matches!(field.widget, Widget::Opaque { .. }) && !self.extensions.has_control_renderer(&field.kind)
        {
            field.enabled = false;
        }
        Some((field, default))
    }

    /// The path of the row selected in permission tree (*uid*, *name*) on
    /// the node, if any (what its menu's level entries act on).
    pub fn selected_path(&self, uid: &str, name: &str, cx: &gpui_kit::App) -> Option<String> {
        let slot = self.item_views.get(&(uid.to_string(), name.to_string(), "node".to_string()))?;
        if !matches!(slot.widget, Widget::PermissionTree { .. }) {
            return None;
        }
        let id = slot.view.read(cx).current()?;
        slot.values.get(id).and_then(J::as_str).map(str::to_string)
    }

    /// Run a field menu entry on (*uid*, *name*): an edit (one `param.set`),
    /// or the clipboard.
    pub fn field_command(&mut self, uid: &str, name: &str, command: &FieldCommand, cx: &mut Context<Self>) {
        let Some((field, default)) = self.menu_field(uid, name) else { return };
        if *command == FieldCommand::CopyValue {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(field_menu::copy_text(&field)));
            return;
        }
        if let FieldCommand::CopyPath(path) = command {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(path.clone()));
            return;
        }
        if let (FieldCommand::SetAccess { .. }, Widget::PermissionTree { scope }) = (command, &field.widget) {
            // Repainted in place, as a click is, so the opened folders stay
            // open; then committed like one.
            let Some(value) = field_menu::apply(&field, command, default.as_ref(), None) else { return };
            let ceiling = scope.ceiling.clone();
            let slots: Vec<_> =
                self.item_views.keys().filter(|(u, n, _)| u == uid && n == name).cloned().collect();
            for slot in &slots {
                let Some(held) = self.item_views.get_mut(slot) else { continue };
                let (values, live, model) = (held.values.clone(), held.live, held.model.clone());
                held.shown = value.clone();
                model.update(cx, |m, cx| {
                    paint_permissions(m, &values, &value, ceiling.as_ref(), live);
                    cx.notify();
                });
            }
            if value != field.value {
                self.edit_field(uid, &field, value, cx);
            }
            cx.notify();
            return;
        }
        let clipboard = cx.read_from_clipboard().and_then(|c| c.text());
        match field_menu::apply(&field, command, default.as_ref(), clipboard.as_deref()) {
            Some(value) if value != field.value => self.edit_field(uid, &field, value, cx),
            Some(_) => {}
            None if *command == FieldCommand::PasteValue => {
                self.status = Some(format!("{name}: the clipboard holds no value for it"));
                cx.notify();
            }
            None => {}
        }
    }

    /// Cut, Copy, Paste or Select All in the text box of (*uid*, *name*):
    /// it takes the keyboard back and runs the kit's own action, so the
    /// edit is the text box's (committed on Enter or on leaving it).
    pub fn text_edit(
        &mut self,
        uid: &str,
        name: &str,
        edit: menu::TextEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_kit::component::input::{Copy, Cut, Paste, SelectAll};
        let Some(state) = self.inputs.get(&(uid.to_string(), name.to_string(), "node".to_string())).cloned()
        else {
            return;
        };
        let focus = state.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        let action: Box<dyn gpui_kit::Action> = match edit {
            menu::TextEdit::Cut => Box::new(Cut),
            menu::TextEdit::Copy => Box::new(Copy),
            menu::TextEdit::Paste => Box::new(Paste),
            menu::TextEdit::SelectAll => Box::new(SelectAll),
        };
        focus.dispatch_action(action.as_ref(), window, cx);
        cx.notify();
    }

    /// A form edit: the field's widget value, sent as its parameter value.
    pub fn edit_field(&mut self, uid: &str, field: &Field, widget_value: J, cx: &mut Context<Self>) {
        let Some(name) = field.name.clone() else { return };
        let value = field.param_value(&field.widget_value(&field.param_value(&widget_value)));
        let r = self.canvas.set_param(uid, &name, value);
        self.report(r);
        cx.notify();
    }

    pub fn press(&mut self, uid: &str, name: &str, cx: &mut Context<Self>) {
        let r = self.canvas.client.call("node.press", json!({"uid": uid, "action": name}));
        self.report(r);
        let r = self.canvas.sync();
        self.report(r);
        cx.notify();
    }

    /// Commit what a text input holds (enter, or leaving it).
    fn commit_input(&mut self, uid: &str, key: &str, text: &str, cx: &mut Context<Self>) {
        self.send_input(uid, key, text, true, cx);
    }

    /// Send what a text input holds while it is typed in (Qt's
    /// `textChanged`): the node updates live, and one run of typing folds
    /// into one undo step (the history's merge window, as a slider drag).
    fn live_input(&mut self, uid: &str, key: &str, text: &str, cx: &mut Context<Self>) {
        self.send_input(uid, key, text, false, cx);
    }

    /// [`commit_input`](Self::commit_input), or (not *finished*) a live
    /// edit, which a path's history does not remember yet.
    fn send_input(&mut self, uid: &str, key: &str, text: &str, finished: bool, cx: &mut Context<Self>) {
        let Some(f) =
            self.canvas.form(uid).and_then(|f| f.fields.into_iter().find(|f| f.name.as_deref() == Some(key)))
        else {
            return;
        };
        let value = match &f.widget {
            Widget::Float { .. } => match text.trim().parse::<f64>() {
                Ok(v) => json!(v),
                Err(_) => {
                    self.status = Some(format!("{key}: {text:?} is not a number"));
                    cx.notify();
                    return;
                }
            },
            Widget::Int { .. } => match text.trim().parse::<i64>() {
                Ok(v) => json!(v),
                Err(_) => {
                    self.status = Some(format!("{key}: {text:?} is not a whole number"));
                    cx.notify();
                    return;
                }
            },
            _ => json!(text),
        };
        if value != f.value {
            self.edit_field(uid, &f, value, cx);
        }
        // Typing finished: a path field with a history remembers it, as
        // Qt's picker does on `editingFinished`, changed or not.
        if finished && matches!(f.widget, Widget::Path { history, .. } if history > 0) {
            self.remember_path(uid, key, text, cx);
        }
    }

    /// Put *path* first among a history path field's recent paths. A blank
    /// path is not remembered.
    fn remember_path(&mut self, uid: &str, name: &str, path: &str, cx: &mut Context<Self>) {
        if path.trim().is_empty() {
            return;
        }
        let r = self.canvas.remember_path(uid, name, path);
        self.report(r);
        cx.notify();
    }

    /// A path field's value set to *path* (picked in the dialog or from the
    /// recent paths), and remembered when the field keeps a history.
    pub fn choose_path(&mut self, uid: &str, f: &Field, path: &str, cx: &mut Context<Self>) {
        self.edit_field(uid, f, json!(path), cx);
        if let (Widget::Path { history, .. }, Some(name)) = (&f.widget, &f.name)
            && *history > 0
        {
            self.remember_path(uid, name, path, cx);
        }
    }

    /// The text input of (*uid*, *field*), made the first time it is shown
    /// and kept in step with the server while it is not being typed in.
    fn input_for(
        &mut self,
        uid: &str,
        f: &Field,
        place: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let key = f.name.clone().unwrap_or_default();
        let text = input_text(f);
        if let Some(state) = self.inputs.get(&(uid.to_string(), key.clone(), place.to_string())).cloned() {
            let focused = state.read(cx).focus_handle(cx).is_focused(window);
            if !focused && state.read(cx).value().as_ref() != text {
                state.update(cx, |s, cx| s.set_value(text, window, cx));
            }
            return state;
        }
        // On the canvas the field's menu holds the text box's edits too, so
        // the kit's own right-click menu would be a second one.
        let placeholder = match &f.widget {
            Widget::Text { placeholder, .. } | Widget::Path { placeholder, .. } => placeholder.clone(),
            _ => String::new(),
        };
        let state = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(text)
                .placeholder(placeholder)
                .context_menu(place != "node")
        });
        // A number's text is committed by its spin box (`spin_box`), which
        // also steps it; every other text box commits here.
        if !matches!(f.widget, Widget::Float { .. } | Widget::Int { .. }) {
            let (u, k) = (uid.to_string(), key.clone());
            let sub = cx.subscribe_in(&state, window, move |this, state, ev: &InputEvent, window, cx| {
                let text = state.read(cx).value().to_string();
                match ev {
                    // Live while typed in; a change made from the server's
                    // value (not focused) sends nothing back.
                    InputEvent::Change if state.read(cx).focus_handle(cx).is_focused(window) => {
                        this.live_input(&u, &k, &text, cx)
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_input(&u, &k, &text, cx),
                    _ => {}
                }
            });
            self.subscriptions.push(sub);
        }
        self.inputs.insert((uid.to_string(), key, place.to_string()), state.clone());
        state
    }

    /// A path field's browse button: the system's file dialog (an existing
    /// file or folder, or a file to save), and the chosen path as the value.
    /// GPUI's dialogs take no filters, so a path's `filters` apply in Qt only.
    fn browse_path(&mut self, uid: &str, f: &Field, window: &mut Window, cx: &mut Context<Self>) {
        let Widget::Path { mode, .. } = &f.widget else { return };
        let current = std::path::PathBuf::from(input_text(f));
        let chosen: gpui_kit::Task<Option<std::path::PathBuf>> = if mode == "save_file" {
            let dir = current
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(std::path::Path::to_path_buf)
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_default();
            let suggested = current.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
            cx.background_spawn(async move { rx.await.ok().and_then(Result::ok).flatten() })
        } else {
            let folder = mode == "folder";
            let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
                files: !folder,
                directories: folder,
                multiple: false,
                prompt: Some(if folder { "Select Folder" } else { "Select File" }.into()),
            });
            cx.background_spawn(async move {
                rx.await.ok().and_then(Result::ok).flatten().and_then(|p| p.into_iter().next())
            })
        };
        let (u, fc) = (uid.to_string(), f.clone());
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = chosen.await else { return };
            let text = path.to_string_lossy().into_owned();
            let _ = this.update(cx, |w, cx| w.choose_path(&u, &fc, &text, cx));
        })
        .detach();
    }

    /// A path field as Qt's `PathPicker`: its text in a Lace line edit (for
    /// a history field an editable combo of the paths it remembers, newest
    /// first; picking one sets it), then an icon-only
    /// browse button that opens [`Self::browse_path`]. *id* prefixes the
    /// `:input`, `:recent` and `:browse` selectors.
    fn path_field(
        &mut self,
        id: &str,
        uid: &str,
        f: &Field,
        place: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.input_for(uid, f, place, window, cx);
        self.ensure_lace(cx);
        let (mode, history, recent) = match &f.widget {
            Widget::Path { mode, history, recent, .. } => (mode.as_str(), *history, recent.clone()),
            _ => ("file", 0, Vec::new()),
        };
        let field = if history > 0 {
            let current = input_text(f);
            let selected = recent.iter().position(|p| *p == current);
            let (handle, u, fc) = (cx.entity().downgrade(), uid.to_string(), f.clone());
            let combo = ComboBox::new(
                SharedString::from(format!("{id}:recent")),
                recent.iter().map(|p| SharedString::from(p.clone())),
            )
            .editable(&state)
            .selected(selected)
            .on_select(move |i, _, cx| {
                if let Some(p) = recent.get(i) {
                    let _ = handle.update(cx, |w, cx| w.choose_path(&u, &fc, p, cx));
                }
            })
            .fill();
            div().size_full().debug_selector(sel(format!("{id}:recent"))).child(combo).into_any_element()
        } else {
            self.line_edit(format!("{id}:edit"), &state, f.enabled, cx).fill().into_any_element()
        };
        let (action, tip) = icons::browse_action(mode);
        let (handle, u, fc) = (cx.entity().downgrade(), uid.to_string(), f.clone());
        let browse = self.icon_button(
            format!("{id}:browse"),
            action,
            tip,
            f.enabled,
            move |window, cx| {
                let _ = handle.update(cx, |w, cx| w.browse_path(&u, &fc, window, cx));
            },
            cx,
        );
        div()
            .flex_1()
            .flex()
            .items_center()
            .gap_1()
            .child(
                div().flex_1().h(gpui_kit::rems(1.5)).debug_selector(sel(format!("{id}:input"))).child(field),
            )
            .child(div().h(gpui_kit::rems(1.5)).flex().child(browse))
            .into_any_element()
    }

    /// Markdown, as Qt's `MarkdownWidget` shows it: rendered, and for an
    /// editable field its source in a text area once clicked, committed
    /// and rendered again when the area loses the keyboard. A Markdown
    /// display renders only, with its text selectable. `height` fixes the
    /// box (on a node); without, it grows with the text (in a panel).
    fn markdown_box(
        &mut self,
        id: String,
        uid: &str,
        f: &Field,
        place: &str,
        height: Option<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let editable = matches!(f.widget, Widget::Markdown) && f.name.is_some() && f.enabled;
        let slot = (uid.to_string(), f.name.clone().unwrap_or_default(), place.to_string());
        let frame = div().w_full().debug_selector(sel(id.clone()));
        let frame = match height {
            Some(h) => frame.h(h),
            None => frame.min_h(px(80.0)),
        };
        self.ensure_lace(cx);
        if let Some(state) = self.markdown_edits.get(&slot).filter(|_| editable) {
            let area = TextEdit::new(ElementId::Name(SharedString::from(format!("{id}:source:edit"))), state);
            return frame
                .child(div().size_full().debug_selector(sel(format!("{id}:source"))).child(area))
                .into_any_element();
        }
        let text = input_text(f);
        let shown = if text.trim().is_empty() && editable {
            // The hint stays inside the box, grey, until the source has a
            // first character.
            div()
                .id(SharedString::from(format!("{id}:placeholder")))
                .debug_selector(sel(format!("{id}:placeholder")))
                .italic()
                .text_color(cx.theme().muted_foreground)
                .child(SharedString::from(markdown_placeholder(f)))
                .into_any_element()
        } else {
            TextView::markdown(SharedString::from(format!("{id}:text")), text)
                .selectable(!editable)
                .into_any_element()
        };
        let view = div()
            .id(SharedString::from(format!("{id}:view")))
            .size_full()
            .overflow_y_scroll()
            .debug_selector(sel(format!("{id}:view")))
            .child(shown);
        let view = if editable {
            // An editable field is a text box whether or not it has the
            // keyboard: an input's fill, border, corners and padding, as the
            // line edits and text areas beside it are drawn.
            let (u, fc, p) = (uid.to_string(), f.clone(), place.to_string());
            view.bg(cx.theme().input_background())
                .border_1()
                .border_color(cx.theme().input)
                .rounded(cx.theme().radius)
                .px(px(8.0))
                .py(px(6.0))
                .cursor_text()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                        this.edit_markdown(&u, &fc, &p, window, cx)
                    }),
                )
        } else {
            view
        };
        frame.child(view).into_any_element()
    }

    /// Start editing Markdown field (*uid*, *f*) at *place*: its source in a
    /// text area with the keyboard; leaving the area commits it, and so does
    /// Escape (`09` §A5.2: closing the source never drops what was typed).
    pub fn edit_markdown(
        &mut self,
        uid: &str,
        f: &Field,
        place: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = f.name.clone() else { return };
        let slot = (uid.to_string(), name.clone(), place.to_string());
        let text = input_text(f);
        // No kit menu: opening it would take the keyboard, which closes
        // the source (`close_markdown_edit`).
        let placeholder = markdown_placeholder(f);
        let state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(SharedString::from(placeholder))
                .default_value(text)
                .context_menu(false)
        });
        let s = slot.clone();
        let sub = cx.subscribe_in(&state, window, move |this, state, ev: &InputEvent, window, cx| match ev {
            // Live while typed in; leaving shows it rendered again.
            InputEvent::Change if state.read(cx).focus_handle(cx).is_focused(window) => {
                let text = state.read(cx).value().to_string();
                this.live_input(&s.0, &s.1, &text, cx);
            }
            InputEvent::Blur => this.close_markdown_edit(&s, cx),
            _ => {}
        });
        self.subscriptions.push(sub);
        // Escape closes the source too, committed like a blur: a text area
        // handles no key of its own, so the window's keystrokes are where it
        // is heard.
        let escaped = slot.clone();
        let sub = cx.observe_keystrokes(move |this, ev: &gpui_kit::KeystrokeEvent, _, cx| {
            if ev.keystroke.key.as_str() != "escape" || !this.markdown_edits.contains_key(&escaped) {
                return;
            }
            this.close_markdown_edit(&escaped, cx);
        });
        self.subscriptions.push(sub);
        let focus = state.read(cx).focus_handle(cx);
        self.markdown_edits.insert(slot, state);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Commit the Markdown source in *slot* and show it rendered again.
    fn close_markdown_edit(&mut self, slot: &(String, String, String), cx: &mut Context<Self>) {
        let Some(state) = self.markdown_edits.remove(slot) else { return };
        let text = state.read(cx).value().to_string();
        self.commit_input(&slot.0, &slot.1, &text, cx);
        cx.notify();
    }

    /// The source of Markdown field (*uid*, *name*) at *place* while it is
    /// being edited, and whether its text area has the keyboard.
    pub fn markdown_source(
        &self,
        uid: &str,
        name: &str,
        place: &str,
        window: &Window,
        cx: &gpui_kit::App,
    ) -> Option<(String, bool)> {
        let state =
            self.markdown_edits.get(&(uid.to_string(), name.to_string(), place.to_string()))?.read(cx);
        Some((state.value().to_string(), state.focus_handle(cx).is_focused(window)))
    }

    /// Source code, as Qt's `CodeWidget` shows it: a `code` field in an
    /// editor with line numbers, highlighted in its language, committed
    /// when the editor loses the keyboard; a code or diff display in the
    /// same editor, read-only. `height` fixes the box.
    #[allow(clippy::too_many_arguments)]
    fn code_box(
        &mut self,
        id: String,
        uid: &str,
        f: &Field,
        place: &str,
        height: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let editable = matches!(f.widget, Widget::Code { .. }) && f.name.is_some() && f.enabled;
        let state = self.code_editor_for(uid, f, place, editable, window, cx);
        div()
            .w_full()
            .h(height)
            .debug_selector(sel(id))
            .child(Editor::new(&state).small().readonly(!editable).h(gpui_kit::relative(1.0)))
            .into_any_element()
    }

    /// The editor of code field (*uid*, *f*) at *place*, made on first use
    /// and kept in step with the field's value while it holds no edits.
    fn code_editor_for(
        &mut self,
        uid: &str,
        f: &Field,
        place: &str,
        editable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<EditorState> {
        let slot = (uid.to_string(), f.name.clone().unwrap_or_default(), place.to_string());
        let text = input_text(f);
        let language = match &f.widget {
            Widget::Code { language } | Widget::Display { format: DisplayFormat::Code { language }, .. } => {
                language.as_str()
            }
            Widget::Display { format: DisplayFormat::Diff, .. } => "diff",
            _ => "",
        };
        if let Some(state) = self.code_editors.get(&slot).cloned() {
            let held = editable
                && (self.code_dirty.contains(&slot) || state.read(cx).focus_handle(cx).is_focused(window));
            if !held && state.read(cx).value().as_ref() != text {
                state.update(cx, |s, cx| s.set_value(text, window, cx));
            }
            if state.read(cx).language_name().as_ref() != language {
                state.update(cx, |s, cx| s.set_highlighter(language.to_string(), cx));
            }
            return state;
        }
        // No kit menu on a node: the field's menu is the one there.
        let state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(language.to_string())
                .default_value(text)
                .context_menu(place != "node")
        });
        if editable {
            let s = slot.clone();
            let sub =
                cx.subscribe_in(&state, window, move |this, state, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => {
                        this.code_dirty.insert(s.clone());
                        // Live while typed in, as a text box.
                        if state.read(cx).focus_handle(cx).is_focused(window) {
                            let text = state.read(cx).value().to_string();
                            this.live_input(&s.0, &s.1, &text, cx);
                        }
                    }
                    InputEvent::Blur => this.commit_code(&s, cx),
                    _ => {}
                });
            self.subscriptions.push(sub);
        }
        self.code_editors.insert(slot, state.clone());
        state
    }

    /// A multi-line text field, as Qt's `QTextEdit`: plain text in a box
    /// of `height` where Enter starts a new line, committed when the box
    /// loses the keyboard.
    #[allow(clippy::too_many_arguments)]
    fn text_area_box(
        &mut self,
        id: String,
        uid: &str,
        f: &Field,
        place: &str,
        height: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let slot = (uid.to_string(), f.name.clone().unwrap_or_default(), place.to_string());
        let text = input_text(f);
        let state = match self.text_areas.get(&slot).cloned() {
            Some(state) => {
                let held =
                    self.text_dirty.contains(&slot) || state.read(cx).focus_handle(cx).is_focused(window);
                if !held && state.read(cx).value().as_ref() != text {
                    state.update(cx, |s, cx| s.set_value(text, window, cx));
                }
                state
            }
            None => {
                let placeholder = match &f.widget {
                    Widget::Text { placeholder, .. } => placeholder.clone(),
                    _ => String::new(),
                };
                // No kit menu on a node: the field's menu is the one there.
                let state = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .default_value(text)
                        .placeholder(placeholder)
                        .context_menu(place != "node")
                });
                let s = slot.clone();
                let sub = cx.subscribe_in(&state, window, move |this, state, ev: &InputEvent, window, cx| {
                    match ev {
                        // Live while typed in, as a line edit.
                        InputEvent::Change if state.read(cx).focus_handle(cx).is_focused(window) => {
                            let text = state.read(cx).value().to_string();
                            this.live_input(&s.0, &s.1, &text, cx);
                        }
                        InputEvent::Change => {
                            this.text_dirty.insert(s.clone());
                        }
                        InputEvent::Blur => this.commit_text_area(&s, cx),
                        _ => {}
                    }
                });
                self.subscriptions.push(sub);
                self.text_areas.insert(slot, state.clone());
                state
            }
        };
        div()
            .w_full()
            .h(height)
            .debug_selector(sel(id.clone()))
            .child({
                self.ensure_lace(cx);
                TextEdit::new(ElementId::Name(SharedString::from(format!("{id}:edit"))), &state)
                    .disabled(!f.enabled)
            })
            .into_any_element()
    }

    /// Commit the text of the multi-line box in *slot*, if it was edited.
    fn commit_text_area(&mut self, slot: &(String, String, String), cx: &mut Context<Self>) {
        if !self.text_dirty.remove(slot) {
            return;
        }
        let Some(state) = self.text_areas.get(slot) else { return };
        let text = state.read(cx).value().to_string();
        self.commit_input(&slot.0, &slot.1, &text, cx);
    }

    /// The text of multi-line field (*uid*, *name*)'s box at *place*, and
    /// whether the box has the keyboard.
    pub fn text_area_text(
        &self,
        uid: &str,
        name: &str,
        place: &str,
        window: &Window,
        cx: &gpui_kit::App,
    ) -> Option<(String, bool)> {
        let state = self.text_areas.get(&(uid.to_string(), name.to_string(), place.to_string()))?.read(cx);
        Some((state.value().to_string(), state.focus_handle(cx).is_focused(window)))
    }

    /// Commit the code editor in *slot*'s text, if it was edited.
    fn commit_code(&mut self, slot: &(String, String, String), cx: &mut Context<Self>) {
        if !self.code_dirty.remove(slot) {
            return;
        }
        let Some(state) = self.code_editors.get(slot) else { return };
        let text = state.read(cx).value().to_string();
        self.commit_input(&slot.0, &slot.1, &text, cx);
        cx.notify();
    }

    /// Commit every edit the window still holds and no longer has the
    /// keyboard: the Markdown sources (closed, and shown rendered again), the
    /// code editors and the multi-line boxes, as their fields' values.
    ///
    /// Every explicit state change that reads or replaces the graph runs this
    /// first (`09` §A5.2 — zero lost edits): save and save-as, undo and redo,
    /// evaluate and `graph.start`, a selection change, a window close, a
    /// session switch or reconnect, and a graph reload that takes the node an
    /// editor is typing into away. What is *still* being typed in is left
    /// alone — the keyboard holds it, and its own events commit it (Blur,
    /// Enter, and Escape for a Markdown source) — so a flush never folds a
    /// run of typing into two undo steps, and no render ever commits.
    ///
    /// The window is read through [`WeaveWindow::flush_pending_edits`]'s own
    /// handle, for the handlers that have no window of their own (a poll, a
    /// menu entry). One that runs inside the window's own update cannot open it
    /// again, so it uses [`WeaveWindow::flush_pending_edits_in`] instead.
    pub(crate) fn flush_pending_edits(&mut self, cx: &mut Context<Self>) {
        let window = self.window;
        let mut held = |cx: &mut Context<Self>, handle: gpui_kit::FocusHandle| -> bool {
            window
                .and_then(|window| window.update(cx, |_, window, _| handle.is_focused(window)).ok())
                .unwrap_or(false)
        };
        self.commit_pending(cx, &mut held);
    }

    /// Commit every edit the window holds, the one being typed in included: a
    /// command the person asked for (save, undo and redo, evaluate, opening or
    /// closing a session) is a break in typing, so the editor's text is
    /// finished and settled with it. A poll is not (`flush_pending_edits`):
    /// committing a run of typing would fold it into two undo steps and move
    /// the cursor under the typist.
    pub(crate) fn flush_all_edits(&mut self, cx: &mut Context<Self>) {
        let mut held = |_: &mut Context<Self>, _: gpui_kit::FocusHandle| false;
        self.commit_pending(cx, &mut held);
    }

    /// [`WeaveWindow::flush_pending_edits`], in a window the caller already
    /// has: the canvas's own press handlers flush in the window they are
    /// dispatching in.
    pub(crate) fn flush_pending_edits_in(&mut self, window: &Window, cx: &mut Context<Self>) {
        let mut held = |_: &mut Context<Self>, handle: gpui_kit::FocusHandle| handle.is_focused(window);
        self.commit_pending(cx, &mut held);
    }

    /// The flush itself, with *held* saying whether an editor still has the
    /// keyboard.
    fn commit_pending(
        &mut self,
        cx: &mut Context<Self>,
        held: &mut dyn FnMut(&mut Context<Self>, gpui_kit::FocusHandle) -> bool,
    ) {
        let left: Vec<(String, String, String)> = self
            .markdown_edits
            .iter()
            .filter(|(_, state)| {
                let handle = state.read(cx).focus_handle(cx);
                !held(cx, handle)
            })
            .map(|(slot, _)| slot.clone())
            .collect();
        for slot in left {
            self.close_markdown_edit(&slot, cx);
        }
        let left: Vec<(String, String, String)> = self
            .code_dirty
            .iter()
            .filter(|slot| match self.code_editors.get(*slot) {
                None => true,
                Some(state) => {
                    let handle = state.read(cx).focus_handle(cx);
                    !held(cx, handle)
                }
            })
            .cloned()
            .collect();
        for slot in left {
            self.commit_code(&slot, cx);
        }
        let left: Vec<(String, String, String)> = self
            .text_dirty
            .iter()
            .filter(|slot| match self.text_areas.get(*slot) {
                None => true,
                Some(state) => {
                    let handle = state.read(cx).focus_handle(cx);
                    !held(cx, handle)
                }
            })
            .cloned()
            .collect();
        for slot in left {
            self.commit_text_area(&slot, cx);
        }
    }

    /// Show the window's title in its title bar, when it changed: the app's
    /// own for a compiled app (`--target app`), or the file's name and `*`
    /// ([`WeaveWindow::title_text`]).
    ///
    /// The handlers that change what the title says call this — a save, a
    /// session switch, an edit that makes the file unsaved — and the first
    /// frame names the window once; a render never does (`09` §A5.2).
    pub(crate) fn refresh_title(&mut self, cx: &mut gpui_kit::App) {
        let Some(window) = self.window else { return };
        let title = match &self.app {
            Some(app) => app.title.clone(),
            None => self.title_text(),
        };
        if title == self.file.title {
            return;
        }
        self.file.title = title.clone();
        window.update(cx, |_, window, _| window.set_window_title(&title)).ok();
    }

    /// The text of code field (*uid*, *name*)'s editor at *place*, and
    /// whether the editor has the keyboard.
    pub fn code_text(
        &self,
        uid: &str,
        name: &str,
        place: &str,
        window: &Window,
        cx: &gpui_kit::App,
    ) -> Option<(String, bool)> {
        let state = self.code_editors.get(&(uid.to_string(), name.to_string(), place.to_string()))?.read(cx);
        Some((state.value().to_string(), state.focus_handle(cx).is_focused(window)))
    }

    /// A plot display: each series a line, as Qt's plot widget draws them
    /// ([`plot_series`]), scaled so all points fill the box, coloured by
    /// the theme's chart colours, with the x and y ranges in the corners.
    fn plot_box(&self, id: String, f: &Field, height: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let series = plot_series(&f.value);
        let t = cx.theme();
        let colors = [t.chart_1, t.chart_2, t.chart_3, t.chart_4, t.chart_5];
        let (frame, muted) = (t.border, t.muted_foreground);
        let ext = plot_extent(&series);
        let shown = series.clone();
        let painter = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let Some((x0, x1, y0, y1)) = ext else { return };
                let pad = 6.0_f32;
                let (w, h) =
                    (f32::from(bounds.size.width) - 2.0 * pad, f32::from(bounds.size.height) - 2.0 * pad);
                let at = |x: f64, y: f64| {
                    let fx = if x1 > x0 { ((x - x0) / (x1 - x0)) as f32 } else { 0.5 };
                    let fy = if y1 > y0 { ((y - y0) / (y1 - y0)) as f32 } else { 0.5 };
                    point(bounds.origin.x + px(pad + fx * w), bounds.origin.y + px(pad + (1.0 - fy) * h))
                };
                for (i, (xs, ys)) in shown.iter().enumerate() {
                    let mut b = round_stroke(1.5);
                    let (mut started, mut drawn) = (false, false);
                    for (&x, &y) in xs.iter().zip(ys) {
                        if !(x.is_finite() && y.is_finite()) {
                            started = false;
                            continue;
                        }
                        if started {
                            b.line_to(at(x, y));
                            drawn = true;
                        } else {
                            b.move_to(at(x, y));
                            started = true;
                        }
                    }
                    if drawn && let Ok(path) = b.build() {
                        window.paint_path(path, colors[i % colors.len()]);
                    }
                }
            },
        )
        .size_full();
        let label = |s: String| div().absolute().text_xs().text_color(muted).child(SharedString::from(s));
        let mut plot = div()
            .relative()
            .w_full()
            .h(height)
            .border_1()
            .border_color(frame)
            .rounded_sm()
            .debug_selector(sel(id))
            .child(painter);
        match ext {
            Some((x0, x1, y0, y1)) => {
                plot = plot
                    .child(label(short_num(y1)).top_0().left_1())
                    .child(label(short_num(y0)).bottom_0().left_1())
                    .child(
                        label(format!("{} \u{2026} {}", short_num(x0), short_num(x1))).bottom_0().right_1(),
                    );
            }
            None => plot = plot.child(label("(no data)".into()).top_0().left_1()),
        }
        plot.into_any_element()
    }

    /// A tree or a table, in `lace_widgets`' item view: a `tree` field's
    /// pick or ticks, a `table` field's cells (edited in place), a table
    /// display's rows. `height` fixes the box.
    #[allow(clippy::too_many_arguments)]
    fn item_box(
        &mut self,
        id: String,
        uid: &str,
        f: &Field,
        place: &str,
        height: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = self.item_view_for(uid, f, place, window, cx);
        div()
            .w_full()
            .min_w_0()
            .h(height)
            .overflow_hidden()
            .debug_selector(sel(id))
            .child(view)
            .into_any_element()
    }

    /// A table display's headers and row count, from `node.table` (no
    /// rows): nothing when it cannot be read.
    fn table_head(&mut self, uid: &str, f: &Field) -> (Vec<String>, usize) {
        let name = f.name.as_deref().unwrap_or_default();
        match self.canvas.table_window(uid, name, 0, Some(0)) {
            Ok(w) => (
                w["columns"]
                    .as_array()
                    .map(|c| c.iter().map(|s| s.as_str().unwrap_or_default().to_string()).collect())
                    .unwrap_or_default(),
                w["rows"].as_u64().unwrap_or(0) as usize,
            ),
            Err(_) => (Vec::new(), 0),
        }
    }

    /// The item view of field (*uid*, *f*) at *place*: built from the
    /// field's value, and built again when the value changes other than by
    /// an edit in the view itself.
    fn item_view_for(
        &mut self,
        uid: &str,
        f: &Field,
        place: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ItemView> {
        let slot = (uid.to_string(), f.name.clone().unwrap_or_default(), place.to_string());
        if let Some(s) = self.item_views.get(&slot).filter(|s| s.shown == f.value && s.widget == f.widget) {
            return s.view.clone();
        }
        // A new array in a table display that showed one: the same view,
        // which keeps its scroll and reads the rows it draws again.
        let lazy = self
            .item_views
            .get(&slot)
            .filter(|s| f.value.get("$table").is_some() && s.widget == f.widget && s.model.read(cx).is_lazy())
            .map(|s| s.model.clone());
        if let Some(model) = lazy {
            let (headers, rows) = self.table_head(uid, f);
            model.update(cx, |m, cx| {
                m.set_headers(headers);
                m.reset_rows(rows);
                cx.notify();
            });
            let s = self.item_views.get_mut(&slot).expect("held above");
            s.shown = f.value.clone();
            return s.view.clone();
        }
        if !cx.has_global::<lace_widgets::LaceStyle>() {
            let chrome = &self.theme.chrome;
            lace_widgets::install(
                lace_widgets::LaceStyle::new(chrome, &lace_gpui::engine::build(chrome)),
                cx,
            );
        }
        let live = f.name.is_some() && f.enabled;
        let mut values = Vec::new();
        let old = self.item_views.remove(&slot);
        let (entry, follow) = match &old {
            Some(o) => (o.entry.clone(), o.follow.or_else(|| o.view.read(cx).current())),
            None => (None, None),
        };
        let clear_entry = old.as_ref().is_some_and(|o| o.clear_entry);
        let (model, mode, current) = match &f.widget {
            Widget::Tree { items, checkable } => {
                let mut m = ItemModel::new([""]);
                fn add(m: &mut ItemModel, parent: Option<NodeId>, items: &[TreeItem], values: &mut Vec<J>) {
                    for item in items {
                        let id = m.add_row(parent, vec![ItemValue::from(item.label.as_str())]);
                        m.set_editable(id, false);
                        if values.len() <= id {
                            values.resize(id + 1, J::Null);
                        }
                        values[id] = item.value.clone();
                        add(m, Some(id), &item.children, values);
                    }
                }
                add(&mut m, None, items, &mut values);
                let mut current = None;
                if *checkable {
                    let ticked = f.value.as_array().cloned().unwrap_or_default();
                    for (id, on) in tree_ticks(items, &ticked).into_iter().enumerate() {
                        m.set_checkable(
                            id,
                            Some(if on { CheckState::Checked } else { CheckState::Unchecked }),
                        );
                    }
                    m.sync_tristate();
                } else {
                    current = values.iter().position(|v| v == &f.value && !v.is_null());
                }
                m.expand_all();
                (m, Mode::Tree, current)
            }
            Widget::Table { columns, editable } => {
                let (columns, rows) = table_parts(&f.value, columns);
                let mut m =
                    ItemModel::table(columns, rows.iter().map(|r| r.iter().map(item_value).collect()));
                for id in 0..rows.len() {
                    m.set_editable(id, *editable && live);
                }
                (m, Mode::Table, None)
            }
            // An array, described by its size: a lazy table, its rows read
            // with `node.table` as the view draws them.
            Widget::Display { format: DisplayFormat::Table { .. }, .. }
                if f.value.get("$table").is_some() =>
            {
                let (headers, rows) = self.table_head(uid, f);
                (ItemModel::lazy_table(headers, rows), Mode::Table, None)
            }
            Widget::Display { format: DisplayFormat::Table { columns }, .. } => {
                let (columns, rows) = table_parts(&f.value, columns);
                let mut m =
                    ItemModel::table(columns, rows.iter().map(|r| r.iter().map(item_value).collect()));
                for id in 0..rows.len() {
                    m.set_editable(id, false);
                }
                (m, Mode::Table, None)
            }
            Widget::List { editable, .. } => {
                let items = list_items(&f.value);
                let mut m = ItemModel::list(items.iter().map(|s| ItemValue::from(s.as_str())));
                for id in 0..items.len() {
                    m.set_editable(id, *editable && live);
                }
                (m, Mode::List, follow.filter(|&i| i < items.len()))
            }
            // The roots the node shows, each listed (through the host) and
            // open; a folder below lists when it is first opened. Ticks
            // are set from the rules, never spread by the model: a click
            // is cycled here (see `permissions::click`).
            Widget::PermissionTree { scope } => {
                let mut m = ItemModel::new([""]);
                m.auto_tristate = false;
                let field = f.name.clone().unwrap_or_default();
                // Open as another place shows it; at first, its roots.
                let open = self.tree_open.get(&(uid.to_string(), field.clone())).cloned().unwrap_or_default();
                for root in &scope.roots {
                    let label = root
                        .trim_end_matches('/')
                        .rsplit('/')
                        .next()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(root);
                    let id = m.add_row(None, vec![ItemValue::from(label)]);
                    m.set_editable(id, false);
                    put_value(&mut values, id, J::String(root.clone()));
                    let entries = self.canvas.list_folder(uid, &field, root).unwrap_or_default();
                    fill_folder(&mut m, &mut values, id, entries);
                    if open.is_open(root, true) {
                        m.set_expanded(id, true);
                        open_saved(&mut self.canvas, uid, &field, &mut m, &mut values, id, &open);
                    }
                }
                paint_permissions(&mut m, &values, &f.value, scope.ceiling.as_ref(), live);
                (m, Mode::Tree, None)
            }
            _ => (ItemModel::new([""]), Mode::List, None),
        };
        let header = mode == Mode::Table;
        // A table's last column takes what its box has left, so a narrow
        // table fills its node or panel; a wide one still scrolls. A
        // tree's one column is its box's width, long names eliding.
        let last = if header || mode == Mode::Tree { model.column_count().checked_sub(1) } else { None };
        let model = cx.new(|_| model);
        let view = cx.new(|cx| {
            let mut v = ItemView::new(&model, mode, cx).header(header);
            if let Some(ix) = last {
                v = v.column(ix, lace_widgets::views::Column::stretch());
            }
            match current {
                Some(id) => v.with_selected(&[id], cx),
                None => v,
            }
        });
        let is_permissions = matches!(f.widget, Widget::PermissionTree { .. });
        if is_permissions {
            self.watch_permission_tree(&slot, &model, live, window, cx);
        }
        if live && !is_permissions {
            let s = slot.clone();
            let is_list = matches!(f.widget, Widget::List { .. });
            let sub = cx.subscribe_in(&model, window, move |this, model, ev: &ModelEvent, _window, cx| {
                let value = match ev {
                    ModelEvent::Edited { .. } if is_list => J::Array(
                        model
                            .read(cx)
                            .rows()
                            .iter()
                            .map(|r| r.first().map(item_json).unwrap_or(J::Null))
                            .collect(),
                    ),
                    ModelEvent::Edited { .. } => J::Array(
                        model
                            .read(cx)
                            .rows()
                            .iter()
                            .map(|r| J::Array(r.iter().map(item_json).collect()))
                            .collect(),
                    ),
                    ModelEvent::Checked { .. } => {
                        let Some(slot) = this.item_views.get(&s) else { return };
                        let m = model.read(cx);
                        let mut order = Vec::new();
                        fn walk(m: &ItemModel, parent: Option<NodeId>, out: &mut Vec<NodeId>) {
                            for &id in m.children(parent) {
                                out.push(id);
                                walk(m, Some(id), out);
                            }
                        }
                        walk(m, None, &mut order);
                        J::Array(
                            order
                                .into_iter()
                                .filter(|id| m.node(*id).and_then(|n| n.check) == Some(CheckState::Checked))
                                .filter_map(|id| slot.values.get(id).cloned())
                                .collect(),
                        )
                    }
                    ModelEvent::Sorted { .. } | ModelEvent::FetchRows { .. } => return,
                };
                this.commit_item_value(&s, value, cx);
            });
            self.subscriptions.push(sub);
            if matches!(f.widget, Widget::Tree { checkable: false, .. }) {
                let s = slot.clone();
                let sub = cx.subscribe_in(&view, window, move |this, _view, ev: &ViewEvent, _window, cx| {
                    let ViewEvent::CurrentChanged(Some(id)) = ev else { return };
                    let Some(value) = this.item_views.get(&s).and_then(|slot| slot.values.get(*id).cloned())
                    else {
                        return;
                    };
                    this.commit_item_value(&s, value, cx);
                });
                self.subscriptions.push(sub);
            }
        }
        if model.read(cx).is_lazy() {
            let (uid, name) = (slot.0.clone(), slot.1.clone());
            let sub = cx.subscribe_in(&model, window, move |this, model, ev: &ModelEvent, _window, cx| {
                let ModelEvent::FetchRows { first, count } = *ev else { return };
                // A failed read leaves the rows asked for: drawn empty, not
                // asked again every frame.
                let Ok(w) = this.canvas.table_window(&uid, &name, first, Some(count)) else { return };
                let rows: Vec<Vec<ItemValue>> = w["cells"]
                    .as_array()
                    .map(|r| {
                        r.iter()
                            .map(|r| {
                                r.as_array().map(|c| c.iter().map(item_value).collect()).unwrap_or_default()
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                model.update(cx, |m, cx| {
                    m.fill_rows(first, rows);
                    cx.notify();
                });
            });
            self.subscriptions.push(sub);
        }
        let shown = f.value.clone();
        let slot_state = ItemSlot {
            shown,
            widget: f.widget.clone(),
            model,
            view: view.clone(),
            values,
            live,
            entry,
            follow: None,
            clear_entry,
        };
        self.item_views.insert(slot, slot_state);
        view
    }

    /// A `list` field: its items in an item view (edited in place), and
    /// when editable a field to add one plus buttons to remove the current
    /// item and move it up or down. `height` fixes the box.
    #[allow(clippy::too_many_arguments)]
    fn list_box(
        &mut self,
        id: String,
        uid: &str,
        f: &Field,
        place: &str,
        height: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = self.item_view_for(uid, f, place, window, cx);
        let slot = (uid.to_string(), f.name.clone().unwrap_or_default(), place.to_string());
        let mut col = div().w_full().h(height).flex().flex_col().gap_1().debug_selector(sel(id.clone()));
        col = col.child(div().flex_1().min_h_0().debug_selector(sel(format!("{id}:items"))).child(view));
        let Some(entry) = self.list_entry_for(&slot, window, cx) else { return col.into_any_element() };
        let button = |this: &Self, name: &str, label: &str, op: ListOp, cx: &mut Context<Self>| {
            let s = slot.clone();
            this.stepper(format!("{id}:{name}"), label, move |w, cx| w.list_edit(&s, op, cx), cx)
        };
        let row = div()
            .flex()
            .gap_1()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .h(gpui_kit::rems(1.5))
                    .debug_selector(sel(format!("{id}:entry")))
                    .child(self.line_edit(format!("{id}:entry:edit"), &entry, true, cx).fill()),
            )
            .child(button(self, "add", "+", ListOp::Add, cx))
            .child(button(self, "remove", "\u{2212}", ListOp::Remove, cx))
            .child(button(self, "up", "\u{2191}", ListOp::Move(-1), cx))
            .child(button(self, "down", "\u{2193}", ListOp::Move(1), cx));
        let row = match &f.widget {
            Widget::List { browse, .. } if !browse.is_empty() => {
                row.child(button(self, "browse", "\u{2026}", ListOp::Browse, cx))
            }
            _ => row,
        };
        col.child(row).into_any_element()
    }

    /// The add field of the `list` view in *slot* (none: not editable),
    /// kept across rebuilds of the view; Enter adds its text.
    fn list_entry_for(
        &mut self,
        slot: &(String, String, String),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<InputState>> {
        let s = self.item_views.get_mut(slot)?;
        let Widget::List { placeholder, editable: true, .. } = &s.widget else { return None };
        if !s.live {
            return None;
        }
        if let Some(entry) = s.entry.clone() {
            if std::mem::take(&mut s.clear_entry) {
                entry.update(cx, |e, cx| e.set_value("", window, cx));
            }
            return Some(entry);
        }
        let placeholder = placeholder.clone();
        let entry = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sl = slot.clone();
        let sub = cx.subscribe_in(&entry, window, move |this, _e, ev: &InputEvent, _window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.list_edit(&sl, ListOp::Add, cx);
            }
        });
        self.subscriptions.push(sub);
        s.entry = Some(entry.clone());
        Some(entry)
    }

    /// Add the entry's text to, remove the current item from, or move the
    /// current item in the `list` field of *slot*.
    pub fn list_edit(&mut self, slot: &(String, String, String), op: ListOp, cx: &mut Context<Self>) {
        if op == ListOp::Browse {
            self.browse_list(slot, cx);
            return;
        }
        let Some(f) = self
            .canvas
            .form(&slot.0)
            .and_then(|form| form.fields.into_iter().find(|f| f.name.as_deref() == Some(&slot.1)))
        else {
            return;
        };
        let Some(s) = self.item_views.get_mut(slot) else { return };
        let mut items = list_items(&f.value);
        let current = s.view.read(cx).current().filter(|&i| i < items.len());
        match op {
            ListOp::Add => {
                let Some(entry) = &s.entry else { return };
                let text = entry.read(cx).value().trim().to_string();
                if text.is_empty() {
                    return;
                }
                items.push(text);
                s.follow = Some(items.len() - 1);
                s.clear_entry = true;
            }
            ListOp::Remove => {
                let Some(i) = current else { return };
                items.remove(i);
                s.follow = (!items.is_empty()).then(|| i.min(items.len() - 1));
            }
            ListOp::Move(step) => {
                let Some(i) = current else { return };
                let to = i as i64 + step;
                if to < 0 || to >= items.len() as i64 {
                    return;
                }
                items.swap(i, to as usize);
                s.follow = Some(to as usize);
            }
            ListOp::Browse => return,
        }
        self.edit_field(&slot.0, &f, json!(items), cx);
    }

    /// A `list`'s browse button: the system's dialog for a file or a folder
    /// (the list's `browse`), then [`Self::list_add_path`] with the choice.
    fn browse_list(&mut self, slot: &(String, String, String), cx: &mut Context<Self>) {
        let Some(Widget::List { browse, .. }) = self.item_views.get(slot).map(|s| s.widget.clone()) else {
            return;
        };
        let folder = browse == "folder";
        let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: Some(if folder { "Select Folder" } else { "Select File" }.into()),
        });
        let sl = slot.clone();
        cx.spawn(async move |this, cx| {
            let chosen = rx.await.ok().and_then(Result::ok).flatten().and_then(|p| p.into_iter().next());
            let Some(path) = chosen else { return };
            let text = path.to_string_lossy().replace('\\', "/");
            let _ = this.update(cx, |w, cx| w.list_add_path(&sl, &text, cx));
        })
        .detach();
    }

    /// Add *path* as the last item of the `list` field of *slot*, unless it
    /// is there already (a browsed folder list keeps each folder once).
    pub fn list_add_path(&mut self, slot: &(String, String, String), path: &str, cx: &mut Context<Self>) {
        let Some(f) = self
            .canvas
            .form(&slot.0)
            .and_then(|form| form.fields.into_iter().find(|f| f.name.as_deref() == Some(&slot.1)))
        else {
            return;
        };
        let mut items = list_items(&f.value);
        let path = path.trim();
        if path.is_empty() || items.iter().any(|i| i == path) {
            return;
        }
        items.push(path.to_string());
        if let Some(s) = self.item_views.get_mut(slot) {
            s.follow = Some(items.len() - 1);
        }
        self.edit_field(&slot.0, &f, json!(items), cx);
    }

    /// Commit *value* from the item view in *slot*: the field's new value,
    /// which the view already shows (so it is not built again).
    /// A permission tree's two listeners: a folder opened for the first
    /// time is listed (`fs.list`), and, when *live*, a click on a box
    /// cycles that path's mode within its ceiling, repaints every box from
    /// the rules and sends them.
    fn watch_permission_tree(
        &mut self,
        slot: &(String, String, String),
        model: &Entity<ItemModel>,
        live: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = slot.clone();
        let sub = cx.observe_in(model, window, move |this, model, _window, cx| {
            let Some(held) = this.item_views.get(&s) else { return };
            let opened: Vec<(NodeId, String)> = {
                let m = model.read(cx);
                held.values
                    .iter()
                    .enumerate()
                    .filter_map(|(id, v)| {
                        let J::String(path) = v else { return None };
                        let n = m.node(id)?;
                        let unlisted =
                            n.children.first().is_some_and(|c| held.values.get(*c).is_none_or(J::is_null));
                        (n.expanded && unlisted).then(|| (id, path.clone()))
                    })
                    .collect()
            };
            let key = (s.0.clone(), s.1.clone());
            let saved = this.tree_open.get(&key).cloned().unwrap_or_default();
            for (id, path) in opened {
                // A folder that cannot be listed shows empty, and is not
                // asked again.
                let entries = this.canvas.list_folder(&s.0, &s.1, &path).unwrap_or_default();
                let Some(held) = this.item_views.get_mut(&s) else { return };
                let Widget::PermissionTree { scope } = &held.widget else { return };
                let (ceiling, shown, live) = (scope.ceiling.clone(), held.shown.clone(), held.live);
                let values = &mut held.values;
                let canvas = &mut this.canvas;
                model.update(cx, |m, cx| {
                    fill_folder(m, values, id, entries);
                    // Its folders another place has open, open here too.
                    open_saved(canvas, &s.0, &s.1, m, values, id, &saved);
                    paint_permissions(m, values, &shown, ceiling.as_ref(), live);
                    cx.notify();
                });
            }
            // What is open here now, for every other place to open too.
            let Some(held) = this.item_views.get(&s) else { return };
            let open = open_folders(model.read(cx), &held.values, &saved);
            if open == saved {
                return;
            }
            this.tree_open.insert(key, open.clone());
            let others: Vec<(Entity<ItemModel>, Vec<J>)> = this
                .item_views
                .iter()
                .filter(|(k, _)| k.0 == s.0 && k.1 == s.1 && k.2 != s.2)
                .map(|(_, o)| (o.model.clone(), o.values.clone()))
                .collect();
            for (other, values) in others {
                other.update(cx, |m, cx| {
                    let mut changed = false;
                    for (id, v) in values.iter().enumerate() {
                        let J::String(path) = v else { continue };
                        let Some(n) = m.node(id) else { continue };
                        let want = open.is_open(path, m.children(None).contains(&id));
                        if n.expanded != want && !n.children.is_empty() {
                            m.set_expanded(id, want);
                            changed = true;
                        }
                    }
                    // Its observer lists what opened unlisted.
                    if changed {
                        cx.notify();
                    }
                });
            }
        });
        self.subscriptions.push(sub);
        if !live {
            return;
        }
        let s = slot.clone();
        let sub = cx.subscribe_in(model, window, move |this, model, ev: &ModelEvent, _window, cx| {
            let ModelEvent::Checked { node, .. } = ev else { return };
            let Some(held) = this.item_views.get(&s) else { return };
            let Some(J::String(path)) = held.values.get(*node).cloned() else { return };
            let Widget::PermissionTree { scope } = &held.widget else { return };
            let ceiling = scope.ceiling.clone();
            let modes = permissions::click(&permissions::modes_of(&held.shown), ceiling.as_ref(), &path);
            let value = permissions::entries_of(&modes);
            let values = held.values.clone();
            model.update(cx, |m, cx| {
                paint_permissions(m, &values, &value, ceiling.as_ref(), true);
                cx.notify();
            });
            this.commit_item_value(&s, value, cx);
        });
        self.subscriptions.push(sub);
    }

    fn commit_item_value(&mut self, slot: &(String, String, String), value: J, cx: &mut Context<Self>) {
        let Some(f) = self
            .canvas
            .form(&slot.0)
            .and_then(|form| form.fields.into_iter().find(|f| f.name.as_deref() == Some(&slot.1)))
        else {
            return;
        };
        let value = f.widget_value(&value);
        if let Some(s) = self.item_views.get_mut(slot) {
            s.shown = value.clone();
        }
        if value != f.value {
            self.edit_field(&slot.0, &f, value, cx);
        }
        cx.notify();
    }

    /// The item model of tree or table field (*uid*, *name*) at *place*.
    pub fn item_model(&self, uid: &str, name: &str, place: &str) -> Option<Entity<ItemModel>> {
        self.item_views.get(&(uid.to_string(), name.to_string(), place.to_string())).map(|s| s.model.clone())
    }

    /// Every place tree or table field (*uid*, *name*) shows in: `node`,
    /// and each panel's key.
    pub fn item_places(&self, uid: &str, name: &str) -> Vec<String> {
        self.item_views.keys().filter(|k| k.0 == uid && k.1 == name).map(|k| k.2.clone()).collect()
    }

    /// The item view of tree or table field (*uid*, *name*) at *place*.
    pub fn item_view(&self, uid: &str, name: &str, place: &str) -> Option<Entity<ItemView>> {
        self.item_views.get(&(uid.to_string(), name.to_string(), place.to_string())).map(|s| s.view.clone())
    }

    /// A number field (*uid*, *f*) as lace's `QSpinBox`: typed into through
    /// the field's own text box (`input_for`, which the field menu edits),
    /// and stepped by its up/down buttons, the wheel and the arrow keys. It
    /// keeps the field's range, step, decimals and suffix; an Int has no
    /// decimals.
    fn spin_box(
        &mut self,
        id: String,
        uid: &str,
        f: &Field,
        place: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (min, max, step, decimals, suffix, is_int) = match &f.widget {
            Widget::Float { decimals, minimum, maximum, step, suffix } => {
                (*minimum, *maximum, *step, *decimals as usize, suffix.clone(), false)
            }
            Widget::Int { minimum, maximum, step, suffix } => {
                (*minimum as f64, *maximum as f64, *step as f64, 0, suffix.clone(), true)
            }
            _ => return div().into_any_element(),
        };
        self.ensure_lace(cx);
        let state = self.input_for(uid, f, place, window, cx);
        let handle = cx.entity().downgrade();
        let (u, field) = (uid.to_string(), f.clone());
        let spin = SpinBox::new(SharedString::from(id), f.value.as_f64().unwrap_or(0.0));
        // In a node it fills a row sized in rems, so it zooms with the node.
        let spin = if place == "node" { spin.fill() } else { spin };
        spin.input(&state)
            .range(min, max)
            .step(step)
            .decimals(decimals)
            .suffix(suffix)
            .disabled(!f.enabled)
            .on_change(move |v, _, cx| {
                let value = if is_int { json!(v.round() as i64) } else { json!(v) };
                let _ = handle.update(cx, |w, cx| w.edit_field(&u, &field, value, cx));
            })
            .into_any_element()
    }

    /// Lace's widget style, for the LaceStyle controls (installed with the
    /// theme; a window made without one gets the current theme's here), and
    /// Weave's icon sets: the menu icons first, then the control icons, as
    /// Qt's menus look a stem up.
    fn ensure_lace(&self, cx: &mut Context<Self>) {
        if !cx.has_global::<lace_widgets::LaceStyle>() {
            let chrome = &self.theme.chrome;
            lace_widgets::install(
                lace_widgets::LaceStyle::new(chrome, &lace_gpui::engine::build(chrome)),
                cx,
            );
        }
        if !cx.has_global::<lace_widgets::icons::Icons>() {
            use lace_widgets::icons::{IconSet, register};
            register(IconSet::from_static("weave-menu", icons::MENU_ICONS), cx);
            register(IconSet::from_static("weave-widget", icons::WIDGET_ICONS), cx);
        }
    }

    /// A choice field (*uid*, *f*) as lace's `QComboBox`: a button face with
    /// a drop-down chevron. It holds no state of its own: each render shows
    /// the field's value, so a pick never goes stale.
    fn combo_box(
        &self,
        id: String,
        uid: &str,
        f: &Field,
        items: &[(String, Option<J>)],
        cx: &mut Context<Self>,
    ) -> ComboBox {
        self.ensure_lace(cx);
        let current = f.value.as_i64().filter(|i| *i >= 0).map(|i| i as usize);
        let handle = cx.entity().downgrade();
        let (u, field) = (uid.to_string(), f.clone());
        ComboBox::new(SharedString::from(id), items.iter().map(|(t, _)| SharedString::from(t.clone())))
            .selected(current)
            .disabled(!f.enabled)
            .on_select(move |i, _, cx| {
                if current != Some(i) {
                    let _ = handle.update(cx, |w, cx| w.edit_field(&u, &field, json!(i), cx));
                }
            })
    }

    /// Lace's `QPushButton` labelled *label*, with the icon (and tint) Qt's
    /// `SyncButton` gives that label, if any.
    fn push_button(
        &self,
        id: impl Into<SharedString>,
        label: &str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> PushButton {
        self.ensure_lace(cx);
        lace_button(id, label).disabled(!enabled)
    }

    /// An icon-only Lace button (Qt's `SyncButton(show_label=False)`) for
    /// *action* (a `SEMANTIC_MAP` label), *tip* shown on hover.
    fn icon_button(
        &self,
        id: String,
        action: &str,
        tip: &str,
        enabled: bool,
        on: impl Fn(&mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_lace(cx);
        let mut button = PushButton::new(ElementId::Name(SharedString::from(format!("{id}:button"))), "")
            .min_width(0.0)
            .disabled(!enabled)
            .on_click(on);
        if let Some(glyph) = label_glyph(action) {
            button = button.icon(glyph);
        }
        let tip = SharedString::from(tip.to_string());
        div()
            .id(SharedString::from(id.clone()))
            .flex_none()
            .w(px(30.0))
            .debug_selector(sel(id))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(button)
            .into_any_element()
    }

    /// Lace's `QLineEdit` over *state*.
    fn line_edit(
        &self,
        id: String,
        state: &Entity<InputState>,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> LineEdit {
        self.ensure_lace(cx);
        LineEdit::new(ElementId::Name(SharedString::from(id)), state).disabled(!enabled)
    }

    /// A bool field (*uid*, *f*) as lace's `QCheckBox`.
    fn check_box(&self, id: String, uid: &str, f: &Field, text: &str, cx: &mut Context<Self>) -> CheckBox {
        self.ensure_lace(cx);
        let handle = cx.entity().downgrade();
        let (u, field) = (uid.to_string(), f.clone());
        let check = CheckBox::new(SharedString::from(id));
        let check = if text.is_empty() { check } else { check.label(text.to_string()) };
        check.checked(f.value.as_bool().unwrap_or(false)).disabled(!f.enabled).on_change(move |v, _, cx| {
            let on = v == CheckState::Checked;
            let _ = handle.update(cx, |w, cx| w.edit_field(&u, &field, json!(on), cx));
        })
    }

    fn tool(
        &self,
        id: &str,
        label: &str,
        on: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let handle = cx.entity().downgrade();
        let button = self.push_button(format!("tool:{id}"), label, true, cx).on_click(move |window, cx| {
            let _ = handle.update(cx, |w, cx| {
                on(w, cx);
                w.focus_canvas(window, cx);
            });
        });
        div().debug_selector(sel(format!("tool:{id}"))).child(button).into_any_element()
    }

    fn stepper(
        &self,
        id: String,
        label: &str,
        on: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let handle = cx.entity().downgrade();
        // Qt's text `QToolButton`.
        self.ensure_lace(cx);
        let button = ToolButton::new(ElementId::Name(SharedString::from(id.clone())), label.to_string())
            .on_click(move |_, cx| {
                let _ = handle.update(cx, |w, cx| on(w, cx));
            });
        div().debug_selector(sel(id)).child(button).into_any_element()
    }

    fn field_row(
        &mut self,
        uid: &str,
        f: &Field,
        prefix: &str,
        place: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !f.visible {
            return None;
        }
        let key = f.name.clone().unwrap_or_else(|| f.kind.clone());
        // Qt's `QFormLayout` rows: each at least a control high, so a spin
        // box's row is as far from the next as a label's or a radio's.
        self.ensure_lace(cx);
        let control = px(cx.global::<lace_widgets::LaceStyle>().control_height);
        // As wide as the panel and no wider, so a wide table scrolls in it.
        let mut row = div()
            .flex()
            .w_full()
            .min_w_0()
            .gap_2()
            .items_center()
            .when(!matches!(f.widget, Widget::Separator), |d| d.min_h(control))
            .debug_selector(sel(format!("{prefix}field:{key}")));
        if let Some(caption) = &f.caption {
            row = row.child(div().min_w(px(80.0)).child(SharedString::from(caption.clone())));
        }
        let uid_s = uid.to_string();
        let handle = cx.entity().downgrade();
        if let Some(renderer) = self.extensions.control_arc(&f.kind) {
            let ctx = self.build_field_ctx(uid, f, place, 1.0, cx);
            let built = renderer.build(&ctx, window, cx);
            if renderer.row_size(f) == RowSize::Tall {
                row = row.items_start();
            }
            row = row.child(div().flex_1().min_w_0().child(built));
            return Some(row.into_any_element());
        }
        row = match &f.widget {
            Widget::Float { .. } | Widget::Int { .. } if f.name.is_some() => {
                let spin = self.spin_box(format!("{prefix}field:{key}:spin"), uid, f, place, window, cx);
                row.child(
                    div().w(px(120.0)).debug_selector(sel(format!("{prefix}field:{key}:input"))).child(spin),
                )
            }
            Widget::Text { multiline: true, .. } if f.name.is_some() => {
                let area = self.text_area_box(
                    format!("{prefix}field:{key}:input"),
                    uid,
                    f,
                    place,
                    px(110.0),
                    window,
                    cx,
                );
                row.items_start().child(div().flex_1().min_w_0().child(area))
            }
            Widget::Text { .. } if f.name.is_some() => {
                let state = self.input_for(uid, f, place, window, cx);
                let edit = self.line_edit(format!("{prefix}field:{key}:edit"), &state, f.enabled, cx).fill();
                row.child(
                    div()
                        .flex_1()
                        .h(gpui_kit::rems(1.5))
                        .debug_selector(sel(format!("{prefix}field:{key}:input")))
                        .child(edit),
                )
            }
            Widget::Path { .. } if f.name.is_some() && f.enabled => {
                row.child(self.path_field(&format!("{prefix}field:{key}"), uid, f, place, window, cx))
            }
            Widget::Markdown | Widget::Display { format: DisplayFormat::Markdown, .. } => {
                let md = self.markdown_box(format!("{prefix}field:{key}:markdown"), uid, f, place, None, cx);
                row.items_start().child(div().flex_1().min_w_0().child(md))
            }
            Widget::Code { .. }
            | Widget::Display { format: DisplayFormat::Code { .. } | DisplayFormat::Diff, .. } => {
                let code =
                    self.code_box(format!("{prefix}field:{key}:code"), uid, f, place, px(150.0), window, cx);
                row.items_start().child(div().flex_1().min_w_0().child(code))
            }
            Widget::Display { format: DisplayFormat::Plot, .. } => {
                let plot = self.plot_box(format!("{prefix}field:{key}:plot"), f, px(180.0), cx);
                row.items_start().child(div().flex_1().min_w_0().child(plot))
            }
            Widget::List { .. } => {
                let list =
                    self.list_box(format!("{prefix}field:{key}:list"), uid, f, place, px(180.0), window, cx);
                row.items_start().child(div().flex_1().min_w_0().child(list))
            }
            Widget::Tree { .. }
            | Widget::Table { .. }
            | Widget::PermissionTree { .. }
            | Widget::Display { format: DisplayFormat::Table { .. }, .. } => {
                let items =
                    self.item_box(format!("{prefix}field:{key}:items"), uid, f, place, px(180.0), window, cx);
                row.items_start().child(div().flex_1().min_w_0().child(items))
            }
            Widget::Bool { text } => {
                let id = format!("{prefix}field:{key}:toggle");
                let check = self.check_box(id.clone(), uid, f, text, cx);
                row.child(div().debug_selector(sel(id)).child(check))
            }
            // A drop-down, as on the node (Qt's `QComboBox` in both).
            Widget::Choice { items } => {
                let combo = self.combo_box(format!("{prefix}field:{key}:combo"), uid, f, items, cx).fill();
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(control)
                        .debug_selector(sel(format!("{prefix}field:{key}:select")))
                        .child(combo),
                )
            }
            Widget::Action { .. } => {
                let label = f.caption_text();
                let name = key.clone();
                let button = self
                    .push_button(format!("{prefix}field:{key}:press"), &label, f.enabled, cx)
                    .on_click(move |_, cx| {
                        let (u, n) = (uid_s.clone(), name.clone());
                        let _ = handle.update(cx, |w, cx| w.press(&u, &n, cx));
                    });
                row.child(div().debug_selector(sel(format!("{prefix}field:{key}:press"))).child(button))
            }
            Widget::Progress => {
                self.ensure_lace(cx);
                let pct = f.value.as_f64().unwrap_or(0.0) / weave_view::form::PROGRESS_STEPS as f64 * 100.0;
                row.child(
                    div()
                        .w(px(160.0))
                        .debug_selector(sel(format!("{prefix}field:{key}:progress")))
                        .child(ProgressBar::new(pct).disabled(!f.enabled)),
                )
                .child(SharedString::from(format!("{pct:.0}%")))
            }
            Widget::Text { .. }
            | Widget::Path { .. }
            | Widget::Display { .. }
            | Widget::Float { .. }
            | Widget::Int { .. } => row.child(SharedString::from(input_text(f))),
            Widget::Heading { text } => row
                .child(div().font_weight(gpui_kit::FontWeight::BOLD).child(SharedString::from(text.clone()))),
            Widget::Separator => {
                self.ensure_lace(cx);
                row.w_full().child(Separator::horizontal())
            }
            Widget::Dynamic => row.child("(dynamic controls)"),
            Widget::Opaque { class } => {
                let kind_label = if weave_view::form::is_extension_control_kind(&f.kind) {
                    f.kind.as_str()
                } else {
                    class.as_str()
                };
                let fb = self.extensions.resolve_control_or_fallback(kind_label, &f.value);
                row.child(
                    div().flex_1().min_w_0().child(
                        fb.build_element(cx.theme().muted_foreground, &format!("{prefix}field:{key}")),
                    ),
                )
            }
        };
        Some(row.into_any_element())
    }

    /// Panel *key*'s body: the node it shows (the selected one, or the
    /// one it is pinned to or mirrors), its form as kit widgets.
    pub(crate) fn panel_body(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(panel) = self.panels.get(key).cloned() else { return div().into_any_element() };
        let first = key == dock::FIRST_INSPECTOR;
        let prefix = if first { String::new() } else { format!("{key}/") };
        let mut body = div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .debug_selector(sel(if first { "inspector".into() } else { format!("panel:{key}") }));
        let selected: Vec<String> = self.canvas.selection.iter().cloned().collect();
        // A node, or a group (V6's inspector shows a group as its members'
        // forms in its layout).
        let target = self.panel_target(key);
        let group = target
            .as_ref()
            .filter(|u| !self.canvas.graph.nodes.contains_key(u.as_str()))
            .and_then(|u| self.canvas.layout.group(u))
            .cloned();
        let shown = target.clone().filter(|_| group.is_none());
        // The title row: what it shows, then (an inspector) the lock that
        // keeps it on that whatever is selected.
        let title = match (&target, &group) {
            (_, Some(g)) => g.title.clone(),
            (Some(u), None) => self.canvas.graph.nodes.get(u).map_or_else(|| u.clone(), |n| n.title.clone()),
            (None, _) if selected.is_empty() => "Nothing selected".to_string(),
            (None, _) => format!("{} nodes selected", selected.len()),
        };
        let mut title_row = div().flex().items_center().gap_2().min_w_0().child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .when(target.is_some(), |d| d.font_weight(gpui_kit::FontWeight::BOLD))
                .debug_selector(sel(format!("{prefix}panel-title")))
                .child(SharedString::from(title)),
        );
        if let weave_view::panels::PanelKind::Inspector { pinned } = &panel.kind {
            // Qt's pin, as a lock: closed while it keeps what it shows.
            let (action, tip, enabled) = if pinned.is_some() {
                ("icon:lock", "Unlock: follow the selection", true)
            } else {
                ("icon:lock-open", "Lock to what is shown", target.is_some())
            };
            let (handle, k) = (cx.entity().downgrade(), key.to_string());
            title_row = title_row.child(self.icon_button(
                format!("{prefix}pin"),
                action,
                tip,
                enabled,
                move |_, cx| {
                    let k = k.clone();
                    let _ = handle.update(cx, |w, cx| w.toggle_pin(&k, cx));
                },
                cx,
            ));
        }
        body = body.child(title_row);
        // V6's state badge under the title (`PanelHeader.set_state_text`):
        // the state's name, small and grey; a group's, its members' worst.
        let state = match (&group, &target) {
            (Some(g), _) => self.canvas.group_state(&g.uid),
            (None, Some(u)) => self.canvas.graph.nodes.get(u).map(|n| n.state.clone()),
            _ => None,
        };
        if let Some(state) = state {
            body = body.child(
                div()
                    .mt(px(-6.0))
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .debug_selector(sel(format!("{prefix}panel-state")))
                    .child(SharedString::from(state)),
            );
        }
        if let Some(g) = &group {
            body = body.child(self.inspector_group(g, &prefix, key, window, cx));
        }
        if let Some(uid) = &shown {
            if let Some(node) = self.canvas.graph.nodes.get(uid)
                && let Some(e) = &node.error
            {
                body = body.child(div().text_color(cx.theme().danger).child(SharedString::from(e.clone())));
                if node.waiting {
                    body = body.child(
                        div()
                            .debug_selector(sel("inspector:waiting".to_string()))
                            .text_color(cx.theme().muted_foreground)
                            .child(WAITING_NOTE),
                    );
                }
            }
            // The form's rows a control high, closer than the panel's
            // other parts.
            let body_ext = self
                .canvas
                .graph
                .nodes
                .get(uid)
                .and_then(|n| self.extensions.body_arc(&n.kind).map(|b| (n.clone(), b)));
            let full_body =
                body_ext.as_ref().is_some_and(|(_, b)| b.placement() == weave_gpui_ext::BodyPlacement::Full);
            if !full_body {
                let form: Option<Form> = self.canvas.form(uid);
                let mut rows = div().flex().flex_col().w_full().min_w_0().gap_1();
                for mut f in form.map(|f| f.fields).unwrap_or_default() {
                    if let Some(name) = f.name.as_deref() {
                        f.enabled &= !self.field_wired(uid, name);
                    }
                    if let Some(row) = self.field_row(uid, &f, &prefix, key, window, cx) {
                        rows = rows.child(row);
                    }
                }
                body = body.child(self.panel_accented(uid, rows));
            }
            if let Some((node, renderer)) = body_ext {
                let ctx = weave_gpui_ext::BodyCtx::new(
                    node,
                    weave_gpui_ext::BodyPlace::Panel { key: key.to_string() },
                    self.extension_host(cx),
                );
                let built = renderer.build(&ctx, window, cx);
                // Its width is the panel's, never its own: a wide view
                // scrolls inside the panel rather than widening it.
                body = body.child(
                    div().w_full().min_w_0().debug_selector(sel(format!("{prefix}node-body"))).child(built),
                );
            }
        }
        // Inputs of nodes no longer shown here are dropped.
        let kept: Vec<String> =
            group.as_ref().map_or_else(|| shown.iter().cloned().collect(), |g| g.members.clone());
        self.inputs.retain(|(u, _, place), _| place != key || kept.contains(u));
        self.markdown_edits.retain(|(u, _, place), _| place != key || kept.contains(u));
        self.code_editors.retain(|(u, _, place), _| place != key || kept.contains(u));
        self.text_areas.retain(|(u, _, place), _| place != key || kept.contains(u));
        self.item_views.retain(|(u, _, place), _| place != key || kept.contains(u));
        body.into_any_element()
    }

    /// Node *uid*'s panel *rows*, in its header colour when
    /// [`panel_accent`](Self::panel_accent) is on.
    fn panel_accented(&self, uid: &str, rows: gpui_kit::Div) -> AnyElement {
        match self.canvas.graph.nodes.get(uid).filter(|_| self.panel_accent) {
            Some(n) => lace_widgets::with_accent(self.theme.header(n.color), rows).into_any_element(),
            None => rows.into_any_element(),
        }
    }

    /// Group *g* in a panel (V6's group inspector): each member's form in a
    /// pane, laid out as the group is, in Lace's restacking splitters
    /// (Weave's `WeaveSplitter`: a split too cramped its own way turns the
    /// other, and turns back only with 30 px to spare).
    fn inspector_group(
        &mut self,
        g: &weave_view::GroupBox,
        prefix: &str,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = format!("{prefix}group:{}", g.uid);
        let layout = g.spec.layout.clone();
        let inner = self.inspector_split(&layout, &id, &[], g, prefix, key, window, cx);
        div().flex_1().min_h_0().w_full().debug_selector(sel(id)).child(inner).into_any_element()
    }

    /// One split (or pane) of [`inspector_group`](Self::inspector_group) at *path*.
    #[allow(clippy::too_many_arguments)]
    fn inspector_split(
        &mut self,
        split: &weave_view::group::Split,
        id: &str,
        path: &[usize],
        g: &weave_view::GroupBox,
        prefix: &str,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use weave_view::group::{GUTTER, Split, natural};
        // A pane's least size: its form, under a caption row.
        let least: HashMap<String, (f64, f64)> = g
            .members
            .iter()
            .filter_map(|u| {
                self.canvas
                    .graph
                    .nodes
                    .get(u)
                    .map(|n| (u.clone(), (n.form_width.max(120.0), 24.0 + n.form_height)))
            })
            .collect();
        let leaf = |u: &str| least.get(u).copied().unwrap_or((0.0, 0.0));
        match split {
            Split::Leaf(member) => {
                let title =
                    self.canvas.graph.nodes.get(member).map_or_else(|| member.clone(), |n| n.title.clone());
                let member_prefix = format!("{prefix}{member}/");
                let mut rows = div().flex().flex_col().w_full().min_w_0().gap_1();
                for mut f in self.canvas.form(member).map(|f| f.fields).unwrap_or_default() {
                    if let Some(name) = f.name.as_deref() {
                        f.enabled &= !self.field_wired(member, name);
                    }
                    if let Some(row) = self.field_row(member, &f, &member_prefix, key, window, cx) {
                        rows = rows.child(row);
                    }
                }
                div()
                    .id(SharedString::from(format!("{id}/pane:{member}")))
                    .size_full()
                    .overflow_y_scroll()
                    .p_1()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .debug_selector(sel(format!("{prefix}group-pane:{member}")))
                    .child(
                        div()
                            .text_color(cx.theme().muted_foreground)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(SharedString::from(title)),
                    )
                    .child(self.panel_accented(member, rows))
                    .into_any_element()
            }
            Split::Split { horizontal, sizes, children } => {
                let sizes_of: Vec<(f64, f64)> = children.iter().map(|c| natural(c, &leaf)).collect();
                let gutters = GUTTER * children.len().saturating_sub(1) as f64;
                let across: f64 = sizes_of.iter().map(|s| s.0).sum::<f64>() + gutters;
                let down: f64 = sizes_of.iter().map(|s| s.1).sum::<f64>() + gutters;
                let sid =
                    format!("{id}/{}", path.iter().map(|i| i.to_string()).collect::<Vec<_>>().join("."));
                // Lace's default hysteresis is Weave's 30 px.
                let mut s = lace_widgets::controls::Splitter::new(ElementId::Name(SharedString::from(sid)));
                s = if *horizontal {
                    // Side by side: stacks when too narrow for them.
                    s.restack(across as f32)
                } else {
                    // Stacked: side by side when too short, where they fit across.
                    s.vertical().restack(down as f32).restack_across(across as f32)
                };
                for (i, c) in children.iter().enumerate() {
                    let mut p = path.to_vec();
                    p.push(i);
                    let pane = self.inspector_split(c, id, &p, g, prefix, key, window, cx);
                    let stretch = sizes.get(i).copied().filter(|v| *v > 0).unwrap_or(1) as f32;
                    s = s.pane(pane, stretch);
                }
                s.into_any_element()
            }
        }
    }

    /// One field of a node's form, drawn in the node's body the way the Qt
    /// node lays out its widgets: a caption and the kit widget, a row each.
    fn node_field(
        &mut self,
        uid: &str,
        f: &Field,
        g: RowGeometry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let RowGeometry { zoom: z, extra, column } = g;
        if !f.visible {
            return None;
        }
        // A field that backs an input greys out while a wire feeds it.
        let wired = f.name.as_deref().is_some_and(|name| self.field_wired(uid, name));
        let mut f = f.clone();
        f.enabled &= !wired;
        let f = &f;
        let t = self.theme.clone();
        let key = f.name.clone().unwrap_or_else(|| f.kind.clone());
        let id = format!("node-field:{uid}:{key}");
        let ext_renderer = self.extensions.control_arc(&f.kind);
        let row_sz = ext_renderer.as_ref().map_or_else(|| f.row_size(), |r| r.row_size(f));
        // Rows grow with the central font size; a tall row also takes
        // `extra`, its share of a sized node's room beyond its form.
        let fs = self.font_scale;
        let tall_h = (TALL_ROW as f32 * fs + extra) * z;
        // An extension control says how tall it is; its row grows to hold it
        // rather than centring it in a field row, which would hang out of the
        // node above and below.
        let ext_h = ext_renderer.as_ref().map(|r| r.preferred_height(f));
        let base_h = match ext_h.filter(|h| *h > 0.0) {
            Some(h) => h as f32,
            None if row_sz == RowSize::Tall => TALL_ROW as f32,
            None => FIELD_ROW as f32,
        };
        let row_h = px((base_h * fs + if row_sz == RowSize::Tall { extra } else { 0.0 }) * z);
        let row = div()
            .flex()
            .items_center()
            .gap(px(6.0 * z))
            .h(row_h)
            .w_full()
            .text_size(px(12.0 * z * self.font_scale))
            .text_color(hsla(t.body_text))
            .debug_selector(sel(id.clone()));
        // Qt's `QFormLayout`: every caption in one column, `column` wide,
        // so the widgets beside them line up.
        let caption = |row: gpui_kit::Div, f: &Field| match &f.caption {
            Some(c) if f.in_caption_column() => row.child(
                div().flex_none().w(column).whitespace_nowrap().child(SharedString::from(caption_text(c))),
            ),
            Some(c) if !c.is_empty() => {
                row.child(div().flex_none().child(SharedString::from(caption_text(c))))
            }
            _ => row,
        };
        let uid_s = uid.to_string();
        let handle = cx.entity().downgrade();
        let el = if let Some(renderer) = ext_renderer {
            let ctx = self.build_field_ctx(uid, f, "node", z, cx);
            let built = renderer.build(&ctx, window, cx);
            // A custom control is never centred in its row, and never spills
            // past it: the row starts at its top and clips what would hang out.
            caption(row.items_start().overflow_hidden(), f)
                .child(div().flex_1().h_full().min_w_0().overflow_hidden().child(built))
                .into_any_element()
        } else {
            match &f.widget {
                Widget::Separator => div()
                    .h(px((SEPARATOR_ROW as f32) * fs * z))
                    .w_full()
                    .flex()
                    .items_center()
                    .child({
                        self.ensure_lace(cx);
                        Separator::horizontal()
                    })
                    .into_any_element(),
                Widget::Float { .. } | Widget::Int { .. } if f.name.is_some() && f.enabled => {
                    let spin = self.spin_box(format!("{id}:spin"), uid, f, "node", window, cx);
                    caption(row, f)
                        .child(
                            div()
                                .flex_1()
                                .h(gpui_kit::rems(1.5))
                                .debug_selector(sel(format!("{id}:input")))
                                .child(spin),
                        )
                        .into_any_element()
                }
                Widget::Text { multiline: true, .. } if f.name.is_some() && f.enabled => {
                    let h = px(tall_h - 6.0 * fs * z);
                    let area = self.text_area_box(format!("{id}:input"), uid, f, "node", h, window, cx);
                    caption(row.items_start(), f)
                        .child(div().flex_1().min_w_0().child(area))
                        .into_any_element()
                }
                Widget::Text { .. } if f.name.is_some() && f.enabled => {
                    let state = self.input_for(uid, f, "node", window, cx);
                    let edit = self.line_edit(format!("{id}:edit"), &state, f.enabled, cx).fill();
                    caption(row, f)
                        .child(
                            div()
                                .flex_1()
                                .h(gpui_kit::rems(1.5))
                                .debug_selector(sel(format!("{id}:input")))
                                .child(edit),
                        )
                        .into_any_element()
                }
                Widget::Path { .. } if f.name.is_some() && f.enabled => {
                    let path = self.path_field(&id, uid, f, "node", window, cx);
                    caption(row, f).child(path).into_any_element()
                }
                Widget::Markdown | Widget::Display { format: DisplayFormat::Markdown, .. } => {
                    let h = px(tall_h - 6.0 * fs * z);
                    let md = self.markdown_box(format!("{id}:markdown"), uid, f, "node", Some(h), cx);
                    caption(row.items_start(), f).child(div().flex_1().min_w_0().child(md)).into_any_element()
                }
                Widget::Code { .. }
                | Widget::Display { format: DisplayFormat::Code { .. } | DisplayFormat::Diff, .. } => {
                    let h = px(tall_h - 6.0 * fs * z);
                    let code = self.code_box(format!("{id}:code"), uid, f, "node", h, window, cx);
                    caption(row.items_start(), f)
                        .child(div().flex_1().min_w_0().child(code))
                        .into_any_element()
                }
                Widget::Display { format: DisplayFormat::Plot, .. } => {
                    let h = px(tall_h - 6.0 * fs * z);
                    let plot = self.plot_box(format!("{id}:plot"), f, h, cx);
                    caption(row.items_start(), f)
                        .child(div().flex_1().min_w_0().child(plot))
                        .into_any_element()
                }
                Widget::List { .. } => {
                    let h = px(tall_h - 6.0 * fs * z);
                    let list = self.list_box(format!("{id}:list"), uid, f, "node", h, window, cx);
                    caption(row.items_start(), f)
                        .child(div().flex_1().min_w_0().child(list))
                        .into_any_element()
                }
                Widget::Tree { .. }
                | Widget::Table { .. }
                | Widget::PermissionTree { .. }
                | Widget::Display { format: DisplayFormat::Table { .. }, .. } => {
                    let h = px(tall_h - 6.0 * fs * z);
                    let items = self.item_box(format!("{id}:items"), uid, f, "node", h, window, cx);
                    caption(row.items_start(), f)
                        .child(div().flex_1().min_w_0().child(items))
                        .into_any_element()
                }
                Widget::Choice { items } => {
                    // It fills a row sized in rems, so it zooms with the node,
                    // as the spin box does.
                    let combo = self.combo_box(format!("{id}:combo"), uid, f, items, cx).fill();
                    caption(row, f)
                        .child(
                            div()
                                .flex_1()
                                .h(gpui_kit::rems(1.5))
                                .debug_selector(sel(format!("{id}:select")))
                                .child(combo),
                        )
                        .into_any_element()
                }
                Widget::Bool { text } => {
                    let check = self.check_box(format!("{id}:toggle"), uid, f, text, cx);
                    caption(row, f)
                        .child(div().debug_selector(sel(format!("{id}:toggle"))).child(check))
                        .into_any_element()
                }
                Widget::Action { .. } => {
                    let name = key.clone();
                    row.child(
                        div()
                            .flex_1()
                            .h(gpui_kit::rems(1.5))
                            .debug_selector(sel(format!("{id}:press")))
                            .child(
                                self.push_button(format!("{id}:press"), &f.caption_text(), f.enabled, cx)
                                    .fill()
                                    .on_click(move |_, cx| {
                                        let (u, n) = (uid_s.clone(), name.clone());
                                        let _ = handle.update(cx, |w, cx| w.press(&u, &n, cx));
                                    }),
                            ),
                    )
                    .into_any_element()
                }
                Widget::Progress => {
                    self.ensure_lace(cx);
                    let pct =
                        f.value.as_f64().unwrap_or(0.0) / weave_view::form::PROGRESS_STEPS as f64 * 100.0;
                    row.child(
                        div()
                            .flex_1()
                            .debug_selector(sel(format!("{id}:progress")))
                            .child(ProgressBar::new(pct).disabled(!f.enabled)),
                    )
                    .into_any_element()
                }
                Widget::Heading { text } => row
                    .font_weight(FontWeight::BOLD)
                    .child(SharedString::from(text.clone()))
                    .into_any_element(),
                // Read-only values (a disabled spin box, a display): the
                // caption in its column, the value muted in the field's.
                Widget::Text { .. }
                | Widget::Path { .. }
                | Widget::Display { .. }
                | Widget::Float { .. }
                | Widget::Int { .. } => {
                    let muted = hsla(mix_rgb(t.body_text, t.body_bg, 0.55, 255));
                    caption(row, f)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(muted)
                                .child(SharedString::from(input_text(f))),
                        )
                        .into_any_element()
                }
                Widget::Dynamic => row.child("(dynamic controls)").into_any_element(),
                Widget::Opaque { class } => {
                    let kind_label = if weave_view::form::is_extension_control_kind(&f.kind) {
                        f.kind.as_str()
                    } else {
                        class.as_str()
                    };
                    let fb = self.extensions.resolve_control_or_fallback(kind_label, &f.value);
                    let muted = hsla(mix_rgb(t.body_text, t.body_bg, 0.55, 255));
                    caption(row, f)
                        .child(div().flex_1().min_w_0().child(fb.build_element(muted, &id)))
                        .into_any_element()
                }
            }
        };
        Some(el)
    }

    /// A port as the Qt canvas paints it: a half circle on the node's edge
    /// while it is free, a full one (or split with the feeding type's
    /// colour) once wired, and an inner dot from the node's outline.
    fn port_element(
        &self,
        spot: &weave_view::geometry::PortSpot,
        r: &Rect,
        outline: Rgba,
        wire: PortWire,
    ) -> AnyElement {
        let t = &self.theme;
        let vp = self.canvas.viewport;
        let z = vp.zoom as f32;
        let node = self.canvas.graph.nodes.get(&spot.node);
        let port = node.and_then(|n| {
            let side = if spot.output { &n.outputs } else { &n.inputs };
            side.iter().find(|p| p.name == spot.name)
        });
        let datatype = port.map(|p| p.datatype.as_str()).unwrap_or("any");
        let overlay = node.map_or([0; 4], |n| state_visual(&n.state, n.error.is_some()).0);
        // Qt's `set_connection_state`: the port a wire would end on is
        // brighter (`compatible_brightness`, `compatible_saturation`), one
        // it cannot reach darker and faded (`incompatible_*`).
        let lit = |c: Rgba| match wire {
            PortWire::Plain => c,
            PortWire::Snapped => highlight(c, 40, 30),
            PortWire::Unreachable => highlight(c, -60, -60),
        };
        let own = lit(blend(t.port_color(datatype), overlay));
        let connected = port.is_some_and(|p| p.connected);
        // An input fed by another type shows both colours.
        let feeding = if connected && !spot.output {
            self.canvas
                .graph
                .wires
                .iter()
                .find(|w| w.dst == spot.node && w.input == spot.name)
                .and_then(|w| {
                    self.canvas.graph.nodes.get(&w.src)?.outputs.iter().find(|p| p.name == w.output)
                })
                .map(|p| p.datatype.clone())
                .filter(|d| !d.eq_ignore_ascii_case(datatype))
        } else {
            None
        };
        let s = vp.to_screen(spot.at);
        let rad = (t.geometry.port_radius as f32 * z).max(3.0);
        let inner_r = (t.geometry.port_inner_radius as f32 * z).max(1.5);
        let base = highlight(outline, 50, 0);
        let inner = match wire {
            PortWire::Snapped => highlight(base, 66, 20),
            PortWire::Unreachable => highlight(base, -60, -60),
            PortWire::Plain if connected => highlight(base, 50, 0),
            PortWire::Plain => base,
        };
        // Free: the half inside the node (an output's left, an input's
        // right); wired: the whole disc, split when fed by another type.
        let halves: Vec<(Option<bool>, Rgba)> = match (connected, feeding) {
            (false, _) => vec![(Some(!spot.output), own)],
            (true, Some(other)) => {
                vec![(Some(true), own), (Some(false), lit(blend(t.port_color(&other), overlay)))]
            }
            (true, None) => vec![(None, own)],
        };
        // Discs are GPUI quads (an antialiased SDF, unlike a tessellated
        // path); GPUI rounds a quad's bounds out to whole pixels, so the
        // port is placed on whole pixels and its sizes kept whole.
        let rad = rad.round();
        let inner_r = inner_r.round();
        let d = rad * 2.0;
        let disc = |c: Rgba| div().absolute().top_0().size(px(d)).rounded_full().bg(hsla(c));
        let mut el = div()
            .absolute()
            .left(px(((s.x - r.x) as f32 - rad).round()))
            .top(px(((s.y - r.y) as f32 - rad).round()))
            .size(px(d))
            .opacity(if wire == PortWire::Unreachable { 0.67 } else { 1.0 })
            .debug_selector(sel(format!(
                "port:{}:{}:{}",
                spot.node,
                if spot.output { "out" } else { "in" },
                spot.name
            )));
        for (half, color) in halves {
            el = el.child(match half {
                None => disc(color).left_0().into_any_element(),
                // A half: the whole disc, clipped to that side.
                Some(right) => div()
                    .absolute()
                    .top_0()
                    .left(px(if right { rad } else { 0.0 }))
                    .w(px(rad))
                    .h(px(d))
                    .overflow_hidden()
                    .child(disc(color).left(px(if right { -rad } else { 0.0 })))
                    .into_any_element(),
            });
        }
        el = el.child(
            div()
                .absolute()
                .left(px(rad - inner_r))
                .top(px(rad - inner_r))
                .size(px(inner_r * 2.0))
                .rounded_full()
                .bg(hsla(inner)),
        );
        el.into_any_element()
    }

    /// A minimized node's summary port on one side (Qt's `_summary_input`
    /// / `_summary_output`): one disc where that side's ports meet, in the
    /// summary port type's colour, whole once any of them is wired. It
    /// takes no wire; hovering it lists the ports it stands for.
    fn summary_port_element(
        &self,
        uid: &str,
        at: Point,
        output: bool,
        ports: &[weave_view::graph::PortView],
        r: &Rect,
        outline: Rgba,
    ) -> AnyElement {
        let t = &self.theme;
        let z = self.canvas.viewport.zoom as f32;
        let node = self.canvas.graph.nodes.get(uid);
        let overlay = node.map_or([0; 4], |n| state_visual(&n.state, n.error.is_some()).0);
        let color = blend(t.traces[SUMMARY_PORT_TYPE % t.traces.len()], overlay);
        let connected = ports.iter().any(|p| p.connected);
        let s = self.canvas.viewport.to_screen(at);
        let rad = (t.geometry.port_radius as f32 * z).max(3.0).round();
        let inner_r = (t.geometry.port_inner_radius as f32 * z).max(1.5).round();
        let inner =
            if connected { highlight(highlight(outline, 50, 0), 50, 0) } else { highlight(outline, 50, 0) };
        let d = rad * 2.0;
        let side = if output { "out" } else { "in" };
        let tip = SharedString::from(summary_tip(output, ports));
        let disc = if connected {
            div().absolute().top_0().left_0().size(px(d)).rounded_full().bg(hsla(color)).into_any_element()
        } else {
            // Free: the half inside the node, as a free port's.
            div()
                .absolute()
                .top_0()
                .left(px(if output { 0.0 } else { rad }))
                .w(px(rad))
                .h(px(d))
                .overflow_hidden()
                .child(
                    div().absolute().top_0().size(px(d)).rounded_full().bg(hsla(color)).left(px(if output {
                        0.0
                    } else {
                        -rad
                    })),
                )
                .into_any_element()
        };
        div()
            .id(SharedString::from(format!("summary:{uid}:{side}")))
            .absolute()
            .left(px(((s.x - r.x) as f32 - rad).round()))
            .top(px(((s.y - r.y) as f32 - rad).round()))
            .size(px(d))
            .debug_selector(sel(format!("summary:{uid}:{side}")))
            .child(disc)
            .child(
                div()
                    .absolute()
                    .left(px(rad - inner_r))
                    .top(px(rad - inner_r))
                    .size(px(inner_r * 2.0))
                    .rounded_full()
                    .bg(hsla(inner)),
            )
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .into_any_element()
    }

    fn nodes(&mut self, visible: &[usize], window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let vp = self.canvas.viewport;
        let m = self.canvas.metrics;
        let z = vp.zoom as f32;
        let t = self.theme.clone();
        let g = t.geometry;
        let muted = cx.theme().muted_foreground;
        let targets = self.canvas.wire_targets();
        let wiring = matches!(self.canvas.gesture, weave_view::Gesture::Wire { .. });
        let (source, snapped) = match &self.canvas.gesture {
            weave_view::Gesture::Wire { node, port, output, to, .. } => (
                Some((node.clone(), port.clone(), *output)),
                self.canvas.snap_target(vp.to_screen(*to)).map(|(n, p, o, _)| (n, p, o)),
            ),
            _ => (None, None),
        };
        let now = Instant::now();
        let mut animating = false;
        let mut out = Vec::new();
        let mut shown_fields: Vec<(String, String)> = Vec::new();
        for &i in visible {
            let mut b = self.canvas.layout.boxes[i].clone();
            // A group is drawn as one node, its members' panes on it.
            if let Some(gi) = b.group {
                out.push(self.group_element(gi, &b, wiring, &source, &snapped, &targets, cx));
                continue;
            }
            let Some(mut node) = self.canvas.graph.nodes.get(&b.uid).cloned() else { continue };
            if b.pane.is_some() {
                out.push(self.pane_element(&b, &node, window, cx, &mut shown_fields));
                continue;
            }
            let uid = b.uid.clone();
            // A ghost (its kind not loaded) is marked in its title, as Qt's
            // `GhostNode` is, and says what it stands for in its body.
            let ghost = self.canvas.ghost_note(&uid);
            if ghost.is_some() {
                node.title = format!("{}  \u{27e8}?\u{27e9}", node.title);
            }

            // Minimizing eases the height (Qt's 50 ms OutQuad); while a node
            // folds away it is drawn as it was expanded, its labels fading.
            let fold = self.folds.entry(uid.clone()).or_insert_with(|| Fold {
                minimized: node.minimized,
                collapsed: node.ports_collapsed,
                height: Tween::still(b.rect.h),
                expanded: None,
                last: None,
            });
            if fold.minimized != node.minimized {
                fold.minimized = node.minimized;
                fold.expanded = if node.minimized { fold.last.clone() } else { None };
                let from = fold.height.value(now);
                fold.height = Tween { from, to: b.rect.h, start: now, secs: MINIMIZE_SECS };
            } else if fold.collapsed != node.ports_collapsed {
                // The ports fold away (or back): the body eases to its
                // new height, drawn as it is now.
                let from = fold.height.value(now);
                fold.height = Tween { from, to: b.rect.h, start: now, secs: MINIMIZE_SECS };
            } else if !fold.height.running(now) {
                fold.height = Tween::still(b.rect.h);
            }
            fold.collapsed = node.ports_collapsed;
            if !node.minimized {
                fold.last = Some((b.clone(), node.clone()));
            }
            let folding = fold.height.running(now);
            let mut fade = 1.0f32;
            if folding {
                animating = true;
                let drawn_h = fold.height.value(now);
                if let Some((eb, en)) = fold.expanded.clone() {
                    let (dx, dy) = (b.rect.x - eb.rect.x, b.rect.y - eb.rect.y);
                    b.ports = eb.ports;
                    for p in &mut b.ports {
                        p.at = Point::new(p.at.x + dx, p.at.y + dy);
                    }
                    node = en;
                }
                let open = fold.height.from.max(fold.height.to);
                if open - m.header > 0.1 {
                    fade = ((drawn_h - m.header) / (open - m.header)).clamp(0.0, 1.0) as f32;
                }
                node.minimized = false;
                b.rect.h = drawn_h;
            }

            // On whole pixels: GPUI rounds each quad's bounds out to them,
            // which would bend the node's discs and pills off a fraction.
            let mut r = vp.rect_to_screen(b.rect);
            (r.x, r.y, r.w, r.h) = (r.x.round(), r.y.round(), r.w.round(), r.h.round());
            let (w, h) = (r.w as f32, r.h as f32);
            let selected = self.canvas.selection.contains(&uid);
            let hovered = self.hovered.as_deref() == Some(uid.as_str());
            // The node's colours as `NodeConfigMixin._update_colors` sets them.
            let header_base = t.header(node.color);
            let outline_base = highlight(header_base, -25, -25);
            let title_base = title_on(t.title_ink, header_base);
            let (header, outline, body, title) = if selected {
                (
                    highlight(header_base, 15, 25),
                    highlight(outline_base, 10, 0),
                    highlight(t.body_bg, 5, 0),
                    highlight(title_base, 25, 0),
                )
            } else {
                (header_base, outline_base, t.body_bg, title_base)
            };
            // Passthrough, disabled and failed nodes: tinted and faded.
            let (overlay, opacity) = state_visual(&node.state, node.error.is_some());
            let (header, body) = (blend(header, overlay), blend(body, overlay));
            let radius = px(g.radius as f32 * z);
            let bw = px((g.border_width as f32 * z).max(1.0));
            let header_h = (m.header as f32 * z).min(h);

            let u0 = uid.clone();
            let mut el = div()
                .id(SharedString::from(format!("node:{uid}")))
                .absolute()
                .left(px(r.x as f32))
                .top(px(r.y as f32))
                .w(px(w))
                .h(px(h))
                .debug_selector(sel(format!("node:{uid}")))
                .opacity(opacity)
                .when_some(self.font.clone(), |d, f| d.font_family(f))
                .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                    if *over {
                        this.hovered = Some(u0.clone());
                    } else if this.hovered.as_deref() == Some(u0.as_str()) {
                        this.hovered = None;
                    }
                    cx.notify();
                }));
            // Under the node, as `Node.paint` draws them: the drop shadow
            // (always: a solid core `shadow_offset` away at 60 degrees, and
            // its soft edge), then the glow (selected: in the header's
            // colour round the selection frame; hovered: a fainter one
            // closer in). GPUI blurs each as one Gaussian box shadow; its sigma
            // is fitted to the pixels Qt's layered strokes give.
            let (sx, sy) =
                (g.shadow_offset * 60f64.to_radians().cos(), g.shadow_offset * 60f64.to_radians().sin());
            let shadow_at = point(px(sx as f32 * z), px(sy as f32 * z));
            let under = vec![
                BoxShadow {
                    color: hsla([0, 0, 0, SHADOW_CORE_ALPHA]),
                    offset: shadow_at,
                    blur_radius: px(0.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                BoxShadow {
                    color: hsla([0, 0, 0, SHADOW_SOFT_ALPHA]),
                    offset: shadow_at,
                    blur_radius: px(g.shadow_blur_radius as f32 / 2.0 * z),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ];
            let glow = if selected {
                Some((g.sel_border_offset + SEL_GLOW_OFFSET, g.sel_glow_width, SEL_GLOW_ALPHA))
            } else if hovered {
                Some((HOVER_GLOW_OFFSET, g.hover_glow_width, HOVER_GLOW_ALPHA))
            } else {
                None
            };
            el = el.child(div().absolute().size_full().rounded(radius).shadow(under));
            if let Some((off, width, alpha)) = glow {
                // Above the shadow, as Qt paints it. GPUI keeps a drop
                // shadow's corner radii when it spreads it, so the glow is
                // cast by a box the size of Qt's glow path instead, whose
                // corners are rounded `radius + offset` as Qt's are.
                let e = ((off + width / 5.0) as f32 * z).round();
                el = el.child(
                    div()
                        .absolute()
                        .left(px(-e))
                        .top(px(-e))
                        .w(px(w + 2.0 * e))
                        .h(px(h + 2.0 * e))
                        .rounded(radius + px(e))
                        .shadow(vec![BoxShadow {
                            color: hsla(with_alpha(header, alpha)),
                            offset: point(px(0.0), px(0.0)),
                            blur_radius: px(width as f32 / 5.0 * z),
                            spread_radius: px(0.0),
                            inset: false,
                        }]),
                );
            }
            // Qt pulses a node while it computes, or while a hook says busy.
            if node.busy || node.state == "COMPUTING" {
                let start = *self.pulses.entry(uid.clone()).or_insert(now);
                el = el.children(self.pulse_glow(
                    &uid,
                    now.duration_since(start).as_secs_f64(),
                    header,
                    w,
                    h,
                    z,
                ));
                animating = true;
            } else {
                self.pulses.remove(&uid);
            }
            if selected {
                // The selection frame: Qt strokes it centred `sel_border_offset`
                // off the body, in the header's colour.
                let sw = g.sel_border_width as f32 * z;
                let off = g.sel_border_offset as f32 * z + sw / 2.0;
                el = el.child(
                    div()
                        .absolute()
                        .left(px(-off))
                        .top(px(-off))
                        .w(px(w + 2.0 * off))
                        .h(px(h + 2.0 * off))
                        .rounded(px(g.radius as f32 * z + off))
                        .border(px(sw.max(1.0)))
                        .border_color(hsla(header)),
                );
            }
            // Qt strokes the outline centred on the node's edge; a GPUI border
            // lies inside its box, so the box reaches half a border out.
            let o = f32::from(bw) / 2.0;
            el = el.child(
                div()
                    .absolute()
                    .left(px(-o))
                    .top(px(-o))
                    .w(px(w + 2.0 * o))
                    .h(px(h + 2.0 * o))
                    .rounded(radius + px(o))
                    .bg(hsla(body))
                    .border(bw)
                    .border_color(hsla(outline)),
            );
            // The header: a left-to-right gradient, the outline around its top,
            // a lighter line under it; title, state slider, minimize button.
            let state_i = STATES.iter().position(|(s, _)| *s == node.state).unwrap_or(0);
            let slide = self.slides.entry(uid.clone()).or_insert_with(|| Tween::still(state_i as f64));
            slide.retarget(state_i as f64, SLIDER_SECS, now);
            animating |= slide.running(now);
            let v = slide.value(now) as f32;
            el = el
                .children(self.header_row(&node, header, outline, title, body, selected, v, w, header_h, cx));
            if !node.minimized {
                // The line under the header, Qt's FlatCap pen centred on the
                // header's bottom edge: the half above it shows, the body
                // covers the rest, and it runs to the outline either side.
                let line = highlight(header, t.header_bottom_line_shift, t.header_bottom_line_shift);
                el = el.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(header_h - g.header_bottom_line_width as f32 / 2.0 * z))
                        .w(px(w))
                        .px(px(o))
                        .child(
                            div()
                                .w_full()
                                .h(px((g.header_bottom_line_width as f32 / 2.0 * z).max(1.0)))
                                .bg(hsla(line)),
                        ),
                );
                // Port labels: "name (Type)", bold and lighter once wired,
                // eliding to their side's share of the width (Qt's
                // `_fit_port_labels`). None while the ports are folded.
                let (in_room, out_room) = self.label_rooms(&node, w, z, window);
                for spot in b.ports.iter().filter(|_| !node.ports_collapsed) {
                    let side = if spot.output { &node.outputs } else { &node.inputs };
                    let Some(p) = side.iter().find(|p| p.name == spot.name) else { continue };
                    let s = vp.to_screen(spot.at);
                    if (s.y - r.y) as f32 > h {
                        continue;
                    }
                    let color = if p.connected {
                        highlight(t.port_label, t.port_label_connected_shift, 0)
                    } else {
                        t.port_label
                    };
                    let row = (m.port_row as f32) * z;
                    let room = if spot.output { out_room } else { in_room };
                    let text = div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .when(room.is_some(), |d| d.w_full())
                        .when(spot.output, |d| d.text_right())
                        .child(SharedString::from(port_label(&p.name, &p.datatype)));
                    let mut label = div()
                        .absolute()
                        .top(px((s.y - r.y) as f32 - row / 2.0))
                        .h(px(row))
                        .flex()
                        .items_center()
                        .text_size(px(LABEL_PX * z * self.font_scale))
                        .text_color(hsla(color))
                        .opacity(fade)
                        .whitespace_nowrap()
                        .when_some(room, |d, room| d.w(px(room)))
                        .when(p.connected, |d| d.font_weight(FontWeight::BOLD))
                        .debug_selector(sel(format!(
                            "label:{}:{}:{}",
                            spot.node,
                            if spot.output { "out" } else { "in" },
                            spot.name
                        )))
                        .child(text);
                    label = if spot.output {
                        label.right(px(LABEL_INSET as f32 * z)).justify_end()
                    } else {
                        label.left(px(LABEL_INSET as f32 * z))
                    };
                    el = el.child(label);
                }
                // A ghost's note, where its form would be: it has no form,
                // since nothing here knows its kind's rows.
                if let Some(note) = ghost.clone().filter(|_| vp.zoom >= FORM_MIN_ZOOM && !folding) {
                    let rows = if node.ports_collapsed {
                        0.0
                    } else {
                        node.inputs.len().max(node.outputs.len()) as f64
                    };
                    let top = (m.header + m.body_padding + rows * m.port_row + FORM_TOP) as f32 * z;
                    let tip = SharedString::from(note.clone());
                    let first = note.lines().next().unwrap_or_default().to_string();
                    el = el.child(
                        div()
                            .id(SharedString::from(format!("ghost:{uid}")))
                            .absolute()
                            .top(px(top))
                            .left(px(FORM_INSET as f32 * z))
                            .right(px(FORM_INSET as f32 * z))
                            .h(px(m.field_row as f32 * z))
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .debug_selector(sel(format!("ghost:{uid}")))
                            .text_size(px(LABEL_PX * z * self.font_scale))
                            .text_color(hsla(with_alpha(t.port_label, 160)))
                            .opacity(fade)
                            .italic()
                            .child(SharedString::from(first))
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
                    );
                }
                // The form, in the body under the ports.
                if ghost.is_none() && vp.zoom >= FORM_MIN_ZOOM && !folding {
                    let rows = if node.ports_collapsed {
                        0.0
                    } else {
                        node.inputs.len().max(node.outputs.len()) as f64
                    };
                    let top = (m.header + m.body_padding + rows * m.port_row + FORM_TOP) as f32 * z;
                    let natural = m.header + rows * m.port_row + 2.0 * m.body_padding + node.form_height;
                    if let Some(form) =
                        self.node_form(&node, top, b.rect.h - natural, window, cx, &mut shown_fields)
                    {
                        el = el.child(form);
                    }
                }
                el = el.children(self.grip_element(&uid, w, h, outline));
            }
            if b.summary {
                // One summary port a side that has ports, where they meet.
                for (output, ports) in [(false, &node.inputs), (true, &node.outputs)] {
                    if let Some(spot) =
                        b.ports.iter().find(|s| s.output == output).filter(|_| !ports.is_empty())
                    {
                        el = el.child(self.summary_port_element(&uid, spot.at, output, ports, &r, outline));
                    }
                }
            }
            el = el.children(self.port_elements(&b, &r, outline, wiring, &source, &snapped, &targets));
            if let Some(e) = &node.error {
                el = el.child(self.error_note(&uid, e, node.waiting, h, z, muted));
            }
            out.push(el.into_any_element());
        }
        if animating {
            window.request_animation_frame();
        }
        // Widgets of fields no longer drawn in a node are dropped, and the
        // animations of nodes that are gone.
        self.inputs
            .retain(|(u, k, place), _| place != "node" || shown_fields.contains(&(u.clone(), k.clone())));
        self.markdown_edits
            .retain(|(u, k, place), _| place != "node" || shown_fields.contains(&(u.clone(), k.clone())));
        self.code_editors
            .retain(|(u, k, place), _| place != "node" || shown_fields.contains(&(u.clone(), k.clone())));
        self.text_areas
            .retain(|(u, k, place), _| place != "node" || shown_fields.contains(&(u.clone(), k.clone())));
        self.item_views
            .retain(|(u, k, place), _| place != "node" || shown_fields.contains(&(u.clone(), k.clone())));
        let nodes = &self.canvas.graph.nodes;
        self.slides.retain(|u, _| nodes.contains_key(u));
        self.pulses.retain(|u, _| nodes.contains_key(u));
        self.folds.retain(|u, _| nodes.contains_key(u));
        out
    }

    /// A node's ports, lit or dimmed while a wire is drawn (Qt's
    /// `_set_global_port_dimming` and snap feedback): the port it would end
    /// on lights up, the ports it cannot reach dim, its own port stays.
    #[allow(clippy::too_many_arguments)]
    fn port_elements(
        &self,
        b: &weave_view::NodeBox,
        r: &Rect,
        outline: Rgba,
        wiring: bool,
        source: &Option<(String, String, bool)>,
        snapped: &Option<(String, String, bool)>,
        targets: &std::collections::BTreeSet<(String, String, bool)>,
    ) -> Vec<AnyElement> {
        let vp = self.canvas.viewport;
        let mut out = Vec::new();
        for spot in b.ports.iter().filter(|_| !b.summary) {
            if (vp.to_screen(spot.at).y - r.y) > r.h + 0.5 {
                continue;
            }
            let key = (spot.node.clone(), spot.name.clone(), spot.output);
            let wire_state = if !wiring || source.as_ref() == Some(&key) {
                PortWire::Plain
            } else if snapped.as_ref() == Some(&key) {
                PortWire::Snapped
            } else if targets.contains(&key) {
                PortWire::Plain
            } else {
                PortWire::Unreachable
            };
            out.push(self.port_element(spot, r, outline, wire_state));
        }
        out
    }

    /// A node's error, in one column under it as wide as it: the error
    /// wraps in it and the waiting note follows it, never over it.
    fn error_note(
        &self,
        uid: &str,
        e: &str,
        waiting: bool,
        h: f32,
        z: f32,
        muted: gpui_kit::Hsla,
    ) -> AnyElement {
        div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(h + 4.0 * z))
            .flex()
            .flex_col()
            .gap(px(2.0 * z))
            .text_size(px(11.0 * z * self.font_scale))
            .line_height(gpui_kit::relative(1.3))
            .debug_selector(sel(format!("error:{uid}")))
            .children(
                e.lines().map(|l| {
                    div().text_color(hsla([255, 70, 70, 255])).child(SharedString::from(l.to_string()))
                }),
            )
            .when(waiting, |d| {
                d.child(
                    div().debug_selector(sel(format!("waiting:{uid}"))).text_color(muted).child(WAITING_NOTE),
                )
            })
            .into_any_element()
    }

    /// The resize grip of a *w* by *h* box (screen px) for *uid*,
    /// `ResizeHandle`'s path from the body's corner: an arc of the corner's
    /// own radius about the corner's centre (the offset runs along the
    /// diagonal), so it lies on the outline, with straight legs `extend`
    /// long and round caps. One stroked path, so arc and legs meet exactly
    /// (separate quads each snap to pixels apart).
    fn grip_element(&self, uid: &str, w: f32, h: f32, outline: Rgba) -> Vec<AnyElement> {
        let t = &self.theme;
        let g = t.geometry;
        let z = self.canvas.viewport.zoom as f32;
        let rr = g.resize_handle_radius as f32 * z;
        let ext = g.resize_handle_extend as f32 * z;
        // Lit, in its hover colour and width, while the pointer is on it
        // or it is being dragged (Qt's `_hovered or _active`).
        let lit = self.grip_lit(uid);
        let width = if lit { g.resize_handle_hover_width } else { g.resize_handle_width };
        let sw = (width as f32 * z).max(1.0);
        let c = (g.resize_handle_offset / std::f64::consts::SQRT_2) as f32 * z;
        let grip = hsla(mix_rgb(if lit { t.grip_hover } else { t.grip }, outline, 0.25, 255));
        // Where the grip is (tests press there): the arc's middle.
        let mid = rr * std::f32::consts::FRAC_1_SQRT_2;
        let (mx, my) = (w + c + mid, h + c + mid);
        vec![
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let o = bounds.origin;
                    let at = |x: f32, y: f32| point(o.x + px(w + c + x), o.y + px(h + c + y));
                    let mut b = round_stroke(sw);
                    b.move_to(at(rr, -ext));
                    b.line_to(at(rr, 0.0));
                    b.arc_to(point(px(rr), px(rr)), px(0.0), false, true, at(0.0, rr));
                    b.line_to(at(-ext, rr));
                    if let Ok(path) = b.build() {
                        window.paint_path(path, grip);
                    }
                },
            )
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .w(px(w))
            .h(px(h))
            .into_any_element(),
            div()
                .debug_selector(sel(format!("grip:{uid}")))
                .absolute()
                .left(px(mx - 1.0))
                .top(px(my - 1.0))
                .size(px(2.0))
                .into_any_element(),
        ]
    }

    /// Node *node*'s form at *top* (screen px in its box) over its body,
    /// *spare* world units taller than it needs (shared among its tall
    /// rows); `None` with nothing to show.
    fn node_form(
        &mut self,
        node: &NodeView,
        top: f32,
        spare: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
        shown_fields: &mut Vec<(String, String)>,
    ) -> Option<AnyElement> {
        let z = self.canvas.viewport.zoom as f32;
        let uid = node.uid.clone();
        {
            {
                {
                    let body_ext = self.extensions.body_arc(&node.kind);
                    let full_body = body_ext
                        .as_ref()
                        .is_some_and(|b| b.placement() == weave_gpui_ext::BodyPlacement::Full);
                    let fields = if full_body {
                        Vec::new()
                    } else {
                        self.canvas.form(&uid).map(|f| f.fields).unwrap_or_default()
                    };
                    let column = caption_column(&fields, z, window);
                    let mut form = div()
                        .absolute()
                        .top(px(top))
                        .left(px(FORM_INSET as f32 * z))
                        .right(px(FORM_INSET as f32 * z))
                        .flex()
                        .flex_col()
                        .debug_selector(sel(format!("form:{uid}")))
                        // Its clicks are the widgets', not the canvas's;
                        // they select the node first (Qt's
                        // `_ensure_node_selected`: Ctrl or Shift adds it).
                        .on_mouse_down(MouseButton::Left, {
                            let u = uid.clone();
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                if !this.canvas.selection.contains(&u) {
                                    if !(ev.modifiers.shift || ev.modifiers.control || ev.modifiers.platform)
                                    {
                                        this.canvas.selection.clear();
                                    }
                                    this.canvas.selection.insert(u.clone());
                                    // A pane's node selects its whole group.
                                    let sel = std::mem::take(&mut this.canvas.selection);
                                    this.canvas.selection = this.canvas.layout.whole_groups(sel);
                                    this.canvas.generation += 1;
                                    cx.notify();
                                }
                            })
                        });
                    // A node sized taller than its form needs gives the
                    // room left to its tall rows (tables, editors, plots),
                    // shared evenly, so a table fills the node.
                    let tall = fields
                        .iter()
                        .filter(|f| {
                            f.visible
                                && self
                                    .extensions
                                    .control_arc(&f.kind)
                                    .map_or_else(|| f.row_size(), |r| r.row_size(f))
                                    == RowSize::Tall
                        })
                        .count();
                    let extra = if tall > 0 { (spare.max(0.0) / tall as f64) as f32 } else { 0.0 };
                    let mut any = false;
                    for f in &fields {
                        if let Some(row) =
                            self.node_field(&uid, f, RowGeometry { zoom: z, extra, column }, window, cx)
                        {
                            // A right-click on it opens the field's menu
                            // (on release, as the canvas's menus open).
                            let row = match f.name.clone() {
                                Some(name) => {
                                    let u = uid.clone();
                                    div()
                                        .w_full()
                                        .on_mouse_down(
                                            MouseButton::Right,
                                            cx.listener(move |this, _: &MouseDownEvent, _w, _cx| {
                                                this.right_field = Some((u.clone(), name.clone()));
                                            }),
                                        )
                                        .child(row)
                                        .into_any_element()
                                }
                                None => row,
                            };
                            form = form.child(row);
                            any = true;
                            shown_fields.push((uid.clone(), f.name.clone().unwrap_or_default()));
                        }
                    }
                    if let Some(renderer) = body_ext {
                        let ctx = weave_gpui_ext::BodyCtx::new(
                            node.clone(),
                            weave_gpui_ext::BodyPlace::Canvas { zoom: z },
                            self.extension_host(cx),
                        );
                        let built = renderer.build(&ctx, window, cx);
                        // The height the canvas measured the body at, scaled
                        // as the metrics are (logical pixels at font scale 1,
                        // then the zoom), plus a sized node's spare room when
                        // no tall row claimed it -- and clipped, so a body
                        // never spills out of the node's box.
                        let body_h = renderer.preferred_height(node);
                        let body_h = if body_h > 0.0 { body_h } else { FIELD_ROW * 2.0 };
                        let grow = if tall > 0 { 0.0 } else { spare.max(0.0) };
                        let body_h = ((body_h + grow) * f64::from(self.font_scale) * f64::from(z)) as f32;
                        form = form.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .h(px(body_h))
                                .overflow_hidden()
                                .debug_selector(sel(format!("node-body:{uid}")))
                                .child(built),
                        );
                        any = true;
                    }
                    if any {
                        // Drawn at font scale `zoom` times the central font
                        // size (Lace's sizes and the kit's rem), the widgets
                        // scale with the node like Qt's proxy widgets do
                        // with the view, their text the size of the
                        // captions beside them.
                        // ...and, as V6's node palette (`build_theme_palette`),
                        // in the node's header colour for their accent:
                        // checks, focus rings, slider and progress fills.
                        let accent = self.theme.header(node.color);
                        return Some(
                            lace_widgets::with_font_scale(z * self.font_scale, form)
                                .accent(accent)
                                .into_any_element(),
                        );
                    }
                }
            }
        }
        None
    }

    /// Group *gi* drawn as one node (V6's view group): a node's shadow,
    /// body and header under a double outline, the group's icon, title,
    /// configure and minimize buttons, its alias ports labelled "Member ·
    /// port", the handles between its panes and its resize grip. Its
    /// members' panes are drawn over it, each by [`Self::pane_element`].
    #[allow(clippy::too_many_arguments)]
    fn group_element(
        &self,
        gi: usize,
        b: &weave_view::NodeBox,
        wiring: bool,
        source: &Option<(String, String, bool)>,
        snapped: &Option<(String, String, bool)>,
        targets: &std::collections::BTreeSet<(String, String, bool)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let gb = &self.canvas.layout.group_boxes[gi];
        let t = &self.theme;
        let geo = t.geometry;
        let vp = self.canvas.viewport;
        let m = self.canvas.metrics;
        let z = vp.zoom as f32;
        let uid = gb.uid.clone();
        let mut r = vp.rect_to_screen(b.rect);
        (r.x, r.y, r.w, r.h) = (r.x.round(), r.y.round(), r.w.round(), r.h.round());
        let (w, h) = (r.w as f32, r.h as f32);
        let selected = gb.members.iter().all(|u| self.canvas.selection.contains(u));
        let header_base = t.header(gb.color);
        let outline_base = highlight(header_base, -25, -25);
        let title_base = title_on(t.title_ink, header_base);
        let (header, outline, body, title) = if selected {
            (
                highlight(header_base, 15, 25),
                highlight(outline_base, 10, 0),
                highlight(t.body_bg, 5, 0),
                highlight(title_base, 25, 0),
            )
        } else {
            (header_base, outline_base, t.body_bg, title_base)
        };
        // Its members' state, as a node shows its own: passthrough and
        // disabled tinted and faded, a failed member's group red.
        let failure = self.canvas.group_error(&uid);
        let state = self.canvas.group_state(&uid).unwrap_or_default();
        let (overlay, opacity) = state_visual(&state, failure.is_some());
        let (header, body) = (blend(header, overlay), blend(body, overlay));
        let radius = px(geo.radius as f32 * z);
        let bw = px((geo.border_width as f32 * z).max(1.0));
        let o = f32::from(bw) / 2.0;
        let header_h = (m.header as f32 * z).min(h);
        let (sx, sy) =
            (geo.shadow_offset * 60f64.to_radians().cos(), geo.shadow_offset * 60f64.to_radians().sin());
        let shadow_at = point(px(sx as f32 * z), px(sy as f32 * z));
        let under = vec![
            BoxShadow {
                color: hsla([0, 0, 0, SHADOW_CORE_ALPHA]),
                offset: shadow_at,
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: hsla([0, 0, 0, SHADOW_SOFT_ALPHA]),
                offset: shadow_at,
                blur_radius: px(geo.shadow_blur_radius as f32 / 2.0 * z),
                spread_radius: px(0.0),
                inset: false,
            },
        ];
        let mut el = div()
            .id(SharedString::from(format!("group:{uid}")))
            .absolute()
            .left(px(r.x as f32))
            .top(px(r.y as f32))
            .w(px(w))
            .h(px(h))
            .debug_selector(sel(format!("group:{uid}")))
            .opacity(opacity)
            .when_some(self.font.clone(), |d, f| d.font_family(f))
            .child(div().absolute().size_full().rounded(radius).shadow(under));
        // A failed member's error under the group, as under a node.
        if let Some((e, waiting)) = &failure {
            let muted = hsla(mix_rgb(t.body_text, t.body_bg, 0.55, 255));
            el = el.child(self.error_note(&uid, e, *waiting, h, z, muted));
        }
        if selected {
            let sw = geo.sel_border_width as f32 * z;
            let off = geo.sel_border_offset as f32 * z + sw / 2.0;
            el = el.child(
                div()
                    .absolute()
                    .left(px(-off))
                    .top(px(-off))
                    .w(px(w + 2.0 * off))
                    .h(px(h + 2.0 * off))
                    .rounded(px(geo.radius as f32 * z + off))
                    .border(px(sw.max(1.0)))
                    .border_color(hsla(header)),
            );
        }
        el = el.child(
            div()
                .absolute()
                .left(px(-o))
                .top(px(-o))
                .w(px(w + 2.0 * o))
                .h(px(h + 2.0 * o))
                .rounded(radius + px(o))
                .bg(hsla(body))
                .border(bw)
                .border_color(hsla(outline)),
        );
        // The second outline, a little inside the first: a group, not a node.
        let inset = (GROUP_OUTLINE_GAP * z).round().max(2.0);
        el = el.child(
            div()
                .absolute()
                .left(px(inset))
                .top(px(inset))
                .w(px((w - 2.0 * inset).max(0.0)))
                .h(px((h - 2.0 * inset).max(0.0)))
                // As round as the edge, so its corners read as rounded
                // (the concentric radius, less the gap, all but squares them).
                .rounded(radius.max(px(2.0)))
                .border(px(1.0f32.max(z * 0.75)))
                .border_color(hsla(with_alpha(outline, 200)))
                .debug_selector(sel(format!("group-outline:{uid}"))),
        );
        // The header: the node's gradient, the group's icon and title,
        // then (V6's group header) its configure diamond, the state slider
        // over its members and the minimize circle.
        let mini = (MINIMIZE_SIZE * z).round();
        let mini_x = (w - HEADER_RIGHT_PADDING * z - mini).round();
        let track_w = (SLIDER_HEIGHT * SLIDER_WIDTH_RATIO * z + SLIDER_EDGE * z).round();
        let slider_x = (mini_x - HEADER_ITEM_SPACING * z - track_w).round();
        let button_x = (slider_x - HEADER_ITEM_SPACING * z - mini).round();
        let icon = |stem: &str, size: f32| {
            icons::header_icon(stem, if selected { 700 } else { 400 }).map(|svg| {
                gpui_kit::svg()
                    .data(&svg)
                    .flex_none()
                    .size(px(size))
                    .text_color(hsla(title))
                    .into_any_element()
            })
        };
        let mut head = div()
            .absolute()
            .top(px(-o))
            .left(px(-o))
            .w(px(w + 2.0 * o))
            .h(px(header_h + if gb.minimized { 2.0 * o } else { o }))
            .rounded_tl(radius + px(o))
            .rounded_tr(radius + px(o))
            .bg(linear_gradient(
                90.0,
                linear_color_stop(hsla(header), 0.0),
                linear_color_stop(hsla(shift(header, geo.header_gradient_shift)), 1.0),
            ))
            .border_t(bw)
            .border_l(bw)
            .border_r(bw)
            .border_color(hsla(outline))
            .flex()
            .items_center()
            .gap(px(6.0 * z))
            .pl(px(10.0 * z))
            .pr(px(w - button_x + HEADER_ITEM_SPACING * z))
            .text_size(px(TITLE_PX * z * self.font_scale))
            .text_color(hsla(title))
            .debug_selector(sel(format!("group-header:{uid}")))
            .children(icon(
                gb.spec.raw["icon"].as_str().unwrap_or("stack-2"),
                (TITLE_PX * 1.3 * self.font_scale).round() * z,
            ))
            .child(self.title_field(&uid, hsla(title), selected, z, cx).unwrap_or_else(|| {
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .debug_selector(sel(format!("group-title:{uid}")))
                    .font_weight(if selected { FontWeight::BOLD } else { FontWeight::NORMAL })
                    .child(SharedString::from(gb.title.clone()))
                    .into_any_element()
            }));
        if gb.minimized {
            head = head.rounded(radius + px(o)).border_b(bw);
        }
        el = el.child(head);
        let (u1, u2, u3) = (uid.clone(), uid.clone(), uid.clone());
        // The knob at the members' worst state (an error reads as normal:
        // a click takes them all there).
        let v = match self.canvas.group_state(&uid).as_deref() {
            Some("PASSTHROUGH") => 1.0,
            Some("DISABLED") => 2.0,
            _ => 0.0,
        };
        el = el
            .child(
                self.diamond_button(&uid, button_x, header_h)
                    .on_click(cx.listener(move |w, _, window, cx| w.configure_group(&u1, window, cx))),
            )
            .child(self.state_slider(&uid, slider_x, v, outline, body, header_h).on_click(cx.listener(
                move |w, _, _, cx| {
                    let r = w.canvas.cycle_group_state(&u3);
                    w.report(r);
                    cx.notify();
                },
            )))
            .child(self.minimize_button(&uid, mini_x, header_h, gb.minimized, gb.ports_collapsed).on_click(
                cx.listener(move |w, ev: &ClickEvent, _, cx| {
                    let r = w.canvas.step_group_minimize(&u2, ev.modifiers().shift);
                    w.report(r);
                    cx.notify();
                }),
            ));
        if gb.minimized || gb.ports_collapsed {
            // One summary port a side, for the ports it stands for.
            for output in [false, true] {
                let ports: Vec<weave_view::graph::PortView> = gb
                    .spec
                    .side(output)
                    .iter()
                    .filter_map(|e| {
                        let n = self.canvas.graph.nodes.get(&e.member)?;
                        let side = if output { &n.outputs } else { &n.inputs };
                        side.iter().find(|p| p.name == e.port).map(|p| weave_view::graph::PortView {
                            name: e.label.clone().unwrap_or_else(|| format!("{} · {}", n.title, p.name)),
                            ..p.clone()
                        })
                    })
                    .collect();
                if let Some(spot) = b.ports.iter().find(|s| s.output == output).filter(|_| !ports.is_empty())
                {
                    el = el.child(self.summary_port_element(&uid, spot.at, output, &ports, &r, outline));
                }
            }
            if gb.minimized {
                return el.into_any_element();
            }
        }
        // Each alias port's label, "Member · port" unless renamed, eliding
        // to half the width.
        let room = ((w - PORT_LABEL_GAP * z) / 2.0 - LABEL_INSET as f32 * z).max(0.0);
        let row = m.port_row as f32 * z;
        for (spot, label) in b.ports.iter().zip(&gb.labels).filter(|_| !gb.ports_collapsed) {
            let s = vp.to_screen(spot.at);
            let connected = self.canvas.graph.nodes.get(&spot.node).is_some_and(|n| {
                let side = if spot.output { &n.outputs } else { &n.inputs };
                side.iter().any(|p| p.name == spot.name && p.connected)
            });
            let color = if connected {
                highlight(t.port_label, t.port_label_connected_shift, 0)
            } else {
                t.port_label
            };
            let mut l = div()
                .absolute()
                .top(px((s.y - r.y) as f32 - row / 2.0))
                .h(px(row))
                .w(px(room))
                .flex()
                .items_center()
                .text_size(px(LABEL_PX * z * self.font_scale))
                .text_color(hsla(color))
                .when(connected, |d| d.font_weight(FontWeight::BOLD))
                .debug_selector(sel(format!(
                    "label:{}:{}:{}",
                    spot.node,
                    if spot.output { "out" } else { "in" },
                    spot.name
                )))
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .when(spot.output, |d| d.text_right())
                        .child(SharedString::from(label.clone())),
                );
            l = if spot.output {
                l.right(px(LABEL_INSET as f32 * z)).justify_end()
            } else {
                l.left(px(LABEL_INSET as f32 * z))
            };
            el = el.child(l);
        }
        // The handles between its panes: Lace's splitter grip, lit (accent,
        // thicker) under the pointer or while dragged.
        self.ensure_lace(cx);
        let style = cx.global::<lace_widgets::LaceStyle>().clone();
        for (i, g) in gb.gutters.iter().enumerate() {
            let gr = vp.rect_to_screen(g.rect);
            let (gx, gy) = ((gr.x - r.x) as f32, (gr.y - r.y) as f32);
            let lit = self.gutter_lit(&uid, i);
            let state = lace_widgets::State {
                hovered: lit,
                pressed: lit && self.gutter_dragged(),
                ..lace_widgets::State::NORMAL
            };
            el = el.child(
                div()
                    .absolute()
                    .left(px(gx))
                    .top(px(gy))
                    .w(px(gr.w as f32))
                    .h(px(gr.h as f32))
                    .debug_selector(sel(format!("gutter:{uid}:{i}")))
                    .child(lace_widgets::controls::splitter_grip(&style, state, g.horizontal)),
            );
        }
        if !gb.ports_collapsed {
            el = el.children(self.port_elements(b, &r, outline, wiring, source, snapped, targets));
        }
        el = el.children(self.grip_element(&uid, w, h, outline));
        el.into_any_element()
    }

    /// Group member *node* drawn as a pane of its group: a caption (its
    /// icon and title, in its own header colour, red while it failed),
    /// then its form; no ports (the group's alias ports stand for them).
    fn pane_element(
        &mut self,
        b: &weave_view::NodeBox,
        node: &NodeView,
        window: &mut Window,
        cx: &mut Context<Self>,
        shown_fields: &mut Vec<(String, String)>,
    ) -> AnyElement {
        let vp = self.canvas.viewport;
        let m = self.canvas.metrics;
        let z = vp.zoom as f32;
        let t = self.theme.clone();
        let uid = node.uid.clone();
        let mut r = vp.rect_to_screen(b.rect);
        (r.x, r.y, r.w, r.h) = (r.x.round(), r.y.round(), r.w.round(), r.h.round());
        let (w, h) = (r.w as f32, r.h as f32);
        let header_base = t.header(node.color);
        let (overlay, opacity) = state_visual(&node.state, node.error.is_some());
        let hovered = self.hovered.as_deref() == Some(uid.as_str());
        let edge = highlight(header_base, -25, -25);
        let cap_h = (b.header.h as f32 * z).round();
        let u0 = uid.clone();
        let mut el = div()
            .id(SharedString::from(format!("node:{uid}")))
            .absolute()
            .left(px(r.x as f32))
            .top(px(r.y as f32))
            .w(px(w))
            .h(px(h))
            .debug_selector(sel(format!("node:{uid}")))
            .opacity(opacity)
            .when_some(self.font.clone(), |d, f| d.font_family(f))
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if *over {
                    this.hovered = Some(u0.clone());
                } else if this.hovered.as_deref() == Some(u0.as_str()) {
                    this.hovered = None;
                }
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
                    .text_size(px(LABEL_PX * 1.1 * z * self.font_scale))
                    .text_color(hsla(ink))
                    .debug_selector(sel(format!("caption:{uid}")))
                    .children(
                        self.header_icon(node, ink, false, z)
                            .map(|i| div().flex_none().ml(px(-2.0 * z)).child(i)),
                    )
                    // A double-click renames it here, as a node's header.
                    .child(self.title_field(&uid, hsla(ink), false, z, cx).unwrap_or_else(|| {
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
        if vp.zoom >= FORM_MIN_ZOOM && self.canvas.ghost_note(&uid).is_none() {
            let top = cap_h + ((m.body_padding + FORM_TOP) as f32 * z);
            let natural = b.header.h + 2.0 * m.body_padding + node.form_height;
            if let Some(form) = self.node_form(node, top, b.rect.h - natural, window, cx, shown_fields) {
                el = el.child(form);
            }
        }
        el.into_any_element()
    }

    /// A node's header: its gradient and outline, the title, then the state
    /// slider (`StateSlider`: a pill `state_slider_height` high plus its
    /// padding, 1.9 times as wide, outlined in the node's outline colour
    /// over the body's, its knob sliding between the three states and
    /// blending their colours) and the minimize button.
    #[allow(clippy::too_many_arguments)]
    fn header_row(
        &self,
        node: &NodeView,
        header: Rgba,
        outline: Rgba,
        title: Rgba,
        body: Rgba,
        selected: bool,
        v: f32,
        w: f32,
        header_h: f32,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = &self.theme;
        let g = t.geometry;
        let z = self.canvas.viewport.zoom as f32;
        let uid = node.uid.clone();
        let radius = px(g.radius as f32 * z);
        let bw = px((g.border_width as f32 * z).max(1.0));
        // On whole pixels (GPUI rounds quads out to them) and placed from
        // the node's corner, not by the header's flex row, whose centring
        // lands on half pixels: Qt's 22.8 x 16 pill and its 1.5 px edge,
        // centred on the rim, come to 24 x 18 here.
        let edge = SLIDER_EDGE * z;
        let track_w = (SLIDER_HEIGHT * SLIDER_WIDTH_RATIO * z + edge).round();
        let mini = (MINIMIZE_SIZE * z).round();
        let mini_x = (w - HEADER_RIGHT_PADDING * z - mini).round();
        let slider_x = (mini_x - HEADER_ITEM_SPACING * z - track_w).round();
        let (u1, u2) = (uid.clone(), uid.clone());
        let slider = self
            .state_slider(&uid, slider_x, v, outline, body, header_h)
            .on_click(cx.listener(move |w, _, _, cx| w.cycle_state(&u1, cx)));
        let minimize = self
            .minimize_button(&uid, mini_x, header_h, node.minimized, node.ports_collapsed)
            .on_click(cx.listener(move |w, ev: &ClickEvent, _, cx| {
                w.toggle_minimized(&u2, ev.modifiers().shift, cx)
            }));
        // Half a border out, as the body (Qt's outline is centred on the edge).
        let o = f32::from(bw) / 2.0;
        let mut head = div()
            .absolute()
            .top(px(-o))
            .left(px(-o))
            .w(px(w + 2.0 * o))
            .h(px(header_h + if node.minimized { 2.0 * o } else { o }))
            .rounded_tl(radius + px(o))
            .rounded_tr(radius + px(o))
            .bg(linear_gradient(
                90.0,
                linear_color_stop(hsla(header), 0.0),
                linear_color_stop(hsla(shift(header, g.header_gradient_shift)), 1.0),
            ))
            .border_t(bw)
            .border_l(bw)
            .border_r(bw)
            .border_color(hsla(outline))
            .flex()
            .items_center()
            .gap(px(8.0 * z))
            .pl(px(10.0 * z))
            .pr(px(w - slider_x + HEADER_ITEM_SPACING * z))
            .text_size(px(TITLE_PX * z * self.font_scale))
            .text_color(hsla(title))
            .debug_selector(sel(format!("header:{uid}")))
            .children(self.header_icon(node, title, selected, z))
            .child(self.title_field(&uid, hsla(title), selected, z, cx).unwrap_or_else(|| {
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .debug_selector(sel(format!("title:{uid}")))
                    .font_weight(if selected { FontWeight::BOLD } else { FontWeight::NORMAL })
                    .child(SharedString::from(node.title.clone()))
                    .into_any_element()
            }))
            .when(self.canvas.kinds.get(&node.kind).is_some_and(weave_view::unreviewed), |h| {
                h.child(
                    div()
                        .debug_selector(sel(format!("unreviewed:{uid}")))
                        .text_size(px(10.0 * z * self.font_scale))
                        .text_color(hsla([235, 203, 139, 255]))
                        .child(SharedString::from("unreviewed")),
                )
            });
        if node.minimized {
            head = head.rounded(radius + px(o)).border_b(bw);
        }
        vec![head.into_any_element(), slider.into_any_element(), minimize.into_any_element()]
    }

    /// The header's state slider (`StateSlider`) for *uid* at *x*, its knob
    /// at *v* (0 normal, 1 passthrough, 2 disabled); the caller adds the click.
    fn state_slider(
        &self,
        uid: &str,
        x: f32,
        v: f32,
        outline: Rgba,
        body: Rgba,
        header_h: f32,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let z = self.canvas.viewport.zoom as f32;
        let edge = SLIDER_EDGE * z;
        let track_w = (SLIDER_HEIGHT * SLIDER_WIDTH_RATIO * z + edge).round();
        let track_h = ((SLIDER_HEIGHT + 2.0 * SLIDER_PADDING) * z + edge).round();
        let knob = (SLIDER_HEIGHT * z).round();
        let inset = ((track_h - knob) / 2.0).round();
        let knob_x = (inset + (track_w - 2.0 * inset - knob) * v / 2.0).round();
        let knob_color = if v <= 1.0 {
            mix_rgb(STATES[0].1, STATES[1].1, v as f64, 255)
        } else {
            mix_rgb(STATES[1].1, STATES[2].1, (v - 1.0) as f64, 255)
        };
        let group = SharedString::from(format!("state:{uid}"));
        // The knob is placed from the padding box, inside the border.
        div()
            .id(SharedString::from(format!("state:{uid}")))
            .debug_selector(sel(format!("state:{uid}")))
            .group(group.clone())
            .absolute()
            .left(px(x))
            .top(px(((header_h - track_h) / 2.0).round()))
            .w(px(track_w))
            .h(px(track_h))
            .rounded_full()
            .border(px(edge))
            .border_color(hsla(outline))
            .bg(hsla(body))
            .hover(|s| s.bg(hsla(highlight(body, 5, 0))))
            .child(
                div()
                    .absolute()
                    .top(px(inset - edge))
                    .left(px(knob_x - edge))
                    .size(px(knob))
                    .rounded_full()
                    .bg(hsla(knob_color))
                    .group_hover(group, |s| s.bg(hsla(highlight(knob_color, 20, 0)))),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }

    /// The header's minimize circle (`MinimizeButton`) for *uid* at *x*:
    /// the hover colour under the pointer, the minimized colour while
    /// *minimized*, its lower half in it while only the ports are
    /// *collapsed*. The caller adds the click.
    fn minimize_button(
        &self,
        uid: &str,
        x: f32,
        header_h: f32,
        minimized: bool,
        collapsed: bool,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let t = &self.theme;
        let z = self.canvas.viewport.zoom as f32;
        let mini = (MINIMIZE_SIZE * z).round();
        let hover = t.minimize_hover;
        let group = SharedString::from(format!("minimize:{uid}"));
        div()
            .id(SharedString::from(format!("minimize:{uid}")))
            .debug_selector(sel(format!("minimize:{uid}")))
            .group(group.clone())
            .absolute()
            .left(px(x))
            .top(px(((header_h - mini) / 2.0).round()))
            .size(px(mini))
            .rounded_full()
            .bg(hsla(if minimized { t.minimize_minimized } else { t.minimize_normal }))
            .hover(move |s| s.bg(hsla(hover)))
            .when(collapsed && !minimized, |d| {
                // The lower half: as wide as the circle, half as high, its
                // lower corners rounded by the radius.
                d.child(
                    div()
                        .absolute()
                        .left_0()
                        .bottom_0()
                        .w(px(mini))
                        .h(px(mini / 2.0))
                        .rounded_bl(px(mini / 2.0))
                        .rounded_br(px(mini / 2.0))
                        .bg(hsla(t.minimize_minimized))
                        .debug_selector(sel(format!("minimize-half:{uid}")))
                        .group_hover(group, move |s| s.bg(hsla(hover))),
                )
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }

    /// A group header's configure button (`DiamondButton`) for *uid* at
    /// *x*: a square with rounded corners turned by 45°, as wide and tall
    /// as the minimize circle and painted like it.
    fn diamond_button(&self, uid: &str, x: f32, header_h: f32) -> gpui_kit::Stateful<gpui_kit::Div> {
        let t = &self.theme;
        let z = self.canvas.viewport.zoom as f32;
        let mini = (MINIMIZE_SIZE * z).round();
        let hover = t.minimize_hover;
        let group = SharedString::from(format!("group-configure:{uid}"));
        div()
            .id(SharedString::from(format!("group-configure:{uid}")))
            .debug_selector(sel(format!("group-configure:{uid}")))
            .group(group.clone())
            .absolute()
            .left(px(x))
            .top(px(((header_h - mini) / 2.0).round()))
            .size(px(mini))
            .child(
                gpui_kit::svg()
                    .data(DIAMOND_SVG.as_bytes())
                    .size(px(mini))
                    .text_color(hsla(t.minimize_normal))
                    .group_hover(group, move |s| s.text_color(hsla(hover))),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .tooltip(|window, cx| Tooltip::new("Configure group").build(window, cx))
    }
}

impl WeaveWindow {
    /// The canvas: the grid, groups, wires, nodes, minimap and menus, and
    /// the pointer gestures over them (the dock's centre panel draws it).
    pub(crate) fn surface(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.center_on_open {
            let screen = self.screen();
            // Once the canvas has a size and keeps it a frame (the dock
            // settles its splits over the first frames).
            let settled = self.open_size.replace((screen.w, screen.h)) == Some((screen.w, screen.h));
            if screen.w > 0.0 && screen.h > 0.0 && settled {
                if let Some(b) = self.canvas.layout.bounds() {
                    let zoom = self.canvas.viewport.zoom;
                    self.canvas.viewport.pan = Point::new(
                        screen.w / 2.0 - (b.x + b.w / 2.0) * zoom,
                        screen.h / 2.0 - (b.y + b.h / 2.0) * zoom,
                    );
                }
                self.center_on_open = false;
            } else {
                // The canvas is laid out on this frame: centre on the next
                // that has the same size.
                window.request_animation_frame();
            }
        }
        let vp = self.canvas.viewport;
        let area = self.area.clone();
        let shown = self.canvas.visible(self.screen(), CULL_MARGIN);
        // What the paint step strokes, layer by layer.
        let world_view = vp.rect_to_world(self.screen());
        let groups: Vec<Rect> =
            shown.groups.iter().map(|&i| vp.rect_to_screen(self.canvas.layout.groups[i].1)).collect();
        // Wires in their source port's type colour, each over its shadow and
        // its outline (Qt's trace); one whose port has gone is drawn in red
        // to its node's edge.
        let th = self.theme.clone();
        let g = th.geometry;
        let z = vp.zoom as f32;
        let mut strokes: Vec<Stroke> = Vec::new();
        let detached = self.canvas.detached_wire().cloned();
        for &i in &shown.wires {
            let w = &self.canvas.layout.wires[i];
            // A wire picked up by its input end is drawn as the pending wire.
            if detached.as_ref() == Some(&w.wire) {
                continue;
            }
            let line = w.polyline(32);
            let src = self.canvas.graph.nodes.get(&w.wire.src);
            // A wire from a passthrough, disabled or failed node takes its
            // tint and fades with it.
            let overlay = src.map_or([0; 4], |n| state_visual(&n.state, n.error.is_some()).0);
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
            // Qt's shadow pen is a pixel wider than the trace.
            strokes.push(Stroke {
                line: line.clone(),
                color: fade(th.trace_shadow),
                width: width + z,
                offset: (1.5 * z, 2.5 * z),
            });
            strokes.push(Stroke {
                line: line.clone(),
                color: fade(th.trace_outline),
                width: width + 2.0 * g.trace_outline_width as f32 * z,
                offset: (0.0, 0.0),
            });
            strokes.push(Stroke { line, color, width, offset: (0.0, 0.0) });
        }
        // The wire being drawn: Qt's `DragTrace`, a dashed pen (`drag_style`)
        // in the wire style.
        let mut dashed: Vec<Stroke> = Vec::new();
        // Let go over nothing, it stays drawn to where it was let go while
        // the menu it opened is up.
        let dropped = match self.menu.as_ref().map(|m| (&m.target, m.at)) {
            Some((menu::MenuTarget::Drop { node, port, output }, at)) => {
                self.canvas.loose_wire(node, port, *output, at)
            }
            _ => None,
        };
        if let Some(line) = self.canvas.pending_wire().or(dropped) {
            dashed.push(Stroke {
                line,
                color: th.drag_color,
                width: g.drag_width as f32 * z,
                offset: (0.0, 0.0),
            });
        }
        if let Some(b) = self.canvas.band() {
            let corners = vec![
                Point::new(b.x, b.y),
                Point::new(b.x + b.w, b.y),
                Point::new(b.x + b.w, b.y + b.h),
                Point::new(b.x, b.y + b.h),
                Point::new(b.x, b.y),
            ];
            strokes.push(Stroke { line: corners, color: th.sel_border, width: 1.0, offset: (0.0, 0.0) });
        }
        for gd in &self.canvas.guides {
            let line = if gd.vertical {
                vec![Point::new(gd.at, world_view.y), Point::new(gd.at, world_view.y + world_view.h)]
            } else {
                vec![Point::new(world_view.x, gd.at), Point::new(world_view.x + world_view.w, gd.at)]
            };
            strokes.push(Stroke {
                line,
                color: with_alpha(th.sel_border, 200),
                width: 1.0,
                offset: (0.0, 0.0),
            });
        }
        // The grid, as Qt's `GridRenderer` draws it (none when too dense).
        let grid_type = self.canvas.grid_type;
        let (xs, ys) = weave_view::grid::lines(world_view, self.canvas.grid, grid_type);
        let mut dots: Vec<(Point, bool)> = Vec::new();
        if grid_type.dots() {
            for &(x, ax) in &xs {
                for &(y, ay) in &ys {
                    dots.push((Point::new(x, y), ax && ay));
                }
            }
        }
        let (grid_lines, grid_ys) = if grid_type.dots() { (Vec::new(), Vec::new()) } else { (xs, ys) };
        let (grid_color, group_color) = (hsla(th.grid_color), hsla(with_alpha(th.sel_border, 170)));
        // Qt's pens scale with the zoom and antialias, so a pen thinner than
        // a pixel draws fainter, not thinner: a quad that small would snap
        // to whole pixels unevenly (the grid shimmers). Each mark keeps a
        // floor size, its color faded by the share of it the pen covers.
        // Sizes are in device pixels (*sf* per logical one) and whole: a
        // fractional pen would land on the pixel grid differently for each
        // line and at each pan (the width flickers). The fraction the
        // rounding drops comes back as alpha.
        let dot_w = move |major: bool, sf: f32| {
            let w = if major { weave_view::grid::DOT_MAJOR_WIDTH } else { weave_view::grid::DOT_WIDTH };
            let (d, floor) = (w as f32 * z * sf, 1.5f32 * sf);
            let mut c = grid_color;
            if d < floor {
                c.a *= (d / floor) * (d / floor);
            }
            let d = d.max(floor);
            let n = d.round().max(1.0);
            c.a *= ((d / n) * (d / n)).min(1.0);
            (n, c)
        };
        let line_w = move |major: bool, sf: f32| {
            let w = if major { weave_view::grid::LINE_MAJOR_WIDTH } else { weave_view::grid::LINE_WIDTH };
            let d = w as f32 * z * sf;
            let n = d.round().max(1.0);
            let mut c = grid_color;
            c.a *= (d / n).min(1.0);
            (n, c)
        };
        let painter = canvas(
            move |bounds, _window, _cx| {
                area.set(bounds);
                bounds
            },
            move |bounds, _prepaint, window, _cx| {
                let o = bounds.origin;
                let at = move |p: Point| {
                    let s = vp.to_screen(p);
                    point(o.x + px(s.x as f32), o.y + px(s.y as f32))
                };
                let sf = window.scale_factor().max(0.5);
                // A mark *n* device pixels wide centred on *c* starts on a
                // whole device pixel, so equal pens look equal everywhere.
                let edge = move |c: Pixels, n: f32| px((f32::from(c) * sf - n / 2.0).round() / sf);
                for (p, major) in &dots {
                    let (c, (n, color)) = (at(*p), dot_w(*major, sf));
                    let d = px(n / sf);
                    window.paint_quad(
                        fill(Bounds::new(point(edge(c.x, n), edge(c.y, n)), size(d, d)), color)
                            .corner_radii(d / 2.0),
                    );
                }
                let (top, bottom) = (o.y, o.y + bounds.size.height);
                let (left, right) = (o.x, o.x + bounds.size.width);
                for &(x, major) in &grid_lines {
                    let (c, (n, color)) = (at(Point::new(x, 0.0)).x, line_w(major, sf));
                    window.paint_quad(fill(
                        Bounds::new(point(edge(c, n), top), size(px(n / sf), bottom - top)),
                        color,
                    ));
                }
                for &(y, major) in &grid_ys {
                    let (c, (n, color)) = (at(Point::new(0.0, y)).y, line_w(major, sf));
                    window.paint_quad(fill(
                        Bounds::new(point(left, edge(c, n)), size(right - left, px(n / sf))),
                        color,
                    ));
                }
                for r in &groups {
                    let mut b = PathBuilder::stroke(px(1.5));
                    let sat = |x: f64, y: f64| point(o.x + px(x as f32), o.y + px(y as f32));
                    b.move_to(sat(r.x, r.y));
                    b.line_to(sat(r.x + r.w, r.y));
                    b.line_to(sat(r.x + r.w, r.y + r.h));
                    b.line_to(sat(r.x, r.y + r.h));
                    b.close();
                    if let Ok(path) = b.build() {
                        window.paint_path(path, group_color);
                    }
                }
                for s in dashed {
                    // Qt's DashLine: 4 widths on, 2 off.
                    let wd = s.width.max(0.5);
                    let mut b = round_stroke(wd).dash_array(&[px(4.0 * wd), px(2.0 * wd)]);
                    for (i, p) in s.line.iter().enumerate() {
                        if i == 0 {
                            b.move_to(at(*p));
                        } else {
                            b.line_to(at(*p));
                        }
                    }
                    if let Ok(path) = b.build() {
                        window.paint_path(path, hsla(s.color));
                    }
                }
                for s in strokes {
                    let mut b = round_stroke(s.width.max(0.5));
                    let d = point(px(s.offset.0), px(s.offset.1));
                    for (i, p) in s.line.iter().enumerate() {
                        if i == 0 {
                            b.move_to(at(*p) + d);
                        } else {
                            b.line_to(at(*p) + d);
                        }
                    }
                    if let Ok(path) = b.build() {
                        window.paint_path(path, hsla(s.color));
                    }
                }
            },
        )
        .absolute()
        .size_full();

        let nodes = self.nodes(&shown.boxes, window, cx);
        let minimap = self.minimap_overlay(window, cx);
        let catalog = self.menu_overlay(cx);
        let surface = div()
            .id("canvas")
            .debug_selector(sel("canvas".into()))
            .relative()
            .flex_1()
            .h_full()
            .overflow_hidden()
            .bg(hsla(th.canvas_bg))
            .when(
                self.grip_hovered.is_some()
                    || matches!(self.canvas.gesture, weave_view::Gesture::Resize { .. }),
                |s| s.cursor_nwse_resize(),
            )
            // A group's splitter handle: along its axis.
            .when_some(self.gutter_cursor(), |s, horizontal| {
                if horizontal { s.cursor_col_resize() } else { s.cursor_row_resize() }
            })
            // Off the canvas, no grip is under the pointer.
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if !*over && (this.grip_hovered.take().is_some() | this.gutter_hovered.take().is_some()) {
                    cx.notify();
                }
            }))
            .child(painter)
            .children(nodes)
            .children(minimap)
            .children(catalog)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    this.focus_canvas(window, cx);
                    // A press moves the selection, and the keyboard with it: an
                    // edit left without it is committed first (a headless click
                    // sends no blur, `09` §A5.2).
                    this.flush_pending_edits_in(window, cx);
                    let p = this.local(ev.position);
                    if this.menu.is_some() {
                        // A click outside the menu closes it (its own
                        // entries handle their clicks first).
                        this.menu = None;
                        this.menu_input = None;
                        this.menu_subscription = None;
                    }
                    if ev.click_count >= 2 {
                        let ctrl = ev.modifiers.control || ev.modifiers.platform;
                        match this.canvas.hit(p) {
                            // A double-click on a port takes its wires off
                            // (Qt's `_clear_port_connections`).
                            weave_view::Hit::Port { node, name, output } => {
                                this.canvas.cancel();
                                let r = this.canvas.disconnect_port(&node, &name, output);
                                this.report(r);
                                cx.notify();
                                return;
                            }
                            // Ctrl + double-click clones the node (Qt's
                            // `_execute_clone`).
                            weave_view::Hit::Node { uid, .. } if ctrl => {
                                this.canvas.cancel();
                                let r = this.canvas.clone_node(&uid);
                                this.report(r);
                                cx.notify();
                                return;
                            }
                            _ => {}
                        }
                        // A group's header: a double-click on its title
                        // renames it there; elsewhere on it, nothing (its
                        // diamond configures it).
                        let world = this.canvas.viewport.to_world(p);
                        let group = match this.canvas.hit(p) {
                            weave_view::Hit::Node { uid, header: true } => this
                                .canvas
                                .layout
                                .group_of(&uid)
                                .filter(|g| g.header.contains(world))
                                .map(|g| g.uid.clone()),
                            _ => None,
                        };
                        if let Some(g) = group {
                            this.canvas.cancel();
                            if this.on_group_title(&g, p, window) {
                                cx.defer_in(window, move |this, window, cx| this.edit_title(&g, window, cx));
                            }
                            return;
                        }
                        // A double-click on a title renames the node there.
                        if let Some(uid) = this.title_at(p) {
                            this.canvas.cancel();
                            // After the press: the window's own focus
                            // handling would take the field's focus back.
                            cx.defer_in(window, move |this, window, cx| this.edit_title(&uid, window, cx));
                            return;
                        }
                    }
                    this.canvas.pointer_down(p, PointerButton::Left, mods(&ev.modifiers));
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    this.focus_canvas(window, cx);
                    this.flush_pending_edits_in(window, cx);
                    let p = this.local(ev.position);
                    this.menu = None;
                    // Ctrl + right double-click frames the node there, or
                    // everything (Qt's `_focus_on_item`).
                    if ev.click_count >= 2 && (ev.modifiers.control || ev.modifiers.platform) {
                        this.right_down = None;
                        this.canvas.selection = match this.canvas.hit(p) {
                            weave_view::Hit::Node { uid, .. } => [uid].into_iter().collect(),
                            _ => Default::default(),
                        };
                        let screen = this.screen();
                        this.canvas.focus_selection(screen);
                        cx.notify();
                        return;
                    }
                    this.right_down = Some(p);
                    // A right drag on the empty canvas pans, as in Qt.
                    this.canvas.pointer_down(p, PointerButton::Right, mods(&ev.modifiers));
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                    let p = this.local(ev.position);
                    this.last_outcome = Some(this.canvas.pointer_up(p));
                    // A click, not a drag: the menu for what is under it
                    // (not with Ctrl, which Qt keeps for framing).
                    let ctrl = ev.modifiers.control || ev.modifiers.platform;
                    if this.right_down.take().is_some_and(|d| (d.x - p.x).hypot(d.y - p.y) < MENU_CLICK_SLOP)
                        && !ctrl
                    {
                        this.context_menu(p, window, cx);
                    }
                    this.right_field = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                    let p = this.local(ev.position);
                    this.canvas.pointer_down(p, PointerButton::Middle, mods(&ev.modifiers));
                    cx.notify();
                }),
            )
            .on_modifiers_changed(cx.listener(|this, ev: &gpui_kit::ModifiersChangedEvent, _w, cx| {
                this.canvas.modifiers = mods(&ev.modifiers);
                cx.notify();
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                this.canvas.modifiers = mods(&ev.modifiers);
                let p = this.local(ev.position);
                let (was, due) = (this.minimap.minimized(), this.minimap.due());
                if this.minimap_move(p) {
                    this.grip_hovered = None;
                    cx.notify();
                } else if !matches!(this.canvas.gesture, weave_view::Gesture::Idle) {
                    this.canvas.pointer_move(p);
                    cx.notify();
                } else {
                    // The grip under the pointer, by the canvas's own hit
                    // test, so it lights up wherever a press would take it.
                    let grip = this.canvas.grip_at(p);
                    let gutter = if grip.is_none() { this.canvas.gutter_at(p) } else { None };
                    if grip != this.grip_hovered || gutter != this.gutter_hovered {
                        this.grip_hovered = grip;
                        this.gutter_hovered = gutter;
                        cx.notify();
                    } else if this.minimap.minimized() != was || this.minimap.due() != due {
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                    if this.minimap_release() {
                        cx.notify();
                        return;
                    }
                    let p = this.local(ev.position);
                    let outcome = this.canvas.pointer_up(p);
                    match &outcome {
                        Outcome::Refused(e) => this.status = Some(e.to_string()),
                        Outcome::Dropped { node, port, output, at } => {
                            let target =
                                MenuTarget::Drop { node: node.clone(), port: port.clone(), output: *output };
                            this.open_menu(target, *at, window, cx);
                        }
                        _ => {}
                    }
                    this.last_outcome = Some(outcome);
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, ev: &MouseUpEvent, _w, cx| {
                    let p = this.local(ev.position);
                    this.last_outcome = Some(this.canvas.pointer_up(p));
                    cx.notify();
                }),
            )
            .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, _w, cx| {
                // Qt zooms one step a wheel event, in when the wheel turns
                // up (a positive delta); smooth scrolling adds up to steps.
                let notches = match ev.delta {
                    ScrollDelta::Lines(l) if l.y != 0.0 => l.y.signum() as i32,
                    ScrollDelta::Lines(_) => 0,
                    ScrollDelta::Pixels(p) => {
                        this.wheel_rest += f32::from(p.y);
                        let n = (this.wheel_rest / WHEEL_NOTCH_PX).trunc();
                        this.wheel_rest -= n * WHEEL_NOTCH_PX;
                        n as i32
                    }
                };
                if notches != 0 {
                    let p = this.local(ev.position);
                    this.canvas.scroll(p, notches);
                    cx.notify();
                }
            }));

        surface.into_any_element()
    }

    /// The toolbar over the dock.
    /// §17.3's relaunch banner: what an agent asked for, and the two answers a
    /// person has — **Restart** and **Not now**. Drawn above the dock while
    /// [`WeaveWindow::relaunch_banner`] is set; Weave never restarts on its own
    /// (D79).
    fn relaunch_banner_element(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let reason = self.relaunch_banner.clone()?;
        self.ensure_lace(cx);
        let handle = cx.entity().downgrade();
        let restart =
            banner_button("banner:relaunch:restart", "Restart", handle.clone(), |w| w.accept_relaunch());
        let dismiss =
            banner_button("banner:relaunch:dismiss", "Not now", handle, |w| w.dismiss_relaunch_banner());
        Some(
            div()
                .id("banner:relaunch")
                .debug_selector(sel("banner:relaunch".into()))
                .w_full()
                .flex()
                .gap_2()
                .items_center()
                .px_2()
                .py_1()
                .bg(cx.theme().title_bar)
                .text_color(cx.theme().foreground)
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .flex_1()
                        .child(SharedString::from(format!("An agent asks to restart Weave: {reason}"))),
                )
                .child(restart)
                .child(dismiss)
                .into_any_element(),
        )
    }

    fn toolbar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let style = format!("Wires: {}", self.canvas.wire_style.label());
        div()
            .h(px(TOOLBAR))
            .w_full()
            .flex()
            .gap_2()
            .items_center()
            .px_2()
            .bg(cx.theme().title_bar)
            .text_color(cx.theme().foreground)
            .border_b_1()
            .border_color(cx.theme().border)
            .child(self.file_tool(cx))
            .child(self.tool("undo", "Undo", |w, cx| w.undo(cx), cx))
            .child(self.tool("redo", "Redo", |w, cx| w.redo(cx), cx))
            .child(self.tool("evaluate", "Evaluate", |w, cx| w.evaluate(cx), cx))
            .child(self.tool("fit", "Fit", |w, cx| w.fit(cx), cx))
            .child(self.tool("arrange", "Arrange", |w, cx| w.arrange(cx), cx))
            .child(self.tool("wires", &style, |w, cx| w.toggle_wires(cx), cx))
            .child(self.tool("copy", "Copy", |w, cx| w.copy(cx), cx))
            .child(self.tool("paste", "Paste", |w, cx| w.paste(cx), cx))
            .child(self.tool("delete", "Delete", |w, cx| w.delete(cx), cx))
            .child(self.tool("theme", &format!("Theme: {}", self.theme.lace), |w, cx| w.next_palette(cx), cx))
            .child(self.tool(
                "geometry",
                if self.theme.neo { "Neo" } else { "Basic" },
                |w, cx| w.toggle_geometry(cx),
                cx,
            ))
            .child(SharedString::from(format!(
                "rev {}{}",
                self.canvas.graph.revision,
                if self.unsaved() { " *" } else { "" }
            )))
            .children(self.status.clone().map(|s| {
                div()
                    .text_color(cx.theme().danger)
                    .debug_selector(sel("status".into()))
                    .child(SharedString::from(s))
            }))
            .into_any_element()
    }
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
        if self.window_closed.is_none() {
            self.first_frame(window, cx);
        }
        // M7.2: a compiled app is no editor. Its own frame -- the app bar and
        // the mirrored panels' dock, with no canvas in it -- replaces the
        // toolbar, the canvas's actions and the file commands below.
        if self.app.is_some() {
            return self.render_app(window, cx);
        }
        // The keymap: each canvas command's keys act while the canvas holds
        // the focus (not while a node's or a panel's input does).
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        if window.focused(cx).is_none() {
            window.focus(&focus, cx);
        }
        // The dock's placement pass: gpui-kit places a panel as the frame that
        // draws it measures it, and settles an arrangement over several frames,
        // so this is the one piece of frame work left. It decides nothing --
        // every panel, layout and `silk.*` dock is put there by a handler
        // (`Panels`, `pending_layout`, `ext_open`) -- it only places what those
        // handlers already hold.
        self.sync_dock(window, cx);
        let toolbar = self.toolbar(cx);
        // §17.3: an agent's restart request, above the dock until a person
        // answers it (never acted on by itself, D79).
        let banner = self.relaunch_banner_element(cx);
        let dock = self.sidebars.clone();
        let dialog = self.layouts_dialog(cx);
        let group_dialog = self.group_dialog_element(cx);
        let mut root = div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .key_context(KEY_CONTEXT)
            .track_focus(&focus)
            .child(toolbar)
            .children(banner)
            .child(div().flex_1().w_full().min_h_0().children(dock))
            .children(dialog)
            .children(group_dialog);
        macro_rules! on {
            ($($t:ident => $id:ident,)*) => {$(
                let f = focus.clone();
                root = root.on_action(cx.listener(move |this, _: &canvas_action::$t, window, cx| {
                    if f.is_focused(window) {
                        this.run_action(actions::$id, cx);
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
mod tests {
    use super::*;

    #[test]
    fn tween_eases_out_and_retargets_from_where_it_is() {
        let start = Instant::now();
        let mut t = Tween { from: 0.0, to: 2.0, start, secs: 0.1 };
        let half = start + Duration::from_millis(50);
        // OutQuad: three quarters of the way at half the time.
        assert!((t.value(half) - 1.5).abs() < 1e-9);
        assert!(t.running(half));
        assert_eq!(t.value(start + Duration::from_millis(100)), 2.0);
        assert!(!t.running(start + Duration::from_millis(100)));
        t.retarget(0.0, 0.1, half);
        assert!((t.from - 1.5).abs() < 1e-9);
        assert_eq!(t.to, 0.0);
        assert!(!Tween::still(1.0).running(Instant::now()));
    }
}
