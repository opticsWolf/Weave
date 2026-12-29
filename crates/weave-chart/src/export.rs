// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A chart as a picture: SVG, drawn by the painter the canvas uses, and PNG
//! made from that SVG.

use std::fmt::Write as _;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use lace_viz::px::layout::Rect;
use resvg::usvg::fontdb::{Database, Family, ID, Query};
use resvg::{tiny_skia, usvg};
use weave_protocol::chart::ChartData;

use crate::layout::prepare_chart;
use crate::paint::{ChartColors, Color, Pen, Segment, Surface};
use crate::view::{ChartViewState, DataBounds, line_series_sorted};

/// The longest side of a PNG, in pixels.
pub const MAX_PNG_SIDE: f32 = 16_384.0;
/// The families tried for the labels after the one asked for, as the canvas
/// tries them.
const FAMILIES: [&str; 7] =
    ["Segoe UI", "Inter", "Noto Sans", "Cantarell", "DejaVu Sans", "Helvetica Neue", "Arial"];

/// The file kinds a chart is saved as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Svg,
}

impl Format {
    /// The kind *path*'s ending names.
    pub fn of(path: &Path) -> Option<Format> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "png" => Some(Format::Png),
            "svg" => Some(Format::Svg),
            _ => None,
        }
    }
}

/// How a chart is drawn as a picture.
#[derive(Clone, Debug)]
pub struct Picture {
    /// Its size in logical pixels: labels keep their size, so a larger
    /// picture has more room for the data.
    pub size: [f32; 2],
    pub colors: ChartColors,
    /// The font to draw the labels in; the first of [`FAMILIES`] that is
    /// installed without one.
    pub font: Option<String>,
    /// Pixels a logical pixel of a PNG.
    pub scale: f32,
}

impl Picture {
    /// *data* as *view* shows it, as a file of kind *format*.
    pub fn draw(&self, data: &ChartData, view: &ChartViewState, format: Format) -> Result<Vec<u8>, String> {
        let svg = self.svg(data, view)?;
        match format {
            Format::Svg => Ok(svg.into_bytes()),
            Format::Png => png(&svg, self.scale),
        }
    }

    /// *data* as *view* shows it, as SVG.
    pub fn svg(&self, data: &ChartData, view: &ChartViewState) -> Result<String, String> {
        let [w, h] = self.size;
        if !(w >= 1.0 && h >= 1.0 && w.is_finite() && h.is_finite()) {
            return Err("The picture needs a width and a height.".into());
        }
        let bounds = DataBounds::compute(data, &view.hidden_series);
        let chart = prepare_chart(data, &line_series_sorted(data), &bounds, view, self.size)?;
        let mut out = SvgSurface::new(self.font.as_deref());
        let mut pen = Pen::new(&mut out, &self.colors, self.size);
        pen.background();
        pen.data(&chart, view);
        pen.chrome(&chart);
        Ok(out.finish(self.size))
    }
}

/// *svg* as PNG, *scale* pixels to each of its own.
pub fn png(svg: &str, scale: f32) -> Result<Vec<u8>, String> {
    let options = usvg::Options { fontdb: fonts().clone(), ..usvg::Options::default() };
    let tree = usvg::Tree::from_str(svg, &options).map_err(|e| format!("Could not draw the chart: {e}."))?;
    if svg.contains("<text") && fonts().is_empty() {
        return Err("No font was found to draw the labels with. Save the chart as SVG instead.".into());
    }
    let (w, h) = ((tree.size().width() * scale).round(), (tree.size().height() * scale).round());
    if !(1.0..=MAX_PNG_SIDE).contains(&w) || !(1.0..=MAX_PNG_SIDE).contains(&h) {
        return Err(format!(
            "A picture of {w} x {h} pixels is too large; the limit is {MAX_PNG_SIDE} a side."
        ));
    }
    let mut pixels =
        tiny_skia::Pixmap::new(w as u32, h as u32).ok_or("Not enough memory for the picture.")?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixels.as_mut());
    pixels.encode_png().map_err(|e| format!("Could not write the picture: {e}."))
}

/// The fonts installed here, read once.
fn fonts() -> &'static Arc<Database> {
    static FONTS: OnceLock<Arc<Database>> = OnceLock::new();
    FONTS.get_or_init(|| {
        let mut db = Database::new();
        db.load_system_fonts();
        Arc::new(db)
    })
}

