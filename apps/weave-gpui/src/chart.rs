// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Structured chart rendering for `DisplayFormat::Chart` and legacy
//! `DisplayFormat::Plot`, built on `lace_viz::px` models/layouts,
//! `lace_viz_gpui::px::PxStyle::from_theme`, and pure interaction state in
//! [`crate::chart_view`].
//!
//! We paint directly from pure `lace_viz::px` models and scales instead of
//! wrapping `lace_viz_gpui::px::ChartView` because Lace v0.5.10 has five gaps:
//! 1. `ChartView::new` forces `LinePlot::set_interactive(true)`, so the mouse
//!    wheel over a line chart stops propagation instead of zooming the canvas.
//! 2. `LineModel::layout` and `LinePlot` drop non-finite points instead of
//!    leaving a gap, and skip single-point series.
//! 3. `ChartView` uses hardcoded CSS pixel font sizes and strokes that do not
//!    scale with the canvas zoom.
//! 4. `BoxPlot` bins continuous `(x, y)` points with numeric ticks and has no
//!    named category labels, and `HeatmapChart::resolve` rejects `NaN` cells.
//! 5. `lace_viz::px` does not re-export `HistSeries`, so pre-binned histograms
//!    cannot construct `HistogramModel` directly.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::gpui::{BorderStyle, CursorStyle, InteractiveElement as _, quad, size, transparent_black};
use gpui_kit::{
    AnyElement, App, Bounds, ContentMask, Context, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, IntoElement as _, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement as _, PathBuilder, PinchEvent, Pixels, Rgba, ScrollDelta, ScrollEvent,
    ShapedLine, SharedString, Size, StatefulInteractiveElement as _, Style, Styled as _, TextAlign, TextRun,
    Window, div, point, px, relative,
};
use lace_viz::d3::decimate::{LinePoint, lttb_line_points};
use lace_viz::px::interaction::MIN_BOX_ZOOM_PIXELS;
use lace_viz::px::layout::{
    AxisTick, ColorbarLayout, FrameLayout, LegendEntry, LegendLayout, LegendPosition, LegendSlot, PixelScale,
    Rect, ScaleType, Tooltip, format_tick, layout_colorbar, tooltip_at,
};
use lace_viz::px::{BoxModel, BoxStats, ColorRange, ColorScale, CommonOptions, Rgb};
use lace_viz_gpui::px::PxStyle;
use serde_json::Value as J;
use weave_view::chart::{BarStackMode, ChartData, ChartMeta, ChartScale};

use crate::chart_view::{
    self, ActiveDrag, AxisKind, ChartCursor, ChartMenuCommand, ChartMenuInfo, ChartViewState, ChartZone,
    DataBounds, PlotRect, cell_edge,
};

/// Charts smaller than this in logical pixels omit labels and legend.
const TINY_WIDTH: f32 = 120.0;
const TINY_HEIGHT: f32 = 80.0;
/// Average glyph width estimate used during pure layout (refined with shaped width during paint).
const EST_CHAR_W: f32 = 6.2;
/// Smooth-scroll pixels per wheel notch.
const WHEEL_NOTCH_PX: f32 = 40.0;
/// Decimate contiguous sorted line segments larger than this for responsive zoom.
const DECIMATE_THRESHOLD: usize = 2_000;

/// Events a chart reports back to its host window (keeping `chart.rs` free of
/// imports from `menu` or `inspector_pane`).
#[derive(Clone, Debug)]
pub(crate) enum ChartEvent {
    /// A click (< 4 px) on an inactive node chart made it active.
    Activate,
    /// A pointer drag started inside this chart (window tracks move/release outside).
    DragStarted,
    /// A pointer drag ended inside this chart.
    DragFinished,
    /// Right button pressed over the chart; carries the read-only menu snapshot.
    RightClick(ChartMenuInfo),
}

/// Cached parsed chart, per-series sorted flags, layout, and per-place pointer state.
pub(crate) struct ChartSlot {
    raw: J,
    legacy_plot: bool,
    data_gen: u64,
    parsed: Rc<Result<Option<ChartData>, String>>,
    /// Cached per-series sorted flags for line charts (computed once on data sync).
    line_sorted: Rc<Vec<bool>>,
    /// Cached data bounds keyed by `(data_gen, view_hidden_rev)`.
    bounds_cache: Rc<RefCell<Option<CachedBounds>>>,
    cache: Rc<RefCell<Option<CachedLayout>>>,
    /// Pointer position relative to the chart bounds, in screen pixels.
    hover: Rc<Cell<Option<[f32; 2]>>>,
    /// Where the chart was last laid out, in window pixels.
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Scale last used when painting (`z * fs` inside a node, `1.0` in a panel).
    last_scale: Rc<Cell<f32>>,
    /// Last tooltip text shown, so mouse-move only notifies when it changes.
    last_tip: Rc<RefCell<Option<String>>>,
    /// Active drag gesture on this place.
    drag: Rc<RefCell<Option<ActiveDrag>>>,
    /// Pointer down position on an inactive node chart, for click-to-activate.
    pending_activate: Rc<Cell<Option<[f32; 2]>>>,
    /// Current cursor shape requested by this place.
    cursor: Rc<Cell<ChartCursor>>,
    /// Accumulated smooth-scroll pixels.
    wheel_rest: Rc<Cell<f32>>,
    /// Shared view state (same `Rc` across node, mirror and inspector).
    view: Rc<RefCell<ChartViewState>>,
}

struct CachedBounds {
    data_gen: u64,
    hidden: BTreeSet<String>,
    bounds: DataBounds,
}

struct CachedLayout {
    data_gen: u64,
    view_rev: u64,
    canvas_bits: [u32; 2],
    build_gen: u64,
    prepared: Result<PreparedChart, String>,
}

impl Default for ChartSlot {
    fn default() -> Self {
        Self {
            raw: J::Null,
            legacy_plot: false,
            data_gen: 0,
            parsed: Rc::new(Ok(None)),
            line_sorted: Rc::new(Vec::new()),
            bounds_cache: Rc::default(),
            cache: Rc::default(),
            hover: Rc::default(),
            bounds: Rc::default(),
            last_scale: Rc::new(Cell::new(1.0)),
            last_tip: Rc::default(),
            drag: Rc::default(),
            pending_activate: Rc::default(),
            cursor: Rc::default(),
            wheel_rest: Rc::default(),
            view: Rc::default(),
        }
    }
}

impl ChartSlot {
    fn attach_view(&mut self, view: Rc<RefCell<ChartViewState>>) {
        if !Rc::ptr_eq(&self.view, &view) {
            self.view = view;
            *self.cache.borrow_mut() = None;
        }
    }

    fn sync(&mut self, value: &J, legacy_plot: bool) {
        if self.legacy_plot == legacy_plot && self.raw == *value {
            return;
        }
        self.raw = value.clone();
        self.legacy_plot = legacy_plot;
        self.data_gen = self.data_gen.wrapping_add(1);
        let next = if legacy_plot {
            ChartData::from_plot(value)
        } else if value.is_null() {
            Ok(None)
        } else {
            ChartData::parse(value).map(Some)
        };
        let sorted = match &next {
            Ok(Some(ChartData::Line { series, .. })) => series
                .iter()
                .map(|s| match &s.x {
                    None => true,
                    Some(xs) => xs.windows(2).all(|w| w[0].is_nan() || w[1].is_nan() || w[0] <= w[1]),
                })
                .collect(),
            _ => Vec::new(),
        };
        if let Ok(Some(data)) = &next {
            let mut v = self.view.borrow_mut();
            let all_bounds = DataBounds::compute(data, &BTreeSet::new());
            v.reconcile_data(&all_bounds);
        }
        self.parsed = Rc::new(next);
        self.line_sorted = Rc::new(sorted);
        *self.bounds_cache.borrow_mut() = None;
        *self.cache.borrow_mut() = None;
        *self.last_tip.borrow_mut() = None;
    }

