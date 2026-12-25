// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Test nodes for controls a plugin describes and Weave draws
//! (`weave-control-view-1`, `docs/PLUGIN_COMPONENTS_PLAN.md`). Not for
//! release: each node is one combination worth trying by hand, and the
//! front end's tests run on the same declarations.
//!
//! | node | what it tries |
//! |---|---|
//! | `LabRange` | sliders, a readout, a bar, a button; two values a wire can take over |
//! | `LabMixer` | tabs, a group, a section, dials, a switch, tags, text; parts that hide |
//! | `LabEnvelope` | a drawing with three handles, one of which moves two values; numbers folded away |
//! | `LabData` | a line from the node's data, a real table inside, a drawing the node computes |
//! | `LabSlow` | a slow node: one slider sends while dragged, one when let go |
//! | `LabTwins` | two components and plain rows in one node |
//! | `LabPad` | a point to drag, a trail repeated from a list, areas to click |
//! | `LabCurve` | a graph whose points are moved, added and removed, and its table |
//! | `LabBroken` | a view with mistakes: the node shows its ordinary rows |

// The displays, buttons and components have fields so the derive declares
// them; nothing reads those.
#![allow(dead_code)]

use std::time::{Duration, Instant};

use weave_node::json;
use weave_node::prelude::*;

/// Two ends of a range, as sliders.
#[derive(Default, Node)]
#[node(
    kind = "LabRange",
    title = "Lab Range",
    class = "Component Lab",
    description = "Sliders over two values"
)]
pub struct Range {
    #[input(default = 20.0, min = 0.0, max = 100.0, label = "Low")]
    low: f64,
    #[input(default = 80.0, min = 0.0, max = 100.0, label = "High")]
    high: f64,
    #[display(label = "Level")]
    level: (),
    #[action(label = "Reset", on_click = "back")]
    reset: (),
    #[param(kind = "x-lab.range", role = "DISPLAY", owns = &["low", "high", "level", "reset"], view = "../views/range.json")]
    range: Json,
    #[output]
    span: f64,
}

impl Range {
    fn back(&mut self, ui: &mut NodeUi) -> Result<(), String> {
        ui.set("low", 20.0);
        ui.set("high", 80.0);
        ui.execute();
        Ok(())
    }
}

impl Compute for Range {
    fn compute(&mut self, ctx: &mut Ctx) -> Result<(), String> {
        self.span = self.high - self.low;
        ctx.display("level", self.span.abs());
        Ok(())
    }
}

/// Every composed part at least once.
#[derive(Default, Node)]
#[node(
    kind = "LabMixer",
    title = "Lab Mixer",
    class = "Component Lab",
    description = "Tabs, groups, dials and switches"
)]
pub struct Mixer {
    #[param(default = "Main", label = "Name")]
    name: String,
    #[param(default = -6.0, min = -60.0, max = 12.0, step = 0.5, label = "Left")]
    left: f64,
    #[param(default = -6.0, min = -60.0, max = 12.0, step = 0.5, label = "Right")]
    right: f64,
    #[param(choices = &[("Stereo", "stereo"), ("Mono", "mono"), ("Side", "side")], label = "Mode")]
    mode: String,
    #[param(default = false, text = "Mute", label = "Mute")]
    mute: bool,
    #[param(default = true, text = "Limiter", label = "Limiter")]
    limit: bool,
    #[param(default = -0.5, min = -20.0, max = 0.0, step = 0.1, label = "Ceiling", suffix = " dB")]
    ceiling: f64,
    #[param(choices = &[("Soft knee", "soft"), ("Hard knee", "hard")], label = "Shape")]
    shape: String,
    #[display(label = "Peak")]
    peak: (),
    #[param(
        kind = "x-lab.mixer",
        role = "DISPLAY",
        owns = &["name", "left", "right", "mode", "mute", "limit", "ceiling", "shape", "peak"],
        view = "../views/mixer.json"
    )]
    mixer: Json,
    #[output]
    out: f64,
}

impl Compute for Mixer {
    fn compute(&mut self, ctx: &mut Ctx) -> Result<(), String> {
        let gain = |db: f64| 10f64.powf(db / 20.0);
        let (l, r) = (gain(self.left), gain(self.right));
        let mut peak = match self.mode.as_str() {
            "mono" => (l + r) / 2.0,
            "side" => (l - r).abs() / 2.0,
            _ => l.max(r),
        };
        if self.limit {
            peak = peak.min(gain(self.ceiling));
        }
        self.out = if self.mute { 0.0 } else { peak };
        ctx.display("peak", self.out.min(1.0));
        Ok(())
    }
}

