// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Node themes: Weave's *Basic* and *Neo* looks, on Lace's palettes.
//!
//! A port of the V6 `themes/basic_themes.py` onto `lace-gpui`: each of
//! Lace's eight Basics palettes (midnight to light) crossed with one of two
//! node geometries,
//!
//! * **Basic** -- Lace's classic 4px chassis: tight radii, thin lines,
//!   small ports (`<name>`);
//! * **Neo** -- Lace's 10px card chassis: round cards, heavier lines, big
//!   ports (`<name>_neo`).
//!
//! The palette is read from `lace_gpui::themes` (the same five seed colours
//! the Python themes read from `lace.dock_custom_theme`), so the canvas and
//! the gpui-kit chrome, which `lace_gpui::skin` paints from the same spec,
//! change together. [`NodeTheme::build`] gives what the painter draws with;
//! `tests/theme.rs` holds it to what the Python themes build
//! (`tests/data/basic_themes.json`, from `tools/gen_node_themes.py`).
//!
//! The colour helpers keep Python's arithmetic (`colorsys`, round half to
//! even) so the two agree to the channel; the runtime adjustments a Qt node
//! makes while painting ([`highlight`], [`shift`]) follow `QColor`'s HSL.

use lace_gpui::ThemeSpec;
use lace_gpui::color::{contrast_ratio, relative_luminance};
use lace_gpui::engine::Rel;
use lace_gpui::themes::BASIC_NEO;

use crate::theme_data::{PORT_TYPES, TRACE_BASE, WARM_HEADER, WARM_TRACE};

pub type Rgba = [u8; 4];

/// Lace's Basics palettes, dark to light.
pub const BASIC_NAMES: [&str; 8] =
    ["midnight", "dark", "mocha", "slate", "caramel", "neutral", "cream", "light"];

/// All sixteen theme names: the basics dark to light, then their neo twins.
pub fn theme_names() -> Vec<String> {
    let mut out: Vec<String> = BASIC_NAMES.iter().map(|n| n.to_string()).collect();
    out.extend(BASIC_NAMES.iter().map(|n| format!("{n}_neo")));
    out
}

/// A node geometry: the sizes a theme draws a node with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub radius: f64,
    pub border_width: f64,
    /// The header's least height (the title row sets the rest).
    pub header_height: f64,
    pub header_gradient_shift: i32,
    pub header_bottom_line_width: f64,
    pub sel_border_width: f64,
    pub sel_border_offset: f64,
    pub sel_glow_width: f64,
    pub hover_glow_width: f64,
    pub shadow_offset: f64,
    pub shadow_blur_radius: f64,
    pub resize_handle_radius: f64,
    pub resize_handle_width: f64,
    pub resize_handle_hover_width: f64,
    pub resize_handle_offset: f64,
    pub resize_handle_extend: f64,
    pub port_radius: f64,
    pub port_inner_radius: f64,
    pub port_offset: f64,
    pub trace_width: f64,
    pub trace_outline_width: f64,
    pub drag_width: f64,
    /// The minimap's frame, outline, lens and node blocks.
    pub map_radius: f64,
    pub map_border_width: f64,
    pub lens_radius: f64,
    pub map_node_radius: f64,
}

/// Lace's classic 4px chassis.
pub const BASIC: Geometry = Geometry {
    radius: 4.0,
    border_width: 1.0,
    header_height: 24.0,
    header_gradient_shift: -12,
    header_bottom_line_width: 2.0,
    sel_border_width: 1.5,
    sel_border_offset: 2.0,
    sel_glow_width: 6.0,
    hover_glow_width: 4.0,
    shadow_offset: 2.0,
    shadow_blur_radius: 5.0,
    // The grip traces the body's corner: same radius, arc centred on the
    // corner's centre (the offset runs along the diagonal, hence sqrt 2).
    resize_handle_radius: 4.0,
    resize_handle_width: 2.0,
    resize_handle_hover_width: 2.5,
    resize_handle_offset: -4.0 * std::f64::consts::SQRT_2,
    resize_handle_extend: 8.0,
    port_radius: 8.0,
    port_inner_radius: 4.0,
    port_offset: 1.0,
    trace_width: 2.0,
    trace_outline_width: 0.75,
    drag_width: 1.5,
    map_radius: 4.0,
    map_border_width: 1.0,
    lens_radius: 2.0,
    map_node_radius: 1.0,
};