    /// True when this slot has a pending click-to-activate press.
    pub(crate) fn has_pending_activate(&self) -> bool {
        self.pending_activate.get().is_some()
    }

    /// Clears any pending click-to-activate press.
    pub(crate) fn clear_pending_activate(&self) {
        self.pending_activate.set(None);
    }

    /// True when this slot has a pointer drag running.
    pub(crate) fn has_drag(&self) -> bool {
        self.drag.borrow().is_some()
    }

    /// Updates a running drag from a window-space pointer position (continues
    /// dragging even when the pointer leaves the chart).
    pub(crate) fn drag_move(&self, window_pos: [f32; 2]) -> bool {
        let Some(drag_ref) = self.drag.borrow().as_ref().copied() else { return false };
        let Some(logical_pt) = self.window_to_logical(window_pos) else { return false };
        let Some(plot) = self.last_plot_rect() else { return false };
        let Some(bounds) = self.current_bounds() else { return false };
        let mut drag = drag_ref;
        let mut view = self.view.borrow_mut();
        let changed = chart_view::update_drag(&mut view, &mut drag, &bounds, plot, logical_pt);
        drop(view);
        *self.drag.borrow_mut() = Some(drag);
        self.hover.set(Some([logical_pt[0] * self.last_scale.get(), logical_pt[1] * self.last_scale.get()]));
        changed
    }

    /// Clears any running drag on this slot.
    pub(crate) fn drag_finish(&self) -> bool {
        let Some(drag) = self.drag.borrow_mut().take() else { return false };
        self.cursor.set(ChartCursor::Default);
        let (Some(bounds), Some(plot)) = (self.current_bounds(), self.last_plot_rect()) else {
            return false;
        };
        let mut view = self.view.borrow_mut();
        chart_view::finish_drag(&mut view, drag, &bounds, plot)
    }

    /// Cancels a running drag (Escape), restoring pre-drag domains.
    pub(crate) fn drag_cancel(&self) -> bool {
        let Some(drag) = self.drag.borrow_mut().take() else { return false };
        self.cursor.set(ChartCursor::Default);
        let mut view = self.view.borrow_mut();
        chart_view::cancel_drag(&mut view, drag);
        true
    }

    /// True if `window_pos` falls inside this chart's last laid-out bounds.
    pub(crate) fn contains_window_point(&self, window_pos: [f32; 2]) -> bool {
        let Some(b) = self.bounds.get() else { return false };
        let x = window_pos[0] - f32::from(b.origin.x);
        let y = window_pos[1] - f32::from(b.origin.y);
        x >= 0.0 && y >= 0.0 && x <= f32::from(b.size.width) && y <= f32::from(b.size.height)
    }

    /// Runs a typed chart context menu command on the shared view state.
    pub(crate) fn apply_menu_command(&self, cmd: ChartMenuCommand) -> bool {
        let Some(bounds) = self.current_bounds() else { return false };
        let plot = self.last_plot_rect().unwrap_or(PlotRect::new(0.0, 0.0, 200.0, 120.0));
        let mut view = self.view.borrow_mut();
        view.apply_menu_command(cmd, &bounds, plot)
    }

    /// Exports visible chart data as tab-separated text with a header row.
    pub(crate) fn tsv_data(&self) -> String {
        let Ok(Some(data)) = self.parsed.as_ref() else { return String::new() };
        let view = self.view.borrow();
        chart_view::format_tsv(data, &view.hidden_series)
    }

    /// Last hover tooltip text recorded on this chart place.
    pub(crate) fn last_tip(&self) -> Option<String> {
        self.last_tip.borrow().clone()
    }

    fn window_to_logical(&self, window_pos: [f32; 2]) -> Option<[f32; 2]> {
        let b = self.bounds.get()?;
        let s = self.last_scale.get().max(0.1);
        Some([(window_pos[0] - f32::from(b.origin.x)) / s, (window_pos[1] - f32::from(b.origin.y)) / s])
    }

    fn last_plot_rect(&self) -> Option<PlotRect> {
        let borrow = self.cache.borrow();
        let p = borrow.as_ref()?.prepared.as_ref().ok()?;
        let r = p.chrome.frame.plot;
        Some(PlotRect::new(r.x, r.y, r.width, r.height))
    }

    fn current_bounds(&self) -> Option<DataBounds> {
        let Ok(Some(data)) = self.parsed.as_ref() else { return None };
        let view = self.view.borrow();
        Some(cached_bounds(data, self.data_gen, &view.hidden_series, &self.bounds_cache))
    }
}

fn cached_bounds(
    data: &ChartData,
    data_gen: u64,
    hidden: &BTreeSet<String>,
    cache: &RefCell<Option<CachedBounds>>,
) -> DataBounds {
    if let Some(c) = cache.borrow().as_ref()
        && c.data_gen == data_gen
        && c.hidden == *hidden
    {
        return c.bounds.clone();
    }
    let bounds = DataBounds::compute(data, hidden);
    *cache.borrow_mut() = Some(CachedBounds { data_gen, hidden: hidden.clone(), bounds: bounds.clone() });
    bounds
}

/// Ensures `cache` holds a [`PreparedChart`] matching `(data_gen, view_rev, canvas)`
/// and calls `f` with a reference to it.
#[allow(clippy::too_many_arguments)]
fn with_prepared<R>(
    parsed: &Result<Option<ChartData>, String>,
    line_sorted: &[bool],
    bounds_cache: &RefCell<Option<CachedBounds>>,
    data_gen: u64,
    view: &ChartViewState,
    canvas: [f32; 2],
    cache: &RefCell<Option<CachedLayout>>,
    f: impl FnOnce(&Result<PreparedChart, String>) -> R,
) -> Option<R> {
    let Ok(Some(data)) = parsed else { return None };
    let bits = [canvas[0].to_bits(), canvas[1].to_bits()];
    let view_rev = view.view_rev;
    let valid = cache
        .borrow()
        .as_ref()
        .is_some_and(|c| c.data_gen == data_gen && c.view_rev == view_rev && c.canvas_bits == bits);
    if !valid {
        let next_gen = cache.borrow().as_ref().map_or(1, |c| c.build_gen + 1);
        let bounds = cached_bounds(data, data_gen, &view.hidden_series, bounds_cache);
        let prepared = prepare_chart(data, line_sorted, &bounds, view, canvas);
        *cache.borrow_mut() =
            Some(CachedLayout { data_gen, view_rev, canvas_bits: bits, build_gen: next_gen, prepared });
    }
    let borrow = cache.borrow();
    borrow.as_ref().map(|c| f(&c.prepared))
}

