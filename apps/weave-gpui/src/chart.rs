// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Structured chart rendering for `DisplayFormat::Chart` and legacy
//! `DisplayFormat::Plot`, built on `lace_viz::px` models/layouts and
//! `lace_viz_gpui::px::PxStyle::from_theme`.
//!
//! We paint directly from the pure `lace_viz::px` layouts instead of wrapping
//! `lace_viz_gpui::px::ChartView` because Lace v0.5.9 has four gaps here:
//! 1. `ChartView::new` forces `LinePlot::set_interactive(true)`, so the mouse
//!    wheel over a line chart stops propagation instead of zooming the canvas.
//! 2. `LineModel::layout` and `LinePlot` drop non-finite points instead of
//!    leaving a gap, and skip single-point series.
//! 3. `ChartView` uses hardcoded CSS pixel font sizes and strokes that do not
//!    scale with the canvas zoom.
//! 4. `BoxPlot` bins continuous `(x, y)` points with numeric ticks and has no
//!    named category labels, and `HeatmapChart::resolve` rejects `NaN` cells.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::gpui::{BorderStyle, InteractiveElement as _, quad, size, transparent_black};
use gpui_kit::{
    AnyElement, App, Bounds, ContentMask, Context, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, IntoElement as _, LayoutId, MouseMoveEvent, ParentElement as _, PathBuilder, Pixels,
    Rgba, ShapedLine, SharedString, Size, StatefulInteractiveElement as _, Style, Styled as _, TextAlign,
    TextRun, Window, div, point, px, relative,
};
use lace_viz::px::layout::{
    AxisTick, ColorbarLayout, FrameLayout, FrameRequest, LegendEntry, PixelScale, Rect, ScaleType, Tooltip,
    auto_domain, format_tick, layout_colorbar, layout_frame, tooltip_at,
};
use lace_viz::px::{
    BarMode, BarModel, BarSeries, BoxModel, BoxStats, ColorRange, ColorScale, CommonOptions, Rgb,
    ScatterModel, ScatterSeries,
};
use lace_viz_gpui::px::PxStyle;
use serde_json::Value as J;
use weave_view::chart::{BarStackMode, ChartData, ChartMeta, ChartScale};

use crate::edit_buffer::FieldKey;
use crate::{Field, WeaveWindow, sel};

/// Cached parsed chart and hover state for one displayed field slot.
pub(crate) struct ChartSlot {
    raw: J,
    legacy_plot: bool,
    parsed: Result<Option<ChartData>, String>,
    /// Pointer position relative to the chart bounds, in screen pixels.
    hover: Rc<Cell<Option<[f32; 2]>>>,
    /// Where the chart was last laid out, in window pixels.
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Last tooltip text shown, so mouse-move only notifies when it changes.
    last_tip: Rc<RefCell<Option<String>>>,
}

impl Default for ChartSlot {
    fn default() -> Self {
        Self {
            raw: J::Null,
            legacy_plot: false,
            parsed: Ok(None),
            hover: Rc::default(),
            bounds: Rc::default(),
            last_tip: Rc::default(),
        }
    }
}

impl ChartSlot {
    fn sync(&mut self, value: &J, legacy_plot: bool) {
        if self.legacy_plot == legacy_plot && self.raw == *value {
            return;
        }
        self.raw = value.clone();
        self.legacy_plot = legacy_plot;
        self.parsed = if legacy_plot {
            ChartData::from_plot(value)
        } else if value.is_null() {
            Ok(None)
        } else {
            ChartData::parse(value).map(Some)
        };
        *self.last_tip.borrow_mut() = None;
    }
}

/// Renders a `DisplayFormat::Chart` or legacy `DisplayFormat::Plot` field,
/// scaled by `scale` (`z * fs` inside a node, `1.0` in a panel).
///
/// Does not attach a scroll handler, so the mouse wheel over a chart in a
/// node zooms the canvas as before.
#[allow(clippy::too_many_arguments)]
pub(crate) fn chart_box(
    id: String,
    uid: &str,
    f: &Field,
    place: &str,
    height: Pixels,
    scale: f32,
    legacy_plot: bool,
    charts: &mut std::collections::BTreeMap<FieldKey, ChartSlot>,
    cx: &mut Context<WeaveWindow>,
) -> AnyElement {
    let slot_key = FieldKey::at(uid, f.name.as_deref().unwrap_or_default(), place);
    let slot = charts.entry(slot_key).or_default();
    slot.sync(&f.value, legacy_plot);
    let parsed = slot.parsed.clone();
    let hover = slot.hover.clone();
    let bounds_cell = slot.bounds.clone();
    let last_tip = slot.last_tip.clone();
    let scale = scale.max(0.1);
    let move_hover = hover.clone();
    let move_bounds = bounds_cell.clone();
    let leave_hover = hover.clone();
    let leave_tip = last_tip.clone();
    let move_tip = last_tip.clone();
    let move_parsed = parsed.clone();

    div()
        .id(SharedString::from(id.clone()))
        .relative()
        .w_full()
        .h(height)
        .overflow_hidden()
        .border_1()
        .border_color(cx.theme().border)
        .rounded_sm()
        .debug_selector(sel(id))
        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
            if !*hovered && leave_hover.take().is_some() && leave_tip.borrow_mut().take().is_some() {
                cx.notify();
            }
        }))
        .on_mouse_move(cx.listener(move |_, ev: &MouseMoveEvent, _, cx| {
            let Some(b) = move_bounds.get() else { return };
            let lx = f32::from(ev.position.x - b.origin.x);
            let ly = f32::from(ev.position.y - b.origin.y);
            let w = f32::from(b.size.width);
            let h = f32::from(b.size.height);
            let next_hover = (lx >= 0.0 && ly >= 0.0 && lx <= w && ly <= h).then_some([lx, ly]);
            move_hover.set(next_hover);
            // Only notify when tooltip text or visibility changes.
            let next_tip = next_hover.and_then(|pt| {
                let Ok(Some(data)) = &move_parsed else { return None };
                tooltip_text_at(data, [w / scale, h / scale], [pt[0] / scale, pt[1] / scale])
            });
            let mut prev = move_tip.borrow_mut();
            if *prev != next_tip {
                *prev = next_tip;
                cx.notify();
            }
        }))
        .child(ChartElement { parsed, scale, hover, bounds_cell })
        .into_any_element()
}

