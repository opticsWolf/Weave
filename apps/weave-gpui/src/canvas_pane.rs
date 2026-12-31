// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The canvas pane: the node cards the canvas paints -- header gradient and
//! bottom line, state slider and minimize button, typed and labelled ports, the
//! node's form as kit widgets in its body, the resize grip, the group outline
//! and its splitters -- and the state drawing keeps between frames: the hover
//! lights, the eased slider and fold tweens, each computing node's pulse, and
//! where the canvas was laid out. The gestures are `weave_view`'s; this pane
//! draws them and keeps the canvas in step with the server.

use super::*;

/// What a node card's header row is drawn from: the node, the four colours the
/// theme gives its header and body, whether it is selected, the eased state
/// slider position, and the card's size in screen pixels.
#[derive(Clone, Copy)]
pub(crate) struct HeaderRowProps<'a> {
    pub(crate) node: &'a NodeView,
    /// The header's gradient start, and the outline around it.
    pub(crate) header: Rgba,
    pub(crate) outline: Rgba,
    /// The title's ink, and the body the header meets at its bottom line.
    pub(crate) title: Rgba,
    pub(crate) body: Rgba,
    pub(crate) selected: bool,
    /// The state slider's knob, eased 0 (normal) to 2 (disabled).
    pub(crate) slide: f32,
    /// The card's width and header height (screen pixels).
    pub(crate) w: f32,
    pub(crate) header_h: f32,
}

/// The canvas pane's own state: where it was laid out, what the pointer is over,
/// and the animations a frame's easing reads.
pub struct CanvasPane {
    /// Where the canvas area was laid out (window pixels), for pointer input.
    pub(crate) area: Rc<Cell<Bounds<Pixels>>>,
    /// Smooth (trackpad) scrolling not yet a whole zoom notch, pixels.
    pub(crate) wheel_rest: f32,
    /// The canvas's size the first time it had one.
    pub(crate) open_size: Option<(f64, f64)>,
    /// The node under the pointer (its hover glow).
    pub(crate) hovered: Option<String>,
    /// The node whose resize grip is under the pointer.
    pub(crate) grip_hovered: Option<String>,
    /// The group splitter handle under the pointer: (group, handle).
    pub(crate) gutter_hovered: Option<(String, usize)>,
    /// Each node's state slider knob (0 normal, 1 passthrough, 2 disabled)
    /// and its height, eased as Qt eases them.
    pub(crate) slides: HashMap<String, Tween>,
    pub(crate) folds: HashMap<String, Fold>,
    /// When each computing node's pulse started.
    pub(crate) pulses: HashMap<String, Instant>,
    /// The waveform computing nodes pulse with (Qt's `pulse_waveform`).
    pub(crate) pulse: pulse::Waveform,
    /// Centre the graph at zoom 1 once the canvas has a size (as the Qt
    /// view opens); a live window sets it, the headless tests keep the
    /// view's origin.
    pub center_on_open: bool,
    /// The node title being renamed in place.
    pub(crate) title_edit: Option<title::TitleEdit>,
}

impl CanvasPane {
    /// Forget what was drawn for the session that has gone.
    pub(crate) fn forget(&mut self) {
        self.slides.clear();
        self.folds.clear();
        self.pulses.clear();
        self.hovered = None;
        self.grip_hovered = None;
        self.gutter_hovered = None;
    }

    /// The canvas area, in its own pixels.
    pub(crate) fn screen(&self) -> Rect {
        let b = self.area.get();
        Rect::new(0.0, 0.0, f64::from(f32::from(b.size.width)), f64::from(f32::from(b.size.height)))
    }

    /// A window pixel as a point in the canvas area.
    pub(crate) fn local(&self, p: gpui_kit::Point<Pixels>) -> Point {
        let o = self.area.get().origin;
        Point::new(f64::from(f32::from(p.x - o.x)), f64::from(f32::from(p.y - o.y)))
    }
}

/// The canvas's drawing: node cards, ports, groups, the scene's strokes and the
/// canvas surface itself, drawn from the parts of a frame it reads. It borrows
/// each of them on its own -- the scene, how it is drawn, the pane's own
/// animation state, the editors and the panels a frame prunes -- and never the
/// window: what it draws cannot reach the window's state (`W4.2`, `R13`). It
/// eases the pane's animations; it never sends anything to the server.
pub struct CanvasRenderer<'a> {
    /// The scene: the graph, its layout, the viewport and the gestures.
    pub(crate) canvas: &'a CanvasView<SharedClient>,
    /// How it is drawn: the node theme, the font and its scale.
    pub(crate) style: &'a Style,
    /// The pane's own state: where it was laid out, what the pointer is over,
    /// and the animations a frame eases.
    pub(crate) cards: &'a mut CanvasPane,
    /// The inline editors, kept for the fields the frame drew.
    pub(crate) edits: &'a mut EditBuffer,
    /// The panels' tree and table views, kept likewise.
    pub(crate) inspector: &'a mut InspectorPanel,
    /// The registered extensions: node bodies and custom controls.
    pub(crate) extensions: &'a weave_gpui_ext::ExtensionRegistry,
    /// The panels' own state, for the forms' control rows.
    pub(crate) panels: &'a weave_view::panels::Panels,
    /// The open menu, for the wire let go over nothing.
    pub(crate) menus: &'a MenuController,
    /// Where an extension's control call in a frame leaves its refusal (the
    /// window is leased while drawing, so the frame cannot report it itself):
    /// [`WeaveWindow::poll_canvas`] reads it into the status note.
    pub(crate) notice: Rc<std::cell::RefCell<Option<String>>>,
}

impl<'a> CanvasRenderer<'a> {
    /// The renderer over window *w*, for one frame: each part it reads
    /// borrowed on its own, so nothing it draws can touch the whole window.
    pub fn new(w: &'a mut WeaveWindow) -> Self {
        CanvasRenderer {
            canvas: &w.canvas,
            style: &w.style,
            cards: &mut w.cards,
            edits: &mut w.edits,
            inspector: &mut w.inspector,
            extensions: &w.extensions,
            panels: &w.panels,
            menus: &w.menus,
            notice: w.host.ext_notice.clone(),
        }
    }
}

/// What a canvas handler asks of the window it cannot reach, in the order it
/// asks it. The canvas borrows the parts of a frame it reads, so what only the
/// window can do -- give the canvas the keyboard, commit what the editors
/// hold, name the window, take a panel whose node has gone out of the dock,
/// run a menu command or a minimap one, rename a node in place -- comes back
/// as one of these, and [`WeaveWindow::apply_canvas_effects`] does it (`N1`).
#[derive(Clone, Debug)]
pub enum CanvasEffect {
    /// Give the canvas the keyboard: a press on it moves the selection, and
    /// the keyboard with it.
    Focus,
    /// Commit what the editors hold and no longer have the keyboard for (`09`
    /// §A5.2), in the window the press was dispatched in.
    ///
    /// A press asks for it when it takes the press, before it runs the
    /// gesture; the window does it once the handler has returned, so it comes
    /// after the gesture did what it did (the selection moved, a title was
    /// cancelled, a port's wires went off) and before every effect the gesture
    /// pushed itself. The flush therefore reads the graph the gesture left, and
    /// a field a double-click opens ([`CanvasEffect::Rename`], deferred to a
    /// later frame) opens after the edit an editor held was committed, never
    /// before it (`N19`).
    CommitHeldEdits,
    /// Commit every edit the editors hold, the one being typed in included: a
    /// reload that took that node away leaves nothing behind.
    CommitAllEdits,
    /// Say in the title bar what the file shows now.
    RefreshTitle,
    /// Take the panels of nodes and groups the graph no longer holds out of
    /// the dock ([`DockHost::retain_panel_nodes`]).
    RetainPanels,
    /// Run a menu command: the menu a right-click opens, a wire let go over
    /// nothing, a header's own command.
    Menu(MenuCommand),
    /// Pan, snap, fit, or keep the window's settings, as the minimap asks.
    Minimap(map::MapCommand),
    /// Rename node or group *uid* in place, once the press has been handled.
    Rename(String),
}

/// The effects one canvas handler produced, in the order it wants them done.
#[derive(Clone, Debug, Default)]
pub struct CanvasEffects(Vec<CanvasEffect>);

impl CanvasEffects {
    /// Ask the window for *effect*, after whatever was asked before it.
    pub fn push(&mut self, effect: CanvasEffect) {
        self.0.push(effect);
    }
}

impl IntoIterator for CanvasEffects {
    type Item = CanvasEffect;
    type IntoIter = std::vec::IntoIter<CanvasEffect>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

/// The canvas's interaction: pointer gestures, the header's buttons, centring
/// once laid out, and following the server (`sync`, `poll`).
///
/// It borrows the parts of the window a gesture reads and writes, each on its
/// own -- the scene, the pane's own state, the menus, the minimap, the status
/// line, the last outcome, the relaunch banner and the style -- and never the
/// window: what only the window can do comes back as [`CanvasEffects`], and
/// [`WeaveWindow::apply_canvas_effects`] does it (`N1`).
pub struct CanvasController<'a> {
    /// The scene: the graph, its layout, the viewport and the gestures.
    pub(crate) canvas: &'a mut CanvasView<SharedClient>,
    /// The pane's own state: where it was laid out, what the pointer is over,
    /// and the animations a frame eases.
    pub(crate) cards: &'a mut CanvasPane,
    /// The menus: the open one, its own input and focus, the right-click
    /// state.
    pub(crate) menus: &'a mut MenuController,
    /// The minimap in the corner.
    pub(crate) minimap: &'a mut map::Minimap,
    /// The last refusal or failure, shown as a note over the window.
    pub(crate) status: &'a mut Option<String>,
    /// The last gesture's outcome (tests read it).
    pub(crate) last_outcome: &'a mut Option<Outcome>,
    /// §17.3: an agent's restart request and what a person answered.
    pub(crate) relaunch: &'a mut Relaunch,
    /// How the canvas is drawn: the node theme and the font, which a press on
    /// a title is measured in.
    pub(crate) style: &'a Style,
}

