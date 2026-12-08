// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The native library provider: a kernel crate built as a `cdylib` that
//! exports `weave_node.h` (weave-node 1.1).
//!
//! The library is loaded from a versioned copy ([`versioned_copy`]) and
//! never unloaded: its thread pool and thread-locals may outlive any one
//! call, and unloading code they still run crashes the process. A reload
//! loads the new build's copy beside the old one; the old stays mapped
//! until the process ends (a few megabytes per reload, for development).
//! Only C types cross, so a library built by another compiler version
//! binds; arrays cross through the Arrow C Data Interface without a copy.
//! Not sandboxed: only signed-off code is loaded this way.

use std::ffi::{c_char, c_void, CStr};
use std::path::{Path, PathBuf};

use serde_json::Value as Json;
use weave_core::declaration::Declaration;
use weave_node::abi::{self, Packed, WeaveBytes, WeaveHost, WeaveHost13, WeaveNamed, WeaveResult, WeaveValue};
use weave_node::{Host, UiEffect, Value};

use crate::backend::{read_declarations, versioned_copy, Backend, HookOutcome};

type RevisionFn = unsafe extern "C" fn() -> *const c_char;
type DeclarationsFn = unsafe extern "C" fn(*mut WeaveResult);
type ComputeFn = unsafe extern "C" fn(
    WeaveBytes,
    *mut WeaveNamed,
    usize,
    WeaveBytes,
    *const WeaveBytes,
    *const WeaveHost,
    *mut WeaveResult,
);
type MigrateFn = unsafe extern "C" fn(WeaveBytes, u32, WeaveBytes, *mut WeaveResult);
type ThreadsFn = unsafe extern "C" fn(u32);
type ReleaseFn = unsafe extern "C" fn(*mut WeaveResult);

type Compute13Fn = unsafe extern "C" fn(
    u64,
    WeaveBytes,
    *mut WeaveNamed,
    usize,
    WeaveBytes,
    *const WeaveBytes,
    *const WeaveHost13,
    *mut WeaveResult,
);
type FactsFn = unsafe extern "C" fn(
    WeaveBytes,
    *mut WeaveNamed,
    usize,
    *const WeaveBytes,
    *mut WeaveResult,
);
type StructureFn = unsafe extern "C" fn(
    WeaveBytes,
    WeaveBytes,
    *const WeaveBytes,
    *mut WeaveResult,
);
type OnActionFn = unsafe extern "C" fn(
    WeaveBytes,
    u64,
    WeaveBytes,
    WeaveBytes,
    *mut WeaveNamed,
    usize,
    *const WeaveBytes,
    *mut WeaveResult,
);
type OnFinishedFn = unsafe extern "C" fn(
    WeaveBytes,
    u64,
    WeaveBytes,
    *mut WeaveNamed,
    usize,
    *const WeaveBytes,
    *mut WeaveResult,
);
type ReleaseInstanceFn = unsafe extern "C" fn(u64);

/// The six functions of `weave_node.h` (1.1).
#[derive(Clone, Copy)]
struct Calls {
    declarations: DeclarationsFn,
    compute: ComputeFn,
    migrate: MigrateFn,
    release: ReleaseFn,
}

/// The six additive functions of `weave_node.h` (1.3).
#[derive(Clone, Copy)]
struct Calls13 {
    compute_13: Compute13Fn,
    facts: FactsFn,
    structure: StructureFn,
    on_action: OnActionFn,
    on_finished: OnFinishedFn,
    release_instance: ReleaseInstanceFn,
}

pub struct LibraryBackend {
    source: PathBuf,
    loaded: PathBuf,
    revision: String,
    calls: Calls,
    calls13: Option<Calls13>,
    declarations: Vec<Declaration>,
    resident: Vec<String>,
    threads: usize,
}

/// A result the library filled, released through the library when dropped.
struct Filled {
    result: WeaveResult,
    release: ReleaseFn,
}

impl Drop for Filled {
    fn drop(&mut self) {
        unsafe { (self.release)(&mut self.result) }
    }
}

impl Filled {
    fn text(&self) -> Result<String, String> {
        unsafe { self.result.text.text() }
    }
    fn into_result(self) -> Result<String, String> {
        let text = self.text()?;
        if self.result.ok == 1 {
            Ok(text)
        } else {
            Err(text)
        }
    }
}

