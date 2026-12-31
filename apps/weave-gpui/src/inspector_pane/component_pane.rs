// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A control a plugin describes (`weave-control-view-1`), drawn with Lace's
//! widgets: its parts in rows, columns, groups, sections and tabs.
//!
//! It keeps no value. Every place draws the canvas's one form of the node,
//! with what is being dragged and which sections are open in it, so a node,
//! its inspector and its mirrors show the same. The parts that hold no others
//! are as tall as [`leaf_height`] says, the number the canvas measured the
//! node with.

use weave_view::component::{
    Align, COLUMN_GAP, Edit, Env, FOOT, GROUP_PAD, Measure, NodeSource, Part, PartKind, Place, ROW_GAP, TABS,
    TITLE, Tone, gap_above, is_shown, leaf_height, page_of, switch_text,
};

use lace_widgets::controls::{
    Dial, Interaction, ProgressRing, Segmented, Slider, Switch, TabPosition, Tag, Tone as LaceTone,
    frame_box, tab_div,
};
use lace_widgets::{LaceStyle, State, glyph};

use super::component_parts::{Component, Inks, Shown, Values, number_range, number_value};
use super::*;

/// `series-1` to `series-8`: the wires of these port types, which are far
/// apart in every theme.
const SERIES: [&str; 8] = ["float", "bool", "int", "image", "string", "list", "dict", "color"];

/// What a part's container says of it.
#[derive(Clone, Copy)]
struct Within {
    row: bool,
    /// Whether everything around it can be used.
    on: bool,
}

/// How a component is asked to draw a part: its field, id and state.
struct Bound {
    field: Field,
    id: String,
}

impl Component<'_> {
    /// Control *name*, greyed out unless *on*, and the id of its *what*.
    fn bound(&self, name: &str, what: &str, on: bool) -> Option<Bound> {
        let mut field = self.values.form.get(name)?.clone();
        field.enabled &= on;
        Some(Bound { field, id: format!("{}/{name}:{what}", self.id) })
    }

    fn icon(&self, name: &str, ink: Hsla) -> AnyElement {
        let size = px(16.0 * self.k);
        match icons::widget_icon(name) {
            Some(svg) => gpui_kit::svg().data(svg).flex_none().size(size).text_color(ink).into_any_element(),
            None => div().flex_none().size(size).into_any_element(),
        }
    }

    /// Sends view state *name* of this component to *value*.
    fn set_state(&self, emit: &Emitter, name: &str, value: J) -> impl Fn(&mut App) + 'static {
        let (emit, uid, control, name) =
            (emit.clone(), self.uid.to_string(), self.control.to_string(), name.to_string());
        move |cx| {
            let (uid, control, name) = (uid.clone(), control.clone(), name.clone());
            emit.emit(InspectorCommand::ViewState { uid, control, name, value: value.clone() }, cx);
        }
    }
}

/// The title row of a section or group, clipped to one line.
fn title(text: String, height: Pixels) -> gpui_kit::Div {
    div().h(height).flex().items_center().min_w_0().truncate().child(SharedString::from(text))
}

/// One line of text in a box *height* tall.
fn line(text: String, ink: Hsla, height: Pixels) -> gpui_kit::Div {
    div().min_w_0().truncate().line_height(height).text_color(ink).child(SharedString::from(text))
}

/// Text *t* cut short in its box, shown whole on hover.
fn tipped(id: String, t: String, el: gpui_kit::Div) -> AnyElement {
    if t.chars().count() <= SHORT_VALUE {
        return el.into_any_element();
    }
    el.id(SharedString::from(id)).hint(t).into_any_element()
}

impl Inks {
    fn of(ctx: &InspectorCtx<'_>, style: &LaceStyle, node: bool, cx: &App) -> Self {
        let (theme, kit) = (ctx.theme, cx.theme());
        let text = if node { hsla(theme.body_text) } else { kit.foreground };
        let muted = if node {
            hsla(mix_rgb(theme.body_text, theme.body_bg, 0.55, 255))
        } else {
            kit.muted_foreground
        };
        Inks {
            text,
            muted,
            accent: hsla(style.pal(State::NORMAL).accent),
            surface: hsla(style.pal(State::NORMAL).base),
            border: hsla(lace_widgets::style::rules::frame_line(style, State::NORMAL)),
            success: kit.success,
            warning: kit.warning,
            danger: kit.danger,
            series: SERIES.iter().map(|t| hsla(theme.port_color(t))).collect(),
        }
    }
}

