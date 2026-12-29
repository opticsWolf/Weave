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
use std::io::Write as _;
use std::path::Path;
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
use lace_viz::px::layout::{Rect, Tooltip, tooltip_at};
use lace_viz_gpui::px::PxStyle;
use serde_json::Value as J;
use weave_chart::export::{Format, Picture};
use weave_chart::layout::{PreparedChart, prepare_chart};
use weave_chart::paint::{ChartColors, Color, Pen, Segment, Surface};
use weave_view::chart::ChartData;

use crate::chart_view::{
    self, ActiveDrag, ChartCursor, ChartMenuCommand, ChartMenuInfo, ChartViewState, ChartZone, DataBounds,
    LocalPoint, PlotRect, classify_zone,
};

/// Pixels of a copied or saved PNG to a logical pixel: sharp on a fine screen
/// and in a document.
const PICTURE_SCALE: f32 = 2.0;
/// Smooth-scroll pixels per wheel notch.
const WHEEL_NOTCH_PX: f32 = 40.0;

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

/// Parsed chart data, caches, and shared view state (synced across node, mirror, inspector).
struct ChartContent {
    data_gen: Cell<u64>,
    parsed: RefCell<Rc<Result<Option<ChartData>, String>>>,
    /// Cached per-series sorted flags for line charts (computed once on data sync).
    line_sorted: RefCell<Rc<Vec<bool>>>,
    /// Cached data bounds keyed by `(data_gen, hidden_series)`.
    bounds_cache: RefCell<Option<CachedBounds>>,
    cache: RefCell<Option<CachedLayout>>,
    /// Shared view state (same `Rc` across node, mirror and inspector).
    view: RefCell<Rc<RefCell<ChartViewState>>>,
    /// The size it was last drawn at, in logical pixels: what a picture of
    /// it is laid out at.
    last_size: Cell<[f32; 2]>,
}

impl Default for ChartContent {
    fn default() -> Self {
        Self {
            data_gen: Cell::new(0),
            parsed: RefCell::new(Rc::new(Ok(None))),
            line_sorted: RefCell::new(Rc::new(Vec::new())),
            bounds_cache: RefCell::default(),
            cache: RefCell::default(),
            view: RefCell::default(),
            last_size: Cell::new([480.0, 300.0]),
        }
    }
}

impl ChartContent {
    fn attach_view(&self, view: Rc<RefCell<ChartViewState>>) {
        let same = Rc::ptr_eq(&self.view.borrow(), &view);
        if !same {
            *self.view.borrow_mut() = view;
            *self.cache.borrow_mut() = None;
        }
    }

    fn sync_data(&self, value: &J, legacy_plot: bool) {
        self.data_gen.set(self.data_gen.get().wrapping_add(1));
        let next = if legacy_plot {
            ChartData::from_plot(value)
        } else if value.is_null() {
            Ok(None)
        } else {
            ChartData::parse(value).map(Some)
        };
        let sorted = next.as_ref().ok().and_then(|o| o.as_ref()).map_or_else(Vec::new, |d| {
            let v = self.view.borrow().clone();
            v.borrow_mut().reconcile_data(&DataBounds::compute(d, &BTreeSet::new()));
            chart_view::line_series_sorted(d)
        });
        *self.parsed.borrow_mut() = Rc::new(next);
        *self.line_sorted.borrow_mut() = Rc::new(sorted);
        *self.bounds_cache.borrow_mut() = None;
        *self.cache.borrow_mut() = None;
    }

    fn cached_bounds(&self, data: &ChartData, hidden: &BTreeSet<String>) -> DataBounds {
        let data_gen = self.data_gen.get();
        if let Some(c) = self.bounds_cache.borrow().as_ref()
            && c.data_gen == data_gen
            && c.hidden == *hidden
        {
            return c.bounds.clone();
        }
        let bounds = DataBounds::compute(data, hidden);
        *self.bounds_cache.borrow_mut() =
            Some(CachedBounds { data_gen, hidden: hidden.clone(), bounds: bounds.clone() });
        bounds
    }

    /// Ensures the layout cache matches `(data_gen, view_rev, canvas)` and calls `f`.
    fn with_prepared<R>(
        &self,
        view: &ChartViewState,
        canvas: [f32; 2],
        f: impl FnOnce(&Result<PreparedChart, String>) -> R,
    ) -> Option<R> {
        let parsed = self.parsed.borrow().clone();
        let Ok(Some(data)) = parsed.as_ref() else { return None };
        let data_gen = self.data_gen.get();
        let bits = [canvas[0].to_bits(), canvas[1].to_bits()];
        let view_rev = view.view_rev;
        let valid = self
            .cache
            .borrow()
            .as_ref()
            .is_some_and(|c| c.data_gen == data_gen && c.view_rev == view_rev && c.canvas_bits == bits);
        if !valid {
            let next_gen = self.cache.borrow().as_ref().map_or(1, |c| c.build_gen + 1);
            let bounds = self.cached_bounds(data, &view.hidden_series);
            let sorted = self.line_sorted.borrow().clone();
            let prepared = prepare_chart(data, &sorted, &bounds, view, canvas);
            *self.cache.borrow_mut() =
                Some(CachedLayout { data_gen, view_rev, canvas_bits: bits, build_gen: next_gen, prepared });
        }
        self.cache.borrow().as_ref().map(|c| f(&c.prepared))
    }

