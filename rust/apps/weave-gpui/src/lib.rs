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
//! * the inspector: the selected node's [`Form`] as GPUI Kit widgets --
//!   inputs with steppers for numbers and text, checkboxes, radio buttons,
//!   buttons, progress bars, readouts -- each edit one `param.set`;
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
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, NumberInput, NumberInputEvent, StepAction};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme as _, IndexPath};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::radio::Radio;
use gpui_kit::{
    canvas, div, fill, linear_color_stop, linear_gradient, point, prelude::*, px, size, AnyElement, BoxShadow,
    Bounds, Context, Entity, FontWeight, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder,
    Pixels, ScrollWheelEvent, SharedString, Subscription, Window, Focusable as _,
};
use serde_json::{json, Value as J};
pub use weave_view;

pub mod theme;
#[doc(hidden)]
pub mod theme_data;
use weave_view::{
    form::{Field, Widget},
    Button as PointerButton, CanvasView, Client, Form, Metrics, Modifiers, Outcome, Point, Rect, WireStyle,
};

use theme::{highlight, mix_rgb, shift, title_on, with_alpha, NodeTheme, Rgba};

/// The toolbar's height, in pixels.
pub const TOOLBAR: f32 = 36.0;
/// The inspector's width, in pixels.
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
/// A node's form in its body: a field row, a separator row, the gap above
/// the first field and the room below the last.
pub const FIELD_ROW: f64 = 34.0;
pub const SEPARATOR_ROW: f64 = 8.0;
pub const FORM_TOP: f64 = 14.0;
pub const FORM_BOTTOM: f64 = 10.0;
/// Below this zoom a node's form is not drawn (its widgets keep their size).
pub const FORM_MIN_ZOOM: f64 = 0.55;
/// A port label's room from its port, and the side inset of the form.
const LABEL_INSET: f64 = 15.0;
const FORM_INSET: f64 = 14.0;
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
        form_gap: FORM_TOP + FORM_BOTTOM,
        spread_ports: false,
    }
}

fn hsla(c: Rgba) -> Hsla {
    lace_gpui::skin::hsla(c)
}

/// Qt's `PortLabel` text: the port and its type.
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

/// The catalog a wire let go over nothing opens: what it can be joined to.
#[derive(Clone, Debug, PartialEq)]
pub struct Catalog {
    pub node: String,
    pub port: String,
    pub output: bool,
    /// Where it was let go (world).
    pub at: Point,
    /// `(kind, its port that takes the wire)`.
    pub kinds: Vec<(String, String)>,
}

/// A Weave window: toolbar, canvas, inspector.
pub struct WeaveWindow {
    pub canvas: CanvasView<Box<dyn Client>>,
    /// Where the canvas area was laid out (window pixels), for pointer input.
    pub area: Rc<Cell<Bounds<Pixels>>>,
    /// The last refusal or failure, shown in the toolbar.
    pub status: Option<String>,
    /// The last gesture's outcome (tests read it).
    pub last_outcome: Option<Outcome>,
    /// The catalog open after a wire was let go over nothing.
    pub catalog: Option<Catalog>,
    pub renders: usize,
    /// The node theme the canvas is drawn in.
    pub theme: NodeTheme,
    /// Centre the graph at zoom 1 once the canvas has a size (as the Qt
    /// view opens); a live window sets it, the headless tests keep the
    /// view's origin.
    pub center_on_open: bool,
    /// The text inputs, per (node, field, where: `inspector` or `node`).
    inputs: BTreeMap<(String, String, &'static str), Entity<InputState>>,
    /// The choice fields drawn in nodes, per (node, field).
    selects: BTreeMap<(String, String), (Vec<SharedString>, Entity<SelectState<Vec<SharedString>>>)>,
    subscriptions: Vec<Subscription>,
}

fn sel(s: String) -> impl FnOnce() -> String {
    move || s
}

fn mods(m: &gpui_kit::Modifiers) -> Modifiers {
    Modifiers { shift: m.shift, control: m.control || m.platform }
}

/// A field's value as its text input shows it.
fn input_text(f: &Field) -> String {
    match (&f.widget, &f.value) {
        (Widget::Float { decimals, .. }, v) => format!("{:.*}", *decimals as usize, v.as_f64().unwrap_or(0.0)),
        (Widget::Int { .. }, v) => v.as_i64().unwrap_or(0).to_string(),
        (_, J::String(s)) => s.clone(),
        (_, other) => weave_view::form::py_str(other),
    }
}

impl WeaveWindow {
    pub fn new(mut canvas: CanvasView<Box<dyn Client>>) -> Self {
        let theme = NodeTheme::by_name(DEFAULT_THEME).expect("a basic theme");
        canvas.set_metrics(metrics_for(&theme));
        WeaveWindow {
            canvas,
            area: Rc::new(Cell::new(Bounds::default())),
            status: None,
            last_outcome: None,
            catalog: None,
            renders: 0,
            theme,
            center_on_open: false,
            inputs: BTreeMap::new(),
            selects: BTreeMap::new(),
            subscriptions: Vec::new(),
        }
    }

