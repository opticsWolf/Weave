// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Custom node body renderers (`BodyRenderer`) and graceful unknown-body
//! fallback shells.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{AnyElement, App, Hsla, SharedString, Window, div, prelude::*, px};
use serde_json::{Value as J, json};
use weave_view::{NodeView, ViewError};

use crate::ExtensionHost;

/// Where a [`BodyRenderer`] sits relative to a node's generated form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyPlacement {
    BelowForm,
    Full,
}

/// Where a [`BodyRenderer`] is currently being drawn.
#[derive(Clone, Debug, PartialEq)]
pub enum BodyPlace {
    Canvas { zoom: f32 },
    Panel { key: String },
}

/// Context passed to [`BodyRenderer::build`].
pub struct BodyCtx {
    pub node: NodeView,
    pub place: BodyPlace,
    host: Rc<dyn ExtensionHost>,
}

impl BodyCtx {
    pub fn new(node: NodeView, place: BodyPlace, host: Rc<dyn ExtensionHost>) -> Self {
        Self { node, place, host }
    }

    pub fn host(&self) -> Rc<dyn ExtensionHost> {
        Rc::clone(&self.host)
    }

    pub fn set_param(&self, name: &str, value: J, cx: &mut App) {
        self.host.set_param(&self.node.uid, name, value, cx);
    }

    pub fn press(&self, name: &str, cx: &mut App) {
        self.host.press_action(&self.node.uid, name, cx);
    }

    pub fn call(&self, method: &str, params: J, cx: &mut App) -> Result<J, ViewError> {
        self.host.call_control(method, params, cx)
    }

    pub fn set_status(&self, message: Option<String>, cx: &mut App) {
        self.host.set_status(message, cx);
    }

    pub fn displays(&self) -> &BTreeMap<String, J> {
        &self.node.displays
    }

    pub fn streams(&self) -> &[(String, J)] {
        &self.node.streams
    }

    pub fn progress(&self) -> Option<i32> {
        self.node.progress
    }

    pub fn zoom(&self) -> f32 {
        match self.place {
            BodyPlace::Canvas { zoom } => zoom,
            BodyPlace::Panel { .. } => 1.0,
        }
    }
}

/// Custom renderer for a node kind's canvas/panel body.
pub trait BodyRenderer: Send + Sync + 'static {
    fn node_kind(&self) -> &str;

    /// Whether this body has something to draw on *node*. A renderer
    /// registered for a whole set's kinds says no on the ones it is not for,
    /// and those nodes stay as they are.
    fn draws(&self, _node: &NodeView) -> bool {
        true
    }

    fn placement(&self) -> BodyPlacement {
        BodyPlacement::BelowForm
    }

    fn preferred_height(&self, _node: &NodeView) -> f64 {
        0.0
    }

    /// Preferred minimum logical width of this body in pixels when above
    /// zero; otherwise the node keeps the width its form asks for.
    fn preferred_width(&self, _node: &NodeView) -> f64 {
        0.0
    }

    fn build(&self, ctx: &BodyCtx, window: &mut Window, cx: &mut App) -> AnyElement;
}

/// Graceful fallback shell for an unregistered node body kind.
pub fn render_unknown_body_fallback(
    kind: &str,
    node: &NodeView,
    muted_color: Hsla,
    tooltip_id: &str,
) -> AnyElement {
    let selector = format!("{tooltip_id}:body-opaque");
    let summary = match node.progress {
        Some(p) => format!("({kind}) {} — {p}% ({} displays)", node.title, node.displays.len()),
        None => format!("({kind}) {} ({} displays)", node.title, node.displays.len()),
    };
    let details = serde_json::to_string_pretty(&json!({
        "kind": kind,
        "uid": node.uid,
        "state": node.state,
        "progress": node.progress,
        "displays": node.displays,
        "streams": node.streams.len(),
    }))
    .unwrap_or_else(|_| format!("({kind})"));
    let tip = SharedString::from(format!("Unregistered body renderer\n{details}"));
    let id = SharedString::from(selector.clone());
    div()
        .id(id)
        .debug_selector(move || selector)
        .flex()
        .items_center()
        .gap(px(4.0))
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_color(muted_color)
        .child(SharedString::from(summary))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .into_any_element()
}
