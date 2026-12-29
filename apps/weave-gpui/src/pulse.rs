// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The glow a node pulses with while it computes, as Qt's
//! `NodePulseAnimMixin` draws it: a looping phase (1.2 s, InOutSine eased)
//! shaped by a waveform, which widens and brightens the glow round the
//! node and its border; or, for `orbital`, a comet that travels the node's
//! edge, fading out before and behind, its width breathing as it goes.

use std::f64::consts::PI;

/// One loop (Qt's `pulse_duration`).
pub const PERIOD_SECS: f64 = 1.2;
/// The glow band's width at phase 0 and 1 (`pulse_glow_width_min/max`).
pub const WIDTH: (f64, f64) = (2.0, 16.0);
/// Its opacity, widest to tightest (`pulse_glow_opacity_min/max`).
pub const OPACITY: (u8, u8) = (16, 128);
/// The border's width and peak opacity (`pulse_border_width/opacity`).
pub const BORDER: (f64, u8) = (1.5, 160);

/// Qt's pulse waveforms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waveform {
    Breathe,
    Flash,
    Heartbeat,
    Ripple,
    Sawtooth,
    Orbital,
}

impl Waveform {
    pub const ALL: [Waveform; 6] = [
        Waveform::Breathe,
        Waveform::Flash,
        Waveform::Heartbeat,
        Waveform::Ripple,
        Waveform::Sawtooth,
        Waveform::Orbital,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Waveform::Breathe => "breathe",
            Waveform::Flash => "flash",
            Waveform::Heartbeat => "heartbeat",
            Waveform::Ripple => "ripple",
            Waveform::Sawtooth => "sawtooth",
            Waveform::Orbital => "orbital",
        }
    }

    pub fn from_name(name: &str) -> Option<Waveform> {
        Waveform::ALL.into_iter().find(|w| w.name() == name)
    }

    /// The phase (0..1) at *t* through the loop (0..1, already eased).
    pub fn shape(self, t: f64) -> f64 {
        match self {
            Waveform::Breathe => 1.0 - (2.0 * t - 1.0).abs(),
            Waveform::Flash => {
                if t < 0.15 {
                    t / 0.15
                } else if t < 0.35 {
                    1.0
                } else if t < 0.50 {
                    1.0 - (t - 0.35) / 0.15
                } else {
                    0.0
                }
            }
            Waveform::Heartbeat => {
                if t < 0.30 {
                    (PI * t / 0.30).sin()
                } else if (0.40..0.60).contains(&t) {
                    0.6 * (PI * (t - 0.40) / 0.20).sin()
                } else {
                    0.0
                }
            }
            Waveform::Ripple => {
                if t < 0.08 {
                    t / 0.08
                } else {
                    (-4.0 * (t - 0.08) / 0.92).exp()
                }
            }
            Waveform::Sawtooth | Waveform::Orbital => t,
        }
    }

    /// The phase *secs* into the pulse: InOutSine on the loop, then the
    /// shape (orbital runs linearly; its breathing is eased instead).
    pub fn phase(self, secs: f64) -> f64 {
        let t = (secs / PERIOD_SECS).rem_euclid(1.0);
        if self == Waveform::Orbital { t } else { self.shape(in_out_sine(t)) }
    }
}

/// Qt's `InOutSine` easing.
pub fn in_out_sine(t: f64) -> f64 {
    -((PI * t).cos() - 1.0) / 2.0
}

/// The glow band's width at *phase*.
pub fn width(phase: f64) -> f64 {
    WIDTH.0 + phase * (WIDTH.1 - WIDTH.0)
}

/// Orbital's breathing at *t*: twice per loop, eased.
pub fn orbital_breath(t: f64) -> f64 {
    in_out_sine(((4.0 * PI * t).sin() + 1.0) / 2.0)
}

/// How bright orbital's comet is at *angle* (radians, clockwise on screen,
/// 0 to the right) when *t* (0..1) of a loop is through: Qt's conical
/// gradient, a peak that fades to nothing 36 degrees either side of it.
pub fn orbital_light(angle: f64, t: f64) -> f64 {
    let turn = angle / (2.0 * PI) - t;
    let off = (turn + 0.1).rem_euclid(1.0);
    (1.0 - (off - 0.1).abs() / 0.1).max(0.0)
}

/// One soft dot of orbital's comet: its middle, its size, and its opacity
/// (0..1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dot {
    pub at: (f64, f64),
    pub size: f64,
    pub alpha: f64,
}

/// Qt strokes the comet eight times, each stroke narrower than the last, at
/// [`OPACITY`]'s tightest.
const STROKES: f64 = 8.0;

/// Orbital's comet at *t* round a *w* by *h* rounded rectangle (corner
/// radius *r*), as overlapping dots along its outline: enough of them, close
/// enough, that they read as one band *band* wide, and faint enough that
/// they add up to Qt's eight strokes.
pub fn comet(w: f64, h: f64, r: f64, t: f64, band: f64) -> Vec<Dot> {
    let r = r.clamp(0.0, w.min(h) / 2.0);
    let length = 2.0 * (w + h - 4.0 * r) + 2.0 * PI * r;
    let step = (band / STROKES).max(1.0);
    let count = (length / step).ceil().max(1.0) as usize;
    let stroke = f64::from(OPACITY.1) / 255.0;
    let share = STROKES * step / band;
    (0..count)
        .filter_map(|i| {
            let at = around(w, h, r, i as f64 / count as f64);
            let light = orbital_light((at.1 - h / 2.0).atan2(at.0 - w / 2.0), t);
            let alpha = 1.0 - (1.0 - light * stroke).powf(share);
            (alpha > 0.002).then_some(Dot { at, size: band, alpha })
        })
        .collect()
}

