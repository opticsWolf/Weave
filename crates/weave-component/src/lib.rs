// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Controls a plugin describes and Weave draws: `weave-control-view-1`
//! (`docs/PLUGIN_COMPONENTS_PLAN.md`).
//!
//! An extension control (`x-<vendor>.<kind>`) may carry a `view`: data that
//! says how to show the node's *other* controls together. Nothing in it runs.
//! [`read`] turns it into a [`View`], [`check`] compares that with the
//! controls of the node, [`Env`] works out its values, and [`paint`] turns a
//! drawing into lines, areas and places to grab.
//!
//! No toolkit and no engine: the linter and every front end read a view with
//! the same code, so what the linter accepts is what a window shows.

pub mod buttons;
mod check;
mod env;
mod model;
mod paint;
mod points;
mod reader;

pub use check::check;
pub use env::{Env, Place, Source, State};
pub use model::{
    Align, Axis, Choose, Colour, Commit, Cond, Drag, Drawing, Edit, Expr, Fit, Handle, Mark, Part, PartKind,
    Points, Problem, Ref, Region, Seg, Shape, ShapeKind, Style, Test, Text, Tone, Use, UseKind, View,
};
pub use paint::{Anchor, Drawn, Frame, Grab, Ink, Pen, Px, paint};
pub use points::{PointList, Span};
pub use reader::read;

/// The format a view names.
pub const FORMAT: &str = "weave-control-view-1";
/// The format of a drawing a node computes and sends as a display.
pub const SCENE_FORMAT: &str = "weave-scene-1";

/// The largest view, in bytes of JSON.
pub const MAX_BYTES: usize = 64 * 1024;
/// The most parts in a view.
pub const MAX_PARTS: usize = 200;
/// How deep parts, and values, may nest.
pub const MAX_DEPTH: usize = 8;
/// The most shapes a drawing shows, repeated ones included.
pub const MAX_SHAPES: usize = 2_000;
/// The most points of one line, after reduction.
pub const MAX_POINTS: usize = 4_096;
/// Points a person edits in one graph: each is a stop for the Tab key.
pub const MAX_POINT_ROWS: usize = 256;