/// Lace's 10px card chassis.
pub const NEO: Geometry = Geometry {
    radius: 10.0,
    border_width: 2.0,
    header_height: 28.0,
    header_gradient_shift: -22,
    header_bottom_line_width: 3.0,
    sel_border_width: 2.0,
    sel_border_offset: 3.0,
    sel_glow_width: 10.0,
    hover_glow_width: 7.0,
    shadow_offset: 4.0,
    shadow_blur_radius: 10.0,
    resize_handle_radius: 10.0,
    resize_handle_width: 3.0,
    resize_handle_hover_width: 3.5,
    resize_handle_offset: -14.0,
    resize_handle_extend: 3.0,
    port_radius: 9.0,
    port_inner_radius: 5.0,
    port_offset: 3.0,
    trace_width: 3.5,
    trace_outline_width: 1.25,
    drag_width: 2.5,
    map_radius: 10.0,
    map_border_width: 1.5,
    lens_radius: 4.0,
    map_node_radius: 3.0,
};

/// The five Lace colours a basic theme is built from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub base: Rgba,
    pub surface: Rgba,
    pub border: Rgba,
    pub accent: Rgba,
    pub text: Rgba,
    pub is_light: bool,
}

impl Palette {
    /// The palette of a Lace theme spec (its border opaque: the classic
    /// spec's idle alpha is the dock's, not the node's).
    pub fn of(spec: &ThemeSpec) -> Palette {
        let surface = spec.surface.unwrap_or(spec.base);
        let mut border = spec.border.unwrap_or(surface);
        border[3] = 255;
        Palette {
            base: spec.base,
            surface,
            border,
            accent: spec.accent,
            text: spec.text,
            is_light: matches!(spec.is_light, Rel::Light),
        }
    }
}

/// What a node is drawn with: a palette on a geometry.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeTheme {
    /// Its Weave name (`dark`, `dark_neo`, ...).
    pub name: String,
    /// The Lace spec the gpui-kit chrome is painted from (`lace_gpui::skin`).
    pub chrome: ThemeSpec,
    /// The Lace palette it is built on (`dark` for `dark_neo`).
    pub lace: String,
    pub neo: bool,
    pub geometry: Geometry,
    pub palette: Palette,
    pub canvas_bg: Rgba,
    pub grid_color: Rgba,
    pub body_bg: Rgba,
    pub title_ink: Rgba,
    pub body_text: Rgba,
    pub sel_border: Rgba,
    pub hover_glow: Rgba,
    pub minimize_normal: Rgba,
    pub minimize_hover: Rgba,
    /// The minimize circle of a minimized node (half of it, ports collapsed).
    pub minimize_minimized: Rgba,
    pub header_bottom_line_shift: i32,
    /// Header colours by palette index; the first is a node's own.
    pub headers: Vec<Rgba>,
    pub grip: Rgba,
    pub grip_hover: Rgba,
    pub port_inner: Rgba,
    pub port_label: Rgba,
    pub port_label_connected_shift: i32,
    /// The proxy port a minimized node shows for the ports it hides: a light
    /// grey of the theme's own.
    pub proxy_port: Rgba,
    /// Trace (and port) colours by port-type colour index.
    pub traces: Vec<Rgba>,
    pub trace_outline: Rgba,
    pub trace_shadow: Rgba,
    pub drag_color: Rgba,
    pub map: MapColors,
}

