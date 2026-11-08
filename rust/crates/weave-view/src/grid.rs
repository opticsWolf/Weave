// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The canvas grid, as Qt's `GridRenderer` (`weave/canvas/grid.py`) draws
//! it: none, lines or dots, each plain or with every fifth line (or dot
//! where two such lines cross) as an accent; and snapping to it.

use crate::geometry::Rect;

/// Qt's `GridType`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GridType {
    None,
    Lines,
    #[default]
    Dots,
    LinesAccent,
    DotsAccent,
}

/// Every this many grid steps an accent (counted from the world origin, so
/// accents stay put as the view pans).
pub const ACCENT_INTERVAL: i64 = 5;
/// World units between grid lines (Qt's `grid_spacing`).
pub const SPACING: f64 = 20.0;
/// Past this many lines (lines: across plus down) or dots (across times
/// down) the grid is not drawn (Qt's `max_visible_grid_lines`).
pub const MAX_ELEMENTS: usize = 5000;

/// Pen widths, world units (Qt's `grid_line_width`, ...).
pub const LINE_WIDTH: f64 = 0.75;
pub const LINE_MAJOR_WIDTH: f64 = 2.0;
pub const DOT_WIDTH: f64 = 2.5;
pub const DOT_MAJOR_WIDTH: f64 = 4.0;

impl GridType {
    pub const ALL: [GridType; 5] =
        [GridType::None, GridType::Lines, GridType::Dots, GridType::LinesAccent, GridType::DotsAccent];

    /// Its settings name.
    pub fn name(self) -> &'static str {
        match self {
            GridType::None => "none",
            GridType::Lines => "lines",
            GridType::Dots => "dots",
            GridType::LinesAccent => "lines-accent",
            GridType::DotsAccent => "dots-accent",
        }
    }

    /// What a menu calls it.
    pub fn label(self) -> &'static str {
        match self {
            GridType::None => "No Grid",
            GridType::Lines => "Lines",
            GridType::Dots => "Dots",
            GridType::LinesAccent => "Lines with Accents",
            GridType::DotsAccent => "Dots with Accents",
        }
    }

    pub fn from_name(name: &str) -> Option<GridType> {
        GridType::ALL.into_iter().find(|g| g.name() == name)
    }

    pub fn next(self) -> GridType {
        let i = GridType::ALL.iter().position(|g| *g == self).unwrap_or(0);
        GridType::ALL[(i + 1) % GridType::ALL.len()]
    }

    pub fn dots(self) -> bool {
        matches!(self, GridType::Dots | GridType::DotsAccent)
    }

    pub fn accents(self) -> bool {
        matches!(self, GridType::LinesAccent | GridType::DotsAccent)
    }
}

/// The grid's lines within *view* (world): the x of each vertical line and
/// the y of each horizontal one, each with whether it is an accent line.
/// Empty for [`GridType::None`] and when the grid would be too dense to
/// draw.
pub fn lines(view: Rect, spacing: f64, style: GridType) -> (Vec<(f64, bool)>, Vec<(f64, bool)>) {
    if style == GridType::None || spacing <= 0.0 {
        return (Vec::new(), Vec::new());
    }
    let steps = |from: f64, len: f64| {
        let (first, last) = ((from / spacing).floor() as i64, ((from + len) / spacing).ceil() as i64);
        (first..=last).map(|i| (i as f64 * spacing, style.accents() && i.rem_euclid(ACCENT_INTERVAL) == 0)).collect::<Vec<_>>()
    };
    let (xs, ys) = (steps(view.x, view.w), steps(view.y, view.h));
    let count = if style.dots() { xs.len() * ys.len() } else { xs.len() + ys.len() };
    if count > MAX_ELEMENTS {
        return (Vec::new(), Vec::new());
    }
    (xs, ys)
}

/// *p* moved to the nearest grid point (Qt's `snap_to_grid`).
pub fn snap(p: (f64, f64), spacing: f64) -> (f64, f64) {
    if spacing <= 0.0 {
        return p;
    }
    ((p.0 / spacing).round() * spacing, (p.1 / spacing).round() * spacing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accents_fall_every_fifth_line_from_the_origin() {
        let (xs, ys) = lines(Rect::new(-30.0, 75.0, 200.0, 50.0), 20.0, GridType::LinesAccent);
        assert_eq!(xs.first(), Some(&(-40.0, false)));
        assert!(xs.contains(&(0.0, true)) && xs.contains(&(100.0, true)) && xs.contains(&(20.0, false)));
        assert_eq!(ys.first(), Some(&(60.0, false)));
        assert!(ys.contains(&(100.0, true)));
        let (xs, _) = lines(Rect::new(0.0, 0.0, 100.0, 100.0), 20.0, GridType::Lines);
        assert!(xs.iter().all(|x| !x.1), "no accents on a plain grid");
        assert!(lines(Rect::new(0.0, 0.0, 100.0, 100.0), 20.0, GridType::None).0.is_empty());
    }

    #[test]
    fn a_grid_too_dense_to_see_is_not_drawn() {
        let wide = Rect::new(0.0, 0.0, 3000.0, 2000.0);
        assert!(lines(wide, 20.0, GridType::Dots).0.is_empty(), "151 x 101 dots");
        assert!(!lines(wide, 20.0, GridType::Lines).0.is_empty(), "252 lines");
    }

    #[test]
    fn snapping_rounds_to_the_nearest_point() {
        assert_eq!(snap((29.0, -11.0), 20.0), (20.0, -20.0));
        assert_eq!(snap((31.0, 9.0), 20.0), (40.0, 0.0));
        assert_eq!(GridType::from_name("dots-accent"), Some(GridType::DotsAccent));
        assert_eq!(GridType::DotsAccent.next(), GridType::None);
    }
}
