// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Pure chart interaction and view state, with no GPUI types.
//!
//! One [`ChartViewState`] belongs to a `(node, field)` pair and is shared by
//! the node on the canvas, its mirror, and the inspector. Per-place pointer
//! state (the running [`ActiveDrag`], hover, cursor) lives on each display
//! slot. Pan, wheel, pinch, box zoom and axis zoom reuse the pure helpers in
//! `lace_viz::px::interaction` and add axis limits, category snapping,
//! inverted-Y heatmaps, and drag cancellation.

use std::collections::BTreeSet;

use lace_viz::px::interaction::{
    ChartInteraction, MIN_BOX_ZOOM_PIXELS, axis_zoom_factors, box_zoom_domains, pinch_zoom_factor,
    scale_domain_around,
};
use lace_viz::px::layout::{FrameLayout, PixelScale, ScaleType, auto_domain, format_tick};
use weave_protocol::chart::{BarStackMode, ChartData, ChartScale};

/// Maximum zoom-out factor relative to the full data span.
pub const MAX_ZOOM_OUT: f64 = 10.0;
/// Zoom multiplier per menu Zoom in / Zoom out step (matches Lace's `LinePlot`).
pub const MENU_ZOOM_STEP: f64 = 1.25;
/// Zoom multiplier per wheel notch (matches Lace's `LinePlot`).
pub const WHEEL_ZOOM_STEP: f64 = 1.15;

/// Chart kind discriminant (used to detect kind changes when new data arrives).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartKind {
    Line,
    Scatter,
    Bar,
    Histogram,
    Heatmap,
    Box,
}

impl ChartKind {
    pub fn of(data: &ChartData) -> Self {
        match data {
            ChartData::Line { .. } => ChartKind::Line,
            ChartData::Scatter { .. } => ChartKind::Scatter,
            ChartData::Bar { .. } => ChartKind::Bar,
            ChartData::Histogram { .. } => ChartKind::Histogram,
            ChartData::Heatmap { .. } => ChartKind::Heatmap,
            ChartData::Box { .. } => ChartKind::Box,
        }
    }

    /// True for bar, histogram and box charts, where wheel, pinch and menu
    /// Zoom in / Zoom out over the plot zoom only the X axis so bars stay
    /// anchored at 0.
    pub fn x_only_zoom(self) -> bool {
        matches!(self, ChartKind::Bar | ChartKind::Histogram | ChartKind::Box)
    }
}

/// How an axis maps values and snaps zoomed domains.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxisKind {
    Linear,
    Log,
    /// Discrete categories indexed `0..count`, domain spanning `[-0.5, count - 0.5]`.
    Category {
        count: usize,
    },
}

impl AxisKind {
    pub fn scale_type(self) -> ScaleType {
        match self {
            AxisKind::Log => ScaleType::Log,
            AxisKind::Linear | AxisKind::Category { .. } => ScaleType::Linear,
        }
    }

    pub fn from_scale(scale: ChartScale) -> Self {
        match scale {
            ChartScale::Linear => AxisKind::Linear,
            ChartScale::Log => AxisKind::Log,
        }
    }

    pub fn is_category(self) -> bool {
        matches!(self, AxisKind::Category { .. })
    }

    pub fn is_log(self) -> bool {
        matches!(self, AxisKind::Log)
    }
}

/// Simple rectangle in chart-local logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlotRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl PlotRect {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self { x, y, width, height }
    }

    pub fn right(self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(self) -> f32 {
        self.y + self.height
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }

    pub fn center(self) -> [f32; 2] {
        [self.x + self.width * 0.5, self.y + self.height * 0.5]
    }
}

/// Pointer shape requested by a chart slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChartCursor {
    #[default]
    Default,
    Crosshair,
    Grab,
    Grabbing,
    Pointer,
}

/// Region of a chart under a pointer coordinate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartZone {
    Plot,
    XAxis,
    YAxis,
    Legend(usize),
    Outside,
}

/// Axis locked during a Ctrl+left drag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxisLock {
    X,
    Y,
}

/// Data-derived extents and axis metadata for a parsed chart.
#[derive(Clone, Debug, PartialEq)]
pub struct DataBounds {
    pub kind: ChartKind,
    pub x: [f64; 2],
    pub y: [f64; 2],
    pub x_kind: AxisKind,
    pub y_kind: AxisKind,
    /// True for heatmaps where row 0 is at the top of the plot area.
    pub y_inverted: bool,
    /// Series labels when the chart has a multi-series legend (len > 1).
    pub legend_labels: Vec<String>,
    /// True when at least one valid datum is visible (not hidden).
    pub has_visible_data: bool,
    /// True when the chart has any valid datum regardless of hidden series.
    pub has_any_data: bool,
    /// Category labels for X axis tooltips (bar / box), if any.
    pub x_categories: Vec<String>,
}

impl DataBounds {
    /// Returns the legend label for series `i` of a line or bar chart.
    pub fn series_label(name: Option<&str>, index: usize) -> String {
        name.filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| format!("Series {}", index + 1))
    }

    fn multi_legend_labels<'a>(names: impl ExactSizeIterator<Item = Option<&'a str>>) -> Vec<String> {
        if names.len() <= 1 {
            return Vec::new();
        }
        names.enumerate().map(|(i, n)| Self::series_label(n, i)).collect()
    }

    /// Computes bounds across visible (non-hidden) series, falling back to
    /// all series' X/Y extents if everything is hidden so axes stay valid.
    pub fn compute(data: &ChartData, hidden: &BTreeSet<String>) -> Self {
        match data {
            ChartData::Line { meta, series, .. } => {
                let x_kind = AxisKind::from_scale(meta.x_scale);
                let y_kind = AxisKind::from_scale(meta.y_scale);
                let legend_labels = Self::multi_legend_labels(series.iter().map(|s| s.name.as_deref()));
                let (mut vx, mut vy, mut ax, mut ay) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
                for (si, s) in series.iter().enumerate() {
                    let is_hidden = legend_labels.get(si).is_some_and(|l| hidden.contains(l));
                    for (i, &dy) in s.y.iter().enumerate() {
                        let dx = s.x.as_ref().map_or(i as f64, |xs| xs[i]);
                        if valid_for_kind(dx, x_kind) && valid_for_kind(dy, y_kind) {
                            ax.push(dx);
                            ay.push(dy);
                            if !is_hidden {
                                vx.push(dx);
                                vy.push(dy);
                            }
                        }
                    }
                }
                let has_any = !ax.is_empty();
                let has_vis = !vx.is_empty();
                let use_x = if has_vis { vx } else { ax };
                let use_y = if has_vis { vy } else { ay };
                let x = safe_auto_domain(x_kind, use_x, 0.05);
                let y = safe_auto_domain(y_kind, use_y, 0.05);
                Self {
                    kind: ChartKind::Line,
                    x,
                    y,
                    x_kind,
                    y_kind,
                    y_inverted: false,
                    legend_labels,
                    has_visible_data: has_vis,
                    has_any_data: has_any,
                    x_categories: Vec::new(),
                }
            }
            ChartData::Scatter { meta, x, y, .. } => {
                let x_kind = AxisKind::from_scale(meta.x_scale);
                let y_kind = AxisKind::from_scale(meta.y_scale);
                let (mut vx, mut vy) = (Vec::new(), Vec::new());
                for (&dx, &dy) in x.iter().zip(y) {
                    if valid_for_kind(dx, x_kind) && valid_for_kind(dy, y_kind) {
                        vx.push(dx);
                        vy.push(dy);
                    }
                }
                let has = !vx.is_empty();
                Self {
                    kind: ChartKind::Scatter,
                    x: safe_auto_domain(x_kind, vx, 0.05),
                    y: safe_auto_domain(y_kind, vy, 0.05),
                    x_kind,
                    y_kind,
                    y_inverted: false,
                    legend_labels: Vec::new(),
                    has_visible_data: has,
                    has_any_data: has,
                    x_categories: Vec::new(),
                }
            }
            ChartData::Bar { meta, labels, series, mode } => {
                let count = labels.len().max(1);
                let x_kind = AxisKind::Category { count };
                let y_kind = AxisKind::from_scale(meta.y_scale);
                let legend_labels = Self::multi_legend_labels(series.iter().map(|s| s.name.as_deref()));
                let mut all_vals = Vec::new();
                let mut vis_vals = Vec::new();
                for (si, s) in series.iter().enumerate() {
                    let is_hidden = legend_labels.get(si).is_some_and(|l| hidden.contains(l));
                    for &v in &s.values {
                        if valid_for_kind(v, y_kind) {
                            all_vals.push(v);
                            if !is_hidden {
                                vis_vals.push(v);
                            }
                        }
                    }
                }
                let has_any = !all_vals.is_empty();
                let has_vis = !vis_vals.is_empty();
                let y =
                    bar_value_domain(labels.len(), series, *mode, y_kind, &legend_labels, hidden, has_vis);
                Self {
                    kind: ChartKind::Bar,
                    x: [-0.5, count as f64 - 0.5],
                    y,
                    x_kind,
                    y_kind,
                    y_inverted: false,
                    legend_labels,
                    has_visible_data: has_vis,
                    has_any_data: has_any,
                    x_categories: labels.clone(),
                }
            }
            ChartData::Histogram { edges, counts, .. } => {
                let x0 = edges.first().copied().unwrap_or(0.0);
                let x1 = edges.last().copied().unwrap_or(x0 + 1.0);
                let x = if x0.is_finite() && x1.is_finite() && x0 < x1 { [x0, x1] } else { [0.0, 1.0] };
                let max_y = counts.iter().copied().filter(|v| v.is_finite()).fold(0.0_f64, f64::max);
                let y = [0.0, if max_y <= 0.0 { 1.0 } else { max_y * 1.08 }];
                let has = counts.iter().any(|&c| c.is_finite() && c > 0.0);
                Self {
                    kind: ChartKind::Histogram,
                    x,
                    y,
                    x_kind: AxisKind::Linear,
                    y_kind: AxisKind::Linear,
                    y_inverted: false,
                    legend_labels: Vec::new(),
                    has_visible_data: has,
                    has_any_data: has,
                    x_categories: Vec::new(),
                }
            }
            ChartData::Heatmap { values, x, y, .. } => {
                let rows = values.len();
                let cols = values.first().map_or(0, Vec::len);
                let x_kind =
                    if x.is_some() { AxisKind::Linear } else { AxisKind::Category { count: cols.max(1) } };
                let y_kind =
                    if y.is_some() { AxisKind::Linear } else { AxisKind::Category { count: rows.max(1) } };
                let x_dom = if cols == 0 {
                    [-0.5, 0.5]
                } else {
                    match x {
                        Some(xs) => [cell_edge(xs, 0).0, cell_edge(xs, cols - 1).1],
                        None => [-0.5, cols as f64 - 0.5],
                    }
                };
                let y_dom = if rows == 0 {
                    [-0.5, 0.5]
                } else {
                    match y {
                        Some(ys) => [cell_edge(ys, 0).0, cell_edge(ys, rows - 1).1],
                        None => [-0.5, rows as f64 - 0.5],
                    }
                };
                let has = rows > 0 && cols > 0;
                Self {
                    kind: ChartKind::Heatmap,
                    x: valid_domain(x_dom, AxisKind::Linear).unwrap_or([0.0, 1.0]),
                    y: valid_domain(y_dom, AxisKind::Linear).unwrap_or([0.0, 1.0]),
                    x_kind,
                    y_kind,
                    y_inverted: true,
                    legend_labels: Vec::new(),
                    has_visible_data: has,
                    has_any_data: has,
                    x_categories: Vec::new(),
                }
            }
            ChartData::Box { groups, .. } => {
                let count = groups.len().max(1);
                let mut vals = Vec::new();
                for g in groups {
                    vals.extend([g.min, g.q1, g.median, g.q3, g.max]);
                    vals.extend(g.outliers.iter().copied());
                }
                let has = !groups.is_empty();
                Self {
                    kind: ChartKind::Box,
                    x: [-0.5, count as f64 - 0.5],
                    y: safe_auto_domain(AxisKind::Linear, vals, 0.05),
                    x_kind: AxisKind::Category { count },
                    y_kind: AxisKind::Linear,
                    y_inverted: false,
                    legend_labels: Vec::new(),
                    has_visible_data: has,
                    has_any_data: has,
                    x_categories: groups.iter().map(|g| g.name.clone()).collect(),
                }
            }
        }
    }
}