struct ChartElement {
    parsed: Result<Option<ChartData>, String>,
    scale: f32,
    hover: Rc<Cell<Option<[f32; 2]>>>,
    bounds_cell: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl Element for ChartElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            size: Size { width: relative(1.0).into(), height: relative(1.0).into() },
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
        self.bounds_cell.set(Some(bounds));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let w = f32::from(bounds.size.width);
        let h = f32::from(bounds.size.height);
        if w <= 1.0 || h <= 1.0 {
            return;
        }
        let style = PxStyle::from_theme(cx.theme());
        let scale = self.scale;
        let logical = [(w / scale).max(1.0), (h / scale).max(1.0)];
        let origin = [f32::from(bounds.origin.x), f32::from(bounds.origin.y)];
        let hover = self.hover.get().map(|[x, y]| [x / scale, y / scale]);

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let mut painter = ScaledPainter {
                style: &style,
                origin,
                scale,
                clip: Rect::new(0.0, 0.0, logical[0], logical[1]),
                window,
                cx,
            };
            painter.rect(Rect::new(0.0, 0.0, logical[0], logical[1]), 0.0, style.plot.background);
            match &self.parsed {
                Ok(None) => painter.centered_message("(no data)", logical, style.muted),
                Err(msg) => painter.centered_message(msg, logical, style.foreground),
                Ok(Some(data)) => {
                    if let Err(msg) = paint_chart(data, &mut painter, logical, hover) {
                        painter.centered_message(&msg, logical, style.foreground);
                    }
                }
            }
        });
    }
}

struct ScaledPainter<'a> {
    style: &'a PxStyle,
    origin: [f32; 2],
    scale: f32,
    clip: Rect,
    window: &'a mut Window,
    cx: &'a mut App,
}