/// Draws a control as its ordinary row, its caption in a column this wide.
/// Whoever shows the component hands it in: the node and the panel have rows
/// of their own.
pub(super) type Rows<'r> = dyn FnMut(&mut RenderCx<'_, '_, '_>, &Field, Pixels) -> Option<AnyElement> + 'r;

/// Field *target* drawn from its view: nothing when it has none, or when
/// the shell draws its kind itself.
pub(super) fn component(
    paint: &mut RenderCx<'_, '_, '_>,
    target: FieldRef<'_>,
    shown: Shown<'_>,
    rows: &mut Rows<'_>,
) -> Option<AnyElement> {
    let (uid, f) = (target.uid, target.f);
    let view = f.component.clone()?;
    if paint.ctx.extensions.has_control_renderer(&f.kind) {
        return None;
    }
    let canvas = paint.ctx.canvas;
    let node = canvas.graph.nodes.get(uid)?;
    let mut form = canvas.form(uid)?;
    for field in &mut form.fields {
        field.enabled &= !field.name.as_deref().is_some_and(|name| field_wired(canvas, uid, name));
    }
    let control = f.name.as_deref().unwrap_or(&f.kind);
    // Only what the view reads: a drawing's closures keep a copy.
    let named = view.uses.iter().filter_map(|u| Some((u.name.clone(), node.displays.get(&u.name)?.clone())));
    let values = Rc::new(Values {
        displays: named.collect(),
        state: canvas.view_state(uid, control).cloned().unwrap_or_default(),
        place: if shown.node { Place::Node } else { Place::Panel },
        view: view.clone(),
        form,
    });
    let k = shown.zoom * paint.ctx.font_scale;
    let accent = (shown.node || paint.ctx.panel_accent).then(|| paint.ctx.theme.header(node.color));
    ensure_lace(paint.ctx.theme, paint.cx);
    let style = paint.cx.global::<LaceStyle>().scaled(k);
    let style = accent.map_or_else(|| style.clone(), |a| style.accented(a));
    let inks = Inks::of(paint.ctx, &style, shown.node, paint.cx);
    let id = if shown.node { format!("node-field:{uid}:{control}") } else { panel_field_id(f, shown.prefix) };
    let metrics = canvas.metrics;
    let size = |f: &Field| (metrics.row_height(f.row_size()), f.widget_width(metrics.form_char));
    let source = NodeSource { form: &values.form, displays: &values.displays };
    let env = Env::new(&view, &source, &values.state, values.place);
    let measure = Measure {
        form: &values.form,
        env: &env,
        field_row: metrics.field_row,
        ch: metrics.form_char,
        field: &size,
    };
    let c = Component {
        uid,
        control,
        place: target.place,
        shown,
        id: &id,
        values: &values,
        env: &env,
        measure: &measure,
        k,
        inks: &inks,
        style: &style,
    };
    let root = component_part(paint, &c, rows, &view.root, Within { row: false, on: f.enabled }, px(0.0));
    let (release, out, cancel) = (paint.ctx.emit.clone(), paint.ctx.emit.clone(), paint.ctx.emit.clone());
    Some(
        div()
            .w_full()
            .min_w_0()
            .flex_none()
            .overflow_hidden()
            .pb(px(FOOT as f32 * k))
            .when(shown.node, |d| d.text_size(px(12.0 * k)))
            .text_color(inks.text)
            .debug_selector(sel(id.clone()))
            // Whatever the pointer dragged here, or in another place,
            // ends when it lets go, wherever that is.
            .on_mouse_up(MouseButton::Left, move |_, _, cx| release.emit(InspectorCommand::EndDrag, cx))
            .on_mouse_up_out(MouseButton::Left, move |_, _, cx| out.emit(InspectorCommand::EndDrag, cx))
            .on_key_down(move |ev, _, cx| {
                if ev.keystroke.key.as_str() == "escape" {
                    cancel.emit(InspectorCommand::CancelDrag, cx);
                }
            })
            .children(root)
            .into_any_element(),
    )
}