/// An envelope drawn as a curve.
#[derive(Default, Node)]
#[node(
    kind = "LabEnvelope",
    title = "Lab Envelope",
    class = "Component Lab",
    description = "A curve with handles"
)]
pub struct Envelope {
    #[param(
        default = 200.0,
        min = 0.0,
        max = 2000.0,
        step = 1.0,
        decimals = 0,
        suffix = " ms",
        label = "Attack"
    )]
    attack: f64,
    #[param(
        default = 400.0,
        min = 0.0,
        max = 2000.0,
        step = 1.0,
        decimals = 0,
        suffix = " ms",
        label = "Decay"
    )]
    decay: f64,
    #[param(default = 0.6, min = 0.0, max = 1.0, step = 0.01, decimals = 2, label = "Sustain")]
    sustain: f64,
    #[param(
        default = 800.0,
        min = 0.0,
        max = 5000.0,
        step = 1.0,
        decimals = 0,
        suffix = " ms",
        label = "Release"
    )]
    release: f64,
    #[param(
        kind = "x-lab.envelope",
        role = "DISPLAY",
        owns = &["attack", "decay", "sustain", "release"],
        view = "../views/envelope.json"
    )]
    envelope: Json,
    #[output]
    length: f64,
}

impl Compute for Envelope {
    fn compute(&mut self, _ctx: &mut Ctx) -> Result<(), String> {
        self.length = self.attack + self.decay + self.release;
        Ok(())
    }
}

/// The node's own data in a drawing, and an ordinary table inside.
#[derive(Default, Node)]
#[node(
    kind = "LabData",
    title = "Lab Data",
    class = "Component Lab",
    description = "Data, a table and a computed drawing"
)]
pub struct Data {
    #[param(default = 3, min = 1.0, max = 12.0, label = "Waves")]
    waves: i64,
    #[param(table(columns = &["x", "y"], editable = true), default = json!([[0, 0], [1, 1], [2, 4]]), label = "Points")]
    points: Vec<Vec<Json>>,
    #[display(label = "Wave")]
    wave: (),
    #[display(label = "Meter")]
    scene: (),
    #[param(kind = "x-lab.data", role = "DISPLAY", owns = &["waves", "points", "wave", "scene"], view = "../views/data.json")]
    data: Json,
    #[output]
    count: i64,
}

impl Compute for Data {
    fn compute(&mut self, ctx: &mut Ctx) -> Result<(), String> {
        let n = 2_000;
        let turns = self.waves as f64 * std::f64::consts::TAU;
        let wave: Vec<f64> = (0..n)
            .map(|i| i as f64 / n as f64)
            .map(|t| (t * turns).sin() * (1.0 - t))
            .map(|v| (v * 1e4).round() / 1e4)
            .collect();
        ctx.display("wave", json!(wave));
        let bars: Vec<Json> = (0..12)
            .map(|i| {
                let on = i < self.waves;
                let colour = if i < 8 {
                    "success"
                } else if i < 10 {
                    "warning"
                } else {
                    "danger"
                };
                json!({"rect": {"at": [4 + i * 20, 10], "size": [14, 40], "radius": 2},
                       "fill": if on { colour } else { "border" }, "opacity": if on { 1.0 } else { 0.5 }})
            })
            .collect();
        ctx.display("scene", json!({"format": "weave-scene-1", "shapes": bars}));
        self.count = self.points.len() as i64;
        Ok(())
    }
}

/// Takes its time, so sending while dragging and on release can be compared.
#[derive(Default, Node)]
#[node(
    kind = "LabSlow",
    title = "Lab Slow",
    class = "Component Lab",
    description = "A slow node: sent while dragged, or when let go",
    execution = "threaded"
)]
pub struct Slow {
    #[param(default = 0.5, min = 0.0, max = 1.0, step = 0.01, label = "While dragging")]
    live: f64,
    #[param(default = 0.5, min = 0.0, max = 1.0, step = 0.01, label = "On release")]
    late: f64,
    #[param(default = 400, min = 0.0, max = 5000.0, label = "Delay (ms)")]
    delay_ms: i64,
    #[display(label = "Sum")]
    sum: (),
    #[param(kind = "x-lab.slow", role = "DISPLAY", owns = &["live", "late", "sum"], view = "../views/slow.json")]
    slow: Json,
    #[output]
    out: f64,
}