impl ScaledPainter<'_> {
    fn pt(&self, x: f32, y: f32) -> gpui_kit::Point<Pixels> {
        point(px(self.origin[0] + x * self.scale), px(self.origin[1] + y * self.scale))
    }

    fn rect(&mut self, rect: Rect, radius: f32, color: Hsla) {
        let Some(rect) = rect.intersect(self.clip) else { return };
        if rect.width <= 0.0 || rect.height <= 0.0 {
            return;
        }
        let s = self.scale;
        let r = radius.min(rect.width * 0.5).min(rect.height * 0.5).max(0.0) * s;
        let bounds = Bounds::new(self.pt(rect.x, rect.y), size(px(rect.width * s), px(rect.height * s)));
        self.window.paint_quad(quad(bounds, px(r), color, px(0.0), transparent_black(), BorderStyle::Solid));
    }

    fn outline_rect(&mut self, rect: Rect, color: Hsla, width: f32) {
        let [x0, y0, x1, y1] = [rect.x, rect.y, rect.right(), rect.bottom()];
        self.segment([x0, y0], [x1, y0], color, width);
        self.segment([x1, y0], [x1, y1], color, width);
        self.segment([x1, y1], [x0, y1], color, width);
        self.segment([x0, y1], [x0, y0], color, width);
    }

    fn segment(&mut self, a: [f32; 2], b: [f32; 2], color: Hsla, width: f32) {
        let Some((a, b)) = clip_segment(a, b, self.clip) else { return };
        let mut path = PathBuilder::stroke(px((width * self.scale).max(0.5)));
        path.move_to(self.pt(a[0], a[1]));
        path.line_to(self.pt(b[0], b[1]));
        if let Ok(path) = path.build() {
            self.window.paint_path(path, color);
        }
    }

    fn polyline(&mut self, pts: &[[f32; 2]], color: Hsla, width: f32) {
        if pts.len() < 2 {
            return;
        }
        let mut path = PathBuilder::stroke(px((width * self.scale).max(0.5)));
        let mut any = false;
        for pair in pts.windows(2) {
            if let Some((a, b)) = clip_segment(pair[0], pair[1], self.clip) {
                path.move_to(self.pt(a[0], a[1]));
                path.line_to(self.pt(b[0], b[1]));
                any = true;
            }
        }
        if any && let Ok(path) = path.build() {
            self.window.paint_path(path, color);
        }
    }

    fn circle(&mut self, center: [f32; 2], radius: f32, color: Hsla) {
        self.rect(
            Rect::new(center[0] - radius, center[1] - radius, radius * 2.0, radius * 2.0),
            radius,
            color,
        );
    }

    fn shape(&mut self, text: &str, logical_size: f32, color: Hsla) -> (ShapedLine, Pixels) {
        let text = SharedString::from(text.to_owned());
        let font_px = px((logical_size * self.scale).max(1.0));
        let mut ts = self.window.text_style();
        if let Some(family) = &self.style.plot.font_family {
            ts.font_family = family.clone();
        }
        let run = TextRun {
            len: text.len(),
            font: ts.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = self.window.text_system().shape_line(text, font_px, std::slice::from_ref(&run), None);
        (line, font_px)
    }

    fn text_at(&mut self, text: &str, x: f32, y: f32, logical_size: f32, color: Hsla) {
        let (line, font_px) = self.shape(text, logical_size, color);
        let _ = line.paint(self.pt(x, y), font_px, TextAlign::Left, None, self.window, self.cx);
    }

    fn centered_message(&mut self, text: &str, canvas: [f32; 2], color: Hsla) {
        let font = 10.5;
        let (line, font_px) = self.shape(text, font, color);
        let lw = f32::from(line.width()) / self.scale;
        let x = ((canvas[0] - lw) * 0.5).max(4.0);
        let y = ((canvas[1] - font) * 0.5).max(4.0);
        let _ = line.paint(self.pt(x, y), font_px, TextAlign::Left, None, self.window, self.cx);
    }

    fn grid(&mut self, frame: &FrameLayout) {
        let plot = frame.plot;
        if plot.width <= 0.0 || plot.height <= 0.0 {
            return;
        }
        let mut path = PathBuilder::stroke(px((1.0 * self.scale).max(0.5)));
        for tick in &frame.x_ticks {
            path.move_to(self.pt(tick.position, plot.y));
            path.line_to(self.pt(tick.position, plot.bottom()));
        }
        for tick in &frame.y_ticks {
            path.move_to(self.pt(plot.x, tick.position));
            path.line_to(self.pt(plot.right(), tick.position));
        }
        if let Ok(path) = path.build() {
            self.window.paint_path(path, self.style.plot.grid);
        }
    }

    fn chrome(
        &mut self,
        frame: &FrameLayout,
        colorbar: Option<&ColorbarLayout>,
        series_colors: &[Hsla],
        meta: &ChartMeta,
    ) {
        let plot = frame.plot;
        if plot.width > 0.0 && plot.height > 0.0 {
            let mut path = PathBuilder::stroke(px((1.0 * self.scale).max(0.5)));
            path.move_to(self.pt(plot.x, plot.y));
            path.line_to(self.pt(plot.x, plot.bottom()));
            path.line_to(self.pt(plot.right(), plot.bottom()));
            if let Ok(path) = path.build() {
                self.window.paint_path(path, self.style.plot.axis);
            }
        }
        let fs = f32::from(self.style.plot.font_size);
        let label_color = self.style.plot.label;
        for tick in &frame.x_ticks {
            let (line, font_px) = self.shape(&tick.label, fs, label_color);
            let lw = f32::from(line.width()) / self.scale;
            let _ = line.paint(
                self.pt(tick.position - lw * 0.5, plot.bottom() + 3.0),
                font_px,
                TextAlign::Left,
                None,
                self.window,
                self.cx,
            );
        }
        for tick in &frame.y_ticks {
            let (line, font_px) = self.shape(&tick.label, fs, label_color);
            let lw = f32::from(line.width()) / self.scale;
            let _ = line.paint(
                self.pt(plot.x - 6.0 - lw, tick.position - fs * 0.5),
                font_px,
                TextAlign::Left,
                None,
                self.window,
                self.cx,
            );
        }
        if let (Some(rect), Some(title)) = (frame.title, meta.title.as_deref().filter(|s| !s.is_empty())) {
            let (line, font_px) = self.shape(title, 12.0, self.style.foreground);
            let lw = f32::from(line.width()) / self.scale;
            let _ = line.paint(
                self.pt(rect.x + (rect.width - lw) * 0.5, rect.y + 3.0),
                font_px,
                TextAlign::Left,
                None,
                self.window,
                self.cx,
            );
        }
        if let (Some(rect), Some(xl)) = (frame.x_label, meta.x_label.as_deref().filter(|s| !s.is_empty())) {
            let (line, font_px) = self.shape(xl, fs, label_color);
            let lw = f32::from(line.width()) / self.scale;
            let _ = line.paint(
                self.pt(rect.x + (rect.width - lw) * 0.5, rect.y + 1.0),
                font_px,
                TextAlign::Left,
                None,
                self.window,
                self.cx,
            );
        }
        if let (Some(rect), Some(yl)) = (frame.y_label, meta.y_label.as_deref().filter(|s| !s.is_empty())) {
            self.text_at(yl, rect.x, rect.y, fs, label_color);
        }
        if let Some(legend) = &frame.legend {
            for slot in &legend.items {
                let color = series_colors
                    .get(slot.series)
                    .copied()
                    .unwrap_or_else(|| self.style.plot.palette(slot.series));
                self.rect(slot.marker, 2.0, color);
                self.text_at(&slot.label, slot.label_rect.x, slot.label_rect.y + 3.0, fs, label_color);
            }
        }
        if let Some(cb) = colorbar {
            self.colorbar(cb);
        }
    }

    fn colorbar(&mut self, cb: &ColorbarLayout) {
        let bar = cb.bar;
        for pair in cb.gradient.windows(2) {
            let (y0, c0) = pair[0];
            let (y1, _) = pair[1];
            self.rect(
                Rect::new(bar.x, y0.min(y1), bar.width, (y1 - y0).abs().max(1.0)),
                0.0,
                rgb_hsla(c0, 1.0),
            );
        }
        let label_color = self.style.plot.label;
        for tick in &cb.ticks {
            self.text_at(&tick.label, bar.right() + 4.0, tick.position - 5.0, 9.0, label_color);
        }
    }

    fn tooltip(&mut self, tip: &Tooltip) {
        let r = tip.rect;
        let s = self.scale;
        let bounds = Bounds::new(self.pt(r.x, r.y), size(px(r.width * s), px(r.height * s)));
        self.window.paint_quad(quad(
            bounds,
            px(4.0 * s),
            self.style.tooltip_bg,
            px((1.0 * s).max(0.5)),
            self.style.tooltip_border,
            BorderStyle::Solid,
        ));
        self.text_at(&tip.text, r.x + 6.0, r.y + 3.0, 10.0, self.style.tooltip_text);
    }
}

