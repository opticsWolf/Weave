// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A plugin's drawing (`draw` of `weave-control-view-1`): its lines, areas
//! and texts painted in the theme's colours, and its handles, which a person
//! drags, clicks, or moves with the arrow keys.
//!
//! `weave-component` works out what to paint and where the handles are; this
//! paints that and turns the pointer into [`InspectorCommand`]s. A drag is
//! relative: it adds to the values it started with, so nothing jumps when a
//! handle is taken beside its middle.

use gpui_kit::{DispatchPhase, FocusHandle, HitboxBehavior, KeyDownEvent, TextAlign, TextRun};
use weave_view::component::{
    Align, Axis, Choose, Colour, Drawing, Drawn, Frame, Grab, Handle, Ink, Mark, PointList, Px,
};

use super::component_parts::{Commit, Component, Inks, Values, number_range, number_value};
use super::*;

/// How far, in screen pixels, a press on something that can be clicked too
/// may move before it is a drag.
const CLICK_SLOP: f32 = 3.0;
/// A handle's mark, half as wide as this, in logical pixels.
const MARK: f32 = 5.0;
/// A drag with Shift moves this much of the way.
const FINE: f64 = 0.1;

gpui_kit::actions!(weave_points, [RemovePoint, AddPoint]);

/// The key context of a graph's point: Delete is its own there, not the
/// canvas's, which removes the node.
const POINT_CONTEXT: &str = "WeavePoint";

/// Bind the keys that remove a graph's point and add one after it.
pub(crate) fn bind_point_keys(cx: &mut App) {
    let keys = [
        crate::key_binding(cx, "delete", RemovePoint, POINT_CONTEXT),
        crate::key_binding(cx, "backspace", RemovePoint, POINT_CONTEXT),
        crate::key_binding(cx, "insert", AddPoint, POINT_CONTEXT),
    ];
    cx.bind_keys(keys);
}

/// One handle: its place in the drawing's list, and which of its points.
type Spot = (usize, Option<usize>);

/// The view state that names the handle being dragged, so every place lights
/// it. No view can name it: a name has no `#`.
fn lit_key(part: usize) -> String {
    format!("#{part}")
}

/// A handle in the pointer's hand.
#[derive(Clone)]
struct Held {
    spot: Spot,
    last: Px,
    /// How far it was moved in all, in the drawing's units.
    moved: (f64, f64),
    /// How far the pointer went, in screen pixels.
    travel: f32,
    /// The values its two axes started with.
    start: (f64, f64),
    dragging: bool,
}

/// What a drawing remembers between frames, in one place it shows.
#[derive(Default)]
struct Hand {
    held: Option<Held>,
    over: Option<Spot>,
    /// The point that gets the keys as soon as it is drawn.
    wanted: Option<Spot>,
}

/// What the pointer and the keys need of a drawing.
#[derive(Clone)]
struct Target {
    uid: String,
    /// Where it is drawn: `node`, or a panel's key.
    place: String,
    control: String,
    part: usize,
    values: Rc<Values>,
    drawing: Rc<Drawing>,
    emit: Emitter,
    on: bool,
}

impl Target {
    /// The control *axis* changes, when it can be changed now.
    fn field(&self, axis: Option<&Axis>) -> Option<Field> {
        let f = self.values.form.get(&axis?.bind)?;
        (self.on && f.enabled && f.visible).then(|| f.clone())
    }

    /// Whether handle *h* does anything.
    fn live(&self, h: &Handle) -> bool {
        self.on
            && (h.on_click.is_some()
                || self.rows(h).is_some()
                || self.field(h.drag.x.as_ref()).is_some()
                || self.field(h.drag.y.as_ref()).is_some())
    }

    /// The points *h* is, when they can be changed now: their table, and
    /// its rows.
    fn rows(&self, h: &Handle) -> Option<(PointList, Field, Vec<J>)> {
        let list = h.points.clone()?;
        let f = self.values.form.get(&list.list).filter(|f| self.on && f.enabled && f.visible)?.clone();
        let rows = f.value.as_array().cloned().unwrap_or_default();
        Some((list, f, rows))
    }

