// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A chart laid out: its frame, ticks and legend, and its data as shapes in
//! logical pixels, with no theme and no window.

use lace_viz::d3::decimate::{LinePoint, lttb_line_points};
use lace_viz::px::layout::{
    AxisTick, ColorbarLayout, FrameLayout, LegendEntry, LegendLayout, LegendPosition, LegendSlot, PixelScale,
    Rect, ScaleType, format_tick, layout_colorbar,
};
use lace_viz::px::{BoxModel, BoxStats, ColorRange, ColorScale, CommonOptions, Rgb};
use weave_protocol::chart::{BarStackMode, ChartData, ChartMeta, ChartScale};

use crate::view::{AxisKind, ChartViewState, DataBounds, cell_edge};

/// Charts smaller than this in logical pixels omit labels and legend.
const TINY_WIDTH: f32 = 120.0;
const TINY_HEIGHT: f32 = 80.0;
/// Average glyph width estimate used during pure layout (refined with shaped width during paint).
const EST_CHAR_W: f32 = 6.2;
/// Decimate contiguous sorted line segments larger than this for responsive zoom.
const DECIMATE_THRESHOLD: usize = 2_000;

// --- Frame layout -----------------------------------------------------------

#[derive(Clone, Debug)]
pub struct FrameChrome {
    pub frame: FrameLayout,
    pub meta: ChartMeta,
    pub tiny: bool,
    pub category_ticks: bool,
    pub category_slot_w: f32,
    pub hidden_flags: Vec<bool>,
}

fn is_tiny(canvas: [f32; 2]) -> bool {
    canvas[0] < TINY_WIDTH || canvas[1] < TINY_HEIGHT
}

fn build_frame(
    canvas: [f32; 2],
    meta: &ChartMeta,
    legend_entries: &[LegendEntry],
    show_colorbar: bool,
    y_tick_max_chars: usize,
) -> (FrameLayout, bool) {
    let (w, h) = (canvas[0].max(1.0), canvas[1].max(1.0));
    if is_tiny(canvas) {
        let pad = 4.0_f32.min(w * 0.1).min(h * 0.1);
        let plot = Rect::new(pad, pad, (w - pad * 2.0).max(1.0), (h - pad * 2.0).max(1.0));
        return (
            FrameLayout {
                size: [w, h],
                plot,
                title: None,
                x_label: None,
                y_label: None,
                legend: None,
                colorbar: None,
                x_ticks: Vec::new(),
                y_ticks: Vec::new(),
                annotations: Vec::new(),
            },
            true,
        );
    }

    let has_title = meta.title.as_deref().is_some_and(|s| !s.is_empty());
    let has_xl = meta.x_label.as_deref().is_some_and(|s| !s.is_empty());
    let has_yl = meta.y_label.as_deref().is_some_and(|s| !s.is_empty());

    let mut top = 8.0_f32;
    let title_rect = has_title.then(|| {
        let r = Rect::new(6.0, top, (w - 12.0).max(0.0), 17.0);
        top += 19.0;
        r
    });

    let legend = if legend_entries.len() > 1 {
        let max_w = (w - 16.0).max(40.0);
        let max_h = (h * 0.28).max(16.0);
        let row_h = 15.0_f32;
        let max_rows = ((max_h / row_h).floor() as usize).max(1);
        let mut items = Vec::new();
        let mut cx_off = 0.0_f32;
        let mut row = 0usize;
        for entry in legend_entries {
            let text_w =
                (entry.label.chars().count() as f32 * EST_CHAR_W).clamp(18.0, (max_w - 22.0).max(18.0));
            let item_w = 14.0 + text_w + 10.0;
            if cx_off > 0.0 && cx_off + item_w > max_w {
                row += 1;
                if row >= max_rows {
                    break;
                }
                cx_off = 0.0;
            }
            let avail_text = (max_w - cx_off - 14.0).max(10.0).min(text_w);
            let iy = top + row as f32 * row_h;
            items.push(LegendSlot {
                label: entry.label.clone(),
                series: entry.series,
                marker: Rect::new(8.0 + cx_off, iy + 3.0, 9.0, 9.0),
                label_rect: Rect::new(8.0 + cx_off + 12.0, iy, avail_text, row_h),
            });
            cx_off += item_w;
        }
        let used_rows = row.min(max_rows - 1) + 1;
        let lh = used_rows as f32 * row_h;
        let rect = Rect::new(8.0, top, max_w, lh);
        top += lh + 4.0;
        Some(LegendLayout { position: LegendPosition::Top, rect, items })
    } else {
        None
    };

    let y_label_rect = has_yl.then(|| {
        let r = Rect::new(8.0, top, (w - 16.0).max(0.0), 13.0);
        top += 15.0;
        r
    });

    let left = ((y_tick_max_chars as f32 * EST_CHAR_W) + 12.0).clamp(32.0, (w * 0.25).clamp(32.0, 68.0));
    let right = if show_colorbar { 62.0 } else { 10.0 };
    let bottom = 20.0 + if has_xl { 15.0 } else { 4.0 };

    let plot_w = (w - left - right).max(16.0);
    let plot_h = (h - top - bottom).max(16.0);
    let plot = Rect::new(left, top, plot_w, plot_h);

    let x_label_rect = has_xl.then(|| Rect::new(plot.x, h - 15.0, plot.width, 13.0));
    let colorbar = show_colorbar.then(|| Rect::new(plot.right() + 10.0, plot.y, 12.0, plot.height));

    (
        FrameLayout {
            size: [w, h],
            plot,
            title: title_rect,
            x_label: x_label_rect,
            y_label: y_label_rect,
            legend,
            colorbar,
            x_ticks: Vec::new(),
            y_ticks: Vec::new(),
            annotations: Vec::new(),
        },
        false,
    )
}

fn build_colorbar(bar: Rect, scale: &ColorScale, range: [f64; 2]) -> ColorbarLayout {
    let max_ticks = ((bar.height / 24.0).floor() as usize).clamp(2, 5);
    let mut cb = layout_colorbar(bar, scale, range, max_ticks, 32);
    let mut filtered = Vec::with_capacity(cb.ticks.len());
    let min_gap = 14.0_f32;
    for tick in cb.ticks {
        if tick.position < bar.y - 4.0 || tick.position > bar.bottom() + 4.0 {
            continue;
        }
        if filtered
            .iter()
            .all(|prev: &lace_viz::px::layout::ColorbarTick| (prev.position - tick.position).abs() >= min_gap)
        {
            filtered.push(tick);
        }
    }
    if filtered.len() < 2 && bar.height >= 20.0 {
        filtered = vec![
            lace_viz::px::layout::ColorbarTick { label: format_tick(range[0]), position: bar.bottom() },
            lace_viz::px::layout::ColorbarTick { label: format_tick(range[1]), position: bar.y },
        ];
    }
    if filtered.len() > 5 {
        let last = filtered.len() - 1;
        let indices: Vec<usize> = (0..5).map(|i| i * last / 4).collect();
        filtered = indices.into_iter().map(|i| filtered[i].clone()).collect();
    }
    cb.ticks = filtered;
    cb
}

pub(crate) struct PlacedXTick {
    pub x: f32,
    pub text: String,
}