fn rgb_hsla(rgb: Rgb, alpha: f32) -> Hsla {
    Hsla::from(Rgba {
        r: f32::from(rgb.r) / 255.0,
        g: f32::from(rgb.g) / 255.0,
        b: f32::from(rgb.b) / 255.0,
        a: alpha,
    })
}

fn scale_type(s: ChartScale) -> ScaleType {
    match s {
        ChartScale::Linear => ScaleType::Linear,
        ChartScale::Log => ScaleType::Log,
    }
}

fn color_scale(name: &str) -> ColorScale {
    match name {
        "plasma" => ColorScale::Plasma,
        "inferno" => ColorScale::Inferno,
        "magma" => ColorScale::Magma,
        "cividis" => ColorScale::Cividis,
        "coolwarm" => ColorScale::Coolwarm,
        "heat" => ColorScale::Heat,
        "greys" => ColorScale::Greys,
        "turbo" => ColorScale::Turbo,
        "warm" => ColorScale::Warm,
        "cool" => ColorScale::Cool,
        "ylgnbu" => ColorScale::YlGnBu,
        "ylorrd" => ColorScale::YlOrRd,
        "rdbu" => ColorScale::RdBu,
        "spectral" => ColorScale::Spectral,
        "sinebow" => ColorScale::Sinebow,
        _ => ColorScale::Viridis,
    }
}

fn common_options(meta: &ChartMeta) -> CommonOptions {
    CommonOptions {
        title: meta.title.clone(),
        x_label: meta.x_label.clone(),
        y_label: meta.y_label.clone(),
        show_grid: true,
        show_legend: true,
        legend_position: lace_viz::px::LegendPosition::Right,
        ..CommonOptions::default()
    }
}

fn tick_counts(plot: Rect) -> (usize, usize) {
    let xt = ((plot.width / 70.0).floor() as usize).clamp(2, 10);
    let yt = ((plot.height / 40.0).floor() as usize).clamp(2, 8);
    (xt, yt)
}

fn clip_segment(from: [f32; 2], to: [f32; 2], clip: Rect) -> Option<([f32; 2], [f32; 2])> {
    let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
    let (mut t0, mut t1) = (0.0_f32, 1.0_f32);
    for (p, q) in [
        (-dx, from[0] - clip.x),
        (dx, clip.right() - from[0]),
        (-dy, from[1] - clip.y),
        (dy, clip.bottom() - from[1]),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
            continue;
        }
        let r = q / p;
        if p < 0.0 {
            if r > t1 {
                return None;
            }
            t0 = t0.max(r);
        } else {
            if r < t0 {
                return None;
            }
            t1 = t1.min(r);
        }
    }
    Some(([from[0] + t0 * dx, from[1] + t0 * dy], [from[0] + t1 * dx, from[1] + t1 * dy]))
}

/// Computes the tooltip text under `hover` (in logical pixels) without painting.
fn tooltip_text_at(data: &ChartData, canvas: [f32; 2], hover: [f32; 2]) -> Option<String> {
    match data {
        ChartData::Line { meta, series, .. } => {
            let (frame, x, y, _) = line_layout(meta, series, canvas).ok()?;
            let _ = frame;
            let mut best: Option<(f32, String)> = None;
            for (si, s) in series.iter().enumerate() {
                let name = s.name.as_deref().unwrap_or("");
                for (i, &dy) in s.y.iter().enumerate() {
                    let dx = s.x.as_ref().map_or(i as f64, |xs| xs[i]);
                    if !valid_for(dx, meta.x_scale) || !valid_for(dy, meta.y_scale) {
                        continue;
                    }
                    let [px, py] = [x.map(dx), y.map(dy)];
                    let d = (px - hover[0]).hypot(py - hover[1]);
                    if d <= 20.0 && best.as_ref().is_none_or(|(bd, _)| d < *bd) {
                        let label = if name.is_empty() {
                            format!("({}, {})", format_tick(dx), format_tick(dy))
                        } else {
                            format!("{name}: ({}, {})", format_tick(dx), format_tick(dy))
                        };
                        best = Some((d, label));
                    }
                }
                let _ = si;
            }
            best.map(|(_, s)| s)
        }
        ChartData::Scatter { meta, name, x, y, color, color_scale: cs } => {
            let model = build_scatter(meta, name.as_deref(), x, y, color.as_deref(), cs).ok()?;
            let layout = model.layout(canvas[0], canvas[1]).ok()?;
            layout.tooltip_at(hover[0], hover[1], 18.0).map(|t| t.text)
        }
        ChartData::Bar { meta, labels, series, mode } => {
            let model = build_bar(meta, labels, series, *mode).ok()?;
            let layout = model.layout(canvas[0], canvas[1]).ok()?;
            layout.tooltip_at(hover[0], hover[1]).map(|t| t.text)
        }
        ChartData::Histogram { meta, edges, counts, .. } => {
            let (_, bars) = histogram_layout(meta, edges, counts, canvas).ok()?;
            let bar = bars.iter().find(|b| b.rect.contains(hover[0], hover[1]))?;
            Some(format!("[{:.3}, {:.3}): {}", bar.lo, bar.hi, format_tick(bar.count)))
        }
        ChartData::Heatmap { meta, values, x, y, color_scale: cs } => {
            let (frame, cells, _, _) =
                heatmap_layout(meta, values, x.as_deref(), y.as_deref(), cs, canvas).ok()?;
            let _ = frame;
            let cell = cells.iter().find(|c| c.rect.contains(hover[0], hover[1]))?;
            let val = if cell.value.is_finite() { format_tick(cell.value) } else { "no data".into() };
            Some(format!("x={} y={}: {val}", format_tick(cell.x_value), format_tick(cell.y_value)))
        }
        ChartData::Box { meta, groups } => {
            let model = build_box(meta, groups).ok()?;
            let layout = model.layout(canvas[0], canvas[1]).ok()?;
            layout.tooltip_at(hover[0], hover[1]).map(|t| t.text)
        }
    }
}