/// Parts under each other.
fn component_stack(
    paint: &mut RenderCx<'_, '_, '_>,
    c: &Component<'_>,
    rows: &mut Rows<'_>,
    parts: &[Part],
    on: bool,
) -> gpui_kit::Div {
    let stack_fields: Vec<Field> = parts
        .iter()
        .filter(|p| is_shown(p, &c.values.form, c.env))
        .filter_map(|p| match &p.kind {
            PartKind::Field(name) => {
                let mut f = c.values.form.get(name)?.clone();
                (f.owned, f.component) = (false, None);
                Some(f)
            }
            _ => None,
        })
        .collect();
    let column = if stack_fields.is_empty() {
        px(0.0)
    } else {
        let size = if c.shown.node {
            px(12.0 * c.k)
        } else {
            px(paint.cx.global::<lace_widgets::LaceStyle>().font_size)
        };
        caption_column(&stack_fields, size, paint.ctx.font, paint.window)
    };
    let mut col = div().flex().flex_col().w_full().min_w_0();
    let mut prev = None;
    for part in parts {
        let Some(built) = component_part(paint, c, rows, part, Within { row: false, on }, column) else {
            continue;
        };
        // A panel's field rows have no room of their own.
        let gap = if c.shown.node || prev.is_none() { gap_above(prev, part) } else { COLUMN_GAP };
        prev = Some(part);
        col = col.child(div().w_full().min_w_0().flex_none().pt(px(gap as f32 * c.k)).child(built));
    }
    col
}

/// Part *part*, or nothing when it is not shown.
fn component_part(
    paint: &mut RenderCx<'_, '_, '_>,
    c: &Component<'_>,
    rows: &mut Rows<'_>,
    part: &Part,
    within: Within,
    column: Pixels,
) -> Option<AnyElement> {
    if !is_shown(part, &c.values.form, c.env) {
        return None;
    }
    let on = within.on && c.env.holds(part.enabled.as_ref());
    let body = match &part.kind {
        PartKind::Column(parts) => component_stack(paint, c, rows, parts, on).into_any_element(),
        PartKind::Row(parts) => {
            let mut row = div().flex().items_center().w_full().min_w_0().gap(px(ROW_GAP as f32 * c.k));
            for p in parts {
                row = row.children(component_part(paint, c, rows, p, Within { row: true, on }, px(0.0)));
            }
            row.into_any_element()
        }
        PartKind::Group { title: text, children } => {
            let stack = component_stack(paint, c, rows, children, on);
            div()
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .child(title(c.env.text(text), px(TITLE as f32 * c.k)))
                // The outline is inside the room for it.
                .child(
                    frame_box(c.style, State::NORMAL.with_disabled(!on))
                        .w_full()
                        .min_w_0()
                        .p(px((GROUP_PAD as f32 * c.k - 1.0).max(0.0)))
                        .child(stack),
                )
                .into_any_element()
        }
        PartKind::Section { title: text, open, children } => {
            let is_open = c.env.is_on(open);
            let head = section_head(paint, c, c.env.text(text), open, is_open);
            let stack = is_open.then(|| component_stack(paint, c, rows, children, on));
            let gap = px(COLUMN_GAP as f32 * c.k);
            div()
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .child(head)
                .children(stack.map(|s| s.pt(gap)))
                .into_any_element()
        }
        PartKind::Tabs { bind, pages } => {
            let page = page_of(pages.len(), c.env, bind);
            let bar = tab_row(paint, c, bind, pages.iter().map(|(t, _)| c.env.text(t)).collect(), page);
            let stack = pages.get(page).map(|(_, parts)| component_stack(paint, c, rows, parts, on));
            div()
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .gap(px(COLUMN_GAP as f32 * c.k))
                .child(bar)
                .children(stack)
                .into_any_element()
        }
        PartKind::Field(name) => component_field(paint, c, rows, name, on, column)?,
        leaf => component_leaf(paint, c, part, leaf, on)?,
    };
    Some(placed(paint, c, part, body, within))
}

