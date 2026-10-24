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
//! * the canvas, painted in layers: background grid, groups, wires, nodes
//!   (header, ports, state badge), overlays (the wire being drawn, the
//!   rubber band, snap guides, the catalog). Only what is on screen is
//!   painted; while a wire is drawn, the ports it cannot reach are dimmed;
//! * the inspector: the selected node's [`Form`] as GPUI Kit widgets --
//!   inputs with steppers for numbers and text, checkboxes, radio buttons,
//!   buttons, progress bars, readouts -- each edit one `param.set`;
//! * the toolbar (kit buttons): undo, redo, evaluate, fit, arrange, wire
//!   style, copy, paste, delete.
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
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::radio::Radio;
use gpui_kit::{
    canvas, div, point, prelude::*, px, rgb, AnyElement, Bounds, Context, Entity, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, ScrollWheelEvent, SharedString, Subscription, Window, Focusable as _,
};
use serde_json::{json, Value as J};
pub use weave_view;
use weave_view::{
    form::{Field, Widget},
    Button as PointerButton, CanvasView, Client, Form, Modifiers, Outcome, Point, Rect, WireStyle,
};

/// The toolbar's height, in pixels.
pub const TOOLBAR: f32 = 36.0;
/// The inspector's width, in pixels.
pub const INSPECTOR: f32 = 300.0;
/// Painted beyond the canvas's edge, so a node half off screen is whole.
pub const CULL_MARGIN: f64 = 120.0;
/// The background grid's pitch (world units).
pub const GRID: f64 = 40.0;