impl<'a> CanvasController<'a> {
    /// The controller over *w*, for one handler: each part it reads or writes
    /// borrowed on its own, so nothing it does can reach the whole window.
    pub fn new(w: &'a mut WeaveWindow) -> Self {
        CanvasController {
            canvas: &mut w.canvas,
            cards: &mut w.cards,
            menus: &mut w.menus,
            minimap: &mut w.minimap,
            status: &mut w.status,
            last_outcome: &mut w.last_outcome,
            relaunch: &mut w.relaunch,
            style: &w.style,
        }
    }
}

/// Qt's OutQuad easing between two values over *secs*.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Tween {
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
pub(crate) struct Fold {
    minimized: bool,
    collapsed: bool,
    height: Tween,
    expanded: Option<(NodeBox, NodeView)>,
    last: Option<(NodeBox, NodeView)>,
}

impl Fold {
    /// Follow the node's fold: when it minimizes, or its ports fold away
    /// (or back), the body eases to its new height, drawn as it is now.
    fn advance(&mut self, b: &NodeBox, node: &NodeView, now: Instant) {
        if self.minimized != node.minimized {
            self.minimized = node.minimized;
            self.expanded = if node.minimized { self.last.clone() } else { None };
            self.ease_to(b.rect.h, now);
        } else if self.collapsed != node.ports_collapsed {
            self.ease_to(b.rect.h, now);
        } else if !self.height.running(now) {
            self.height = Tween::still(b.rect.h);
        }
        self.collapsed = node.ports_collapsed;
        if !node.minimized {
            self.last = Some((b.clone(), node.clone()));
        }
    }

    fn ease_to(&mut self, to: f64, now: Instant) {
        let from = self.height.value(now);
        self.height = Tween { from, to, start: now, secs: MINIMIZE_SECS };
    }
}

/// What the wire being drawn lights on the ports it passes (Qt's
/// `_set_global_port_dimming` and snap feedback): the port it starts from,
/// the one it would snap to, and those it can reach.
pub(crate) struct WireHints {
    wiring: bool,
    source: Option<(String, String, bool)>,
    snapped: Option<(String, String, bool)>,
    targets: std::collections::BTreeSet<(String, String, bool)>,
}

impl WireHints {
    /// How port *spot* is drawn under the wire being drawn: plain (no wire,
    /// the wire's own port, or one it can reach), lit (the one it would end
    /// on), or dimmed (one it cannot reach).
    fn port_wire(&self, spot: &weave_view::geometry::PortSpot) -> PortWire {
        let key = (spot.node.clone(), spot.name.clone(), spot.output);
        if !self.wiring || self.source.as_ref() == Some(&key) {
            return PortWire::Plain;
        }
        if self.snapped.as_ref() == Some(&key) {
            return PortWire::Snapped;
        }
        if self.targets.contains(&key) { PortWire::Plain } else { PortWire::Unreachable }
    }
}

/// A frame's pass over the node cards: what they share, and what it
/// gathers from them.
struct CardPass {
    now: Instant,
    hints: WireHints,
    /// Whether a card eases or pulses (the next frame is asked for).
    animating: bool,
    /// The (node, field) pairs whose widgets were drawn.
    shown_fields: Vec<(String, String)>,
}

/// A card's colours: its header, outline, body and title ink.
#[derive(Clone, Copy)]
struct CardPalette {
    header: Rgba,
    outline: Rgba,
    body: Rgba,
    title: Rgba,
}

/// One node card as a frame draws it: its (eased) box and node, where it
/// lands on screen and how it looks.
struct Card {
    uid: String,
    b: NodeBox,
    node: NodeView,
    /// A ghost's note (its kind is not loaded).
    ghost: Option<String>,
    /// On screen, on whole pixels; its width and height, the zoom and the
    /// header's height.
    r: Rect,
    w: f32,
    h: f32,
    z: f32,
    header_h: f32,
    selected: bool,
    pal: CardPalette,
    opacity: f32,
    /// How far its labels show while it folds (1 when it does not).
    fade: f32,
    folding: bool,
}

/// Where a group header's buttons sit, right to left: the minimize circle,
/// the state slider and the configure diamond.
struct GroupHeaderLayout {
    mini_x: f32,
    slider_x: f32,
    button_x: f32,
}

impl GroupHeaderLayout {
    fn new(w: f32, z: f32) -> Self {
        let mini = (MINIMIZE_SIZE * z).round();
        let mini_x = (w - HEADER_RIGHT_PADDING * z - mini).round();
        let track_w = (SLIDER_HEIGHT * SLIDER_WIDTH_RATIO * z + SLIDER_EDGE * z).round();
        let slider_x = (mini_x - HEADER_ITEM_SPACING * z - track_w).round();
        let button_x = (slider_x - HEADER_ITEM_SPACING * z - mini).round();
        Self { mini_x, slider_x, button_x }
    }
}