fn valid_for(v: f64, scale: ChartScale) -> bool {
    v.is_finite() && (scale != ChartScale::Log || v > 0.0)
}

fn line_layout(
    meta: &ChartMeta,
    series: &[weave_view::chart::LineSeries],
    canvas: [f32; 2],
) -> Result<(FrameLayout, PixelScale, PixelScale, Vec<LegendEntry>), String> {
    let mut all_x = Vec::new();
    let mut all_y = Vec::new();
    for s in series {
        for (i, &dy) in s.y.iter().enumerate() {
            let dx = s.x.as_ref().map_or(i as f64, |xs| xs[i]);
            if valid_for(dx, meta.x_scale) && valid_for(dy, meta.y_scale) {
                all_x.push(dx);
                all_y.push(dy);
            }
        }
    }
    if all_x.is_empty() {
        return Err("No valid points to plot.".into());
    }
    let x_scale = scale_type(meta.x_scale);
    let y_scale = scale_type(meta.y_scale);
    let x_domain = auto_domain(x_scale, all_x, 0.05);
    let y_domain = auto_domain(y_scale, all_y, 0.05);
    let legend: Vec<LegendEntry> = series
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.name.as_ref().map(|label| LegendEntry { label: label.clone(), series: i }))
        .collect();
    let show_legend = series.len() > 1 || legend.iter().any(|l| !l.label.is_empty());
    let legend_slice = if show_legend { legend.as_slice() } else { &[] };
    let mut frame = layout_frame(
        FrameRequest::new(canvas[0], canvas[1])
            .labels(meta.title.as_deref(), meta.x_label.as_deref(), meta.y_label.as_deref())
            .legend(legend_slice, lace_viz::px::LegendPosition::Right),
    );
    let plot = frame.plot;
    let x = PixelScale::new(x_scale, x_domain, [plot.x, plot.right()]).map_err(|e| e.to_string())?;
    let y = PixelScale::new(y_scale, y_domain, [plot.bottom(), plot.y]).map_err(|e| e.to_string())?;
    let (xt, yt) = tick_counts(plot);
    frame.x_ticks = x.ticks(xt);
    frame.y_ticks = y.ticks(yt);
    Ok((frame, x, y, legend))
}

fn build_scatter(
    meta: &ChartMeta,
    name: Option<&str>,
    x: &[f64],
    y: &[f64],
    color: Option<&[f64]>,
    cs: &str,
) -> Result<ScatterModel, String> {
    let mut pts = Vec::new();
    let mut cols = Vec::new();
    let mut valid_x = Vec::new();
    let mut valid_y = Vec::new();
    for (i, (&dx, &dy)) in x.iter().zip(y).enumerate() {
        if valid_for(dx, meta.x_scale) && valid_for(dy, meta.y_scale) {
            pts.push((dx, dy));
            valid_x.push(dx);
            valid_y.push(dy);
            if let Some(c) = color {
                let cv = c.get(i).copied().unwrap_or(f64::NAN);
                cols.push(if cv.is_finite() { cv } else { 0.0 });
            }
        }
    }
    if pts.is_empty() {
        return Err("No valid points to plot.".into());
    }
    let xs = scale_type(meta.x_scale);
    let ys = scale_type(meta.y_scale);
    let point_colors = color.map(|_| cols);
    let mut opts = common_options(meta);
    opts.show_legend = name.is_some();
    Ok(ScatterModel {
        series: vec![ScatterSeries { label: name.map(str::to_string), points: pts, color: None }],
        options: opts,
        x_scale: xs,
        y_scale: ys,
        x_domain: auto_domain(xs, valid_x, 0.05),
        y_domain: auto_domain(ys, valid_y, 0.05),
        point_radius: 3.0,
        sizes: None,
        size_range: [2.0, 8.0],
        show_colorbar: point_colors.is_some(),
        point_colors,
        color_scale: color_scale(cs),
        color_range: ColorRange::Auto,
    })
}