/// Computes outer cell edges for heatmap coordinate arrays.
pub fn cell_edge(vals: &[f64], i: usize) -> (f64, f64) {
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
}

#[allow(clippy::too_many_arguments)]
fn bar_value_domain(
    num_cats: usize,
    series: &[weave_protocol::chart::BarSeriesData],
    mode: BarStackMode,
    y_kind: AxisKind,
    legend_labels: &[String],
    hidden: &BTreeSet<String>,
    use_hidden_filter: bool,
) -> [f64; 2] {
    let vs = y_kind.scale_type();
    let included =
        |si: usize| !use_hidden_filter || !legend_labels.get(si).is_some_and(|l| hidden.contains(l));
    let mut vals = Vec::new();
    match mode {
        BarStackMode::Stacked => {
            for ci in 0..num_cats {
                let (mut pos, mut neg) = (0.0, 0.0);
                for (si, s) in series.iter().enumerate() {
                    if !included(si) {
                        continue;
                    }
                    if let Some(&v) = s.values.get(ci)
                        && valid_for_kind(v, y_kind)
                    {
                        if v >= 0.0 {
                            pos += v;
                        } else {
                            neg += v;
                        }
                    }
                }
                vals.push(pos);
                vals.push(neg);
            }
            linear_zero_domain(&vals)
        }
        BarStackMode::Grouped if vs.requires_positive() => {
            for (si, s) in series.iter().enumerate() {
                if !included(si) {
                    continue;
                }
                for &v in &s.values {
                    if valid_for_kind(v, y_kind) {
                        vals.push(v);
                    }
                }
            }
            safe_auto_domain(y_kind, vals, 0.05)
        }
        BarStackMode::Grouped => {
            for (si, s) in series.iter().enumerate() {
                if !included(si) {
                    continue;
                }
                for &v in &s.values {
                    if valid_for_kind(v, y_kind) {
                        vals.push(v);
                    }
                }
            }
            linear_zero_domain(&vals)
        }
    }
}

fn linear_zero_domain(vals: &[f64]) -> [f64; 2] {
    let lo = vals.iter().copied().filter(|v| v.is_finite()).fold(0.0_f64, f64::min);
    let hi = vals.iter().copied().filter(|v| v.is_finite()).fold(0.0_f64, f64::max);
    if (hi - lo).abs() <= f64::EPSILON {
        [-1.0, 1.0]
    } else {
        let pad = (hi - lo) * 0.05;
        [if lo < 0.0 { lo - pad } else { 0.0 }, hi + pad]
    }
}

pub fn valid_for_kind(v: f64, kind: AxisKind) -> bool {
    v.is_finite() && (!kind.is_log() || v > 0.0)
}

fn safe_auto_domain(kind: AxisKind, vals: Vec<f64>, pad: f64) -> [f64; 2] {
    if vals.is_empty() {
        return if kind.is_log() { [1.0, 10.0] } else { [0.0, 1.0] };
    }
    let dom = auto_domain(kind.scale_type(), vals, pad);
    valid_domain(dom, kind).unwrap_or(if kind.is_log() { [1.0, 10.0] } else { [0.0, 1.0] })
}

fn valid_domain(dom: [f64; 2], kind: AxisKind) -> Option<[f64; 2]> {
    if !dom[0].is_finite() || !dom[1].is_finite() || dom[0] >= dom[1] {
        return None;
    }
    if kind.is_log() && dom[0] <= 0.0 {
        return None;
    }
    Some(dom)
}

/// Shared view state for one `(node, field)` across node, mirror and inspector.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartViewState {
    pub x_range: Option<[f64; 2]>,
    pub y_range: Option<[f64; 2]>,
    pub hidden_series: BTreeSet<String>,
    pub show_crosshair: bool,
    pub show_tooltips: bool,
    pub show_grid: bool,
    pub show_legend: bool,
    pub last_kind: Option<ChartKind>,
    pub view_rev: u64,
}

impl Default for ChartViewState {
    fn default() -> Self {
        Self {
            x_range: None,
            y_range: None,
            hidden_series: BTreeSet::new(),
            show_crosshair: true,
            show_tooltips: true,
            show_grid: true,
            show_legend: true,
            last_kind: None,
            view_rev: 0,
        }
    }
}

impl ChartViewState {
    fn bump(&mut self) {
        self.view_rev = self.view_rev.wrapping_add(1);
    }

    pub fn is_changed(&self) -> bool {
        self.x_range.is_some() || self.y_range.is_some()
    }

    pub fn reset_view(&mut self) -> bool {
        if self.x_range.is_none() && self.y_range.is_none() {
            return false;
        }
        self.x_range = None;
        self.y_range = None;
        self.bump();
        true
    }

    pub fn reset_x(&mut self) -> bool {
        if self.x_range.take().is_some() {
            self.bump();
            true
        } else {
            false
        }
    }

    pub fn reset_y(&mut self) -> bool {
        if self.y_range.take().is_some() {
            self.bump();
            true
        } else {
            false
        }
    }

    pub fn set_x(&mut self, range: Option<[f64; 2]>) {
        if self.x_range != range {
            self.x_range = range;
            self.bump();
        }
    }

    pub fn set_y(&mut self, range: Option<[f64; 2]>) {
        if self.y_range != range {
            self.y_range = range;
            self.bump();
        }
    }

    pub fn set_ranges(&mut self, x: Option<[f64; 2]>, y: Option<[f64; 2]>) {
        if self.x_range != x || self.y_range != y {
            self.x_range = x;
            self.y_range = y;
            self.bump();
        }
    }

    pub fn toggle_series(&mut self, name: &str) {
        if !self.hidden_series.remove(name) {
            self.hidden_series.insert(name.to_string());
        }
        self.bump();
    }

    pub fn toggle_crosshair(&mut self) {
        self.show_crosshair = !self.show_crosshair;
        self.bump();
    }

    pub fn toggle_tooltips(&mut self) {
        self.show_tooltips = !self.show_tooltips;
        self.bump();
    }

    pub fn toggle_grid(&mut self) {
        self.show_grid = !self.show_grid;
        self.bump();
    }

    pub fn toggle_legend(&mut self) {
        self.show_legend = !self.show_legend;
        self.bump();
    }

