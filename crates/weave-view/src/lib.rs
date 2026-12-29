// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Weave's front end without a toolkit (manifest P3, the GPUI groundwork).
//!
//! Everything a Weave window shows that is not pixels, so the Qt canvas
//! can be replaced by a GPUI one (or any other) without moving logic into
//! it. It reaches the Weave it shows through the control API alone
//! (`weave-control 1.0`), in this process or over a stream:
//!
//! * [`client`] -- [`Client`]: the control API, in process ([`Local`], the
//!   native kernels) or over a line stream ([`LineClient`], TCP or a
//!   child's stdio: a headless Python Weave, a Qt canvas serving TCP);
//! * [`graph`] -- [`GraphModel`]: the graph as `graph.describe` /
//!   `node.describe` give it, kept current from the event log;
//! * [`geometry`] -- node boxes, port spots, wire curves, hit testing and
//!   the viewport (pan, zoom, fit);
//! * [`canvas`] -- [`CanvasView`]: selection and the pointer gestures (drag,
//!   wire, rubber band, pan, zoom), each finished gesture one API call and
//!   so one undo step;
//! * [`form`] -- [`Form`]: a node's body from its declaration's control
//!   rows, field for field what `weave.widgetcore.spec_render` builds in Qt
//!   (the non-Qt half of R7; a parity test holds them together);
//! * [`actions`] -- the canvas's commands by stable id, with labels and
//!   default keys, for menus and keymaps;
//! * [`search`] -- finding kinds by name for the canvas's menus;
//! * [`grid`] -- the grid types and snapping to the grid;
//! * [`minimap`] -- the minimap's corners, auto-hide, lens and click-to-pan;
//! * [`panels`] -- dock panels (inspectors, mirrors) and session layouts;
//! * [`group`] -- a new group's spec from its members' boxes, as
//!   `weave.group.model.build_spec` makes it;
//! * [`permissions`] -- the access rules a permission tree holds, as
//!   `weave.library.file_access` resolves them.
//!
//! The GPUI shell (`apps/weave-gpui`) is a painter over these.

pub mod actions;
pub mod arrange;
pub mod canvas;
pub use weave_protocol::chart;
pub mod client;
pub mod component;
pub mod field_menu;
pub mod form;
pub mod geometry;
pub mod graph;
pub mod grid;
pub mod group;
pub mod icons;
pub mod minimap;
pub mod panels;
pub mod permissions;
pub mod search;
pub mod subway;

pub use canvas::{BodyExtent, BodyMeasure, Button, CanvasView, ControlMeasure, Gesture, Modifiers, Outcome};
#[cfg(feature = "local")]
pub use client::Local;
pub use client::{AsyncRpc, Client, InstallJob, LineClient, ViewError};
pub use form::{Field, Form, Widget};
pub use geometry::{
    Grip, GroupBox, Hit, Layout, Metrics, NodeBox, Point, Rect, Viewport, Visible, WireStyle,
};
pub use graph::{GraphModel, NodeView, Stale};
#[cfg(feature = "plugins")]
pub use weave_control::python;

/// The tag a scratch set's kinds carry (`weave_plugin::UNREVIEWED`).
pub const UNREVIEWED: &str = "unreviewed";

/// Whether a kind's declaration says nobody has reviewed it yet (a kind
/// from a project's scratch set).
pub fn unreviewed(declaration: &serde_json::Value) -> bool {
    declaration["meta"]["tags"].as_array().is_some_and(|t| t.iter().any(|v| v.as_str() == Some(UNREVIEWED)))
}

/// A kind's name for menus and catalogs: its declared name (else *kind*),
/// with "(unreviewed)" for a scratch set's kinds.
pub fn kind_label(kind: &str, declaration: Option<&serde_json::Value>) -> String {
    let name = declaration.and_then(|d| d["meta"]["name"].as_str()).unwrap_or(kind);
    if declaration.is_some_and(unreviewed) { format!("{name} (unreviewed)") } else { name.to_string() }
}
