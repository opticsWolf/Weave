//! Weave in GPUI: a painter over `weave-view`.
//!
//! [`WeaveWindow`] shows the graph a [`Client`] serves -- a native document
//! in this process, or any Weave serving the control API over TCP (a
//! headless Python Weave, a Qt canvas) -- and edits it through that API
//! alone. Everything that is not pixels is `weave-view`'s: the graph model
//! and its sync from events, node boxes, port spots, wire curves, hit
//! testing, the viewport, the gestures, and node forms from control rows.
//! This crate only draws them and forwards input:
//!
//! * the canvas: groups, wires (Bézier paths) and nodes (header, ports)
//!   through the viewport; mouse down/move/up and the wheel go to
//!   [`CanvasView`]'s gestures, so a drag is one `node.move` and a wire
//!   drawn port to port one `wire.connect`;
//! * the inspector: the selected node's [`Form`], field by field (steppers,
//!   toggles, choices, buttons, readouts), each edit one `param.set`;
//! * the toolbar: undo, redo, evaluate, fit.
//!
//! Every element a test needs carries a debug selector (`node:<uid>`,
//! `port:<uid>:<in|out>:<name>`, `field:<name>`, `tool:undo`, ...), so the
//! headless tests (GPUI's test platform) click what a user clicks.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{
    canvas, div, point, prelude::*, px, rgb, Bounds, Context, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PathBuilder, Pixels, ScrollWheelEvent, SharedString, Window,
};
use serde_json::{json, Value as J};
pub use weave_view;
use weave_view::{
    form::{Field, Widget},
    Button, CanvasView, Client, Form, Modifiers, Outcome, Point, Rect,
};

/// The toolbar's height, in pixels.
pub const TOOLBAR: f32 = 32.0;
/// The inspector's width, in pixels.
pub const INSPECTOR: f32 = 280.0;

const HEADER_COLORS: [u32; 8] =
    [0x3b4252, 0x5e81ac, 0xa3be8c, 0xebcb8b, 0xd08770, 0xbf616a, 0xb48ead, 0x88c0d0];

/// A Weave window: toolbar, canvas, inspector.
pub struct WeaveWindow {
    pub canvas: CanvasView<Box<dyn Client>>,
    /// Where the canvas area was laid out (window pixels), for pointer input.
    pub area: Rc<Cell<Bounds<Pixels>>>,
    /// The last refusal or failure, shown in the toolbar.
    pub status: Option<String>,
    /// The last gesture's outcome (tests read it).
    pub last_outcome: Option<Outcome>,
    pub renders: usize,
}

fn sel(s: String) -> impl FnOnce() -> String {
    move || s
}

fn mods(m: &gpui_kit::Modifiers) -> Modifiers {
    Modifiers { shift: m.shift, control: m.control || m.platform }
}