fn build_bar(
    meta: &ChartMeta,
    labels: &[String],
    series: &[weave_view::chart::BarSeriesData],
    mode: BarStackMode,
) -> Result<BarModel, String> {
    let vs = scale_type(meta.y_scale);
    let mut all_vals = Vec::new();
    let mut bar_series = Vec::with_capacity(series.len());
    for s in series {
        let vals: Vec<f64> = s
            .values
            .iter()
            .map(|&v| {
                if valid_for(v, meta.y_scale) {
                    all_vals.push(v);
                    v
                } else {
                    0.0
                }
            })
            .collect();
        bar_series.push(BarSeries { label: s.name.clone(), values: vals, color: None });
    }
    if all_vals.is_empty() {
        return Err("No valid bar values to plot.".into());
    }
    let value_domain = match mode {
        BarStackMode::Stacked if !vs.requires_positive() => {
            let mut sums = Vec::new();
            for ci in 0..labels.len() {
                let (mut pos, mut neg) = (0.0, 0.0);
                for s in &bar_series {
                    let v = s.values[ci];
                    if v >= 0.0 {
                        pos += v;
                    } else {
                        neg += v;
                    }
                }
                sums.push(pos);
                sums.push(neg);
            }
            let lo = sums.iter().copied().fold(0.0_f64, f64::min);
            let hi = sums.iter().copied().fold(0.0_f64, f64::max);
            if (hi - lo).abs() <= f64::EPSILON {
                [-1.0, 1.0]
            } else {
                let pad = (hi - lo) * 0.05;
                [lo - pad, hi + pad]
            }
        }
        _ if vs.requires_positive() => auto_domain(vs, all_vals, 0.05),
        _ => {
            let lo = all_vals.iter().copied().fold(0.0_f64, f64::min);
            let hi = all_vals.iter().copied().fold(0.0_f64, f64::max);
            if (hi - lo).abs() <= f64::EPSILON {
                [-1.0, 1.0]
            } else {
                let pad = (hi - lo) * 0.05;
                [if lo < 0.0 { lo - pad } else { 0.0 }, hi + pad]
            }
        }
    };
    let mut opts = common_options(meta);
    opts.show_legend = series.len() > 1;
    Ok(BarModel {
        categories: labels.to_vec(),
        series: bar_series,
        options: opts,
        mode: match mode {
            BarStackMode::Grouped => BarMode::Grouped,
            BarStackMode::Stacked => BarMode::Stacked,
        },
        orientation: lace_viz::px::BarOrientation::Vertical,
        value_scale: vs,
        value_domain,
        bar_gap: 2.0,
        border_radius: 1.5,
    })
}

struct HistBarRect {
    rect: Rect,
    lo: f64,
    hi: f64,
    count: f64,
}

/// Layouts pre-binned histogram edges and counts directly on `lace_viz::px::layout`
/// (since `lace_viz::px` does not re-export `HistSeries` to construct `HistogramModel`).
fn histogram_layout(
    meta: &ChartMeta,
    edges: &[f64],
    counts: &[f64],
    canvas: [f32; 2],
) -> Result<(FrameLayout, Vec<HistBarRect>), String> {
    let max_y = counts.iter().copied().fold(0.0_f64, f64::max);
    let mut frame = layout_frame(FrameRequest::new(canvas[0], canvas[1]).labels(
        meta.title.as_deref(),
        meta.x_label.as_deref(),
        meta.y_label.as_deref(),
    ));
    let plot = frame.plot;
    let x_domain = [edges[0], *edges.last().unwrap_or(&(edges[0] + 1.0))];
    let y_domain = [0.0, if max_y <= 0.0 { 1.0 } else { max_y * 1.08 }];
    let x =
        PixelScale::new(ScaleType::Linear, x_domain, [plot.x, plot.right()]).map_err(|e| e.to_string())?;
    let y =
        PixelScale::new(ScaleType::Linear, y_domain, [plot.bottom(), plot.y]).map_err(|e| e.to_string())?;
    let (xt, yt) = tick_counts(plot);
    frame.x_ticks = x.ticks(xt);
    frame.y_ticks = y.ticks(yt);
    let mut bars = Vec::with_capacity(counts.len());
    for (i, &count) in counts.iter().enumerate() {
        if count <= 0.0 {
            continue;
        }
        let (lo, hi) = (edges[i], edges[i + 1]);
        let (x0, x1) = (x.map(lo), x.map(hi));
        let (y0, y1) = (y.map(0.0), y.map(count));
        if let Some(rect) =
            Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs().max(0.5), (y1 - y0).abs().max(0.5))
                .intersect(plot)
        {
            bars.push(HistBarRect { rect, lo, hi, count });
        }
    }
    Ok((frame, bars))
}

struct HeatCell {
    rect: Rect,
    x_value: f64,
    y_value: f64,
    value: f64,
    color: Option<Rgb>,
}