    /// Give the table its new *rows*, as one step.
    fn set_rows(&self, f: &Field, rows: J, cx: &mut App) {
        let choice = Choose { set: vec![(f.name.clone().unwrap_or_default(), rows)], press: None };
        self.emit.emit(InspectorCommand::Choose { uid: self.uid.clone(), choice }, cx);
    }

    /// A new point at *units* of the drawing, or halfway after point
    /// *after*. The point it is.
    fn add(&self, units: Option<(f64, f64)>, after: Option<Spot>, cx: &mut App) -> Option<Spot> {
        for (i, h) in self.drawing.handles.iter().enumerate() {
            if after.is_some_and(|(of, _)| of != i) || !self.values.with(|env| env.holds(h.when.as_ref())) {
                continue;
            }
            let Some((list, f, rows)) = self.rows(h) else { continue };
            let made = match (units, after) {
                (Some(at), _) => list.with_added(&rows, at),
                (None, Some((_, Some(item)))) => list.with_split(&rows, item),
                _ => None,
            };
            if let Some((rows, item)) = made {
                self.set_rows(&f, rows, cx);
                return Some((i, Some(item)));
            }
        }
        None
    }

    /// Take point *spot* away. The point that gets the keys then.
    fn remove(&self, (index, item): Spot, cx: &mut App) -> Option<Spot> {
        let (list, f, rows) = self.rows(self.drawing.handles.get(index)?)?;
        let left = list.without(&rows, item?)?;
        self.set_rows(&f, left, cx);
        Some((index, Some(item?.min(rows.len().saturating_sub(2)))))
    }

    /// Move point *item* of *h* to values *to*.
    fn move_point(&self, h: &Handle, item: usize, to: (f64, f64), cx: &mut App) {
        let Some((list, field, rows)) = self.rows(h) else { return };
        if let Some(value) = list.with_moved(&rows, item, to)
            && value != field.value
        {
            self.emit.emit(InspectorCommand::Slide { uid: self.uid.clone(), field, value }, cx);
        }
    }

    /// The topmost handle of *grabs* at *p*.
    fn at(&self, grabs: &[Grab], p: Px, radius: f32) -> Option<Spot> {
        let mut found = grabs.iter().rev().filter(|g| g.takes(p, radius));
        found.find(|g| self.live(&self.drawing.handles[g.index])).map(|g| (g.index, g.item))
    }

    fn start(&self, h: &Handle, item: Option<usize>) -> (f64, f64) {
        if let (Some((list, _, rows)), Some(i)) = (self.rows(h), item) {
            return rows.get(i).and_then(|r| list.values(r)).unwrap_or_default();
        }
        let of = |axis: Option<&Axis>| self.field(axis).and_then(|f| f.value.as_f64()).unwrap_or(0.0);
        (of(h.drag.x.as_ref()), of(h.drag.y.as_ref()))
    }

    fn begin(&self, commit: Commit, spot: Spot, cx: &mut App) {
        self.emit.emit(InspectorCommand::BeginDrag { uid: self.uid.clone(), commit }, cx);
        self.emit.emit(
            InspectorCommand::ViewState {
                uid: self.uid.clone(),
                control: self.control.clone(),
                name: lit_key(self.part),
                value: json!(spot),
            },
            cx,
        );
    }

    /// Set *axis* to *to*, kept in the control's range and on its steps.
    fn slide(&self, axis: Option<&Axis>, to: f64, cx: &mut App) {
        let Some(f) = self.field(axis) else { return };
        let Some((min, max, step)) = number_range(&f) else { return };
        let to = to.clamp(min, max);
        // The ends are reached even when no step falls on them.
        let snapped =
            if to == min || to == max { to } else { (min + ((to - min) / step).round() * step).min(max) };
        let value = number_value(&f, snapped);
        self.emit.emit(InspectorCommand::Slide { uid: self.uid.clone(), field: f, value }, cx);
    }

    fn click(&self, h: &Handle, cx: &mut App) {
        if let Some(choice) = h.on_click.clone() {
            self.emit.emit(InspectorCommand::Choose { uid: self.uid.clone(), choice }, cx);
        }
    }