impl LibraryBackend {
    /// Load the library at *path* (a copy of it) for contract *revision*,
    /// with a thread allowance of *threads*.
    pub fn open(path: &Path, revision: &str, threads: usize) -> Result<LibraryBackend, String> {
        let wanted_ref: weave_contracts::ContractRef =
            revision.parse().map_err(|e: weave_contracts::Refused| e.message)?;
        let loaded = versioned_copy(path)?;
        let lib = unsafe { libloading::Library::new(&loaded) }.map_err(|e| format!("{}: {e}", path.display()))?;
        // Never unloaded (see the module's notes).
        let lib: &'static libloading::Library = Box::leak(Box::new(lib));
        unsafe fn sym<T: Copy>(lib: &'static libloading::Library, name: &str) -> Result<T, String> {
            let s: libloading::Symbol<T> =
                lib.get(name.as_bytes()).map_err(|_| format!("it does not export {name}, which weave_node.h declares"))?;
            Ok(*s)
        }
        let (rev_fn, calls, threads_fn) = unsafe {
            let rev_fn: RevisionFn = sym(lib, "weave_node_revision")?;
            let calls = Calls {
                declarations: sym(lib, "weave_node_declarations")?,
                compute: sym(lib, "weave_node_compute")?,
                migrate: sym(lib, "weave_node_migrate")?,
                release: sym(lib, "weave_node_release")?,
            };
            let threads_fn: ThreadsFn = sym(lib, "weave_node_set_threads")?;
            (rev_fn, calls, threads_fn)
        };
        let built = unsafe { CStr::from_ptr(rev_fn()) }.to_string_lossy().to_string();
        let wanted = revision.trim_end_matches("-draft");
        if built != wanted {
            return Err(format!("the library was built against {built}; its manifest entry says {revision}"));
        }
        let calls13 = if wanted_ref.minor >= 3 {
            Some(unsafe {
                Calls13 {
                    compute_13: sym(lib, "weave_node_compute_13")?,
                    facts: sym(lib, "weave_node_facts")?,
                    structure: sym(lib, "weave_node_structure")?,
                    on_action: sym(lib, "weave_node_on_action")?,
                    on_finished: sym(lib, "weave_node_on_finished")?,
                    release_instance: sym(lib, "weave_node_release_instance")?,
                }
            })
        } else {
            None
        };
        unsafe { threads_fn(threads.max(1) as u32) };
        let mut filled = Filled { result: WeaveResult::empty(), release: calls.release };
        unsafe { (calls.declarations)(&mut filled.result) };
        let text = filled.into_result().map_err(|e| format!("weave_node_declarations: {e}"))?;
        let declarations = read_declarations(&text, "native")?;
        let resident = if calls13.is_some() {
            declarations.iter().filter(|d| d.resident).map(|d| d.kind.clone()).collect()
        } else {
            Vec::new()
        };
        Ok(LibraryBackend {
            source: path.to_path_buf(),
            loaded,
            revision: revision.to_string(),
            calls,
            calls13,
            declarations,
            resident,
            threads: threads.max(1),
        })
    }

    /// The copy this backend runs.
    pub fn loaded_path(&self) -> &Path {
        &self.loaded
    }

    fn is_resident(&self, kind: &str) -> bool {
        self.resident.iter().any(|k| k == kind)
    }