/// Control *name* as its ordinary row.
fn component_field(
    paint: &mut RenderCx<'_, '_, '_>,
    c: &Component<'_>,
    rows: &mut Rows<'_>,
    name: &str,
    on: bool,
    column: Pixels,
) -> Option<AnyElement> {
    let mut f = c.values.form.get(name)?.clone();
    // The row it gave up to the component is drawn in it; a component in
    // a component is not.
    (f.owned, f.component) = (false, None);
    f.enabled &= on;
    let column = if f32::from(column) > 0.0 {
        column
    } else {
        let size = if c.shown.node {
            px(12.0 * c.k)
        } else {
            px(paint.cx.global::<lace_widgets::LaceStyle>().font_size)
        };
        caption_column(std::slice::from_ref(&f), size, paint.ctx.font, paint.window)
    };
    rows(paint, &f, column)
}

/// *body* in its container: its share of a row, where it sits, its hint, and
/// the menu of the control it shows.
fn placed(
    paint: &RenderCx<'_, '_, '_>,
    c: &Component<'_>,
    part: &Part,
    body: AnyElement,
    within: Within,
) -> AnyElement {
    let k = c.k;
    let bound = match &part.kind {
        PartKind::Edit { bind, .. } => Some(bind.as_str()),
        PartKind::Button { press } => Some(press.as_str()),
        PartKind::Field(name) => Some(name.as_str()),
        _ => None,
    };
    let texts = matches!(part.kind, PartKind::Label(_) | PartKind::Value(_) | PartKind::Tag { .. });
    let holds = !part.children().is_empty();
    let mut place = div().min_w_0();
    if let Some(h) = leaf_height(&part.kind) {
        place = place.h(px(h as f32 * k)).flex().items_center();
    }
    if within.row {
        place = if part.grow > 0.0 {
            let mut place = place.flex_basis(px(0.0));
            place.style().flex_grow = Some(part.grow as f32);
            place
        } else if texts {
            // As wide as it is, and cut short when there is no room.
            place.flex_initial()
        } else if holds || bound.is_some_and(|_| matches!(part.kind, PartKind::Field(_))) {
            place.flex_1()
        } else {
            place.flex_none().w(px(c.measure.leaf_width(&part.kind) as f32 * c.shown.zoom))
        };
        if part.grow <= 0.0 {
            place = match part.align {
                Align::Start => place,
                Align::Center => place.mx_auto(),
                Align::End => place.ml_auto(),
            };
        }
    } else {
        place = place.w_full();
    }
    place = match part.align {
        Align::Start => place,
        Align::Center => place.justify_center(),
        Align::End => place.justify_end(),
    };
    if let Some(name) = bound {
        let (emit, uid, name) = (paint.ctx.emit.clone(), c.uid.to_string(), name.to_string());
        let shown_in = c.place.to_string();
        place = place.on_mouse_down(MouseButton::Right, move |_, _, cx| {
            let (uid, name, place) = (uid.clone(), name.clone(), shown_in.clone());
            emit.emit(InspectorCommand::FieldMenu { uid, name, place, without: None }, cx);
        });
    }
    let place = place.child(body);
    // Its own hint, or the control's.
    let own = bound.and_then(|name| c.values.form.get(name)).map(|f| f.tooltip.clone());
    match part.tooltip.clone().or(own).filter(|t| !t.is_empty()) {
        Some(tip) => {
            place.id(SharedString::from(format!("{}/{}:place", c.id, part.id))).hint(tip).into_any_element()
        }
        None => place.into_any_element(),
    }
}

/// How wide a section's chevron is when it points down.
const CHEVRON: f32 = 8.0;