    /// Reconciles stored user ranges with new data:
    /// - If chart kind changed, clears both user ranges.
    /// - Keeps user ranges that still overlap the data.
    /// - If nothing of the new data would be visible in the user's ranges,
    ///   resets both ranges back to auto.
    pub fn reconcile_data(&mut self, bounds: &DataBounds) -> bool {
        let mut changed = false;
        if self.last_kind != Some(bounds.kind) {
            let had_kind = self.last_kind.is_some();
            self.last_kind = Some(bounds.kind);
            if had_kind && (self.x_range.is_some() || self.y_range.is_some()) {
                self.x_range = None;
                self.y_range = None;
                changed = true;
            }
        }
        if !bounds.has_any_data {
            if changed {
                self.bump();
            }
            return changed;
        }
        let x_bad = self.x_range.is_some_and(|r| {
            valid_domain(r, bounds.x_kind).is_none() || r[1] < bounds.x[0] || r[0] > bounds.x[1]
        });
        let y_bad = self.y_range.is_some_and(|r| {
            valid_domain(r, bounds.y_kind).is_none() || r[1] < bounds.y[0] || r[0] > bounds.y[1]
        });
        if x_bad || y_bad {
            self.x_range = None;
            self.y_range = None;
            changed = true;
        }
        if let Some(xr) = self.x_range {
            let clamped = clamp_domain(xr, bounds.x, bounds.x_kind);
            if clamped != xr {
                self.x_range = Some(clamped);
                changed = true;
            }
        }
        if let Some(yr) = self.y_range {
            let clamped = clamp_domain(yr, bounds.y, bounds.y_kind);
            if clamped != yr {
                self.y_range = Some(clamped);
                changed = true;
            }
        }
        if changed {
            self.bump();
        }
        changed
    }

    /// Returns the effective `[x_domain, y_domain]` for rendering and hit testing.
    pub fn effective_domains(&self, bounds: &DataBounds) -> ([f64; 2], [f64; 2]) {
        let x = self
            .x_range
            .and_then(|r| valid_domain(r, bounds.x_kind))
            .map(|r| clamp_domain(r, bounds.x, bounds.x_kind))
            .unwrap_or(bounds.x);
        let y = self
            .y_range
            .and_then(|r| valid_domain(r, bounds.y_kind))
            .map(|r| clamp_domain(r, bounds.y, bounds.y_kind))
            .unwrap_or(bounds.y);
        (x, y)
    }

    /// Applies a typed context menu command. Returns `true` if view state changed.
    pub fn apply_menu_command(&mut self, cmd: ChartMenuCommand, bounds: &DataBounds, plot: PlotRect) -> bool {
        let zoom_y = !bounds.kind.x_only_zoom();
        match cmd {
            ChartMenuCommand::ResetView => self.reset_view(),
            ChartMenuCommand::ZoomIn => {
                zoom_around(self, bounds, plot, plot.center(), 1.0 / MENU_ZOOM_STEP, true, zoom_y)
            }
            ChartMenuCommand::ZoomOut => {
                zoom_around(self, bounds, plot, plot.center(), MENU_ZOOM_STEP, true, zoom_y)
            }
            ChartMenuCommand::ResetXAxis => self.reset_x(),
            ChartMenuCommand::ResetYAxis => self.reset_y(),
            ChartMenuCommand::ToggleCrosshair => {
                self.toggle_crosshair();
                true
            }
            ChartMenuCommand::ToggleTooltips => {
                self.toggle_tooltips();
                true
            }
            ChartMenuCommand::ToggleGrid => {
                self.toggle_grid();
                true
            }
            ChartMenuCommand::ToggleLegend => {
                self.toggle_legend();
                true
            }
            ChartMenuCommand::CopyAtPointer
            | ChartMenuCommand::CopyData
            | ChartMenuCommand::CopyPicture
            | ChartMenuCommand::SavePicture => false,
        }
    }
}

/// Active pointer drag on one chart slot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ActiveDrag {
    /// Left-drag frame zoom. `start` and `end` are chart-local logical pixels.
    BoxZoom { start: [f32; 2], end: [f32; 2] },
    /// Middle-drag or Shift+left-drag pan.
    Pan {
        last: [f32; 2],
        start_x: Option<[f64; 2]>,
        start_y: Option<[f64; 2]>,
        current_x: [f64; 2],
        current_y: [f64; 2],
    },
    /// Ctrl+left-drag single-axis zoom around the pressed point.
    AxisZoom {
        start: [f32; 2],
        focus_x: f64,
        focus_y: f64,
        start_x: Option<[f64; 2]>,
        start_y: Option<[f64; 2]>,
        base_x: [f64; 2],
        base_y: [f64; 2],
        axis: Option<AxisLock>,
    },
}

impl ActiveDrag {
    /// Current ordered box-zoom rectangle `(x0, y0, x1, y1, zoom_in)` in
    /// chart-local logical pixels, if dragging a box of at least 1 px.
    pub fn box_rect(self) -> Option<(f32, f32, f32, f32, bool)> {
        let ActiveDrag::BoxZoom { start, end } = self else { return None };
        let dx = end[0] - start[0];
        let dy = end[1] - start[1];
        if dx.abs() < 1.0 && dy.abs() < 1.0 {
            return None;
        }
        Some((
            start[0].min(end[0]),
            start[1].min(end[1]),
            start[0].max(end[0]),
            start[1].max(end[1]),
            dx >= 0.0,
        ))
    }

    pub fn is_pan(self) -> bool {
        matches!(self, ActiveDrag::Pan { .. })
    }
}

/// Clamps `domain` within valid numerical precision limits and 10× zoom-out
/// relative to `base`. Category axes snap to whole category runs of at least 1.
pub fn clamp_domain(domain: [f64; 2], base: [f64; 2], kind: AxisKind) -> [f64; 2] {
    match kind {
        AxisKind::Category { count } => {
            let max_idx = count.max(1) as f64 - 1.0;
            // Category `i` spans `[i - 0.5, i + 0.5]`: keep every category
            // touched by `[domain[0], domain[1]]`, at least one.
            let lo = (domain[0] + 0.5).floor().clamp(0.0, max_idx);
            let hi = (domain[1] - 0.5).ceil().clamp(0.0, max_idx);
            let (lo, hi) = if hi < lo {
                let mid = ((domain[0] + domain[1]) * 0.5).round().clamp(0.0, max_idx);
                (mid, mid)
            } else {
                (lo, hi)
            };
            [lo - 0.5, hi + 0.5]
        }
        AxisKind::Linear => {
            let fallback = valid_domain(base, kind).unwrap_or([0.0, 1.0]);
            let Some([mut lo, mut hi]) = valid_domain(domain, kind) else { return fallback };
            let base_span = (fallback[1] - fallback[0]).max(1e-300);
            let max_span = (base_span * MAX_ZOOM_OUT).min(f64::MAX * 0.25);
            let center = 0.5 * (lo + hi);
            let mag = center.abs().max(lo.abs()).max(hi.abs()).max(1e-300);
            // Stop where float cannot tell ticks apart (~12 significant digits).
            let min_span = (mag * f64::EPSILON * 1024.0).max(f64::MIN_POSITIVE * 1e4);
            let span = hi - lo;
            if span < min_span {
                let half = min_span * 0.5;
                lo = center - half;
                hi = center + half;
            } else if span > max_span {
                let half = max_span * 0.5;
                lo = center - half;
                hi = center + half;
            }
            // Keep pan within ±max_span of the data so the data never gets lost.
            let min_bound = fallback[0] - max_span;
            let max_bound = fallback[1] + max_span;
            if lo < min_bound {
                let shift = min_bound - lo;
                lo += shift;
                hi += shift;
            } else if hi > max_bound {
                let shift = hi - max_bound;
                lo -= shift;
                hi -= shift;
            }
            if lo.is_finite() && hi.is_finite() && lo < hi { [lo, hi] } else { fallback }
        }
        AxisKind::Log => {
            let fallback = valid_domain(base, kind).unwrap_or([1.0, 10.0]);
            let Some([lo, hi]) = valid_domain(domain, kind) else { return fallback };
            let (blo, bhi) = (fallback[0].ln(), fallback[1].ln());
            let base_span = (bhi - blo).max(1e-9);
            let max_span = (base_span * MAX_ZOOM_OUT).min(600.0);
            let (mut llo, mut lhi) = (lo.ln(), hi.ln());
            let center = 0.5 * (llo + lhi);
            let mag = center.abs().max(1.0);
            let min_span = mag * f64::EPSILON * 1024.0;
            let span = lhi - llo;
            if span < min_span {
                let half = min_span * 0.5;
                llo = center - half;
                lhi = center + half;
            } else if span > max_span {
                let half = max_span * 0.5;
                llo = center - half;
                lhi = center + half;
            }
            let min_bound = (blo - max_span).max(-690.0);
            let max_bound = (bhi + max_span).min(690.0);
            if llo < min_bound {
                let shift = min_bound - llo;
                llo += shift;
                lhi += shift;
            } else if lhi > max_bound {
                let shift = lhi - max_bound;
                llo -= shift;
                lhi -= shift;
            }
            let (out_lo, out_hi) = (llo.exp(), lhi.exp());
            if out_lo.is_finite() && out_hi.is_finite() && out_lo > 0.0 && out_hi > out_lo {
                [out_lo, out_hi]
            } else {
                fallback
            }
        }
    }
}