    fn compute_with_instance(
        &self,
        instance: u64,
        kind: &str,
        inputs: Vec<(String, Value)>,
        params: serde_json::Map<String, Json>,
        state: Option<String>,
        host: &mut dyn Host,
    ) -> Result<Vec<(String, Value)>, String> {
        let mut packed = Packed::default();
        for (name, value) in &inputs {
            packed.push(name, value)?;
        }
        let params = Json::Object(params).to_string();
        let state_bytes = state.as_ref().map(|s| WeaveBytes::of(s.as_bytes()));
        let mut callbacks = Callbacks { host };
        let base_host = WeaveHost {
            ctx: &mut callbacks as *mut Callbacks as *mut c_void,
            status: Some(cb_status),
            progress: Some(cb_progress),
            cancelled: Some(cb_cancelled),
            set_state: Some(cb_set_state),
        };
        let mut filled = Filled { result: WeaveResult::empty(), release: self.calls.release };
        if let Some(c13) = self.calls13 {
            let whost13 = WeaveHost13 {
                base: base_host,
                display: Some(cb_display),
                progress_labeled: Some(cb_progress_labeled),
                stream: Some(cb_stream),
                pulse: Some(cb_pulse),
            };
            unsafe {
                (c13.compute_13)(
                    instance,
                    WeaveBytes::of(kind.as_bytes()),
                    if packed.items.is_empty() { std::ptr::null_mut() } else { packed.items.as_mut_ptr() },
                    packed.items.len(),
                    WeaveBytes::of(params.as_bytes()),
                    state_bytes.as_ref().map_or(std::ptr::null(), |s| s as *const WeaveBytes),
                    &whost13,
                    &mut filled.result,
                );
            }
        } else {
            unsafe {
                (self.calls.compute)(
                    WeaveBytes::of(kind.as_bytes()),
                    if packed.items.is_empty() { std::ptr::null_mut() } else { packed.items.as_mut_ptr() },
                    packed.items.len(),
                    WeaveBytes::of(params.as_bytes()),
                    state_bytes.as_ref().map_or(std::ptr::null(), |s| s as *const WeaveBytes),
                    &base_host,
                    &mut filled.result,
                );
            }
        }
        // What the library did not move out of the inputs is released here.
        drop(packed);
        if filled.result.ok != 1 {
            return Err(filled.text()?);
        }
        unsafe { abi::take_all(filled.result.outputs, filled.result.count) }
    }
}

struct Callbacks<'a> {
    host: &'a mut dyn Host,
}

unsafe extern "C" fn cb_status(ctx: *mut c_void, text: WeaveBytes) {
    let c = &mut *(ctx as *mut Callbacks);
    if let Ok(t) = text.text() {
        c.host.status(&t);
    }
}

unsafe extern "C" fn cb_progress(ctx: *mut c_void, done: f32) {
    let c = &mut *(ctx as *mut Callbacks);
    c.host.progress(done);
}

unsafe extern "C" fn cb_cancelled(ctx: *mut c_void) -> bool {
    let c = &*(ctx as *const Callbacks);
    c.host.cancelled()
}

unsafe extern "C" fn cb_set_state(ctx: *mut c_void, state: WeaveBytes) {
    let c = &mut *(ctx as *mut Callbacks);
    if let Ok(t) = state.text() {
        c.host.set_state(&t);
    }
}

unsafe extern "C" fn cb_display(ctx: *mut c_void, name: WeaveBytes, value: *mut WeaveValue) {
    let c = &mut *(ctx as *mut Callbacks);
    if let Ok(n) = name.text() {
        if !value.is_null() {
            if let Ok(v) = abi::take(&mut *value) {
                c.host.display(&n, &v);
            }
        }
    }
}

unsafe extern "C" fn cb_progress_labeled(ctx: *mut c_void, done: f32, message: WeaveBytes) {
    let c = &mut *(ctx as *mut Callbacks);
    let msg = message.text().ok();
    c.host.progress_labeled(done, msg.as_deref().filter(|s| !s.is_empty()));
}

unsafe extern "C" fn cb_stream(ctx: *mut c_void, port: WeaveBytes, value: *mut WeaveValue) {
    let c = &mut *(ctx as *mut Callbacks);
    if let Ok(p) = port.text() {
        if !value.is_null() {
            if let Ok(v) = abi::take(&mut *value) {
                c.host.stream(&p, &v);
            }
        }
    }
}

unsafe extern "C" fn cb_pulse(ctx: *mut c_void, port: WeaveBytes) {
    let c = &mut *(ctx as *mut Callbacks);
    if let Ok(p) = port.text() {
        c.host.pulse(&p);
    }
}