    /// What key *ev* does to handle *h*. Whether it was one of its keys.
    fn key(&self, h: &Handle, item: Option<usize>, ev: &KeyDownEvent, cx: &mut App) -> bool {
        let many = if ev.keystroke.modifiers.shift { 10.0 } else { 1.0 };
        let key = ev.keystroke.key.as_str();
        if let (Some((list, _, rows)), Some(item)) = (self.rows(h), item) {
            let (x, y) = match key {
                "left" => (-many, 0.0),
                "right" => (many, 0.0),
                "up" => (0.0, many),
                "down" => (0.0, -many),
                _ => return false,
            };
            if let Some(at) = rows.get(item).and_then(|r| list.values(r)) {
                self.move_point(h, item, list.stepped(at, x, y), cx);
            }
            return true;
        }
        if matches!(key, "enter" | "space") {
            self.click(h, cx);
            return h.on_click.is_some();
        }
        let (across, up) = (h.drag.x.as_ref(), h.drag.y.as_ref());
        // One axis alone takes all four arrows.
        let axis = match key {
            "left" | "right" => across.or(up),
            "up" | "down" => up.or(across),
            "home" | "end" => across.or(up),
            _ => return false,
        };
        let Some(f) = self.field(axis) else { return axis.is_some() };
        let Some((min, max, step)) = number_range(&f) else { return true };
        let by = step * many;
        let to = match key {
            "home" => min,
            "end" => max,
            _ => {
                // The way it goes on the screen, not the way it counts.
                let turned = axis.is_some_and(|a| (a.per.0 < 0.0) != (a.per.1 < 0.0));
                let positive =
                    key == "right" || (key == "down" && up.is_some()) || (key == "up" && up.is_none());
                f.value.as_f64().unwrap_or(0.0) + if positive != turned { by } else { -by }
            }
        };
        self.slide(axis, to, cx);
        true
    }
}

impl Inks {
    fn of_ink(&self, ink: Ink) -> Hsla {
        let c = match ink.colour {
            Colour::Accent => self.accent,
            Colour::Text => self.text,
            Colour::Muted => self.muted,
            Colour::Surface => self.surface,
            Colour::Border => self.border,
            Colour::Success => self.success,
            Colour::Warning => self.warning,
            Colour::Danger => self.danger,
            Colour::Series(i) => {
                self.series.get(i % self.series.len().max(1)).copied().unwrap_or(self.accent)
            }
        };
        c.opacity(ink.opacity)
    }
}