/// The minimap's colours (Qt's `StyleCategory.MINIMAP` of a basic theme).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapColors {
    pub bg: Rgba,
    pub border: Rgba,
    pub lens_fill: Rgba,
    pub lens_border: Rgba,
    /// A block whose node has no header colour.
    pub node: Rgba,
    /// Blocks are drawn at this opacity.
    pub node_opacity: f64,
    pub icon_hover: Rgba,
    /// A button that is on (pinned, snapping).
    pub active: Rgba,
    /// A button that is off: dimmer, and still readable on the map.
    pub idle: Rgba,
    pub text: Rgba,
    /// The corners a moved map can land in.
    pub snap: Rgba,
}

impl MapColors {
    pub fn of(p: &Palette) -> MapColors {
        MapColors {
            bg: with_alpha(p.surface, 200),
            border: p.border,
            lens_fill: with_alpha(p.accent, 40),
            lens_border: with_alpha(p.accent, 110),
            node: mix_rgb(p.border, p.text, 0.25, 255),
            node_opacity: 0.6,
            icon_hover: with_alpha(p.text, 30),
            active: p.text,
            idle: readable_dim(p),
            text: mix_rgb(p.text, p.surface, 0.3, 255),
            snap: with_alpha(p.accent, 140),
        }
    }
}

/// Node titles are light on every basic theme: all eight Lace accents are
/// mid-dark, whatever the ground.
pub const TITLE_INK: Rgba = [240, 242, 246, 255];
/// Minimum title-on-header contrast (bold title text, WCAG "large").
const TITLE_CONTRAST: f64 = 3.0;
/// How far the proxy port's grey sits from the text toward the body.
const PROXY_FADE: f64 = 0.25;
const PROXY_FADE_LIGHT: f64 = 0.5;
/// Its least contrast on the body and on the canvas.
const PROXY_CONTRAST: f64 = 2.5;
/// Neo's lift over basic for header and trace colours.
const NEO_SATURATION: f64 = 1.12;
const NEO_VALUE: f64 = 1.03;
/// Below this HSV saturation a colour counts as grey: its hue is noise.
const GREY: f64 = 0.08;
/// Contrast of an off button's icon on the minimap (WCAG asks 3 of icons).
const IDLE_CONTRAST: f64 = 3.5;
/// Grid-on-canvas contrast, as Weave's original dark theme had it.
const GRID_CONTRAST: f64 = 1.335;
/// Outline from the header (`outline_derive_lightness`, `..._saturation`).
const OUTLINE_LIGHTNESS: i32 = -25;
const OUTLINE_SATURATION: i32 = -25;
/// The grip's runtime tint toward the outline.
const GRIP_TINT: f64 = 0.25;
const GRIP_STEPS: usize = 200;
const GRIP_REST: (f64, f64) = (3.5, 1.6);
const GRIP_REST_LIGHT: (f64, f64) = (4.2, 1.6);
const GRIP_HOVER: (f64, f64) = (5.0, 1.3);
const GRIP_HOVER_STEP: f64 = 1.25;
const TRACE_CONTRAST: f64 = 1.8;
const TRACE_CONTRAST_UP: f64 = 1.4;

impl NodeTheme {
    /// Theme *name* (`<palette>` or `<palette>_neo`), if Lace has the palette.
    pub fn by_name(name: &str) -> Option<NodeTheme> {
        let (lace, neo) = match name.strip_suffix("_neo") {
            Some(base) => (base, true),
            None => (name, false),
        };
        if !BASIC_NAMES.contains(&lace) {
            return None;
        }
        let mut theme = NodeTheme::build(lace, lace_gpui::by_name(lace)?, neo);
        // The chrome is Lace's own theme of that name, Basic or Neo.
        theme.chrome = *lace_gpui::by_name(&theme.name)?;
        Some(theme)
    }