fn decode_hook_outcome(filled: Filled) -> Result<HookOutcome, String> {
    let text = filled.text()?;
    if filled.result.ok != 1 {
        return Err(text);
    }
    let raw_arrays = unsafe { abi::take_all(filled.result.outputs, filled.result.count) }?;
    drop(filled);
    let mut arrays: Vec<Option<Value>> = raw_arrays.into_iter().map(|(_, v)| Some(v)).collect();
    let parsed: Json = serde_json::from_str(&text).map_err(|e| format!("hook outcome JSON: {e}"))?;
    let state = parsed.get("state").and_then(Json::as_str).map(str::to_string);
    let take_val = |eff: &Json, arrays: &mut Vec<Option<Value>>| -> Result<Value, String> {
        if let Some(idx) = eff.get("array_output").and_then(Json::as_u64) {
            arrays
                .get_mut(idx as usize)
                .and_then(Option::take)
                .ok_or_else(|| format!("missing hook array_output[{idx}]"))
        } else {
            Ok(Value::from_json(eff.get("value").cloned().unwrap_or(Json::Null)))
        }
    };
    let mut effects = Vec::new();
    if let Some(items) = parsed.get("effects").and_then(Json::as_array) {
        for eff in items {
            let kind = eff.get("kind").and_then(Json::as_str).unwrap_or("");
            let mapped = match kind {
                "execute" => UiEffect::Execute,
                "display" => UiEffect::Display(
                    eff["name"].as_str().unwrap_or("").to_string(),
                    take_val(eff, &mut arrays)?,
                ),
                "set" => UiEffect::Set(
                    eff["name"].as_str().unwrap_or("").to_string(),
                    take_val(eff, &mut arrays)?,
                ),
                "enabled" => UiEffect::Enabled(
                    eff["name"].as_str().unwrap_or("").to_string(),
                    eff["enabled"].as_bool().unwrap_or(false),
                ),
                "label" => UiEffect::Label(
                    eff["name"].as_str().unwrap_or("").to_string(),
                    eff["text"].as_str().unwrap_or("").to_string(),
                ),
                "busy" => UiEffect::Busy(eff["busy"].as_bool().unwrap_or(false)),
                "pulse" => UiEffect::Pulse(
                    eff["port"].as_str().unwrap_or("").to_string(),
                    take_val(eff, &mut arrays)?,
                ),
                other => return Err(format!("unknown hook effect kind {other:?}")),
            };
            effects.push(mapped);
        }
    }
    Ok(HookOutcome { effects, state })
}

impl Backend for LibraryBackend {
    fn describe(&self) -> String {
        format!("library {} ({})", self.source.display(), self.revision)
    }

    fn revision(&self) -> &str {
        &self.revision
    }

    fn declarations(&self) -> &[Declaration] {
        &self.declarations
    }

    fn compute(
        &self,
        kind: &str,
        inputs: Vec<(String, Value)>,
        params: serde_json::Map<String, Json>,
        state: Option<String>,
        host: &mut dyn Host,
    ) -> Result<Vec<(String, Value)>, String> {
        self.compute_with_instance(0, kind, inputs, params, state, host)
    }

    fn compute_for(
        &self,
        instance: u64,
        kind: &str,
        inputs: Vec<(String, Value)>,
        params: serde_json::Map<String, Json>,
        state: Option<String>,
        host: &mut dyn Host,
    ) -> Result<Vec<(String, Value)>, String> {
        if self.calls13.is_some() && self.is_resident(kind) && instance != 0 {
            self.compute_with_instance(instance, kind, inputs, params, state, host)
        } else {
            self.compute_with_instance(0, kind, inputs, params, state, host)
        }
    }

    fn release(&self, instance: u64) {
        if let Some(c13) = self.calls13 {
            if instance != 0 {
                unsafe { (c13.release_instance)(instance) };
            }
        }
    }

    fn supports_hooks(&self) -> bool {
        self.calls13.is_some()
    }

    fn facts(
        &self,
        kind: &str,
        values: Vec<(String, Value)>,
        state: Option<String>,
    ) -> Result<Json, String> {
        let Some(c13) = self.calls13 else {
            return Err(format!("{kind} ({}) does not support facts", self.revision));
        };
        let mut packed = Packed::default();
        for (name, value) in &values {
            packed.push(name, value)?;
        }
        let state_bytes = state.as_ref().map(|s| WeaveBytes::of(s.as_bytes()));
        let mut filled = Filled { result: WeaveResult::empty(), release: self.calls.release };
        unsafe {
            (c13.facts)(
                WeaveBytes::of(kind.as_bytes()),
                if packed.items.is_empty() { std::ptr::null_mut() } else { packed.items.as_mut_ptr() },
                packed.items.len(),
                state_bytes.as_ref().map_or(std::ptr::null(), |s| s as *const WeaveBytes),
                &mut filled.result,
            );
        }
        drop(packed);
        let text = filled.into_result()?;
        serde_json::from_str(&text).map_err(|e| format!("facts JSON: {e}"))
    }