/// Scales a domain around `focus` by `factor`, respecting axis kind and limits.
fn scale_axis_domain(current: [f64; 2], base: [f64; 2], kind: AxisKind, focus: f64, factor: f64) -> [f64; 2] {
    if !factor.is_finite() || factor <= 0.0 || (factor - 1.0).abs() <= f64::EPSILON {
        return current;
    }
    if let AxisKind::Category { count } = kind {
        let cur_span = current[1] - current[0];
        let raw_lo = focus + (current[0] - focus) * factor;
        let raw_hi = focus + (current[1] - focus) * factor;
        let desired_count = (raw_hi - raw_lo).round().clamp(1.0, count.max(1) as f64) as usize;
        let cur_count = cur_span.round().max(1.0) as usize;
        // Guarantee a single wheel step changes category count when possible.
        let target_count = if factor < 1.0 && desired_count == cur_count && cur_count > 1 {
            cur_count - 1
        } else if factor > 1.0 && desired_count == cur_count && cur_count < count {
            cur_count + 1
        } else {
            desired_count
        };
        let frac = ((focus - current[0]) / cur_span.max(1e-9)).clamp(0.0, 1.0);
        let max_first = count.saturating_sub(target_count) as isize;
        let focus_idx = focus + 0.5;
        let first = (focus_idx - frac * target_count as f64).round() as isize;
        let first = first.clamp(0, max_first) as usize;
        let last = first + target_count - 1;
        return [first as f64 - 0.5, last as f64 + 0.5];
    }
    let next = scale_domain_around(current, focus, factor, kind.scale_type()).unwrap_or(current);
    clamp_domain(next, base, kind)
}

/// Converts a chart-local logical pointer position into `(domain_x, domain_y)`.
pub fn pixel_to_domain(
    pt: [f32; 2],
    plot: PlotRect,
    x_dom: [f64; 2],
    y_dom: [f64; 2],
    bounds: &DataBounds,
) -> Option<(f64, f64)> {
    if plot.width <= 0.0 || plot.height <= 0.0 {
        return None;
    }
    let x_scale = PixelScale::new(bounds.x_kind.scale_type(), x_dom, [plot.x, plot.right()]).ok()?;
    let y_range = if bounds.y_inverted { [plot.y, plot.bottom()] } else { [plot.bottom(), plot.y] };
    let y_scale = PixelScale::new(bounds.y_kind.scale_type(), y_dom, y_range).ok()?;
    let dx = x_scale.invert(pt[0])?;
    let dy = y_scale.invert(pt[1])?;
    (dx.is_finite() && dy.is_finite()).then_some((dx, dy))
}

/// Zooms X and/or Y around `pt` by `factor` (`< 1` zooms in).
pub fn zoom_around(
    view: &mut ChartViewState,
    bounds: &DataBounds,
    plot: PlotRect,
    pt: [f32; 2],
    factor: f64,
    zoom_x: bool,
    zoom_y: bool,
) -> bool {
    if (!zoom_x && !zoom_y) || !factor.is_finite() || factor <= 0.0 {
        return false;
    }
    let (cur_x, cur_y) = view.effective_domains(bounds);
    let Some((fx, fy)) = pixel_to_domain(pt, plot, cur_x, cur_y, bounds) else { return false };
    let mut changed = false;
    if zoom_x {
        let nx = scale_axis_domain(cur_x, bounds.x, bounds.x_kind, fx, factor);
        if nx != cur_x {
            view.set_x(Some(nx));
            changed = true;
        }
    }
    if zoom_y {
        let ny = scale_axis_domain(cur_y, bounds.y, bounds.y_kind, fy, factor);
        if ny != cur_y {
            view.set_y(Some(ny));
            changed = true;
        }
    }
    changed
}

/// Handles a wheel event (in wheel notches, positive = zoom in) according to
/// the chart zone under `pt`.
pub fn handle_wheel(
    view: &mut ChartViewState,
    bounds: &DataBounds,
    plot: PlotRect,
    pt: [f32; 2],
    zone: ChartZone,
    notches: f32,
) -> bool {
    if !notches.is_finite() || notches == 0.0 {
        return false;
    }
    let factor = WHEEL_ZOOM_STEP.powf(-f64::from(notches));
    match zone {
        ChartZone::Plot => zoom_around(view, bounds, plot, pt, factor, true, !bounds.kind.x_only_zoom()),
        ChartZone::XAxis => zoom_around(view, bounds, plot, [pt[0], plot.center()[1]], factor, true, false),
        ChartZone::YAxis => zoom_around(view, bounds, plot, [plot.center()[0], pt[1]], factor, false, true),
        ChartZone::Legend(_) | ChartZone::Outside => false,
    }
}

/// Handles a pinch gesture delta (`positive` zooms in) around `pt`.
pub fn handle_pinch(
    view: &mut ChartViewState,
    bounds: &DataBounds,
    plot: PlotRect,
    pt: [f32; 2],
    zone: ChartZone,
    delta: f32,
) -> bool {
    let Some(factor) = pinch_zoom_factor(delta) else { return false };
    match zone {
        ChartZone::Plot => zoom_around(view, bounds, plot, pt, factor, true, !bounds.kind.x_only_zoom()),
        ChartZone::XAxis => zoom_around(view, bounds, plot, [pt[0], plot.center()[1]], factor, true, false),
        ChartZone::YAxis => zoom_around(view, bounds, plot, [plot.center()[0], pt[1]], factor, false, true),
        ChartZone::Legend(_) | ChartZone::Outside => false,
    }
}

/// Starts a drag gesture on a button press inside the plot area.
pub fn begin_drag(
    view: &ChartViewState,
    bounds: &DataBounds,
    plot: PlotRect,
    pt: [f32; 2],
    middle: bool,
    shift: bool,
    ctrl: bool,
) -> Option<ActiveDrag> {
    if !plot.contains(pt[0], pt[1]) {
        return None;
    }
    let (cur_x, cur_y) = view.effective_domains(bounds);
    if middle || shift {
        Some(ActiveDrag::Pan {
            last: pt,
            start_x: view.x_range,
            start_y: view.y_range,
            current_x: cur_x,
            current_y: cur_y,
        })
    } else if ctrl {
        let (fx, fy) = pixel_to_domain(pt, plot, cur_x, cur_y, bounds)?;
        Some(ActiveDrag::AxisZoom {
            start: pt,
            focus_x: fx,
            focus_y: fy,
            start_x: view.x_range,
            start_y: view.y_range,
            base_x: cur_x,
            base_y: cur_y,
            axis: None,
        })
    } else {
        Some(ActiveDrag::BoxZoom { start: pt, end: pt })
    }
}

/// Updates an active drag gesture with the new chart-local pointer position.
/// Returns `true` if the view or drag overlay needs repainting.
pub fn update_drag(
    view: &mut ChartViewState,
    drag: &mut ActiveDrag,
    bounds: &DataBounds,
    plot: PlotRect,
    pt: [f32; 2],
) -> bool {
    match drag {
        ActiveDrag::BoxZoom { end, .. } => {
            if *end != pt {
                *end = pt;
                true
            } else {
                false
            }
        }
        ActiveDrag::Pan { last, current_x, current_y, .. } => {
            let dx = pt[0] - last[0];
            let dy = pt[1] - last[1];
            if dx == 0.0 && dy == 0.0 {
                return false;
            }
            *last = pt;
            let (nx, ny) = pan_domains(*current_x, *current_y, bounds, plot, dx, dy);
            *current_x = nx;
            *current_y = ny;
            let mut changed = false;
            let eff_x = match bounds.x_kind {
                AxisKind::Category { count } => snap_category_pan(nx, count),
                _ => nx,
            };
            let eff_y = match bounds.y_kind {
                AxisKind::Category { count } => snap_category_pan(ny, count),
                _ => ny,
            };
            if view.x_range != Some(eff_x) {
                view.set_x(Some(eff_x));
                changed = true;
            }
            if view.y_range != Some(eff_y) {
                view.set_y(Some(eff_y));
                changed = true;
            }
            changed
        }
        ActiveDrag::AxisZoom { start, focus_x, focus_y, base_x, base_y, axis, .. } => {
            let dx = pt[0] - start[0];
            let dy = pt[1] - start[1];
            if axis.is_none() && (dx.abs() >= MIN_BOX_ZOOM_PIXELS || dy.abs() >= MIN_BOX_ZOOM_PIXELS) {
                *axis = Some(if dx.abs() >= dy.abs() { AxisLock::X } else { AxisLock::Y });
            }
            let Some(lock) = *axis else { return false };
            let (fx, fy) = axis_zoom_factors(dx, if bounds.y_inverted { -dy } else { dy });
            match lock {
                AxisLock::X => {
                    let nx = scale_axis_domain(*base_x, bounds.x, bounds.x_kind, *focus_x, fx);
                    if view.x_range != Some(nx) {
                        view.set_x(Some(nx));
                        return true;
                    }
                }
                AxisLock::Y => {
                    let ny = scale_axis_domain(*base_y, bounds.y, bounds.y_kind, *focus_y, fy);
                    if view.y_range != Some(ny) {
                        view.set_y(Some(ny));
                        return true;
                    }
                }
            }
            false
        }
    }
}

