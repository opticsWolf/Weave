// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Draws a laid out chart on a [`Surface`]: the window's, or an SVG file's.
//! Everything here is in logical pixels from the chart's top left corner.

use lace_viz::px::Rgb;
use lace_viz::px::layout::{ColorbarLayout, FrameLayout, Rect};

use crate::layout::{PreparedBody, PreparedChart, fit_text_with, place_x_ticks};
use crate::view::ChartViewState;

/// A colour, each part 0 to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    /// A solid colour from `0xRRGGBB`.
    pub const fn hex(rgb: u32) -> Color {
        Color {
            r: ((rgb >> 16) & 0xff) as f32 / 255.0,
            g: ((rgb >> 8) & 0xff) as f32 / 255.0,
            b: (rgb & 0xff) as f32 / 255.0,
            a: 1.0,
        }
    }

    fn of(rgb: Rgb, a: f32) -> Color {
        Color { r: f32::from(rgb.r) / 255.0, g: f32::from(rgb.g) / 255.0, b: f32::from(rgb.b) / 255.0, a }
    }

    /// The colour, *k* times as opaque.
    #[must_use]
    pub fn opacity(self, k: f32) -> Color {
        Color { a: self.a * k, ..self }
    }
}

/// The colours and the label size a chart is drawn with.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartColors {
    pub background: Color,
    pub grid: Color,
    pub axis: Color,
    pub label: Color,
    pub foreground: Color,
    pub muted: Color,
    /// A series' colour, by its number; they repeat.
    pub palette: Vec<Color>,
    pub font_size: f32,
}

impl ChartColors {
    /// Dark ink on white, for paper and documents.
    pub fn light() -> ChartColors {
        ChartColors {
            background: Color::hex(0xffffff),
            grid: Color::hex(0xe3e6ea),
            axis: Color::hex(0x9aa3ad),
            label: Color::hex(0x55606c),
            foreground: Color::hex(0x1c2229),
            muted: Color::hex(0x6f7a86),
            palette: [0x2a78d6, 0xe07b1a, 0x1f9d63, 0x8a5bd1, 0xc99a06, 0xd1495b].map(Color::hex).into(),
            font_size: 10.0,
        }
    }

    /// Light ink on a dark ground, for slides and screens.
    pub fn dark() -> ChartColors {
        ChartColors {
            background: Color::hex(0x17191d),
            grid: Color::hex(0x30353c),
            axis: Color::hex(0x5b6570),
            label: Color::hex(0xa9b2bd),
            foreground: Color::hex(0xeceff3),
            muted: Color::hex(0x8a94a0),
            palette: [0x5aa2f0, 0xf09a4a, 0x4cc38a, 0xb08cf0, 0xe3bd3f, 0xef7585].map(Color::hex).into(),
            font_size: 10.0,
        }
    }

    pub fn series(&self, index: usize) -> Color {
        if self.palette.is_empty() { self.axis } else { self.palette[index % self.palette.len()] }
    }
}

/// A straight line from one point to another.
pub type Segment = ([f32; 2], [f32; 2]);

/// What a chart is drawn on.
pub trait Surface {
    /// A filled rectangle; a radius of half its side makes it a circle.
    fn rect(&mut self, rect: Rect, radius: f32, color: Color);
    /// Lines, those that meet end to start being one line.
    fn lines(&mut self, lines: &[Segment], color: Color, width: f32);
    /// How wide *text* is at *size*.
    fn measure(&mut self, text: &str, size: f32) -> f32;
    /// One line of text, the top left of its line (*size* tall) at *at*.
    fn text(&mut self, text: &str, at: [f32; 2], size: f32, color: Color);
}

/// Draws a chart's parts on *surface*, cut off at *clip*.
pub struct Pen<'a, S> {
    surface: &'a mut S,
    colors: &'a ChartColors,
    canvas: [f32; 2],
    clip: Rect,
}

impl<'a, S: Surface> Pen<'a, S> {
    /// A pen for a chart *canvas* large.
    pub fn new(surface: &'a mut S, colors: &'a ChartColors, canvas: [f32; 2]) -> Self {
        Pen { surface, colors, canvas, clip: Rect::new(0.0, 0.0, canvas[0], canvas[1]) }
    }

    /// Fill the whole chart with its background.
    pub fn background(&mut self) {
        self.rect(self.clip, 0.0, self.colors.background);
    }

    /// *text* in the middle of the chart, in place of one.
    pub fn message(&mut self, text: &str, color: Color) {
        let [w, h] = self.canvas;
        self.centered(text, Rect::new(0.0, 0.0, w, h), 10.5, 4.0, color);
    }

