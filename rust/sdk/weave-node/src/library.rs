// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The native library binding: what [`crate::export!`] exports with the
//! crate's `library` feature, as `weave_node.h` declares it.
//!
//! Every function catches panics, so nothing unwinds into the host, and
//! hands back a [`WeaveResult`] the host frees with `weave_node_release`.

use std::ffi::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};

use crate::abi::{self, Packed, WeaveBytes, WeaveHost, WeaveNamed, WeaveResult};
use crate::{Ctx, Host, Inputs, Plugin};

/// `weave_node_revision`: NUL-terminated, static.
pub fn revision() -> *const c_char {
    static REV: &[u8] = b"weave-node 1.1\0";
    debug_assert_eq!(&REV[..REV.len() - 1], crate::REVISION.as_bytes());
    REV.as_ptr() as *const c_char
}

unsafe fn fail(out: *mut WeaveResult, message: &str) {
    abi::fill(out, false, Packed::default(), message);
}

fn guard(out: *mut WeaveResult, f: impl FnOnce() -> Result<(Packed, String), String>) {
    let result = catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|e| {
        let what = e
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| e.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic".into());
        Err(format!("panic: {what}"))
    });
    unsafe {
        match result {
            Ok((packed, text)) => abi::fill(out, true, packed, &text),
            Err(message) => fail(out, &message),
        }
    }
}

/// `weave_node_declarations`.
///
/// # Safety
/// `out` must be valid for writes.
pub unsafe fn declarations(plugin: &Plugin, out: *mut WeaveResult) {
    guard(out, || Ok((Packed::default(), plugin.declarations_json())));
}

/// The host's callbacks as a [`Host`].
struct CHost<'a>(&'a WeaveHost);

impl Host for CHost<'_> {
    fn status(&mut self, text: &str) {
        if let Some(f) = self.0.status {
            unsafe { f(self.0.ctx, WeaveBytes::of(text.as_bytes())) }
        }
    }
    fn progress(&mut self, done: f32) {
        if let Some(f) = self.0.progress {
            unsafe { f(self.0.ctx, done) }
        }
    }
    fn cancelled(&self) -> bool {
        self.0.cancelled.map(|f| unsafe { f(self.0.ctx) }).unwrap_or(false)
    }
    fn set_state(&mut self, state: &str) {
        if let Some(f) = self.0.set_state {
            unsafe { f(self.0.ctx, WeaveBytes::of(state.as_bytes())) }
        }
    }
}

/// `weave_node_compute`.
///
/// # Safety
/// As `weave_node.h` says: valid spans, `count` inputs, a valid host and
/// `out`; `state` NULL or valid.
#[allow(clippy::too_many_arguments)]
pub unsafe fn compute(
    plugin: &Plugin,
    kind: WeaveBytes,
    inputs: *mut WeaveNamed,
    count: usize,
    params: WeaveBytes,
    state: *const WeaveBytes,
    host: *const WeaveHost,
    out: *mut WeaveResult,
) {
    guard(out, || {
        let kind = kind.text()?;
        let ports = abi::take_all(inputs, count)?;
        let params = match params.text()?.trim() {
            "" => serde_json::Map::new(),
            text => match serde_json::from_str(text).map_err(|e| format!("parameters: {e}"))? {
                serde_json::Value::Object(m) => m,
                _ => return Err("parameters are a JSON object".into()),
            },
        };
        let state = if state.is_null() { None } else { Some((*state).text()?) };
        let mut no_host = crate::NoHost;
        let mut chost;
        let h: &mut dyn Host = if host.is_null() {
            &mut no_host
        } else {
            chost = CHost(&*host);
            &mut chost
        };
        let mut ctx = Ctx::new(h, state);
        let outputs = plugin.compute(&kind, &Inputs::new(ports, params), &mut ctx)?;
        let mut packed = Packed::default();
        for (name, value) in &outputs.0 {
            packed.push(name, value)?;
        }
        Ok((packed, String::new()))
    });
}

/// `weave_node_migrate`.
///
/// # Safety
/// Valid spans and `out`.
pub unsafe fn migrate(plugin: &Plugin, kind: WeaveBytes, from: u32, state: WeaveBytes, out: *mut WeaveResult) {
    guard(out, || {
        let kind = kind.text()?;
        let state = state.text()?;
        Ok((Packed::default(), plugin.migrate(&kind, from, &state)?))
    });
}