fn cursor_style(c: ChartCursor) -> CursorStyle {
    match c {
        ChartCursor::Default => CursorStyle::Arrow,
        ChartCursor::Crosshair => CursorStyle::Crosshair,
        ChartCursor::Grab => CursorStyle::OpenHand,
        ChartCursor::Grabbing => CursorStyle::ClosedHand,
        ChartCursor::Pointer => CursorStyle::PointingHand,
    }
}

/// Classifies chart-local logical coordinate `pt` into a [`ChartZone`].
fn classify_zone(frame: &FrameLayout, pt: [f32; 2]) -> ChartZone {
    if let Some(legend) = &frame.legend {
        for slot in &legend.items {
            let x0 = slot.marker.x.min(slot.label_rect.x) - 2.0;
            let x1 = slot.marker.right().max(slot.label_rect.right()) + 2.0;
            let y0 = slot.marker.y.min(slot.label_rect.y) - 1.0;
            let y1 = slot.marker.bottom().max(slot.label_rect.bottom()) + 1.0;
            if pt[0] >= x0 && pt[0] <= x1 && pt[1] >= y0 && pt[1] <= y1 {
                return ChartZone::Legend(slot.series);
            }
        }
    }
    let p = frame.plot;
    if pt[0] >= p.x && pt[0] <= p.right() && pt[1] >= p.y && pt[1] <= p.bottom() {
        ChartZone::Plot
    } else if pt[0] >= p.x && pt[0] <= p.right() && pt[1] > p.bottom() {
        ChartZone::XAxis
    } else if pt[1] >= p.y && pt[1] <= p.bottom() && pt[0] < p.x {
        ChartZone::YAxis
    } else {
        ChartZone::Outside
    }
}

#[allow(clippy::too_many_arguments)]
fn slot_zone_and_plot(
    parsed: &Result<Option<ChartData>, String>,
    line_sorted: &[bool],
    bounds_cache: &RefCell<Option<CachedBounds>>,
    data_gen: u64,
    view: &ChartViewState,
    canvas: [f32; 2],
    cache: &RefCell<Option<CachedLayout>>,
    pt: [f32; 2],
) -> Option<(ChartZone, PlotRect, Option<String>)> {
    with_prepared(parsed, line_sorted, bounds_cache, data_gen, view, canvas, cache, |res| {
        let p = res.as_ref().ok()?;
        let zone = classify_zone(&p.chrome.frame, pt);
        let plot = PlotRect::new(
            p.chrome.frame.plot.x,
            p.chrome.frame.plot.y,
            p.chrome.frame.plot.width,
            p.chrome.frame.plot.height,
        );
        let legend_name = match zone {
            ChartZone::Legend(si) => p.bounds.legend_labels.get(si).cloned(),
            _ => None,
        };
        Some((zone, plot, legend_name))
    })
    .flatten()
}

