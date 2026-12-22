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

pub use body::{BodyCtx, BodyPlace, BodyPlacement, BodyRenderer, render_unknown_body_fallback};
pub use control::{ControlRenderer, FieldCtx, OpaqueFallback, render_opaque_fallback};
pub use dock::{DockCtx, DockExtension, DockSide, render_unknown_dock_fallback};
pub use registry::ExtensionRegistry;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::App;
use serde_json::Value as J;
use weave_view::{AsyncRpc, ViewError};

/// Cooperative cancellation token for an in-flight async control call.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    pub fn flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.0)
    }
}

/// Cancels its [`CancelToken`] on drop (signalling `rpc_cancel` when backed by
/// a plugin service endpoint).
#[derive(Debug)]
pub struct CallGuard {
    token: CancelToken,
    armed: bool,
}

impl CallGuard {
    pub fn new(token: CancelToken) -> Self {
        Self { token, armed: true }
    }

    pub fn token(&self) -> &CancelToken {
        &self.token
    }

    pub fn cancel(&mut self) {
        if self.armed {
            self.token.cancel();
            self.armed = false;
        }
    }

    pub fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Host sink passed to extension renderers so edits, actions, and custom RPC
/// calls route through the shell's control client without coupling
/// `weave-gpui-ext` to `WeaveWindow`.
pub trait ExtensionHost: 'static {
    fn set_param(&self, uid: &str, name: &str, value: J, cx: &mut App);
    fn press_action(&self, uid: &str, name: &str, cx: &mut App);
    fn call_control(&self, method: &str, params: J, cx: &mut App) -> Result<J, ViewError>;
    /// A thread-safe handle to call a plugin RPC namespace (`prefix.*`) off
    /// the UI thread with cooperative cancellation (`rpc_cancel`).
    fn plugin_rpc(&self, _prefix: &str) -> Option<AsyncRpc> {
        None
    }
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