    /// The chart's data, and the grid under it.
    pub fn data(&mut self, chart: &PreparedChart, view: &ChartViewState) {
        let plot = chart.chrome.frame.plot;
        self.clip = plot;
        let muted = self.colors.muted;
        if view.show_grid && !matches!(chart.body, PreparedBody::Heatmap { .. }) {
            self.grid(&chart.chrome.frame);
        }
        match &chart.body {
            PreparedBody::Line { segments, singles, show_points, all_hidden, .. } => {
                if *all_hidden {
                    self.centered("(all series hidden)", plot, 10.0, 2.0, muted);
                }
                for ((si, lines), (_, points)) in segments.iter().zip(singles) {
                    let color = self.colors.series(*si);
                    for line in lines {
                        let pairs: Vec<Segment> = line.windows(2).map(|p| (p[0], p[1])).collect();
                        self.lines(&pairs, color, 1.5);
                        if *show_points {
                            line.iter().for_each(|pt| self.circle(*pt, 2.5, color));
                        }
                    }
                    points.iter().for_each(|pt| self.circle(*pt, 2.5, color));
                }
            }
            PreparedBody::Scatter { points, colorbar } => {
                for pt in points {
                    let color = match pt.color {
                        Some(rgb) => Color::of(rgb, 0.9),
                        None if colorbar.is_some() => muted,
                        None => self.colors.series(0),
                    };
                    self.circle(pt.pos, pt.radius, color);
                }
            }
            PreparedBody::Bar { bars, border_radius, all_hidden, .. } => {
                if *all_hidden {
                    self.centered("(all series hidden)", plot, 10.0, 2.0, muted);
                }
                for b in bars.iter().filter(|b| !b.missing) {
                    self.rect(b.rect, *border_radius, self.colors.series(b.series));
                }
            }
            PreparedBody::Histogram { bars } => {
                bars.iter().for_each(|b| self.rect(b.rect, 0.5, self.colors.series(0)));
            }
            PreparedBody::Heatmap { cells, .. } => {
                for cell in cells {
                    if let Some(rgb) = cell.color {
                        self.rect(cell.rect, 0.0, Color::of(rgb, 1.0));
                    }
                }
            }
            PreparedBody::Box { boxes, stroke_width, outlier_radius } => {
                let color = self.colors.series(0);
                for b in boxes {
                    self.rect(b.rect, 1.0, color.opacity(0.35));
                    self.outline(b.rect, color, *stroke_width);
                    self.lines(&[(b.median[0], b.median[1])], color, stroke_width.max(1.8));
                    for part in [b.whisker_low, b.whisker_high, b.cap_low, b.cap_high] {
                        self.lines(&[(part[0], part[1])], color, *stroke_width);
                    }
                    b.outliers.iter().for_each(|o| self.circle(*o, *outlier_radius, color));
                }
            }
        }
        self.clip = Rect::new(0.0, 0.0, self.canvas[0], self.canvas[1]);
    }

    /// The axes, ticks, titles, legend and colour scale round the data.
    pub fn chrome(&mut self, chart: &PreparedChart) {
        let chrome = &chart.chrome;
        let (frame, meta, plot) = (&chrome.frame, &chrome.meta, chrome.frame.plot);
        if plot.width > 0.0 && plot.height > 0.0 {
            let corner = [plot.x, plot.bottom()];
            let axes = [([plot.x, plot.y], corner), (corner, [plot.right(), plot.bottom()])];
            self.surface.lines(&axes, self.colors.axis, 1.0);
        }
        if chrome.tiny {
            return;
        }
        let fs = self.colors.font_size.clamp(8.5, 11.0);
        let ink = self.colors.label;

        let surface = &mut *self.surface;
        let placed = place_x_ticks(
            &frame.x_ticks,
            plot.width,
            self.canvas[0],
            chrome.category_ticks,
            chrome.category_slot_w,
            |s| surface.measure(s, fs),
        );
        for item in placed {
            self.surface.text(&item.text, [item.x, plot.bottom() + 3.0], fs, ink);
        }

        let mut prev_y = f32::NEG_INFINITY;
        let y_max_w = (plot.x - 8.0).max(12.0);
        for tick in &frame.y_ticks {
            let ty = tick.position - fs * 0.5;
            if ty < plot.y - 4.0 || ty + fs > plot.bottom() + 6.0 || (ty - prev_y).abs() < fs + 2.0 {
                continue;
            }
            let (text, w) = self.fitted(&tick.label, fs, y_max_w);
            self.surface.text(&text, [(plot.x - 6.0 - w).max(2.0), ty], fs, ink);
            prev_y = ty;
        }

        let said = |s: &Option<String>| s.clone().filter(|s| !s.is_empty());
        if let (Some(rect), Some(title)) = (frame.title, said(&meta.title)) {
            let (text, w) = self.fitted(&title, 11.5, rect.width);
            let tx = (rect.x + (rect.width - w) * 0.5).max(rect.x);
            self.surface.text(&text, [tx, rect.y + 2.0], 11.5, self.colors.foreground);
        }
        if let (Some(rect), Some(label)) = (frame.x_label, said(&meta.x_label)) {
            let (text, w) = self.fitted(&label, fs, rect.width);
            let tx = (rect.x + (rect.width - w) * 0.5).max(rect.x);
            self.surface.text(&text, [tx, rect.y], fs, ink);
        }
        if let (Some(rect), Some(label)) = (frame.y_label, said(&meta.y_label)) {
            self.text_fitted(&label, rect.x, rect.y, rect.width, fs, ink);
        }
        for slot in frame.legend.iter().flat_map(|l| &l.items) {
            let hidden = chrome.hidden_flags.get(slot.series).copied().unwrap_or(false);
            let muted = self.colors.muted;
            if hidden {
                self.outline(slot.marker, muted.opacity(0.45), 1.0);
            } else {
                self.rect(slot.marker, 2.0, self.colors.series(slot.series));
            }
            let (r, text_ink) = (slot.label_rect, if hidden { muted.opacity(0.55) } else { ink });
            self.text_fitted(&slot.label, r.x, r.y + 1.0, r.width, fs.min(9.5), text_ink);
        }
        if let PreparedBody::Scatter { colorbar: Some(bar), .. }
        | PreparedBody::Heatmap { colorbar: Some(bar), .. } = &chart.body
        {
            self.colorbar(bar);
        }
    }