/// Drawing *drawing*, part *part* of component *c*.
pub(super) fn drawing(
    paint: &mut RenderCx<'_, '_, '_>,
    c: &Component<'_>,
    part: usize,
    drawing: &Drawing,
    on: bool,
) -> AnyElement {
    let id = format!("{}/{part}:draw", c.id);
    let key = |what: &str| ElementId::Name(SharedString::from(format!("{id}:{what}")));
    let hand = paint.window.use_keyed_state(key("hand"), paint.cx, |_, _| Hand::default());
    let target = Target {
        uid: c.uid.to_string(),
        place: c.place.to_string(),
        control: c.control.to_string(),
        part,
        values: c.values.clone(),
        drawing: Rc::new(drawing.clone()),
        emit: paint.ctx.emit.clone(),
        on,
    };
    let dragged = paint
        .ctx
        .canvas
        .is_dragging(c.uid)
        .then(|| paint.ctx.canvas.view_state(c.uid, c.control)?.get(&lit_key(part)).cloned());
    let mut el = div()
        .id(key("area"))
        .role(gpui_kit::accesskit::Role::Group)
        .aria_label(SharedString::from(drawing.label.clone()))
        .relative()
        .size_full()
        .overflow_hidden()
        .debug_selector(sel(id.clone()));
    // Each handle is a stop of its own for the Tab key and for a screen
    // reader. Where it is does not matter: the painter shows the focus.
    let spots = drawing.handles.iter().enumerate().flat_map(|(i, h)| {
        let rows = h.points.as_ref().map(|list| {
            let rows = c.values.form.get(&list.list).and_then(|f| f.value.as_array()).map_or(0, Vec::len);
            rows.min(weave_view::component::MAX_POINT_ROWS)
        });
        let items: Vec<Option<usize>> = rows.map_or_else(|| vec![None], |n| (0..n).map(Some).collect());
        items.into_iter().map(move |item| ((i, item), h))
    });
    let mut stops = Stops::new();
    for (spot, h) in spots {
        let i = spot.1.map_or_else(|| spot.0.to_string(), |item| format!("{}-{item}", spot.0));
        let focus =
            paint.window.use_keyed_state(key(&format!("focus{i}")), paint.cx, |_, cx| cx.focus_handle());
        let focus = focus.read(paint.cx).clone();
        let live = target.live(h) && c.values.with(|env| env.holds(h.when.as_ref()));
        if live {
            let (t, h) = (target.clone(), h.clone());
            let field = t.field(h.drag.x.as_ref()).or_else(|| t.field(h.drag.y.as_ref()));
            let role = if field.is_some() || spot.1.is_some() {
                gpui_kit::accesskit::Role::Slider
            } else {
                gpui_kit::accesskit::Role::Button
            };
            let mut stop = div()
                .id(key(&format!("handle{i}")))
                .absolute()
                .top_0()
                .left_0()
                .size(px(1.0))
                .track_focus(&focus)
                .tab_stop(true)
                .role(role)
                .aria_label(SharedString::from(spot_label(&t, &h, spot.1)));
            if spot.1.is_some() {
                let (add, remove, was) = (t.clone(), t.clone(), hand.clone());
                let hand = hand.clone();
                stop = stop
                    .key_context(POINT_CONTEXT)
                    .on_action(move |_: &AddPoint, _, cx| {
                        let wanted = add.add(None, Some(spot), cx);
                        was.update(cx, |hand, _| hand.wanted = wanted);
                    })
                    .on_action(move |_: &RemovePoint, _, cx| {
                        let wanted = remove.remove(spot, cx);
                        hand.update(cx, |hand, _| hand.wanted = wanted);
                    });
            }
            if let Some(f) = &field
                && let Some((min, max, step)) = number_range(f)
            {
                stop = stop
                    .aria_numeric_value(f.value.as_f64().unwrap_or(0.0))
                    .aria_min_numeric_value(min)
                    .aria_max_numeric_value(max)
                    .aria_numeric_value_step(step);
            }
            el = el.child(stop.on_key_down(move |ev, _, cx| {
                if t.key(&h, spot.1, ev, cx) {
                    cx.stop_propagation();
                }
            }));
        }
        if live && hand.read(paint.cx).wanted == Some(spot) {
            paint.window.focus(&focus, paint.cx);
            hand.update(paint.cx, |hand, _| hand.wanted = None);
        }
        stops.insert(spot, focus);
    }
    let painter = Painter {
        k: c.k,
        inks: c.inks.clone(),
        target,
        hand,
        stops,
        dragged: dragged.flatten().and_then(|v| serde_json::from_value(v).ok()),
    };
    el.child(painter.element()).into_any_element()
}

/// What a screen reader calls handle *h*, or its point *item*: its values too.
fn spot_label(t: &Target, h: &Handle, item: Option<usize>) -> String {
    let (Some((list, _, rows)), Some(i)) = (t.rows(h), item) else { return h.label.clone() };
    let (x, y) = rows.get(i).and_then(|r| list.values(r)).unwrap_or_default();
    format!("{} {} of {}: {x}, {y}", h.label, i + 1, rows.len())
}

/// The keyboard's place on each handle.
type Stops = BTreeMap<Spot, FocusHandle>;

/// Paints a drawing and hears its pointer.
struct Painter {
    k: f32,
    inks: Inks,
    target: Target,
    hand: Entity<Hand>,
    stops: Stops,
    /// The handle dragged in any place it shows.
    dragged: Option<Spot>,
}

/// A drawing in its box: what to paint, the handles, the icons laid out.
struct Laid {
    drawn: Vec<Drawn>,
    grabs: Vec<Grab>,
    hitbox: gpui_kit::Hitbox,
    icons: Vec<AnyElement>,
    frame: Frame,
}

impl Painter {
    fn element(self) -> impl IntoElement {
        let me = Rc::new(self);
        let before = me.clone();
        canvas(
            move |b, window, cx| before.lay(b, window, cx),
            move |b, laid, window, cx| me.paint(b, laid, window, cx),
        )
        .absolute()
        .size_full()
    }