    /// The theme for Lace palette *lace* (its *spec*) on the Basic or Neo
    /// geometry.
    pub fn build(lace: &str, spec: &ThemeSpec, neo: bool) -> NodeTheme {
        let p = Palette::of(spec);
        let geometry = if neo { NEO } else { BASIC };
        let headers = header_palette(lace, &p, neo);
        let mut traces = trace_palette(lace, neo);
        if p.is_light {
            traces = traces.into_iter().map(|c| on_ground(c, p.base)).collect();
        }
        let outlines: Vec<Rgba> = headers.iter().map(|h| outline_of(*h)).collect();
        let (grip, grip_hover) = grip_colours(&p, &outlines);
        let shade = |a: u8| [0, 0, 0, a];
        NodeTheme {
            chrome: if neo { neo_chassis(spec) } else { *spec },
            name: if neo { format!("{lace}_neo") } else { lace.to_string() },
            lace: lace.to_string(),
            neo,
            geometry,
            palette: p,
            canvas_bg: p.base,
            grid_color: grid_colour(&p),
            body_bg: p.surface,
            title_ink: TITLE_INK,
            body_text: p.text,
            sel_border: mix_rgb(
                p.accent,
                if p.is_light { [0, 0, 0, 255] } else { [255, 255, 255, 255] },
                0.2,
                255,
            ),
            hover_glow: with_alpha(p.text, 200),
            minimize_normal: with_alpha(p.text, 192),
            minimize_hover: with_alpha(p.text, 230),
            minimize_minimized: with_alpha(p.text, 160),
            header_bottom_line_shift: if p.is_light { -30 } else { 40 },
            headers,
            grip,
            grip_hover,
            port_inner: p.base,
            port_label: mix_rgb(p.text, p.surface, 0.2, 255),
            port_label_connected_shift: if p.is_light { -40 } else { 40 },
            proxy_port: proxy_grey(&p),
            traces,
            trace_outline: shade(if p.is_light { 32 } else { 64 }),
            trace_shadow: shade(if p.is_light { 24 } else { 48 }),
            drag_color: with_alpha(p.text, 200),
            map: MapColors::of(&p),
        }
    }

    /// A node's header colour: its palette index, or the theme's own.
    pub fn header(&self, index: Option<i64>) -> Rgba {
        let i = index.unwrap_or(0).rem_euclid(self.headers.len() as i64) as usize;
        self.headers[i]
    }

    /// The colour of port type *datatype* (as the API spells it: `Float`).
    pub fn port_color(&self, datatype: &str) -> Rgba {
        self.traces[type_index(datatype) % self.traces.len()]
    }
}

/// A theme file's *spec* on Lace's Neo chassis ([`BASIC_NEO`]), its colours
/// placed as Lace's own `<name>_neo` themes place theirs. The built-in themes
/// use Lace's directly.
pub fn neo_chassis(spec: &ThemeSpec) -> ThemeSpec {
    let mut border = spec.border.unwrap_or(spec.base);
    border[3] = 255;
    ThemeSpec {
        name: spec.name,
        is_light: spec.is_light,
        base: spec.base,
        surface: spec.surface,
        border: Some(border),
        accent: spec.accent,
        text: spec.text,
        focus_border: Some(spec.accent),
        sidebar_tab_border: Some(border),
        sidebar_tab_border_active: Some(spec.accent),
        sidebar_tab_border_hover: Some(with_alpha(spec.accent, 160)),
        ..BASIC_NEO
    }
}

/// The colour index of port type *datatype*: the built-in types' own, a
/// stable one past them for any other.
pub fn type_index(datatype: &str) -> usize {
    let key = datatype.to_ascii_lowercase();
    if let Some((_, i)) = PORT_TYPES.iter().find(|(n, _)| *n == key) {
        return *i;
    }
    // Weave numbers custom types from 96 on; an unknown one gets a stable
    // index in that band.
    let h = key.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
    96 + (h as usize % 160)
}

/// The outline a node derives from *header* (Python's `_outline_of`, HLS).
pub fn outline_of(header: Rgba) -> Rgba {
    let (h, l, s) = rgb_to_hls(header);
    let l = (l + OUTLINE_LIGHTNESS as f64 / 255.0).clamp(0.0, 1.0);
    let s = (s + OUTLINE_SATURATION as f64 / 255.0).clamp(0.0, 1.0);
    let (r, g, b) = hls_to_rgb(h, l, s);
    [round8(r * 255.0), round8(g * 255.0), round8(b * 255.0), 255]
}

