// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Custom control renderers (`ControlRenderer`) and read-only fallback shells
//! (`OpaqueFallback`) for `x-<vendor>.<kind>` and opaque controls.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{div, prelude::*, px, AnyElement, App, Hsla, SharedString, Window};
use serde_json::Value as J;
use weave_view::{geometry::RowSize, Field, ViewError};

use crate::ExtensionHost;

const SUMMARY_MAX_CHARS: usize = 72;

/// Context passed to [`ControlRenderer::build`].
pub struct FieldCtx {
    pub uid: String,
    pub node_kind: String,
    pub field: Field,
    pub displays: BTreeMap<String, J>,
    pub scope: Option<J>,
    pub default: Option<J>,
    pub place: String,
    pub zoom: f32,
    host: Rc<dyn ExtensionHost>,
}

impl FieldCtx {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        uid: impl Into<String>,
        node_kind: impl Into<String>,
        field: Field,
        displays: BTreeMap<String, J>,
        scope: Option<J>,
        default: Option<J>,
        place: impl Into<String>,
        zoom: f32,
        host: Rc<dyn ExtensionHost>,
    ) -> Self {
        Self {
            uid: uid.into(),
            node_kind: node_kind.into(),
            field,
            displays,
            scope,
            default,
            place: place.into(),
            zoom,
            host,
        }
    }

    pub fn host(&self) -> Rc<dyn ExtensionHost> {
        Rc::clone(&self.host)
    }

    pub fn set_param(&self, name: &str, value: J, cx: &mut App) {
        self.host.set_param(&self.uid, name, value, cx);
    }

    pub fn set_own_param(&self, value: J, cx: &mut App) {
        if let Some(name) = self.field.name.as_deref() {
            self.host.set_param(&self.uid, name, value, cx);
        }
    }

    pub fn press(&self, name: &str, cx: &mut App) {
        self.host.press_action(&self.uid, name, cx);
    }

    pub fn call(&self, method: &str, params: J, cx: &mut App) -> Result<J, ViewError> {
        self.host.call_control(method, params, cx)
    }

    pub fn set_status(&self, message: Option<String>, cx: &mut App) {
        self.host.set_status(message, cx);
    }

    pub fn value(&self) -> &J {
        &self.field.value
    }

    pub fn displays(&self) -> &BTreeMap<String, J> {
        &self.displays
    }

    pub fn scope(&self) -> Option<&J> {
        self.scope.as_ref()
    }

    pub fn default_value(&self) -> Option<&J> {
        self.default.as_ref()
    }

    pub fn schema(&self) -> Option<&J> {
        self.field.schema.as_ref()
    }

    pub fn enabled(&self) -> bool {
        self.field.enabled
    }

    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    pub fn place(&self) -> &str {
        &self.place
    }
}

/// Custom renderer for a declared control kind (typically `x-<vendor>.<kind>`).
pub trait ControlRenderer: Send + Sync + 'static {
    fn kind(&self) -> &str;

    fn row_size(&self, field: &Field) -> RowSize {
        field.row_size()
    }

    /// Preferred logical height of this control in pixels when above zero;
    /// otherwise the row is [`Metrics::row_height`](weave_view::geometry::Metrics::row_height)
    /// of [`ControlRenderer::row_size`], as every other row is.
    fn preferred_height(&self, _field: &Field) -> f64 {
        0.0
    }

    /// Preferred minimum logical width of this control in pixels when above
    /// zero; otherwise the row takes [`Field::widget_width`].
    fn preferred_width(&self, _field: &Field) -> f64 {
        0.0
    }

    fn build(&self, ctx: &FieldCtx, window: &mut Window, cx: &mut App) -> AnyElement;
}

/// Graceful read-only fallback descriptor for an unregistered `x-*` or
/// `Widget::Opaque` control.
#[derive(Clone, Debug, PartialEq)]
pub struct OpaqueFallback {
    kind: String,
    value: J,
    read_only: bool,
}

impl OpaqueFallback {
    pub fn new(kind: impl Into<String>, value: J, read_only: bool) -> Self {
        Self { kind: kind.into(), value, read_only }
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }

    pub fn raw_value(&self) -> &J {
        &self.value
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Compact single-line summary, safe on any UTF-8 scalar or nested JSON.
    pub fn summary(&self) -> String {
        if self.value.is_null() {
            return format!("({})", self.kind);
        }
        let compact = match &self.value {
            J::String(s) => s.clone(),
            other => other.to_string(),
        };
        if compact.chars().count() <= SUMMARY_MAX_CHARS {
            compact
        } else {
            let truncated: String = compact.chars().take(SUMMARY_MAX_CHARS - 1).collect();
            format!("{truncated}\u{2026}")
        }
    }

    /// Pretty-printed JSON payload for hover inspection tooltips.
    pub fn pretty_json(&self) -> String {
        serde_json::to_string_pretty(&self.value).unwrap_or_else(|_| self.value.to_string())
    }

    /// Build a read-only summary row with a full JSON tooltip and `:opaque`
    /// debug selector.
    pub fn build_element(&self, muted_color: Hsla, tooltip_id: &str) -> AnyElement {
        let selector = if tooltip_id.ends_with(":opaque") {
            tooltip_id.to_string()
        } else {
            format!("{tooltip_id}:opaque")
        };
        let label = if self.value.is_null() {
            self.summary()
        } else {
            format!("[{}] {}", self.kind, self.summary())
        };
        let tip = if self.read_only {
            format!("{} (read-only)\n{}", self.kind, self.pretty_json())
        } else {
            format!("{}\n{}", self.kind, self.pretty_json())
        };
        let tip = SharedString::from(tip);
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
            .child(SharedString::from(label))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .into_any_element()
    }
}

/// Convenience helper for rendering an [`OpaqueFallback`] element.
pub fn render_opaque_fallback(
    kind: &str,
    value: &J,
    read_only: bool,
    muted_color: Hsla,
    tooltip_id: &str,
) -> AnyElement {
    OpaqueFallback::new(kind, value.clone(), read_only).build_element(muted_color, tooltip_id)
}