/// Writes what is drawn as SVG elements.
struct SvgSurface {
    body: String,
    /// The labels' font: its name, and its face to measure them with.
    family: String,
    face: Option<ID>,
}

impl SvgSurface {
    fn new(font: Option<&str>) -> Self {
        let db = fonts();
        let found = font.into_iter().chain(FAMILIES).find_map(|name| {
            let id = db.query(&Query { families: &[Family::Name(name)], ..Query::default() })?;
            Some((name.to_string(), id))
        });
        // None of them: any font at all, before no labels.
        let found = found
            .or_else(|| db.faces().find_map(|f| f.families.first().map(|(name, _)| (name.clone(), f.id))));
        let (family, face) = found.map_or((FAMILIES[0].to_string(), None), |(name, id)| (name, Some(id)));
        SvgSurface { body: String::new(), family, face }
    }

    /// Read the labels' font.
    fn with_face<T>(&self, read: impl FnOnce(&ttf_parser::Face<'_>) -> T) -> Option<T> {
        let read = |data: &[u8], index| ttf_parser::Face::parse(data, index).ok().map(|f| read(&f));
        fonts().with_face_data(self.face?, read).flatten()
    }

    fn finish(self, [w, h]: [f32; 2]) -> String {
        let (w, h, body) = (num(w), num(h), self.body);
        let family = escape(&self.family);
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\" \
             font-family=\"{family}, sans-serif\">\n{body}</svg>\n"
        )
    }
}

impl Surface for SvgSurface {
    fn rect(&mut self, r: Rect, radius: f32, color: Color) {
        let paint = paint("fill", color);
        let half = r.width * 0.5;
        if radius > 0.0 && (r.width - r.height).abs() < 0.01 && radius >= half - 0.01 {
            let (x, y) = (num(r.x + half), num(r.y + half));
            let _ = writeln!(self.body, "<circle cx=\"{x}\" cy=\"{y}\" r=\"{}\" {paint}/>", num(half));
            return;
        }
        let (x, y, w, h) = (num(r.x), num(r.y), num(r.width), num(r.height));
        let round = if radius > 0.0 { format!(" rx=\"{}\"", num(radius)) } else { String::new() };
        let _ =
            writeln!(self.body, "<rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\"{round} {paint}/>");
    }

    fn lines(&mut self, lines: &[Segment], color: Color, width: f32) {
        let mut d = String::new();
        let mut end = None;
        for (a, b) in lines {
            if end != Some(*a) {
                let _ = write!(d, "M{} {}", num(a[0]), num(a[1]));
            }
            let _ = write!(d, "L{} {}", num(b[0]), num(b[1]));
            end = Some(*b);
        }
        let (paint, width) = (paint("stroke", color), num(width));
        let _ = writeln!(
            self.body,
            "<path d=\"{d}\" fill=\"none\" {paint} stroke-width=\"{width}\" stroke-linejoin=\"round\"/>"
        );
    }

    fn measure(&mut self, text: &str, size: f32) -> f32 {
        let width = self.with_face(|face| {
            let em = f32::from(face.units_per_em()).max(1.0);
            let advance = |c| face.glyph_index(c).and_then(|g| face.glyph_hor_advance(g));
            text.chars().map(|c| advance(c).map_or(em * 0.6, f32::from)).sum::<f32>() / em * size
        });
        width.unwrap_or(text.chars().count() as f32 * size * 0.56)
    }

    fn text(&mut self, text: &str, at: [f32; 2], size: f32, color: Color) {
        // The line is *size* tall, the font's ascent and descent centred on
        // it, as the window centres them.
        let rise = self.with_face(|face| {
            let em = f32::from(face.units_per_em()).max(1.0);
            let (up, down) = (f32::from(face.ascender()) / em, f32::from(-face.descender()) / em);
            (1.0 - up - down) / 2.0 + up
        });
        let y = num(at[1] + size * rise.unwrap_or(0.87));
        let (x, size, paint, text) = (num(at[0]), num(size), paint("fill", color), escape(text));
        let _ = writeln!(self.body, "<text x=\"{x}\" y=\"{y}\" font-size=\"{size}\" {paint}>{text}</text>");
    }
}

/// *v* to a hundredth of a pixel, without needless zeros.
fn num(v: f32) -> String {
    let text = format!("{v:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0".into() } else { text.into() }
}