fn heatmap_layout(
    meta: &ChartMeta,
    values: &[Vec<f64>],
    x_opt: Option<&[f64]>,
    y_opt: Option<&[f64]>,
    cs_name: &str,
    canvas: [f32; 2],
) -> Result<(FrameLayout, Vec<HeatCell>, Option<ColorbarLayout>, bool), String> {
    let rows = values.len();
    let cols = values.first().map_or(0, Vec::len);
    if rows == 0 || cols == 0 {
        return Err("Heatmap has no cells.".into());
    }
    let xs: Vec<f64> = match x_opt {
        Some(v) => v.to_vec(),
        None => (0..cols).map(|i| i as f64).collect(),
    };
    let ys: Vec<f64> = match y_opt {
        Some(v) => v.to_vec(),
        None => (0..rows).map(|i| i as f64).collect(),
    };
    let mut zmin = f64::INFINITY;
    let mut zmax = f64::NEG_INFINITY;
    for row in values {
        for &v in row {
            if v.is_finite() {
                zmin = zmin.min(v);
                zmax = zmax.max(v);
            }
        }
    }
    let has_finite = zmin.is_finite() && zmax.is_finite();
    let cs = color_scale(cs_name);
    let color_range = if has_finite {
        ColorRange::Auto.resolve(zmin, zmax).map_err(|e| e.to_string())?
    } else {
        [0.0, 1.0]
    };
    let mut frame = layout_frame(
        FrameRequest::new(canvas[0], canvas[1])
            .labels(meta.title.as_deref(), meta.x_label.as_deref(), meta.y_label.as_deref())
            .colorbar(has_finite),
    );
    let plot = frame.plot;
    let x_scale =
        PixelScale::new(ScaleType::Linear, [xs[0] - 0.5, xs[cols - 1] + 0.5], [plot.x, plot.right()])
            .map_err(|e| e.to_string())?;
    let y_scale =
        PixelScale::new(ScaleType::Linear, [ys[0] - 0.5, ys[rows - 1] + 0.5], [plot.bottom(), plot.y])
            .map_err(|e| e.to_string())?;
    let (xt, yt) = tick_counts(plot);
    frame.x_ticks = x_scale.ticks(xt);
    frame.y_ticks = y_scale.ticks(yt);
    let span = (color_range[1] - color_range[0]).max(f64::MIN_POSITIVE);
    let cell_edge = |vals: &[f64], i: usize| -> (f64, f64) {
        let lo = if i == 0 {
            if vals.len() == 1 { vals[0] - 0.5 } else { vals[0] - (vals[1] - vals[0]) * 0.5 }
        } else {
            0.5 * (vals[i - 1] + vals[i])
        };
        let hi = if i + 1 == vals.len() {
            if vals.len() == 1 { vals[0] + 0.5 } else { vals[i] + (vals[i] - vals[i - 1]) * 0.5 }
        } else {
            0.5 * (vals[i] + vals[i + 1])
        };
        (lo, hi)
    };
    let mut cells = Vec::with_capacity(rows * cols);
    for (r, row) in values.iter().enumerate() {
        let (y0, y1) = cell_edge(&ys, r);
        let (py0, py1) = (y_scale.map(y0), y_scale.map(y1));
        for (c, &v) in row.iter().enumerate() {
            let (x0, x1) = cell_edge(&xs, c);
            let (px0, px1) = (x_scale.map(x0), x_scale.map(x1));
            let rect = Rect::new(px0.min(px1), py0.min(py1), (px1 - px0).abs(), (py1 - py0).abs());
            let color = v.is_finite().then(|| cs.map(((v - color_range[0]) / span).clamp(0.0, 1.0)));
            cells.push(HeatCell { rect, x_value: xs[c], y_value: ys[r], value: v, color });
        }
    }
    let cb = frame.colorbar.map(|bar| layout_colorbar(bar, &cs, color_range, 4, 24));
    Ok((frame, cells, cb, has_finite))
}

fn build_box(meta: &ChartMeta, groups: &[weave_view::chart::BoxGroup]) -> Result<BoxModel, String> {
    let mut boxes = Vec::with_capacity(groups.len());
    let mut vals = Vec::new();
    for (i, g) in groups.iter().enumerate() {
        vals.extend([g.min, g.q1, g.median, g.q3, g.max]);
        vals.extend(g.outliers.iter().copied());
        let outliers_low = g.outliers.iter().copied().filter(|&v| v < g.min).collect();
        let outliers_high = g.outliers.iter().copied().filter(|&v| v > g.max).collect();
        boxes.push(BoxStats {
            x: i as f64,
            q1: g.q1,
            q2: g.median,
            q3: g.q3,
            whisker_low: g.min,
            whisker_high: g.max,
            outliers_low,
            outliers_high,
        });
    }
    let n = groups.len().max(1) as f64;
    let y_domain = auto_domain(ScaleType::Linear, vals, 0.05);
    let mut opts = common_options(meta);
    opts.show_legend = false;
    Ok(BoxModel {
        boxes,
        options: opts,
        orientation: lace_viz::px::BoxPlotOrientation::Vertical,
        bins: groups.len(),
        show_outliers: true,
        box_color: None,
        median_color: None,
        whisker_color: None,
        outlier_color: None,
        box_width: 0.6,
        stroke_width: 1.5,
        outlier_radius: 2.5,
        x_domain: [-0.5, n - 0.5],
        y_domain,
    })
}