    /// Draw in theme *name* (`dark`, `dark_neo`, ...; see
    /// [`theme::theme_names`]): the canvas and the kit chrome, which
    /// `lace-gpui` skins from the same Lace palette. `false` for a name
    /// that is not one of the sixteen.
    pub fn set_theme(&mut self, name: &str, cx: &mut gpui_kit::App) -> bool {
        let Some(theme) = NodeTheme::by_name(name) else { return false };
        lace_gpui::skin::apply_spec(&theme.chrome, cx);
        self.canvas.set_metrics(metrics_for(&theme));
        self.theme = theme;
        true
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

    /// A node's minimize button.
    pub fn toggle_minimized(&mut self, uid: &str, cx: &mut Context<Self>) {
        let Some(node) = self.canvas.graph.nodes.get(uid) else { return };
        let r = self.canvas.client.call("node.minimize", json!({"uid": uid, "minimized": !node.minimized}));
        self.report(r);
        let r = self.canvas.sync();
        self.report(r);
        cx.notify();
    }

    /// Open what *client* serves.
    pub fn open(client: Box<dyn Client>) -> Result<Self, weave_view::ViewError> {
        Ok(Self::new(CanvasView::open(client)?))
    }

    /// A window pixel as a point in the canvas area.
    fn local(&self, p: gpui_kit::Point<Pixels>) -> Point {
        let o = self.area.get().origin;
        Point::new(f64::from(f32::from(p.x - o.x)), f64::from(f32::from(p.y - o.y)))
    }

    /// The canvas area point a world point is drawn at, in window pixels.
    pub fn window_point(&self, world: Point) -> gpui_kit::Point<Pixels> {
        let s = self.canvas.viewport.to_screen(world);
        let o = self.area.get().origin;
        point(o.x + px(s.x as f32), o.y + px(s.y as f32))
    }

    /// The canvas area, in its own pixels.
    fn screen(&self) -> Rect {
        let b = self.area.get();
        Rect::new(0.0, 0.0, f64::from(f32::from(b.size.width)), f64::from(f32::from(b.size.height)))
    }

    fn report<T>(&mut self, r: Result<T, weave_view::ViewError>) -> Option<T> {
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

    /// Poll the server every *interval* (a live window).
    pub fn start_polling(&self, interval: Duration, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(interval).await;
            if this.update(cx, |w, cx| w.sync(cx)).is_err() {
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
        let next = match self.canvas.wire_style {
            WireStyle::Curve => WireStyle::Orthogonal,
            WireStyle::Orthogonal => WireStyle::Curve,
        };
        self.canvas.set_wire_style(next);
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

    /// Place *kind* from the open catalog, wired to the port it was opened
    /// from: one undo step.
    pub fn choose(&mut self, kind: &str, cx: &mut Context<Self>) {
        let Some(c) = self.catalog.take() else { return };
        let Some((_, their)) = c.kinds.iter().find(|(k, _)| k == kind).cloned() else { return };
        let r = self.canvas.place_connected(kind, c.at, (&c.node, &c.port, c.output), &their);
        self.report(r);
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
        let r = self.canvas.client.call("node.press", json!({"uid": uid, "name": name}));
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
    }

    /// The text input of (*uid*, *field*), made the first time it is shown
    /// and kept in step with the server while it is not being typed in.
    fn input_for(&mut self, uid: &str, f: &Field, place: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let key = f.name.clone().unwrap_or_default();
        let text = input_text(f);
        if let Some(state) = self.inputs.get(&(uid.to_string(), key.clone(), place)).cloned() {
            let focused = state.read(cx).focus_handle(cx).is_focused(window);
            if !focused && state.read(cx).value().as_ref() != text {
                state.update(cx, |s, cx| s.set_value(text, window, cx));
            }
            return state;
        }
        let state = cx.new(|cx| InputState::new(window, cx).default_value(text));
        let (u, k) = (uid.to_string(), key.clone());
        let sub = cx.subscribe_in(&state, window, move |this, state, ev: &InputEvent, _window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let text = state.read(cx).value().to_string();
                this.commit_input(&u, &k, &text, cx);
            }
        });
        self.subscriptions.push(sub);
        if place == "node" {
            // The node's spin box steps by the field's own step.
            let (u, f2) = (uid.to_string(), f.clone());
            let sub = cx.subscribe_in(&state, window, move |this, _state, ev: &NumberInputEvent, _window, cx| {
                let NumberInputEvent::Step(action) = ev;
                this.step_field(&u, &f2, *action, cx);
            });
            self.subscriptions.push(sub);
        }
        self.inputs.insert((uid.to_string(), key, place), state.clone());
        state
    }

    /// A spin box's step: the field's value one step up or down.
    fn step_field(&mut self, uid: &str, f: &Field, action: StepAction, cx: &mut Context<Self>) {
        let Some(name) = &f.name else { return };
        let Some(current) = self.canvas.form(uid).and_then(|form| form.get(name).cloned()) else { return };
        let sign = if action == StepAction::Increment { 1.0 } else { -1.0 };
        let v = current.value.as_f64().unwrap_or(0.0);
        let value = match current.widget {
            Widget::Int { step, .. } => json!((v + sign * step as f64) as i64),
            Widget::Float { step, .. } => json!(v + sign * step),
            _ => return,
        };
        self.edit_field(uid, &current, value, cx);
    }

    /// The dropdown of choice field (*uid*, *f*), made the first time it is
    /// shown and kept on the server's choice.
    fn select_for(&mut self, uid: &str, f: &Field, items: &[(String, Option<J>)], window: &mut Window, cx: &mut Context<Self>) -> Entity<SelectState<Vec<SharedString>>> {
        let key = (uid.to_string(), f.name.clone().unwrap_or_default());
        let titles: Vec<SharedString> = items.iter().map(|(t, _)| SharedString::from(t.clone())).collect();
        let current = f.value.as_i64().filter(|i| *i >= 0).map(|i| IndexPath::new(i as usize));
        if let Some((known, state)) = self.selects.get(&key).cloned() {
            if known == titles {
                if state.read(cx).selected_index(cx) != current {
                    state.update(cx, |s, cx| s.set_selected_index(current, window, cx));
                }
                return state;
            }
        }
        let state = cx.new(|cx| SelectState::new(titles.clone(), current, window, cx));
        let (u, fc, t2) = (uid.to_string(), f.clone(), titles.clone());
        let sub = cx.subscribe_in(&state, window, move |this, _s, ev: &SelectEvent<Vec<SharedString>>, _w, cx| {
            let SelectEvent::Confirm(Some(v)) = ev else { return };
            if let Some(i) = t2.iter().position(|t| t == v) {
                if fc.value.as_i64() != Some(i as i64) {
                    this.edit_field(&u, &fc, json!(i), cx);
                }
            }
        });
        self.subscriptions.push(sub);
        self.selects.insert(key, (titles, state.clone()));
        state
    }

    fn tool(&self, id: &str, label: &str, on: impl Fn(&mut Self, &mut Context<Self>) + 'static, cx: &mut Context<Self>) -> AnyElement {
        let handle = cx.entity().downgrade();
        div().debug_selector(sel(format!("tool:{id}"))).child(
            Button::new(SharedString::from(format!("tool:{id}"))).small().label(label.to_string()).on_click(
                move |_ev, _window, cx| {
                    let _ = handle.update(cx, |w, cx| on(w, cx));
                },
            ),
        )
        .into_any_element()
    }

    fn stepper(&self, id: String, label: &str, on: impl Fn(&mut Self, &mut Context<Self>) + 'static, cx: &mut Context<Self>) -> AnyElement {
        let handle = cx.entity().downgrade();
        div().debug_selector(sel(id.clone())).child(
            Button::new(SharedString::from(id)).xsmall().outline().label(label.to_string()).on_click(move |_, _, cx| {
                let _ = handle.update(cx, |w, cx| on(w, cx));
            }),
        )
        .into_any_element()
    }

    fn field_row(&mut self, uid: &str, f: &Field, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !f.visible {
            return None;
        }
        let key = f.name.clone().unwrap_or_else(|| f.kind.clone());
        let mut row = div().flex().gap_2().items_center().debug_selector(sel(format!("field:{key}")));
        if let Some(caption) = &f.caption {
            row = row.child(div().min_w(px(80.0)).child(SharedString::from(caption.clone())));
        }
        let uid_s = uid.to_string();
        let handle = cx.entity().downgrade();
        row = match &f.widget {
            Widget::Float { .. } | Widget::Int { .. } if f.name.is_some() => {
                let numeric_step = match &f.widget {
                    Widget::Float { step, .. } => *step,
                    Widget::Int { step, .. } => *step as f64,
                    _ => 1.0,
                };
                let is_int = matches!(f.widget, Widget::Int { .. });
                let v = f.value.as_f64().unwrap_or(0.0);
                let state = self.input_for(uid, f, "inspector", window, cx);
                let (a, b) = (f.clone(), f.clone());
                let (u1, u2) = (uid_s.clone(), uid_s.clone());
                let num = move |x: f64| if is_int { json!(x as i64) } else { json!(x) };
                row.child(self.stepper(format!("field:{key}:-"), "-", move |w, cx| w.edit_field(&u1, &a, num(v - numeric_step), cx), cx))
                    .child(div().w(px(90.0)).debug_selector(sel(format!("field:{key}:input"))).child(Input::new(&state).small()))
                    .child(self.stepper(format!("field:{key}:+"), "+", move |w, cx| w.edit_field(&u2, &b, num(v + numeric_step), cx), cx))
            }
            Widget::Text { .. } if f.name.is_some() => {
                let state = self.input_for(uid, f, "inspector", window, cx);
                row.child(div().flex_1().debug_selector(sel(format!("field:{key}:input"))).child(Input::new(&state).small()))
            }
            Widget::Bool { text } => {
                let on = f.value.as_bool().unwrap_or(false);
                let fc = f.clone();
                row.child(div().debug_selector(sel(format!("field:{key}:toggle"))).child(
                    Checkbox::new(SharedString::from(format!("field:{key}:toggle")))
                        .label(text.clone())
                        .checked(on)
                        .on_click(move |checked, _, cx| {
                            let (fc, u, v) = (fc.clone(), uid_s.clone(), *checked);
                            let _ = handle.update(cx, |w, cx| w.edit_field(&u, &fc, json!(v), cx));
                        }),
                ))
            }
            Widget::Choice { items } => {
                let current = f.value.as_i64().filter(|i| *i >= 0).map(|i| i as usize);
                let mut wrap = div().flex().flex_wrap().gap_2();
                for (i, (text, _)) in items.iter().enumerate() {
                    let (fc, u, h) = (f.clone(), uid_s.clone(), handle.clone());
                    wrap = wrap.child(div().debug_selector(sel(format!("field:{key}:{i}"))).child(
                        Radio::new(SharedString::from(format!("field:{key}:{i}")))
                            .label(text.clone())
                            .checked(current == Some(i))
                            .on_click(move |_, _, cx| {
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
                row.child(div().debug_selector(sel(format!("field:{key}:press"))).child(
                    Button::new(SharedString::from(format!("field:{key}:press")))
                        .small()
                        .label(label)
                        .disabled(!f.enabled)
                        .on_click(move |_, _, cx| {
                            let (u, n) = (uid_s.clone(), name.clone());
                            let _ = handle.update(cx, |w, cx| w.press(&u, &n, cx));
                        }),
                ))
            }
            Widget::Progress => {
                let pct = (f.value.as_f64().unwrap_or(0.0) / weave_view::form::PROGRESS_STEPS as f64 * 100.0) as f32;
                row.child(div().w(px(160.0)).child(Progress::new(SharedString::from(format!("field:{key}:progress"))).value(pct)))
                    .child(SharedString::from(format!("{pct:.0}%")))
            }
            Widget::Text { .. } | Widget::Display { .. } | Widget::Float { .. } | Widget::Int { .. } => {
                row.child(SharedString::from(input_text(f)))
            }
            Widget::Heading { text } => row.child(div().font_weight(gpui_kit::FontWeight::BOLD).child(SharedString::from(text.clone()))),
            Widget::Separator => row.h(px(1.0)).w_full().bg(cx.theme().border),
            Widget::Dynamic => row.child("(dynamic controls)"),
            Widget::Opaque { class } => row.child(SharedString::from(format!("({class})"))),
        };
        Some(row.into_any_element())
    }

    fn inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut panel = div()
            .w(px(INSPECTOR))
            .h_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .border_l_1()
            .border_color(cx.theme().border)
            .debug_selector(sel("inspector".into()));
        let selected: Vec<String> = self.canvas.selection.iter().cloned().collect();
        match selected.as_slice() {
            [uid] => {
                let uid = uid.clone();
                if let Some(node) = self.canvas.graph.nodes.get(&uid) {
                    panel = panel.child(div().font_weight(gpui_kit::FontWeight::BOLD).child(SharedString::from(node.title.clone())));
                    if let Some(e) = &node.error {
                        panel = panel.child(div().text_color(cx.theme().danger).child(SharedString::from(e.clone())));
                    }
                }
                let form: Option<Form> = self.canvas.form(&uid);
                for f in form.map(|f| f.fields).unwrap_or_default() {
                    if let Some(row) = self.field_row(&uid, &f, window, cx) {
                        panel = panel.child(row);
                    }
                }
            }
            [] => panel = panel.child("Nothing selected"),
            many => panel = panel.child(SharedString::from(format!("{} nodes selected", many.len()))),
        }
        // Inputs of nodes no longer shown are dropped.
        let shown: Vec<String> = selected;
        self.inputs.retain(|(u, _, place), _| *place != "inspector" || shown.contains(u));
        panel.into_any_element()
    }

    /// One field of a node's form, drawn in the node's body the way the Qt
    /// node lays out its widgets: a caption and the kit widget, a row each.
    fn node_field(&mut self, uid: &str, f: &Field, z: f32, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !f.visible {
            return None;
        }
        // A field that backs an input greys out while a wire feeds it.
        let wired = self.canvas.graph.nodes.get(uid).is_some_and(|n| {
            n.inputs.iter().any(|p| p.connected && f.name.as_deref() == Some(p.name.as_str()))
                && n.params.iter().any(|p| p.backs_input && f.name.as_deref() == Some(p.name.as_str()))
        });
        let mut f = f.clone();
        f.enabled &= !wired;
        let f = &f;
        let t = self.theme.clone();
        let key = f.name.clone().unwrap_or_else(|| f.kind.clone());
        let id = format!("node-field:{uid}:{key}");
        let row_h = px((FIELD_ROW as f32) * z);
        let row = div()
            .flex()
            .items_center()
            .gap(px(6.0 * z))
            .h(row_h)
            .w_full()
            .text_size(px(12.0 * z))
            .text_color(hsla(t.body_text))
            .debug_selector(sel(id.clone()));
        let caption = |row: gpui_kit::Div, f: &Field| match &f.caption {
            Some(c) if !c.is_empty() => {
                let c = if c.ends_with(':') { c.clone() } else { format!("{c}:") };
                row.child(div().flex_none().child(SharedString::from(c)))
            }
            _ => row,
        };
        let uid_s = uid.to_string();
        let handle = cx.entity().downgrade();
        let el = match &f.widget {
            Widget::Separator => div()
                .h(px((SEPARATOR_ROW as f32) * z))
                .w_full()
                .flex()
                .items_center()
                .child(div().h(px(1.0)).w_full().bg(hsla(mix_rgb(t.body_bg, t.body_text, 0.12, 255))))
                .into_any_element(),
            Widget::Float { .. } | Widget::Int { .. } if f.name.is_some() && f.enabled => {
                let state = self.input_for(uid, f, "node", window, cx);
                caption(row, f)
                    .child(div().flex_1().debug_selector(sel(format!("{id}:input"))).child(NumberInput::new(&state).small()))
                    .into_any_element()
            }
            Widget::Text { .. } if f.name.is_some() && f.enabled => {
                let state = self.input_for(uid, f, "node", window, cx);
                caption(row, f)
                    .child(div().flex_1().debug_selector(sel(format!("{id}:input"))).child(Input::new(&state).small()))
                    .into_any_element()
            }
            Widget::Choice { items } => {
                let state = self.select_for(uid, f, items, window, cx);
                caption(row, f)
                    .child(div().flex_1().debug_selector(sel(format!("{id}:select"))).child(Select::new(&state).small()))
                    .into_any_element()
            }
            Widget::Bool { text } => {
                let on = f.value.as_bool().unwrap_or(false);
                let fc = f.clone();
                caption(row, f)
                    .child(div().debug_selector(sel(format!("{id}:toggle"))).child(
                        Checkbox::new(SharedString::from(format!("{id}:toggle"))).label(text.clone()).checked(on).on_click(
                            move |checked, _, cx| {
                                let (fc, u, v) = (fc.clone(), uid_s.clone(), *checked);
                                let _ = handle.update(cx, |w, cx| w.edit_field(&u, &fc, json!(v), cx));
                            },
                        ),
                    ))
                    .into_any_element()
            }
            Widget::Action { .. } => {
                let name = key.clone();
                row.child(
                    div().flex_1().debug_selector(sel(format!("{id}:press"))).child(
                        Button::new(SharedString::from(format!("{id}:press")))
                            .small()
                            .w_full()
                            .label(f.caption_text())
                            .disabled(!f.enabled)
                            .on_click(move |_, _, cx| {
                                let (u, n) = (uid_s.clone(), name.clone());
                                let _ = handle.update(cx, |w, cx| w.press(&u, &n, cx));
                            }),
                    ),
                )
                .into_any_element()
            }
            Widget::Progress => {
                let pct = (f.value.as_f64().unwrap_or(0.0) / weave_view::form::PROGRESS_STEPS as f64 * 100.0) as f32;
                row.child(div().flex_1().child(Progress::new(SharedString::from(format!("{id}:progress"))).value(pct)))
                    .into_any_element()
            }
            Widget::Heading { text } => {
                row.font_weight(FontWeight::BOLD).child(SharedString::from(text.clone())).into_any_element()
            }
            // Read-only values (a disabled spin box, a display): muted text.
            Widget::Text { .. } | Widget::Display { .. } | Widget::Float { .. } | Widget::Int { .. } => {
                let text = match &f.caption {
                    Some(c) if !c.is_empty() => format!("{} {}", if c.ends_with(':') { c.clone() } else { format!("{c}:") }, input_text(f)),
                    _ => input_text(f),
                };
                row.text_color(hsla(mix_rgb(t.body_text, t.body_bg, 0.55, 255)))
                    .child(SharedString::from(text))
                    .into_any_element()
            }
            Widget::Dynamic => row.child("(dynamic controls)").into_any_element(),
            Widget::Opaque { class } => row.child(SharedString::from(format!("({class})"))).into_any_element(),
        };
        Some(el)
    }

    /// A port as the Qt canvas paints it: a half circle on the node's edge
    /// while it is free, a full one (or split with the feeding type's
    /// colour) once wired, and an inner dot from the node's outline.
    fn port_element(&self, spot: &weave_view::geometry::PortSpot, r: &Rect, outline: Rgba, wiring: bool, reachable: bool) -> AnyElement {
        let t = &self.theme;
        let vp = self.canvas.viewport;
        let z = vp.zoom as f32;
        let node = self.canvas.graph.nodes.get(&spot.node);
        let port = node.and_then(|n| {
            let side = if spot.output { &n.outputs } else { &n.inputs };
            side.iter().find(|p| p.name == spot.name)
        });
        let datatype = port.map(|p| p.datatype.as_str()).unwrap_or("any");
        let own = t.port_color(datatype);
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
        let d = rad * 2.0;
        let inner = if connected { highlight(highlight(outline, 50, 0), 50, 0) } else { highlight(outline, 50, 0) };
        let half = |left: bool, c: Rgba| {
            let h = div().absolute().top_0().w(px(rad)).h(px(d)).bg(hsla(c));
            if left {
                h.left_0().rounded_tl(px(rad)).rounded_bl(px(rad))
            } else {
                h.right_0().rounded_tr(px(rad)).rounded_br(px(rad))
            }
        };
        let mut el = div()
            .absolute()
            .left(px((s.x - r.x) as f32 - rad))
            .top(px((s.y - r.y) as f32 - rad))
            .w(px(d))
            .h(px(d))
            .opacity(if wiring && !reachable { 0.33 } else { 1.0 })
            .debug_selector(sel(format!("port:{}:{}:{}", spot.node, if spot.output { "out" } else { "in" }, spot.name)));
        el = match (connected, feeding) {
            // Free: the half inside the node (an output's left, an input's right).
            (false, _) => el.child(half(spot.output, own)),
            (true, Some(other)) => el.child(half(false, own)).child(half(true, t.port_color(&other))),
            (true, None) => el.child(div().absolute().size_full().rounded_full().bg(hsla(own))),
        };
        el = el.child(
            div()
                .absolute()
                .left(px(rad - inner_r))
                .top(px(rad - inner_r))
                .w(px(inner_r * 2.0))
                .h(px(inner_r * 2.0))
                .rounded_full()
                .bg(hsla(inner)),
        );
        if wiring && reachable {
            el = el.child(div().absolute().size_full().rounded_full().border_2().border_color(hsla(t.sel_border)));
        }
        el.into_any_element()
    }

    fn nodes(&mut self, visible: &[usize], window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let vp = self.canvas.viewport;
        let m = self.canvas.metrics;
        let z = vp.zoom as f32;
        let t = self.theme.clone();
        let g = t.geometry;
        let targets = self.canvas.wire_targets();
        let wiring = matches!(self.canvas.gesture, weave_view::Gesture::Wire { .. });
        let mut out = Vec::new();
        let mut shown_fields: Vec<(String, String)> = Vec::new();
        for &i in visible {
            let b = self.canvas.layout.boxes[i].clone();
            let Some(node) = self.canvas.graph.nodes.get(&b.uid).cloned() else { continue };
            let r = vp.rect_to_screen(b.rect);
            let (w, h) = (r.w as f32, r.h as f32);
            let selected = self.canvas.selection.contains(&b.uid);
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
            let radius = px(g.radius as f32 * z);
            let bw = px((g.border_width as f32 * z).max(1.0));
            let header_h = (m.header as f32 * z).min(h);
            let uid = b.uid.clone();

            let mut el = div()
                .absolute()
                .left(px(r.x as f32))
                .top(px(r.y as f32))
                .w(px(w))
                .h(px(h))
                .debug_selector(sel(format!("node:{uid}")));
            if selected {
                // The selection frame, off the body by its offset, and its glow
                // in the header's colour.
                let off = (g.sel_border_offset + g.sel_border_width) as f32 * z;
                el = el.child(
                    div()
                        .absolute()
                        .left(px(-off))
                        .top(px(-off))
                        .w(px(w + 2.0 * off))
                        .h(px(h + 2.0 * off))
                        .rounded(px((g.radius + g.sel_border_offset) as f32 * z))
                        .border(px((g.sel_border_width as f32 * z).max(1.0)))
                        .border_color(hsla(t.sel_border))
                        .shadow(vec![BoxShadow {
                            color: hsla(with_alpha(header_base, 90)),
                            offset: point(px(0.0), px(0.0)),
                            blur_radius: px(g.sel_glow_width as f32 * z),
                            spread_radius: px(1.0),
                            inset: false,
                        }]),
                );
            }
            // The body, with its drop shadow (`shadow_offset` at 60 degrees).
            let (sx, sy) = (g.shadow_offset * 60f64.to_radians().cos(), g.shadow_offset * 60f64.to_radians().sin());
            el = el.child(
                div()
                    .absolute()
                    .size_full()
                    .rounded(radius)
                    .bg(hsla(body))
                    .border(bw)
                    .border_color(hsla(outline))
                    .shadow(vec![BoxShadow {
                        color: hsla([0, 0, 0, 90]),
                        offset: point(px(sx as f32 * z), px(sy as f32 * z)),
                        blur_radius: px(g.shadow_blur_radius as f32 * z),
                        spread_radius: px(0.0),
                        inset: false,
                    }]),
            );
            // The header: a left-to-right gradient, the outline around its top,
            // a lighter line under it; title, state slider, minimize button.
            let state_i = STATES.iter().position(|(s, _)| *s == node.state).unwrap_or(0);
            let knob = px(10.0 * z);
            let track_w = px(23.0 * z);
            let (u1, u2) = (uid.clone(), uid.clone());
            let slider = div()
                .id(SharedString::from(format!("state:{uid}")))
                .debug_selector(sel(format!("state:{uid}")))
                .flex_none()
                .w(track_w)
                .h(px(12.0 * z))
                .rounded_full()
                .bg(hsla(mix_rgb(header, [12, 13, 15, 255], 0.86, 255)))
                .relative()
                .child(
                    div()
                        .absolute()
                        .top(px(1.0 * z))
                        .left(px(1.0 * z + (23.0 - 12.0) * z * (state_i as f32 / 2.0)))
                        .w(knob)
                        .h(knob)
                        .rounded_full()
                        .bg(hsla(STATES[state_i].1)),
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |w, _, _, cx| w.cycle_state(&u1, cx)));
            let minimize = div()
                .id(SharedString::from(format!("minimize:{uid}")))
                .debug_selector(sel(format!("minimize:{uid}")))
                .flex_none()
                .w(px(12.0 * z))
                .h(px(12.0 * z))
                .rounded_full()
                .bg(hsla(t.minimize_normal))
                .hover(|s| s.bg(hsla(t.minimize_hover)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |w, _, _, cx| w.toggle_minimized(&u2, cx)));
            let line = highlight(header, t.header_bottom_line_shift, t.header_bottom_line_shift);
            let mut head = div()
                .absolute()
                .top_0()
                .left_0()
                .w(px(w))
                .h(px(header_h))
                .rounded_tl(radius)
                .rounded_tr(radius)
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
                .pr(px(10.0 * z))
                .text_size(px(13.0 * z))
                .text_color(hsla(title))
                .debug_selector(sel(format!("header:{uid}")))
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .when(selected, |d| d.font_weight(FontWeight::BOLD))
                        .when(!selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .child(SharedString::from(node.title.clone())),
                )
                .when(self.canvas.kinds.get(&node.kind).is_some_and(weave_view::unreviewed), |h| {
                    h.child(
                        div()
                            .debug_selector(sel(format!("unreviewed:{uid}")))
                            .text_size(px(10.0 * z))
                            .text_color(hsla([235, 203, 139, 255]))
                            .child(SharedString::from("unreviewed")),
                    )
                })
                .when(node.busy, |h| h.child(div().text_size(px(10.0 * z)).opacity(0.75).child(SharedString::from("busy"))))
                .child(slider)
                .child(minimize);
            if node.minimized {
                head = head.rounded(radius).border_b(bw);
            } else {
                head = head.child(
                    div()
                        .absolute()
                        .left(bw)
                        .right(bw)
                        .bottom(px(0.0))
                        .h(px((g.header_bottom_line_width as f32 * z).max(1.0)))
                        .bg(hsla(line)),
                );
            }
            el = el.child(head);
            if !node.minimized {
                // Port labels: "name (Type)", bold and lighter once wired.
                for spot in &b.ports {
                    let side = if spot.output { &node.outputs } else { &node.inputs };
                    let Some(p) = side.iter().find(|p| p.name == spot.name) else { continue };
                    let s = vp.to_screen(spot.at);
                    let color = if p.connected {
                        highlight(t.port_label, t.port_label_connected_shift, 0)
                    } else {
                        t.port_label
                    };
                    let row = (m.port_row as f32) * z;
                    let mut label = div()
                        .absolute()
                        .top(px((s.y - r.y) as f32 - row / 2.0))
                        .h(px(row))
                        .flex()
                        .items_center()
                        .text_size(px(12.0 * z))
                        .text_color(hsla(color))
                        .whitespace_nowrap()
                        .when(p.connected, |d| d.font_weight(FontWeight::BOLD))
                        .child(SharedString::from(port_label(&p.name, &p.datatype)));
                    label = if spot.output {
                        label.right(px(LABEL_INSET as f32 * z)).justify_end()
                    } else {
                        label.left(px(LABEL_INSET as f32 * z))
                    };
                    el = el.child(label);
                }
                // The form, in the body under the ports.
                if vp.zoom >= FORM_MIN_ZOOM {
                    let rows = node.inputs.len().max(node.outputs.len()) as f64;
                    let top = (m.header + m.body_padding + rows * m.port_row + FORM_TOP) as f32 * z;
                    let fields = self.canvas.form(&uid).map(|f| f.fields).unwrap_or_default();
                    let mut form = div()
                        .absolute()
                        .top(px(top))
                        .left(px(FORM_INSET as f32 * z))
                        .right(px(FORM_INSET as f32 * z))
                        .flex()
                        .flex_col()
                        .debug_selector(sel(format!("form:{uid}")))
                        // Its clicks are the widgets', not the canvas's.
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                    let mut any = false;
                    for f in &fields {
                        if let Some(row) = self.node_field(&uid, f, z, window, cx) {
                            form = form.child(row);
                            any = true;
                            shown_fields.push((uid.clone(), f.name.clone().unwrap_or_default()));
                        }
                    }
                    if any {
                        el = el.child(form);
                    }
                }
                // The resize grip, concentric with the body's corner.
                let rr = g.resize_handle_radius as f32 * z;
                let inset = (-g.resize_handle_offset / std::f64::consts::SQRT_2) as f32 * z;
                let side = rr + g.resize_handle_extend as f32 * z;
                let grip = mix_rgb(t.grip, outline, 0.25, 255);
                el = el.child(
                    div()
                        .absolute()
                        .right(px(inset.min(w / 2.0)))
                        .bottom(px(inset.min(h / 2.0)))
                        .w(px(side))
                        .h(px(side))
                        .border_r(px((g.resize_handle_width as f32 * z).max(1.0)))
                        .border_b(px((g.resize_handle_width as f32 * z).max(1.0)))
                        .border_color(hsla(grip))
                        .rounded_br(px(rr)),
                );
            }
            for spot in &b.ports {
                let reachable = targets.contains(&(spot.node.clone(), spot.name.clone(), spot.output));
                el = el.child(self.port_element(spot, &r, outline, wiring, reachable));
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
            }
            out.push(el.into_any_element());
        }
        // Widgets of fields no longer drawn in a node are dropped.
        self.inputs.retain(|(u, k, place), _| *place != "node" || shown_fields.contains(&(u.clone(), k.clone())));
        self.selects.retain(|key, _| shown_fields.contains(key));
        out
    }

    fn catalog_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.catalog.as_ref()?;
        let s = self.canvas.viewport.to_screen(c.at);
        let mut list = div()
            .absolute()
            .left(px(s.x as f32))
            .top(px(s.y as f32))
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .debug_selector(sel("catalog".into()))
            // Its own clicks are not the canvas's (which would close it).
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(SharedString::from(if c.kinds.is_empty() { "Nothing takes this wire" } else { "Add and connect" }));
        for (kind, port) in &c.kinds {
            let label = weave_view::kind_label(kind, self.canvas.kinds.get(kind));
            let k = kind.clone();
            let handle = cx.entity().downgrade();
            list = list.child(div().debug_selector(sel(format!("catalog:{kind}"))).child(
                Button::new(SharedString::from(format!("catalog:{kind}")))
                    .ghost()
                    .small()
                    .label(format!("{label} ({port})"))
                    .on_click(move |_, _, cx| {
                        let k = k.clone();
                        let _ = handle.update(cx, |w, cx| w.choose(&k, cx));
                    }),
            ));
        }
        Some(list.into_any_element())
    }
}

impl Render for WeaveWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        if self.center_on_open {
            let screen = self.screen();
            if screen.w > 0.0 && screen.h > 0.0 {
                if let Some(b) = self.canvas.layout.bounds() {
                    let zoom = self.canvas.viewport.zoom;
                    self.canvas.viewport.pan =
                        Point::new(screen.w / 2.0 - (b.x + b.w / 2.0) * zoom, screen.h / 2.0 - (b.y + b.h / 2.0) * zoom);
                }
                self.center_on_open = false;
            } else {
                // The canvas is laid out on this frame: centre on the next.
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
        for &i in &shown.wires {
            let w = &self.canvas.layout.wires[i];
            let line = w.polyline(32);
            let color = if w.dangling {
                [255, 70, 70, 255]
            } else {
                let datatype = self
                    .canvas
                    .graph
                    .nodes
                    .get(&w.wire.src)
                    .and_then(|n| n.outputs.iter().find(|p| p.name == w.wire.output))
                    .map(|p| p.datatype.clone())
                    .unwrap_or_default();
                th.port_color(&datatype)
            };
            let width = g.trace_width as f32 * z;
            strokes.push(Stroke { line: line.clone(), color: th.trace_shadow, width, offset: (1.5 * z, 2.5 * z) });
            strokes.push(Stroke {
                line: line.clone(),
                color: th.trace_outline,
                width: width + 2.0 * g.trace_outline_width as f32 * z,
                offset: (0.0, 0.0),
            });
            strokes.push(Stroke { line, color, width, offset: (0.0, 0.0) });
        }
        if let Some(p) = self.canvas.pending_wire() {
            let c = weave_view::geometry::WireCurve {
                wire: weave_view::graph::WireView {
                    src: String::new(),
                    output: String::new(),
                    dst: String::new(),
                    input: String::new(),
                },
                points: p,
                route: Vec::new(),
                dangling: false,
            };
            strokes.push(Stroke { line: c.polyline(32), color: th.drag_color, width: g.drag_width as f32 * z, offset: (0.0, 0.0) });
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
        // The dot grid: a dot every GRID world units, skipped when dense.
        let mut dots: Vec<Point> = Vec::new();
        if GRID * vp.zoom >= 8.0 {
            let (x0, y0) = ((world_view.x / GRID).floor() * GRID, (world_view.y / GRID).floor() * GRID);
            let mut x = x0;
            while x <= world_view.x + world_view.w {
                let mut y = y0;
                while y <= world_view.y + world_view.h {
                    dots.push(Point::new(x, y));
                    y += GRID;
                }
                x += GRID;
            }
        }
        let (grid_color, group_color) = (hsla(th.grid_color), hsla(with_alpha(th.sel_border, 170)));
        let dot = (2.5 * z).clamp(1.0, 4.0);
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
                for p in &dots {
                    let c = at(*p);
                    window.paint_quad(
                        fill(Bounds::new(point(c.x - px(dot / 2.0), c.y - px(dot / 2.0)), size(px(dot), px(dot))), grid_color)
                            .corner_radii(px(dot / 2.0)),
                    );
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
                for s in strokes {
                    let mut b = PathBuilder::stroke(px(s.width.max(0.5)));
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

        let style = match self.canvas.wire_style {
            WireStyle::Curve => "Wires: curves",
            WireStyle::Orthogonal => "Wires: routed",
        };
        let toolbar = div()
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
            .child(self.tool("undo", "Undo", |w, cx| w.undo(cx), cx))
            .child(self.tool("redo", "Redo", |w, cx| w.redo(cx), cx))
            .child(self.tool("evaluate", "Evaluate", |w, cx| w.evaluate(cx), cx))
            .child(self.tool("fit", "Fit", |w, cx| w.fit(cx), cx))
            .child(self.tool("arrange", "Arrange", |w, cx| w.arrange(cx), cx))
            .child(self.tool("wires", style, |w, cx| w.toggle_wires(cx), cx))
            .child(self.tool("copy", "Copy", |w, cx| w.copy(cx), cx))
            .child(self.tool("paste", "Paste", |w, cx| w.paste(cx), cx))
            .child(self.tool("delete", "Delete", |w, cx| w.delete(cx), cx))
            .child(self.tool("theme", &format!("Theme: {}", self.theme.lace), |w, cx| w.next_palette(cx), cx))
            .child(self.tool("geometry", if self.theme.neo { "Neo" } else { "Basic" }, |w, cx| w.toggle_geometry(cx), cx))
            .child(SharedString::from(format!(
                "rev {}{}",
                self.canvas.graph.revision,
                if self.canvas.graph.dirty { " *" } else { "" }
            )))
            .children(self.status.clone().map(|s| {
                div().text_color(cx.theme().danger).debug_selector(sel("status".into())).child(SharedString::from(s))
            }));

        let nodes = self.nodes(&shown.boxes, window, cx);
        let catalog = self.catalog_overlay(cx);
        let surface = div()
            .id("canvas")
            .debug_selector(sel("canvas".into()))
            .relative()
            .flex_1()
            .h_full()
            .overflow_hidden()
            .bg(hsla(th.canvas_bg))
            .child(painter)
            .children(nodes)
            .children(catalog)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                    let p = this.local(ev.position);
                    if this.catalog.is_some() {
                        // A click outside the catalog closes it (its own
                        // buttons handle their clicks first).
                        this.catalog = None;
                    }
                    this.canvas.pointer_down(p, PointerButton::Left, mods(&ev.modifiers));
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
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                if !matches!(this.canvas.gesture, weave_view::Gesture::Idle) {
                    let p = this.local(ev.position);
                    this.canvas.pointer_move(p);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, _w, cx| {
                    let p = this.local(ev.position);
                    let outcome = this.canvas.pointer_up(p);
                    match &outcome {
                        Outcome::Refused(e) => this.status = Some(e.to_string()),
                        Outcome::Dropped { node, port, output, at } => {
                            let kinds = this.canvas.kinds_for(node, port, *output);
                            this.catalog = Some(Catalog { node: node.clone(), port: port.clone(), output: *output, at: *at, kinds });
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
                let d = ev.delta.pixel_delta(px(16.0));
                let steps = -f64::from(f32::from(d.y)) / 16.0;
                let p = this.local(ev.position);
                this.canvas.scroll(p, steps);
                cx.notify();
            }));

        let inspector = self.inspector(window, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(div().flex_1().w_full().flex().child(surface).child(inspector))
    }
}