impl WeaveWindow {
    pub fn new(canvas: CanvasView<Box<dyn Client>>) -> Self {
        WeaveWindow {
            canvas,
            area: Rc::new(Cell::new(Bounds::default())),
            status: None,
            last_outcome: None,
            renders: 0,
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
        let b = self.area.get();
        self.canvas.fit(Rect::new(
            0.0,
            0.0,
            f64::from(f32::from(b.size.width)),
            f64::from(f32::from(b.size.height)),
        ));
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

    fn tool(
        &self,
        id: &str,
        label: &str,
        on: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(SharedString::from(format!("tool:{id}")))
            .debug_selector(sel(format!("tool:{id}")))
            .px_2()
            .py_1()
            .rounded_sm()
            .bg(rgb(0x3b4252))
            .text_color(rgb(0xeceff4))
            .child(SharedString::from(label.to_string()))
            .on_click(cx.listener(move |this, _ev, _window, cx| on(this, cx)))
    }

    fn field_button(
        &self,
        id: String,
        label: String,
        on: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(SharedString::from(id.clone()))
            .debug_selector(sel(id))
            .px_1()
            .border_1()
            .border_color(rgb(0x4c566a))
            .child(SharedString::from(label))
            .on_click(cx.listener(move |this, _ev, _window, cx| on(this, cx)))
    }

    fn field_row(&self, uid: &str, f: &Field, cx: &mut Context<Self>) -> Option<gpui_kit::AnyElement> {
        if !f.visible {
            return None;
        }
        let key = f.name.clone().unwrap_or_else(|| f.kind.clone());
        let mut row = div().flex().gap_2().items_center().debug_selector(sel(format!("field:{key}")));
        if let Some(caption) = &f.caption {
            row = row.child(SharedString::from(caption.clone()));
        }
        let uid = uid.to_string();
        let shown = |v: &J| {
            SharedString::from(match v {
                J::String(s) => s.clone(),
                other => weave_view::form::py_str(other),
            })
        };
        row = match &f.widget {
            Widget::Float { step, decimals, .. } => {
                let v = f.value.as_f64().unwrap_or(0.0);
                let (a, b) = (f.clone(), f.clone());
                let (u1, u2, s) = (uid.clone(), uid.clone(), *step);
                row.child(self.field_button(
                    format!("field:{key}:-"),
                    "-".into(),
                    move |w, cx| w.edit_field(&u1, &a, json!(v - s), cx),
                    cx,
                ))
                .child(SharedString::from(format!("{v:.*}", *decimals as usize)))
                .child(self.field_button(
                    format!("field:{key}:+"),
                    "+".into(),
                    move |w, cx| w.edit_field(&u2, &b, json!(v + s), cx),
                    cx,
                ))
            }
            Widget::Int { step, .. } => {
                let v = f.value.as_i64().unwrap_or(0);
                let (a, b) = (f.clone(), f.clone());
                let (u1, u2, s) = (uid.clone(), uid.clone(), *step);
                row.child(self.field_button(
                    format!("field:{key}:-"),
                    "-".into(),
                    move |w, cx| w.edit_field(&u1, &a, json!(v - s), cx),
                    cx,
                ))
                .child(SharedString::from(v.to_string()))
                .child(self.field_button(
                    format!("field:{key}:+"),
                    "+".into(),
                    move |w, cx| w.edit_field(&u2, &b, json!(v + s), cx),
                    cx,
                ))
            }
            Widget::Bool { text } => {
                let on = f.value.as_bool().unwrap_or(false);
                let fc = f.clone();
                row.child(self.field_button(
                    format!("field:{key}:toggle"),
                    format!("[{}] {text}", if on { "x" } else { " " }),
                    move |w, cx| w.edit_field(&uid, &fc, json!(!on), cx),
                    cx,
                ))
            }
            Widget::Choice { items } => {
                let current = f.value.as_i64().unwrap_or(-1);
                let mut r = row;
                for (i, (text, _)) in items.iter().enumerate() {
                    let (fc, u) = (f.clone(), uid.clone());
                    let label = if i as i64 == current { format!("[{text}]") } else { text.clone() };
                    r = r.child(self.field_button(
                        format!("field:{key}:{i}"),
                        label,
                        move |w, cx| w.edit_field(&u, &fc, json!(i), cx),
                        cx,
                    ));
                }
                r
            }
            Widget::Action { .. } => {
                let name = key.clone();
                let label = f.caption_text();
                if f.enabled {
                    row.child(self.field_button(
                        format!("field:{key}:press"),
                        label,
                        move |w, cx| w.press(&uid, &name, cx),
                        cx,
                    ))
                } else {
                    row.child(SharedString::from(label))
                }
            }
            Widget::Text { .. } | Widget::Display { .. } => row.child(shown(&f.value)),
            Widget::Progress => row.child(SharedString::from(format!(
                "{:.0}%",
                f.value.as_f64().unwrap_or(0.0) / weave_view::form::PROGRESS_STEPS as f64 * 100.0
            ))),
            Widget::Heading { text } => row.child(SharedString::from(text.clone())),
            Widget::Separator => row.h(px(1.0)).bg(rgb(0x4c566a)),
            Widget::Dynamic => row.child("(dynamic controls)"),
            Widget::Opaque { class } => row.child(SharedString::from(format!("({class})"))),
        };
        Some(row.into_any_element())
    }

    fn inspector(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut panel = div()
            .w(px(INSPECTOR))
            .h_full()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .bg(rgb(0x2e3440))
            .text_color(rgb(0xd8dee9))
            .debug_selector(sel("inspector".into()));
        let selected: Vec<&String> = self.canvas.selection.iter().collect();
        match selected.as_slice() {
            [uid] => {
                let uid = (*uid).clone();
                if let Some(node) = self.canvas.graph.nodes.get(&uid) {
                    panel = panel.child(SharedString::from(node.title.clone()));
                    if let Some(e) = &node.error {
                        panel =
                            panel.child(div().text_color(rgb(0xbf616a)).child(SharedString::from(e.clone())));
                    }
                }
                let form: Option<Form> = self.canvas.form(&uid);
                for f in form.map(|f| f.fields).unwrap_or_default() {
                    if let Some(row) = self.field_row(&uid, &f, cx) {
                        panel = panel.child(row);
                    }
                }
            }
            [] => panel = panel.child("Nothing selected"),
            many => panel = panel.child(SharedString::from(format!("{} nodes selected", many.len()))),
        }
        panel
    }

    fn nodes(&self) -> Vec<gpui_kit::AnyElement> {
        let vp = self.canvas.viewport;
        let m = self.canvas.metrics;
        let mut out = Vec::new();
        for b in &self.canvas.layout.boxes {
            let Some(node) = self.canvas.graph.nodes.get(&b.uid) else { continue };
            let r = vp.rect_to_screen(b.rect);
            let selected = self.canvas.selection.contains(&b.uid);
            let color =
                HEADER_COLORS[node.color.unwrap_or(0).rem_euclid(HEADER_COLORS.len() as i64) as usize];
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
                        .child(SharedString::from(node.title.clone())),
                );
            for spot in &b.ports {
                let s = vp.to_screen(spot.at);
                let d = (m.port_radius * 2.0 * vp.zoom).max(6.0) as f32;
                el = el.child(
                    div()
                        .absolute()
                        .left(px((s.x - r.x) as f32 - d / 2.0))
                        .top(px((s.y - r.y) as f32 - d / 2.0))
                        .w(px(d))
                        .h(px(d))
                        .rounded_full()
                        .bg(if spot.output { rgb(0xa3be8c) } else { rgb(0x88c0d0) })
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
                el = el.child(
                    div().absolute().right(px(4.0)).top(px(4.0)).text_xs().child(SharedString::from(tag)),
                );
            }
            out.push(el.into_any_element());
        }
        out
    }
}

impl Render for WeaveWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let vp = self.canvas.viewport;
        let area = self.area.clone();
        // What the paint step strokes: wires, the wire being drawn, the band.
        let mut strokes: Vec<(Vec<Point>, u32)> =
            self.canvas.layout.wires.iter().map(|w| (w.polyline(32), 0x88c0d0)).collect();
        if let Some(p) = self.canvas.pending_wire() {
            let c = weave_view::geometry::WireCurve {
                wire: weave_view::graph::WireView {
                    src: String::new(),
                    output: String::new(),
                    dst: String::new(),
                    input: String::new(),
                },
                points: p,
            };
            strokes.push((c.polyline(32), 0xebcb8b));
        }
        if let Some(b) = self.canvas.band() {
            let corners = vec![
                Point::new(b.x, b.y),
                Point::new(b.x + b.w, b.y),
                Point::new(b.x + b.w, b.y + b.h),
                Point::new(b.x, b.y + b.h),
                Point::new(b.x, b.y),
            ];
            strokes.push((corners, 0xebcb8b));
        }
        let groups: Vec<Rect> = self.canvas.layout.groups.iter().map(|g| vp.rect_to_screen(g.1)).collect();
        let painter = canvas(
            move |bounds, _window, _cx| {
                area.set(bounds);
                bounds
            },
            move |bounds, _prepaint, window, _cx| {
                for r in &groups {
                    let mut b = PathBuilder::stroke(px(1.5));
                    let o = bounds.origin;
                    let at = |x: f64, y: f64| point(o.x + px(x as f32), o.y + px(y as f32));
                    b.move_to(at(r.x, r.y));
                    b.line_to(at(r.x + r.w, r.y));
                    b.line_to(at(r.x + r.w, r.y + r.h));
                    b.line_to(at(r.x, r.y + r.h));
                    b.close();
                    if let Ok(path) = b.build() {
                        window.paint_path(path, rgb(0x5e81ac));
                    }
                }
                for (line, color) in strokes {
                    let mut b = PathBuilder::stroke(px(2.0));
                    let o = bounds.origin;
                    for (i, p) in line.iter().enumerate() {
                        let s = vp.to_screen(*p);
                        let at = point(o.x + px(s.x as f32), o.y + px(s.y as f32));
                        if i == 0 {
                            b.move_to(at);
                        } else {
                            b.line_to(at);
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
            .child(SharedString::from(format!(
                "rev {}{}",
                self.canvas.graph.revision,
                if self.canvas.graph.dirty { " *" } else { "" }
            )))
            .children(self.status.clone().map(|s| {
                div()
                    .text_color(rgb(0xbf616a))
                    .debug_selector(sel("status".into()))
                    .child(SharedString::from(s))
            }));

        let surface = div()
            .id("canvas")
            .debug_selector(sel("canvas".into()))
            .relative()
            .flex_1()
            .h_full()
            .overflow_hidden()
            .bg(rgb(0x1f232b))
            .child(painter)
            .children(self.nodes())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                    let p = this.local(ev.position);
                    this.canvas.pointer_down(p, Button::Left, mods(&ev.modifiers));
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                    let p = this.local(ev.position);
                    this.canvas.pointer_down(p, Button::Middle, mods(&ev.modifiers));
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
                    if let Outcome::Refused(e) = &outcome {
                        this.status = Some(e.to_string());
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

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(div().flex_1().w_full().flex().child(surface).child(self.inspector(cx)))
    }
}