/// A section's title with the chevron that opens it, as Lace's group boxes
/// have.
fn section_head(
    paint: &mut RenderCx<'_, '_, '_>,
    c: &Component<'_>,
    text: String,
    bind: &str,
    open: bool,
) -> AnyElement {
    let id = format!("{}/{bind}:section", c.id);
    let element = ElementId::Name(SharedString::from(id.clone()));
    let ix =
        Interaction::new(element.clone(), paint.window, paint.cx).focusable(&element, paint.window, paint.cx);
    let s = ix.state(paint.window, paint.cx);
    let ink = if s.hovered || s.pressed || s.has_focus() { c.inks.text } else { c.inks.muted };
    let ring = if s.has_focus() { c.inks.accent } else { gpui_kit::transparent_black() };
    let dir = if open { glyph::Dir::Down } else { glyph::Dir::Right };
    let k = c.k;
    let toggle = c.set_state(&paint.ctx.emit, bind, json!(!open));
    // Its left edge stands where the captions of the other rows start, open
    // or closed. The glyph is centred in its box and half as wide as high
    // when it points right; the ring's border takes one pixel.
    let inset = if open { 0.0 } else { CHEVRON / 4.0 };
    let chevron = canvas(
        |_, _, _| (),
        move |mut b, (), window, _| {
            b.origin.x -= px(inset * k + 1.0);
            glyph::paint_chevron_at(window, b, dir, ink, CHEVRON, k);
        },
    );
    let head = div()
        .id(element)
        .flex()
        .items_center()
        .gap(px(6.0 * k))
        .h(px(TITLE as f32 * k))
        .w_full()
        .min_w_0()
        .rounded(px(c.style.control_radius))
        .border_1()
        .border_color(ring)
        .cursor_pointer()
        .debug_selector(sel(id))
        .child(chevron.flex_none().w(px(CHEVRON * k)).h(px(14.0 * k)))
        .child(div().flex_initial().min_w_0().truncate().child(SharedString::from(text)))
        .child(div().flex_1().min_w_0().child(form_line(c.inks.text)));
    ix.bind(head, false).on_click(move |_, _, cx| toggle(cx)).into_any_element()
}

/// A row of tabs in Lace's own look, in the size of the place.
fn tab_row(
    paint: &mut RenderCx<'_, '_, '_>,
    c: &Component<'_>,
    bind: &str,
    titles: Vec<String>,
    current: usize,
) -> AnyElement {
    let k = c.k;
    let mut bar = div().flex().items_center().w_full().min_w_0().overflow_hidden().h(px(TABS as f32 * k));
    if c.style.pill_tabs {
        bar = bar.gap(px(3.0 * k));
    }
    for (i, text) in titles.into_iter().enumerate() {
        let id = format!("{}/{bind}:tab{i}", c.id);
        let element = ElementId::Name(SharedString::from(id.clone()));
        let ix = Interaction::new(element.clone(), paint.window, paint.cx).focusable(
            &element,
            paint.window,
            paint.cx,
        );
        let s = State { selected: i == current, ..ix.state(paint.window, paint.cx) };
        let pick = c.set_state(&paint.ctx.emit, bind, json!(i));
        let tab = tab_div(c.style, s, TabPosition::North)
            .id(element)
            .h(px((TABS as f32 - 2.0) * k))
            .px(px(10.0 * k))
            .cursor_pointer()
            .debug_selector(sel(id))
            .child(SharedString::from(text));
        bar = bar.child(ix.bind(tab, false).on_click(move |_, _, cx| pick(cx)));
    }
    bar.into_any_element()
}