    fn current_bounds(&self) -> Option<DataBounds> {
        let parsed = self.parsed.borrow().clone();
        let Ok(Some(data)) = parsed.as_ref() else { return None };
        let view_rc = self.view.borrow().clone();
        let view = view_rc.borrow();
        Some(self.cached_bounds(data, &view.hidden_series))
    }

    fn last_plot_rect(&self) -> Option<PlotRect> {
        let borrow = self.cache.borrow();
        let p = borrow.as_ref()?.prepared.as_ref().ok()?;
        let r = p.chrome.frame.plot;
        Some(PlotRect::new(r.x, r.y, r.width, r.height))
    }

    fn zone_and_plot(
        &self,
        view: &ChartViewState,
        canvas: [f32; 2],
        logical_pt: [f32; 2],
    ) -> Option<(ChartZone, PlotRect, Option<String>)> {
        self.with_prepared(view, canvas, |res| {
            let p = res.as_ref().ok()?;
            let zone = classify_zone(&p.chrome.frame, logical_pt);
            let r = p.chrome.frame.plot;
            let plot = PlotRect::new(r.x, r.y, r.width, r.height);
            let legend_name = match zone {
                ChartZone::Legend(si) => p.bounds.legend_labels.get(si).cloned(),
                _ => None,
            };
            Some((zone, plot, legend_name))
        })
        .flatten()
    }

    fn tooltip_at(&self, view: &ChartViewState, canvas: [f32; 2], logical_pt: [f32; 2]) -> Option<String> {
        self.with_prepared(view, canvas, |res| res.as_ref().ok().and_then(|p| p.tooltip_text_at(logical_pt)))
            .flatten()
    }

    fn pointer_text(&self, view: &ChartViewState, canvas: [f32; 2], logical_pt: [f32; 2]) -> Option<String> {
        self.with_prepared(view, canvas, |res| {
            let p = res.as_ref().ok()?;
            let r = p.chrome.frame.plot;
            let plot = PlotRect::new(r.x, r.y, r.width, r.height);
            if !plot.contains(logical_pt[0], logical_pt[1]) {
                return None;
            }
            p.tooltip_text_at(logical_pt).or_else(|| {
                chart_view::format_pointer_coords(logical_pt, plot, p.x_domain, p.y_domain, &p.bounds)
            })
        })
        .flatten()
    }

    fn menu_info(&self, canvas: [f32; 2], logical_pt: [f32; 2]) -> ChartMenuInfo {
        let view_rc = self.view.borrow().clone();
        let v = view_rc.borrow();
        let bounds = self.current_bounds();
        let pointer_text = self.pointer_text(&v, canvas, logical_pt);
        ChartMenuInfo {
            has_legend: bounds.as_ref().is_some_and(|b| b.legend_labels.len() > 1),
            x_changed: v.x_range.is_some(),
            y_changed: v.y_range.is_some(),
            show_crosshair: v.show_crosshair,
            show_tooltips: v.show_tooltips,
            show_grid: v.show_grid,
            show_legend: v.show_legend,
            pointer_text,
            has_data: bounds.as_ref().is_some_and(|b| b.has_visible_data),
        }
    }
}

/// Per-place pointer, geometry, and drag state (independent across node, mirror, inspector).
struct ChartPointer {
    /// Pointer position relative to the chart bounds, in screen pixels.
    hover: Cell<Option<[f32; 2]>>,
    /// Where the chart was last laid out, in window pixels.
    bounds: Cell<Option<Bounds<Pixels>>>,
    /// Scale last used when painting (`z * fs` inside a node, `1.0` in a panel).
    last_scale: Cell<f32>,
    /// Last tooltip text shown, so mouse-move only notifies when it changes.
    last_tip: RefCell<Option<String>>,
    /// Active drag gesture on this place.
    drag: RefCell<Option<ActiveDrag>>,
    /// Window-space pointer down position on an inactive node chart, for click-to-activate.
    pending_activate: Cell<Option<[f32; 2]>>,
    /// Current cursor shape requested by this place.
    cursor: Cell<ChartCursor>,
    /// Accumulated smooth-scroll pixels.
    wheel_rest: Cell<f32>,
}

impl Default for ChartPointer {
    fn default() -> Self {
        Self {
            hover: Cell::default(),
            bounds: Cell::default(),
            last_scale: Cell::new(1.0),
            last_tip: RefCell::default(),
            drag: RefCell::default(),
            pending_activate: Cell::default(),
            cursor: Cell::default(),
            wheel_rest: Cell::default(),
        }
    }
}

impl ChartPointer {
    fn local(&self, window_pos: [f32; 2]) -> Option<LocalPoint> {
        let b = self.bounds.get()?;
        let origin = [f32::from(b.origin.x), f32::from(b.origin.y)];
        let size = [f32::from(b.size.width), f32::from(b.size.height)];
        Some(chart_view::local_point(window_pos, origin, size, self.last_scale.get()))
    }

    fn set_cursor(&self, next: ChartCursor) -> bool {
        if self.cursor.get() != next {
            self.cursor.set(next);
            return true;
        }
        false
    }

    fn hover_changed(&self, hovered: bool) -> bool {
        if !hovered && self.drag.borrow().is_none() && self.hover.take().is_some() {
            let _ = self.last_tip.borrow_mut().take();
            let _ = self.set_cursor(ChartCursor::Default);
            return true;
        }
        false
    }