    fn structure(
        &self,
        kind: &str,
        facts: &Json,
        state: Option<String>,
    ) -> Result<Json, String> {
        let Some(c13) = self.calls13 else {
            return Err(format!("{kind} ({}) does not support structure", self.revision));
        };
        let facts_str = facts.to_string();
        let state_bytes = state.as_ref().map(|s| WeaveBytes::of(s.as_bytes()));
        let mut filled = Filled { result: WeaveResult::empty(), release: self.calls.release };
        unsafe {
            (c13.structure)(
                WeaveBytes::of(kind.as_bytes()),
                WeaveBytes::of(facts_str.as_bytes()),
                state_bytes.as_ref().map_or(std::ptr::null(), |s| s as *const WeaveBytes),
                &mut filled.result,
            );
        }
        let text = filled.into_result()?;
        serde_json::from_str(&text).map_err(|e| format!("structure JSON: {e}"))
    }

    fn on_action(
        &self,
        kind: &str,
        instance: Option<u64>,
        action: &str,
        params: serde_json::Map<String, Json>,
        cached: Vec<(String, Value)>,
        state: Option<String>,
    ) -> Result<HookOutcome, String> {
        let Some(c13) = self.calls13 else {
            return Err(format!("{kind} ({}) does not support on_action", self.revision));
        };
        let mut packed = Packed::default();
        for (name, value) in &cached {
            packed.push(name, value)?;
        }
        let params_str = Json::Object(params).to_string();
        let state_bytes = state.as_ref().map(|s| WeaveBytes::of(s.as_bytes()));
        let mut filled = Filled { result: WeaveResult::empty(), release: self.calls.release };
        unsafe {
            (c13.on_action)(
                WeaveBytes::of(kind.as_bytes()),
                instance.unwrap_or(0),
                WeaveBytes::of(action.as_bytes()),
                WeaveBytes::of(params_str.as_bytes()),
                if packed.items.is_empty() { std::ptr::null_mut() } else { packed.items.as_mut_ptr() },
                packed.items.len(),
                state_bytes.as_ref().map_or(std::ptr::null(), |s| s as *const WeaveBytes),
                &mut filled.result,
            );
        }
        drop(packed);
        decode_hook_outcome(filled)
    }

    fn on_finished(
        &self,
        kind: &str,
        instance: Option<u64>,
        params: serde_json::Map<String, Json>,
        cached: Vec<(String, Value)>,
        state: Option<String>,
    ) -> Result<HookOutcome, String> {
        let Some(c13) = self.calls13 else {
            return Err(format!("{kind} ({}) does not support on_finished", self.revision));
        };
        let mut packed = Packed::default();
        for (name, value) in &cached {
            packed.push(name, value)?;
        }
        let params_str = Json::Object(params).to_string();
        let state_bytes = state.as_ref().map(|s| WeaveBytes::of(s.as_bytes()));
        let mut filled = Filled { result: WeaveResult::empty(), release: self.calls.release };
        unsafe {
            (c13.on_finished)(
                WeaveBytes::of(kind.as_bytes()),
                instance.unwrap_or(0),
                WeaveBytes::of(params_str.as_bytes()),
                if packed.items.is_empty() { std::ptr::null_mut() } else { packed.items.as_mut_ptr() },
                packed.items.len(),
                state_bytes.as_ref().map_or(std::ptr::null(), |s| s as *const WeaveBytes),
                &mut filled.result,
            );
        }
        drop(packed);
        decode_hook_outcome(filled)
    }

    fn migrate(&self, kind: &str, from: u32, state: &str) -> Result<String, String> {
        let mut filled = Filled { result: WeaveResult::empty(), release: self.calls.release };
        unsafe {
            (self.calls.migrate)(WeaveBytes::of(kind.as_bytes()), from, WeaveBytes::of(state.as_bytes()), &mut filled.result)
        };
        filled.into_result()
    }

    fn threads(&self) -> usize {
        self.threads
    }
}
