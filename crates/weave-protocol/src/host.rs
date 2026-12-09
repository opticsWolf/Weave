// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! What a kernel says back to its host: the callbacks of one compute
//! ([`Host`]) and the effects returned by the 1.3 hooks ([`UiEffect`]).
//!
//! Both sides name these types: a guest SDK implements [`Host`] over the
//! host it was given, and the host adapts its own session onto the same
//! trait, so a kernel's call cannot be wired differently in a WASM
//! component, a native library and a child process.

use crate::Value;

/// The host, as a kernel sees it while it computes.
pub trait Host {
    /// The node's status line.
    fn status(&mut self, _text: &str) {}
    /// Progress, 0.0 to 1.0.
    fn progress(&mut self, _done: f32) {}
    /// Whether this evaluation was cancelled.
    fn cancelled(&self) -> bool {
        false
    }
    /// Replace the state the node saves.
    fn set_state(&mut self, _state: &str) {}
    /// Named, typed display readout (1.3).
    fn display(&mut self, _name: &str, _value: &Value) {}
    /// Progress with an optional status message (1.3).
    fn progress_labeled(&mut self, done: f32, _message: Option<&str>) {
        self.progress(done);
    }
    /// Emit a live stream chunk on *port* mid-compute (1.3).
    fn stream(&mut self, _port: &str, _value: &Value) {}
    /// Fire an executive pulse on *port* (1.3).
    fn pulse(&mut self, _port: &str) {}
}

/// A UI effect returned from `on_action` or `on_finished` hooks (1.3).
#[derive(Clone, Debug, PartialEq)]
pub enum UiEffect {
    Execute,
    Display(String, Value),
    Set(String, Value),
    Enabled(String, bool),
    Label(String, String),
    Busy(bool),
    Pulse(String, Value),
}