/// A part that holds no others.
fn component_leaf(
    paint: &mut RenderCx<'_, '_, '_>,
    c: &Component<'_>,
    part: &Part,
    kind: &PartKind,
    on: bool,
) -> Option<AnyElement> {
    let k = c.k;
    let height = px(leaf_height(kind).unwrap_or(0.0) as f32 * k);
    Some(match kind {
        PartKind::Label(text) | PartKind::Value(text) => {
            let text = c.env.text(text);
            let ink = if on && matches!(kind, PartKind::Value(_)) { c.inks.text } else { c.inks.muted };
            tipped(format!("{}/{}:text", c.id, part.id), text.clone(), line(text, ink, height))
        }
        PartKind::Icon(name) => c.icon(name, if on { c.inks.text } else { c.inks.muted }),
        PartKind::Tag { text, tone } => tag(c, c.env.text(text), *tone, on),
        PartKind::Progress { value, from, ring } => {
            let span = from.1 - from.0;
            let share =
                if span == 0.0 { 0.0 } else { ((c.env.number(value) - from.0) / span).clamp(0.0, 1.0) };
            if *ring {
                ProgressRing::new(share).size(48.0 * c.k).into_any_element()
            } else {
                div().w_full().child(ProgressBar::new(share * 100.0).disabled(!on)).into_any_element()
            }
        }
        PartKind::Separator => form_line(c.inks.text).into_any_element(),
        PartKind::Edit { edit, bind } => return component_edit(paint, c, part, (*edit, bind), on),
        PartKind::Button { press } => {
            let Bound { field, id } = c.bound(press, "press", on)?;
            let target = FieldRef { uid: c.uid, f: &field, place: c.place };
            let (text, icon) = (field.caption_text(), ButtonIcon::of_action(&field));
            let button = if c.shown.node {
                node_button(id.clone(), &text, icon, k)
            } else {
                lace_button_with(id.clone(), &text, icon)
            };
            let button = press_button(paint.ctx, target, button).fill();
            div().w_full().h(px(24.0 * k)).debug_selector(sel(id)).child(button).into_any_element()
        }
        PartKind::Draw(drawing) => drawn_pane::drawing(paint, c, part.id, drawing, on),
        _ => return None,
    })
}

/// Lace's tag, in the size of the place: its own is in fixed pixels.
fn tag(c: &Component<'_>, text: String, tone: Tone, on: bool) -> AnyElement {
    let lace = match tone {
        Tone::Neutral => LaceTone::Neutral,
        Tone::Accent => LaceTone::Accent,
        Tone::Success => LaceTone::Success,
        Tone::Warning => LaceTone::Warning,
        Tone::Danger => LaceTone::Danger,
    };
    if (c.k - 1.0).abs() < 1e-3 {
        return Tag::new(text).tone(lace).disabled(!on).into_any_element();
    }
    let s = State::NORMAL.with_disabled(!on);
    let look = lace_widgets::style::tones::tag(c.style, s, lace, false);
    let k = c.k;
    div()
        .flex()
        .flex_initial()
        .items_center()
        .min_w_0()
        .h(px(22.0 * k))
        .px(px(6.0 * k))
        .rounded(px(c.style.control_radius.min(6.0 * k)))
        .when_some(look.fill, |d, f| d.bg(hsla(f)))
        .border_1()
        .border_color(hsla(look.line))
        .text_size(px(c.style.font_size))
        .line_height(px((22.0 * k - 2.0).max(1.0)))
        .text_color(hsla(look.text))
        .child(div().min_w_0().truncate().child(SharedString::from(text)))
        .into_any_element()
}