pub(crate) fn fit_text_with(text: &str, max_w: f32, mut measure: impl FnMut(&str) -> f32) -> (String, f32) {
    let full_w = measure(text);
    if full_w <= max_w || text.chars().count() <= 1 {
        return (text.to_string(), full_w);
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (1usize, chars.len().saturating_sub(1));
    let mut best: Option<(String, f32)> = None;
    while lo <= hi {
        let mid = (lo + hi) / 2;
        let mut s: String = chars[..mid].iter().collect();
        s.push('…');
        let w = measure(&s);
        if w <= max_w {
            best = Some((s, w));
            lo = mid + 1;
        } else {
            if mid == 0 {
                break;
            }
            hi = mid - 1;
        }
    }
    best.unwrap_or_else(|| {
        let w = measure("…");
        ("…".to_string(), w)
    })
}

pub(crate) fn place_x_ticks(
    ticks: &[AxisTick],
    plot_width: f32,
    canvas_w: f32,
    category_ticks: bool,
    category_slot_w: f32,
    mut measure: impl FnMut(&str) -> f32,
) -> Vec<PlacedXTick> {
    if ticks.is_empty() {
        return Vec::new();
    }
    let min_x = 2.0_f32;
    let max_x = (canvas_w - 2.0).max(min_x);
    let slot_w = if category_ticks {
        category_slot_w.max(0.01)
    } else {
        (plot_width / ticks.len().max(1) as f32).max(0.01)
    };
    let min_label_w = 24.0_f32;
    let step = ((min_label_w + 4.0) / slot_w).ceil().max(1.0) as usize;
    let step = if category_ticks && step > 1 {
        let longest = ticks.iter().map(|t| t.label.as_str()).max_by_key(|l| l.chars().count());
        let full = ((longest.map_or(0.0, &mut measure) + 4.0) / slot_w).ceil() as usize;
        full.min(ticks.len() / 3).max(step)
    } else {
        step
    };
    let step = step.min(ticks.len());
    let span_w = (slot_w * step as f32 - 4.0).max(min_label_w.min(max_x - min_x));

    let mut placed = Vec::new();
    let mut prev_right = f32::NEG_INFINITY;
    for (i, tick) in ticks.iter().enumerate() {
        if i % step != 0 {
            continue;
        }
        let avail = span_w.min(max_x - min_x).max(0.0);
        let (text, lw) = fit_text_with(&tick.label, avail, &mut measure);
        let tx = (tick.position - lw * 0.5).clamp(min_x, (max_x - lw).max(min_x));
        if tx < prev_right + 3.0 {
            continue;
        }
        placed.push(PlacedXTick { x: tx, text });
        prev_right = tx + lw;
    }
    if placed.is_empty() {
        let first = &ticks[0];
        let avail = (max_x - min_x).min(plot_width.max(min_label_w)).max(1.0);
        let (text, lw) = fit_text_with(&first.label, avail, &mut measure);
        let tx = (first.position - lw * 0.5).clamp(min_x, (max_x - lw).max(min_x));
        placed.push(PlacedXTick { x: tx, text });
    }
    placed
}

fn format_bin_edge_pair(lo: f64, hi: f64) -> (String, String) {
    let a = format_tick(lo);
    let b = format_tick(hi);
    if a != b {
        return (a, b);
    }
    let diff = (hi - lo).abs();
    let mag = lo.abs().max(hi.abs()).max(f64::MIN_POSITIVE);
    if diff == 0.0 {
        return (format!("{lo:.3e}"), format!("{hi:.3e}"));
    }
    let use_sci = !(1e-3..1e6).contains(&mag);
    if use_sci {
        for p in 3..=17 {
            let sa = format!("{lo:.p$e}");
            let sb = format!("{hi:.p$e}");
            if sa != sb {
                return (sa, sb);
            }
        }
        (format!("{lo:?}"), format!("{hi:?}"))
    } else {
        let dec = ((-diff.log10()).ceil() as usize).saturating_add(1).clamp(2, 12);
        (format!("{lo:.dec$}"), format!("{hi:.dec$}"))
    }
}

fn tick_counts(plot: Rect) -> (usize, usize) {
    let xt = ((plot.width / 70.0).floor() as usize).clamp(2, 10);
    let yt = ((plot.height / 36.0).floor() as usize).clamp(2, 8);
    (xt, yt)
}

fn valid_for(v: f64, scale: ChartScale) -> bool {
    v.is_finite() && (scale != ChartScale::Log || v > 0.0)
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
        show_legend: false,
        legend_position: lace_viz::px::LegendPosition::Hidden,
        ..CommonOptions::default()
    }
}

fn max_tick_chars(ticks: &[AxisTick]) -> usize {
    ticks.iter().map(|t| t.label.chars().count()).max().unwrap_or(4).max(3)
}

fn estimate_y_ticks_chars(y_scale: ScaleType, y_domain: [f64; 2], approx_h: f32) -> usize {
    let dummy = PixelScale::new(y_scale, y_domain, [approx_h.max(20.0), 0.0]).ok();
    let yt = ((approx_h / 36.0).floor() as usize).clamp(2, 8);
    dummy.map_or(4, |s| max_tick_chars(&s.ticks(yt)))
}

fn legend_entries_for(labels: &[String], view: &ChartViewState) -> (Vec<LegendEntry>, Vec<bool>) {
    if !view.show_legend || labels.len() <= 1 {
        return (Vec::new(), labels.iter().map(|l| view.hidden_series.contains(l)).collect());
    }
    let entries =
        labels.iter().enumerate().map(|(i, label)| LegendEntry { label: label.clone(), series: i }).collect();
    let hidden = labels.iter().map(|l| view.hidden_series.contains(l)).collect();
    (entries, hidden)
}

/// Visible index range `[start, end)` for a sorted series slice, keeping one
/// neighbour on each side so polylines reach the plot edge.
fn sorted_visible_slice(x: Option<&[f64]>, len: usize, x_dom: [f64; 2]) -> (usize, usize) {
    if len == 0 {
        return (0, 0);
    }
    let [lo, hi] = [x_dom[0].min(x_dom[1]), x_dom[0].max(x_dom[1])];
    match x {
        None => {
            let start = (lo.floor() as isize - 1).clamp(0, len as isize) as usize;
            let end = (hi.ceil() as isize + 2).clamp(start as isize, len as isize) as usize;
            (start, end)
        }
        Some(xs) => {
            let start = xs.partition_point(|&v| v < lo).saturating_sub(1);
            let end = xs.partition_point(|&v| v <= hi).saturating_add(1).min(len);
            (start.min(end), end)
        }
    }
}

/// Decimates a contiguous finite segment with LTTB when large, preserving endpoints.
fn maybe_decimate(pts: Vec<LinePoint>, budget: usize) -> Vec<LinePoint> {
    if pts.len() <= DECIMATE_THRESHOLD || pts.len() <= budget {
        return pts;
    }
    lttb_line_points(&pts, budget.max(64))
}

// --- Prepared (cached, theme-independent) chart geometry --------------------

pub struct PreparedPoint {
    pub pos: [f32; 2],
    pub radius: f32,
    pub color: Option<Rgb>,
    pub tip: String,
}

pub struct PreparedBar {
    pub rect: Rect,
    pub hit_rect: Rect,
    pub series: usize,
    pub missing: bool,
    pub tip: String,
}

pub struct PreparedHistBar {
    pub rect: Rect,
    pub tip: String,
}

pub struct HeatCell {
    pub rect: Rect,
    pub color: Option<Rgb>,
    pub tip: String,
}

pub struct PreparedBox {
    pub rect: Rect,
    pub median: [[f32; 2]; 2],
    pub whisker_low: [[f32; 2]; 2],
    pub whisker_high: [[f32; 2]; 2],
    pub cap_low: [[f32; 2]; 2],
    pub cap_high: [[f32; 2]; 2],
    pub outliers: Vec<[f32; 2]>,
    pub tip: String,
}