    fn lay(&self, b: Bounds<Pixels>, window: &mut Window, cx: &mut App) -> Laid {
        let frame = Frame {
            w: f64::from(f32::from(b.size.width)),
            h: f64::from(f32::from(b.size.height)),
            k: f64::from(self.k),
        };
        let d = &self.target.drawing;
        let (drawn, grabs) = self.target.values.with(|env| weave_view::component::paint(d, env, frame));
        let mut laid = Vec::new();
        for shape in &drawn {
            let Drawn::Icon { at, name, size: side, ink } = shape else { continue };
            let Some(svg) = icons::widget_icon(name) else { continue };
            let mut icon = gpui_kit::svg()
                .data(svg)
                .size(px(*side))
                .text_color(self.inks.of_ink(*ink))
                .into_any_element();
            let origin = b.origin + point(px(at.0 - side / 2.0), px(at.1 - side / 2.0));
            icon.prepaint_as_root(origin, size(px(*side), px(*side)).map(Into::into), window, cx);
            laid.push(icon);
        }
        let hitbox = window.insert_hitbox(b, HitboxBehavior::Normal);
        Laid { drawn, grabs, hitbox, icons: laid, frame }
    }

    fn paint(&self, b: Bounds<Pixels>, mut laid: Laid, window: &mut Window, cx: &mut App) {
        let at = |p: Px| b.origin + point(px(p.0), px(p.1));
        window.with_content_mask(Some(gpui_kit::ContentMask { bounds: b }), |window| {
            for shape in &laid.drawn {
                match shape {
                    Drawn::Path { points, closed, fill, pen } => {
                        if let Some(ink) = fill {
                            self.path(PathBuilder::fill(), points, true, at, self.inks.of_ink(*ink), window);
                        }
                        if let Some(pen) = pen {
                            let mut stroke = round_stroke(pen.width.max(0.5));
                            if !pen.dash.is_empty() {
                                let dash: Vec<Pixels> = pen.dash.iter().map(|d| px(*d)).collect();
                                stroke = stroke.dash_array(&dash);
                            }
                            self.path(stroke, points, *closed, at, self.inks.of_ink(pen.ink), window);
                        }
                    }
                    Drawn::Text { at: p, text, anchor, size, ink } => {
                        let (ink, place) = (self.inks.of_ink(*ink), at(*p));
                        paint_text(text, *anchor, px(*size), ink, place, window, cx);
                    }
                    Drawn::Icon { .. } => {}
                }
            }
            for icon in &mut laid.icons {
                icon.paint(window, cx);
            }
            self.marks(&laid.grabs, at, window, cx);
        });
        let over = self.hand.read(cx).over;
        if self.hand.read(cx).held.as_ref().is_some_and(|h| h.dragging) {
            window.set_cursor_style(gpui_kit::CursorStyle::ClosedHand, &laid.hitbox);
        } else if let Some((i, _)) = over {
            let drags = self.target.drawing.handles.get(i).is_some_and(|h| h.on_click.is_none());
            let style =
                if drags { gpui_kit::CursorStyle::OpenHand } else { gpui_kit::CursorStyle::PointingHand };
            window.set_cursor_style(style, &laid.hitbox);
        }
        self.listen(b, laid, window);
    }