/// A control edited as *edit*: Lace's widget for it, or the row's own
/// builders.
fn component_edit(
    paint: &mut RenderCx<'_, '_, '_>,
    c: &Component<'_>,
    part: &Part,
    (edit, bind): (Edit, &str),
    on: bool,
) -> Option<AnyElement> {
    let what = match edit {
        Edit::Slider => "slider",
        Edit::Dial => "dial",
        Edit::Number => "number",
        Edit::CheckBox => "toggle",
        Edit::Switch => "switch",
        Edit::Choice => "select",
        Edit::Segmented => "segments",
        Edit::Text => "input",
    };
    let Bound { field: f, id } = c.bound(bind, what, on)?;
    let f = &f;
    let target = FieldRef { uid: c.uid, f, place: c.place };
    let widget = SharedString::from(format!("{id}:widget"));
    let emit = &paint.ctx.emit;
    // What a slider or dial does: it moves the drag the press began.
    let slide = {
        let (emit, uid, field) = (emit.clone(), c.uid.to_string(), f.clone());
        move |v: f64, _: &mut Window, cx: &mut App| {
            let value = number_value(&field, v);
            emit.emit(InspectorCommand::Slide { uid: uid.clone(), field: field.clone(), value }, cx);
        }
    };
    let begin = {
        let (emit, uid, commit) = (emit.clone(), c.uid.to_string(), part.commit);
        move |cx: &mut App| emit.emit(InspectorCommand::BeginDrag { uid: uid.clone(), commit }, cx)
    };
    let now = f.value.as_f64().unwrap_or(0.0);
    let el = match edit {
        Edit::Slider => {
            let (min, max, step) = number_range(f)?;
            let end = emit.clone();
            let slider = Slider::new(widget, now)
                .range(min, max)
                .steps(step, (max - min) / 10.0)
                .disabled(!f.enabled)
                .on_drag(
                    move |down, _, cx| {
                        if down { begin(cx) } else { end.emit(InspectorCommand::EndDrag, cx) }
                    },
                )
                .on_change(slide);
            div().w_full().child(slider)
        }
        Edit::Dial => {
            let (min, max, step) = number_range(f)?;
            let live = f.enabled;
            // Lace's dial moves by whole numbers: it counts steps.
            let dial = Dial::new(widget, now / step)
                .range(min / step, max / step)
                .diameter(52.0 * c.k)
                .disabled(!live)
                .on_change(move |steps, window, cx| slide(steps * step, window, cx));
            // It says nothing of its press: this hears it first.
            div().size(px(52.0 * c.k)).flex_none().child(dial).capture_any_mouse_down(move |ev, _, cx| {
                if live && ev.button == MouseButton::Left {
                    begin(cx);
                }
            })
        }
        Edit::Number => div().w_full().h(px(24.0 * c.k)).child(InspectorPanel::spin_box(
            paint,
            widget.to_string(),
            target,
        )),
        Edit::CheckBox => div().child(check_box(emit, target, widget.to_string(), &switch_text(f))),
        Edit::Switch => {
            let (emit, uid, field) = (emit.clone(), c.uid.to_string(), f.clone());
            div().child(
                Switch::new(widget)
                    .checked(f.value.as_bool().unwrap_or(false))
                    .label(switch_text(f))
                    .disabled(!f.enabled)
                    .on_change(move |v, _, cx| {
                        let (uid, field) = (uid.clone(), field.clone());
                        emit.emit(InspectorCommand::SetParam { uid, field, value: json!(v) }, cx);
                    }),
            )
        }
        Edit::Choice | Edit::Segmented => {
            let Widget::Choice { items } = &f.widget else { return None };
            let row = div().w_full().h(px(24.0 * c.k));
            if edit == Edit::Choice {
                row.child(combo_box(emit, target, widget.to_string(), items).fill())
            } else {
                let (emit, uid, field) = (emit.clone(), c.uid.to_string(), f.clone());
                let current = f.value.as_u64().map(|i| i as usize);
                row.child(
                    Segmented::new(widget, items.iter().map(|(t, _)| SharedString::from(t.clone())))
                        .selected(current)
                        .full_width()
                        .disabled(!f.enabled)
                        .on_select(move |i, _, cx| {
                            if current != Some(i) {
                                let (uid, field) = (uid.clone(), field.clone());
                                emit.emit(InspectorCommand::SetParam { uid, field, value: json!(i) }, cx);
                            }
                        }),
                )
            }
        }
        Edit::Text => {
            let row = div().w_full().h(px(24.0 * c.k));
            if f.is_column_chooser() {
                row.child(column_picker::column_combo(f, format!("{widget}:combo"), target.setter(emit)))
            } else if f.enabled {
                let state = paint.ctx.edits.input_for(c.uid, f, c.place, paint.window, paint.cx);
                row.child(line_edit(widget.to_string(), &state, true).fill())
            } else {
                row.child(line(input_text(f), c.inks.muted, px(24.0 * c.k)))
            }
        }
    };
    Some(el.debug_selector(sel(id)).into_any_element())
}