    fn drag_move(&self, content: &ChartContent, window_pos: [f32; 2]) -> bool {
        let Some(mut drag) = *self.drag.borrow() else { return false };
        let Some(LocalPoint { logical, .. }) = self.local(window_pos) else { return false };
        let Some(plot) = content.last_plot_rect() else { return false };
        let Some(bounds) = content.current_bounds() else { return false };
        let view_rc = content.view.borrow().clone();
        let mut view = view_rc.borrow_mut();
        let changed = chart_view::update_drag(&mut view, &mut drag, &bounds, plot, logical);
        drop(view);
        *self.drag.borrow_mut() = Some(drag);
        let s = self.last_scale.get().max(0.1);
        self.hover.set(Some([logical[0] * s, logical[1] * s]));
        changed
    }

    /// Single implementation of finishing a running drag.
    fn drag_finish(&self, content: &ChartContent) -> bool {
        let Some(drag) = self.drag.borrow_mut().take() else { return false };
        self.cursor.set(ChartCursor::Default);
        let (Some(bounds), Some(plot)) = (content.current_bounds(), content.last_plot_rect()) else {
            return false;
        };
        let view_rc = content.view.borrow().clone();
        let mut view = view_rc.borrow_mut();
        chart_view::finish_drag(&mut view, drag, &bounds, plot)
    }

    fn drag_cancel(&self, content: &ChartContent) -> bool {
        let Some(drag) = self.drag.borrow_mut().take() else { return false };
        self.cursor.set(ChartCursor::Default);
        let view_rc = content.view.borrow().clone();
        let mut view = view_rc.borrow_mut();
        chart_view::cancel_drag(&mut view, drag);
        true
    }
}

/// Shared handles for one chart place's event handlers and element.
#[derive(Clone, Default)]
struct ChartRefs {
    content: Rc<ChartContent>,
    pointer: Rc<ChartPointer>,
}

fn update_hover_tip(
    refs: &ChartRefs,
    view: &ChartViewState,
    canvas: [f32; 2],
    logical: [f32; 2],
    hovered: bool,
) -> bool {
    let next_tip = if view.show_tooltips && refs.pointer.drag.borrow().is_none() && hovered {
        refs.content.tooltip_at(view, canvas, logical)
    } else {
        None
    };
    let mut prev = refs.pointer.last_tip.borrow_mut();
    if *prev != next_tip {
        *prev = next_tip;
        return true;
    }
    false
}

fn on_chart_move(
    refs: &ChartRefs,
    window_pos: [f32; 2],
    pressed: bool,
    shift: bool,
    interactive: bool,
) -> (bool, Option<ChartEvent>) {
    let Some(lp) = refs.pointer.local(window_pos) else { return (false, None) };
    let mut notify = false;
    let mut event = None;

    if refs.pointer.drag.borrow().is_some() {
        if !pressed {
            // Button released outside window or focus lost: finish drag cleanly.
            let _ = refs.pointer.drag_finish(&refs.content);
            notify = true;
            event = Some(ChartEvent::DragFinished);
        } else {
            notify |= refs.pointer.drag_move(&refs.content, window_pos);
        }
    }

    let prev_hover = refs.pointer.hover.get();
    let next_hover = lp.inside.then_some(lp.screen);
    refs.pointer.hover.set(next_hover);

    let view_rc = refs.content.view.borrow().clone();
    let view = view_rc.borrow();
    let drag = *refs.pointer.drag.borrow();
    let zone = if drag.is_some() {
        ChartZone::Plot
    } else {
        next_hover
            .and_then(|_| refs.content.zone_and_plot(&view, lp.canvas, lp.logical))
            .map_or(ChartZone::Outside, |(z, _, _)| z)
    };
    notify |= refs.pointer.set_cursor(chart_view::cursor_for(interactive, zone, drag, shift));
    if view.show_crosshair && drag.is_none() && prev_hover != next_hover {
        notify = true;
    }
    notify |= update_hover_tip(refs, &view, lp.canvas, lp.logical, next_hover.is_some());
    (notify, event)
}

fn start_drag(
    refs: &ChartRefs,
    view_rc: &Rc<RefCell<ChartViewState>>,
    plot: PlotRect,
    logical: [f32; 2],
    middle: bool,
    shift: bool,
    ctrl: bool,
) -> Option<(bool, bool, Option<ChartEvent>)> {
    let bounds = refs.content.current_bounds()?;
    let view = view_rc.borrow();
    let drag = chart_view::begin_drag(&view, &bounds, plot, logical, middle, shift, ctrl)?;
    drop(view);
    let cur = if middle {
        ChartCursor::Grabbing
    } else {
        chart_view::cursor_for(true, ChartZone::Plot, Some(drag), shift)
    };
    refs.pointer.cursor.set(cur);
    *refs.pointer.drag.borrow_mut() = Some(drag);
    Some((true, true, Some(ChartEvent::DragStarted)))
}