pub enum PreparedBody {
    Line {
        segments: Vec<(usize, Vec<Vec<[f32; 2]>>)>,
        singles: Vec<(usize, Vec<[f32; 2]>)>,
        show_points: bool,
        hit_points: Vec<([f32; 2], String)>,
        all_hidden: bool,
    },
    Scatter {
        points: Vec<PreparedPoint>,
        colorbar: Option<ColorbarLayout>,
    },
    Bar {
        bars: Vec<PreparedBar>,
        border_radius: f32,
        num_series: usize,
        all_hidden: bool,
    },
    Histogram {
        bars: Vec<PreparedHistBar>,
    },
    Heatmap {
        cells: Vec<HeatCell>,
        colorbar: Option<ColorbarLayout>,
    },
    Box {
        boxes: Vec<PreparedBox>,
        stroke_width: f32,
        outlier_radius: f32,
    },
}

pub struct PreparedChart {
    pub chrome: FrameChrome,
    pub body: PreparedBody,
    pub bounds: DataBounds,
    pub x_domain: [f64; 2],
    pub y_domain: [f64; 2],
}

impl PreparedChart {
    pub fn tooltip_text_at(&self, hover: [f32; 2]) -> Option<String> {
        if !self.chrome.frame.plot.contains(hover[0], hover[1]) {
            return None;
        }
        match &self.body {
            PreparedBody::Line { hit_points, .. } => {
                let mut best: Option<(f32, &str)> = None;
                for (pt, label) in hit_points {
                    let d = (pt[0] - hover[0]).hypot(pt[1] - hover[1]);
                    if d <= 20.0 && best.is_none_or(|(bd, _)| d < bd) {
                        best = Some((d, label.as_str()));
                    }
                }
                best.map(|(_, s)| s.to_string())
            }
            PreparedBody::Scatter { points, .. } => {
                let mut best: Option<(f32, &str)> = None;
                for p in points {
                    let d = (p.pos[0] - hover[0]).hypot(p.pos[1] - hover[1]);
                    if d <= 18.0 && best.is_none_or(|(bd, _)| d < bd) {
                        best = Some((d, p.tip.as_str()));
                    }
                }
                best.map(|(_, s)| s.to_string())
            }
            PreparedBody::Bar { bars, .. } => {
                bars.iter().find(|b| b.hit_rect.contains(hover[0], hover[1])).map(|b| b.tip.clone())
            }
            PreparedBody::Histogram { bars } => {
                bars.iter().find(|b| b.rect.contains(hover[0], hover[1])).map(|b| b.tip.clone())
            }
            PreparedBody::Heatmap { cells, .. } => {
                cells.iter().find(|c| c.rect.contains(hover[0], hover[1])).map(|c| c.tip.clone())
            }
            PreparedBody::Box { boxes, .. } => boxes
                .iter()
                .find(|b| {
                    let top = b.cap_high[0][1].min(b.rect.y);
                    let bot = b.cap_low[0][1].max(b.rect.bottom());
                    hover[0] >= b.rect.x - 4.0
                        && hover[0] <= b.rect.right() + 4.0
                        && hover[1] >= top - 4.0
                        && hover[1] <= bot + 4.0
                })
                .map(|b| b.tip.clone()),
        }
    }
}

