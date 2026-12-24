// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The hover text a declaration's `description` gives a control, a port or
//! a node's title.

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    InteractiveElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div, px,
};

/// The widest a hint is drawn; longer text wraps.
pub const HINT_WIDTH: f32 = 320.0;

pub(crate) trait Hinted: StatefulInteractiveElement + Sized {
    /// Shows *text* on hover; nothing for blank text.
    fn hint(self, text: impl Into<SharedString>) -> Self {
        let text: SharedString = text.into();
        if text.trim().is_empty() {
            return self;
        }
        self.tooltip(move |window, cx| {
            let text = text.clone();
            Tooltip::element(move |_, _| {
                let shown = text.clone();
                div().debug_selector(move || format!("hint:{shown}")).child(text.clone())
            })
            .max_w(px(HINT_WIDTH))
            .build(window, cx)
        })
    }
}

impl<E: StatefulInteractiveElement> Hinted for E {}