#[allow(clippy::too_many_arguments)]
fn on_chart_left_down(
    refs: &ChartRefs,
    window_pos: [f32; 2],
    click_count: usize,
    shift: bool,
    ctrl: bool,
    interactive: bool,
    is_panel: bool,
    is_active: bool,
) -> (bool, bool, Option<ChartEvent>) {
    let Some(lp) = refs.pointer.local(window_pos) else { return (false, false, None) };
    let view_rc = refs.content.view.borrow().clone();
    let hit = {
        let v = view_rc.borrow();
        refs.content.zone_and_plot(&v, lp.canvas, lp.logical)
    };
    if let Some((ChartZone::Legend(_), _, Some(name))) = hit {
        view_rc.borrow_mut().toggle_series(&name);
        let ev = (!is_panel && !is_active).then_some(ChartEvent::Activate);
        return (true, true, ev);
    }
    if !interactive {
        // Inactive chart on canvas: let node selection & node drag work.
        // Store window coords so dragging the node is not mistaken for a click.
        refs.pointer.pending_activate.set(Some(window_pos));
        return (false, false, None);
    }
    if click_count >= 2 {
        refs.pointer.drag.borrow_mut().take();
        view_rc.borrow_mut().reset_view();
        return (true, true, None);
    }
    if let Some((_, plot, _)) = hit
        && let Some(res) = start_drag(refs, &view_rc, plot, lp.logical, false, shift, ctrl)
    {
        return res;
    }
    (true, false, None)
}

fn on_chart_left_up(
    refs: &ChartRefs,
    window_pos: [f32; 2],
    shift: bool,
    interactive: bool,
) -> (bool, bool, Option<ChartEvent>) {
    if let Some(start) = refs.pointer.pending_activate.take() {
        return (
            false,
            chart_view::is_click(start, window_pos),
            chart_view::is_click(start, window_pos).then_some(ChartEvent::Activate),
        );
    }
    if refs.pointer.drag.borrow().is_none() {
        return (false, false, None);
    }
    let _ = refs.pointer.drag_finish(&refs.content);
    if let Some(lp) = refs.pointer.local(window_pos) {
        let view_rc = refs.content.view.borrow().clone();
        let v = view_rc.borrow();
        let zone =
            refs.content.zone_and_plot(&v, lp.canvas, lp.logical).map_or(ChartZone::Outside, |(z, _, _)| z);
        refs.pointer.cursor.set(chart_view::cursor_for(interactive, zone, None, shift));
    }
    (true, true, Some(ChartEvent::DragFinished))
}

fn on_chart_middle_down(
    refs: &ChartRefs,
    window_pos: [f32; 2],
    interactive: bool,
) -> (bool, bool, Option<ChartEvent>) {
    if !interactive {
        return (false, false, None);
    }
    let Some(lp) = refs.pointer.local(window_pos) else { return (false, false, None) };
    let view_rc = refs.content.view.borrow().clone();
    let hit = {
        let v = view_rc.borrow();
        refs.content.zone_and_plot(&v, lp.canvas, lp.logical)
    };
    if let Some((_, plot, _)) = hit
        && let Some(res) = start_drag(refs, &view_rc, plot, lp.logical, true, false, false)
    {
        return res;
    }
    (false, false, None)
}

fn on_chart_middle_up(refs: &ChartRefs) -> (bool, bool, Option<ChartEvent>) {
    if refs.pointer.drag.borrow().is_none() {
        return (false, false, None);
    }
    let _ = refs.pointer.drag_finish(&refs.content);
    refs.pointer.cursor.set(ChartCursor::Crosshair);
    (true, true, Some(ChartEvent::DragFinished))
}

fn on_chart_wheel(refs: &ChartRefs, window_pos: [f32; 2], delta: ScrollDelta) -> bool {
    let notches = match delta {
        ScrollDelta::Lines(l) | ScrollDelta::Pages(l) if l.y != 0.0 => l.y,
        ScrollDelta::Lines(_) | ScrollDelta::Pages(_) => 0.0,
        ScrollDelta::Pixels(p) => {
            let mut rest = refs.pointer.wheel_rest.get();
            let n = chart_view::wheel_notches_from_pixels(&mut rest, f32::from(p.y), WHEEL_NOTCH_PX);
            refs.pointer.wheel_rest.set(rest);
            n
        }
    };
    if notches == 0.0 {
        return false;
    }
    let Some(lp) = refs.pointer.local(window_pos) else { return false };
    let Some(bounds) = refs.content.current_bounds() else { return false };
    let view_rc = refs.content.view.borrow().clone();
    let mut v = view_rc.borrow_mut();
    let Some((zone, plot, _)) = refs.content.zone_and_plot(&v, lp.canvas, lp.logical) else { return false };
    chart_view::handle_wheel(&mut v, &bounds, plot, lp.logical, zone, notches)
}

fn on_chart_pinch(refs: &ChartRefs, window_pos: [f32; 2], delta: f32) -> bool {
    let Some(lp) = refs.pointer.local(window_pos) else { return false };
    let Some(bounds) = refs.content.current_bounds() else { return false };
    let view_rc = refs.content.view.borrow().clone();
    let mut v = view_rc.borrow_mut();
    let Some((zone, plot, _)) = refs.content.zone_and_plot(&v, lp.canvas, lp.logical) else { return false };
    chart_view::handle_pinch(&mut v, &bounds, plot, lp.logical, zone, delta)
}

/// Cached parsed chart, per-series sorted flags, layout, and per-place pointer state.
#[derive(Default)]
pub(crate) struct ChartSlot {
    raw: J,
    legacy_plot: bool,
    refs: ChartRefs,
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

impl ChartSlot {
    fn attach_view(&self, view: Rc<RefCell<ChartViewState>>) {
        self.refs.content.attach_view(view);
    }