// ---------------------------------------------------------------------------
// Palette derivation (basic_themes.py)
// ---------------------------------------------------------------------------

fn header_palette(lace: &str, p: &Palette, neo: bool) -> Vec<Rgba> {
    let mut colours = hue_palette(p.accent, 12);
    if let Some(t) = warm_blend(lace) {
        colours = colours.iter().zip(WARM_HEADER.iter()).map(|(a, b)| blend_hsv(*a, *b, t, false)).collect();
    }
    geometry_tone(&colours, neo).into_iter().map(readable).collect()
}

fn trace_palette(lace: &str, neo: bool) -> Vec<Rgba> {
    let mut colours: Vec<Rgba> = match warm_blend(lace) {
        None => TRACE_BASE.to_vec(),
        // Warm carries 259 entries against the default's 256: the tail has
        // no port type to colour.
        Some(t) => {
            TRACE_BASE.iter().zip(WARM_TRACE.iter()).map(|(c, w)| blend_hsv(*c, *w, t, true)).collect()
        }
    };
    if let Some(lift) = trace_vivid(lace) {
        colours = colours.into_iter().map(|c| saturate(c, lift)).collect();
    }
    geometry_tone(&colours, neo)
}

/// Palettes whose header and trace colours blend toward the warm theme's.
fn warm_blend(lace: &str) -> Option<f64> {
    (lace == "mocha").then_some(0.5)
}

/// Trace saturation lift per palette: mid and light canvases mute traces.
fn trace_vivid(lace: &str) -> Option<f64> {
    match lace {
        "slate" | "caramel" => Some(1.3),
        "neutral" | "cream" | "light" => Some(1.15),
        _ => None,
    }
}

/// The proxy port's grey: the text faded toward the body, less where it would
/// not stand out on the body and the canvas both.
fn proxy_grey(p: &Palette) -> Rgba {
    let mut fade = if p.is_light { PROXY_FADE_LIGHT } else { PROXY_FADE };
    loop {
        let c = mix_rgb(p.text, p.surface, fade.max(0.0), 255);
        let seen = contrast_ratio(c, p.surface).min(contrast_ratio(c, p.base));
        if seen >= PROXY_CONTRAST || fade <= 0.0 {
            return c;
        }
        fade -= 0.05;
    }
}

/// The dimmest mix of the text into the body that reads at
/// [`IDLE_CONTRAST`] on it.
fn readable_dim(p: &Palette) -> Rgba {
    (1..=100)
        .map(|i| mix_rgb(p.surface, p.text, i as f64 / 100.0, 255))
        .find(|c| contrast_ratio(*c, p.surface) >= IDLE_CONTRAST)
        .unwrap_or(p.text)
}

fn grid_colour(p: &Palette) -> Rgba {
    for i in 1..=400 {
        let c = mix_rgb(p.base, p.text, i as f64 / 400.0, 255);
        if contrast_ratio(c, p.base) >= GRID_CONTRAST {
            return c;
        }
    }
    mix_rgb(p.base, p.text, 1.0, 255)
}

fn grip_contrast(p: &Palette, outlines: &[Rgba], step: usize) -> (f64, f64) {
    let grip = mix_rgb(p.surface, p.text, step as f64 / GRIP_STEPS as f64, 255);
    let seen: Vec<Rgba> = outlines.iter().map(|o| mix_rgb(grip, *o, GRIP_TINT, 255)).collect();
    let on_body = seen.iter().map(|s| contrast_ratio(*s, p.surface)).fold(f64::INFINITY, f64::min);
    let on_outline =
        seen.iter().zip(outlines).map(|(s, o)| contrast_ratio(*s, *o)).fold(f64::INFINITY, f64::min);
    (on_body, on_outline)
}

