// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Custom dock panels (`DockExtension`) and graceful unknown-dock fallback
//! shells.

use std::rc::Rc;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{AnyElement, App, Hsla, SharedString, Window, div, prelude::*, px};
use serde_json::Value as J;
use weave_view::ViewError;

use crate::ExtensionHost;

/// Which dock edge hosts a [`DockExtension`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockSide {
    Left,
    Right,
    Bottom,
}

/// Context passed to [`DockExtension::build`].
pub struct DockCtx {
    pub id: String,
    host: Rc<dyn ExtensionHost>,
}

impl DockCtx {
    pub fn new(id: impl Into<String>, host: Rc<dyn ExtensionHost>) -> Self {
        Self { id: id.into(), host }
    }

    pub fn host(&self) -> Rc<dyn ExtensionHost> {
        Rc::clone(&self.host)
    }

    pub fn set_param(&self, uid: &str, name: &str, value: J, cx: &mut App) {
        self.host.set_param(uid, name, value, cx);
    }

    pub fn press(&self, uid: &str, name: &str, cx: &mut App) {
        self.host.press_action(uid, name, cx);
    }

    pub fn call(&self, method: &str, params: J, cx: &mut App) -> Result<J, ViewError> {
        self.host.call_control(method, params, cx)
    }

    pub fn set_status(&self, message: Option<String>, cx: &mut App) {
        self.host.set_status(message, cx);
    }
}

/// Custom panel hosted in `weave-gpui`'s Lace dock and listed in `Layouts ▸ Dock Panels`.
pub trait DockExtension: Send + Sync + 'static {
    fn id(&self) -> &str;
    fn title(&self) -> &str;

    fn placement(&self) -> DockSide {
        DockSide::Right
    }

    fn default_open(&self) -> bool {
        false
    }

    fn closable(&self) -> bool {
        true
    }

    /// The icon on its tab and its menu row: the name of one of Weave's node
    /// icons. Without one the tab shows its plugin's, if that has one.
    fn icon(&self) -> Option<&'static str> {
        None
    }

    /// Where it stands among the extension panels: lower is further left.
    /// Panels with the same rank are in the order of their ids.
    fn rank(&self) -> u32 {
        u32::MAX
    }

    fn build(&self, ctx: &DockCtx, window: &mut Window, cx: &mut App) -> AnyElement;
}

/// Graceful fallback shell when a dock extension id is missing or unregistered.
pub fn render_unknown_dock_fallback(id: &str, muted_color: Hsla, tooltip_id: &str) -> AnyElement {
    let selector = format!("{tooltip_id}:dock-opaque");
    let label = format!("(unregistered dock: {id})");
    let tip = SharedString::from(format!("Dock extension `{id}` is not registered."));
    let elem_id = SharedString::from(selector.clone());
    div()
        .id(elem_id)
        .debug_selector(move || selector)
        .p(px(8.0))
        .text_color(muted_color)
        .child(SharedString::from(label))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .into_any_element()
}