    fn sync(&mut self, value: &J, legacy_plot: bool) {
        if self.legacy_plot == legacy_plot && self.raw == *value {
            return;
        }
        self.raw = value.clone();
        self.legacy_plot = legacy_plot;
        self.refs.content.sync_data(value, legacy_plot);
        *self.refs.pointer.last_tip.borrow_mut() = None;
    }

    /// True when this slot has a pending click-to-activate press.
    pub(crate) fn has_pending_activate(&self) -> bool {
        self.refs.pointer.pending_activate.get().is_some()
    }

    /// Clears any pending click-to-activate press.
    pub(crate) fn clear_pending_activate(&self) {
        self.refs.pointer.pending_activate.set(None);
    }

    /// True when this slot has a pointer drag running.
    pub(crate) fn has_drag(&self) -> bool {
        self.refs.pointer.drag.borrow().is_some()
    }

    /// Updates a running drag from a window-space pointer position.
    pub(crate) fn drag_move(&self, window_pos: [f32; 2]) -> bool {
        self.refs.pointer.drag_move(&self.refs.content, window_pos)
    }

    /// Finishes any running drag on this slot.
    pub(crate) fn drag_finish(&self) -> bool {
        self.refs.pointer.drag_finish(&self.refs.content)
    }

    /// Cancels a running drag (Escape), restoring pre-drag domains.
    pub(crate) fn drag_cancel(&self) -> bool {
        self.refs.pointer.drag_cancel(&self.refs.content)
    }

    /// True if `window_pos` falls inside this chart's last laid-out bounds.
    pub(crate) fn contains_window_point(&self, window_pos: [f32; 2]) -> bool {
        self.refs.pointer.local(window_pos).is_some_and(|p| p.inside)
    }

    /// Runs a typed chart context menu command on the shared view state.
    pub(crate) fn apply_menu_command(&self, cmd: ChartMenuCommand) -> bool {
        let Some(bounds) = self.refs.content.current_bounds() else { return false };
        let plot = self.refs.content.last_plot_rect().unwrap_or(PlotRect::new(0.0, 0.0, 200.0, 120.0));
        let view_rc = self.refs.content.view.borrow().clone();
        let mut view = view_rc.borrow_mut();
        view.apply_menu_command(cmd, &bounds, plot)
    }

    /// Exports visible chart data as tab-separated text with a header row.
    pub(crate) fn tsv_data(&self) -> String {
        let parsed = self.refs.content.parsed.borrow().clone();
        let Ok(Some(data)) = parsed.as_ref() else { return String::new() };
        let view_rc = self.refs.content.view.borrow().clone();
        let view = view_rc.borrow();
        chart_view::format_tsv(data, &view.hidden_series)
    }

    /// The chart as shown now, to draw as a picture in *style*; `None`
    /// without data.
    pub(crate) fn shot(&self, style: &PxStyle) -> Option<ChartShot> {
        let content = &self.refs.content;
        let data = content.parsed.borrow().as_ref().as_ref().ok()?.clone()?;
        let view = content.view.borrow().borrow().clone();
        let picture = Picture {
            size: content.last_size.get(),
            colors: chart_colors(style),
            font: style.plot.font_family.as_ref().map(ToString::to_string),
            scale: PICTURE_SCALE,
        };
        Some(ChartShot { data, view, picture })
    }

    /// Last hover tooltip text recorded on this chart place.
    pub(crate) fn last_tip(&self) -> Option<String> {
        self.refs.pointer.last_tip.borrow().clone()
    }
}

/// A chart taken out of the window, to draw and save on another thread.
pub(crate) struct ChartShot {
    data: ChartData,
    view: ChartViewState,
    picture: Picture,
}

impl ChartShot {
    pub(crate) fn draw(&self, format: Format) -> Result<Vec<u8>, String> {
        self.picture.draw(&self.data, &self.view, format)
    }