fn grip_step(p: &Palette, outlines: &[Rgba], target: (f64, f64), first: usize) -> usize {
    let mut body_only = None;
    for i in first..=GRIP_STEPS {
        let (on_body, on_outline) = grip_contrast(p, outlines, i);
        if on_body >= target.0 {
            if on_outline >= target.1 {
                return i;
            }
            body_only.get_or_insert(i);
        }
    }
    body_only.unwrap_or(GRIP_STEPS)
}

fn grip_colours(p: &Palette, outlines: &[Rgba]) -> (Rgba, Rgba) {
    let rest = grip_step(p, outlines, if p.is_light { GRIP_REST_LIGHT } else { GRIP_REST }, 1);
    let on_body = grip_contrast(p, outlines, rest).0;
    let target = (GRIP_HOVER.0.max(on_body * GRIP_HOVER_STEP), GRIP_HOVER.1);
    let hover = grip_step(p, outlines, target, (rest + 1).min(GRIP_STEPS));
    let at = |s: usize| mix_rgb(p.surface, p.text, s as f64 / GRIP_STEPS as f64, 255);
    (at(rest), at(hover))
}

fn on_ground(c: Rgba, ground: Rgba) -> Rgba {
    let (h, s, mut v) = rgb_to_hsv(c);
    let bright = from_hsv(h, s, 1.0, c[3]);
    if relative_luminance(bright) > relative_luminance(ground)
        && contrast_ratio(bright, ground) >= TRACE_CONTRAST_UP
    {
        return bright;
    }
    let mut out = c;
    while contrast_ratio(out, ground) < TRACE_CONTRAST && v > 0.1 {
        v -= 0.03;
        out = from_hsv(h, s, v, out[3]);
    }
    out
}

fn readable(c: Rgba) -> Rgba {
    let (h, s, mut v) = rgb_to_hsv(c);
    let mut out = c;
    while contrast_ratio(TITLE_INK, out) < TITLE_CONTRAST && v > 0.2 {
        v -= 0.02;
        out = from_hsv(h, s, v, out[3]);
    }
    out
}

fn hue_palette(accent: Rgba, count: usize) -> Vec<Rgba> {
    let (h, s, v) = rgb_to_hsv(accent);
    (0..count).map(|i| from_hsv((h + i as f64 / count as f64).rem_euclid(1.0), s, v, 255)).collect()
}

fn geometry_tone(colours: &[Rgba], neo: bool) -> Vec<Rgba> {
    colours.iter().map(|c| if neo { vivid(*c) } else { calm(*c) }).collect()
}

/// A notch more saturated and brighter: the neo look.
fn vivid(c: Rgba) -> Rgba {
    let (h, s, v) = rgb_to_hsv(c);
    if s < GREY {
        return c;
    }
    from_hsv(h, s * NEO_SATURATION, v * NEO_VALUE, c[3])
}

/// Saturation held under 1 / NEO_SATURATION: room left for neo's lift.
fn calm(c: Rgba) -> Rgba {
    let (h, s, v) = rgb_to_hsv(c);
    let cap = 1.0 / NEO_SATURATION;
    if s <= cap {
        return c;
    }
    from_hsv(h, cap, v, c[3])
}

fn saturate(c: Rgba, factor: f64) -> Rgba {
    let (h, s, v) = rgb_to_hsv(c);
    if s < GREY {
        return c;
    }
    from_hsv(h, (s * factor).min(1.0), v, c[3])
}

fn blend_hsv(a: Rgba, b: Rgba, t: f64, keep_hue: bool) -> Rgba {
    let (ha, sa, va) = rgb_to_hsv(a);
    let (hb, sb, vb) = rgb_to_hsv(b);
    if sa < GREY || sb < GREY {
        return mix_rgb(a, b, t, 255);
    }
    let h = if keep_hue { ha } else { ha + ((hb - ha + 0.5).rem_euclid(1.0) - 0.5) * t };
    from_hsv(h, sa + (sb - sa) * t, va + (vb - va) * t, 255)
}

// ---------------------------------------------------------------------------
// Colour arithmetic (Python's colorsys and round, half to even)
// ---------------------------------------------------------------------------