/// Pans `(cur_x, cur_y)` by `(dx, dy)` screen pixels, using
/// `lace_viz::px::interaction::ChartInteraction` for continuous axes.
fn pan_domains(
    cur_x: [f64; 2],
    cur_y: [f64; 2],
    bounds: &DataBounds,
    plot: PlotRect,
    dx: f32,
    dy: f32,
) -> ([f64; 2], [f64; 2]) {
    let eff_dy = if bounds.y_inverted { -dy } else { dy };
    let mut inter = ChartInteraction::new(cur_x[0], cur_x[1], cur_y[0], cur_y[1])
        .with_x_scale(bounds.x_kind.scale_type())
        .with_y_scale(bounds.y_kind.scale_type())
        .with_size(plot.width.max(1.0), plot.height.max(1.0));
    inter.pan_by_pixels(dx, eff_dy);
    let nx = if bounds.x_kind.is_category() {
        let shift = f64::from(dx) / f64::from(plot.width.max(1.0)) * (cur_x[1] - cur_x[0]);
        clamp_cat_pan([cur_x[0] - shift, cur_x[1] - shift], bounds.x)
    } else {
        clamp_domain(inter.x_domain_array(), bounds.x, bounds.x_kind)
    };
    let ny = if bounds.y_kind.is_category() {
        let shift = f64::from(eff_dy) / f64::from(plot.height.max(1.0)) * (cur_y[1] - cur_y[0]);
        clamp_cat_pan([cur_y[0] + shift, cur_y[1] + shift], bounds.y)
    } else {
        clamp_domain(inter.y_domain_array(), bounds.y, bounds.y_kind)
    };
    (nx, ny)
}

/// Snaps a panned category domain by rounding the first visible category
/// while keeping the visible category count constant.
fn snap_category_pan(dom: [f64; 2], count: usize) -> [f64; 2] {
    let total = count.max(1);
    let win = ((dom[1] - dom[0]).round() as usize).clamp(1, total);
    let max_first = total.saturating_sub(win) as f64;
    let first = (dom[0] + 0.5).round().clamp(0.0, max_first);
    [first - 0.5, first + win as f64 - 0.5]
}

fn clamp_cat_pan(dom: [f64; 2], base: [f64; 2]) -> [f64; 2] {
    let span = (dom[1] - dom[0]).min(base[1] - base[0]);
    let mut lo = dom[0];
    let mut hi = lo + span;
    if lo < base[0] {
        lo = base[0];
        hi = lo + span;
    } else if hi > base[1] {
        hi = base[1];
        lo = hi - span;
    }
    [lo, hi]
}

/// Finishes an active drag gesture. Box zooms smaller than
/// [`MIN_BOX_ZOOM_PIXELS`] are ignored as clicks.
pub fn finish_drag(view: &mut ChartViewState, drag: ActiveDrag, bounds: &DataBounds, plot: PlotRect) -> bool {
    match drag {
        ActiveDrag::BoxZoom { start, end } => {
            let sy = if bounds.y_inverted { plot.bottom() - start[1] } else { start[1] - plot.y };
            let ey = if bounds.y_inverted { plot.bottom() - end[1] } else { end[1] - plot.y };
            let (cur_x, cur_y) = view.effective_domains(bounds);
            let Some([nx, ny]) = box_zoom_domains(
                cur_x,
                cur_y,
                bounds.x_kind.scale_type(),
                bounds.y_kind.scale_type(),
                (plot.width.max(1.0), plot.height.max(1.0)),
                (start[0] - plot.x, sy),
                (end[0] - plot.x, ey),
            ) else {
                return false;
            };
            let nx = clamp_domain(nx, bounds.x, bounds.x_kind);
            let ny = clamp_domain(ny, bounds.y, bounds.y_kind);
            view.set_ranges(Some(nx), Some(ny));
            true
        }
        ActiveDrag::Pan { current_x, current_y, .. } => {
            let mut changed = false;
            if let AxisKind::Category { count } = bounds.x_kind {
                let snapped = snap_category_pan(current_x, count);
                if view.x_range != Some(snapped) {
                    view.set_x(Some(snapped));
                    changed = true;
                }
            }
            if let AxisKind::Category { count } = bounds.y_kind {
                let snapped = snap_category_pan(current_y, count);
                if view.y_range != Some(snapped) {
                    view.set_y(Some(snapped));
                    changed = true;
                }
            }
            changed
        }
        ActiveDrag::AxisZoom { .. } => false,
    }
}

/// Cancels an active drag gesture, restoring the pre-drag ranges.
pub fn cancel_drag(view: &mut ChartViewState, drag: ActiveDrag) {
    match drag {
        ActiveDrag::BoxZoom { .. } => {}
        ActiveDrag::Pan { start_x, start_y, .. } | ActiveDrag::AxisZoom { start_x, start_y, .. } => {
            view.set_ranges(start_x, start_y);
        }
    }
}

/// Picks the pointer shape for a chart slot.
pub fn cursor_for(interactive: bool, zone: ChartZone, drag: Option<ActiveDrag>, shift: bool) -> ChartCursor {
    if let Some(d) = drag {
        return if d.is_pan() { ChartCursor::Grabbing } else { ChartCursor::Crosshair };
    }
    if matches!(zone, ChartZone::Legend(_)) {
        return ChartCursor::Pointer;
    }
    if !interactive {
        return ChartCursor::Default;
    }
    if matches!(zone, ChartZone::Plot) {
        if shift { ChartCursor::Grab } else { ChartCursor::Crosshair }
    } else {
        ChartCursor::Default
    }
}

/// Formats axis coordinates at a pointer position inside `plot`.
pub fn format_pointer_coords(
    pt: [f32; 2],
    plot: PlotRect,
    x_dom: [f64; 2],
    y_dom: [f64; 2],
    bounds: &DataBounds,
) -> Option<String> {
    if !plot.contains(pt[0], pt[1]) {
        return None;
    }
    let (dx, dy) = pixel_to_domain(pt, plot, x_dom, y_dom, bounds)?;
    let x_str = if bounds.x_kind.is_category() && !bounds.x_categories.is_empty() {
        let i = dx.round().clamp(0.0, (bounds.x_categories.len() - 1) as f64) as usize;
        bounds.x_categories[i].clone()
    } else {
        format_tick(dx)
    };
    Some(format!("{x_str}, {}", format_tick(dy)))
}

/// A window-space pointer position mapped into chart-local coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalPoint {
    pub screen: [f32; 2],
    pub logical: [f32; 2],
    pub canvas: [f32; 2],
    pub inside: bool,
}

/// Maps `window_pos` into chart-local screen and logical coordinates.
pub fn local_point(window_pos: [f32; 2], origin: [f32; 2], size: [f32; 2], scale: f32) -> LocalPoint {
    let s = scale.max(0.1);
    let lx = window_pos[0] - origin[0];
    let ly = window_pos[1] - origin[1];
    let inside = lx >= 0.0 && ly >= 0.0 && lx <= size[0] && ly <= size[1];
    let canvas = [(size[0] / s).max(1.0), (size[1] / s).max(1.0)];
    LocalPoint { screen: [lx, ly], logical: [lx / s, ly / s], canvas, inside }
}

/// True when the pointer moved less than the box-zoom drag threshold.
pub fn is_click(start: [f32; 2], end: [f32; 2]) -> bool {
    (end[0] - start[0]).hypot(end[1] - start[1]) < MIN_BOX_ZOOM_PIXELS
}

/// Converts smooth-scroll pixels into whole wheel notches, retaining the remainder in `rest`.
pub fn wheel_notches_from_pixels(rest: &mut f32, dy: f32, notch_px: f32) -> f32 {
    let total = *rest + dy;
    let n = (total / notch_px).trunc();
    *rest = total - n * notch_px;
    n
}