    fn path(
        &self,
        mut path: PathBuilder,
        points: &[Px],
        closed: bool,
        at: impl Fn(Px) -> gpui_kit::Point<Pixels>,
        ink: Hsla,
        window: &mut Window,
    ) {
        let Some((first, rest)) = points.split_first() else { return };
        path.move_to(at(*first));
        for p in rest {
            path.line_to(at(*p));
        }
        if closed {
            path.close();
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, ink);
        }
    }

    /// The handles' marks: lit under the pointer, with the keys on them, and
    /// in every place while one is dragged.
    fn marks(
        &self,
        grabs: &[Grab],
        at: impl Fn(Px) -> gpui_kit::Point<Pixels> + Copy,
        window: &mut Window,
        cx: &mut App,
    ) {
        let hand = self.hand.read(cx);
        let held = hand.held.as_ref().map(|h| h.spot);
        let over = hand.over;
        for g in grabs {
            let h = &self.target.drawing.handles[g.index];
            let spot = Some((g.index, g.item));
            let live = self.target.live(h);
            let keys = window.last_input_was_keyboard()
                && self.stops.get(&(g.index, g.item)).is_some_and(|f| f.is_focused(window));
            let lit = live && (held == spot || over == spot || self.dragged == spot);
            let Some(mark) = g.mark else {
                // A region shows only that it is under the pointer or has
                // the keys.
                if live && (keys || lit) {
                    self.path(round_stroke(1.5 * self.k), &g.outline, true, at, self.inks.accent, window);
                }
                continue;
            };
            let r = (MARK + if lit { 1.5 } else { 0.0 }) * self.k;
            let (x, y) = g.at;
            let outline: Vec<Px> = match mark {
                Mark::Dot => (0..24)
                    .map(|i| {
                        let a = i as f32 / 24.0 * std::f32::consts::TAU;
                        (x + r * a.cos(), y + r * a.sin())
                    })
                    .collect(),
                Mark::Square => {
                    let r = r * 0.9;
                    vec![(x - r, y - r), (x + r, y - r), (x + r, y + r), (x - r, y + r)]
                }
                Mark::Diamond => {
                    let r = r * 1.2;
                    vec![(x, y - r), (x + r, y), (x, y + r), (x - r, y)]
                }
            };
            let ink = if live { self.inks.accent } else { self.inks.muted };
            if keys {
                let ring: Vec<Px> =
                    outline.iter().map(|p| (x + (p.0 - x) * 1.6, y + (p.1 - y) * 1.6)).collect();
                self.path(round_stroke(1.5 * self.k), &ring, true, at, ink.opacity(0.7), window);
            }
            self.path(PathBuilder::fill(), &outline, true, at, ink, window);
            self.path(round_stroke(1.5 * self.k), &outline, true, at, self.inks.surface, window);
        }
    }

    /// Hear the pointer until the next frame.
    fn listen(&self, b: Bounds<Pixels>, laid: Laid, window: &mut Window) {
        let local =
            move |p: gpui_kit::Point<Pixels>| (f32::from(p.x - b.origin.x), f32::from(p.y - b.origin.y));
        let hitbox = laid.hitbox;
        let ear = Rc::new(Ear {
            target: self.target.clone(),
            hand: self.hand.clone(),
            stops: self.stops.clone(),
            grabs: laid.grabs,
            frame: laid.frame,
            radius: (MARK + 3.0) * self.k,
        });
        let (press, over, up) = (ear.clone(), ear.clone(), ear);
        let hit = hitbox.clone();
        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hit.is_hovered(window) {
                press.press(ev, local(ev.position), window, cx);
            }
        });
        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble {
                over.moved(ev, local(ev.position), hitbox.is_hovered(window), cx);
            }
        });
        window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                up.release(cx);
            }
        });
    }
}

/// What hears the pointer over a drawing, as it was laid out last.
struct Ear {
    target: Target,
    hand: Entity<Hand>,
    stops: Stops,
    grabs: Vec<Grab>,
    frame: Frame,
    /// How far from a handle's middle it is taken, in pixels.
    radius: f32,
}

impl Ear {
    fn press(&self, ev: &MouseDownEvent, p: Px, window: &mut Window, cx: &mut App) {
        let (t, hand) = (&self.target, &self.hand);
        let Some(spot) = t.at(&self.grabs, p, self.radius) else {
            // A double click where nothing is: a new point there.
            if ev.button == MouseButton::Left && ev.click_count == 2 {
                let wanted = t.add(Some(t.drawing.units(self.frame, p)), None, cx);
                hand.update(cx, |hand, _| hand.wanted = wanted);
            }
            return;
        };
        let h = &t.drawing.handles[spot.0];
        match ev.button {
            MouseButton::Left => {
                if let Some(stop) = self.stops.get(&spot) {
                    window.focus(stop, cx);
                }
                let start = t.start(h, spot.1);
                hand.update(cx, |hand, cx| {
                    let (moved, travel, dragging) = ((0.0, 0.0), 0.0, false);
                    hand.held = Some(Held { spot, last: p, moved, travel, start, dragging });
                    cx.notify();
                });
            }
            // The menu of the control it moves.
            MouseButton::Right => {
                let (uid, place) = (t.uid.clone(), t.place.clone());
                if let (Some((list, _, rows)), Some(i)) = (t.rows(h), spot.1) {
                    let without = list.without(&rows, i);
                    t.emit.emit(InspectorCommand::FieldMenu { uid, name: list.list, place, without }, cx);
                } else if let Some(axis) = h.drag.x.as_ref().or(h.drag.y.as_ref()) {
                    let name = axis.bind.clone();
                    t.emit.emit(InspectorCommand::FieldMenu { uid, name, place, without: None }, cx);
                }
            }
            _ => {}
        }
    }