    fn colorbar(&mut self, cb: &ColorbarLayout) {
        let bar = cb.bar;
        for pair in cb.gradient.windows(2) {
            let ((y0, color), (y1, _)) = (pair[0], pair[1]);
            let step = Rect::new(bar.x, y0.min(y1), bar.width, (y1 - y0).abs().max(1.0));
            self.rect(step, 0.0, Color::of(color, 1.0));
        }
        let max_w = (self.canvas[0] - bar.right() - 6.0).max(12.0);
        let mut prev_y = f32::NEG_INFINITY;
        for tick in &cb.ticks {
            let ty = (tick.position - 5.0).clamp(bar.y - 2.0, (bar.bottom() - 9.0).max(bar.y - 2.0));
            if (ty - prev_y).abs() < 12.0 {
                continue;
            }
            self.text_fitted(&tick.label, bar.right() + 4.0, ty, max_w, 9.0, self.colors.label);
            prev_y = ty;
        }
    }

    fn grid(&mut self, frame: &FrameLayout) {
        let plot = frame.plot;
        if plot.width <= 0.0 || plot.height <= 0.0 {
            return;
        }
        let across = frame.x_ticks.iter().map(|t| ([t.position, plot.y], [t.position, plot.bottom()]));
        let along = frame.y_ticks.iter().map(|t| ([plot.x, t.position], [plot.right(), t.position]));
        let lines: Vec<Segment> = across.chain(along).collect();
        if !lines.is_empty() {
            self.surface.lines(&lines, self.colors.grid, 1.0);
        }
    }

    fn rect(&mut self, rect: Rect, radius: f32, color: Color) {
        let Some(rect) = rect.intersect(self.clip) else { return };
        if rect.width > 0.0 && rect.height > 0.0 {
            let radius = radius.min(rect.width * 0.5).min(rect.height * 0.5).max(0.0);
            self.surface.rect(rect, radius, color);
        }
    }

    fn circle(&mut self, [x, y]: [f32; 2], radius: f32, color: Color) {
        self.rect(Rect::new(x - radius, y - radius, radius * 2.0, radius * 2.0), radius, color);
    }

    fn outline(&mut self, rect: Rect, color: Color, width: f32) {
        let [x0, y0, x1, y1] = [rect.x, rect.y, rect.right(), rect.bottom()];
        for side in [([x0, y0], [x1, y0]), ([x1, y0], [x1, y1]), ([x1, y1], [x0, y1]), ([x0, y1], [x0, y0])] {
            self.lines(&[side], color, width);
        }
    }

    fn lines(&mut self, lines: &[Segment], color: Color, width: f32) {
        let clip = self.clip;
        let seen: Vec<Segment> = lines.iter().filter_map(|(a, b)| clip_segment(*a, *b, clip)).collect();
        if !seen.is_empty() {
            self.surface.lines(&seen, color, width);
        }
    }

    /// *text* cut short (with an ellipsis) to *max_w*, and its width.
    fn fitted(&mut self, text: &str, size: f32, max_w: f32) -> (String, f32) {
        fit_text_with(text, max_w, |s| self.surface.measure(s, size))
    }

    /// *text* at *x*, *y*, cut short to *max_w*.
    pub fn text_fitted(&mut self, text: &str, x: f32, y: f32, max_w: f32, size: f32, color: Color) {
        if max_w > 2.0 {
            let (text, _) = self.fitted(text, size, max_w);
            self.surface.text(&text, [x, y], size, color);
        }
    }

    fn centered(&mut self, text: &str, rect: Rect, size: f32, inset: f32, color: Color) {
        let (text, w) = self.fitted(text, size, (rect.width - 8.0).max(10.0));
        let x = (rect.x + (rect.width - w) * 0.5).max(rect.x + inset);
        let y = (rect.y + (rect.height - size) * 0.5).max(rect.y + inset);
        self.surface.text(&text, [x, y], size, color);
    }
}

/// The part of a line inside *clip*, if any.
fn clip_segment(from: [f32; 2], to: [f32; 2], clip: Rect) -> Option<Segment> {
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
    // An end that was not cut stays exactly where it was, so the lines of a
    // curve still meet.
    let at = |t: f32| [from[0] + t * dx, from[1] + t * dy];
    Some((if t0 == 0.0 { from } else { at(t0) }, if t1 == 1.0 { to } else { at(t1) }))
}
