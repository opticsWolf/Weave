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
//!   steppers for numbers and text, checkboxes, radio buttons, buttons,
//!   progress bars, readouts, each edit one `param.set`) and per-node
//!   mirrors -- and the session layouts that put them back (Ctrl+1...9);
//! * the toolbar (kit buttons): undo, redo, evaluate, fit, arrange, wire
//!   style, copy, paste, delete, and the theme (palette, Basic or Neo).
//!
//! Every element a test needs carries a debug selector (`node:<uid>`,
//! `port:<uid>:<in|out>:<name>`, `field:<name>`, `field:<name>:input`,
//! `tool:undo`, `catalog:<kind>`, ...), so the headless tests (GPUI's test
//! platform) click what a user clicks. With GPUI Fast (the `gpui-fast`
//! feature) the window notifies whenever the model changed, which is what
//! retained mode needs.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use lyon::tessellation::{LineCap, LineJoin};

use gpui_kit::component::input::{Editor, EditorState, InputEvent, InputState, TextareaState};
use gpui_kit::component::text::TextView;
use gpui_kit::component::Sizable as _;
use lace_widgets::controls::{
    CheckBox, CheckState, ComboBox, LineEdit, ProgressBar, PushButton, RadioButton, Separator, SpinBox, TextEdit,
    ToolButton,
};
use lace_widgets::views::{ItemModel, ItemView, Mode, ModelEvent, NodeId, Value as ItemValue, ViewEvent};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    canvas, div, fill, linear_color_stop, linear_gradient, point, prelude::*, px, size, AnyElement, App, BoxShadow, ElementId,
    Bounds, ClickEvent, Context, Entity, FontWeight, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, PathStyle, StrokeOptions,
    Pixels, ScrollDelta, ScrollWheelEvent, SharedString, Subscription, Window, Focusable as _,
};
use serde_json::{json, Value as J};
pub use weave_gpui_ext;
pub use weave_view;

pub mod dock;
pub mod file;
pub mod group_dialog;
pub mod icons;
pub mod legacy;
pub mod map;
pub mod pulse;
pub mod menu;
pub mod theme;
pub mod theme_file;
pub mod title;
#[doc(hidden)]
pub mod theme_data;
use weave_view::{
    actions,
    field_menu::{self, FieldCommand},
    form::{list_items, plot_series, table_parts, tree_ticks, DisplayFormat, Field, TreeItem, Widget},
    geometry::{NodeBox, RowSize},
    graph::NodeView,
    permissions,
    Button as PointerButton, CanvasView, Client, Form, Metrics, Modifiers, Outcome, Point, Rect,
};

pub use menu::{CanvasMenu, MenuItem, MenuTarget};
use theme::{blend, highlight, mix_rgb, shift, state_visual, title_on, wire_fade, with_alpha, NodeTheme, Rgba};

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
const LABEL_INSET: f64 = 15.0;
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
/// output's on one row.
const PORT_LABEL_GAP: f32 = 40.0;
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
const STATES: [(&str, Rgba); 3] =
    [("NORMAL", [100, 220, 100, 255]), ("PASSTHROUGH", [255, 180, 50, 255]), ("DISABLED", [220, 60, 60, 255])];