    /// Save it at *path*, as the kind of file its ending names.
    pub(crate) fn save(&self, path: &Path) -> Result<(), String> {
        let format = Format::of(path).ok_or("The file name must end in .png or .svg.")?;
        let bytes = self.draw(format)?;
        weave_stdlib::text_files::write_atomic(path, "chart", |file| {
            file.write_all(&bytes).map_err(|e| format!("{}: {e}", path.display()))
        })
    }
}

/// Colors for the box-zoom frame: theme foreground so it stands out on bars
/// (first palette colour), heatmaps, and empty plots in dark and light themes.
pub(crate) fn box_zoom_colors(foreground: Hsla) -> (Hsla, Hsla) {
    (foreground.opacity(0.12), foreground.opacity(0.90))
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
    menu_open: impl Fn(&V) -> bool + 'static,
    on_event: impl Fn(&mut V, ChartEvent, &mut Window, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> AnyElement {
    slot.attach_view(view);
    slot.sync(value, legacy_plot);
    let scale = scale.max(0.1);
    slot.refs.pointer.last_scale.set(scale);
    let interactive = is_panel || is_active;

    let refs = slot.refs.clone();
    let menu_open = Rc::new(menu_open);
    let on_event = Rc::new(on_event);
    let selector = id.clone();
    let border_color = if is_active && !is_panel { cx.theme().colors.ring } else { cx.theme().border };
    let cur_shape = cursor_style(refs.pointer.cursor.get());

    let (r_hv, mo_hv) = (refs.clone(), Rc::clone(&menu_open));
    let (r_mv, mo_mv, ev_mv) = (refs.clone(), Rc::clone(&menu_open), Rc::clone(&on_event));
    let (r_ld, mo_ld, ev_ld) = (refs.clone(), Rc::clone(&menu_open), Rc::clone(&on_event));
    let (r_lu, mo_lu, ev_lu) = (refs.clone(), Rc::clone(&menu_open), Rc::clone(&on_event));
    let (r_md, mo_md, ev_md) = (refs.clone(), Rc::clone(&menu_open), Rc::clone(&on_event));
    let (r_mu, mo_mu, ev_mu) = (refs.clone(), Rc::clone(&menu_open), Rc::clone(&on_event));
    let (r_rd, mo_rd, ev_rd) = (refs.clone(), Rc::clone(&menu_open), Rc::clone(&on_event));
    let (r_sc, mo_sc) = (refs.clone(), Rc::clone(&menu_open));
    let (r_pn, mo_pn) = (refs.clone(), Rc::clone(&menu_open));

    let win_pt = |p: gpui_kit::Point<Pixels>| [f32::from(p.x), f32::from(p.y)];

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
        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            if mo_hv(this) {
                return;
            }
            if r_hv.pointer.hover_changed(*hovered) {
                cx.notify();
            }
        }))
        .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, window, cx| {
            if mo_mv(this) {
                return;
            }
            let pressed = ev.pressed_button.is_some();
            let (notify, event) =
                on_chart_move(&r_mv, win_pt(ev.position), pressed, ev.modifiers.shift, interactive);
            if let Some(event) = event {
                ev_mv(this, event, window, cx);
            }
            if notify {
                cx.notify();
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                if mo_ld(this) {
                    return;
                }
                let ctrl = ev.modifiers.control || ev.modifiers.platform;
                let (stop, notify, event) = on_chart_left_down(
                    &r_ld,
                    win_pt(ev.position),
                    ev.click_count,
                    ev.modifiers.shift,
                    ctrl,
                    interactive,
                    is_panel,
                    is_active,
                );
                if stop {
                    cx.stop_propagation();
                }
                if let Some(event) = event {
                    ev_ld(this, event, window, cx);
                }
                if notify {
                    cx.notify();
                }
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseUpEvent, window, cx| {
                if mo_lu(this) {
                    return;
                }
                let (stop, notify, event) =
                    on_chart_left_up(&r_lu, win_pt(ev.position), ev.modifiers.shift, interactive);
                if stop {
                    cx.stop_propagation();
                }
                if let Some(event) = event {
                    ev_lu(this, event, window, cx);
                }
                if notify {
                    cx.notify();
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                if mo_md(this) {
                    return;
                }
                let (stop, notify, event) = on_chart_middle_down(&r_md, win_pt(ev.position), interactive);
                if stop {
                    cx.stop_propagation();
                }
                if let Some(event) = event {
                    ev_md(this, event, window, cx);
                }
                if notify {
                    cx.notify();
                }
            }),
        )
        .on_mouse_up(
            MouseButton::Middle,
            cx.listener(move |this, _, window, cx| {
                if mo_mu(this) {
                    return;
                }
                let (stop, notify, event) = on_chart_middle_up(&r_mu);
                if stop {
                    cx.stop_propagation();
                }
                if let Some(event) = event {
                    ev_mu(this, event, window, cx);
                }
                if notify {
                    cx.notify();
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                if mo_rd(this) {
                    return;
                }
                // Do not stop propagation: canvas/panel still selects the node and opens the menu on release.
                if let Some(lp) = r_rd.pointer.local(win_pt(ev.position)) {
                    let info = r_rd.content.menu_info(lp.canvas, lp.logical);
                    ev_rd(this, ChartEvent::RightClick(info), window, cx);
                }
            }),
        )
        .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _, cx| {
            if mo_sc(this) {
                cx.stop_propagation();
                return;
            }
            if !interactive {
                return;
            }
            cx.stop_propagation();
            if on_chart_wheel(&r_sc, win_pt(ev.position), ev.delta) {
                cx.notify();
            }
        }))
        .on_pinch(cx.listener(move |this, ev: &PinchEvent, _, cx| {
            if mo_pn(this) {
                cx.stop_propagation();
                return;
            }
            if !interactive {
                return;
            }
            cx.stop_propagation();
            if on_chart_pinch(&r_pn, win_pt(ev.position), ev.delta) {
                cx.notify();
            }
        }))
        .child(ChartElement { refs, scale })
        .into_any_element()
}

struct ChartElement {
    refs: ChartRefs,
    scale: f32,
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
        self.refs.pointer.bounds.set(Some(bounds));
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
        let colors = chart_colors(&style);
        let scale = self.scale;
        let logical = [(w / scale).max(1.0), (h / scale).max(1.0)];
        self.refs.content.last_size.set(logical);
        let origin = [f32::from(bounds.origin.x), f32::from(bounds.origin.y)];
        let hover = self.refs.pointer.hover.get().map(|[x, y]| [x / scale, y / scale]);
        let drag = *self.refs.pointer.drag.borrow();
        let parsed = self.refs.content.parsed.borrow().clone();
        let view_rc = self.refs.content.view.borrow().clone();
        let view = view_rc.borrow();

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let mut painter = WindowSurface { style: &style, origin, scale, window, cx };
            Pen::new(&mut painter, &colors, logical).background();
            match parsed.as_ref() {
                Ok(None) => Pen::new(&mut painter, &colors, logical).message("(no data)", colors.muted),
                Err(msg) => Pen::new(&mut painter, &colors, logical).message(msg, colors.foreground),
                Ok(Some(_)) => {
                    let _ = self.refs.content.with_prepared(&view, logical, |res| match res {
                        Ok(prepared) => {
                            paint_prepared(prepared, &view, &mut painter, &colors, logical, hover, drag)
                        }
                        Err(msg) => Pen::new(&mut painter, &colors, logical).message(msg, colors.foreground),
                    });
                }
            }
        });
    }
}