pub fn prepare_chart(
    data: &ChartData,
    line_sorted: &[bool],
    bounds: &DataBounds,
    view: &ChartViewState,
    canvas: [f32; 2],
) -> Result<PreparedChart, String> {
    let (x_domain, y_domain) = view.effective_domains(bounds);
    match data {
        ChartData::Line { meta, series, show_points } => {
            prepare_line(meta, series, line_sorted, *show_points, bounds, view, x_domain, y_domain, canvas)
        }
        ChartData::Scatter { meta, name, x, y, color, color_scale: cs } => prepare_scatter(
            meta,
            name.as_deref(),
            x,
            y,
            color.as_deref(),
            cs,
            bounds,
            x_domain,
            y_domain,
            canvas,
        ),
        ChartData::Bar { meta, labels, series, mode } => {
            prepare_bar(meta, labels, series, *mode, bounds, view, x_domain, y_domain, canvas)
        }
        ChartData::Histogram { meta, edges, counts, .. } => {
            prepare_histogram(meta, edges, counts, bounds, x_domain, y_domain, canvas)
        }
        ChartData::Heatmap { meta, values, x, y, color_scale: cs } => {
            prepare_heatmap(meta, values, x.as_deref(), y.as_deref(), cs, bounds, x_domain, y_domain, canvas)
        }
        ChartData::Box { meta, groups } => prepare_box(meta, groups, bounds, x_domain, y_domain, canvas),
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_line(
    meta: &ChartMeta,
    series: &[weave_protocol::chart::LineSeries],
    line_sorted: &[bool],
    show_points: bool,
    bounds: &DataBounds,
    view: &ChartViewState,
    x_domain: [f64; 2],
    y_domain: [f64; 2],
    canvas: [f32; 2],
) -> Result<PreparedChart, String> {
    if !bounds.has_any_data {
        return Err("No valid points to plot.".into());
    }
    let xs = scale_type(meta.x_scale);
    let ys = scale_type(meta.y_scale);
    let (legend, hidden_flags) = legend_entries_for(&bounds.legend_labels, view);
    let y_chars = estimate_y_ticks_chars(ys, y_domain, canvas[1] - 40.0);
    let (mut frame, tiny) = build_frame(canvas, meta, &legend, false, y_chars);
    let plot = frame.plot;
    let x = PixelScale::new(xs, x_domain, [plot.x, plot.right()]).map_err(|e| e.to_string())?;
    let y = PixelScale::new(ys, y_domain, [plot.bottom(), plot.y]).map_err(|e| e.to_string())?;
    if !tiny {
        let (xt, yt) = tick_counts(plot);
        frame.x_ticks = x.ticks(xt);
        frame.y_ticks = y.ticks(yt);
    }

    let budget = ((plot.width as usize) * 2).clamp(128, 4_000);
    let mut segments = Vec::with_capacity(series.len());
    let mut singles = Vec::with_capacity(series.len());
    let mut hit_points = Vec::new();
    let [xlo, xhi] = [x_domain[0].min(x_domain[1]), x_domain[0].max(x_domain[1])];

    for (si, s) in series.iter().enumerate() {
        if hidden_flags.get(si).copied().unwrap_or(false) {
            continue;
        }
        let name = s.name.as_deref().unwrap_or("");
        let is_sorted = line_sorted.get(si).copied().unwrap_or(false);
        let (start, end) = if is_sorted {
            sorted_visible_slice(s.x.as_deref(), s.y.len(), x_domain)
        } else {
            (0, s.y.len())
        };
        let mut s_segs = Vec::new();
        let mut s_singles = Vec::new();
        let mut cur: Vec<LinePoint> = Vec::new();

        let flush_seg = |cur: &mut Vec<LinePoint>,
                         s_segs: &mut Vec<Vec<[f32; 2]>>,
                         s_singles: &mut Vec<[f32; 2]>,
                         hit_points: &mut Vec<([f32; 2], String)>| {
            if cur.is_empty() {
                return;
            }
            let drawn = maybe_decimate(std::mem::take(cur), budget);
            if drawn.len() == 1 {
                let d = drawn[0];
                let pt = [x.map(d.x), y.map(d.y)];
                s_singles.push(pt);
                let label = if name.is_empty() {
                    format!("({}, {})", format_tick(d.x), format_tick(d.y))
                } else {
                    format!("{name}: ({}, {})", format_tick(d.x), format_tick(d.y))
                };
                hit_points.push((pt, label));
            } else {
                let mut px_seg = Vec::with_capacity(drawn.len());
                for d in drawn {
                    let pt = [x.map(d.x), y.map(d.y)];
                    px_seg.push(pt);
                    let label = if name.is_empty() {
                        format!("({}, {})", format_tick(d.x), format_tick(d.y))
                    } else {
                        format!("{name}: ({}, {})", format_tick(d.x), format_tick(d.y))
                    };
                    hit_points.push((pt, label));
                }
                s_segs.push(px_seg);
            }
        };

        for i in start..end {
            let dy = s.y[i];
            let dx = s.x.as_ref().map_or(i as f64, |xs| xs[i]);
            if !valid_for(dx, meta.x_scale) || !valid_for(dy, meta.y_scale) {
                flush_seg(&mut cur, &mut s_segs, &mut s_singles, &mut hit_points);
                continue;
            }
            if !is_sorted {
                // Skip completely off-screen runs while keeping one neighbour on each side.
                let in_x = dx >= xlo && dx <= xhi;
                let prev_in = i > 0 && {
                    let px_v = s.x.as_ref().map_or((i - 1) as f64, |xs| xs[i - 1]);
                    px_v.is_finite() && px_v >= xlo && px_v <= xhi
                };
                let next_in = i + 1 < s.y.len() && {
                    let nx_v = s.x.as_ref().map_or((i + 1) as f64, |xs| xs[i + 1]);
                    nx_v.is_finite() && nx_v >= xlo && nx_v <= xhi
                };
                if !in_x && !prev_in && !next_in {
                    flush_seg(&mut cur, &mut s_segs, &mut s_singles, &mut hit_points);
                    continue;
                }
            }
            cur.push(LinePoint::new(dx, dy));
        }
        flush_seg(&mut cur, &mut s_segs, &mut s_singles, &mut hit_points);
        segments.push((si, s_segs));
        singles.push((si, s_singles));
    }

    Ok(PreparedChart {
        chrome: FrameChrome {
            frame,
            meta: meta.clone(),
            tiny,
            category_ticks: false,
            category_slot_w: 0.0,
            hidden_flags,
        },
        body: PreparedBody::Line {
            segments,
            singles,
            show_points,
            hit_points,
            all_hidden: !bounds.has_visible_data,
        },
        bounds: bounds.clone(),
        x_domain,
        y_domain,
    })
}

#[allow(clippy::too_many_arguments)]
fn prepare_scatter(
    meta: &ChartMeta,
    name: Option<&str>,
    x: &[f64],
    y: &[f64],
    color: Option<&[f64]>,
    cs_name: &str,
    bounds: &DataBounds,
    x_domain: [f64; 2],
    y_domain: [f64; 2],
    canvas: [f32; 2],
) -> Result<PreparedChart, String> {
    if !bounds.has_any_data {
        return Err("No valid points to plot.".into());
    }
    let mut cmin = f64::INFINITY;
    let mut cmax = f64::NEG_INFINITY;
    if let Some(cs_vals) = color {
        for (i, (&dx, &dy)) in x.iter().zip(y).enumerate() {
            if valid_for(dx, meta.x_scale)
                && valid_for(dy, meta.y_scale)
                && let Some(&v) = cs_vals.get(i)
                && v.is_finite()
            {
                cmin = cmin.min(v);
                cmax = cmax.max(v);
            }
        }
    }
    let has_colorbar = cmin.is_finite() && cmax.is_finite();
    let cs = color_scale(cs_name);
    let color_range = if has_colorbar {
        ColorRange::Auto.resolve(cmin, cmax).map_err(|e| e.to_string())?
    } else {
        [0.0, 1.0]
    };
    let span = (color_range[1] - color_range[0]).max(f64::MIN_POSITIVE);
    let xs = scale_type(meta.x_scale);
    let ys = scale_type(meta.y_scale);
    let y_chars = estimate_y_ticks_chars(ys, y_domain, canvas[1] - 40.0);
    let (mut frame, tiny) = build_frame(canvas, meta, &[], has_colorbar, y_chars);
    let plot = frame.plot;
    let x_scale = PixelScale::new(xs, x_domain, [plot.x, plot.right()]).map_err(|e| e.to_string())?;
    let y_scale = PixelScale::new(ys, y_domain, [plot.bottom(), plot.y]).map_err(|e| e.to_string())?;
    if !tiny {
        let (xt, yt) = tick_counts(plot);
        frame.x_ticks = x_scale.ticks(xt);
        frame.y_ticks = y_scale.ticks(yt);
    }
    let prefix = name.filter(|s| !s.is_empty()).map(|s| format!("{s}: ")).unwrap_or_default();
    let mut points = Vec::new();
    for (i, (&dx, &dy)) in x.iter().zip(y).enumerate() {
        if !valid_for(dx, meta.x_scale) || !valid_for(dy, meta.y_scale) {
            continue;
        }
        // Skip points strictly outside the current view before building tooltips.
        if dx < x_domain[0] || dx > x_domain[1] || dy < y_domain[0] || dy > y_domain[1] {
            continue;
        }
        let pos = [x_scale.map(dx), y_scale.map(dy)];
        let cv = color.and_then(|c| c.get(i).copied()).filter(|v| v.is_finite());
        let mapped_color = if has_colorbar {
            cv.map(|v| cs.map(((v - color_range[0]) / span).clamp(0.0, 1.0)))
        } else {
            None
        };
        let tip = match (color.is_some(), cv) {
            (true, Some(v)) => {
                format!("{prefix}({}, {}), colour={}", format_tick(dx), format_tick(dy), format_tick(v))
            }
            (true, None) => format!("{prefix}({}, {}), colour=no data", format_tick(dx), format_tick(dy)),
            (false, _) => format!("{prefix}({}, {})", format_tick(dx), format_tick(dy)),
        };
        points.push(PreparedPoint { pos, radius: if tiny { 2.0 } else { 3.0 }, color: mapped_color, tip });
    }
    let colorbar = if tiny { None } else { frame.colorbar.map(|bar| build_colorbar(bar, &cs, color_range)) };
    Ok(PreparedChart {
        chrome: FrameChrome {
            frame,
            meta: meta.clone(),
            tiny,
            category_ticks: false,
            category_slot_w: 0.0,
            hidden_flags: Vec::new(),
        },
        body: PreparedBody::Scatter { points, colorbar },
        bounds: bounds.clone(),
        x_domain,
        y_domain,
    })
}

#[allow(clippy::too_many_arguments)]
fn prepare_bar(
    meta: &ChartMeta,
    labels: &[String],
    series: &[weave_protocol::chart::BarSeriesData],
    mode: BarStackMode,
    bounds: &DataBounds,
    view: &ChartViewState,
    x_domain: [f64; 2],
    y_domain: [f64; 2],
    canvas: [f32; 2],
) -> Result<PreparedChart, String> {
    if mode == BarStackMode::Stacked && meta.y_scale == ChartScale::Log {
        return Err("Stacked bars cannot use a logarithmic Y scale.".into());
    }
    if !bounds.has_any_data {
        return Err("No valid bar values to plot.".into());
    }
    let vs = scale_type(meta.y_scale);
    let (legend, hidden_flags) = legend_entries_for(&bounds.legend_labels, view);
    let y_chars = estimate_y_ticks_chars(vs, y_domain, canvas[1] - 40.0);
    let (mut frame, tiny) = build_frame(canvas, meta, &legend, false, y_chars);
    let plot = frame.plot;
    let x_scale =
        PixelScale::new(ScaleType::Linear, x_domain, [plot.x, plot.right()]).map_err(|e| e.to_string())?;
    let y_scale = PixelScale::new(vs, y_domain, [plot.bottom(), plot.y]).map_err(|e| e.to_string())?;

    let n_cats = labels.len();
    let vis_indices: Vec<usize> =
        (0..series.len()).filter(|&si| !hidden_flags.get(si).copied().unwrap_or(false)).collect();
    let first = ((x_domain[0] + 0.5).floor() as isize).clamp(0, n_cats.saturating_sub(1) as isize) as usize;
    let last = ((x_domain[1] - 0.5).ceil() as isize).clamp(first as isize, n_cats.saturating_sub(1) as isize)
        as usize;
    let vis_cats = (last + 1).saturating_sub(first).max(1);
    let slot_w = plot.width / vis_cats as f32;

    if !tiny {
        let (_, yt) = tick_counts(plot);
        frame.y_ticks = y_scale.ticks(yt);
        frame.x_ticks = (first..=last)
            .filter_map(|ci| {
                let l = labels.get(ci)?;
                Some(AxisTick { value: ci as f64, position: x_scale.map(ci as f64), label: l.clone() })
            })
            .collect();
    }

    let mut bars = Vec::new();
    let baseline_val = if vs.requires_positive() { y_domain[0] } else { 0.0 };
    if !vis_indices.is_empty() && n_cats > 0 {
        for ci in first..=last {
            let cat_name = labels.get(ci).map(String::as_str).unwrap_or("");
            let cat_left = x_scale.map(ci as f64 - 0.5);
            let cat_right = x_scale.map(ci as f64 + 0.5);
            let cat_w = (cat_right - cat_left).abs();
            let group_w = (cat_w * 0.8).max(1.0);
            let group_left = (cat_left + cat_right - group_w) * 0.5;
            match mode {
                BarStackMode::Grouped => {
                    let n_s = vis_indices.len();
                    let gap = if group_w > (n_s as f32 * 4.0) { 2.0 } else { 0.0 };
                    let sub_w = ((group_w - gap * (n_s.saturating_sub(1) as f32)) / n_s as f32).max(1.0);
                    for (pos_i, &si) in vis_indices.iter().enumerate() {
                        let s = &series[si];
                        let raw_v = s.values.get(ci).copied().unwrap_or(f64::NAN);
                        let missing = !valid_for(raw_v, meta.y_scale);
                        let rx = group_left + pos_i as f32 * (sub_w + gap);
                        let s_name = s.name.as_deref().unwrap_or("");
                        let val_text = if missing { "no data".to_string() } else { format_tick(raw_v) };
                        let tip = if series.len() > 1 && !s_name.is_empty() {
                            format!("{cat_name} ({s_name}): {val_text}")
                        } else {
                            format!("{cat_name}: {val_text}")
                        };
                        if missing {
                            let rect = Rect::new(rx, plot.bottom(), sub_w, 0.0);
                            let hit_rect = Rect::new(rx, plot.y, sub_w.max(4.0), plot.height);
                            bars.push(PreparedBar { rect, hit_rect, series: si, missing: true, tip });
                        } else {
                            let y0 = y_scale.map(baseline_val);
                            let y1 = y_scale.map(raw_v);
                            let rect = Rect::new(rx, y0.min(y1), sub_w, (y1 - y0).abs().max(0.5));
                            bars.push(PreparedBar { rect, hit_rect: rect, series: si, missing: false, tip });
                        }
                    }
                }
                BarStackMode::Stacked => {
                    let mut pos_base = 0.0_f64;
                    let mut neg_base = 0.0_f64;
                    for &si in &vis_indices {
                        let s = &series[si];
                        let raw_v = s.values.get(ci).copied().unwrap_or(f64::NAN);
                        let missing = !valid_for(raw_v, meta.y_scale);
                        let s_name = s.name.as_deref().unwrap_or("");
                        let val_text = if missing { "no data".to_string() } else { format_tick(raw_v) };
                        let tip = if series.len() > 1 && !s_name.is_empty() {
                            format!("{cat_name} ({s_name}): {val_text}")
                        } else {
                            format!("{cat_name}: {val_text}")
                        };
                        if missing {
                            let rect = Rect::new(group_left, plot.bottom(), group_w, 0.0);
                            let hit_rect = Rect::new(group_left, plot.y, group_w.max(4.0), plot.height);
                            bars.push(PreparedBar { rect, hit_rect, series: si, missing: true, tip });
                        } else {
                            let (lo, hi) = if raw_v >= 0.0 {
                                let b = pos_base;
                                pos_base += raw_v;
                                (b, pos_base)
                            } else {
                                let b = neg_base;
                                neg_base += raw_v;
                                (b, neg_base)
                            };
                            let y0 = y_scale.map(lo);
                            let y1 = y_scale.map(hi);
                            let rect = Rect::new(group_left, y0.min(y1), group_w, (y1 - y0).abs().max(0.5));
                            bars.push(PreparedBar { rect, hit_rect: rect, series: si, missing: false, tip });
                        }
                    }
                }
            }
        }
    }

    Ok(PreparedChart {
        chrome: FrameChrome {
            frame,
            meta: meta.clone(),
            tiny,
            category_ticks: true,
            category_slot_w: slot_w,
            hidden_flags,
        },
        body: PreparedBody::Bar {
            bars,
            border_radius: 1.5,
            num_series: series.len(),
            all_hidden: !bounds.has_visible_data,
        },
        bounds: bounds.clone(),
        x_domain,
        y_domain,
    })
}

fn prepare_histogram(
    meta: &ChartMeta,
    edges: &[f64],
    counts: &[f64],
    bounds: &DataBounds,
    x_domain: [f64; 2],
    y_domain: [f64; 2],
    canvas: [f32; 2],
) -> Result<PreparedChart, String> {
    let y_chars = estimate_y_ticks_chars(ScaleType::Linear, y_domain, canvas[1] - 40.0);
    let (mut frame, tiny) = build_frame(canvas, meta, &[], false, y_chars);
    let plot = frame.plot;
    let x =
        PixelScale::new(ScaleType::Linear, x_domain, [plot.x, plot.right()]).map_err(|e| e.to_string())?;
    let y =
        PixelScale::new(ScaleType::Linear, y_domain, [plot.bottom(), plot.y]).map_err(|e| e.to_string())?;
    if !tiny {
        let (xt, yt) = tick_counts(plot);
        frame.x_ticks = x.ticks(xt);
        frame.y_ticks = y.ticks(yt);
    }
    let mut bars = Vec::with_capacity(counts.len());
    for (i, &count) in counts.iter().enumerate() {
        if count <= 0.0 {
            continue;
        }
        let (lo, hi) = (edges[i], edges[i + 1]);
        if hi < x_domain[0] || lo > x_domain[1] {
            continue;
        }
        let (x0, x1) = (x.map(lo), x.map(hi));
        let (y0, y1) = (y.map(0.0), y.map(count));
        let raw_w = (x1 - x0).abs();
        let (bx, bw) =
            if raw_w > 4.0 { (x0.min(x1) + 0.5, raw_w - 1.0) } else { (x0.min(x1), raw_w.max(0.5)) };
        if let Some(rect) = Rect::new(bx, y0.min(y1), bw, (y1 - y0).abs().max(0.5)).intersect(plot) {
            let (ls, hs) = format_bin_edge_pair(lo, hi);
            bars.push(PreparedHistBar { rect, tip: format!("[{ls}, {hs}): {}", format_tick(count)) });
        }
    }
    Ok(PreparedChart {
        chrome: FrameChrome {
            frame,
            meta: meta.clone(),
            tiny,
            category_ticks: false,
            category_slot_w: 0.0,
            hidden_flags: Vec::new(),
        },
        body: PreparedBody::Histogram { bars },
        bounds: bounds.clone(),
        x_domain,
        y_domain,
    })
}

#[allow(clippy::too_many_arguments)]
fn prepare_heatmap(
    meta: &ChartMeta,
    values: &[Vec<f64>],
    x_opt: Option<&[f64]>,
    y_opt: Option<&[f64]>,
    cs_name: &str,
    bounds: &DataBounds,
    x_domain: [f64; 2],
    y_domain: [f64; 2],
    canvas: [f32; 2],
) -> Result<PreparedChart, String> {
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
    let y_chars = estimate_y_ticks_chars(ScaleType::Linear, y_domain, canvas[1] - 40.0);
    let (mut frame, tiny) = build_frame(canvas, meta, &[], has_finite, y_chars);
    let plot = frame.plot;
    let x_scale =
        PixelScale::new(ScaleType::Linear, x_domain, [plot.x, plot.right()]).map_err(|e| e.to_string())?;
    let y_scale =
        PixelScale::new(ScaleType::Linear, y_domain, [plot.y, plot.bottom()]).map_err(|e| e.to_string())?;
    if !tiny {
        let (xt, yt) = tick_counts(plot);
        frame.x_ticks = if matches!(bounds.x_kind, AxisKind::Category { .. }) {
            let first = ((x_domain[0] + 0.5).floor() as isize).clamp(0, cols as isize - 1) as usize;
            let last =
                ((x_domain[1] - 0.5).ceil() as isize).clamp(first as isize, cols as isize - 1) as usize;
            let step = ((last - first + 1) / xt.max(1)).max(1);
            (first..=last)
                .step_by(step)
                .map(|c| AxisTick { value: c as f64, position: x_scale.map(c as f64), label: format!("{c}") })
                .collect()
        } else {
            x_scale.ticks(xt)
        };
        frame.y_ticks = if matches!(bounds.y_kind, AxisKind::Category { .. }) {
            let first = ((y_domain[0] + 0.5).floor() as isize).clamp(0, rows as isize - 1) as usize;
            let last =
                ((y_domain[1] - 0.5).ceil() as isize).clamp(first as isize, rows as isize - 1) as usize;
            let step = ((last - first + 1) / yt.max(1)).max(1);
            (first..=last)
                .step_by(step)
                .map(|r| AxisTick { value: r as f64, position: y_scale.map(r as f64), label: format!("{r}") })
                .collect()
        } else {
            y_scale.ticks(yt)
        };
    }
    let span = (color_range[1] - color_range[0]).max(f64::MIN_POSITIVE);
    let mut cells = Vec::new();
    for (r, row) in values.iter().enumerate() {
        let (y0, y1) = cell_edge(&ys, r);
        if y1 < y_domain[0] || y0 > y_domain[1] {
            continue;
        }
        let (py0, py1) = (y_scale.map(y0), y_scale.map(y1));
        for (c, &v) in row.iter().enumerate() {
            let (x0, x1) = cell_edge(&xs, c);
            if x1 < x_domain[0] || x0 > x_domain[1] {
                continue;
            }
            let (px0, px1) = (x_scale.map(x0), x_scale.map(x1));
            let rect = Rect::new(px0.min(px1), py0.min(py1), (px1 - px0).abs(), (py1 - py0).abs());
            let color = v.is_finite().then(|| cs.map(((v - color_range[0]) / span).clamp(0.0, 1.0)));
            let val = if v.is_finite() { format_tick(v) } else { "no data".into() };
            let tip = format!("x={} y={}: {val}", format_tick(xs[c]), format_tick(ys[r]));
            cells.push(HeatCell { rect, color, tip });
        }
    }
    let colorbar = if tiny { None } else { frame.colorbar.map(|bar| build_colorbar(bar, &cs, color_range)) };
    Ok(PreparedChart {
        chrome: FrameChrome {
            frame,
            meta: meta.clone(),
            tiny,
            category_ticks: matches!(bounds.x_kind, AxisKind::Category { .. }),
            category_slot_w: if cols > 0 {
                plot.width / ((x_domain[1] - x_domain[0]).max(1.0) as f32)
            } else {
                0.0
            },
            hidden_flags: Vec::new(),
        },
        body: PreparedBody::Heatmap { cells, colorbar },
        bounds: bounds.clone(),
        x_domain,
        y_domain,
    })
}

fn prepare_box(
    meta: &ChartMeta,
    groups: &[weave_protocol::chart::BoxGroup],
    bounds: &DataBounds,
    x_domain: [f64; 2],
    y_domain: [f64; 2],
    canvas: [f32; 2],
) -> Result<PreparedChart, String> {
    let mut box_stats = Vec::with_capacity(groups.len());
    for (i, g) in groups.iter().enumerate() {
        let outliers_low = g.outliers.iter().copied().filter(|&v| v < g.min).collect();
        let outliers_high = g.outliers.iter().copied().filter(|&v| v > g.max).collect();
        box_stats.push(BoxStats {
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
    let y_chars = estimate_y_ticks_chars(ScaleType::Linear, y_domain, canvas[1] - 40.0);
    let (mut frame, tiny) = build_frame(canvas, meta, &[], false, y_chars);
    let plot = frame.plot;
    let model = BoxModel {
        boxes: box_stats,
        options: common_options(meta),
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
        x_domain,
        y_domain,
    };
    let layout = model.layout(plot.width, plot.height).map_err(|e| e.to_string())?;
    let y_scale =
        PixelScale::new(ScaleType::Linear, y_domain, [plot.bottom(), plot.y]).map_err(|e| e.to_string())?;
    let sx = if layout.frame.plot.width > 0.0 { plot.width / layout.frame.plot.width } else { 1.0 };
    let sy = if layout.frame.plot.height > 0.0 { plot.height / layout.frame.plot.height } else { 1.0 };
    let tx = |p: [f32; 2]| {
        [plot.x + (p[0] - layout.frame.plot.x) * sx, plot.y + (p[1] - layout.frame.plot.y) * sy]
    };
    let vis_count = (x_domain[1] - x_domain[0]).max(1.0) as f32;
    let slot_w = plot.width / vis_count;
    let mut boxes = Vec::new();
    let mut x_ticks = Vec::new();
    for (i, (b, g)) in layout.boxes.into_iter().zip(groups.iter()).enumerate() {
        let idx = i as f64;
        if idx + 0.5 < x_domain[0] || idx - 0.5 > x_domain[1] {
            continue;
        }
        let rx = plot.x + (b.rect.x - layout.frame.plot.x) * sx;
        let ry = plot.y + (b.rect.y - layout.frame.plot.y) * sy;
        let rect = Rect::new(rx, ry, b.rect.width * sx, b.rect.height * sy);
        let tip = format!(
            "{}: min={} q1={} med={} q3={} max={}",
            g.name,
            format_tick(g.min),
            format_tick(g.q1),
            format_tick(g.median),
            format_tick(g.q3),
            format_tick(g.max)
        );
        x_ticks.push(AxisTick { value: idx, position: rect.center()[0], label: g.name.clone() });
        boxes.push(PreparedBox {
            rect,
            median: [tx(b.median[0]), tx(b.median[1])],
            whisker_low: [tx(b.whisker_low[0]), tx(b.whisker_low[1])],
            whisker_high: [tx(b.whisker_high[0]), tx(b.whisker_high[1])],
            cap_low: [tx(b.cap_low[0]), tx(b.cap_low[1])],
            cap_high: [tx(b.cap_high[0]), tx(b.cap_high[1])],
            outliers: b.outliers.into_iter().map(tx).collect(),
            tip,
        });
    }
    if !tiny {
        let (_, yt) = tick_counts(plot);
        frame.y_ticks = y_scale.ticks(yt);
        frame.x_ticks = x_ticks;
    }
    Ok(PreparedChart {
        chrome: FrameChrome {
            frame,
            meta: meta.clone(),
            tiny,
            category_ticks: true,
            category_slot_w: slot_w,
            hidden_flags: Vec::new(),
        },
        body: PreparedBody::Box {
            boxes,
            stroke_width: layout.stroke_width,
            outlier_radius: layout.outlier_radius,
        },
        bounds: bounds.clone(),
        x_domain,
        y_domain,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use weave_protocol::chart::{BarSeriesData, BoxGroup, LineSeries};

    fn test_bounds(data: &ChartData) -> DataBounds {
        DataBounds::compute(data, &BTreeSet::new())
    }

    #[test]
    fn heatmap_row_zero_is_at_top_and_outer_edges_match_block_centres() {
        let meta = ChartMeta::default();
        let values = vec![vec![0.0, 1.0], vec![2.0, 3.0]];
        let xs = [4.5, 14.5];
        let ys = [4.5, 14.5];
        let data = ChartData::Heatmap {
            meta: meta.clone(),
            values: values.clone(),
            x: Some(xs.to_vec()),
            y: Some(ys.to_vec()),
            color_scale: "viridis".into(),
        };
        let b = test_bounds(&data);
        let p =
            prepare_heatmap(&meta, &values, Some(&xs), Some(&ys), "viridis", &b, b.x, b.y, [300.0, 200.0])
                .unwrap();
        let PreparedBody::Heatmap { cells, colorbar } = p.body else { panic!("expected heatmap") };
        assert!(cells[0].rect.y < cells[2].rect.y, "row 0 must be above row 1");
        let plot = p.chrome.frame.plot;
        let x_scale = PixelScale::new(
            ScaleType::Linear,
            [cell_edge(&xs, 0).0, cell_edge(&xs, xs.len() - 1).1],
            [plot.x, plot.right()],
        )
        .unwrap();
        assert!((x_scale.map(-0.5) - plot.x).abs() < 1e-3);
        assert!((x_scale.map(19.5) - plot.right()).abs() < 1e-3);
        assert!((cells[0].rect.x - plot.x).abs() < 1e-3);
        assert!((cells[1].rect.right() - plot.right()).abs() < 1e-3);
        assert!(p.chrome.frame.x_ticks.iter().any(|t| t.value >= 10.0), "{:?}", p.chrome.frame.x_ticks);
        let cb = colorbar.expect("colorbar");
        assert!((cb.bar.y - p.chrome.frame.plot.y).abs() < 1e-3);
        assert!((cb.bar.height - p.chrome.frame.plot.height).abs() < 1e-3);
        assert!(cb.ticks.len() <= 5);
    }

    #[test]
    fn scatter_missing_color_is_excluded_from_range_and_tooltip() {
        let meta = ChartMeta::default();
        let x = [1.0, 2.0, 3.0];
        let y = [1.0, 2.0, 3.0];
        let color = [10.0, f64::NAN, 20.0];
        let data = ChartData::Scatter {
            meta: meta.clone(),
            name: None,
            x: x.to_vec(),
            y: y.to_vec(),
            color: Some(color.to_vec()),
            color_scale: "viridis".into(),
        };
        let b = test_bounds(&data);
        let p = prepare_scatter(&meta, None, &x, &y, Some(&color), "viridis", &b, b.x, b.y, [300.0, 200.0])
            .unwrap();
        let PreparedBody::Scatter { points, colorbar } = p.body else { panic!("expected scatter") };
        assert!(points[0].color.is_some());
        assert!(points[1].color.is_none(), "missing colour must not become 0");
        assert!(points[1].tip.contains("no data"), "{}", points[1].tip);
        let cb = colorbar.expect("colorbar");
        assert!(cb.ticks.iter().all(|t| !t.label.eq("0")), "missing colour must not move range to 0");
    }

    #[test]
    fn bar_missing_tooltip_says_no_data_and_stacked_log_errors() {
        let meta = ChartMeta::default();
        let labels = vec!["A".into(), "B".into()];
        let series = vec![BarSeriesData { name: Some("S".into()), values: vec![f64::NAN, 5.0] }];
        let data = ChartData::Bar {
            meta: meta.clone(),
            labels: labels.clone(),
            series: series.clone(),
            mode: BarStackMode::Grouped,
        };
        let b = test_bounds(&data);
        let v = ChartViewState::default();
        let p = prepare_bar(&meta, &labels, &series, BarStackMode::Grouped, &b, &v, b.x, b.y, [300.0, 200.0])
            .unwrap();
        let PreparedBody::Bar { bars, .. } = p.body else { panic!("expected bar") };
        let missing = bars.iter().find(|b| b.missing).expect("missing bar slot");
        assert!(missing.tip.contains("no data") && !missing.tip.contains(": 0"), "{}", missing.tip);

        let log_meta = ChartMeta { y_scale: ChartScale::Log, ..Default::default() };
        assert!(
            prepare_bar(&log_meta, &labels, &series, BarStackMode::Stacked, &b, &v, b.x, b.y, [300.0, 200.0])
                .is_err()
        );
    }

    #[test]
    fn histogram_tooltip_distinguishes_tiny_and_close_edges_and_gaps_wide_bars() {
        let (a, b) = format_bin_edge_pair(1e-9, 2e-9);
        assert_ne!(a, b);
        let (c, d) = format_bin_edge_pair(1e9, 1e9 + 1e-7);
        assert_ne!(c, d);
        let meta = ChartMeta::default();
        let edges = [1e-9, 2e-9, 3e-9];
        let counts = [2.0, 4.0];
        let data = ChartData::Histogram {
            meta: meta.clone(),
            name: None,
            edges: edges.to_vec(),
            counts: counts.to_vec(),
        };
        let bd = test_bounds(&data);
        let p = prepare_histogram(&meta, &edges, &counts, &bd, bd.x, bd.y, [300.0, 200.0]).unwrap();
        let PreparedBody::Histogram { bars } = p.body else { panic!("expected hist") };
        assert!(!bars[0].tip.contains("[0.000, 0.000)"), "{}", bars[0].tip);
        assert!(bars[1].rect.x - bars[0].rect.right() >= 0.9, "wide bars need 1 px gap");
    }

    #[test]
    fn single_line_omits_legend_and_multi_places_legend_above_plot() {
        let meta = ChartMeta { y_label: Some("Voltage".into()), ..Default::default() };
        let v = ChartViewState::default();
        let one = vec![LineSeries { name: Some("S1".into()), x: None, y: vec![1.0, 2.0, 3.0] }];
        let d1 = ChartData::Line { meta: meta.clone(), series: one.clone(), show_points: false };
        let b1 = test_bounds(&d1);
        let p1 = prepare_line(&meta, &one, &[true], false, &b1, &v, b1.x, b1.y, [260.0, 180.0]).unwrap();
        assert!(p1.chrome.frame.legend.is_none(), "single line needs no legend");
        let yl = p1.chrome.frame.y_label.expect("y label");
        assert!(yl.bottom() <= p1.chrome.frame.plot.y + 1.0);
        assert!(p1.chrome.frame.plot.x < 70.0);

        let two = vec![
            LineSeries { name: Some("A".into()), x: None, y: vec![1.0, 2.0] },
            LineSeries { name: Some("B".into()), x: None, y: vec![2.0, 3.0] },
        ];
        let d2 = ChartData::Line { meta: meta.clone(), series: two.clone(), show_points: false };
        let b2 = test_bounds(&d2);
        let p2 =
            prepare_line(&meta, &two, &[true, true], false, &b2, &v, b2.x, b2.y, [260.0, 180.0]).unwrap();
        let leg = p2.chrome.frame.legend.expect("multi-series legend");
        assert!(leg.rect.bottom() <= p2.chrome.frame.plot.y + 1.0, "legend must sit above plot");
    }

    #[test]
    fn tiny_chart_omits_labels_and_legend() {
        let meta = ChartMeta {
            title: Some("T".into()),
            x_label: Some("X".into()),
            y_label: Some("Y".into()),
            ..Default::default()
        };
        let two = vec![
            LineSeries { name: Some("A".into()), x: None, y: vec![1.0, 2.0] },
            LineSeries { name: Some("B".into()), x: None, y: vec![2.0, 3.0] },
        ];
        let d = ChartData::Line { meta: meta.clone(), series: two.clone(), show_points: false };
        let b = test_bounds(&d);
        let v = ChartViewState::default();
        let p = prepare_line(&meta, &two, &[true, true], false, &b, &v, b.x, b.y, [100.0, 60.0]).unwrap();
        assert!(p.chrome.tiny);
        assert!(p.chrome.frame.title.is_none());
        assert!(p.chrome.frame.x_label.is_none());
        assert!(p.chrome.frame.y_label.is_none());
        assert!(p.chrome.frame.legend.is_none());
        assert!(p.chrome.frame.x_ticks.is_empty());
        assert!(p.chrome.frame.y_ticks.is_empty());
    }

    #[test]
    fn narrow_category_labels_never_disappear_overlap_or_overflow() {
        let canvas_w = 300.0_f32;
        let plot_x = 40.0_f32;
        let plot_w = 240.0_f32;
        let char_w = 6.2_f32;
        let measure = |s: &str| s.chars().count() as f32 * char_w;

        for (count, names) in [
            (3usize, vec!["January".to_string(), "February".to_string(), "March".to_string()]),
            (40usize, (0..40).map(|i| format!("Category {i}")).collect()),
            (500usize, (0..500).map(|i| format!("VeryLongItemName{i}")).collect()),
        ] {
            let slot_w = plot_w / count as f32;
            let ticks: Vec<AxisTick> = names
                .iter()
                .enumerate()
                .map(|(i, label)| AxisTick {
                    value: i as f64,
                    position: plot_x + (i as f32 + 0.5) * slot_w,
                    label: label.clone(),
                })
                .collect();
            let placed = place_x_ticks(&ticks, plot_w, canvas_w, true, slot_w, measure);
            assert!(!placed.is_empty(), "must never drop all labels for {count} categories");
            if count == 3 {
                assert_eq!(placed.len(), 3, "3 wide categories should all show");
            }
            if count == 40 {
                assert!(placed.len() >= 3, "{}", placed.len());
                assert!(placed.iter().all(|t| !t.text.contains('…')), "thinned names are whole");
            }
            let mut prev_right = f32::NEG_INFINITY;
            for item in &placed {
                let width = measure(&item.text);
                assert!(item.x >= 2.0 - 1e-3, "left overflow for {count}: {:?}", item.x);
                assert!(
                    item.x + width <= canvas_w - 2.0 + 1e-3,
                    "right overflow for {count}: {} + {} > {}",
                    item.x,
                    width,
                    canvas_w - 2.0
                );
                assert!(item.x >= prev_right + 2.9, "overlap for {count}: {} < {}", item.x, prev_right);
                prev_right = item.x + width;
            }
        }

        let meta = ChartMeta::default();
        let groups = vec![
            BoxGroup {
                name: "VeryLongGroupAlpha".into(),
                min: 0.0,
                q1: 1.0,
                median: 2.0,
                q3: 3.0,
                max: 4.0,
                outliers: vec![],
            },
            BoxGroup {
                name: "VeryLongGroupBeta".into(),
                min: 1.0,
                q1: 2.0,
                median: 3.0,
                q3: 4.0,
                max: 5.0,
                outliers: vec![],
            },
        ];
        let d = ChartData::Box { meta: meta.clone(), groups: groups.clone() };
        let b = test_bounds(&d);
        let p = prepare_box(&meta, &groups, &b, b.x, b.y, [180.0, 120.0]).unwrap();
        assert!(p.chrome.category_ticks);
        assert!(p.chrome.category_slot_w > 0.0);
    }

    #[test]
    fn hidden_series_keep_legend_and_sorted_culling_keeps_edge_neighbours() {
        let meta = ChartMeta::default();
        let two = vec![
            LineSeries { name: Some("A".into()), x: None, y: vec![0.0, 1.0, 2.0, 3.0, 4.0] },
            LineSeries { name: Some("B".into()), x: None, y: vec![10.0, 11.0, 12.0, 13.0, 14.0] },
        ];
        let d = ChartData::Line { meta: meta.clone(), series: two.clone(), show_points: false };
        let mut v = ChartViewState::default();
        v.toggle_series("A");
        v.toggle_series("B");
        let b = DataBounds::compute(&d, &v.hidden_series);
        let p = prepare_line(&meta, &two, &[true, true], false, &b, &v, b.x, b.y, [260.0, 180.0]).unwrap();
        let leg = p.chrome.frame.legend.expect("legend stays when everything is hidden");
        assert_eq!(leg.items.len(), 2);
        let PreparedBody::Line { all_hidden, .. } = p.body else { panic!() };
        assert!(all_hidden);

        let (start, end) = sorted_visible_slice(Some(&[0.0, 1.0, 2.0, 3.0, 4.0]), 5, [1.5, 2.5]);
        assert_eq!((start, end), (1, 4), "one neighbour on each side");
    }

    #[test]
    #[ignore = "manual timing measurement"]
    fn bench_100k_line_zoom_under_8ms() {
        use std::time::Instant;
        let meta = ChartMeta::default();
        let ys: Vec<f64> = (0..100_000).map(|i| (i as f64 * 0.001).sin()).collect();
        let data = ChartData::Line {
            meta,
            series: vec![LineSeries { name: Some("s1".into()), x: None, y: ys }],
            show_points: false,
        };
        let bounds = DataBounds::compute(&data, &BTreeSet::new());
        let mut view = ChartViewState::default();
        let t0 = Instant::now();
        let _ = prepare_chart(&data, &[true], &bounds, &view, [400.0, 240.0]).unwrap();
        let full_ms = t0.elapsed().as_secs_f64() * 1000.0;
        view.set_x(Some([20_000.0, 40_000.0]));
        let t1 = Instant::now();
        let _ = prepare_chart(&data, &[true], &bounds, &view, [400.0, 240.0]).unwrap();
        let zoom_ms = t1.elapsed().as_secs_f64() * 1000.0;
        eprintln!("CHART_100K full={full_ms:.2}ms zoom={zoom_ms:.2}ms");
    }
}