fn round8(x: f64) -> u8 {
    x.round_ties_even().clamp(0.0, 255.0) as u8
}

/// *a* moved fraction *t* toward *b*, with an explicit alpha.
pub fn mix_rgb(a: Rgba, b: Rgba, t: f64, alpha: u8) -> Rgba {
    let m = |i: usize| round8(a[i] as f64 + (b[i] as f64 - a[i] as f64) * t);
    [m(0), m(1), m(2), alpha]
}

pub fn with_alpha(c: Rgba, alpha: u8) -> Rgba {
    [c[0], c[1], c[2], alpha]
}

fn unit(c: Rgba) -> (f64, f64, f64) {
    (c[0] as f64 / 255.0, c[1] as f64 / 255.0, c[2] as f64 / 255.0)
}

fn hue_of(r: f64, g: f64, b: f64, maxc: f64, range: f64) -> f64 {
    let (rc, gc, bc) = ((maxc - r) / range, (maxc - g) / range, (maxc - b) / range);
    let h = if r == maxc {
        bc - gc
    } else if g == maxc {
        2.0 + rc - bc
    } else {
        4.0 + gc - rc
    };
    (h / 6.0).rem_euclid(1.0)
}

fn rgb_to_hsv(c: Rgba) -> (f64, f64, f64) {
    let (r, g, b) = unit(c);
    let (maxc, minc) = (r.max(g).max(b), r.min(g).min(b));
    if minc == maxc {
        return (0.0, 0.0, maxc);
    }
    let range = maxc - minc;
    (hue_of(r, g, b, maxc, range), range / maxc, maxc)
}

fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (f64, f64, f64) {
    if s == 0.0 {
        return (v, v, v);
    }
    let i = (h * 6.0).trunc();
    let f = h * 6.0 - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    match (i as i64).rem_euclid(6) {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    }
}

/// Python's `_rgb`: HSV, clamped, to an RGBA colour.
fn from_hsv(h: f64, s: f64, v: f64, alpha: u8) -> Rgba {
    let (r, g, b) = hsv_to_rgb(h.rem_euclid(1.0), s.clamp(0.0, 1.0), v.clamp(0.0, 1.0));
    [round8(r * 255.0), round8(g * 255.0), round8(b * 255.0), alpha]
}

fn rgb_to_hls(c: Rgba) -> (f64, f64, f64) {
    let (r, g, b) = unit(c);
    let (maxc, minc) = (r.max(g).max(b), r.min(g).min(b));
    let sum = maxc + minc;
    let l = sum / 2.0;
    if minc == maxc {
        return (0.0, l, 0.0);
    }
    let range = maxc - minc;
    let s = if l <= 0.5 { range / sum } else { range / (2.0 - maxc - minc) };
    (hue_of(r, g, b, maxc, range), l, s)
}

fn hls_to_rgb(h: f64, l: f64, s: f64) -> (f64, f64, f64) {
    if s == 0.0 {
        return (l, l, l);
    }
    let m2 = if l <= 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let m1 = 2.0 * l - m2;
    let v = |hue: f64| {
        let hue = hue.rem_euclid(1.0);
        if hue < 1.0 / 6.0 {
            m1 + (m2 - m1) * hue * 6.0
        } else if hue < 0.5 {
            m2
        } else if hue < 2.0 / 3.0 {
            m1 + (m2 - m1) * (2.0 / 3.0 - hue) * 6.0
        } else {
            m1
        }
    };
    (v(h + 1.0 / 3.0), v(h), v(h - 1.0 / 3.0))
}

// ---------------------------------------------------------------------------
// The adjustments a Qt node makes while painting (QColor's HSL, 0-255)
// ---------------------------------------------------------------------------

fn qt_hsl(c: Rgba) -> (i32, i32, i32) {
    let (h, l, s) = rgb_to_hls(c);
    let achromatic = c[0] == c[1] && c[1] == c[2];
    let h = if achromatic { -1 } else { (h * 360.0).round() as i32 % 360 };
    (h, (s * 255.0).round() as i32, (l * 255.0).round() as i32)
}