const HEADER_COLORS: [u32; 8] =
    [0x3b4252, 0x5e81ac, 0xa3be8c, 0xebcb8b, 0xd08770, 0xbf616a, 0xb48ead, 0x88c0d0];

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
    /// The inspector's text inputs, per (node, field).
    inputs: BTreeMap<(String, String), Entity<InputState>>,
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
    pub fn new(canvas: CanvasView<Box<dyn Client>>) -> Self {
        WeaveWindow {
            canvas,
            area: Rc::new(Cell::new(Bounds::default())),
            status: None,
            last_outcome: None,
            catalog: None,
            renders: 0,
            inputs: BTreeMap::new(),
            subscriptions: Vec::new(),
        }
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
    fn input_for(&mut self, uid: &str, f: &Field, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let key = f.name.clone().unwrap_or_default();
        let text = input_text(f);
        if let Some(state) = self.inputs.get(&(uid.to_string(), key.clone())).cloned() {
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
        self.inputs.insert((uid.to_string(), key), state.clone());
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
                let state = self.input_for(uid, f, window, cx);
                let (a, b) = (f.clone(), f.clone());
                let (u1, u2) = (uid_s.clone(), uid_s.clone());
                let num = move |x: f64| if is_int { json!(x as i64) } else { json!(x) };
                row.child(self.stepper(format!("field:{key}:-"), "-", move |w, cx| w.edit_field(&u1, &a, num(v - numeric_step), cx), cx))
                    .child(div().w(px(90.0)).debug_selector(sel(format!("field:{key}:input"))).child(Input::new(&state).small()))
                    .child(self.stepper(format!("field:{key}:+"), "+", move |w, cx| w.edit_field(&u2, &b, num(v + numeric_step), cx), cx))
            }
            Widget::Text { .. } if f.name.is_some() => {
                let state = self.input_for(uid, f, window, cx);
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
            Widget::Separator => row.h(px(1.0)).w_full().bg(rgb(0x4c566a)),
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
            .bg(rgb(0x2e3440))
            .text_color(rgb(0xd8dee9))
            .debug_selector(sel("inspector".into()));
        let selected: Vec<String> = self.canvas.selection.iter().cloned().collect();
        match selected.as_slice() {
            [uid] => {
                let uid = uid.clone();
                if let Some(node) = self.canvas.graph.nodes.get(&uid) {
                    panel = panel.child(div().font_weight(gpui_kit::FontWeight::BOLD).child(SharedString::from(node.title.clone())));
                    if let Some(e) = &node.error {
                        panel = panel.child(div().text_color(rgb(0xbf616a)).child(SharedString::from(e.clone())));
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
        self.inputs.retain(|(u, _), _| shown.contains(u));
        panel.into_any_element()
    }

    fn nodes(&self, visible: &[usize]) -> Vec<AnyElement> {
        let vp = self.canvas.viewport;
        let m = self.canvas.metrics;
        let targets = self.canvas.wire_targets();
        let wiring = matches!(self.canvas.gesture, weave_view::Gesture::Wire { .. });
        let mut out = Vec::new();
        for &i in visible {
            let b = &self.canvas.layout.boxes[i];
            let Some(node) = self.canvas.graph.nodes.get(&b.uid) else { continue };
            let r = vp.rect_to_screen(b.rect);
            let selected = self.canvas.selection.contains(&b.uid);
            let color = HEADER_COLORS[node.color.unwrap_or(0).rem_euclid(HEADER_COLORS.len() as i64) as usize];
            let mut el = div()
                .absolute()
                .left(px(r.x as f32))
                .top(px(r.y as f32))
                .w(px(r.w as f32))
                .h(px(r.h as f32))
                .rounded_md()
                .border_1()
                .border_color(if selected { rgb(0xebcb8b) } else { rgb(0x4c566a) })
                .bg(rgb(0x3b4252))
                .debug_selector(sel(format!("node:{}", b.uid)))
                .child(
                    div()
                        .h(px((m.header * vp.zoom) as f32))
                        .bg(rgb(color))
                        .px_2()
                        .text_color(rgb(0xeceff4))
                        .debug_selector(sel(format!("header:{}", b.uid)))
                        .flex()
                        .justify_between()
                        .child(SharedString::from(node.title.clone()))
                        .when(self.canvas.kinds.get(&node.kind).is_some_and(weave_view::unreviewed), |h| {
                            h.child(
                                div()
                                    .debug_selector(sel(format!("unreviewed:{}", b.uid)))
                                    .text_color(rgb(0xebcb8b))
                                    .child(SharedString::from("unreviewed")),
                            )
                        }),
                );
            for spot in &b.ports {
                let s = vp.to_screen(spot.at);
                let d = (m.port_radius * 2.0 * vp.zoom).max(6.0) as f32;
                let reachable = targets.contains(&(spot.node.clone(), spot.name.clone(), spot.output));
                let base = if spot.output { 0xa3be8c } else { 0x88c0d0 };
                el = el.child(
                    div()
                        .absolute()
                        .left(px((s.x - r.x) as f32 - d / 2.0))
                        .top(px((s.y - r.y) as f32 - d / 2.0))
                        .w(px(d))
                        .h(px(d))
                        .rounded_full()
                        .bg(rgb(base))
                        .opacity(if wiring && !reachable { 0.25 } else { 1.0 })
                        .when(wiring && reachable, |e| e.border_2().border_color(rgb(0xebcb8b)))
                        .debug_selector(sel(format!(
                            "port:{}:{}:{}",
                            b.uid,
                            if spot.output { "out" } else { "in" },
                            spot.name
                        ))),
                );
            }
            if node.busy || node.state != "NORMAL" || node.dirty {
                let tag = if node.busy {
                    "busy".to_string()
                } else if node.state != "NORMAL" {
                    node.state.to_lowercase()
                } else {
                    "dirty".into()
                };
                el = el.child(div().absolute().right(px(4.0)).top(px(4.0)).text_xs().child(SharedString::from(tag)));
            }
            out.push(el.into_any_element());
        }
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
            .border_color(rgb(0x4c566a))
            .bg(rgb(0x2e3440))
            .text_color(rgb(0xd8dee9))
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
        let vp = self.canvas.viewport;
        let area = self.area.clone();
        let shown = self.canvas.visible(self.screen(), CULL_MARGIN);
        // What the paint step strokes, layer by layer.
        let world_view = vp.rect_to_world(self.screen());
        let groups: Vec<Rect> = shown.groups.iter().map(|&i| vp.rect_to_screen(self.canvas.layout.groups[i].1)).collect();
        // Wires; one whose port has gone is drawn in red to its node's edge.
        let mut strokes: Vec<(Vec<Point>, u32, f32)> = shown
            .wires
            .iter()
            .map(|&i| {
                let w = &self.canvas.layout.wires[i];
                (w.polyline(32), if w.dangling { 0xbf616a } else { 0x88c0d0 }, 2.0)
            })
            .collect();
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
            strokes.push((c.polyline(32), 0xebcb8b, 2.0));
        }
        if let Some(b) = self.canvas.band() {
            let corners = vec![
                Point::new(b.x, b.y),
                Point::new(b.x + b.w, b.y),
                Point::new(b.x + b.w, b.y + b.h),
                Point::new(b.x, b.y + b.h),
                Point::new(b.x, b.y),
            ];
            strokes.push((corners, 0xebcb8b, 1.0));
        }
        for g in &self.canvas.guides {
            let line = if g.vertical {
                vec![Point::new(g.at, world_view.y), Point::new(g.at, world_view.y + world_view.h)]
            } else {
                vec![Point::new(world_view.x, g.at), Point::new(world_view.x + world_view.w, g.at)]
            };
            strokes.push((line, 0xd08770, 1.0));
        }
        // The grid: lines every GRID world units, faint, skipped when dense.
        let mut grid: Vec<(Point, Point)> = Vec::new();
        if GRID * vp.zoom >= 12.0 {
            let (x0, y0) = ((world_view.x / GRID).floor() * GRID, (world_view.y / GRID).floor() * GRID);
            let mut x = x0;
            while x <= world_view.x + world_view.w {
                grid.push((Point::new(x, world_view.y), Point::new(x, world_view.y + world_view.h)));
                x += GRID;
            }
            let mut y = y0;
            while y <= world_view.y + world_view.h {
                grid.push((Point::new(world_view.x, y), Point::new(world_view.x + world_view.w, y)));
                y += GRID;
            }
        }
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
                for (a, b) in &grid {
                    let mut pb = PathBuilder::stroke(px(1.0));
                    pb.move_to(at(*a));
                    pb.line_to(at(*b));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, rgb(0x262b35));
                    }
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
                        window.paint_path(path, rgb(0x5e81ac));
                    }
                }
                for (line, color, width) in strokes {
                    let mut b = PathBuilder::stroke(px(width));
                    for (i, p) in line.iter().enumerate() {
                        if i == 0 {
                            b.move_to(at(*p));
                        } else {
                            b.line_to(at(*p));
                        }
                    }
                    if let Ok(path) = b.build() {
                        window.paint_path(path, rgb(color));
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
            .bg(rgb(0x242933))
            .text_color(rgb(0xd8dee9))
            .child(self.tool("undo", "Undo", |w, cx| w.undo(cx), cx))
            .child(self.tool("redo", "Redo", |w, cx| w.redo(cx), cx))
            .child(self.tool("evaluate", "Evaluate", |w, cx| w.evaluate(cx), cx))
            .child(self.tool("fit", "Fit", |w, cx| w.fit(cx), cx))
            .child(self.tool("arrange", "Arrange", |w, cx| w.arrange(cx), cx))
            .child(self.tool("wires", style, |w, cx| w.toggle_wires(cx), cx))
            .child(self.tool("copy", "Copy", |w, cx| w.copy(cx), cx))
            .child(self.tool("paste", "Paste", |w, cx| w.paste(cx), cx))
            .child(self.tool("delete", "Delete", |w, cx| w.delete(cx), cx))
            .child(SharedString::from(format!(
                "rev {}{}",
                self.canvas.graph.revision,
                if self.canvas.graph.dirty { " *" } else { "" }
            )))
            .children(self.status.clone().map(|s| {
                div().text_color(rgb(0xbf616a)).debug_selector(sel("status".into())).child(SharedString::from(s))
            }));

        let nodes = self.nodes(&shown.boxes);
        let catalog = self.catalog_overlay(cx);
        let surface = div()
            .id("canvas")
            .debug_selector(sel("canvas".into()))
            .relative()
            .flex_1()
            .h_full()
            .overflow_hidden()
            .bg(rgb(0x1f232b))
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