/// One straight run or corner arc of a rounded rectangle's outline: its
/// length, and the point at a distance *d* into it. The legs borrow the
/// corner radius, so they live no longer than *'a*.
type Leg<'a> = (f64, Box<dyn Fn(f64) -> (f64, f64) + 'a>);

/// The point *t* (0..1) of the way round a *w* by *h* rounded rectangle
/// (corner radius *r*), clockwise from the top left corner's end.
pub fn around(w: f64, h: f64, r: f64, t: f64) -> (f64, f64) {
    let r = r.clamp(0.0, w.min(h) / 2.0);
    let (sw, sh, arc) = (w - 2.0 * r, h - 2.0 * r, PI / 2.0 * r);
    let total = 2.0 * (sw + sh) + 4.0 * arc;
    let mut d = t.rem_euclid(1.0) * total;
    // Straight runs and corner arcs, clockwise.
    let corner = |cx: f64, cy: f64, from: f64, d: f64| {
        let a = from + d / r.max(1e-9);
        (cx + r * a.cos(), cy + r * a.sin())
    };
    let legs: [Leg<'_>; 8] = [
        (sw, Box::new(move |d| (r + d, 0.0))),
        (arc, Box::new(move |d| corner(w - r, r, -PI / 2.0, d))),
        (sh, Box::new(move |d| (w, r + d))),
        (arc, Box::new(move |d| corner(w - r, h - r, 0.0, d))),
        (sw, Box::new(move |d| (w - r - d, h))),
        (arc, Box::new(move |d| corner(r, h - r, PI / 2.0, d))),
        (sh, Box::new(move |d| (0.0, h - r - d))),
        (arc, Box::new(move |d| corner(r, r, PI, d))),
    ];
    for (len, at) in &legs {
        if d <= *len {
            return at(d);
        }
        d -= len;
    }
    (r, 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waveforms_are_qts() {
        assert_eq!(Waveform::Breathe.shape(0.5), 1.0);
        assert_eq!(Waveform::Breathe.shape(0.0), 0.0);
        assert_eq!(Waveform::Flash.shape(0.2), 1.0);
        assert_eq!(Waveform::Flash.shape(0.7), 0.0);
        assert!((Waveform::Heartbeat.shape(0.15) - 1.0).abs() < 1e-9);
        assert!((Waveform::Heartbeat.shape(0.5) - 0.6).abs() < 1e-9);
        assert!((Waveform::Ripple.shape(0.08) - 1.0).abs() < 1e-9);
        assert_eq!(Waveform::from_name("ripple"), Some(Waveform::Ripple));
        // Half a loop in, breathe peaks; a loop in, it is back at rest.
        assert!((Waveform::Breathe.phase(PERIOD_SECS / 2.0) - 1.0).abs() < 1e-9);
        assert!(Waveform::Breathe.phase(PERIOD_SECS) < 1e-9);
        assert_eq!(width(1.0), 16.0);
    }

    #[test]
    fn the_comet_is_one_smooth_band_that_goes_round_once_a_loop() {
        let (w, h) = (300.0, 200.0);
        // It peaks where it is, and fades to nothing a tenth of a turn away.
        assert!((orbital_light(0.0, 0.0) - 1.0).abs() < 1e-9);
        assert!((orbital_light(PI, 0.5) - 1.0).abs() < 1e-9);
        assert!((orbital_light(PI * 0.1, 0.0) - 0.5).abs() < 1e-9);
        assert_eq!(orbital_light(PI, 0.0), 0.0);
        for t in [0.0, 0.2, 0.45, 0.7, 0.95] {
            let dots = comet(w, h, 10.0, t, 12.0);
            assert!(!dots.is_empty() && dots.len() < 400, "{}", dots.len());
            let next = |a: &Dot, b: &Dot| (a.at.0 - b.at.0).hypot(a.at.1 - b.at.1);
            // Neighbours overlap, and their light changes in small steps.
            let jumps = dots.windows(2).filter(|p| next(&p[0], &p[1]) > 2.0).count();
            assert!(jumps <= 1, "one run, or two where the outline starts: {jumps}");
            for p in dots.windows(2).filter(|p| next(&p[0], &p[1]) <= 2.0) {
                assert!((p[0].alpha - p[1].alpha).abs() < 0.08, "{t}: {p:?}");
            }
        }
        // Its breath stays in its range, and is the same after a loop.
        for i in 0..=20 {
            assert!((0.0..=1.0).contains(&orbital_breath(f64::from(i) / 20.0)));
        }
        assert!((orbital_breath(0.0) - orbital_breath(1.0)).abs() < 1e-9);
    }

    #[test]
    fn the_orbit_runs_round_the_edge() {
        let (w, h, r) = (200.0, 100.0, 10.0);
        let close = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6;
        assert!(close(around(w, h, r, 0.0), (r, 0.0)));
        let total = 2.0 * (180.0 + 80.0) + 4.0 * PI / 2.0 * r;
        // Past the top run and the first corner: the right side's top.
        assert!(close(around(w, h, r, (180.0 + PI / 2.0 * r) / total), (w, r)));
        assert!(close(around(w, h, r, 1.0), (r, 0.0)));
        for i in 0..100 {
            let (x, y) = around(w, h, r, i as f64 / 100.0);
            assert!((-1e-6..=w + 1e-6).contains(&x) && (-1e-6..=h + 1e-6).contains(&y));
        }
    }
}