/// Draws *value*, a `DisplayFormat::Chart` or legacy `DisplayFormat::Plot` value,
/// scaled by `scale` (`z * fs` inside a node, `1.0` in a panel).
///
/// In a panel (`is_panel == true`), wheel and drag belong to the chart at once.
/// In a node, wheel and drag go to the canvas until the chart is active (`is_active == true`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn chart_box<V: 'static>(
    id: String,
    slot: &mut ChartSlot,
    view: Rc<RefCell<ChartViewState>>,
    value: &J,
    legacy_plot: bool,
    height: Pixels,
    scale: f32,
    is_panel: bool,
    is_active: bool,
    on_event: impl Fn(&mut V, ChartEvent, &mut Window, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> AnyElement {
    slot.attach_view(view);
    slot.sync(value, legacy_plot);
    let scale = scale.max(0.1);
    slot.last_scale.set(scale);
    let interactive = is_panel || is_active;

    let data_gen = slot.data_gen;
    let parsed = Rc::clone(&slot.parsed);
    let line_sorted = Rc::clone(&slot.line_sorted);
    let bounds_cache = Rc::clone(&slot.bounds_cache);
    let cache = Rc::clone(&slot.cache);
    let hover = Rc::clone(&slot.hover);
    let bounds_cell = Rc::clone(&slot.bounds);
    let last_tip = Rc::clone(&slot.last_tip);
    let drag_cell = Rc::clone(&slot.drag);
    let pending_act = Rc::clone(&slot.pending_activate);
    let cursor_cell = Rc::clone(&slot.cursor);
    let wheel_rest = Rc::clone(&slot.wheel_rest);
    let view_rc = Rc::clone(&slot.view);
    let on_event = Rc::new(on_event);
    let selector = id.clone();

    let border_color = if is_active && !is_panel { cx.theme().colors.ring } else { cx.theme().border };

    let canvas_of = |b: Bounds<Pixels>, s: f32| {
        [(f32::from(b.size.width) / s).max(1.0), (f32::from(b.size.height) / s).max(1.0)]
    };

    // Clone handles per handler.
    let (h_leave, tip_leave, cur_leave, drag_leave) =
        (Rc::clone(&hover), Rc::clone(&last_tip), Rc::clone(&cursor_cell), Rc::clone(&drag_cell));

    let (mv_hover, mv_bounds, mv_tip, mv_parsed, mv_sorted, mv_bc, mv_cache, mv_view, mv_drag, mv_cur) = (
        Rc::clone(&hover),
        Rc::clone(&bounds_cell),
        Rc::clone(&last_tip),
        Rc::clone(&parsed),
        Rc::clone(&line_sorted),
        Rc::clone(&bounds_cache),
        Rc::clone(&cache),
        Rc::clone(&view_rc),
        Rc::clone(&drag_cell),
        Rc::clone(&cursor_cell),
    );

    let (ld_bounds, ld_parsed, ld_sorted, ld_bc, ld_cache, ld_view, ld_drag, ld_pending, ld_cur, ld_ev) = (
        Rc::clone(&bounds_cell),
        Rc::clone(&parsed),
        Rc::clone(&line_sorted),
        Rc::clone(&bounds_cache),
        Rc::clone(&cache),
        Rc::clone(&view_rc),
        Rc::clone(&drag_cell),
        Rc::clone(&pending_act),
        Rc::clone(&cursor_cell),
        Rc::clone(&on_event),
    );

    let (lu_bounds, lu_drag, lu_pending, lu_parsed, lu_sorted, lu_bc, lu_cache, lu_view, lu_cur, lu_ev) = (
        Rc::clone(&bounds_cell),
        Rc::clone(&drag_cell),
        Rc::clone(&pending_act),
        Rc::clone(&parsed),
        Rc::clone(&line_sorted),
        Rc::clone(&bounds_cache),
        Rc::clone(&cache),
        Rc::clone(&view_rc),
        Rc::clone(&cursor_cell),
        Rc::clone(&on_event),
    );

    let (md_bounds, md_parsed, md_sorted, md_bc, md_cache, md_view, md_drag, md_cur, md_ev) = (
        Rc::clone(&bounds_cell),
        Rc::clone(&parsed),
        Rc::clone(&line_sorted),
        Rc::clone(&bounds_cache),
        Rc::clone(&cache),
        Rc::clone(&view_rc),
        Rc::clone(&drag_cell),
        Rc::clone(&cursor_cell),
        Rc::clone(&on_event),
    );

    let (mu_drag, mu_parsed, mu_bc, mu_cache, mu_view, mu_cur, mu_ev) = (
        Rc::clone(&drag_cell),
        Rc::clone(&parsed),
        Rc::clone(&bounds_cache),
        Rc::clone(&cache),
        Rc::clone(&view_rc),
        Rc::clone(&cursor_cell),
        Rc::clone(&on_event),
    );

    let (rd_bounds, rd_parsed, rd_sorted, rd_bc, rd_cache, rd_view, rd_ev) = (
        Rc::clone(&bounds_cell),
        Rc::clone(&parsed),
        Rc::clone(&line_sorted),
        Rc::clone(&bounds_cache),
        Rc::clone(&cache),
        Rc::clone(&view_rc),
        Rc::clone(&on_event),
    );

    let (sc_bounds, sc_parsed, sc_sorted, sc_bc, sc_cache, sc_view, sc_rest) = (
        Rc::clone(&bounds_cell),
        Rc::clone(&parsed),
        Rc::clone(&line_sorted),
        Rc::clone(&bounds_cache),
        Rc::clone(&cache),
        Rc::clone(&view_rc),
        Rc::clone(&wheel_rest),
    );

    let (pn_bounds, pn_parsed, pn_sorted, pn_bc, pn_cache, pn_view) = (
        Rc::clone(&bounds_cell),
        Rc::clone(&parsed),
        Rc::clone(&line_sorted),
        Rc::clone(&bounds_cache),
        Rc::clone(&cache),
        Rc::clone(&view_rc),
    );

    let cur_shape = cursor_style(cursor_cell.get());

    div()
        .id(SharedString::from(id))
        .relative()
        .w_full()
        .h(height)
        .overflow_hidden()
        .border_1()
        .border_color(border_color)
        .rounded_sm()
        .cursor(cur_shape)
        .debug_selector(move || selector)
        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
            if !*hovered && drag_leave.borrow().is_none() && h_leave.take().is_some() {
                let _ = tip_leave.borrow_mut().take();
                if cur_leave.get() != ChartCursor::Default {
                    cur_leave.set(ChartCursor::Default);
                }
                // Always notify so crosshair and hover clear on mouse leave.
                cx.notify();
            }
        }))
        .on_mouse_move(cx.listener(move |_, ev: &MouseMoveEvent, _, cx| {
            let Some(b) = mv_bounds.get() else { return };
            let lx = f32::from(ev.position.x - b.origin.x);
            let ly = f32::from(ev.position.y - b.origin.y);
            let w = f32::from(b.size.width);
            let h = f32::from(b.size.height);
            let inside = lx >= 0.0 && ly >= 0.0 && lx <= w && ly <= h;
            let logical_pt = [lx / scale, ly / scale];
            let canvas = canvas_of(b, scale);

            let mut notify = false;
            let active_drag = *mv_drag.borrow();
            if let Some(mut drag) = active_drag
                && let Ok(Some(data)) = mv_parsed.as_ref()
            {
                let mut v = mv_view.borrow_mut();
                let bounds = cached_bounds(data, data_gen, &v.hidden_series, &mv_bc);
                let plot = mv_cache
                    .borrow()
                    .as_ref()
                    .and_then(|c| c.prepared.as_ref().ok())
                    .map(|p| {
                        let r = p.chrome.frame.plot;
                        PlotRect::new(r.x, r.y, r.width, r.height)
                    })
                    .unwrap_or(PlotRect::new(0.0, 0.0, canvas[0], canvas[1]));
                notify |= chart_view::update_drag(&mut v, &mut drag, &bounds, plot, logical_pt);
                *mv_drag.borrow_mut() = Some(drag);
                let next_cur =
                    chart_view::cursor_for(interactive, ChartZone::Plot, Some(drag), ev.modifiers.shift);
                if mv_cur.get() != next_cur {
                    mv_cur.set(next_cur);
                    notify = true;
                }
            }

            let prev_hover = mv_hover.get();
            let next_hover = inside.then_some([lx, ly]);
            mv_hover.set(next_hover);

            let v = mv_view.borrow();
            let zone = next_hover
                .and_then(|_| {
                    slot_zone_and_plot(
                        &mv_parsed, &mv_sorted, &mv_bc, data_gen, &v, canvas, &mv_cache, logical_pt,
                    )
                })
                .map_or(ChartZone::Outside, |(z, _, _)| z);

            let next_cur = chart_view::cursor_for(interactive, zone, *mv_drag.borrow(), ev.modifiers.shift);
            if mv_cur.get() != next_cur {
                mv_cur.set(next_cur);
                notify = true;
            }

            if v.show_crosshair && mv_drag.borrow().is_none() && prev_hover != next_hover {
                notify = true;
            }

            let next_tip = if v.show_tooltips && mv_drag.borrow().is_none() {
                next_hover.and_then(|_| {
                    with_prepared(&mv_parsed, &mv_sorted, &mv_bc, data_gen, &v, canvas, &mv_cache, |res| {
                        res.as_ref().ok().and_then(|p| p.tooltip_text_at(logical_pt))
                    })
                    .flatten()
                })
            } else {
                None
            };
            drop(v);
            let mut prev_tip = mv_tip.borrow_mut();
            if *prev_tip != next_tip {
                *prev_tip = next_tip;
                notify = true;
            }
            if notify {
                cx.notify();
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                let Some(b) = ld_bounds.get() else { return };
                let lx = f32::from(ev.position.x - b.origin.x);
                let ly = f32::from(ev.position.y - b.origin.y);
                let logical_pt = [lx / scale, ly / scale];
                let canvas = canvas_of(b, scale);

                // Legend click toggles series visibility immediately (and activates node chart).
                let hit = {
                    let v = ld_view.borrow();
                    slot_zone_and_plot(
                        &ld_parsed, &ld_sorted, &ld_bc, data_gen, &v, canvas, &ld_cache, logical_pt,
                    )
                };
                if let Some((ChartZone::Legend(_), _, Some(name))) = hit {
                    cx.stop_propagation();
                    ld_view.borrow_mut().toggle_series(&name);
                    if !is_panel && !is_active {
                        ld_ev(this, ChartEvent::Activate, window, cx);
                    }
                    cx.notify();
                    return;
                }

                if !interactive {
                    // Inactive chart on canvas: let node selection & node drag work.
                    // Store window coords so dragging the node (which moves its bounds
                    // along with the pointer) is not mistaken for a click.
                    ld_pending.set(Some([f32::from(ev.position.x), f32::from(ev.position.y)]));
                    return;
                }

                cx.stop_propagation();
                if ev.click_count >= 2 {
                    ld_drag.borrow_mut().take();
                    ld_view.borrow_mut().reset_view();
                    cx.notify();
                    return;
                }
                if let Some((_, plot, _)) = hit
                    && let Ok(Some(data)) = ld_parsed.as_ref()
                {
                    let v = ld_view.borrow();
                    let bounds = cached_bounds(data, data_gen, &v.hidden_series, &ld_bc);
                    let ctrl = ev.modifiers.control || ev.modifiers.platform;
                    if let Some(drag) =
                        chart_view::begin_drag(&v, &bounds, plot, logical_pt, false, ev.modifiers.shift, ctrl)
                    {
                        drop(v);
                        let cur =
                            chart_view::cursor_for(true, ChartZone::Plot, Some(drag), ev.modifiers.shift);
                        ld_cur.set(cur);
                        *ld_drag.borrow_mut() = Some(drag);
                        ld_ev(this, ChartEvent::DragStarted, window, cx);
                        cx.notify();
                    }
                }
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseUpEvent, window, cx| {
                if let Some(start) = lu_pending.take() {
                    let wx = f32::from(ev.position.x);
                    let wy = f32::from(ev.position.y);
                    if (wx - start[0]).hypot(wy - start[1]) < MIN_BOX_ZOOM_PIXELS {
                        lu_ev(this, ChartEvent::Activate, window, cx);
                        cx.notify();
                    }
                    return;
                }
                if let Some(drag) = lu_drag.borrow_mut().take()
                    && let Some(b) = lu_bounds.get()
                    && let Ok(Some(data)) = lu_parsed.as_ref()
                {
                    cx.stop_propagation();
                    let canvas = canvas_of(b, scale);
                    let mut v = lu_view.borrow_mut();
                    let bounds = cached_bounds(data, data_gen, &v.hidden_series, &lu_bc);
                    let plot = lu_cache
                        .borrow()
                        .as_ref()
                        .and_then(|c| c.prepared.as_ref().ok())
                        .map(|p| {
                            let r = p.chrome.frame.plot;
                            PlotRect::new(r.x, r.y, r.width, r.height)
                        })
                        .unwrap_or(PlotRect::new(0.0, 0.0, canvas[0], canvas[1]));
                    chart_view::finish_drag(&mut v, drag, &bounds, plot);
                    let lx = f32::from(ev.position.x - b.origin.x) / scale;
                    let ly = f32::from(ev.position.y - b.origin.y) / scale;
                    let zone = slot_zone_and_plot(
                        &lu_parsed,
                        &lu_sorted,
                        &lu_bc,
                        data_gen,
                        &v,
                        canvas,
                        &lu_cache,
                        [lx, ly],
                    )
                    .map_or(ChartZone::Outside, |(z, _, _)| z);
                    lu_cur.set(chart_view::cursor_for(interactive, zone, None, ev.modifiers.shift));
                    lu_ev(this, ChartEvent::DragFinished, window, cx);
                    cx.notify();
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                if !interactive {
                    return;
                }
                let Some(b) = md_bounds.get() else { return };
                let lx = f32::from(ev.position.x - b.origin.x) / scale;
                let ly = f32::from(ev.position.y - b.origin.y) / scale;
                let canvas = canvas_of(b, scale);
                let hit = {
                    let v = md_view.borrow();
                    slot_zone_and_plot(
                        &md_parsed,
                        &md_sorted,
                        &md_bc,
                        data_gen,
                        &v,
                        canvas,
                        &md_cache,
                        [lx, ly],
                    )
                };
                if let Some((_, plot, _)) = hit
                    && let Ok(Some(data)) = md_parsed.as_ref()
                {
                    cx.stop_propagation();
                    let v = md_view.borrow();
                    let bounds = cached_bounds(data, data_gen, &v.hidden_series, &md_bc);
                    if let Some(drag) =
                        chart_view::begin_drag(&v, &bounds, plot, [lx, ly], true, false, false)
                    {
                        drop(v);
                        md_cur.set(ChartCursor::Grabbing);
                        *md_drag.borrow_mut() = Some(drag);
                        md_ev(this, ChartEvent::DragStarted, window, cx);
                        cx.notify();
                    }
                }
            }),
        )
        .on_mouse_up(
            MouseButton::Middle,
            cx.listener(move |this, _, window, cx| {
                if let Some(drag) = mu_drag.borrow_mut().take() {
                    cx.stop_propagation();
                    if let Ok(Some(data)) = mu_parsed.as_ref() {
                        let mut v = mu_view.borrow_mut();
                        let bounds = cached_bounds(data, data_gen, &v.hidden_series, &mu_bc);
                        let plot = mu_cache
                            .borrow()
                            .as_ref()
                            .and_then(|c| c.prepared.as_ref().ok())
                            .map(|p| {
                                let r = p.chrome.frame.plot;
                                PlotRect::new(r.x, r.y, r.width, r.height)
                            })
                            .unwrap_or(PlotRect::new(0.0, 0.0, 200.0, 120.0));
                        chart_view::finish_drag(&mut v, drag, &bounds, plot);
                    }
                    mu_cur.set(ChartCursor::Crosshair);
                    mu_ev(this, ChartEvent::DragFinished, window, cx);
                    cx.notify();
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                // Do not stop propagation: canvas/panel still selects the node and opens the menu on release.
                let Some(b) = rd_bounds.get() else { return };
                let lx = f32::from(ev.position.x - b.origin.x) / scale;
                let ly = f32::from(ev.position.y - b.origin.y) / scale;
                let canvas = canvas_of(b, scale);
                let v = rd_view.borrow();
                let bounds = rd_parsed
                    .as_ref()
                    .as_ref()
                    .ok()
                    .and_then(|o| o.as_ref())
                    .map(|d| cached_bounds(d, data_gen, &v.hidden_series, &rd_bc));
                let pointer_text =
                    with_prepared(&rd_parsed, &rd_sorted, &rd_bc, data_gen, &v, canvas, &rd_cache, |res| {
                        let p = res.as_ref().ok()?;
                        let plot = PlotRect::new(
                            p.chrome.frame.plot.x,
                            p.chrome.frame.plot.y,
                            p.chrome.frame.plot.width,
                            p.chrome.frame.plot.height,
                        );
                        if !plot.contains(lx, ly) {
                            return None;
                        }
                        p.tooltip_text_at([lx, ly]).or_else(|| {
                            chart_view::format_pointer_coords(
                                [lx, ly],
                                plot,
                                p.x_domain,
                                p.y_domain,
                                &p.bounds,
                            )
                        })
                    })
                    .flatten();
                let info = ChartMenuInfo {
                    has_legend: bounds.as_ref().is_some_and(|b| b.legend_labels.len() > 1),
                    x_changed: v.x_range.is_some(),
                    y_changed: v.y_range.is_some(),
                    show_crosshair: v.show_crosshair,
                    show_tooltips: v.show_tooltips,
                    show_grid: v.show_grid,
                    show_legend: v.show_legend,
                    pointer_text,
                    has_data: bounds.as_ref().is_some_and(|b| b.has_visible_data),
                };
                drop(v);
                rd_ev(this, ChartEvent::RightClick(info), window, cx);
            }),
        )
        .on_scroll(cx.listener(move |_, ev: &ScrollEvent, _, cx| {
            if !interactive {
                return;
            }
            cx.stop_propagation();
            let notches = match ev.delta {
                ScrollDelta::Lines(l) | ScrollDelta::Pages(l) if l.y != 0.0 => l.y,
                ScrollDelta::Lines(_) | ScrollDelta::Pages(_) => 0.0,
                ScrollDelta::Pixels(p) => {
                    let total = sc_rest.get() + f32::from(p.y);
                    let n = (total / WHEEL_NOTCH_PX).trunc();
                    sc_rest.set(total - n * WHEEL_NOTCH_PX);
                    n
                }
            };
            if notches == 0.0 {
                return;
            }
            let Some(b) = sc_bounds.get() else { return };
            let Ok(Some(data)) = sc_parsed.as_ref() else { return };
            let lx = f32::from(ev.position.x - b.origin.x) / scale;
            let ly = f32::from(ev.position.y - b.origin.y) / scale;
            let canvas = canvas_of(b, scale);
            let mut v = sc_view.borrow_mut();
            let hit =
                slot_zone_and_plot(&sc_parsed, &sc_sorted, &sc_bc, data_gen, &v, canvas, &sc_cache, [lx, ly]);
            if let Some((zone, plot, _)) = hit {
                let bounds = cached_bounds(data, data_gen, &v.hidden_series, &sc_bc);
                if chart_view::handle_wheel(&mut v, &bounds, plot, [lx, ly], zone, notches) {
                    cx.notify();
                }
            }
        }))
        .on_pinch(cx.listener(move |_, ev: &PinchEvent, _, cx| {
            if !interactive {
                return;
            }
            cx.stop_propagation();
            let Some(b) = pn_bounds.get() else { return };
            let Ok(Some(data)) = pn_parsed.as_ref() else { return };
            let lx = f32::from(ev.position.x - b.origin.x) / scale;
            let ly = f32::from(ev.position.y - b.origin.y) / scale;
            let canvas = canvas_of(b, scale);
            let mut v = pn_view.borrow_mut();
            let hit =
                slot_zone_and_plot(&pn_parsed, &pn_sorted, &pn_bc, data_gen, &v, canvas, &pn_cache, [lx, ly]);
            if let Some((zone, plot, _)) = hit {
                let bounds = cached_bounds(data, data_gen, &v.hidden_series, &pn_bc);
                if chart_view::handle_pinch(&mut v, &bounds, plot, [lx, ly], zone, ev.delta) {
                    cx.notify();
                }
            }
        }))
        .child(ChartElement {
            parsed,
            line_sorted,
            bounds_cache,
            data_gen,
            view: view_rc,
            cache,
            scale,
            hover,
            drag: drag_cell,
            bounds_cell,
        })
        .into_any_element()
}

struct ChartElement {
    parsed: Rc<Result<Option<ChartData>, String>>,
    line_sorted: Rc<Vec<bool>>,
    bounds_cache: Rc<RefCell<Option<CachedBounds>>>,
    data_gen: u64,
    view: Rc<RefCell<ChartViewState>>,
    cache: Rc<RefCell<Option<CachedLayout>>>,
    scale: f32,
    hover: Rc<Cell<Option<[f32; 2]>>>,
    drag: Rc<RefCell<Option<ActiveDrag>>>,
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
        let focus_color = cx.theme().colors.ring;
        let scale = self.scale;
        let logical = [(w / scale).max(1.0), (h / scale).max(1.0)];
        let origin = [f32::from(bounds.origin.x), f32::from(bounds.origin.y)];
        let hover = self.hover.get().map(|[x, y]| [x / scale, y / scale]);
        let drag = *self.drag.borrow();
        let view = self.view.borrow();

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let mut painter = ScaledPainter {
                style: &style,
                focus_color,
                origin,
                scale,
                clip: Rect::new(0.0, 0.0, logical[0], logical[1]),
                window,
                cx,
            };
            painter.rect(Rect::new(0.0, 0.0, logical[0], logical[1]), 0.0, style.plot.background);
            match self.parsed.as_ref() {
                Ok(None) => painter.centered_message("(no data)", logical, style.muted),
                Err(msg) => painter.centered_message(msg, logical, style.foreground),
                Ok(Some(_)) => {
                    let _ = with_prepared(
                        &self.parsed,
                        &self.line_sorted,
                        &self.bounds_cache,
                        self.data_gen,
                        &view,
                        logical,
                        &self.cache,
                        |res| match res {
                            Ok(prepared) => {
                                paint_prepared(prepared, &view, &mut painter, logical, hover, drag)
                            }
                            Err(msg) => painter.centered_message(msg, logical, style.foreground),
                        },
                    );
                }
            }
        });
    }
}