/// Classifies chart-local logical coordinate `pt` into a [`ChartZone`].
pub fn classify_zone(frame: &FrameLayout, pt: [f32; 2]) -> ChartZone {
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

/// Per-series non-decreasing X flags for sorted line culling.
pub fn line_series_sorted(data: &ChartData) -> Vec<bool> {
    match data {
        ChartData::Line { series, .. } => series
            .iter()
            .map(|s| match &s.x {
                None => true,
                Some(xs) => xs.windows(2).all(|w| w[0].is_nan() || w[1].is_nan() || w[0] <= w[1]),
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Read-only snapshot of a chart passed to the right-click menu builder.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartMenuInfo {
    pub has_legend: bool,
    pub x_changed: bool,
    pub y_changed: bool,
    pub show_crosshair: bool,
    pub show_tooltips: bool,
    pub show_grid: bool,
    pub show_legend: bool,
    /// Tooltip text or formatted axis coordinates under the right-click point;
    /// `None` when right-clicked outside the plot area.
    pub pointer_text: Option<String>,
    /// True when there is visible data to export as TSV.
    pub has_data: bool,
}

impl ChartMenuInfo {
    pub fn is_changed(&self) -> bool {
        self.x_changed || self.y_changed
    }
}

/// Typed commands for the chart right-click menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartMenuCommand {
    ResetView,
    ZoomIn,
    ZoomOut,
    ResetXAxis,
    ResetYAxis,
    ToggleCrosshair,
    ToggleTooltips,
    ToggleGrid,
    ToggleLegend,
    CopyAtPointer,
    CopyData,
    /// Copy the chart as a PNG.
    CopyPicture,
    /// Save the chart as a PNG or SVG file.
    SavePicture,
}

fn fmt_num(v: f64) -> String {
    if v.is_finite() { format!("{v}") } else { String::new() }
}

fn sanitize_tsv(text: &str) -> String {
    text.chars().map(|c| if matches!(c, '\t' | '\n' | '\r') { ' ' } else { c }).collect()
}

fn visible_named<'a, T>(
    items: &'a [T],
    hidden: &BTreeSet<String>,
    name_of: impl Fn(&'a T) -> Option<&'a str>,
) -> Vec<(String, &'a T)> {
    let legend = DataBounds::multi_legend_labels(items.iter().map(&name_of));
    items
        .iter()
        .enumerate()
        .filter(|(i, _)| !legend.get(*i).is_some_and(|l| hidden.contains(l)))
        .map(|(i, item)| (sanitize_tsv(&DataBounds::series_label(name_of(item), i)), item))
        .collect()
}

/// Exports the visible series of `data` as tab-separated text with a header
/// row. Numbers keep full precision and missing values are empty cells. Tabs
/// and line breaks in names, labels and axis titles become spaces.
pub fn format_tsv(data: &ChartData, hidden: &BTreeSet<String>) -> String {
    let mut lines: Vec<String> = Vec::new();
    match data {
        ChartData::Line { meta, series, .. } => {
            let visible = visible_named(series, hidden, |s| s.name.as_deref());
            if visible.is_empty() {
                return String::new();
            }
            let first_x = visible[0].1.x.as_deref();
            let first_len = visible[0].1.y.len();
            let shared_x = visible.iter().all(|(_, s)| match (first_x, s.x.as_deref()) {
                (None, None) => true,
                (Some(a), Some(b)) => {
                    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
                }
                _ => false,
            }) && visible.iter().all(|(_, s)| s.y.len() == first_len);
            if shared_x {
                let x_hdr = sanitize_tsv(meta.x_label.as_deref().filter(|s| !s.is_empty()).unwrap_or("x"));
                let mut hdr = vec![x_hdr];
                for (name, _) in &visible {
                    hdr.push(name.clone());
                }
                lines.push(hdr.join("\t"));
                for r in 0..first_len {
                    let xv = first_x.map_or(r as f64, |xs| xs[r]);
                    let mut row = vec![fmt_num(xv)];
                    for (_, s) in &visible {
                        row.push(fmt_num(s.y[r]));
                    }
                    lines.push(row.join("\t"));
                }
            } else {
                let mut hdr = Vec::with_capacity(visible.len() * 2);
                for (name, _) in &visible {
                    hdr.push(format!("{name} x"));
                    hdr.push(format!("{name} y"));
                }
                lines.push(hdr.join("\t"));
                let max_len = visible.iter().map(|(_, s)| s.y.len()).max().unwrap_or(0);
                for r in 0..max_len {
                    let mut row = Vec::with_capacity(visible.len() * 2);
                    for (_, s) in &visible {
                        if r < s.y.len() {
                            let xv = s.x.as_ref().map_or(r as f64, |xs| xs[r]);
                            row.push(fmt_num(xv));
                            row.push(fmt_num(s.y[r]));
                        } else {
                            row.push(String::new());
                            row.push(String::new());
                        }
                    }
                    lines.push(row.join("\t"));
                }
            }
        }
        ChartData::Scatter { meta, x, y, color, .. } => {
            let x_hdr = sanitize_tsv(meta.x_label.as_deref().filter(|s| !s.is_empty()).unwrap_or("x"));
            let y_hdr = sanitize_tsv(meta.y_label.as_deref().filter(|s| !s.is_empty()).unwrap_or("y"));
            let mut hdr = vec![x_hdr, y_hdr];
            if color.is_some() {
                hdr.push("color".to_string());
            }
            lines.push(hdr.join("\t"));
            for i in 0..x.len().min(y.len()) {
                let mut row = vec![fmt_num(x[i]), fmt_num(y[i])];
                if let Some(cs) = color {
                    row.push(cs.get(i).copied().map(fmt_num).unwrap_or_default());
                }
                lines.push(row.join("\t"));
            }
        }
        ChartData::Bar { labels, series, .. } => {
            let visible = visible_named(series, hidden, |s| s.name.as_deref());
            if visible.is_empty() {
                return String::new();
            }
            let mut hdr = vec!["label".to_string()];
            for (name, _) in &visible {
                hdr.push(name.clone());
            }
            lines.push(hdr.join("\t"));
            for (ci, label) in labels.iter().enumerate() {
                let mut row = vec![sanitize_tsv(label)];
                for (_, s) in &visible {
                    row.push(s.values.get(ci).copied().map(fmt_num).unwrap_or_default());
                }
                lines.push(row.join("\t"));
            }
        }
        ChartData::Histogram { edges, counts, .. } => {
            lines.push("bin_start\tbin_end\tcount".to_string());
            for (i, &c) in counts.iter().enumerate() {
                let lo = edges.get(i).copied().unwrap_or(f64::NAN);
                let hi = edges.get(i + 1).copied().unwrap_or(f64::NAN);
                lines.push(format!("{}\t{}\t{}", fmt_num(lo), fmt_num(hi), fmt_num(c)));
            }
        }
        ChartData::Heatmap { values, x, y, .. } => {
            let cols = values.first().map_or(0, Vec::len);
            let mut hdr = vec!["y".to_string()];
            for c in 0..cols {
                let xv = x.as_ref().and_then(|xs| xs.get(c).copied()).unwrap_or(c as f64);
                hdr.push(fmt_num(xv));
            }
            lines.push(hdr.join("\t"));
            for (r, row_vals) in values.iter().enumerate() {
                let yv = y.as_ref().and_then(|ys| ys.get(r).copied()).unwrap_or(r as f64);
                let mut row = vec![fmt_num(yv)];
                for &v in row_vals {
                    row.push(fmt_num(v));
                }
                lines.push(row.join("\t"));
            }
        }
        ChartData::Box { groups, .. } => {
            lines.push("group\tmin\tq1\tmedian\tq3\tmax\toutliers".to_string());
            for g in groups {
                let outliers = g.outliers.iter().copied().map(fmt_num).collect::<Vec<_>>().join(",");
                lines.push(format!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    sanitize_tsv(&g.name),
                    fmt_num(g.min),
                    fmt_num(g.q1),
                    fmt_num(g.median),
                    fmt_num(g.q3),
                    fmt_num(g.max),
                    outliers
                ));
            }
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use weave_protocol::chart::{BarSeriesData, BoxGroup, ChartMeta, LineSeries};

    fn plot() -> PlotRect {
        PlotRect::new(40.0, 20.0, 200.0, 100.0)
    }

    fn linear_bounds() -> DataBounds {
        DataBounds {
            kind: ChartKind::Line,
            x: [0.0, 100.0],
            y: [0.0, 50.0],
            x_kind: AxisKind::Linear,
            y_kind: AxisKind::Linear,
            y_inverted: false,
            legend_labels: vec!["A".into(), "B".into()],
            has_visible_data: true,
            has_any_data: true,
            x_categories: Vec::new(),
        }
    }

    #[test]
    fn wheel_zooms_both_or_single_axis_around_pointer() {
        let mut view = ChartViewState::default();
        let b = linear_bounds();
        let p = plot();
        let center = p.center();
        assert!(handle_wheel(&mut view, &b, p, center, ChartZone::Plot, 2.0));
        let (x, y) = view.effective_domains(&b);
        assert!(x[1] - x[0] < 100.0 && y[1] - y[0] < 50.0);
        // Center stays anchored.
        assert!(((x[0] + x[1]) * 0.5 - 50.0).abs() < 1e-6);
        assert!(((y[0] + y[1]) * 0.5 - 25.0).abs() < 1e-6);

        // Over X axis only changes X.
        let mut v2 = ChartViewState::default();
        assert!(handle_wheel(&mut v2, &b, p, [p.x + 50.0, p.bottom() + 10.0], ChartZone::XAxis, 1.0));
        assert!(v2.x_range.is_some());
        assert!(v2.y_range.is_none());

        // Over Y axis only changes Y.
        let mut v3 = ChartViewState::default();
        assert!(handle_wheel(&mut v3, &b, p, [p.x - 10.0, p.y + 50.0], ChartZone::YAxis, 1.0));
        assert!(v3.x_range.is_none());
        assert!(v3.y_range.is_some());

        // Outside does nothing.
        let mut v4 = ChartViewState::default();
        assert!(!handle_wheel(&mut v4, &b, p, [5.0, 5.0], ChartZone::Outside, 1.0));
        assert!(!v4.is_changed());
    }

    #[test]
    fn pinch_zooms_like_lace() {
        let mut view = ChartViewState::default();
        let b = linear_bounds();
        let p = plot();
        assert!(handle_pinch(&mut view, &b, p, p.center(), ChartZone::Plot, 0.5));
        let (x, _) = view.effective_domains(&b);
        assert!(x[1] - x[0] < 100.0);
        assert!(!handle_pinch(&mut view, &b, p, p.center(), ChartZone::Plot, f32::NAN));
    }

    #[test]
    fn box_zoom_in_out_and_click_ignored() {
        let mut view = ChartViewState::default();
        let b = linear_bounds();
        let p = plot();
        // Drag under 4 px is a click and changes nothing.
        let mut drag = begin_drag(&view, &b, p, [100.0, 50.0], false, false, false).unwrap();
        update_drag(&mut view, &mut drag, &b, p, [103.0, 53.0]);
        assert!(!finish_drag(&mut view, drag, &b, p));
        assert!(!view.is_changed());

        // Left-to-right zooms in.
        let mut drag = begin_drag(&view, &b, p, [90.0, 45.0], false, false, false).unwrap();
        update_drag(&mut view, &mut drag, &b, p, [190.0, 95.0]);
        assert!(finish_drag(&mut view, drag, &b, p));
        let (x, y) = view.effective_domains(&b);
        assert!((x[0] - 25.0).abs() < 1e-3 && (x[1] - 75.0).abs() < 1e-3);
        assert!((y[0] - 12.5).abs() < 1e-3 && (y[1] - 37.5).abs() < 1e-3);

        // Right-to-left zooms out.
        let mut drag = begin_drag(&view, &b, p, [190.0, 45.0], false, false, false).unwrap();
        update_drag(&mut view, &mut drag, &b, p, [90.0, 95.0]);
        assert!(finish_drag(&mut view, drag, &b, p));
        let (x2, y2) = view.effective_domains(&b);
        assert!(x2[1] - x2[0] > x[1] - x[0]);
        assert!(y2[1] - y2[0] > y[1] - y[0]);
    }

    #[test]
    fn pan_and_escape_restores_auto_state() {
        let mut view = ChartViewState::default();
        let b = linear_bounds();
        let p = plot();
        let mut drag = begin_drag(&view, &b, p, [140.0, 70.0], true, false, false).unwrap();
        assert!(drag.is_pan());
        update_drag(&mut view, &mut drag, &b, p, [120.0, 60.0]);
        assert!(view.is_changed());
        let (x, _) = view.effective_domains(&b);
        assert!(x[0] > 0.0, "dragging left shifts view right");
        cancel_drag(&mut view, drag);
        assert!(!view.is_changed(), "escape restores auto None state");

        // Shift+left also pans.
        let drag2 = begin_drag(&view, &b, p, [140.0, 70.0], false, true, false).unwrap();
        assert!(drag2.is_pan());
    }

    #[test]
    fn ctrl_drag_stretches_one_axis_and_cancels_cleanly() {
        let mut view = ChartViewState::default();
        let b = linear_bounds();
        let p = plot();
        let mut drag = begin_drag(&view, &b, p, [140.0, 70.0], false, false, true).unwrap();
        update_drag(&mut view, &mut drag, &b, p, [190.0, 75.0]);
        assert!(view.x_range.is_some());
        assert!(view.y_range.is_none(), "locked to X axis only");
        let (x, _) = view.effective_domains(&b);
        assert!(x[1] - x[0] < 100.0);
        cancel_drag(&mut view, drag);
        assert!(!view.is_changed());
    }

    #[test]
    fn zoom_limits_and_log_stay_valid_and_positive() {
        let b = linear_bounds();
        // Zoom out stops at 10x data span.
        let huge = clamp_domain([-1e6, 1e6], b.x, AxisKind::Linear);
        assert!((huge[1] - huge[0] - 1000.0).abs() < 1e-6);

        // Zoom in stops where float can still tell ticks apart.
        let tiny = clamp_domain([50.0, 50.0 + 1e-18], b.x, AxisKind::Linear);
        assert!(tiny[1] > tiny[0]);
        assert!(tiny[1] - tiny[0] > 1e-15);

        // Log axis never reaches 0 or below.
        let log_b = DataBounds {
            x: [1.0, 1000.0],
            y: [1.0, 1000.0],
            x_kind: AxisKind::Log,
            y_kind: AxisKind::Log,
            ..linear_bounds()
        };
        let mut view = ChartViewState::default();
        let p = plot();
        handle_wheel(&mut view, &log_b, p, p.center(), ChartZone::Plot, -50.0);
        let (lx, ly) = view.effective_domains(&log_b);
        assert!(lx[0] > 0.0 && lx[1] > lx[0] && lx[0].is_finite() && lx[1].is_finite());
        assert!(ly[0] > 0.0 && ly[1] > ly[0] && ly[0].is_finite() && ly[1].is_finite());
        let clamped_neg = clamp_domain([-5.0, 10.0], log_b.x, AxisKind::Log);
        assert_eq!(clamped_neg, log_b.x);
    }

    #[test]
    fn category_axis_snaps_to_whole_categories_at_least_one() {
        let kind = AxisKind::Category { count: 5 };
        let base = [-0.5, 4.5];
        assert_eq!(clamp_domain([1.2, 2.8], base, kind), [0.5, 3.5]);
        assert_eq!(clamp_domain([2.1, 2.2], base, kind), [1.5, 2.5]);
        let mut view = ChartViewState::default();
        let b = DataBounds { x: base, x_kind: kind, ..linear_bounds() };
        let p = plot();
        for _ in 0..20 {
            handle_wheel(&mut view, &b, p, p.center(), ChartZone::XAxis, 1.0);
        }
        let (x, _) = view.effective_domains(&b);
        assert!((x[1] - x[0] - 1.0).abs() < 1e-9, "at least one category: {x:?}");
    }

    #[test]
    fn heatmap_inverted_y_pans_and_box_zooms_correctly() {
        let data = ChartData::Heatmap {
            meta: ChartMeta::default(),
            values: vec![vec![1.0, 2.0, 3.0], vec![4.0, 5.0, 6.0], vec![7.0, 8.0, 9.0]],
            x: Some(vec![0.0, 1.0, 2.0]),
            y: Some(vec![0.0, 10.0, 20.0]),
            color_scale: "viridis".into(),
        };
        let bounds = DataBounds::compute(&data, &BTreeSet::new());
        assert!(bounds.y_inverted);
        let p = PlotRect::new(0.0, 0.0, 100.0, 100.0);
        let (top_x, top_y) = pixel_to_domain([0.0, 0.0], p, bounds.x, bounds.y, &bounds).unwrap();
        let (_, bot_y) = pixel_to_domain([0.0, 100.0], p, bounds.x, bounds.y, &bounds).unwrap();
        assert!((top_x - bounds.x[0]).abs() < 1e-6);
        assert!(top_y < bot_y, "row 0 is at the top: {top_y} vs {bot_y}");

        // Box zoom top-left quarter maps to lower Y values (top rows).
        let mut view = ChartViewState::default();
        let mut drag = begin_drag(&view, &bounds, p, [0.0, 0.0], false, false, false).unwrap();
        update_drag(&mut view, &mut drag, &bounds, p, [50.0, 50.0]);
        assert!(finish_drag(&mut view, drag, &bounds, p));
        let (_, zy) = view.effective_domains(&bounds);
        assert!(zy[1] < bounds.y[1], "zooming top half keeps lower row indices: {zy:?}");
    }

    #[test]
    fn new_data_keeps_overlapping_zoom_and_resets_when_disjoint_or_kind_changes() {
        let mut view = ChartViewState::default();
        let b1 = linear_bounds();
        view.reconcile_data(&b1);
        view.set_ranges(Some([20.0, 60.0]), Some([10.0, 30.0]));

        // Overlapping new data keeps user zoom.
        let b2 = DataBounds { x: [10.0, 200.0], y: [0.0, 100.0], ..b1.clone() };
        assert!(!view.reconcile_data(&b2));
        assert_eq!(view.x_range, Some([20.0, 60.0]));
        assert_eq!(view.y_range, Some([10.0, 30.0]));

        // Disjoint new data resets back to auto.
        let b3 = DataBounds { x: [500.0, 600.0], y: [0.0, 100.0], ..b1.clone() };
        assert!(view.reconcile_data(&b3));
        assert_eq!(view.x_range, None);
        assert_eq!(view.y_range, None);

        // Kind change resets zoom.
        view.set_ranges(Some([510.0, 550.0]), None);
        let b4 = DataBounds {
            kind: ChartKind::Bar,
            x: [-0.5, 2.5],
            x_kind: AxisKind::Category { count: 3 },
            ..b3
        };
        assert!(view.reconcile_data(&b4));
        assert_eq!(view.x_range, None);
    }

    #[test]
    fn hidden_series_follow_names_and_tsv_exports_visible_only() {
        let data = ChartData::Line {
            meta: ChartMeta { x_label: Some("t".into()), ..Default::default() },
            series: vec![
                LineSeries { name: Some("A".into()), x: Some(vec![0.0, 1.0]), y: vec![1.5, f64::NAN] },
                LineSeries { name: Some("B".into()), x: Some(vec![0.0, 1.0]), y: vec![2.5, 3.5] },
            ],
            show_points: false,
        };
        let mut view = ChartViewState::default();
        view.toggle_series("B");
        let b = DataBounds::compute(&data, &view.hidden_series);
        assert!(b.has_visible_data);
        assert!(b.y[1] < 3.0, "auto Y follows visible series A only: {:?}", b.y);
        assert_eq!(format_tsv(&data, &view.hidden_series), "t\tA\n0\t1.5\n1\t");

        view.toggle_series("A");
        let b_all = DataBounds::compute(&data, &view.hidden_series);
        assert!(!b_all.has_visible_data);
        assert!(b_all.has_any_data);
        assert_eq!(b_all.legend_labels, vec!["A", "B"]);
        assert_eq!(format_tsv(&data, &view.hidden_series), "");

        let bar = ChartData::Bar {
            meta: ChartMeta::default(),
            labels: vec!["Q1".into(), "Q2".into()],
            series: vec![BarSeriesData { name: Some("Sales".into()), values: vec![10.0, f64::NAN] }],
            mode: BarStackMode::Grouped,
        };
        assert_eq!(format_tsv(&bar, &BTreeSet::new()), "label\tSales\nQ1\t10\nQ2\t");

        let bx = ChartData::Box {
            meta: ChartMeta::default(),
            groups: vec![BoxGroup {
                name: "G1".into(),
                min: 0.0,
                q1: 1.0,
                median: 2.0,
                q3: 3.0,
                max: 4.0,
                outliers: vec![5.0],
            }],
        };
        assert_eq!(
            format_tsv(&bx, &BTreeSet::new()),
            "group\tmin\tq1\tmedian\tq3\tmax\toutliers\nG1\t0\t1\t2\t3\t4\t5"
        );
    }

    #[test]
    fn cursor_shapes_match_spec() {
        assert_eq!(cursor_for(true, ChartZone::Legend(0), None, false), ChartCursor::Pointer);
        assert_eq!(cursor_for(true, ChartZone::Plot, None, false), ChartCursor::Crosshair);
        assert_eq!(cursor_for(true, ChartZone::Plot, None, true), ChartCursor::Grab);
        let pan = ActiveDrag::Pan {
            last: [0.0, 0.0],
            start_x: None,
            start_y: None,
            current_x: [0.0, 1.0],
            current_y: [0.0, 1.0],
        };
        assert_eq!(cursor_for(true, ChartZone::Plot, Some(pan), false), ChartCursor::Grabbing);
        assert_eq!(cursor_for(false, ChartZone::Plot, None, false), ChartCursor::Default);
    }

    #[test]
    fn bar_histogram_and_box_zoom_x_only_on_wheel_pinch_and_menu() {
        let p = PlotRect::new(0.0, 0.0, 200.0, 100.0);
        let bar = ChartData::Bar {
            meta: ChartMeta::default(),
            labels: vec!["A".into(), "B".into(), "C".into(), "D".into()],
            series: vec![BarSeriesData { name: Some("S".into()), values: vec![2.0, 5.0, 3.0, 8.0] }],
            mode: BarStackMode::Grouped,
        };
        let hist = ChartData::Histogram {
            meta: ChartMeta::default(),
            name: None,
            edges: vec![0.0, 1.0, 2.0, 3.0, 4.0],
            counts: vec![3.0, 7.0, 5.0, 2.0],
        };
        let bx = ChartData::Box {
            meta: ChartMeta::default(),
            groups: (0..4)
                .map(|i| BoxGroup {
                    name: format!("G{i}"),
                    min: 0.0,
                    q1: 1.0,
                    median: 2.0,
                    q3: 3.0,
                    max: 4.0,
                    outliers: vec![],
                })
                .collect(),
        };

        for (label, data) in [("bar", bar), ("hist", hist), ("box", bx)] {
            let b = DataBounds::compute(&data, &BTreeSet::new());
            assert!(b.kind.x_only_zoom(), "{label} should zoom x only");

            // Wheel on plot zooms X only.
            let mut v = ChartViewState::default();
            assert!(handle_wheel(&mut v, &b, p, p.center(), ChartZone::Plot, 2.0));
            assert!(v.x_range.is_some(), "{label} wheel zoomed X");
            assert_eq!(v.y_range, None, "{label} wheel must keep Y at auto");

            // Pinch on plot zooms X only.
            let mut v = ChartViewState::default();
            assert!(handle_pinch(&mut v, &b, p, p.center(), ChartZone::Plot, 0.4));
            assert!(v.x_range.is_some(), "{label} pinch zoomed X");
            assert_eq!(v.y_range, None, "{label} pinch must keep Y at auto");

            // Menu ZoomIn / ZoomOut zoom X only.
            let mut v = ChartViewState::default();
            assert!(v.apply_menu_command(ChartMenuCommand::ZoomIn, &b, p));
            assert!(v.x_range.is_some(), "{label} menu ZoomIn zoomed X");
            assert_eq!(v.y_range, None, "{label} menu ZoomIn must keep Y at auto");
            assert!(v.apply_menu_command(ChartMenuCommand::ZoomOut, &b, p));
            assert_eq!(v.y_range, None, "{label} menu ZoomOut must keep Y at auto");

            // Wheel over Y axis labels still zooms Y.
            let mut v = ChartViewState::default();
            assert!(handle_wheel(&mut v, &b, p, [-10.0, 50.0], ChartZone::YAxis, 2.0));
            assert_eq!(v.x_range, None, "{label} Y-axis wheel leaves X alone");
            assert!(v.y_range.is_some(), "{label} Y-axis wheel zooms Y");

            // Box zoom still zooms both X and Y.
            let mut v = ChartViewState::default();
            let mut drag = begin_drag(&v, &b, p, [20.0, 20.0], false, false, false).unwrap();
            update_drag(&mut v, &mut drag, &b, p, [120.0, 80.0]);
            assert!(finish_drag(&mut v, drag, &b, p));
            assert!(v.x_range.is_some() && v.y_range.is_some(), "{label} box zoom zooms both axes");

            // Vertical Ctrl+drag still zooms Y.
            let mut v = ChartViewState::default();
            let mut drag = begin_drag(&v, &b, p, [100.0, 50.0], false, false, true).unwrap();
            update_drag(&mut v, &mut drag, &b, p, [100.0, 10.0]);
            assert!(v.y_range.is_some(), "{label} Ctrl+drag zooms Y");
        }
    }

    #[test]
    fn category_pan_keeps_visible_count_constant() {
        let kind = AxisKind::Category { count: 6 };
        let b = DataBounds { kind: ChartKind::Bar, x: [-0.5, 5.5], x_kind: kind, ..linear_bounds() };
        let p = PlotRect::new(0.0, 0.0, 300.0, 100.0);
        let mut view = ChartViewState::default();
        view.set_x(Some([0.5, 3.5])); // 3 visible categories: 1, 2, 3

        let mut drag = begin_drag(&view, &b, p, [150.0, 50.0], true, false, false).unwrap();
        // Several small steps right (panning window left toward category 0).
        let mut x = 150.0_f32;
        for _ in 0..25 {
            x += 12.0;
            update_drag(&mut view, &mut drag, &b, p, [x, 50.0]);
            let dom = view.x_range.expect("x range set");
            let count = (dom[1] - dom[0]).round() as usize;
            assert_eq!(count, 3, "count changed while panning left at x={x}: {dom:?}");
            assert!(dom[0] >= -0.5 - 1e-9 && dom[1] <= 5.5 + 1e-9, "out of bounds: {dom:?}");
        }
        assert_eq!(view.x_range, Some([-0.5, 2.5]), "clamped cleanly at left end");

        // Now many small steps left (panning window right toward category 5).
        for _ in 0..50 {
            x -= 12.0;
            update_drag(&mut view, &mut drag, &b, p, [x, 50.0]);
            let dom = view.x_range.expect("x range set");
            let count = (dom[1] - dom[0]).round() as usize;
            assert_eq!(count, 3, "count changed while panning right at x={x}: {dom:?}");
            assert!(dom[0] >= -0.5 - 1e-9 && dom[1] <= 5.5 + 1e-9, "out of bounds: {dom:?}");
        }
        assert_eq!(view.x_range, Some([2.5, 5.5]), "clamped cleanly at right end");

        // Small partial shift and release must keep count == 3.
        let mut view2 = ChartViewState::default();
        view2.set_x(Some([0.5, 3.5]));
        let mut drag2 = begin_drag(&view2, &b, p, [150.0, 50.0], true, false, false).unwrap();
        update_drag(&mut view2, &mut drag2, &b, p, [175.0, 50.0]);
        let _ = finish_drag(&mut view2, drag2, &b, p);
        let dom = view2.x_range.unwrap();
        assert_eq!((dom[1] - dom[0]).round() as usize, 3, "count after release: {dom:?}");
    }

    #[test]
    fn format_tsv_sanitizes_tabs_and_newlines() {
        let line = ChartData::Line {
            meta: ChartMeta { x_label: Some("time\t(s)\n".into()), ..Default::default() },
            series: vec![LineSeries { name: Some("Ser\tA\r\n1".into()), x: Some(vec![0.0]), y: vec![1.0] }],
            show_points: false,
        };
        let tsv = format_tsv(&line, &BTreeSet::new());
        let rows: Vec<&str> = tsv.lines().collect();
        assert_eq!(rows.len(), 2, "must stay 2 rows: {tsv:?}");
        assert_eq!(rows[0].split('\t').count(), 2, "header must stay 2 cols: {:?}", rows[0]);

        let bar = ChartData::Bar {
            meta: ChartMeta::default(),
            labels: vec!["Q1\tA\nB".into()],
            series: vec![BarSeriesData { name: Some("Val\r\nX".into()), values: vec![2.0] }],
            mode: BarStackMode::Grouped,
        };
        let tsv = format_tsv(&bar, &BTreeSet::new());
        let rows: Vec<&str> = tsv.lines().collect();
        assert_eq!(rows.len(), 2, "bar must stay 2 rows: {tsv:?}");
        assert_eq!(rows[0].split('\t').count(), 2);
        assert_eq!(rows[1].split('\t').count(), 2);

        let bx = ChartData::Box {
            meta: ChartMeta::default(),
            groups: vec![BoxGroup {
                name: "G\t1\n2".into(),
                min: 0.0,
                q1: 1.0,
                median: 2.0,
                q3: 3.0,
                max: 4.0,
                outliers: vec![],
            }],
        };
        let tsv = format_tsv(&bx, &BTreeSet::new());
        let rows: Vec<&str> = tsv.lines().collect();
        assert_eq!(rows.len(), 2, "box must stay 2 rows: {tsv:?}");
        assert_eq!(rows[1].split('\t').count(), 7);

        let hm = ChartData::Heatmap {
            meta: ChartMeta {
                x_label: Some("col\tidx".into()),
                y_label: Some("row\nidx".into()),
                ..Default::default()
            },
            values: vec![vec![1.0]],
            x: Some(vec![0.0]),
            y: Some(vec![0.0]),
            color_scale: "viridis".into(),
        };
        let tsv = format_tsv(&hm, &BTreeSet::new());
        let rows: Vec<&str> = tsv.lines().collect();
        assert_eq!(rows.len(), 2, "heatmap must stay 2 rows: {tsv:?}");
        assert_eq!(rows[0].split('\t').count(), 2);
    }
}