    /// The pointer is at *p*, *inside* the drawing or not.
    fn moved(&self, ev: &MouseMoveEvent, p: Px, inside: bool, cx: &mut App) {
        let (t, hand) = (&self.target, &self.hand);
        let Some(held) = hand.read(cx).held.clone() else {
            let over = if inside { t.at(&self.grabs, p, self.radius) } else { None };
            if hand.read(cx).over != over {
                hand.update(cx, |hand, cx| {
                    hand.over = over;
                    cx.notify();
                });
            }
            return;
        };
        self.drag(ev, p, held, cx);
    }

    fn drag(&self, ev: &MouseMoveEvent, p: Px, mut held: Held, cx: &mut App) {
        let (t, hand) = (&self.target, &self.hand);
        if !ev.dragging() {
            // Let go where the window could not see it.
            hand.update(cx, |hand, _| hand.held = None);
            t.emit.emit(InspectorCommand::EndDrag, cx);
            return;
        }
        let Some(h) = t.drawing.handles.get(held.spot.0) else { return };
        let scale = t.drawing.scale(self.frame);
        let (dx, dy) = (p.0 - held.last.0, p.1 - held.last.1);
        let fine = if ev.modifiers.shift { FINE } else { 1.0 };
        held.last = p;
        held.travel += dx.hypot(dy);
        let units = |d: f32, scale: f64| if scale > 0.0 { f64::from(d) / scale * fine } else { 0.0 };
        held.moved.0 += units(dx, scale.0);
        held.moved.1 += units(dy, scale.1);
        let movable = t.rows(h).is_some()
            || t.field(h.drag.x.as_ref()).is_some()
            || t.field(h.drag.y.as_ref()).is_some();
        let begins = !held.dragging && movable && (h.on_click.is_none() || held.travel > CLICK_SLOP);
        held.dragging |= begins;
        let (spot, moved, start, dragging) = (held.spot, held.moved, held.start, held.dragging);
        hand.update(cx, |hand, _| hand.held = Some(held));
        if begins {
            t.begin(h.commit, spot, cx);
        }
        if let (true, Some(list), Some(item)) = (dragging, &h.points, spot.1) {
            t.move_point(h, item, list.moved(start, moved), cx);
        } else if dragging {
            let to = |axis: Option<&Axis>, start: f64, moved: f64| {
                axis.filter(|a| a.per.0 != 0.0).map_or(start, |a| start + moved * a.per.1 / a.per.0)
            };
            t.slide(h.drag.x.as_ref(), to(h.drag.x.as_ref(), start.0, moved.0), cx);
            t.slide(h.drag.y.as_ref(), to(h.drag.y.as_ref(), start.1, moved.1), cx);
        }
    }

    fn release(&self, cx: &mut App) {
        let t = &self.target;
        let Some(held) = self.hand.update(cx, |hand, cx| {
            cx.notify();
            hand.held.take()
        }) else {
            return;
        };
        if held.dragging {
            t.emit.emit(InspectorCommand::EndDrag, cx);
        } else if held.travel <= CLICK_SLOP
            && let Some(h) = t.drawing.handles.get(held.spot.0)
        {
            t.click(h, cx);
        }
    }
}

/// *text* beside *at*, on the side its anchor says, centred on its height.
fn paint_text(
    text: &str,
    anchor: Align,
    size: Pixels,
    ink: Hsla,
    at: gpui_kit::Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    if text.is_empty() {
        return;
    }
    let text = SharedString::from(text.replace(['\n', '\r'], " "));
    let run = TextRun { color: ink, ..window.text_style().to_run(text.len()) };
    let line = window.text_system().shape_line(text, size, &[run], None);
    let across = match anchor {
        Align::Start => px(0.0),
        Align::Center => line.width / 2.0,
        Align::End => line.width,
    };
    let height = size * 1.3;
    let origin = at - point(across, height / 2.0);
    let _ = line.paint(origin, height, TextAlign::Left, None, window, cx);
}