fn qt_from_hsl(h: i32, s: i32, l: i32, alpha: u8) -> Rgba {
    let (r, g, b) = hls_to_rgb(h.max(0) as f64 / 360.0, l as f64 / 255.0, s as f64 / 255.0);
    [(r * 255.0).round() as u8, (g * 255.0).round() as u8, (b * 255.0).round() as u8, alpha]
}

/// `highlight_colors`: lightness and saturation moved by offsets (0-255).
pub fn highlight(c: Rgba, lightness: i32, saturation: i32) -> Rgba {
    let (h, s, l) = qt_hsl(c);
    qt_from_hsl(h, (s + saturation).clamp(0, 255), (l + lightness).clamp(0, 255), c[3])
}

/// `shift_color`: saturation and lightness by *shift*, hue by a quarter of it.
pub fn shift(c: Rgba, shift: i32) -> Rgba {
    let (h, s, l) = qt_hsl(c);
    let h = if h >= 0 { ((h as f64 + shift as f64 / 4.0).rem_euclid(360.0)) as i32 } else { h };
    qt_from_hsl(h, (s + shift).clamp(0, 255), (l + shift).clamp(0, 255), c[3])
}

/// `title_text_color_from_header`: the title ink in the header's hue.
pub fn title_on(ink: Rgba, header: Rgba) -> Rgba {
    let (_, s, l) = qt_hsl(ink);
    let (h, _, _) = qt_hsl(header);
    qt_from_hsl(h, s, l, ink[3])
}

/// A node state's tint and opacity (Qt's `state_visuals`): the tint is
/// blended into the header, body and ports, the opacity fades the whole
/// node. A failed node (NORMAL with an error) takes ERROR's red tint.
pub fn state_visual(state: &str, failed: bool) -> (Rgba, f32) {
    match state {
        "PASSTHROUGH" => ([128, 0, 164, 128], 0.50),
        "DISABLED" => ([225, 40, 0, 128], 0.34),
        _ if failed => ([255, 36, 36, 96], 1.0),
        _ => ([0, 0, 0, 0], 1.0),
    }
}

/// *overlay* composited over *base* by its alpha, *base*'s alpha kept (Qt's
/// `_blend_color_with_overlay`).
pub fn blend(base: Rgba, overlay: Rgba) -> Rgba {
    if overlay[3] == 0 {
        return base;
    }
    let f = overlay[3] as f64 / 255.0;
    let m = |i: usize| (base[i] as f64 * (1.0 - f) + overlay[i] as f64 * f) as u8;
    [m(0), m(1), m(2), base[3]]
}

/// How opaque a wire is drawn whose source node has *overlay* (Qt's trace
/// fade: at least 0.35).
pub fn wire_fade(overlay: Rgba) -> f64 {
    if overlay[3] == 0 { 1.0 } else { (1.0 - overlay[3] as f64 / 255.0 * 0.5).max(0.35) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colorsys_round_trips() {
        for c in [[0, 120, 212, 255], [25, 26, 27, 255], [240, 242, 246, 255], [255, 0, 0, 255]] {
            let (h, s, v) = rgb_to_hsv(c);
            assert_eq!(from_hsv(h, s, v, 255), c);
            let (h, l, s) = rgb_to_hls(c);
            let (r, g, b) = hls_to_rgb(h, l, s);
            assert_eq!([round8(r * 255.0), round8(g * 255.0), round8(b * 255.0), 255], c);
        }
    }

    #[test]
    fn sixteen_themes() {
        let names = theme_names();
        assert_eq!(names.len(), 16);
        for n in &names {
            let t = NodeTheme::by_name(n).unwrap();
            assert_eq!(&t.name, n);
            assert_eq!(t.headers.len(), 12);
            assert_eq!(t.traces.len(), 256);
        }
        assert!(NodeTheme::by_name("dracula").is_none(), "not a Basics palette");
    }
}
