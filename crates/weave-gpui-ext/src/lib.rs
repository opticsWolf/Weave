// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! GPUI extension points (`M3b`) for Weave:
//!
//! * [`ControlRenderer`] — custom form controls (`x-<vendor>.<kind>`) and
//!   [`OpaqueFallback`] / [`render_opaque_fallback`] for unregistered controls;
//! * [`BodyRenderer`] — custom node body painters (`BelowForm` or `Full`) and
//!   [`render_unknown_body_fallback`] for unregistered body kinds;
//! * [`DockExtension`] — custom dock panels (`Left`, `Right`, `Bottom`) and
//!   [`render_unknown_dock_fallback`] for unregistered dock ids;
//! * [`ExtensionRegistry`] — deterministic registry and fallback resolver;
//! * [`ExtensionHost`] — host callback sink decoupled from `WeaveWindow`.

pub mod body;
pub mod control;
pub mod dock;
pub mod registry;

pub use body::{render_unknown_body_fallback, BodyCtx, BodyPlace, BodyPlacement, BodyRenderer};
pub use control::{render_opaque_fallback, ControlRenderer, FieldCtx, OpaqueFallback};
pub use dock::{render_unknown_dock_fallback, DockCtx, DockExtension, DockSide};
pub use registry::ExtensionRegistry;

use gpui_kit::App;
use serde_json::Value as J;
use weave_view::ViewError;

/// Host sink passed to extension renderers so edits, actions, and custom RPC
/// calls route through the shell's control client without coupling
/// `weave-gpui-ext` to `WeaveWindow`.
pub trait ExtensionHost: 'static {
    fn set_param(&self, uid: &str, name: &str, value: J, cx: &mut App);
    fn press_action(&self, uid: &str, name: &str, cx: &mut App);
    fn call_control(&self, method: &str, params: J, cx: &mut App) -> Result<J, ViewError>;
    fn set_status(&self, message: Option<String>, cx: &mut App);
}

/// No-op [`ExtensionHost`] for standalone tests and previews.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopHost;

impl ExtensionHost for NoopHost {
    fn set_param(&self, _uid: &str, _name: &str, _value: J, _cx: &mut App) {}

    fn press_action(&self, _uid: &str, _name: &str, _cx: &mut App) {}

    fn call_control(&self, _method: &str, _params: J, _cx: &mut App) -> Result<J, ViewError> {
        Ok(J::Null)
    }

    fn set_status(&self, _message: Option<String>, _cx: &mut App) {}
}