// --- Frame layout -----------------------------------------------------------

#[derive(Clone, Debug)]
struct FrameChrome {
    frame: FrameLayout,
    meta: ChartMeta,
    tiny: bool,
    category_ticks: bool,
    category_slot_w: f32,
    hidden_flags: Vec<bool>,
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

struct PlacedXTick {
    x: f32,
    text: String,
}

fn fit_text_with(text: &str, max_w: f32, mut measure: impl FnMut(&str) -> f32) -> (String, f32) {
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

fn place_x_ticks(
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

struct PreparedPoint {
    pos: [f32; 2],
    radius: f32,
    color: Option<Rgb>,
    tip: String,
}

struct PreparedBar {
    rect: Rect,
    hit_rect: Rect,
    series: usize,
    missing: bool,
    tip: String,
}

struct PreparedHistBar {
    rect: Rect,
    tip: String,
}

struct HeatCell {
    rect: Rect,
    color: Option<Rgb>,
    tip: String,
}

struct PreparedBox {
    rect: Rect,
    median: [[f32; 2]; 2],
    whisker_low: [[f32; 2]; 2],
    whisker_high: [[f32; 2]; 2],
    cap_low: [[f32; 2]; 2],
    cap_high: [[f32; 2]; 2],
    outliers: Vec<[f32; 2]>,
    tip: String,
}

enum PreparedBody {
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

struct PreparedChart {
    chrome: FrameChrome,
    body: PreparedBody,
    bounds: DataBounds,
    x_domain: [f64; 2],
    y_domain: [f64; 2],
}

impl PreparedChart {
    fn tooltip_text_at(&self, hover: [f32; 2]) -> Option<String> {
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

fn prepare_chart(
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
    series: &[weave_view::chart::LineSeries],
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
    series: &[weave_view::chart::BarSeriesData],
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
    groups: &[weave_view::chart::BoxGroup],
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

// --- Theme-aware painter ----------------------------------------------------

struct ScaledPainter<'a> {
    style: &'a PxStyle,
    focus_color: Hsla,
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

    fn screen_bounds(&self, rect: Rect) -> Bounds<Pixels> {
        let s = self.scale;
        Bounds::new(self.pt(rect.x, rect.y), size(px(rect.width * s), px(rect.height * s)))
    }

    fn rect(&mut self, rect: Rect, radius: f32, color: Hsla) {
        let Some(rect) = rect.intersect(self.clip) else { return };
        if rect.width <= 0.0 || rect.height <= 0.0 {
            return;
        }
        let s = self.scale;
        let r = radius.min(rect.width * 0.5).min(rect.height * 0.5).max(0.0) * s;
        let bounds = self.screen_bounds(rect);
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

    fn shape_fitted(
        &mut self,
        text: &str,
        logical_size: f32,
        color: Hsla,
        max_w: f32,
    ) -> (ShapedLine, Pixels, f32) {
        let (line, font_px) = self.shape(text, logical_size, color);
        let lw = f32::from(line.width()) / self.scale;
        if lw <= max_w || text.chars().count() <= 1 {
            return (line, font_px, lw);
        }
        let chars: Vec<char> = text.chars().collect();
        let (mut lo, mut hi) = (1usize, chars.len().saturating_sub(1));
        let mut best = None;
        while lo <= hi {
            let mid = (lo + hi) / 2;
            let mut s: String = chars[..mid].iter().collect();
            s.push('…');
            let (cand, fpx) = self.shape(&s, logical_size, color);
            let cw = f32::from(cand.width()) / self.scale;
            if cw <= max_w {
                best = Some((cand, fpx, cw));
                lo = mid + 1;
            } else {
                if mid == 0 {
                    break;
                }
                hi = mid - 1;
            }
        }
        best.unwrap_or_else(|| {
            let (cand, fpx) = self.shape("…", logical_size, color);
            let cw = f32::from(cand.width()) / self.scale;
            (cand, fpx, cw)
        })
    }

    fn text_fitted(&mut self, text: &str, x: f32, y: f32, max_w: f32, logical_size: f32, color: Hsla) {
        if max_w <= 2.0 {
            return;
        }
        let (line, font_px, _) = self.shape_fitted(text, logical_size, color, max_w);
        let _ = line.paint(self.pt(x, y), font_px, TextAlign::Left, None, self.window, self.cx);
    }

    fn centered_message(&mut self, text: &str, canvas: [f32; 2], color: Hsla) {
        let font = 10.5;
        let max_w = (canvas[0] - 8.0).max(10.0);
        let (line, font_px, lw) = self.shape_fitted(text, font, color, max_w);
        let x = ((canvas[0] - lw) * 0.5).max(4.0);
        let y = ((canvas[1] - font) * 0.5).max(4.0);
        let _ = line.paint(self.pt(x, y), font_px, TextAlign::Left, None, self.window, self.cx);
    }

    fn centered_in_rect(&mut self, text: &str, rect: Rect, color: Hsla) {
        let font = 10.0;
        let max_w = (rect.width - 8.0).max(10.0);
        let (line, font_px, lw) = self.shape_fitted(text, font, color, max_w);
        let x = (rect.x + (rect.width - lw) * 0.5).max(rect.x + 2.0);
        let y = (rect.y + (rect.height - font) * 0.5).max(rect.y + 2.0);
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

    fn crosshair(&mut self, plot: Rect, pt: [f32; 2]) {
        if !plot.contains(pt[0], pt[1]) {
            return;
        }
        let color = self.style.muted.opacity(0.65);
        self.segment([pt[0], plot.y], [pt[0], plot.bottom()], color, 0.8);
        self.segment([plot.x, pt[1]], [plot.right(), pt[1]], color, 0.8);
    }

    fn box_zoom_overlay(&mut self, plot: Rect, drag: ActiveDrag) {
        let Some((x0, y0, x1, y1, zoom_in)) = drag.box_rect() else { return };
        let Some(rect) = Rect::new(x0, y0, x1 - x0, y1 - y0).intersect(plot) else { return };
        let base = if zoom_in { self.focus_color } else { self.style.muted };
        self.rect(rect, 0.0, base.opacity(0.18));
        self.outline_rect(rect, base.opacity(0.85), 1.0);
    }

    fn chrome(
        &mut self,
        chrome: &FrameChrome,
        colorbar: Option<&ColorbarLayout>,
        series_colors: &[Hsla],
        canvas: [f32; 2],
    ) {
        let frame = &chrome.frame;
        let meta = &chrome.meta;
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
        if chrome.tiny {
            return;
        }
        let fs = f32::from(self.style.plot.font_size).clamp(8.5, 11.0);
        let label_color = self.style.plot.label;

        let placed_x = {
            let text_sys = self.window.text_system().clone();
            let font_px = px((fs * self.scale).max(1.0));
            let mut ts = self.window.text_style();
            if let Some(family) = &self.style.plot.font_family {
                ts.font_family = family.clone();
            }
            let font = ts.font();
            let scale = self.scale;
            place_x_ticks(
                &frame.x_ticks,
                plot.width,
                canvas[0],
                chrome.category_ticks,
                chrome.category_slot_w,
                |s| {
                    let shared = SharedString::from(s.to_owned());
                    let run = TextRun {
                        len: shared.len(),
                        font: font.clone(),
                        color: label_color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = text_sys.shape_line(shared, font_px, std::slice::from_ref(&run), None);
                    f32::from(line.width()) / scale
                },
            )
        };
        for item in placed_x {
            let (line, font_px) = self.shape(&item.text, fs, label_color);
            let _ = line.paint(
                self.pt(item.x, plot.bottom() + 3.0),
                font_px,
                TextAlign::Left,
                None,
                self.window,
                self.cx,
            );
        }

        let mut prev_y = f32::NEG_INFINITY;
        let y_max_w = (plot.x - 8.0).max(12.0);
        for tick in &frame.y_ticks {
            let ty = tick.position - fs * 0.5;
            if ty < plot.y - 4.0 || ty + fs > plot.bottom() + 6.0 || (ty - prev_y).abs() < fs + 2.0 {
                continue;
            }
            let (line, font_px, lw) = self.shape_fitted(&tick.label, fs, label_color, y_max_w);
            let tx = (plot.x - 6.0 - lw).max(2.0);
            let _ = line.paint(self.pt(tx, ty), font_px, TextAlign::Left, None, self.window, self.cx);
            prev_y = ty;
        }

        if let (Some(rect), Some(title)) = (frame.title, meta.title.as_deref().filter(|s| !s.is_empty())) {
            let (line, font_px, lw) = self.shape_fitted(title, 11.5, self.style.foreground, rect.width);
            let tx = (rect.x + (rect.width - lw) * 0.5).max(rect.x);
            let _ =
                line.paint(self.pt(tx, rect.y + 2.0), font_px, TextAlign::Left, None, self.window, self.cx);
        }
        if let (Some(rect), Some(xl)) = (frame.x_label, meta.x_label.as_deref().filter(|s| !s.is_empty())) {
            let (line, font_px, lw) = self.shape_fitted(xl, fs, label_color, rect.width);
            let tx = (rect.x + (rect.width - lw) * 0.5).max(rect.x);
            let _ = line.paint(self.pt(tx, rect.y), font_px, TextAlign::Left, None, self.window, self.cx);
        }
        if let (Some(rect), Some(yl)) = (frame.y_label, meta.y_label.as_deref().filter(|s| !s.is_empty())) {
            self.text_fitted(yl, rect.x, rect.y, rect.width, fs, label_color);
        }
        if let Some(legend) = &frame.legend {
            for slot in &legend.items {
                let is_hidden = chrome.hidden_flags.get(slot.series).copied().unwrap_or(false);
                let color = if is_hidden {
                    self.style.muted.opacity(0.45)
                } else {
                    series_colors
                        .get(slot.series)
                        .copied()
                        .unwrap_or_else(|| self.style.plot.palette(slot.series))
                };
                let text_color = if is_hidden { self.style.muted.opacity(0.55) } else { label_color };
                if is_hidden {
                    self.outline_rect(slot.marker, color, 1.0);
                } else {
                    self.rect(slot.marker, 2.0, color);
                }
                self.text_fitted(
                    &slot.label,
                    slot.label_rect.x,
                    slot.label_rect.y + 1.0,
                    slot.label_rect.width,
                    fs.min(9.5),
                    text_color,
                );
            }
        }
        if let Some(cb) = colorbar {
            self.colorbar(cb, canvas);
        }
    }

    fn colorbar(&mut self, cb: &ColorbarLayout, canvas: [f32; 2]) {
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
        let max_w = (canvas[0] - bar.right() - 6.0).max(12.0);
        let mut prev_y = f32::NEG_INFINITY;
        for tick in &cb.ticks {
            let ty = (tick.position - 5.0).clamp(bar.y - 2.0, (bar.bottom() - 9.0).max(bar.y - 2.0));
            if (ty - prev_y).abs() < 12.0 {
                continue;
            }
            self.text_fitted(&tick.label, bar.right() + 4.0, ty, max_w, 9.0, label_color);
            prev_y = ty;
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
        self.text_fitted(
            &tip.text,
            r.x + 6.0,
            r.y + 3.0,
            (r.width - 12.0).max(8.0),
            10.0,
            self.style.tooltip_text,
        );
    }
}

fn paint_prepared(
    prepared: &PreparedChart,
    view: &ChartViewState,
    painter: &mut ScaledPainter<'_>,
    canvas: [f32; 2],
    hover: Option<[f32; 2]>,
    drag: Option<ActiveDrag>,
) {
    let full = Rect::new(0.0, 0.0, canvas[0], canvas[1]);
    let plot = prepared.chrome.frame.plot;
    let plot_mask = ContentMask { bounds: painter.screen_bounds(plot) };
    let show_grid = view.show_grid;
    let muted = painter.style.muted;
    let mut series_colors: Vec<Hsla> = Vec::new();
    let mut colorbar_ref: Option<&ColorbarLayout> = None;

    // Mask all data drawing strictly to the plot area so nothing bleeds over axes or titles.
    painter.window.with_content_mask(Some(plot_mask), |window| {
        let mut p = ScaledPainter {
            style: painter.style,
            focus_color: painter.focus_color,
            origin: painter.origin,
            scale: painter.scale,
            clip: plot,
            window,
            cx: painter.cx,
        };
        match &prepared.body {
            PreparedBody::Line { segments, singles, show_points, all_hidden, .. } => {
                if show_grid {
                    p.grid(&prepared.chrome.frame);
                }
                if *all_hidden {
                    p.centered_in_rect("(all series hidden)", plot, muted);
                }
                let max_si = prepared.bounds.legend_labels.len().max(segments.len());
                series_colors = (0..max_si).map(|i| p.style.plot.palette(i)).collect();
                for ((si, s_segs), (_, s_singles)) in segments.iter().zip(singles.iter()) {
                    let color = p.style.plot.palette(*si);
                    for seg in s_segs {
                        p.polyline(seg, color, 1.5);
                        if *show_points {
                            for pt in seg {
                                p.circle(*pt, 2.5, color);
                            }
                        }
                    }
                    for pt in s_singles {
                        p.circle(*pt, 2.5, color);
                    }
                }
            }
            PreparedBody::Scatter { points, colorbar } => {
                if show_grid {
                    p.grid(&prepared.chrome.frame);
                }
                let default_color = p.style.plot.palette(0);
                let has_colorbar = colorbar.is_some();
                for pt in points {
                    let c = match (has_colorbar, pt.color) {
                        (_, Some(rgb)) => rgb_hsla(rgb, 0.9),
                        (true, None) => muted,
                        (false, None) => default_color,
                    };
                    p.circle(pt.pos, pt.radius, c);
                }
                series_colors = vec![default_color];
                colorbar_ref = colorbar.as_ref();
            }
            PreparedBody::Bar { bars, border_radius, num_series, all_hidden } => {
                if show_grid {
                    p.grid(&prepared.chrome.frame);
                }
                if *all_hidden {
                    p.centered_in_rect("(all series hidden)", plot, muted);
                }
                for b in bars {
                    if !b.missing {
                        let c = p.style.plot.palette(b.series);
                        p.rect(b.rect, *border_radius, c);
                    }
                }
                series_colors = (0..*num_series).map(|i| p.style.plot.palette(i)).collect();
            }
            PreparedBody::Histogram { bars } => {
                if show_grid {
                    p.grid(&prepared.chrome.frame);
                }
                let c = p.style.plot.palette(0);
                for b in bars {
                    p.rect(b.rect, 0.5, c);
                }
                series_colors = vec![c];
            }
            PreparedBody::Heatmap { cells, colorbar } => {
                for cell in cells {
                    if let Some(rgb) = cell.color {
                        p.rect(cell.rect, 0.0, rgb_hsla(rgb, 1.0));
                    }
                }
                colorbar_ref = colorbar.as_ref();
            }
            PreparedBody::Box { boxes, stroke_width, outlier_radius } => {
                if show_grid {
                    p.grid(&prepared.chrome.frame);
                }
                let series_color = p.style.plot.palette(0);
                let mut fill = series_color;
                fill.a *= 0.35;
                for b in boxes {
                    p.rect(b.rect, 1.0, fill);
                    p.outline_rect(b.rect, series_color, *stroke_width);
                    p.segment(b.median[0], b.median[1], series_color, stroke_width.max(1.8));
                    p.segment(b.whisker_low[0], b.whisker_low[1], series_color, *stroke_width);
                    p.segment(b.whisker_high[0], b.whisker_high[1], series_color, *stroke_width);
                    p.segment(b.cap_low[0], b.cap_low[1], series_color, *stroke_width);
                    p.segment(b.cap_high[0], b.cap_high[1], series_color, *stroke_width);
                    for o in &b.outliers {
                        p.circle(*o, *outlier_radius, series_color);
                    }
                }
                series_colors = vec![series_color];
            }
        }
        if view.show_crosshair
            && drag.is_none()
            && let Some(pt) = hover
        {
            p.crosshair(plot, pt);
        }
        if let Some(d) = drag {
            p.box_zoom_overlay(plot, d);
        }
    });

    painter.clip = full;
    painter.chrome(&prepared.chrome, colorbar_ref, &series_colors, canvas);
    if view.show_tooltips
        && drag.is_none()
        && let Some(pt) = hover
        && let Some(text) = prepared.tooltip_text_at(pt)
    {
        painter.tooltip(&tooltip_at(pt, text, canvas));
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

#[cfg(test)]
mod tests {
    use super::*;
    use weave_view::chart::{BarSeriesData, BoxGroup, LineSeries};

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
    fn layout_cache_reuses_prepared_chart_for_same_data_view_and_size() {
        let parsed = Ok(Some(ChartData::Line {
            meta: ChartMeta::default(),
            series: vec![LineSeries { name: None, x: None, y: vec![1.0, 2.0, 3.0] }],
            show_points: false,
        }));
        let cache = RefCell::new(None);
        let bc = RefCell::new(None);
        let mut view = ChartViewState::default();
        with_prepared(&parsed, &[true], &bc, 1, &view, [200.0, 150.0], &cache, |_| ()).unwrap();
        let g1 = cache.borrow().as_ref().unwrap().build_gen;
        with_prepared(&parsed, &[true], &bc, 1, &view, [200.0, 150.0], &cache, |_| ()).unwrap();
        let g2 = cache.borrow().as_ref().unwrap().build_gen;
        assert_eq!(g1, g2, "identical data, view and size must reuse cached layout");
        with_prepared(&parsed, &[true], &bc, 1, &view, [240.0, 150.0], &cache, |_| ()).unwrap();
        let g3 = cache.borrow().as_ref().unwrap().build_gen;
        assert_eq!(g3, g2 + 1, "new size must rebuild layout");
        view.set_x(Some([0.5, 2.5]));
        with_prepared(&parsed, &[true], &bc, 1, &view, [240.0, 150.0], &cache, |_| ()).unwrap();
        let g4 = cache.borrow().as_ref().unwrap().build_gen;
        assert_eq!(g4, g3 + 1, "changed view must rebuild layout");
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