/// The port rows a node's body holds (none while its ports are folded).
fn port_rows(node: &NodeView) -> f64 {
    if node.ports_collapsed { 0.0 } else { node.inputs.len().max(node.outputs.len()) as f64 }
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
fn port_label(name: &str, type_label: &str) -> String {
    weave_view::geometry::port_label(name, type_label)
}

/// A port's disc, *d* px across, brighter while the pointer is on the port
/// (the group *hovers*), as Qt's `NodePort.hoverEnterEvent` paints it. It has
/// an id because only an element with one is painted again when its group's
/// hover changes.
fn port_disc(c: Rgba, d: f32, hovers: Option<SharedString>) -> gpui_kit::Stateful<gpui_kit::Div> {
    let disc = div().id("disc").absolute().top_0().size(px(d)).rounded_full().bg(hsla(c));
    match hovers {
        Some(port) => disc.group_hover(port, move |s| s.bg(hsla(highlight(c, 50, 20)))),
        None => disc,
    }
}

/// A line the canvas strokes: a wire's shadow, outline or core, a guide.
pub(crate) struct Stroke {
    pub(crate) line: Vec<Point>,
    pub(crate) color: Rgba,
    pub(crate) width: f32,
    pub(crate) offset: (f32, f32),
}

/// What a summary port's tooltip says: the ports it stands for, one a
/// line, wired ones marked.
pub fn summary_tip(output: bool, ports: &[weave_view::graph::PortView]) -> String {
    let head = if output { "Outputs" } else { "Inputs" };
    let lines: Vec<String> = ports
        .iter()
        .map(|p| format!("{} {}", if p.connected { "●" } else { "○" }, port_label(&p.name, &p.type_label)))
        .collect();
    format!("{head}\n{}", lines.join("\n"))
}

/// How wide *text* is drawn at *size*, in *style*'s node font.
fn text_width(style: &Style, text: &str, size: Pixels, bold: bool, window: &Window) -> f32 {
    let mut drawn = window.text_style();
    if let Some(f) = &style.font {
        drawn.font_family = f.clone();
    }
    if bold {
        drawn.font_weight = FontWeight::BOLD;
    }
    let run = drawn.to_run(text.len());
    f32::from(window.text_system().shape_line(SharedString::from(text.to_string()), size, &[run], None).width)
}

/// The icon in the header of a node of kind *kind*, for a title of *weight*.
pub(crate) fn node_svg(canvas: &CanvasView<SharedClient>, kind: &str, weight: u16) -> Option<Rc<[u8]>> {
    let stem = canvas.kinds.get(kind)?["meta"]["icon"].as_str()?;
    icons::kind_svg(&canvas.plugin_icons, kind, stem, weight)
}

/// The icon in the header of a group of *spec*, for a title of *weight*. A
/// group is no kind: a name of a plugin's own is its first member's.
pub(crate) fn group_svg(
    canvas: &CanvasView<SharedClient>,
    spec: &weave_view::group::GroupSpec,
    weight: u16,
) -> Option<Rc<[u8]>> {
    let stem = spec.raw["icon"].as_str().unwrap_or("stack-2");
    icons::header_icon(stem, weight).or_else(|| {
        spec.members.iter().find_map(|m| {
            icons::kind_svg(&canvas.plugin_icons, &canvas.graph.nodes.get(m)?.kind, stem, weight)
        })
    })
}

/// The node whose title (its header, short of the slider and the minimize
/// button) is under canvas point *p*.
pub(crate) fn title_at(canvas: &CanvasView<SharedClient>, p: Point) -> Option<String> {
    let uid = match canvas.hit(p) {
        weave_view::Hit::Node { uid, .. } => uid,
        _ => return None,
    };
    let b = canvas.layout.node(&uid)?;
    let head = canvas.viewport.rect_to_screen(b.header);
    // A group member's caption has no controls: all of it is the title.
    if canvas.layout.group_of(&uid).is_some() {
        return (head.h > 0.0 && head.contains(p)).then_some(uid);
    }
    let controls = (HEADER_RIGHT_PADDING
        + MINIMIZE_SIZE
        + 2.0 * HEADER_ITEM_SPACING
        + SLIDER_HEIGHT * SLIDER_WIDTH_RATIO) as f64
        * canvas.viewport.zoom;
    (head.contains(p) && p.x < head.x + head.w - controls).then_some(uid)
}

/// Whether screen point *p* is on group *g*'s icon or title text (as its
/// header lays them out: 10 px in, the icon, 6 px, the title).
pub(crate) fn on_group_title(
    canvas: &CanvasView<SharedClient>,
    style: &Style,
    g: &str,
    p: Point,
    window: &Window,
) -> bool {
    let Some(gb) = canvas.layout.group(g) else { return false };
    let z = canvas.viewport.zoom as f32;
    let head = canvas.viewport.rect_to_screen(gb.header);
    let icon = (TITLE_PX * 1.3 * style.font_scale).round() * z;
    let selected = gb.members.iter().all(|u| canvas.selection.contains(u));
    let text = text_width(style, &gb.title, px(TITLE_PX * z * style.font_scale), selected, window);
    let controls = (HEADER_RIGHT_PADDING
        + 2.0 * MINIMIZE_SIZE
        + 3.0 * HEADER_ITEM_SPACING
        + SLIDER_HEIGHT * SLIDER_WIDTH_RATIO)
        * z;
    let end =
        (head.x as f32 + 10.0 * z + icon + 6.0 * z + text).min(head.x as f32 + head.w as f32 - controls);
    head.contains(p) && (p.x as f32) < end
}

/// The canvas pane's drawing: the node cards and their parts -- nothing here
/// commits an edit or writes a title.
/// Orbital's comet, *secs* in, on the outline `sel_border_offset` out of a *w*
/// by *h* node: Qt's band and the thin bright line in its middle, both of
/// soft dots painted in one go (hundreds of elements would cost a layout
/// each).
fn comet(secs: f64, color: Rgba, g: crate::theme::Geometry, w: f32, h: f32, z: f32) -> impl IntoElement {
    let t = (secs / pulse::PERIOD_SECS).rem_euclid(1.0);
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let z = f64::from(z);
            let off = g.sel_border_offset * z;
            let (w, h) = (f64::from(w) + 2.0 * off, f64::from(h) + 2.0 * off);
            let (x0, y0) = (bounds.origin.x - px(off as f32), bounds.origin.y - px(off as f32));
            let radius = g.radius * z + off;
            for band in [pulse::width(pulse::orbital_breath(t)), pulse::BORDER.0] {
                let band = (band * z).max(1.0);
                for dot in pulse::comet(w, h, radius, t, band) {
                    // A little smaller than the band, its soft edge the rest.
                    let blur = (dot.size * 0.12) as f32;
                    let d = (dot.size * 0.85).max(1.0) as f32;
                    let at = point(x0 + px(dot.at.0 as f32 - d / 2.0), y0 + px(dot.at.1 as f32 - d / 2.0));
                    let shadow = BoxShadow {
                        color: hsla(with_alpha(color, 255)).opacity(dot.alpha as f32),
                        offset: point(px(0.0), px(0.0)),
                        blur_radius: px(blur),
                        spread_radius: px(0.0),
                        inset: false,
                    };
                    window.paint_drop_shadows(
                        Bounds::new(at, gpui_kit::size(px(d), px(d))),
                        gpui_kit::Corners::all(px(d / 2.0)),
                        &[shadow],
                    );
                }
            }
        },
    )
    .size_full()
}