fn paint_chart(
    data: &ChartData,
    painter: &mut ScaledPainter<'_>,
    canvas: [f32; 2],
    hover: Option<[f32; 2]>,
) -> Result<(), String> {
    let full = Rect::new(0.0, 0.0, canvas[0], canvas[1]);
    let mut tip: Option<Tooltip> = None;
    match data {
        ChartData::Line { meta, series, show_points } => {
            let (frame, x, y, _) = line_layout(meta, series, canvas)?;
            painter.clip = frame.plot;
            painter.grid(&frame);
            let mut colors = Vec::with_capacity(series.len());
            for (si, s) in series.iter().enumerate() {
                let color = painter.style.plot.palette(si);
                colors.push(color);
                let mut seg = Vec::new();
                let mut single_points = Vec::new();
                for (i, &dy) in s.y.iter().enumerate() {
                    let dx = s.x.as_ref().map_or(i as f64, |xs| xs[i]);
                    if valid_for(dx, meta.x_scale) && valid_for(dy, meta.y_scale) {
                        seg.push([x.map(dx), y.map(dy)]);
                    } else if !seg.is_empty() {
                        if seg.len() == 1 {
                            single_points.push(seg[0]);
                        } else {
                            painter.polyline(&seg, color, 1.5);
                        }
                        if *show_points {
                            for p in &seg {
                                painter.circle(*p, 2.5, color);
                            }
                        }
                        seg.clear();
                    }
                }
                if !seg.is_empty() {
                    if seg.len() == 1 {
                        single_points.push(seg[0]);
                    } else {
                        painter.polyline(&seg, color, 1.5);
                    }
                    if *show_points {
                        for p in &seg {
                            painter.circle(*p, 2.5, color);
                        }
                    }
                }
                for p in single_points {
                    painter.circle(p, 2.5, color);
                }
            }
            painter.clip = full;
            painter.chrome(&frame, None, &colors, meta);
            if let Some(pt) = hover
                && let Some(text) = tooltip_text_at(data, canvas, pt)
            {
                tip = Some(tooltip_at(pt, text, canvas));
            }
        }
        ChartData::Scatter { meta, name, x, y, color, color_scale: cs } => {
            let model = build_scatter(meta, name.as_deref(), x, y, color.as_deref(), cs)?;
            let layout = model.layout(canvas[0], canvas[1]).map_err(|e| e.to_string())?;
            painter.clip = layout.frame.plot;
            painter.grid(&layout.frame);
            for m in &layout.points {
                let c = m.color.map_or_else(|| painter.style.plot.palette(m.series), |h| hex_hsla(h, 0.9));
                painter.circle(m.position, m.radius, c);
            }
            let colors = vec![painter.style.plot.palette(0)];
            painter.clip = full;
            painter.chrome(&layout.frame, layout.colorbar.as_ref(), &colors, meta);
            if let Some(pt) = hover {
                tip = layout.tooltip_at(pt[0], pt[1], 18.0);
            }
        }
        ChartData::Bar { meta, labels, series, mode } => {
            let model = build_bar(meta, labels, series, *mode)?;
            let layout = model.layout(canvas[0], canvas[1]).map_err(|e| e.to_string())?;
            painter.clip = layout.frame.plot;
            painter.grid(&layout.frame);
            for bar in &layout.bars {
                let c = painter.style.plot.palette(bar.series);
                painter.rect(bar.rect, layout.border_radius, c);
            }
            let colors: Vec<_> = (0..series.len()).map(|i| painter.style.plot.palette(i)).collect();
            painter.clip = full;
            painter.chrome(&layout.frame, None, &colors, meta);
            if let Some(pt) = hover {
                tip = layout.tooltip_at(pt[0], pt[1]);
            }
        }
        ChartData::Histogram { meta, edges, counts, .. } => {
            let (frame, bars) = histogram_layout(meta, edges, counts, canvas)?;
            painter.clip = frame.plot;
            painter.grid(&frame);
            let c = painter.style.plot.palette(0);
            for bar in &bars {
                painter.rect(bar.rect, 1.0, c);
            }
            painter.clip = full;
            painter.chrome(&frame, None, &[c], meta);
            if let Some(pt) = hover
                && let Some(bar) = bars.iter().find(|b| b.rect.contains(pt[0], pt[1]))
            {
                tip = Some(tooltip_at(
                    pt,
                    format!("[{:.3}, {:.3}): {}", bar.lo, bar.hi, format_tick(bar.count)),
                    canvas,
                ));
            }
        }
        ChartData::Heatmap { meta, values, x, y, color_scale: cs } => {
            let (frame, cells, cb, _) = heatmap_layout(meta, values, x.as_deref(), y.as_deref(), cs, canvas)?;
            painter.clip = frame.plot;
            for cell in &cells {
                if let Some(rgb) = cell.color {
                    painter.rect(cell.rect, 0.0, rgb_hsla(rgb, 1.0));
                }
            }
            painter.clip = full;
            painter.chrome(&frame, cb.as_ref(), &[], meta);
            if let Some(pt) = hover
                && let Some(text) = tooltip_text_at(data, canvas, pt)
            {
                tip = Some(tooltip_at(pt, text, canvas));
            }
        }
        ChartData::Box { meta, groups } => {
            let model = build_box(meta, groups)?;
            let mut layout = model.layout(canvas[0], canvas[1]).map_err(|e| e.to_string())?;
            // Replace numeric bin ticks with the groups' names centered on each box.
            layout.frame.x_ticks = layout
                .boxes
                .iter()
                .zip(groups.iter())
                .enumerate()
                .map(|(i, (b, g))| AxisTick {
                    value: i as f64,
                    position: b.rect.center()[0],
                    label: g.name.clone(),
                })
                .collect();
            painter.clip = layout.frame.plot;
            painter.grid(&layout.frame);
            let palette = painter.style.plot.palette(0);
            let mut fill = palette;
            fill.a *= 0.45;
            let outline = painter.style.plot.axis;
            for b in &layout.boxes {
                painter.rect(b.rect, 1.0, fill);
                painter.outline_rect(b.rect, outline, layout.stroke_width);
                painter.segment(b.median[0], b.median[1], palette, layout.stroke_width.max(1.5));
                painter.segment(b.whisker_low[0], b.whisker_low[1], outline, layout.stroke_width);
                painter.segment(b.whisker_high[0], b.whisker_high[1], outline, layout.stroke_width);
                painter.segment(b.cap_low[0], b.cap_low[1], outline, layout.stroke_width);
                painter.segment(b.cap_high[0], b.cap_high[1], outline, layout.stroke_width);
                for o in &b.outliers {
                    painter.circle(*o, layout.outlier_radius, palette);
                }
            }
            painter.clip = full;
            painter.chrome(&layout.frame, None, &[palette], meta);
            if let Some(pt) = hover {
                tip = layout.tooltip_at(pt[0], pt[1]);
            }
        }
    }
    if let Some(t) = tip {
        painter.tooltip(&t);
    }
    Ok(())
}

fn hex_hsla(hex: u32, alpha: f32) -> Hsla {
    Hsla::from(Rgba {
        r: f32::from(((hex >> 16) & 0xff) as u8) / 255.0,
        g: f32::from(((hex >> 8) & 0xff) as u8) / 255.0,
        b: f32::from((hex & 0xff) as u8) / 255.0,
        a: alpha,
    })
}