/// The sizes a window lays nodes out with under *theme*: Qt's.
pub fn metrics_for(theme: &NodeTheme) -> Metrics {
    Metrics {
        node_width: 200.0,
        header: HEADER.max(theme.geometry.header_height),
        port_row: if theme.neo { 28.0 } else { 26.0 },
        body_padding: if theme.neo { 5.0 } else { 4.5 },
        port_radius: theme.geometry.port_radius,
        wire_slop: 5.0,
        field_row: FIELD_ROW,
        separator_row: SEPARATOR_ROW,
        tall_row: TALL_ROW,
        form_gap: FORM_TOP + FORM_BOTTOM,
        // A 12 px caption character, on average (Segoe UI).
        form_char: 6.5,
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

fn label_glyph(label: &str) -> Option<impl Fn(Hsla) -> AnyElement + 'static> {
    let (stem, tint) = icons::button_icon(label)?;
    let svg = icons::widget_icon(stem)?;
    Some(move |ink: Hsla| {
        let c: Hsla = tint.map_or(ink, |t| gpui_kit::rgb(t).into());
        gpui_kit::svg().data(svg).flex_none().size(px(14.0)).text_color(c).into_any_element()
    })
}

/// Qt's `PortLabel` text: the port and its type.
/// Qt's RoundCap/RoundJoin pen for a stroke *width* wide.
fn round_stroke(width: f32) -> PathBuilder {
    PathBuilder::stroke(px(width)).with_style(PathStyle::Stroke(
        StrokeOptions::default().with_line_width(width).with_line_cap(LineCap::Round).with_line_join(LineJoin::Round),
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

fn port_label(name: &str, datatype: &str) -> String {
    if datatype.is_empty() || datatype.eq_ignore_ascii_case("any") {
        name.to_string()
    } else {
        format!("{name} ({datatype})")
    }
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
    pub canvas: CanvasView<Box<dyn Client>>,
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
    subscriptions: Vec<Subscription>,
    /// The node under the pointer (its hover glow).
    hovered: Option<String>,
    /// The node whose resize grip is under the pointer.
    grip_hovered: Option<String>,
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
    /// The session file: where it is, Recent Files, the title shown.
    pub file: file::SessionFile,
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
        J::Number(n) => n.as_i64().map_or_else(|| ItemValue::Float(n.as_f64().unwrap_or(0.0)), ItemValue::Int),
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
    let mut points = series.iter().flat_map(|(xs, ys)| xs.iter().zip(ys)).filter(|(x, y)| x.is_finite() && y.is_finite());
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
        (Widget::Float { decimals, .. }, v) => format!("{:.*}", *decimals as usize, v.as_f64().unwrap_or(0.0)),
        (Widget::Int { .. }, v) => v.as_i64().unwrap_or(0).to_string(),
        (_, J::String(s)) => s.clone(),
        (_, other) => weave_view::form::py_str(other),
    }
}

struct WeaveHost {
    window: gpui_kit::WeakEntity<WeaveWindow>,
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

    fn call_control(&self, method: &str, params: J, cx: &mut App) -> Result<J, weave_view::ViewError> {
        self.window
            .update(cx, |w, cx| {
                let r = w.canvas.client.call(method, params);
                let ok = r.is_ok();
                if let Err(e) = &r {
                    w.status = Some(e.to_string());
                } else {
                    w.status = None;
                    let _ = w.canvas.sync();
                }
                if ok || w.status.is_some() {
                    cx.notify();
                }
                r
            })
            .unwrap_or_else(|_| Err(weave_view::ViewError::new(weave_view::ViewError::TRANSPORT, "window closed")))
    }

    fn set_status(&self, message: Option<String>, cx: &mut App) {
        let _ = self.window.update(cx, |w, cx| {
            w.status = message;
            cx.notify();
        });
    }
}

impl WeaveWindow {
    pub fn new(mut canvas: CanvasView<Box<dyn Client>>) -> Self {
        let theme = NodeTheme::by_name(DEFAULT_THEME).expect("a basic theme");
        canvas.set_metrics(metrics_for(&theme));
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
            subscriptions: Vec::new(),
            hovered: None,
            grip_hovered: None,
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
            settings: None,
            panels: weave_view::panels::Panels::with_inspector(),
            dock: None,
            dock_skin: None,
            sidebars: None,
            canvas_panel: None,
            panel_views: HashMap::new(),
            extensions: weave_gpui_ext::ExtensionRegistry::new(),
            ext_open: BTreeMap::new(),
            ext_panel_views: HashMap::new(),
            pending_layout: None,
            layout_draft: None,
            layout_names: Vec::new(),
            layout_problem: None,
            group_dialog: None,
            file: file::SessionFile::default(),
        }
    }

    /// Draw every widget, menu and panel at central font scale *scale*
    /// (clamped to Lace's range), and keep it in the settings. The canvas's
    /// nodes keep following its zoom.
    pub fn set_font_scale(&mut self, scale: f32, cx: &mut gpui_kit::App) {
        let (lo, hi) = lace_widgets::FONT_SCALE_RANGE;
        let scale = scale.clamp(lo, hi);
        lace_widgets::set_font_scale(scale, cx);
        if self.font_scale != scale {
            self.font_scale = scale;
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
        lace_widgets::install(lace_widgets::LaceStyle::new(&theme.chrome, &lace_gpui::engine::build(&theme.chrome)), cx);
        if self.font.is_none() {
            let installed = cx.text_system().all_font_names();
            self.font = NODE_FONTS.iter().find(|f| installed.iter().any(|n| n == *f)).map(|f| SharedString::from(*f));
        }
        self.canvas.set_metrics(metrics_for(&theme));
        self.theme = theme;
        self.restyle_dock(cx);
        true
    }

    /// Every theme the window can draw in: the sixteen, then those loaded
    /// from files.
    pub fn theme_names(&self) -> Vec<String> {
        let mut names: Vec<String> = theme::theme_names().into_iter().map(String::from).collect();
        for t in &self.file_themes {
            if !names.contains(&t.name) {
                names.push(t.name.clone());
            }
        }
        names
    }

    /// Load the theme file at *path* (see [`theme_file`]), draw in it and
    /// keep it for later sessions; its name, or why not.
    pub fn load_theme_file(&mut self, path: &std::path::Path, cx: &mut Context<Self>) -> Result<String, String> {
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
        f32::from(window.text_system().shape_line(SharedString::from(text.to_string()), size, &[run], None).width)
    }

    /// The width each side's port labels may take on a node *w* wide (Qt's
    /// `_fit_port_labels`): none (`None`) when both sides fit beside the
    /// middle gap; else each its share of the room by its widest label,
    /// never under its shortest elision.
    fn label_rooms(&self, node: &NodeView, w: f32, z: f32, window: &Window) -> (Option<f32>, Option<f32>) {
        let size = px(LABEL_PX * z);
        let inset = LABEL_INSET as f32 * z;
        let widest = |ports: &[weave_view::graph::PortView]| {
            ports
                .iter()
                .map(|p| self.text_width(&port_label(&p.name, &p.datatype), size, p.connected, window) + inset)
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
            (true, _, false) => ("node.collapse_ports", json!({"uid": uid, "collapsed": false, "minimized": false})),
            (true, _, true) => ("node.collapse_ports", json!({"uid": uid, "collapsed": true, "minimized": false})),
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
    pub fn open(client: Box<dyn Client>) -> Result<Self, weave_view::ViewError> {
        Ok(Self::new(CanvasView::open(client)?))
    }

    pub fn with_extensions(mut self, extensions: weave_gpui_ext::ExtensionRegistry) -> Self {
        self.set_extensions(extensions);
        self
    }

    pub fn set_extensions(&mut self, extensions: weave_gpui_ext::ExtensionRegistry) {
        let mut open = BTreeMap::new();
        for ext in extensions.dock_extensions() {
            let id = ext.id().to_string();
            let was = self.ext_open.get(&id).copied().unwrap_or_else(|| ext.default_open());
            open.insert(id, was);
        }
        self.ext_open = open;
        self.extensions = extensions;
        let reg = self.extensions.clone();
        self.canvas.set_body_measure(Some(std::sync::Arc::new(move |node| {
            let body = reg.body_renderer(&node.kind)?;
            let h = body.preferred_height(node);
            let full = body.placement() == weave_gpui_ext::BodyPlacement::Full;
            // Enforce a positive floor when a BodyRenderer keeps the default
            // `preferred_height() == 0.0` so `node-body:{uid}` remains enclosed
            // inside `NodeBox.rect`.
            let h = if h > 0.0 { h } else { FIELD_ROW * 2.0 };
            Some((h, full))
        })));
    }

    pub fn extensions(&self) -> &weave_gpui_ext::ExtensionRegistry {
        &self.extensions
    }

    pub(crate) fn show_all_ext_panels(&mut self) {
        for v in self.ext_open.values_mut() {
            *v = true;
        }
    }

    pub(crate) fn hide_all_ext_panels(&mut self) {
        for v in self.ext_open.values_mut() {
            *v = false;
        }
    }

    fn extension_host(&self, cx: &Context<Self>) -> Rc<dyn weave_gpui_ext::ExtensionHost> {
        Rc::new(WeaveHost { window: cx.entity().downgrade() })
    }

    pub(crate) fn ext_panel_body(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut body = div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .debug_selector(sel(format!("ext-panel:{id}")));
        match self.extensions.resolve_dock_or_fallback(id, cx.theme().muted_foreground, &format!("ext-panel:{id}")) {
            Ok(ext) => {
                let ctx = weave_gpui_ext::DockCtx::new(id, self.extension_host(cx));
                body = body.child(ext.build(&ctx, window, cx));
            }
            Err(fallback) => body = body.child(fallback),
        }
        body.into_any_element()
    }

    fn build_field_ctx(&self, uid: &str, f: &Field, place: &str, zoom: f32, cx: &Context<Self>) -> weave_gpui_ext::FieldCtx {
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
            let alpha = (2.0 * (pulse::OPACITY.0 as f64 + phase * (pulse::OPACITY.1 - pulse::OPACITY.0) as f64)).min(255.0) as u8;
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
        let side = (TITLE_PX * 1.3).round() * z;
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
        let controls = (HEADER_RIGHT_PADDING
            + MINIMIZE_SIZE
            + 2.0 * HEADER_ITEM_SPACING
            + SLIDER_HEIGHT * SLIDER_WIDTH_RATIO) as f64
            * self.canvas.viewport.zoom;
        (head.contains(p) && p.x < head.x + head.w - controls).then_some(uid)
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
        let generation = self.canvas.generation;
        let r = self.canvas.sync();
        self.report(r);
        if self.canvas.generation != generation {
            // GPUI Fast reuses what did not change: say that this did.
            cx.notify();
        }
    }

    /// One poll: move the server's background evaluation on (what turned
    /// dirty evaluates by itself, as in Qt), then follow the server.
    pub fn poll(&mut self, cx: &mut Context<Self>) {
        let r = self.canvas.start();
        self.report(r);
        self.sync(cx);
    }

    /// Poll the server every *interval* (a live window).
    pub fn start_polling(&self, interval: Duration, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(interval).await;
            if this.update(cx, |w, cx| w.poll(cx)).is_err() {
                break;
            }
        })
        .detach();
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        let r = self.canvas.undo();
        self.report(r);
        cx.notify();
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        let r = self.canvas.redo();
        self.report(r);
        cx.notify();
    }

    pub fn evaluate(&mut self, cx: &mut Context<Self>) {
        let r = self.canvas.evaluate();
        self.report(r);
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
        if let Some((node, field)) = self.right_field.take() {
            if self.menu_field(&node, &field).is_some() {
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
        }
        let target = match self.canvas.hit(p) {
            weave_view::Hit::Port { node, name, output } => MenuTarget::Port { node, port: name, output },
            weave_view::Hit::Node { uid, .. } => {
                if !self.canvas.selection.contains(&uid) {
                    self.canvas.selection = [uid.clone()].into_iter().collect();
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
        if matches!(field.widget, Widget::Opaque { .. }) && !self.extensions.has_control_renderer(&field.kind) {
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
    pub fn text_edit(&mut self, uid: &str, name: &str, edit: menu::TextEdit, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::component::input::{Copy, Cut, Paste, SelectAll};
        let Some(state) = self.inputs.get(&(uid.to_string(), name.to_string(), "node".to_string())).cloned() else { return };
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
        let Some(f) = self.canvas.form(uid).and_then(|f| f.fields.into_iter().find(|f| f.name.as_deref() == Some(key)))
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
        if matches!(f.widget, Widget::Path { history, .. } if history > 0) {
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
        if let (Widget::Path { history, .. }, Some(name)) = (&f.widget, &f.name) {
            if *history > 0 {
                self.remember_path(uid, name, path, cx);
            }
        }
    }

    /// The text input of (*uid*, *field*), made the first time it is shown
    /// and kept in step with the server while it is not being typed in.
    fn input_for(&mut self, uid: &str, f: &Field, place: &str, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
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
            InputState::new(window, cx).default_value(text).placeholder(placeholder).context_menu(place != "node")
        });
        // A number's text is committed by its spin box (`spin_box`), which
        // also steps it; every other text box commits here.
        if !matches!(f.widget, Widget::Float { .. } | Widget::Int { .. }) {
            let (u, k) = (uid.to_string(), key.clone());
            let sub = cx.subscribe_in(&state, window, move |this, state, ev: &InputEvent, _window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let text = state.read(cx).value().to_string();
                    this.commit_input(&u, &k, &text, cx);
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
    fn path_field(&mut self, id: &str, uid: &str, f: &Field, place: &str, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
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
            let combo = ComboBox::new(SharedString::from(format!("{id}:recent")), recent.iter().map(|p| SharedString::from(p.clone())))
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
        let browse = self.icon_button(format!("{id}:browse"), action, tip, f.enabled, move |window, cx| {
            let _ = handle.update(cx, |w, cx| w.browse_path(&u, &fc, window, cx));
        }, cx);
        div()
            .flex_1()
            .flex()
            .items_center()
            .gap_1()
            .child(div().flex_1().h(gpui_kit::rems(1.5)).debug_selector(sel(format!("{id}:input"))).child(field))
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
            return frame.child(div().size_full().debug_selector(sel(format!("{id}:source"))).child(area)).into_any_element();
        }
        let text = input_text(f);
        let shown = if text.trim().is_empty() && editable {
            div()
                .italic()
                .text_color(cx.theme().muted_foreground)
                .child("Click to edit Markdown...")
                .into_any_element()
        } else {
            TextView::markdown(SharedString::from(format!("{id}:text")), text).selectable(!editable).into_any_element()
        };
        let view = div()
            .id(SharedString::from(format!("{id}:view")))
            .size_full()
            .overflow_y_scroll()
            .debug_selector(sel(format!("{id}:view")))
            .child(shown);
        let view = if editable {
            let (u, fc, p) = (uid.to_string(), f.clone(), place.to_string());
            view.cursor_text().on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| this.edit_markdown(&u, &fc, &p, window, cx)),
            )
        } else {
            view
        };
        frame.child(view).into_any_element()
    }

    /// Start editing Markdown field (*uid*, *f*) at *place*: its source in a
    /// text area with the keyboard; leaving the area commits it.
    pub fn edit_markdown(&mut self, uid: &str, f: &Field, place: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = f.name.clone() else { return };
        let slot = (uid.to_string(), name.clone(), place.to_string());
        let text = input_text(f);
        // No kit menu: opening it would take the keyboard, which closes
        // the source (see `close_markdown_edits`).
        let state = cx.new(|cx| TextareaState::new(window, cx).default_value(text).context_menu(false));
        let s = slot.clone();
        let sub = cx.subscribe_in(&state, window, move |this, _state, ev: &InputEvent, _window, cx| {
            if matches!(ev, InputEvent::Blur) {
                this.close_markdown_edit(&s, cx);
            }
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

    /// Close every Markdown source that no longer has the keyboard. The
    /// kit's blur event does the same, but not every focus change sends
    /// one (a click on the canvas in a headless window does not).
    fn close_markdown_edits(&mut self, window: &Window, cx: &mut Context<Self>) {
        let left: Vec<_> = self
            .markdown_edits
            .iter()
            .filter(|(_, s)| !s.read(cx).focus_handle(cx).is_focused(window))
            .map(|(slot, _)| slot.clone())
            .collect();
        for slot in left {
            self.close_markdown_edit(&slot, cx);
        }
    }

    /// The source of Markdown field (*uid*, *name*) at *place* while it is
    /// being edited, and whether its text area has the keyboard.
    pub fn markdown_source(&self, uid: &str, name: &str, place: &str, window: &Window, cx: &gpui_kit::App) -> Option<(String, bool)> {
        let state = self.markdown_edits.get(&(uid.to_string(), name.to_string(), place.to_string()))?.read(cx);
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
            Widget::Code { language } | Widget::Display { format: DisplayFormat::Code { language }, .. } => language.as_str(),
            Widget::Display { format: DisplayFormat::Diff, .. } => "diff",
            _ => "",
        };
        if let Some(state) = self.code_editors.get(&slot).cloned() {
            let held = editable && (self.code_dirty.contains(&slot) || state.read(cx).focus_handle(cx).is_focused(window));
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
            EditorState::new(window, cx).language(language.to_string()).default_value(text).context_menu(place != "node")
        });
        if editable {
            let s = slot.clone();
            let sub = cx.subscribe_in(&state, window, move |this, _state, ev: &InputEvent, _window, cx| match ev {
                InputEvent::Change => {
                    this.code_dirty.insert(s.clone());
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
                let held = self.text_dirty.contains(&slot) || state.read(cx).focus_handle(cx).is_focused(window);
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
                let sub = cx.subscribe_in(&state, window, move |this, _state, ev: &InputEvent, _window, cx| {
                    match ev {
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
                TextEdit::new(ElementId::Name(SharedString::from(format!("{id}:edit"))), &state).disabled(!f.enabled)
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

    /// Commit every multi-line box that no longer has the keyboard (a
    /// blur event does the same, but not every focus change sends one).
    fn commit_text_areas(&mut self, window: &Window, cx: &mut Context<Self>) {
        let left: Vec<_> = self
            .text_dirty
            .iter()
            .filter(|slot| self.text_areas.get(*slot).is_none_or(|s| !s.read(cx).focus_handle(cx).is_focused(window)))
            .cloned()
            .collect();
        for slot in left {
            self.commit_text_area(&slot, cx);
        }
    }

    /// The text of multi-line field (*uid*, *name*)'s box at *place*, and
    /// whether the box has the keyboard.
    pub fn text_area_text(&self, uid: &str, name: &str, place: &str, window: &Window, cx: &gpui_kit::App) -> Option<(String, bool)> {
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

    /// Commit every edited code editor that no longer has the keyboard (a
    /// blur event does the same, but not every focus change sends one).
    fn commit_code_edits(&mut self, window: &Window, cx: &mut Context<Self>) {
        let left: Vec<_> = self
            .code_dirty
            .iter()
            .filter(|slot| self.code_editors.get(*slot).is_none_or(|s| !s.read(cx).focus_handle(cx).is_focused(window)))
            .cloned()
            .collect();
        for slot in left {
            self.commit_code(&slot, cx);
        }
    }

    /// The text of code field (*uid*, *name*)'s editor at *place*, and
    /// whether the editor has the keyboard.
    pub fn code_text(&self, uid: &str, name: &str, place: &str, window: &Window, cx: &gpui_kit::App) -> Option<(String, bool)> {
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
                let (w, h) = (f32::from(bounds.size.width) - 2.0 * pad, f32::from(bounds.size.height) - 2.0 * pad);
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
                    if drawn {
                        if let Ok(path) = b.build() {
                            window.paint_path(path, colors[i % colors.len()]);
                        }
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
                    .child(label(format!("{} \u{2026} {}", short_num(x0), short_num(x1))).bottom_0().right_1());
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
        div().w_full().min_w_0().h(height).overflow_hidden().debug_selector(sel(id)).child(view).into_any_element()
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
            lace_widgets::install(lace_widgets::LaceStyle::new(chrome, &lace_gpui::engine::build(chrome)), cx);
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
                        m.set_checkable(id, Some(if on { CheckState::Checked } else { CheckState::Unchecked }));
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
                let mut m = ItemModel::table(columns, rows.iter().map(|r| r.iter().map(item_value).collect()));
                for id in 0..rows.len() {
                    m.set_editable(id, *editable && live);
                }
                (m, Mode::Table, None)
            }
            // An array, described by its size: a lazy table, its rows read
            // with `node.table` as the view draws them.
            Widget::Display { format: DisplayFormat::Table { .. }, .. } if f.value.get("$table").is_some() => {
                let (headers, rows) = self.table_head(uid, f);
                (ItemModel::lazy_table(headers, rows), Mode::Table, None)
            }
            Widget::Display { format: DisplayFormat::Table { columns }, .. } => {
                let (columns, rows) = table_parts(&f.value, columns);
                let mut m = ItemModel::table(columns, rows.iter().map(|r| r.iter().map(item_value).collect()));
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
                for root in &scope.roots {
                    let label = root.trim_end_matches('/').rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(root);
                    let id = m.add_row(None, vec![ItemValue::from(label)]);
                    m.set_editable(id, false);
                    put_value(&mut values, id, J::String(root.clone()));
                    let entries = self.canvas.list_folder(uid, f.name.as_deref().unwrap_or(""), root).unwrap_or_default();
                    fill_folder(&mut m, &mut values, id, entries);
                    m.set_expanded(id, true);
                }
                paint_permissions(&mut m, &values, &f.value, scope.ceiling.as_ref(), live);
                (m, Mode::Tree, None)
            }
            _ => (ItemModel::new([""]), Mode::List, None),
        };
        let header = mode == Mode::Table;
        let model = cx.new(|_| model);
        let view = cx.new(|cx| {
            let v = ItemView::new(&model, mode, cx).header(header);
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
                        model.read(cx).rows().iter().map(|r| r.first().map(item_json).unwrap_or(J::Null)).collect(),
                    ),
                    ModelEvent::Edited { .. } => {
                        J::Array(model.read(cx).rows().iter().map(|r| J::Array(r.iter().map(item_json).collect())).collect())
                    }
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
                    let Some(value) = this.item_views.get(&s).and_then(|slot| slot.values.get(*id).cloned()) else {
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
                    .map(|r| r.iter().map(|r| r.as_array().map(|c| c.iter().map(item_value).collect()).unwrap_or_default()).collect())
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
            Widget::List { browse, .. } if !browse.is_empty() => row.child(button(self, "browse", "\u{2026}", ListOp::Browse, cx)),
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
        let Some(f) =
            self.canvas.form(&slot.0).and_then(|form| form.fields.into_iter().find(|f| f.name.as_deref() == Some(&slot.1)))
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
        let Some(Widget::List { browse, .. }) = self.item_views.get(slot).map(|s| s.widget.clone()) else { return };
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
        let Some(f) =
            self.canvas.form(&slot.0).and_then(|form| form.fields.into_iter().find(|f| f.name.as_deref() == Some(&slot.1)))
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
                        let unlisted = n.children.first().is_some_and(|c| held.values.get(*c).is_none_or(J::is_null));
                        (n.expanded && unlisted).then(|| (id, path.clone()))
                    })
                    .collect()
            };
            for (id, path) in opened {
                // A folder that cannot be listed shows empty, and is not
                // asked again.
                let entries = this.canvas.list_folder(&s.0, &s.1, &path).unwrap_or_default();
                let Some(held) = this.item_views.get_mut(&s) else { return };
                let Widget::PermissionTree { scope } = &held.widget else { return };
                let (ceiling, shown, live) = (scope.ceiling.clone(), held.shown.clone(), held.live);
                let values = &mut held.values;
                model.update(cx, |m, cx| {
                    fill_folder(m, values, id, entries);
                    paint_permissions(m, values, &shown, ceiling.as_ref(), live);
                    cx.notify();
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
        let Some(f) =
            self.canvas.form(&slot.0).and_then(|form| form.fields.into_iter().find(|f| f.name.as_deref() == Some(&slot.1)))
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

    /// The item view of tree or table field (*uid*, *name*) at *place*.
    pub fn item_view(&self, uid: &str, name: &str, place: &str) -> Option<Entity<ItemView>> {
        self.item_views.get(&(uid.to_string(), name.to_string(), place.to_string())).map(|s| s.view.clone())
    }

    /// A number field (*uid*, *f*) as lace's `QSpinBox`: typed into through
    /// the field's own text box (`input_for`, which the field menu edits),
    /// and stepped by its up/down buttons, the wheel and the arrow keys. It
    /// keeps the field's range, step, decimals and suffix; an Int has no
    /// decimals.
    fn spin_box(&mut self, id: String, uid: &str, f: &Field, place: &str, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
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
        spin
            .input(&state)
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
            lace_widgets::install(lace_widgets::LaceStyle::new(chrome, &lace_gpui::engine::build(chrome)), cx);
        }
        if !cx.has_global::<lace_widgets::icons::Icons>() {
            use lace_widgets::icons::{register, IconSet};
            register(IconSet::from_static("weave-menu", icons::MENU_ICONS), cx);
            register(IconSet::from_static("weave-widget", icons::WIDGET_ICONS), cx);
        }
    }

    /// A choice field (*uid*, *f*) as lace's `QComboBox`: a button face with
    /// a drop-down chevron. It holds no state of its own: each render shows
    /// the field's value, so a pick never goes stale.
    fn combo_box(&self, id: String, uid: &str, f: &Field, items: &[(String, Option<J>)], cx: &mut Context<Self>) -> ComboBox {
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
    fn push_button(&self, id: impl Into<SharedString>, label: &str, enabled: bool, cx: &mut Context<Self>) -> PushButton {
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
    fn line_edit(&self, id: String, state: &Entity<InputState>, enabled: bool, cx: &mut Context<Self>) -> LineEdit {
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
        check
            .checked(f.value.as_bool().unwrap_or(false))
            .disabled(!f.enabled)
            .on_change(move |v, _, cx| {
                let on = v == CheckState::Checked;
                let _ = handle.update(cx, |w, cx| w.edit_field(&u, &field, json!(on), cx));
            })
    }

    fn tool(&self, id: &str, label: &str, on: impl Fn(&mut Self, &mut Context<Self>) + 'static, cx: &mut Context<Self>) -> AnyElement {
        let handle = cx.entity().downgrade();
        let button = self.push_button(format!("tool:{id}"), label, true, cx).on_click(move |window, cx| {
            let _ = handle.update(cx, |w, cx| {
                on(w, cx);
                w.focus_canvas(window, cx);
            });
        });
        div().debug_selector(sel(format!("tool:{id}"))).child(button).into_any_element()
    }

    fn stepper(&self, id: String, label: &str, on: impl Fn(&mut Self, &mut Context<Self>) + 'static, cx: &mut Context<Self>) -> AnyElement {
        let handle = cx.entity().downgrade();
        // Qt's text `QToolButton`.
        self.ensure_lace(cx);
        let button = ToolButton::new(ElementId::Name(SharedString::from(id.clone())), label.to_string()).on_click(move |_, cx| {
            let _ = handle.update(cx, |w, cx| on(w, cx));
        });
        div().debug_selector(sel(id)).child(button).into_any_element()
    }

    fn field_row(&mut self, uid: &str, f: &Field, prefix: &str, place: &str, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !f.visible {
            return None;
        }
        let key = f.name.clone().unwrap_or_else(|| f.kind.clone());
        // Qt's `QFormLayout` rows: each at least a control high, so a spin
        // box's row is as far from the next as a label's or a radio's.
        self.ensure_lace(cx);
        let control = px(cx.global::<lace_widgets::LaceStyle>().control_height);
        let mut row = div()
            .flex()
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
                row.child(div().w(px(120.0)).debug_selector(sel(format!("{prefix}field:{key}:input"))).child(spin))
            }
            Widget::Text { multiline: true, .. } if f.name.is_some() => {
                let area = self.text_area_box(format!("{prefix}field:{key}:input"), uid, f, place, px(110.0), window, cx);
                row.items_start().child(div().flex_1().child(area))
            }
            Widget::Text { .. } if f.name.is_some() => {
                let state = self.input_for(uid, f, place, window, cx);
                let edit = self.line_edit(format!("{prefix}field:{key}:edit"), &state, f.enabled, cx).fill();
                row.child(div().flex_1().h(gpui_kit::rems(1.5)).debug_selector(sel(format!("{prefix}field:{key}:input"))).child(edit))
            }
            Widget::Path { .. } if f.name.is_some() && f.enabled => {
                row.child(self.path_field(&format!("{prefix}field:{key}"), uid, f, place, window, cx))
            }
            Widget::Markdown | Widget::Display { format: DisplayFormat::Markdown, .. } => {
                let md = self.markdown_box(format!("{prefix}field:{key}:markdown"), uid, f, place, None, cx);
                row.items_start().child(div().flex_1().child(md))
            }
            Widget::Code { .. } | Widget::Display { format: DisplayFormat::Code { .. } | DisplayFormat::Diff, .. } => {
                let code = self.code_box(format!("{prefix}field:{key}:code"), uid, f, place, px(150.0), window, cx);
                row.items_start().child(div().flex_1().child(code))
            }
            Widget::Display { format: DisplayFormat::Plot, .. } => {
                let plot = self.plot_box(format!("{prefix}field:{key}:plot"), f, px(180.0), cx);
                row.items_start().child(div().flex_1().child(plot))
            }
            Widget::List { .. } => {
                let list = self.list_box(format!("{prefix}field:{key}:list"), uid, f, place, px(180.0), window, cx);
                row.items_start().child(div().flex_1().child(list))
            }
            Widget::Tree { .. }
            | Widget::Table { .. }
            | Widget::PermissionTree { .. }
            | Widget::Display { format: DisplayFormat::Table { .. }, .. } => {
                let items = self.item_box(format!("{prefix}field:{key}:items"), uid, f, place, px(180.0), window, cx);
                row.items_start().child(div().flex_1().child(items))
            }
            Widget::Bool { text } => {
                let id = format!("{prefix}field:{key}:toggle");
                let check = self.check_box(id.clone(), uid, f, text, cx);
                row.child(div().debug_selector(sel(id)).child(check))
            }
            Widget::Choice { items } => {
                self.ensure_lace(cx);
                let current = f.value.as_i64().filter(|i| *i >= 0).map(|i| i as usize);
                let mut wrap = div().flex().flex_wrap().gap_2();
                for (i, (text, _)) in items.iter().enumerate() {
                    let (fc, u, h) = (f.clone(), uid_s.clone(), handle.clone());
                    wrap = wrap.child(div().debug_selector(sel(format!("{prefix}field:{key}:{i}"))).child(
                        RadioButton::new(SharedString::from(format!("{prefix}field:{key}:{i}")))
                            .label(text.clone())
                            .checked(current == Some(i))
                            .disabled(!f.enabled)
                            .on_select(move |_, cx| {
                                let (fc, u) = (fc.clone(), u.clone());
                                let _ = h.update(cx, |w, cx| w.edit_field(&u, &fc, json!(i), cx));
                            }),
                    ));
                }
                row.child(wrap)
            }
            Widget::Action { .. } => {
                let label = f.caption_text();
                let name = key.clone();
                let button = self.push_button(format!("{prefix}field:{key}:press"), &label, f.enabled, cx).on_click(move |_, cx| {
                    let (u, n) = (uid_s.clone(), name.clone());
                    let _ = handle.update(cx, |w, cx| w.press(&u, &n, cx));
                });
                row.child(div().debug_selector(sel(format!("{prefix}field:{key}:press"))).child(button))
            }
            Widget::Progress => {
                self.ensure_lace(cx);
                let pct = f.value.as_f64().unwrap_or(0.0) / weave_view::form::PROGRESS_STEPS as f64 * 100.0;
                row.child(div().w(px(160.0)).debug_selector(sel(format!("{prefix}field:{key}:progress"))).child(ProgressBar::new(pct).disabled(!f.enabled)))
                    .child(SharedString::from(format!("{pct:.0}%")))
            }
            Widget::Text { .. } | Widget::Path { .. } | Widget::Display { .. } | Widget::Float { .. } | Widget::Int { .. } => {
                row.child(SharedString::from(input_text(f)))
            }
            Widget::Heading { text } => row.child(div().font_weight(gpui_kit::FontWeight::BOLD).child(SharedString::from(text.clone()))),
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
                row.child(div().flex_1().min_w_0().child(fb.build_element(cx.theme().muted_foreground, &format!("{prefix}field:{key}"))))
            }
        };
        Some(row.into_any_element())
    }

    /// Panel *key*'s body: the node it shows (the selected one, or the
    /// one it is pinned to or mirrors), its form as kit widgets.
    pub(crate) fn panel_body(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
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
        let shown = panel.shows(&selected).map(String::from);
        if let weave_view::panels::PanelKind::Inspector { pinned } = &panel.kind {
            // Qt's pin: keep showing this node whatever is selected.
            let (label, enabled) = if pinned.is_some() { ("Unpin", true) } else { ("Pin", shown.is_some()) };
            let (handle, k) = (cx.entity().downgrade(), key.to_string());
            let id = format!("{prefix}pin");
            body = body.child(
                div().flex().justify_end().child(div().debug_selector(sel(id.clone())).child(
                    self.push_button(id, label, enabled, cx).on_click(move |_, cx| {
                        let k = k.clone();
                        let _ = handle.update(cx, |w, cx| w.toggle_pin(&k, cx));
                    }),
                )),
            );
        }
        match &shown {
            Some(uid) => {
                if let Some(node) = self.canvas.graph.nodes.get(uid) {
                    body = body.child(div().font_weight(gpui_kit::FontWeight::BOLD).child(SharedString::from(node.title.clone())));
                    if let Some(e) = &node.error {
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
                }
                // The form's rows a control high, closer than the panel's
                // other parts.
                let body_ext = self
                    .canvas
                    .graph
                    .nodes
                    .get(uid)
                    .and_then(|n| self.extensions.body_arc(&n.kind).map(|b| (n.clone(), b)));
                let full_body = body_ext
                    .as_ref()
                    .is_some_and(|(_, b)| b.placement() == weave_gpui_ext::BodyPlacement::Full);
                if !full_body {
                    let form: Option<Form> = self.canvas.form(uid);
                    let mut rows = div().flex().flex_col().gap_1();
                    for mut f in form.map(|f| f.fields).unwrap_or_default() {
                        if let Some(name) = f.name.as_deref() {
                            f.enabled &= !self.field_wired(uid, name);
                        }
                        if let Some(row) = self.field_row(uid, &f, &prefix, key, window, cx) {
                            rows = rows.child(row);
                        }
                    }
                    body = body.child(rows);
                }
                if let Some((node, renderer)) = body_ext {
                    let ctx = weave_gpui_ext::BodyCtx::new(
                        node,
                        weave_gpui_ext::BodyPlace::Panel { key: key.to_string() },
                        self.extension_host(cx),
                    );
                    let built = renderer.build(&ctx, window, cx);
                    body = body.child(div().debug_selector(sel(format!("{prefix}node-body"))).child(built));
                }
            }
            None if selected.is_empty() => body = body.child("Nothing selected"),
            None => body = body.child(SharedString::from(format!("{} nodes selected", selected.len()))),
        }
        // Inputs of nodes no longer shown here are dropped.
        self.inputs.retain(|(u, _, place), _| place != key || shown.as_ref() == Some(u));
        self.markdown_edits.retain(|(u, _, place), _| place != key || shown.as_ref() == Some(u));
        self.code_editors.retain(|(u, _, place), _| place != key || shown.as_ref() == Some(u));
        self.text_areas.retain(|(u, _, place), _| place != key || shown.as_ref() == Some(u));
        self.item_views.retain(|(u, _, place), _| place != key || shown.as_ref() == Some(u));
        body.into_any_element()
    }

    /// One field of a node's form, drawn in the node's body the way the Qt
    /// node lays out its widgets: a caption and the kit widget, a row each.
    fn node_field(
        &mut self,
        uid: &str,
        f: &Field,
        z: f32,
        column: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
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
        let row_h = px((if row_sz == RowSize::Tall { TALL_ROW } else { FIELD_ROW } as f32) * z);
        let row = div()
            .flex()
            .items_center()
            .gap(px(6.0 * z))
            .h(row_h)
            .w_full()
            .text_size(px(12.0 * z))
            .text_color(hsla(t.body_text))
            .debug_selector(sel(id.clone()));
        // Qt's `QFormLayout`: every caption in one column, `column` wide,
        // so the widgets beside them line up.
        let caption = |row: gpui_kit::Div, f: &Field| match &f.caption {
            Some(c) if f.in_caption_column() => row.child(
                div().flex_none().w(column).whitespace_nowrap().child(SharedString::from(caption_text(c))),
            ),
            Some(c) if !c.is_empty() => row.child(div().flex_none().child(SharedString::from(caption_text(c)))),
            _ => row,
        };
        let uid_s = uid.to_string();
        let handle = cx.entity().downgrade();
        let el = if let Some(renderer) = ext_renderer {
            let ctx = self.build_field_ctx(uid, f, "node", z, cx);
            let built = renderer.build(&ctx, window, cx);
            let row = if row_sz == RowSize::Tall { row.items_start() } else { row };
            caption(row, f).child(div().flex_1().min_w_0().child(built)).into_any_element()
        } else {
            match &f.widget {
            Widget::Separator => div()
                .h(px((SEPARATOR_ROW as f32) * z))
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
                    .child(div().flex_1().h(gpui_kit::rems(1.5)).debug_selector(sel(format!("{id}:input"))).child(spin))
                    .into_any_element()
            }
            Widget::Text { multiline: true, .. } if f.name.is_some() && f.enabled => {
                let h = px(((TALL_ROW - 6.0) as f32) * z);
                let area = self.text_area_box(format!("{id}:input"), uid, f, "node", h, window, cx);
                caption(row.items_start(), f).child(div().flex_1().min_w_0().child(area)).into_any_element()
            }
            Widget::Text { .. } if f.name.is_some() && f.enabled => {
                let state = self.input_for(uid, f, "node", window, cx);
                let edit = self.line_edit(format!("{id}:edit"), &state, f.enabled, cx).fill();
                caption(row, f)
                    .child(div().flex_1().h(gpui_kit::rems(1.5)).debug_selector(sel(format!("{id}:input"))).child(edit))
                    .into_any_element()
            }
            Widget::Path { .. } if f.name.is_some() && f.enabled => {
                let path = self.path_field(&id, uid, f, "node", window, cx);
                caption(row, f).child(path).into_any_element()
            }
            Widget::Markdown | Widget::Display { format: DisplayFormat::Markdown, .. } => {
                let h = px(((TALL_ROW - 6.0) as f32) * z);
                let md = self.markdown_box(format!("{id}:markdown"), uid, f, "node", Some(h), cx);
                caption(row.items_start(), f).child(div().flex_1().min_w_0().child(md)).into_any_element()
            }
            Widget::Code { .. } | Widget::Display { format: DisplayFormat::Code { .. } | DisplayFormat::Diff, .. } => {
                let h = px(((TALL_ROW - 6.0) as f32) * z);
                let code = self.code_box(format!("{id}:code"), uid, f, "node", h, window, cx);
                caption(row.items_start(), f).child(div().flex_1().min_w_0().child(code)).into_any_element()
            }
            Widget::Display { format: DisplayFormat::Plot, .. } => {
                let h = px(((TALL_ROW - 6.0) as f32) * z);
                let plot = self.plot_box(format!("{id}:plot"), f, h, cx);
                caption(row.items_start(), f).child(div().flex_1().min_w_0().child(plot)).into_any_element()
            }
            Widget::List { .. } => {
                let h = px(((TALL_ROW - 6.0) as f32) * z);
                let list = self.list_box(format!("{id}:list"), uid, f, "node", h, window, cx);
                caption(row.items_start(), f).child(div().flex_1().min_w_0().child(list)).into_any_element()
            }
            Widget::Tree { .. }
            | Widget::Table { .. }
            | Widget::PermissionTree { .. }
            | Widget::Display { format: DisplayFormat::Table { .. }, .. } => {
                let h = px(((TALL_ROW - 6.0) as f32) * z);
                let items = self.item_box(format!("{id}:items"), uid, f, "node", h, window, cx);
                caption(row.items_start(), f).child(div().flex_1().min_w_0().child(items)).into_any_element()
            }
            Widget::Choice { items } => {
                // It fills a row sized in rems, so it zooms with the node,
                // as the spin box does.
                let combo = self.combo_box(format!("{id}:combo"), uid, f, items, cx).fill();
                caption(row, f)
                    .child(div().flex_1().h(gpui_kit::rems(1.5)).debug_selector(sel(format!("{id}:select"))).child(combo))
                    .into_any_element()
            }
            Widget::Bool { text } => {
                let check = self.check_box(format!("{id}:toggle"), uid, f, text, cx);
                caption(row, f).child(div().debug_selector(sel(format!("{id}:toggle"))).child(check)).into_any_element()
            }
            Widget::Action { .. } => {
                let name = key.clone();
                row.child(
                    div().flex_1().h(gpui_kit::rems(1.5)).debug_selector(sel(format!("{id}:press"))).child(
                        self.push_button(format!("{id}:press"), &f.caption_text(), f.enabled, cx).fill().on_click(move |_, cx| {
                            let (u, n) = (uid_s.clone(), name.clone());
                            let _ = handle.update(cx, |w, cx| w.press(&u, &n, cx));
                        }),
                    ),
                )
                .into_any_element()
            }
            Widget::Progress => {
                self.ensure_lace(cx);
                let pct = f.value.as_f64().unwrap_or(0.0) / weave_view::form::PROGRESS_STEPS as f64 * 100.0;
                row.child(div().flex_1().debug_selector(sel(format!("{id}:progress"))).child(ProgressBar::new(pct).disabled(!f.enabled)))
                    .into_any_element()
            }
            Widget::Heading { text } => {
                row.font_weight(FontWeight::BOLD).child(SharedString::from(text.clone())).into_any_element()
            }
            // Read-only values (a disabled spin box, a display): the
            // caption in its column, the value muted in the field's.
            Widget::Text { .. } | Widget::Path { .. } | Widget::Display { .. } | Widget::Float { .. } | Widget::Int { .. } => {
                let muted = hsla(mix_rgb(t.body_text, t.body_bg, 0.55, 255));
                caption(row, f)
                    .child(div().flex_1().min_w_0().truncate().text_color(muted).child(SharedString::from(input_text(f))))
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
    fn port_element(&self, spot: &weave_view::geometry::PortSpot, r: &Rect, outline: Rgba, wire: PortWire) -> AnyElement {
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
                .and_then(|w| self.canvas.graph.nodes.get(&w.src)?.outputs.iter().find(|p| p.name == w.output))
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
            (true, Some(other)) => vec![(Some(true), own), (Some(false), lit(blend(t.port_color(&other), overlay)))],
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
            .debug_selector(sel(format!("port:{}:{}:{}", spot.node, if spot.output { "out" } else { "in" }, spot.name)));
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
    fn summary_port_element(&self, uid: &str, at: Point, output: bool, ports: &[weave_view::graph::PortView], r: &Rect, outline: Rgba) -> AnyElement {
        let t = &self.theme;
        let z = self.canvas.viewport.zoom as f32;
        let node = self.canvas.graph.nodes.get(uid);
        let overlay = node.map_or([0; 4], |n| state_visual(&n.state, n.error.is_some()).0);
        let color = blend(t.traces[SUMMARY_PORT_TYPE % t.traces.len()], overlay);
        let connected = ports.iter().any(|p| p.connected);
        let s = self.canvas.viewport.to_screen(at);
        let rad = (t.geometry.port_radius as f32 * z).max(3.0).round();
        let inner_r = (t.geometry.port_inner_radius as f32 * z).max(1.5).round();
        let inner = if connected { highlight(highlight(outline, 50, 0), 50, 0) } else { highlight(outline, 50, 0) };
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
                .child(div().absolute().top_0().size(px(d)).rounded_full().bg(hsla(color)).left(px(if output { 0.0 } else { -rad })))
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
            .child(div().absolute().left(px(rad - inner_r)).top(px(rad - inner_r)).size(px(inner_r * 2.0)).rounded_full().bg(hsla(inner)))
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
            let Some(mut node) = self.canvas.graph.nodes.get(&b.uid).cloned() else { continue };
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
            let (sx, sy) = (g.shadow_offset * 60f64.to_radians().cos(), g.shadow_offset * 60f64.to_radians().sin());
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
                el = el.children(self.pulse_glow(&uid, now.duration_since(start).as_secs_f64(), header, w, h, z));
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
            el = el.children(self.header_row(&node, header, outline, title, body, selected, v, w, header_h, cx));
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
                        .child(div().w_full().h(px((g.header_bottom_line_width as f32 / 2.0 * z).max(1.0))).bg(hsla(line))),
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
                        .text_size(px(LABEL_PX * z))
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
                    let rows = if node.ports_collapsed { 0.0 } else { node.inputs.len().max(node.outputs.len()) as f64 };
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
                            .text_size(px(LABEL_PX * z))
                            .text_color(hsla(with_alpha(t.port_label, 160)))
                            .opacity(fade)
                            .italic()
                            .child(SharedString::from(first))
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
                    );
                }
                // The form, in the body under the ports.
                if ghost.is_none() && vp.zoom >= FORM_MIN_ZOOM && !folding {
                    let rows = if node.ports_collapsed { 0.0 } else { node.inputs.len().max(node.outputs.len()) as f64 };
                    let top = (m.header + m.body_padding + rows * m.port_row + FORM_TOP) as f32 * z;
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
                                    if !(ev.modifiers.shift || ev.modifiers.control || ev.modifiers.platform) {
                                        this.canvas.selection.clear();
                                    }
                                    this.canvas.selection.insert(u.clone());
                                    this.canvas.generation += 1;
                                    cx.notify();
                                }
                            })
                        });
                    let mut any = false;
                    for f in &fields {
                        if let Some(row) = self.node_field(&uid, f, z, column, window, cx) {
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
                        form = form.child(div().w_full().debug_selector(sel(format!("node-body:{uid}"))).child(built));
                        any = true;
                    }
                    if any {
                        // Drawn at font scale `zoom` (Lace's sizes and the
                        // kit's rem), the widgets scale with the node like
                        // Qt's proxy widgets do with the view, their text
                        // the size of the captions beside them. The canvas
                        // follows its zoom, not the central font size.
                        el = el.child(lace_widgets::with_font_scale(z, form));
                    }
                }
                // The resize grip, `ResizeHandle`'s path from the body's
                // corner: an arc of the corner's own radius about the
                // corner's centre (the offset runs along the diagonal), so
                // it lies on the outline, with straight legs `extend` long
                // and round caps. One stroked path, so arc and legs meet
                // exactly (separate quads each snap to pixels apart).
                let rr = g.resize_handle_radius as f32 * z;
                let ext = g.resize_handle_extend as f32 * z;
                // Lit, in its hover colour and width, while the pointer is
                // on it or it is being dragged (Qt's `_hovered or _active`).
                let lit = self.grip_lit(&uid);
                let width = if lit { g.resize_handle_hover_width } else { g.resize_handle_width };
                let sw = (width as f32 * z).max(1.0);
                let c = (g.resize_handle_offset / std::f64::consts::SQRT_2) as f32 * z;
                let grip = hsla(mix_rgb(if lit { t.grip_hover } else { t.grip }, outline, 0.25, 255));
                // Where the grip is (tests press there): the arc's middle.
                let mid = rr * std::f32::consts::FRAC_1_SQRT_2;
                let (mx, my) = (w + c + mid, h + c + mid);
                el = el
                    .child(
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
                        .h(px(h)),
                    )
                    .child(
                        div()
                            .debug_selector(sel(format!("grip:{uid}")))
                            .absolute()
                            .left(px(mx - 1.0))
                            .top(px(my - 1.0))
                            .size(px(2.0)),
                    );
            }
            if b.summary {
                // One summary port a side that has ports, where they meet.
                for (output, ports) in [(false, &node.inputs), (true, &node.outputs)] {
                    if let Some(spot) = b.ports.iter().find(|s| s.output == output).filter(|_| !ports.is_empty()) {
                        el = el.child(self.summary_port_element(&uid, spot.at, output, ports, &r, outline));
                    }
                }
            }
            for spot in b.ports.iter().filter(|_| !b.summary) {
                if (vp.to_screen(spot.at).y - r.y) as f32 > h + 0.5 {
                    continue;
                }
                // While a wire is drawn (Qt's `_set_global_port_dimming`
                // and snap feedback): the port it would end on lights up,
                // the ports it cannot reach dim, its own port stays.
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
                el = el.child(self.port_element(spot, &r, outline, wire_state));
            }
            if let Some(e) = &node.error {
                el = el.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(h + 4.0 * z))
                        .text_size(px(11.0 * z))
                        .text_color(hsla([255, 70, 70, 255]))
                        .child(SharedString::from(e.clone())),
                );
                if node.waiting {
                    el = el.child(
                        div()
                            .debug_selector(sel(format!("waiting:{uid}")))
                            .absolute()
                            .left_0()
                            .top(px(h + 18.0 * z))
                            .text_size(px(11.0 * z))
                            .text_color(muted)
                            .child(WAITING_NOTE),
                    );
                }
            }
            out.push(el.into_any_element());
        }
        if animating {
            window.request_animation_frame();
        }
        // Widgets of fields no longer drawn in a node are dropped, and the
        // animations of nodes that are gone.
        self.inputs.retain(|(u, k, place), _| place != "node" || shown_fields.contains(&(u.clone(), k.clone())));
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
        let track_h = ((SLIDER_HEIGHT + 2.0 * SLIDER_PADDING) * z + edge).round();
        let knob = (SLIDER_HEIGHT * z).round();
        let inset = ((track_h - knob) / 2.0).round();
        let knob_x = (inset + (track_w - 2.0 * inset - knob) * v / 2.0).round();
        let mini = (MINIMIZE_SIZE * z).round();
        let mini_x = (w - HEADER_RIGHT_PADDING * z - mini).round();
        let slider_x = (mini_x - HEADER_ITEM_SPACING * z - track_w).round();
        let knob_color = if v <= 1.0 {
            mix_rgb(STATES[0].1, STATES[1].1, v as f64, 255)
        } else {
            mix_rgb(STATES[1].1, STATES[2].1, (v - 1.0) as f64, 255)
        };
        let group = SharedString::from(format!("state:{uid}"));
        let (u1, u2) = (uid.clone(), uid.clone());
        // The knob is placed from the padding box, inside the border.
        let slider = div()
            .id(SharedString::from(format!("state:{uid}")))
            .debug_selector(sel(format!("state:{uid}")))
            .group(group.clone())
            .absolute()
            .left(px(slider_x))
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
            .on_click(cx.listener(move |w, _, _, cx| w.cycle_state(&u1, cx)));
        let minimize = div()
            .id(SharedString::from(format!("minimize:{uid}")))
            .debug_selector(sel(format!("minimize:{uid}")))
            .absolute()
            .left(px(mini_x))
            .top(px(((header_h - mini) / 2.0).round()))
            .size(px(mini))
            .rounded_full()
            .bg(hsla(t.minimize_normal))
            .hover(|s| s.bg(hsla(t.minimize_hover)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |w, ev: &ClickEvent, _, cx| w.toggle_minimized(&u2, ev.modifiers().shift, cx)));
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
            .text_size(px(TITLE_PX * z))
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
                        .text_size(px(10.0 * z))
                        .text_color(hsla([235, 203, 139, 255]))
                        .child(SharedString::from("unreviewed")),
                )
            })
;
        if node.minimized {
            head = head.rounded(radius + px(o)).border_b(bw);
        }
        vec![head.into_any_element(), slider.into_any_element(), minimize.into_any_element()]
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
                    self.canvas.viewport.pan =
                        Point::new(screen.w / 2.0 - (b.x + b.w / 2.0) * zoom, screen.h / 2.0 - (b.y + b.h / 2.0) * zoom);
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
        let groups: Vec<Rect> = shown.groups.iter().map(|&i| vp.rect_to_screen(self.canvas.layout.groups[i].1)).collect();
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
            strokes.push(Stroke { line: line.clone(), color: fade(th.trace_shadow), width: width + z, offset: (1.5 * z, 2.5 * z) });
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
        if let Some(line) = self.canvas.pending_wire() {
            dashed.push(Stroke { line, color: th.drag_color, width: g.drag_width as f32 * z, offset: (0.0, 0.0) });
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
            strokes.push(Stroke { line, color: with_alpha(th.sel_border, 200), width: 1.0, offset: (0.0, 0.0) });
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
        let dot_w = move |major: bool| {
            let w = if major { weave_view::grid::DOT_MAJOR_WIDTH } else { weave_view::grid::DOT_WIDTH };
            let (d, floor) = (w as f32 * z, 1.5f32);
            let mut c = grid_color;
            if d < floor {
                c.a *= (d / floor) * (d / floor);
            }
            (d.max(floor), c)
        };
        let line_w = move |major: bool| {
            let w = if major { weave_view::grid::LINE_MAJOR_WIDTH } else { weave_view::grid::LINE_WIDTH };
            let d = w as f32 * z;
            let mut c = grid_color;
            if d < 1.0 {
                c.a *= d;
            }
            (d.max(1.0), c)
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
                for (p, major) in &dots {
                    let (c, (dot, color)) = (at(*p), dot_w(*major));
                    window.paint_quad(
                        fill(Bounds::new(point(c.x - px(dot / 2.0), c.y - px(dot / 2.0)), size(px(dot), px(dot))), color)
                            .corner_radii(px(dot / 2.0)),
                    );
                }
                let (top, bottom) = (o.y, o.y + bounds.size.height);
                let (left, right) = (o.x, o.x + bounds.size.width);
                // Lines start on whole pixels, so equal pens look equal.
                let edge = |c: Pixels, w: f32| px((f32::from(c) - w / 2.0).round());
                for &(x, major) in &grid_lines {
                    let (c, (w, color)) = (at(Point::new(x, 0.0)).x, line_w(major));
                    window.paint_quad(fill(Bounds::new(point(edge(c, w), top), size(px(w), bottom - top)), color));
                }
                for &(y, major) in &grid_ys {
                    let (c, (w, color)) = (at(Point::new(0.0, y)).y, line_w(major));
                    window.paint_quad(fill(Bounds::new(point(left, edge(c, w)), size(right - left, px(w))), color));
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
                self.grip_hovered.is_some() || matches!(self.canvas.gesture, weave_view::Gesture::Resize { .. }),
                |s| s.cursor_nwse_resize(),
            )
            // Off the canvas, no grip is under the pointer.
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if !*over && this.grip_hovered.take().is_some() {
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
                    if this.right_down.take().is_some_and(|d| (d.x - p.x).hypot(d.y - p.y) < MENU_CLICK_SLOP) && !ctrl {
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
                    if grip != this.grip_hovered {
                        this.grip_hovered = grip;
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
                            let target = MenuTarget::Drop { node: node.clone(), port: port.clone(), output: *output };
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
            .child(self.tool("geometry", if self.theme.neo { "Neo" } else { "Basic" }, |w, cx| w.toggle_geometry(cx), cx))
            .child(SharedString::from(format!(
                "rev {}{}",
                self.canvas.graph.revision,
                if self.unsaved() { " *" } else { "" }
            )))
            .children(self.status.clone().map(|s| {
                div().text_color(cx.theme().danger).debug_selector(sel("status".into())).child(SharedString::from(s))
            }))
            .into_any_element()
    }
}

impl Render for WeaveWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        // The keymap: each canvas command's keys act while the canvas holds
        // the focus (not while a node's or a panel's input does).
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        if window.focused(cx).is_none() {
            window.focus(&focus, cx);
        }
        self.close_markdown_edits(window, cx);
        self.commit_code_edits(window, cx);
        self.commit_text_areas(window, cx);
        self.sync_dock(window, cx);
        let toolbar = self.toolbar(cx);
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
        // The file commands act wherever the keyboard is in the window.
        self.show_title(window);
        root.on_action(cx.listener(|this, _: &file::NewSession, window, cx| this.new_session_asking(window, cx)))
            .on_action(cx.listener(|this, _: &file::OpenSession, window, cx| this.open_asking(window, cx)))
            .on_action(cx.listener(|this, _: &file::SaveSession, window, cx| this.save_then(None, window, cx)))
            .on_action(cx.listener(|this, _: &file::SaveSessionAs, window, cx| this.save_as_then(None, window, cx)))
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