impl Compute for Slow {
    fn compute(&mut self, ctx: &mut Ctx) -> Result<(), String> {
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(self.delay_ms.max(0) as u64) {
            if ctx.cancelled() {
                return Err("cancelled".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        self.out = self.live + self.late;
        ctx.display("sum", format!("{:.2}", self.out));
        Ok(())
    }
}

/// Two components beside ordinary rows.
#[derive(Default, Node)]
#[node(
    kind = "LabTwins",
    title = "Lab Twins",
    class = "Component Lab",
    description = "Two components in one node"
)]
pub struct Twins {
    #[param(default = 0.25, min = 0.0, max = 1.0, step = 0.01, label = "A")]
    a: f64,
    #[param(default = 0.75, min = 0.0, max = 1.0, step = 0.01, label = "B")]
    b: f64,
    #[param(kind = "x-lab.twin", role = "DISPLAY", owns = &["a"], view = "../views/twin_a.json")]
    first: Json,
    #[param(default = true, text = "An ordinary row between them", label = "Plain")]
    plain: bool,
    #[param(kind = "x-lab.twin", role = "DISPLAY", owns = &["b"], view = "../views/twin_b.json")]
    second: Json,
    #[output]
    out: f64,
}

impl Compute for Twins {
    fn compute(&mut self, _ctx: &mut Ctx) -> Result<(), String> {
        self.out = if self.plain { self.a + self.b } else { self.a - self.b };
        Ok(())
    }
}

/// A point to drag over a field, and presets to click.
#[derive(Default, Node)]
#[node(
    kind = "LabPad",
    title = "Lab Pad",
    class = "Component Lab",
    description = "A pad with a point, and areas to click"
)]
pub struct Pad {
    #[param(default = 0.0, min = -1.0, max = 1.0, step = 0.01, label = "X")]
    x: f64,
    #[param(default = 0.0, min = -1.0, max = 1.0, step = 0.01, label = "Y")]
    y: f64,
    #[param(default = 0.5, min = 0.0, max = 1.0, step = 0.05, label = "Size")]
    size: f64,
    #[param(choices = &[("Soft", "soft"), ("Hard", "hard")], label = "Preset")]
    preset: String,
    #[action(label = "Load preset", on_click = "load_preset")]
    load: (),
    #[display(label = "Trail")]
    trail: (),
    #[param(kind = "x-lab.pad", role = "DISPLAY", owns = &["x", "y", "preset", "load", "trail"], view = "../views/pad.json")]
    pad: Json,
    #[output]
    distance: f64,
}

impl Pad {
    /// The click set `preset` before it pressed: this is how a node hears
    /// *which* area was clicked.
    fn load_preset(&mut self, ui: &mut NodeUi) -> Result<(), String> {
        let (x, y) = if self.preset == "hard" { (0.8, 0.8) } else { (-0.4, 0.2) };
        ui.set("x", x);
        ui.set("y", y);
        ui.execute();
        Ok(())
    }
}

impl Compute for Pad {
    fn compute(&mut self, ctx: &mut Ctx) -> Result<(), String> {
        self.distance = self.x.hypot(self.y);
        // From the middle to the point, in the drawing's own coordinates.
        let trail: Vec<Json> = (1..8)
            .map(|i| f64::from(i) / 8.0)
            .map(|t| json!({"x": 100.0 + self.x * 90.0 * t, "y": 60.0 - self.y * 50.0 * t}))
            .collect();
        ctx.display("trail", json!(trail));
        Ok(())
    }
}

/// A curve through points a person moves, adds and removes.
#[derive(Default, Node)]
#[node(
    kind = "LabCurve",
    title = "Lab Curve",
    class = "Component Lab",
    description = "A graph with points to move, add and remove"
)]
pub struct Curve {
    #[input(default = 0.25, min = 0.0, max = 1.0, step = 0.01, label = "Input")]
    x: f64,
    #[param(table(columns = &["in", "out"], editable = true), default = json!([[0.0, 0.0], [0.35, 0.2], [0.65, 0.8], [1.0, 1.0]]), label = "Points")]
    curve: Vec<Vec<Json>>,
    #[display(label = "Result")]
    result: (),
    #[param(kind = "x-lab.curve", role = "DISPLAY", owns = &["x", "curve", "result"], view = "../views/curve.json")]
    graph: Json,
    #[output]
    y: f64,
}

impl Compute for Curve {
    fn compute(&mut self, ctx: &mut Ctx) -> Result<(), String> {
        let of = |row: &Vec<Json>, i: usize| row.get(i).and_then(Json::as_f64).unwrap_or(0.0);
        let points: Vec<(f64, f64)> = self.curve.iter().map(|r| (of(r, 0), of(r, 1))).collect();
        let next = points.iter().position(|p| p.0 >= self.x);
        self.y = match next {
            Some(0) => points[0].1,
            Some(i) => {
                let (a, b) = (points[i - 1], points[i]);
                a.1 + (b.1 - a.1) * (self.x - a.0) / (b.0 - a.0).max(f64::EPSILON)
            }
            None => points.last().map_or(0.0, |p| p.1),
        };
        ctx.display("result", self.y);
        Ok(())
    }
}

/// A view nobody can draw: the node works all the same.
#[derive(Default, Node)]
#[node(
    kind = "LabBroken",
    title = "Lab Broken",
    class = "Component Lab",
    description = "A view with mistakes in it"
)]
pub struct Broken {
    #[param(default = 1.0, min = 0.0, max = 10.0, label = "Value")]
    value: f64,
    #[param(kind = "x-lab.broken", role = "DISPLAY", owns = &["value"], view = "../views/broken.json", label = "Broken")]
    broken: Json,
    #[output]
    out: f64,
}

impl Compute for Broken {
    fn compute(&mut self, _ctx: &mut Ctx) -> Result<(), String> {
        self.out = self.value;
        Ok(())
    }
}

weave_node::export!(Range, Mixer, Envelope, Data, Slow, Twins, Pad, Curve, Broken);