fn paint(what: &str, c: Color) -> String {
    let part = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let color = format!("{what}=\"#{:02x}{:02x}{:02x}\"", part(c.r), part(c.g), part(c.b));
    if c.a >= 0.999 { color } else { format!("{color} {what}-opacity=\"{}\"", num(c.a.max(0.0))) }
}

/// *text* as XML takes it: its marks escaped, and what XML cannot hold left out.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c if c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}') => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn picture() -> Picture {
        Picture { size: [480.0, 300.0], colors: ChartColors::light(), font: None, scale: 2.0 }
    }

    fn charts() -> Vec<ChartData> {
        [
            json!({"type": "line", "title": "A < B & \"C\"", "x_label": "Time", "y_label": "Volt",
                   "series": [{"name": "one", "y": [1.0, 3.0, 2.0]}, {"name": "two", "y": [2.0, null, 1.0]}]}),
            json!({"type": "scatter", "x": [1.0, 2.0], "y": [3.0, 4.0], "color": [0.0, 1.0]}),
            json!({"type": "bar", "labels": ["a", "b"], "series": [{"name": "s", "values": [1.0, 2.0]}]}),
            json!({"type": "histogram", "edges": [0.0, 1.0, 2.0], "counts": [3.0, 5.0]}),
            json!({"type": "heatmap", "values": [[0.0, 1.0], [2.0, 3.0]]}),
            json!({"type": "box", "groups": [{"name": "g", "min": 0.0, "q1": 1.0, "median": 2.0, "q3": 3.0,
                                              "max": 4.0, "outliers": [9.0]}]}),
        ]
        .iter()
        .map(|v| ChartData::parse(v).expect("a chart"))
        .collect()
    }

    #[test]
    fn every_kind_of_chart_is_a_valid_svg_and_png() {
        for data in charts() {
            let svg = picture().svg(&data, &ChartViewState::default()).unwrap();
            usvg::Tree::from_str(&svg, &usvg::Options::default()).expect("valid SVG");
            assert!(!svg.contains("NaN") && !svg.contains("inf"), "{svg}");
            if fonts().is_empty() {
                continue; // a machine without fonts: the PNG says so
            }
            let png = picture().draw(&data, &ChartViewState::default(), Format::Png).unwrap();
            assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
            let side = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
            assert_eq!((side(16), side(20)), (960, 600));
        }
    }

    #[test]
    fn a_curve_is_one_path_and_its_labels_are_escaped() {
        let line = &charts()[0];
        let svg = picture().svg(line, &ChartViewState::default()).unwrap();
        let first = svg.lines().find(|l| l.contains("#2a78d6") && l.starts_with("<path")).expect("a line");
        assert_eq!((first.matches('M').count(), first.matches('L').count()), (1, 2), "{first}");
        if !fonts().is_empty() {
            assert!(svg.contains("&lt; B &amp; &quot;C&quot;"), "{svg}");
        }
        assert_eq!(escape("a\u{1}b"), "a b");
    }

    #[test]
    fn a_picture_shows_what_the_view_shows() {
        let line = &charts()[0];
        let whole = picture().svg(line, &ChartViewState::default()).unwrap();
        let mut view = ChartViewState::default();
        view.toggle_series("one");
        view.show_grid = false;
        let part = picture().svg(line, &view).unwrap();
        assert!(whole.contains("#e3e6ea") && !part.contains("#e3e6ea"), "the grid is off");
        let curves = |s: &str| s.lines().filter(|l| l.starts_with("<path") && l.contains("#2a78d6")).count();
        assert_eq!((curves(&whole), curves(&part)), (1, 0), "the series is hidden");
    }

    #[test]
    fn a_picture_too_large_or_empty_is_refused_and_a_path_names_its_kind() {
        let svg = picture().svg(&charts()[0], &ChartViewState::default()).unwrap();
        if !fonts().is_empty() {
            assert!(png(&svg, 100.0).unwrap_err().contains("too large"));
        }
        let none = Picture { size: [0.0, 10.0], ..picture() };
        assert!(none.svg(&charts()[0], &ChartViewState::default()).is_err());
        assert_eq!(Format::of(Path::new("a.b/c.PNG")), Some(Format::Png));
        assert_eq!(Format::of(Path::new("c.svg")), Some(Format::Svg));
        assert_eq!(Format::of(Path::new("c.jpg")), None);
    }
}