// --- The window as a surface to draw on -----------------------------------

/// A window colour as the chart painter takes it, and back.
fn color_of(c: Hsla) -> Color {
    let c = Rgba::from(c);
    Color { r: c.r, g: c.g, b: c.b, a: c.a }
}

fn hsla_of(c: Color) -> Hsla {
    Hsla::from(Rgba { r: c.r, g: c.g, b: c.b, a: c.a })
}

/// The theme's colours, as a chart is drawn in on screen and in a picture.
pub(crate) fn chart_colors(style: &PxStyle) -> ChartColors {
    let plot = &style.plot;
    ChartColors {
        background: color_of(plot.background),
        grid: color_of(plot.grid),
        axis: color_of(plot.axis),
        label: color_of(plot.label),
        foreground: color_of(style.foreground),
        muted: color_of(style.muted),
        palette: plot.palette.iter().copied().map(color_of).collect(),
        font_size: f32::from(plot.font_size),
    }
}

/// Draws in the window at *origin*, a logical pixel *scale* pixels large.
struct WindowSurface<'a> {
    style: &'a PxStyle,
    origin: [f32; 2],
    scale: f32,
    window: &'a mut Window,
    cx: &'a mut App,
}

impl WindowSurface<'_> {
    fn pt(&self, x: f32, y: f32) -> gpui_kit::Point<Pixels> {
        point(px(self.origin[0] + x * self.scale), px(self.origin[1] + y * self.scale))
    }

    fn screen_bounds(&self, rect: Rect) -> Bounds<Pixels> {
        let s = self.scale;
        Bounds::new(self.pt(rect.x, rect.y), size(px(rect.width * s), px(rect.height * s)))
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

    fn crosshair(&mut self, plot: Rect, pt: [f32; 2]) {
        if !plot.contains(pt[0], pt[1]) {
            return;
        }
        let color = color_of(self.style.foreground.opacity(0.45));
        let t = (1.0 / self.scale.max(0.5)).max(0.75);
        self.rect(Rect::new(pt[0] - t * 0.5, plot.y, t, plot.height), 0.0, color);
        self.rect(Rect::new(plot.x, pt[1] - t * 0.5, plot.width, t), 0.0, color);
    }

    fn box_zoom_overlay(&mut self, plot: Rect, drag: ActiveDrag) {
        let Some((x0, y0, x1, y1, zoom_in)) = drag.box_rect() else { return };
        let Some(rect) = Rect::new(x0, y0, x1 - x0, y1 - y0).intersect(plot) else { return };
        let (fill, border) = box_zoom_colors(self.style.foreground);
        let style = if zoom_in { BorderStyle::Solid } else { BorderStyle::Dashed };
        let bounds = self.screen_bounds(rect);
        self.window.paint_quad(quad(bounds, px(0.0), fill, px((1.0 * self.scale).max(1.0)), border, style));
    }

    fn tooltip(&mut self, tip: &Tooltip, colors: &ChartColors, canvas: [f32; 2]) {
        let r = tip.rect;
        let s = self.scale;
        let bounds = self.screen_bounds(r);
        self.window.paint_quad(quad(
            bounds,
            px(4.0 * s),
            self.style.tooltip_bg,
            px((1.0 * s).max(0.5)),
            self.style.tooltip_border,
            BorderStyle::Solid,
        ));
        let ink = color_of(self.style.tooltip_text);
        let max_w = (r.width - 12.0).max(8.0);
        Pen::new(self, colors, canvas).text_fitted(&tip.text, r.x + 6.0, r.y + 3.0, max_w, 10.0, ink);
    }
}

impl Surface for WindowSurface<'_> {
    fn rect(&mut self, rect: Rect, radius: f32, color: Color) {
        let bounds = self.screen_bounds(rect);
        let r = px(radius * self.scale);
        self.window.paint_quad(quad(
            bounds,
            r,
            hsla_of(color),
            px(0.0),
            transparent_black(),
            BorderStyle::Solid,
        ));
    }

    fn lines(&mut self, lines: &[Segment], color: Color, width: f32) {
        let mut path = PathBuilder::stroke(px((width * self.scale).max(0.5)));
        for (a, b) in lines {
            path.move_to(self.pt(a[0], a[1]));
            path.line_to(self.pt(b[0], b[1]));
        }
        if let Ok(path) = path.build() {
            self.window.paint_path(path, hsla_of(color));
        }
    }

    fn measure(&mut self, text: &str, size: f32) -> f32 {
        let (line, _) = self.shape(text, size, transparent_black());
        f32::from(line.width()) / self.scale
    }

    fn text(&mut self, text: &str, at: [f32; 2], size: f32, color: Color) {
        let (line, font_px) = self.shape(text, size, hsla_of(color));
        let _ = line.paint(self.pt(at[0], at[1]), font_px, TextAlign::Left, None, self.window, self.cx);
    }
}