impl CanvasRenderer<'_> {
    /// The width each side's port labels may take on a node *w* wide (Qt's
    /// `_fit_port_labels`): none (`None`) when both sides fit beside the
    /// middle gap; else each its share of the room by its widest label,
    /// never under its shortest elision.
    fn label_rooms(&self, node: &NodeView, w: f32, z: f32, window: &Window) -> (Option<f32>, Option<f32>) {
        let size = px(LABEL_PX * z * self.style.font_scale);
        let inset = LABEL_INSET as f32 * z;
        let widest = |ports: &[weave_view::graph::PortView]| {
            ports
                .iter()
                .map(|p| {
                    text_width(self.style, &port_label(&p.name, &p.type_label), size, p.connected, window)
                        + inset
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

    /// Whether node *uid*'s resize grip is lit: under the pointer, or
    /// being dragged.
    pub fn grip_lit(&self, uid: &str) -> bool {
        self.cards.grip_hovered.as_deref() == Some(uid)
            || matches!(&self.canvas.gesture, weave_view::canvas::Gesture::Resize { uid: u, .. } if u == uid)
    }

    /// Whether group *uid*'s splitter handle *i* is lit: under the
    /// pointer, or being dragged.
    pub fn gutter_lit(&self, uid: &str, i: usize) -> bool {
        if self.cards.gutter_hovered.as_ref().is_some_and(|(g, j)| g == uid && *j == i) {
            return true;
        }
        let Some(shown) = self.canvas.layout.group(uid).and_then(|g| g.gutters.get(i)) else {
            return false;
        };
        matches!(&self.canvas.gesture, weave_view::Gesture::Gutter { group, gutter, .. }
            if group == uid && gutter.path == shown.path && gutter.index == shown.index)
    }

    fn gutter_dragged(&self) -> bool {
        matches!(self.canvas.gesture, weave_view::Gesture::Gutter { .. })
    }

    /// The axis of the splitter handle under the pointer or being dragged
    /// (`true`: panes side by side, the cursor left-right).
    pub(crate) fn gutter_cursor(&self) -> Option<bool> {
        if let weave_view::Gesture::Gutter { gutter, .. } = &self.canvas.gesture {
            return Some(gutter.horizontal);
        }
        let (g, i) = self.cards.gutter_hovered.as_ref()?;
        self.canvas.layout.group(g)?.gutters.get(*i).map(|x| x.horizontal)
    }

    /// A computing node's pulse, *secs* in, round a *w* by *h* node in
    /// *color* (its header's), under its body: a glow and a border
    /// `sel_border_offset` out, or, for orbital, a comet on that outline.
    fn pulse_glow(&self, uid: &str, secs: f64, color: Rgba, w: f32, h: f32, z: f32) -> Vec<AnyElement> {
        let g = self.style.theme.geometry;
        let mark = |d: gpui_kit::Div| d.debug_selector(sel(format!("pulse:{uid}"))).absolute();
        if self.cards.pulse == pulse::Waveform::Orbital {
            return vec![mark(div()).size_full().child(comet(secs, color, g, w, h, z)).into_any_element()];
        }
        let radius = g.radius as f32 * z;
        let phase = self.cards.pulse.phase(secs);
        let band = pulse::width(phase) as f32 * z;
        let mut out = Vec::new();
        if phase > 0.001 {
            // Qt's eight stacked strokes add up to about twice their
            // tightest one's opacity at the edge.
            let alpha = (2.0
                * (pulse::OPACITY.0 as f64 + phase * (pulse::OPACITY.1 - pulse::OPACITY.0) as f64))
                .min(255.0) as u8;
            out.push(
                mark(div())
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
    pub(crate) fn header_icon(&self, node: &NodeView, ink: Rgba, bold: bool, z: f32) -> Option<AnyElement> {
        let svg = node_svg(self.canvas, &node.kind, if bold { 700 } else { 400 })?;
        let side = (TITLE_PX * 1.3 * self.style.font_scale).round() * z;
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

    /// What the wire being drawn lights on the ports it passes.
    fn wire_hints(&self) -> WireHints {
        let vp = self.canvas.viewport;
        let (source, snapped) = match &self.canvas.gesture {
            weave_view::Gesture::Wire { node, port, output, to, .. } => (
                Some((node.clone(), port.clone(), *output)),
                self.canvas.snap_target(vp.to_screen(*to)).map(|(n, p, o, _)| (n, p, o)),
            ),
            _ => (None, None),
        };
        WireHints {
            wiring: matches!(self.canvas.gesture, weave_view::Gesture::Wire { .. }),
            source,
            snapped,
            targets: self.canvas.wire_targets(),
        }
    }

    pub(crate) fn nodes(
        &mut self,
        visible: &[usize],
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> Vec<AnyElement> {
        let mut pass = CardPass {
            now: Instant::now(),
            hints: self.wire_hints(),
            animating: false,
            shown_fields: Vec::new(),
        };
        let mut out = Vec::new();
        for &i in visible {
            let b = self.canvas.layout.boxes[i].clone();
            // A group is drawn as one node, its members' panes on it.
            if let Some(gi) = b.group {
                out.push(self.group_element(gi, &b, &pass.hints, cx));
                continue;
            }
            let Some(node) = self.canvas.graph.nodes.get(&b.uid).cloned() else { continue };
            if b.pane.is_some() {
                out.push(self.pane_element(&b, &node, window, cx, &mut pass.shown_fields));
                continue;
            }
            out.push(self.node_card(b, node, &mut pass, window, cx));
        }
        if pass.animating {
            window.request_animation_frame();
        }
        self.prune_cards(&pass.shown_fields);
        out
    }

    /// Widgets of fields no longer drawn in a node are dropped, and the
    /// animations of nodes that are gone.
    fn prune_cards(&mut self, shown_fields: &[(String, String)]) {
        let shown = |uid: &String, field: &String| shown_fields.iter().any(|(u, f)| u == uid && f == field);
        self.edits.inputs.retain(|k, _| !k.is_node() || shown(&k.uid, &k.field));
        self.edits.markdown_edits.retain(|k, _| !k.is_node() || shown(&k.uid, &k.field));
        self.edits.code_editors.retain(|k, _| !k.is_node() || shown(&k.uid, &k.field));
        self.edits.text_areas.retain(|k, _| !k.is_node() || shown(&k.uid, &k.field));
        self.edits.charts.retain(|k, _| !k.is_node() || shown(&k.uid, &k.field));
        self.edits.sync_chart_refs();
        self.edits.retain_active_chart(&self.canvas.selection);
        self.inspector.item_views.retain(|k, _| !k.is_node() || shown(&k.uid, &k.field));
        let nodes = &self.canvas.graph.nodes;
        self.edits.chart_views.retain(|(uid, _), _| nodes.contains_key(uid));
        self.cards.slides.retain(|u, _| nodes.contains_key(u));
        self.cards.pulses.retain(|u, _| nodes.contains_key(u));
        self.cards.folds.retain(|u, _| nodes.contains_key(u));
    }

    /// One node's card: shadow, glow and pulse under it, its body and
    /// outline, header, port labels, form, grip, ports and error note.
    fn node_card(
        &mut self,
        b: NodeBox,
        mut node: NodeView,
        pass: &mut CardPass,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        // A ghost (its kind not loaded) is marked in its title, as Qt's
        // `GhostNode` is, and says what it stands for in its body.
        let ghost = self.canvas.ghost_note(&b.uid);
        if ghost.is_some() {
            node.title = format!("{}  \u{27e8}?\u{27e9}", node.title);
        }
        let card = self.card(b, node, ghost, pass);
        let muted = cx.theme().muted_foreground;
        let mut el = self.card_frame(&card, cx);
        el = el.children(self.card_pulse(&card, pass));
        if card.selected {
            el = el.child(self.selection_frame(card.pal.header, card.w, card.h, card.z));
        }
        el = el.child(self.outline_body(card.pal, card.w, card.h, card.z));
        el = el.children(self.card_header(&card, pass, cx));
        if !card.node.minimized {
            el = el.children(self.card_body(&card, pass, window, cx));
        }
        el = el.children(self.card_summary_ports(&card));
        el = el.children(self.port_elements(&card.b, &card.r, card.pal.outline, &pass.hints));
        if let Some(e) = &card.node.error {
            el = el.child(self.error_note(
                &card.uid,
                e,
                card.node.waiting && !card.node.error_upstream,
                card.node.error_upstream,
                card.h,
                card.z,
                muted,
            ));
        }
        el.into_any_element()
    }

    /// Node *node* in box *b* as this frame draws it: eased while it folds,
    /// on whole screen pixels, in its colours.
    fn card(
        &mut self,
        mut b: NodeBox,
        mut node: NodeView,
        ghost: Option<String>,
        pass: &mut CardPass,
    ) -> Card {
        let fade = self.fold_card(&mut b, &mut node, pass.now);
        pass.animating |= fade.is_some();
        let z = self.canvas.viewport.zoom as f32;
        let r = self.screen_box(b.rect);
        let (w, h) = (r.w as f32, r.h as f32);
        let selected = self.canvas.selection.contains(&b.uid);
        // Passthrough, disabled and real failed nodes: tinted and faded.
        // Follow-up failures keep the normal node body.
        let (overlay, opacity) = state_visual(&node.state, node.error.is_some() && !node.error_upstream);
        let pal = self.card_palette(self.style.theme.header(node.color), selected, overlay);
        Card {
            uid: b.uid.clone(),
            header_h: (self.canvas.metrics.header as f32 * z).min(h),
            b,
            node,
            ghost,
            r,
            w,
            h,
            z,
            selected,
            pal,
            opacity,
            fade: fade.unwrap_or(1.0),
            folding: fade.is_some(),
        }
    }

    /// Minimizing eases the height (Qt's 50 ms OutQuad); while a node folds
    /// away it is drawn as it was expanded, its labels fading. Some(fade)
    /// while it folds, with *b* and *node* as drawn this frame.
    fn fold_card(&mut self, b: &mut NodeBox, node: &mut NodeView, now: Instant) -> Option<f32> {
        let m = self.canvas.metrics;
        let fold = self.cards.folds.entry(b.uid.clone()).or_insert_with(|| Fold {
            minimized: node.minimized,
            collapsed: node.ports_collapsed,
            height: Tween::still(b.rect.h),
            expanded: None,
            last: None,
        });
        fold.advance(b, node, now);
        if !fold.height.running(now) {
            return None;
        }
        let drawn_h = fold.height.value(now);
        if let Some((eb, en)) = fold.expanded.clone() {
            let (dx, dy) = (b.rect.x - eb.rect.x, b.rect.y - eb.rect.y);
            b.ports = eb.ports;
            for p in &mut b.ports {
                p.at = Point::new(p.at.x + dx, p.at.y + dy);
            }
            *node = en;
        }
        let open = fold.height.from.max(fold.height.to);
        let mut fade = 1.0f32;
        if open - m.header > 0.1 {
            fade = ((drawn_h - m.header) / (open - m.header)).clamp(0.0, 1.0) as f32;
        }
        node.minimized = false;
        b.rect.h = drawn_h;
        Some(fade)
    }

    /// *rect* on screen, on whole pixels: GPUI rounds each quad's bounds out
    /// to them, which would bend a card's discs and pills off a fraction.
    fn screen_box(&self, rect: Rect) -> Rect {
        let mut r = self.canvas.viewport.rect_to_screen(rect);
        (r.x, r.y, r.w, r.h) = (r.x.round(), r.y.round(), r.w.round(), r.h.round());
        r
    }

    /// A card's colours as `NodeConfigMixin._update_colors` sets them, its
    /// header and body tinted by *overlay*.
    fn card_palette(&self, header_base: Rgba, selected: bool, overlay: Rgba) -> CardPalette {
        let t = &self.style.theme;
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
        CardPalette { header: blend(header, overlay), outline, body: blend(body, overlay), title }
    }

    /// A card's outline width, and half of it (how far the outline's box
    /// reaches out of the card).
    fn card_border(&self, z: f32) -> (Pixels, f32) {
        let bw = px((self.style.theme.geometry.border_width as f32 * z).max(1.0));
        (bw, f32::from(bw) / 2.0)
    }

    /// The card's box: where it sits, its hover tracking, and under it the
    /// drop shadow and (selected or hovered) the glow.
    fn card_frame(&self, card: &Card, cx: &mut Context<WeaveWindow>) -> gpui_kit::Stateful<gpui_kit::Div> {
        let (uid, r) = (&card.uid, &card.r);
        let u0 = uid.clone();
        let el = div().id(SharedString::from(format!("node:{uid}")));
        self.over_canvas(el, cx)
            .absolute()
            .left(px(r.x as f32))
            .top(px(r.y as f32))
            .w(px(card.w))
            .h(px(card.h))
            .debug_selector(sel(format!("node:{uid}")))
            .opacity(card.opacity)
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
            .child(self.card_shadow(card.z))
            .children(self.card_glow(card))
    }

    /// Under a card, as `Node.paint` draws it: the drop shadow (always: a
    /// solid core `shadow_offset` away at 60 degrees, and its soft edge).
    /// GPUI blurs each as one Gaussian box shadow; its sigma is fitted to
    /// the pixels Qt's layered strokes give.
    fn card_shadow(&self, z: f32) -> gpui_kit::Div {
        let g = self.style.theme.geometry;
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
        div().absolute().size_full().rounded(px(g.radius as f32 * z)).shadow(under)
    }

    /// The glow over the shadow: selected, in the header's colour round
    /// the selection frame; hovered, a fainter one closer in.
    fn card_glow(&self, card: &Card) -> Option<gpui_kit::Div> {
        let g = self.style.theme.geometry;
        let hovered = self.cards.hovered.as_deref() == Some(card.uid.as_str());
        let (off, width, alpha) = if card.selected {
            (g.sel_border_offset + SEL_GLOW_OFFSET, g.sel_glow_width, SEL_GLOW_ALPHA)
        } else if hovered {
            (HOVER_GLOW_OFFSET, g.hover_glow_width, HOVER_GLOW_ALPHA)
        } else {
            return None;
        };
        let (z, w, h) = (card.z, card.w, card.h);
        // Above the shadow, as Qt paints it. GPUI keeps a drop shadow's
        // corner radii when it spreads it, so the glow is cast by a box the
        // size of Qt's glow path instead, whose corners are rounded
        // `radius + offset` as Qt's are.
        let e = ((off + width / 5.0) as f32 * z).round();
        Some(
            div()
                .absolute()
                .left(px(-e))
                .top(px(-e))
                .w(px(w + 2.0 * e))
                .h(px(h + 2.0 * e))
                .rounded(px(g.radius as f32 * z) + px(e))
                .shadow(vec![BoxShadow {
                    color: hsla(with_alpha(card.pal.header, alpha)),
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(width as f32 / 5.0 * z),
                    spread_radius: px(0.0),
                    inset: false,
                }]),
        )
    }

    /// Qt pulses a node while it computes, or while a hook says busy.
    fn card_pulse(&mut self, card: &Card, pass: &mut CardPass) -> Vec<AnyElement> {
        if !(card.node.busy || card.node.state == "COMPUTING") {
            self.cards.pulses.remove(&card.uid);
            return Vec::new();
        }
        let start = *self.cards.pulses.entry(card.uid.clone()).or_insert(pass.now);
        pass.animating = true;
        let secs = pass.now.duration_since(start).as_secs_f64();
        self.pulse_glow(&card.uid, secs, card.pal.header, card.w, card.h, card.z)
    }

    /// The selection frame: Qt strokes it centred `sel_border_offset` off
    /// the body, in the header's colour.
    fn selection_frame(&self, header: Rgba, w: f32, h: f32, z: f32) -> gpui_kit::Div {
        let g = self.style.theme.geometry;
        let sw = g.sel_border_width as f32 * z;
        let off = g.sel_border_offset as f32 * z + sw / 2.0;
        div()
            .absolute()
            .left(px(-off))
            .top(px(-off))
            .w(px(w + 2.0 * off))
            .h(px(h + 2.0 * off))
            .rounded(px(g.radius as f32 * z + off))
            .border(px(sw.max(1.0)))
            .border_color(hsla(header))
    }

    /// The body and its outline. Qt strokes the outline centred on the
    /// card's edge; a GPUI border lies inside its box, so the box reaches
    /// half a border out.
    fn outline_body(&self, pal: CardPalette, w: f32, h: f32, z: f32) -> gpui_kit::Div {
        let radius = px(self.style.theme.geometry.radius as f32 * z);
        let (bw, o) = self.card_border(z);
        div()
            .absolute()
            .left(px(-o))
            .top(px(-o))
            .w(px(w + 2.0 * o))
            .h(px(h + 2.0 * o))
            .rounded(radius + px(o))
            .bg(hsla(pal.body))
            .border(bw)
            .border_color(hsla(pal.outline))
    }

    /// The header: a left-to-right gradient, the outline around its top, a
    /// lighter line under it; title, state slider (eased to the node's
    /// state), minimize button.
    fn card_header(
        &mut self,
        card: &Card,
        pass: &mut CardPass,
        cx: &mut Context<WeaveWindow>,
    ) -> Vec<AnyElement> {
        let now = pass.now;
        let state_i = STATES.iter().position(|(s, _)| *s == card.node.state).unwrap_or(0);
        let slide = self.cards.slides.entry(card.uid.clone()).or_insert_with(|| Tween::still(state_i as f64));
        slide.retarget(state_i as f64, SLIDER_SECS, now);
        pass.animating |= slide.running(now);
        let v = slide.value(now) as f32;
        let CardPalette { header, outline, body, title } = card.pal;
        let props = HeaderRowProps {
            node: &card.node,
            header,
            outline,
            title,
            body,
            selected: card.selected,
            slide: v,
            w: card.w,
            header_h: card.header_h,
        };
        self.header_row(props, cx)
    }

    /// An expanded card's body: the line under its header, its port labels,
    /// a ghost's note or the form, and the resize grip.
    fn card_body(
        &mut self,
        card: &Card,
        pass: &mut CardPass,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> Vec<AnyElement> {
        let mut out = vec![self.header_line(card)];
        out.extend(self.port_labels(card, window));
        out.extend(self.ghost_body(card));
        out.extend(self.card_form(card, pass, window, cx));
        out.extend(self.grip_element(&card.uid, card.w, card.h, card.pal.outline));
        out
    }

    /// The line under the header, Qt's FlatCap pen centred on the header's
    /// bottom edge: the half above it shows, the body covers the rest, and
    /// it runs to the outline either side.
    fn header_line(&self, card: &Card) -> AnyElement {
        let (t, z) = (&self.style.theme, card.z);
        let g = t.geometry;
        let (_, o) = self.card_border(z);
        let line = highlight(card.pal.header, t.header_bottom_line_shift, t.header_bottom_line_shift);
        div()
            .absolute()
            .left_0()
            .top(px(card.header_h - g.header_bottom_line_width as f32 / 2.0 * z))
            .w(px(card.w))
            .px(px(o))
            .child(
                div().w_full().h(px((g.header_bottom_line_width as f32 / 2.0 * z).max(1.0))).bg(hsla(line)),
            )
            .into_any_element()
    }

    /// Port labels: "name (Type)", bold and lighter once wired, eliding to
    /// their side's share of the width (Qt's `_fit_port_labels`). None
    /// while the ports are folded.
    fn port_labels(&self, card: &Card, window: &mut Window) -> Vec<AnyElement> {
        let node = &card.node;
        if node.ports_collapsed {
            return Vec::new();
        }
        let vp = self.canvas.viewport;
        let (in_room, out_room) = self.label_rooms(node, card.w, card.z, window);
        let mut out = Vec::new();
        for spot in &card.b.ports {
            let side = if spot.output { &node.outputs } else { &node.inputs };
            let Some(p) = side.iter().find(|p| p.name == spot.name) else { continue };
            let y = (vp.to_screen(spot.at).y - card.r.y) as f32;
            if y <= card.h {
                let room = if spot.output { out_room } else { in_room };
                out.push(self.port_label_element(card, spot, p, y, room));
            }
        }
        out
    }

    /// One port's label, centred on its row at *y* down the card.
    fn port_label_element(
        &self,
        card: &Card,
        spot: &weave_view::geometry::PortSpot,
        p: &weave_view::graph::PortView,
        y: f32,
        room: Option<f32>,
    ) -> AnyElement {
        let (t, z) = (&self.style.theme, card.z);
        let color =
            if p.connected { highlight(t.port_label, t.port_label_connected_shift, 0) } else { t.port_label };
        let row = (self.canvas.metrics.port_row as f32) * z;
        let text = div()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .when(room.is_some(), |d| d.w_full())
            .when(spot.output, |d| d.text_right())
            .child(SharedString::from(port_label(&p.name, &p.type_label)));
        let side = if spot.output { "out" } else { "in" };
        let label = div()
            .id(SharedString::from(format!("label:{}:{side}:{}", spot.node, spot.name)))
            .hint(self.port_hint(spot))
            .absolute()
            .top(px(y - row / 2.0))
            .h(px(row))
            .flex()
            .items_center()
            .text_size(px(LABEL_PX * z * self.style.font_scale))
            .text_color(hsla(color))
            .opacity(card.fade)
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
        let label = if spot.output {
            label.right(px(LABEL_INSET as f32 * z)).justify_end()
        } else {
            label.left(px(LABEL_INSET as f32 * z))
        };
        label.into_any_element()
    }

    /// Whether a wire is being drawn: the ports then light up by what takes
    /// it, not under the pointer, and say nothing.
    fn wiring(&self) -> bool {
        matches!(self.canvas.gesture, weave_view::Gesture::Wire { .. })
    }

    /// What a port's and its label's hint say: its name and type, over its
    /// description when it has one. Nothing while a wire is drawn.
    fn port_hint(&self, spot: &weave_view::geometry::PortSpot) -> String {
        if self.wiring() {
            return String::new();
        }
        let port = self.canvas.graph.nodes.get(&spot.node).and_then(|n| {
            let side = if spot.output { &n.outputs } else { &n.inputs };
            side.iter().find(|p| p.name == spot.name)
        });
        let head = port.map_or_else(|| spot.name.clone(), |p| port_label(&p.name, &p.type_label));
        match self.canvas.port_description(&spot.node, &spot.name, spot.output) {
            Some(said) => format!("{head}\n{said}"),
            None => head,
        }
    }

    /// Where a card's form (or a ghost's note) starts, under its ports.
    fn form_top(&self, card: &Card) -> f32 {
        let m = self.canvas.metrics;
        (m.header + m.body_padding + port_rows(&card.node) * m.port_row + FORM_TOP) as f32 * card.z
    }

    /// A ghost's note, where its form would be: it has no form, since
    /// nothing here knows its kind's rows.
    fn ghost_body(&self, card: &Card) -> Option<AnyElement> {
        let z = card.z;
        let note = card.ghost.clone().filter(|_| !card.folding)?;
        let uid = &card.uid;
        let tip = SharedString::from(note.clone());
        let first = note.lines().next().unwrap_or_default().to_string();
        Some(
            div()
                .id(SharedString::from(format!("ghost:{uid}")))
                .absolute()
                .top(px(self.form_top(card)))
                .left(px(FORM_INSET as f32 * z))
                .right(px(FORM_INSET as f32 * z))
                .h(px(self.canvas.metrics.field_row as f32 * z))
                .flex()
                .items_center()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .debug_selector(sel(format!("ghost:{uid}")))
                .text_size(px(LABEL_PX * z * self.style.font_scale))
                .text_color(hsla(with_alpha(self.style.theme.port_label, 160)))
                .opacity(card.fade)
                .italic()
                .child(SharedString::from(first))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .into_any_element(),
        )
    }

    /// The form, in the body under the ports (not a ghost's, nor while the
    /// card folds), at every zoom.
    fn card_form(
        &mut self,
        card: &Card,
        pass: &mut CardPass,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> Option<AnyElement> {
        if card.ghost.is_some() || card.folding {
            return None;
        }
        let m = self.canvas.metrics;
        let node = &card.node;
        let natural = m.header + port_rows(node) * m.port_row + 2.0 * m.body_padding + node.form_height;
        let top = self.form_top(card);
        self.node_form(node, top, card.b.rect.h - natural, window, cx, &mut pass.shown_fields)
    }

    /// One summary port a side that has ports, where they meet.
    fn card_summary_ports(&self, card: &Card) -> Vec<AnyElement> {
        if !card.b.summary {
            return Vec::new();
        }
        let node = &card.node;
        let mut out = Vec::new();
        for (output, ports) in [(false, &node.inputs), (true, &node.outputs)] {
            if let Some(spot) = card.b.ports.iter().find(|s| s.output == output).filter(|_| !ports.is_empty())
            {
                out.push(self.summary_port_element(
                    &card.uid,
                    spot.at,
                    output,
                    ports,
                    &card.r,
                    card.pal.outline,
                ));
            }
        }
        out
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
        let t = &self.style.theme;
        let vp = self.canvas.viewport;
        let z = vp.zoom as f32;
        let node = self.canvas.graph.nodes.get(&spot.node);
        let port = node.and_then(|n| {
            let side = if spot.output { &n.outputs } else { &n.inputs };
            side.iter().find(|p| p.name == spot.name)
        });
        let datatype = port.map(|p| p.datatype.as_str()).unwrap_or("any");
        let overlay =
            node.map_or([0; 4], |n| state_visual(&n.state, n.error.is_some() && !n.error_upstream).0);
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
        let side = if spot.output { "out" } else { "in" };
        let id = SharedString::from(format!("port:{}:{side}:{}", spot.node, spot.name));
        let hovers = (!self.wiring()).then(|| id.clone());
        let disc = |c: Rgba| port_disc(c, d, hovers.clone());
        let mut el = div()
            .id(id.clone())
            .when_some(hovers.clone(), |d, id| d.group(id).cursor_pointer())
            .hint(self.port_hint(spot))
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
                    .id(if right { "right" } else { "left" })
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
    /// theme's proxy grey, whole once any of them is wired. It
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
        let t = &self.style.theme;
        let z = self.canvas.viewport.zoom as f32;
        let node = self.canvas.graph.nodes.get(uid);
        let overlay =
            node.map_or([0; 4], |n| state_visual(&n.state, n.error.is_some() && !n.error_upstream).0);
        let color = blend(t.proxy_port, overlay);
        let connected = ports.iter().any(|p| p.connected);
        let s = self.canvas.viewport.to_screen(at);
        let rad = (t.geometry.port_radius as f32 * z).max(3.0).round();
        let inner_r = (t.geometry.port_inner_radius as f32 * z).max(1.5).round();
        let inner =
            if connected { highlight(highlight(outline, 50, 0), 50, 0) } else { highlight(outline, 50, 0) };
        let d = rad * 2.0;
        let side = if output { "out" } else { "in" };
        let tip = if self.wiring() { String::new() } else { summary_tip(output, ports) };
        let id = SharedString::from(format!("summary:{uid}:{side}"));
        let hovers = (!self.wiring()).then(|| id.clone());
        let disc = if connected {
            port_disc(color, d, hovers.clone()).left_0().into_any_element()
        } else {
            // Free: the half inside the node, as a free port's.
            div()
                .absolute()
                .top_0()
                .left(px(if output { 0.0 } else { rad }))
                .w(px(rad))
                .h(px(d))
                .overflow_hidden()
                .child(port_disc(color, d, hovers.clone()).left(px(if output { 0.0 } else { -rad })))
                .into_any_element()
        };
        div()
            .id(id)
            .when_some(hovers, |d, id| d.group(id))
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
            .hint(tip)
            .into_any_element()
    }

    /// A node's ports, lit or dimmed while a wire is drawn (Qt's
    /// `_set_global_port_dimming` and snap feedback): the port it would end
    /// on lights up, the ports it cannot reach dim, its own port stays.
    fn port_elements(
        &self,
        b: &weave_view::NodeBox,
        r: &Rect,
        outline: Rgba,
        hints: &WireHints,
    ) -> Vec<AnyElement> {
        if b.summary {
            return Vec::new();
        }
        let vp = self.canvas.viewport;
        b.ports
            .iter()
            .filter(|spot| vp.to_screen(spot.at).y - r.y <= r.h + 0.5)
            .map(|spot| self.port_element(spot, r, outline, hints.port_wire(spot)))
            .collect()
    }

    /// A node's error, in one column under it as wide as it: the error
    /// wraps in it and the waiting note follows it, never over it. Real
    /// failures stay red; follow-up failures use the muted theme colour and
    /// omit the waiting note.
    #[allow(clippy::too_many_arguments)]
    fn error_note(
        &self,
        uid: &str,
        e: &str,
        waiting: bool,
        upstream: bool,
        h: f32,
        z: f32,
        muted: gpui_kit::Hsla,
    ) -> AnyElement {
        let color = if upstream { muted } else { hsla([255, 70, 70, 255]) };
        div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(h + 4.0 * z))
            .flex()
            .flex_col()
            .gap(px(2.0 * z))
            .text_size(px(11.0 * z * self.style.font_scale))
            .line_height(gpui_kit::relative(1.3))
            .debug_selector(sel(format!("error:{uid}")))
            .children(e.lines().map(|l| div().text_color(color).child(SharedString::from(l.to_string()))))
            .when(waiting && !upstream, |d| {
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
        let t = &self.style.theme;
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
    pub(crate) fn node_form(
        &mut self,
        node: &NodeView,
        top: f32,
        spare: f64,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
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
                    let column = caption_column(
                        &fields,
                        px(12.0 * z * self.style.font_scale),
                        self.style.font.as_ref(),
                        window,
                    );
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
                                if this.edits.has_pending_chart_activate() || this.menus.menu().is_some() {
                                    // Inactive chart or open menu: let the canvas handle drag or close the menu.
                                    return;
                                }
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
                                    this.edits.retain_active_chart(&this.canvas.selection);
                                    this.canvas.generation += 1;
                                }
                                this.canvas.raise_selected(&u);
                                cx.notify();
                            })
                        });
                    // A node sized taller than its form needs gives the
                    // room left to its tall rows (tables, editors, plots),
                    // shared evenly, so a table fills the node.
                    let tall = fields
                        .iter()
                        .filter(|f| {
                            f.has_row()
                                && f.component.is_none()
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
                        let geometry = RowGeometry { zoom: z, extra, column };
                        let mut ictx = InspectorCtx {
                            host: DockHost::extension_host_over(&self.canvas.client, self.notice.clone(), cx),
                            emit: crate::inspector_pane::Emitter::of(cx),
                            canvas: self.canvas,
                            theme: &self.style.theme,
                            extensions: self.extensions,
                            panels: self.panels,
                            font_scale: self.style.font_scale,
                            font: self.style.font.as_ref(),
                            panel_accent: self.style.panel_accent,
                            edits: &mut *self.edits,
                        };
                        if let Some(row) = self.inspector.node_field(&mut ictx, &uid, f, geometry, window, cx)
                        {
                            // A right-click on it opens the field's menu
                            // (on release, as the canvas's menus open).
                            // (a component's parts are each the menu of
                            // the control they show).
                            let row = match f.name.clone().filter(|_| f.component.is_none()) {
                                Some(name) => {
                                    let u = uid.clone();
                                    div()
                                        .w_full()
                                        .on_mouse_down(
                                            MouseButton::Right,
                                            cx.listener(move |this, _: &MouseDownEvent, _w, _cx| {
                                                this.menus.right_field = Some(menu::FieldPress {
                                                    node: u.clone(),
                                                    field: name.clone(),
                                                    place: "node".into(),
                                                    without: None,
                                                });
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
                            let parts = f.component.iter().flat_map(|view| &view.uses);
                            shown_fields.extend(parts.map(|u| (uid.clone(), u.name.clone())));
                        }
                    }
                    if let Some(renderer) = body_ext {
                        let ctx = weave_gpui_ext::BodyCtx::new(
                            node.clone(),
                            weave_gpui_ext::BodyPlace::Canvas { zoom: z },
                            DockHost::extension_host_over(&self.canvas.client, self.notice.clone(), cx),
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
                        let body_h =
                            ((body_h + grow) * f64::from(self.style.font_scale) * f64::from(z)) as f32;
                        // A body that is the whole form (a chat, a log) scrolls.
                        let keep = if full_body { crate::inspector_pane::keep_wheel } else { |el| el };
                        form = form.child(
                            keep(div())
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
                        let accent = self.style.theme.header(node.color);
                        return Some(
                            lace_widgets::with_font_scale(z * self.style.font_scale, form)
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
    fn group_element(
        &self,
        gi: usize,
        b: &weave_view::NodeBox,
        hints: &WireHints,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        let gb = &self.canvas.layout.group_boxes[gi];
        let z = self.canvas.viewport.zoom as f32;
        let uid = gb.uid.clone();
        let r = self.screen_box(b.rect);
        let (w, h) = (r.w as f32, r.h as f32);
        let selected = gb.members.iter().all(|u| self.canvas.selection.contains(u));
        // Its members' state, as a node shows its own: passthrough and
        // disabled tinted and faded, a real failed member's group red.
        let failure = self.canvas.group_error(&uid);
        let state = self.canvas.group_state(&uid).unwrap_or_default();
        let (overlay, opacity) =
            state_visual(&state, failure.as_ref().is_some_and(|(_, _, upstream)| !upstream));
        let pal = self.card_palette(self.style.theme.header(gb.color), selected, overlay);
        let el = div().id(SharedString::from(format!("group:{uid}")));
        let mut el = self
            .over_canvas(el, cx)
            .on_hover(cx.listener(|this, over: &bool, window, cx| {
                CanvasController::new(this).on_canvas_hover(over, window, cx);
            }))
            .absolute()
            .left(px(r.x as f32))
            .top(px(r.y as f32))
            .w(px(w))
            .h(px(h))
            .debug_selector(sel(format!("group:{uid}")))
            .opacity(opacity)
            .when_some(self.style.font.clone(), |d, f| d.font_family(f))
            .child(self.card_shadow(z));
        // A failed member's error under the group, as under a node.
        if let Some((e, waiting, upstream)) = &failure {
            let muted = cx.theme().muted_foreground;
            el = el.child(self.error_note(&uid, e, *waiting && !*upstream, *upstream, h, z, muted));
        }
        if selected {
            el = el.child(self.selection_frame(pal.header, w, h, z));
        }
        el = el
            .child(self.outline_body(pal, w, h, z))
            .child(self.group_inner_outline(&uid, pal.outline, w, h, z))
            .child(self.group_header(gb, pal, selected, w, h, cx))
            .children(self.group_header_buttons(gb, pal, w, h, cx));
        if gb.minimized || gb.ports_collapsed {
            el = el.children(self.group_summary_ports(gb, b, &r, pal.outline));
            if gb.minimized {
                return el.into_any_element();
            }
        }
        el = el.children(self.group_port_labels(gb, b, &r)).children(self.group_gutters(gb, &r, cx));
        if !gb.ports_collapsed {
            el = el.children(self.port_elements(b, &r, pal.outline, hints));
        }
        el.children(self.grip_element(&uid, w, h, pal.outline)).into_any_element()
    }

    /// The second outline, a little inside the first: a group, not a node.
    fn group_inner_outline(&self, uid: &str, outline: Rgba, w: f32, h: f32, z: f32) -> gpui_kit::Div {
        let radius = px(self.style.theme.geometry.radius as f32 * z);
        let inset = (GROUP_OUTLINE_GAP * z).round().max(2.0);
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
            .debug_selector(sel(format!("group-outline:{uid}")))
    }

    /// The header: the node's gradient, the group's icon and title (its
    /// buttons are [`Self::group_header_buttons`]).
    fn group_header(
        &self,
        gb: &weave_view::GroupBox,
        pal: CardPalette,
        selected: bool,
        w: f32,
        h: f32,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        let geo = self.style.theme.geometry;
        let z = self.canvas.viewport.zoom as f32;
        let uid = &gb.uid;
        let radius = px(geo.radius as f32 * z);
        let (bw, o) = self.card_border(z);
        let header_h = (self.canvas.metrics.header as f32 * z).min(h);
        let lay = GroupHeaderLayout::new(w, z);
        let icon_size = (TITLE_PX * 1.3 * self.style.font_scale).round() * z;
        let icon = group_svg(self.canvas, &gb.spec, if selected { 700 } else { 400 }).map(|svg| {
            gpui_kit::svg()
                .data(&svg)
                .flex_none()
                .size(px(icon_size))
                .text_color(hsla(pal.title))
                .into_any_element()
        });
        let title = self.cards.title_field(uid, hsla(pal.title), selected, z, cx).unwrap_or_else(|| {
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
        });
        div()
            .absolute()
            .top(px(-o))
            .left(px(-o))
            .w(px(w + 2.0 * o))
            .h(px(header_h + if gb.minimized { 2.0 * o } else { o }))
            .rounded_tl(radius + px(o))
            .rounded_tr(radius + px(o))
            .bg(linear_gradient(
                90.0,
                linear_color_stop(hsla(pal.header), 0.0),
                linear_color_stop(hsla(shift(pal.header, geo.header_gradient_shift)), 1.0),
            ))
            .border_t(bw)
            .border_l(bw)
            .border_r(bw)
            .border_color(hsla(pal.outline))
            .flex()
            .items_center()
            .gap(px(6.0 * z))
            .pl(px(10.0 * z))
            .pr(px(w - lay.button_x + HEADER_ITEM_SPACING * z))
            .text_size(px(TITLE_PX * z * self.style.font_scale))
            .text_color(hsla(pal.title))
            .debug_selector(sel(format!("group-header:{uid}")))
            .children(icon)
            .child(title)
            .when(gb.minimized, |head| head.rounded(radius + px(o)).border_b(bw))
            .into_any_element()
    }

    /// The group header's buttons (V6's group header): its configure
    /// diamond, the state slider over its members and the minimize circle.
    fn group_header_buttons(
        &self,
        gb: &weave_view::GroupBox,
        pal: CardPalette,
        w: f32,
        h: f32,
        cx: &mut Context<WeaveWindow>,
    ) -> [AnyElement; 3] {
        let z = self.canvas.viewport.zoom as f32;
        let uid = &gb.uid;
        let header_h = (self.canvas.metrics.header as f32 * z).min(h);
        let lay = GroupHeaderLayout::new(w, z);
        let (u1, u2, u3) = (uid.clone(), uid.clone(), uid.clone());
        // The knob at the members' worst state (an error reads as normal:
        // a click takes them all there).
        let v = match self.canvas.group_state(uid).as_deref() {
            Some("PASSTHROUGH") => 1.0,
            Some("DISABLED") => 2.0,
            _ => 0.0,
        };
        [
            self.diamond_button(uid, lay.button_x, header_h)
                .on_click(cx.listener(move |w, _, window, cx| {
                    w.group_dialog_action(
                        crate::group_dialog::GroupDialogAction::Open(u1.clone()),
                        window,
                        cx,
                    )
                }))
                .into_any_element(),
            self.state_slider(uid, lay.slider_x, v, pal.outline, pal.body, header_h)
                .on_click(cx.listener(move |w, _, _, cx| {
                    let r = w.canvas.cycle_group_state(&u3);
                    report(&mut w.status, r);
                    cx.notify();
                }))
                .into_any_element(),
            self.minimize_button(uid, lay.mini_x, header_h, gb.minimized, gb.ports_collapsed)
                .on_click(cx.listener(move |w, ev: &ClickEvent, _, cx| {
                    let r = w.canvas.step_group_minimize(&u2, ev.modifiers().shift);
                    report(&mut w.status, r);
                    cx.notify();
                }))
                .into_any_element(),
        ]
    }

    /// One summary port a side, for the ports it stands for.
    fn group_summary_ports(
        &self,
        gb: &weave_view::GroupBox,
        b: &weave_view::NodeBox,
        r: &Rect,
        outline: Rgba,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        for output in [false, true] {
            let ports = self.group_side_ports(gb, output);
            if let Some(spot) = b.ports.iter().find(|s| s.output == output).filter(|_| !ports.is_empty()) {
                out.push(self.summary_port_element(&gb.uid, spot.at, output, &ports, r, outline));
            }
        }
        out
    }

    /// The member ports one side of group *gb* stands for, each named as
    /// its alias ("Member · port" unless renamed).
    fn group_side_ports(&self, gb: &weave_view::GroupBox, output: bool) -> Vec<weave_view::graph::PortView> {
        gb.spec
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
            .collect()
    }

    /// Each alias port's label, "Member · port" unless renamed, eliding to
    /// half the width.
    fn group_port_labels(
        &self,
        gb: &weave_view::GroupBox,
        b: &weave_view::NodeBox,
        r: &Rect,
    ) -> Vec<AnyElement> {
        if gb.ports_collapsed {
            return Vec::new();
        }
        b.ports.iter().zip(&gb.labels).map(|(spot, label)| self.group_port_label(spot, label, r)).collect()
    }

    /// One alias port's label.
    fn group_port_label(&self, spot: &weave_view::geometry::PortSpot, label: &str, r: &Rect) -> AnyElement {
        let t = &self.style.theme;
        let vp = self.canvas.viewport;
        let z = vp.zoom as f32;
        let room = ((r.w as f32 - PORT_LABEL_GAP * z) / 2.0 - LABEL_INSET as f32 * z).max(0.0);
        let row = self.canvas.metrics.port_row as f32 * z;
        let s = vp.to_screen(spot.at);
        let connected = self.canvas.graph.nodes.get(&spot.node).is_some_and(|n| {
            let side = if spot.output { &n.outputs } else { &n.inputs };
            side.iter().any(|p| p.name == spot.name && p.connected)
        });
        let color =
            if connected { highlight(t.port_label, t.port_label_connected_shift, 0) } else { t.port_label };
        let side = if spot.output { "out" } else { "in" };
        let l = div()
            .id(SharedString::from(format!("label:{}:{side}:{}", spot.node, spot.name)))
            .hint(self.port_hint(spot))
            .absolute()
            .top(px((s.y - r.y) as f32 - row / 2.0))
            .h(px(row))
            .w(px(room))
            .flex()
            .items_center()
            .text_size(px(LABEL_PX * z * self.style.font_scale))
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
                    .child(SharedString::from(label.to_string())),
            );
        let l = if spot.output {
            l.right(px(LABEL_INSET as f32 * z)).justify_end()
        } else {
            l.left(px(LABEL_INSET as f32 * z))
        };
        l.into_any_element()
    }

    /// The handles between its panes: Lace's splitter grip, lit (accent,
    /// thicker) under the pointer or while dragged.
    fn group_gutters(
        &self,
        gb: &weave_view::GroupBox,
        r: &Rect,
        cx: &mut Context<WeaveWindow>,
    ) -> Vec<AnyElement> {
        ensure_lace(&self.style.theme, cx);
        let style = cx.global::<lace_widgets::LaceStyle>().clone();
        let vp = self.canvas.viewport;
        let uid = &gb.uid;
        let mut out = Vec::new();
        for (i, g) in gb.gutters.iter().enumerate() {
            let gr = vp.rect_to_screen(g.rect);
            let (gx, gy) = ((gr.x - r.x) as f32, (gr.y - r.y) as f32);
            let lit = self.gutter_lit(uid, i);
            let state = lace_widgets::State {
                hovered: lit,
                pressed: lit && self.gutter_dragged(),
                ..lace_widgets::State::NORMAL
            };
            out.push(
                div()
                    .absolute()
                    .left(px(gx))
                    .top(px(gy))
                    .w(px(gr.w as f32))
                    .h(px(gr.h as f32))
                    .debug_selector(sel(format!("gutter:{uid}:{i}")))
                    .child(lace_widgets::controls::splitter_grip(&style, state, g.horizontal))
                    .into_any_element(),
            );
        }
        out
    }

    /// A node's header: its gradient and outline, the title, then the state
    /// slider (`StateSlider`: a pill `state_slider_height` high plus its
    /// padding, 1.9 times as wide, outlined in the node's outline colour
    /// over the body's, its knob sliding between the three states and
    /// blending their colours) and the minimize button.
    #[allow(clippy::too_many_arguments)]
    fn header_row(&self, props: HeaderRowProps<'_>, cx: &mut Context<WeaveWindow>) -> Vec<AnyElement> {
        let HeaderRowProps { node, header, outline, title, body, selected, slide: v, w, header_h } = props;
        let t = &self.style.theme;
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
            .on_click(cx.listener(move |w, _, _, cx| CanvasController::new(w).cycle_state(&u1, cx)));
        let minimize = self
            .minimize_button(&uid, mini_x, header_h, node.minimized, node.ports_collapsed)
            .on_click(cx.listener(move |w, ev: &ClickEvent, _, cx| {
                CanvasController::new(w).toggle_minimized(&u2, ev.modifiers().shift, cx)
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
            .text_size(px(TITLE_PX * z * self.style.font_scale))
            .text_color(hsla(title))
            .debug_selector(sel(format!("header:{uid}")))
            .children(self.header_icon(node, title, selected, z))
            .child(self.cards.title_field(&uid, hsla(title), selected, z, cx).unwrap_or_else(|| {
                div()
                    .id(SharedString::from(format!("title:{uid}")))
                    .hint(self.canvas.node_summary(&uid).unwrap_or_default().to_string())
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
                        .text_size(px(10.0 * z * self.style.font_scale))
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
                    .id("knob")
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
        let t = &self.style.theme;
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
                // The lower half: the whole circle again, all but its lower
                // half cut off (GPUI rounds a box by half its height at
                // most, which would leave corners outside the circle).
                d.child(
                    div()
                        .absolute()
                        .left_0()
                        .bottom_0()
                        .w(px(mini))
                        .h(px((mini / 2.0).round()))
                        .overflow_hidden()
                        .debug_selector(sel(format!("minimize-half:{uid}")))
                        .child(
                            div()
                                .id("half")
                                .absolute()
                                .left_0()
                                .bottom_0()
                                .size(px(mini))
                                .rounded_full()
                                .bg(hsla(t.minimize_minimized))
                                .group_hover(group, move |s| s.bg(hsla(hover))),
                        ),
                )
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }

    /// A group header's configure button (`DiamondButton`) for *uid* at
    /// *x*: a square with rounded corners turned by 45°, as wide and tall
    /// as the minimize circle and painted like it.
    fn diamond_button(&self, uid: &str, x: f32, header_h: f32) -> gpui_kit::Stateful<gpui_kit::Div> {
        let t = &self.style.theme;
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
                    .id("diamond")
                    .size(px(mini))
                    .text_color(hsla(t.minimize_normal))
                    .group_hover(group, move |s| s.text_color(hsla(hover))),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .tooltip(|window, cx| Tooltip::new("Configure group").build(window, cx))
    }
}

impl CanvasController<'_> {
    /// A node's minimize button, Qt's two steps (`_step_minimize`): a full
    /// node folds its ports into the summary ports, one with its ports
    /// folded minimizes, a minimized one comes back in full. With Shift
    /// (`_toggle_ports_collapsed`) only the ports fold or unfold; a
    /// minimized node comes back with its ports folded.
    pub fn toggle_minimized(&mut self, uid: &str, shift: bool, cx: &mut Context<WeaveWindow>) {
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

    /// The canvas area point a world point is drawn at, in window pixels.
    pub fn window_point(&self, world: Point) -> gpui_kit::Point<Pixels> {
        let s = self.canvas.viewport.to_screen(world);
        let o = self.cards.area.get().origin;
        point(o.x + px(s.x as f32), o.y + px(s.y as f32))
    }

    /// A node's state slider: NORMAL -> PASSTHROUGH -> DISABLED -> NORMAL.
    pub fn cycle_state(&mut self, uid: &str, cx: &mut Context<WeaveWindow>) {
        let Some(node) = self.canvas.graph.nodes.get(uid) else { return };
        let i = STATES.iter().position(|(s, _)| *s == node.state).map_or(0, |i| (i + 1) % STATES.len());
        let r = self.canvas.client.call("node.set_state", json!({"uid": uid, "state": STATES[i].0}));
        self.report(r);
        let r = self.canvas.sync();
        self.report(r);
        cx.notify();
    }

    /// Follow the server (another client's edits, evaluations), and say what
    /// the window still has to do about it.
    ///
    /// What the editors hold went first, in [`WeaveWindow::sync_canvas`]: a
    /// session another client switched, a server that reconnected to another,
    /// or a graph reload that takes the node an editor is typing into away must
    /// not be read before it (`09` §A5.2). The live window polls, so that is
    /// where a lost blur would otherwise lose an edit.
    pub fn sync(&mut self, cx: &mut Context<WeaveWindow>) -> CanvasEffects {
        let mut effects = CanvasEffects::default();
        let generation = self.canvas.generation;
        let synced = self.canvas.sync();
        let stale = self.report(synced);
        // The panels the graph no longer holds close here, in the handler that
        // read it: a mirror or pin of a node that has gone is a state change,
        // and `render` changes no state (`W4.2`). The dock takes their views
        // out as it places what is left.
        effects.push(CanvasEffect::RetainPanels);
        let asked = stale.as_ref().is_some_and(|stale| self.follow_view(stale));
        // A reload that replaced the graph (another client's session, a
        // reconnected server) may have taken the node an editor is typing into
        // away: what it still holds goes now, rather than with a view that is
        // already gone (`09` §A5.2).
        if stale.as_ref().is_some_and(|stale| stale.graph) {
            effects.push(CanvasEffect::CommitAllEdits);
        }
        effects.push(CanvasEffect::RefreshTitle);
        if asked || self.canvas.generation != generation {
            // GPUI Fast reuses what did not change: say that this did.
            cx.notify();
        }
        effects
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
            self.canvas.raise_selected(uid);
            let screen = self.cards.screen();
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
            self.relaunch.banner = Some(reason.clone());
            changed = true;
        }
        if changed {
            self.canvas.generation += 1;
        }
        changed
    }

    /// One poll: move the server's background evaluation on (what turned
    /// dirty evaluates by itself, as in Qt), then follow the server
    /// ([`Self::sync`]).
    pub fn poll(&mut self, cx: &mut Context<WeaveWindow>) -> CanvasEffects {
        let r = self.canvas.start();
        self.report(r);
        // The last move of a drag, once it is time to send it.
        if self.canvas.is_held()
            && let Err(e) = self.canvas.flush_drag()
        {
            *self.status = Some(e.to_string());
        }
        self.sync(cx)
    }

    /// Poll the server every *interval* (a live window).
    pub fn start_polling(interval: Duration, cx: &mut Context<WeaveWindow>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(interval).await;
                if this.update(cx, |w, cx| w.poll_canvas(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Show *r* in the status line, as [`WeaveWindow::report`] does: what a
    /// handler holding the status line makes of a refusal.
    pub(crate) fn report<T>(&mut self, r: Result<T, weave_view::ViewError>) -> Option<T> {
        match r {
            Ok(v) => {
                *self.status = None;
                Some(v)
            }
            Err(e) => {
                *self.status = Some(e.to_string());
                None
            }
        }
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