fn paint_prepared(
    prepared: &PreparedChart,
    view: &ChartViewState,
    painter: &mut WindowSurface<'_>,
    colors: &ChartColors,
    canvas: [f32; 2],
    hover: Option<[f32; 2]>,
    drag: Option<ActiveDrag>,
) {
    let plot = prepared.chrome.frame.plot;
    let plot_bounds = painter.screen_bounds(plot);
    let (style, origin, scale) = (painter.style, painter.origin, painter.scale);

    // Mask all data drawing strictly to the plot area so nothing bleeds over axes or titles.
    let cx = &mut *painter.cx;
    painter.window.with_content_mask(Some(ContentMask { bounds: plot_bounds }), |window| {
        let mut surface = WindowSurface { style, origin, scale, window, cx };
        Pen::new(&mut surface, colors, canvas).data(prepared, view);
    });

    // Paint crosshair and box-zoom frame in a dedicated layer after all data
    // so quads (bars, heatmap cells) never cover them.
    let show_cross = view.show_crosshair && drag.is_none() && hover.is_some();
    if show_cross || drag.is_some() {
        let cx = &mut *painter.cx;
        painter.window.paint_layer(plot_bounds, |window| {
            let mut surface = WindowSurface { style, origin, scale, window, cx };
            if show_cross && let Some(pt) = hover {
                surface.crosshair(plot, pt);
            }
            if let Some(d) = drag {
                surface.box_zoom_overlay(plot, d);
            }
        });
    }

    Pen::new(painter, colors, canvas).chrome(prepared);
    if view.show_tooltips
        && drag.is_none()
        && let Some(pt) = hover
        && let Some(text) = prepared.tooltip_text_at(pt)
    {
        painter.tooltip(&tooltip_at(pt, text, canvas), colors, canvas);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chart_taken_from_its_slot_saves_as_the_file_it_is_named() {
        let mut slot = ChartSlot::default();
        slot.sync(&serde_json::json!(null), false);
        let style = PxStyle::from_theme(&gpui_kit::component::Theme::default());
        assert!(slot.shot(&style).is_none(), "no data, no picture");
        slot.sync(&serde_json::json!({"type": "line", "series": [{"name": "A", "y": [1.0, 2.0]}]}), false);
        let shot = slot.shot(&style).expect("a picture");
        let dir = std::env::temp_dir().join(format!("weave-chart-shot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        shot.save(&dir.join("a.svg")).unwrap();
        assert!(std::fs::read_to_string(dir.join("a.svg")).unwrap().starts_with("<svg"));
        assert!(shot.save(&dir.join("a.gif")).unwrap_err().contains(".png or .svg"));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing else is left");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn layout_cache_reuses_prepared_chart_for_same_data_view_and_size() {
        let content = ChartContent::default();
        let data = serde_json::json!({
            "type": "line",
            "series": [{"y": [1.0, 2.0, 3.0]}]
        });
        content.sync_data(&data, false);
        let mut view = ChartViewState::default();
        content.with_prepared(&view, [200.0, 150.0], |_| ()).unwrap();
        let g1 = content.cache.borrow().as_ref().unwrap().build_gen;
        content.with_prepared(&view, [200.0, 150.0], |_| ()).unwrap();
        let g2 = content.cache.borrow().as_ref().unwrap().build_gen;
        assert_eq!(g1, g2, "identical data, view and size must reuse cached layout");
        content.with_prepared(&view, [240.0, 150.0], |_| ()).unwrap();
        let g3 = content.cache.borrow().as_ref().unwrap().build_gen;
        assert_eq!(g3, g2 + 1, "new size must rebuild layout");
        view.set_x(Some([0.5, 2.5]));
        content.with_prepared(&view, [240.0, 150.0], |_| ()).unwrap();
        let g4 = content.cache.borrow().as_ref().unwrap().build_gen;
        assert_eq!(g4, g3 + 1, "changed view must rebuild layout");
    }

    #[gpui_kit::test]
    fn box_zoom_outline_differs_from_first_series_in_dark_and_light_themes(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(gpui_kit::component::init);
        let dist = |a: Hsla, b: Hsla| {
            let (a, b) = (Rgba::from(a), Rgba::from(b));
            ((a.r - b.r).powi(2) + (a.g - b.g).powi(2) + (a.b - b.b).powi(2)).sqrt()
        };
        for name in ["dark", "light"] {
            let theme = crate::theme::NodeTheme::by_name(name).expect("theme");
            let (fill, border, first, bg) = cx.update(|cx| {
                lace_gpui::skin::apply_spec(&theme.chrome, cx);
                let style = PxStyle::from_theme(cx.theme());
                let (fill, border) = box_zoom_colors(style.foreground);
                (fill, border, style.plot.palette(0), style.plot.background)
            });
            assert!(border.a >= 0.85, "{name}: outline should be strongly opaque: {border:?}");
            assert!(fill.a <= 0.20 && fill.a >= 0.08, "{name}: fill should be subtle: {fill:?}");
            let d_series = dist(border, first);
            assert!(
                d_series > 0.35,
                "{name}: box-zoom outline {border:?} too close to first series {first:?} (dist={d_series:.3})"
            );
            let d_bg = dist(border, bg);
            assert!(
                d_bg > 0.50,
                "{name}: box-zoom outline {border:?} too close to background {bg:?} (dist={d_bg:.3})"
            );
        }
    }
}
