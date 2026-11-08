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
use weave_node::abi::{self, Packed, WeaveBytes, WeaveHost, WeaveNamed, WeaveResult};
use weave_node::{Host, Value};

use crate::backend::{read_declarations, versioned_copy, Backend};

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

/// The six functions of `weave_node.h`.
#[derive(Clone, Copy)]
struct Calls {
    declarations: DeclarationsFn,
    compute: ComputeFn,
    migrate: MigrateFn,
    release: ReleaseFn,
}

pub struct LibraryBackend {
    source: PathBuf,
    loaded: PathBuf,
    revision: String,
    calls: Calls,
    declarations: Vec<Declaration>,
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
        unsafe { threads_fn(threads.max(1) as u32) };
        let mut filled = Filled { result: WeaveResult::empty(), release: calls.release };
        unsafe { (calls.declarations)(&mut filled.result) };
        let text = filled.into_result().map_err(|e| format!("weave_node_declarations: {e}"))?;
        let declarations = read_declarations(&text, "native")?;
        Ok(LibraryBackend {
            source: path.to_path_buf(),
            loaded,
            revision: revision.to_string(),
            calls,
            declarations,
            threads: threads.max(1),
        })
    }

    /// The copy this backend runs.
    pub fn loaded_path(&self) -> &Path {
        &self.loaded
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
        let mut packed = Packed::default();
        for (name, value) in &inputs {
            packed.push(name, value)?;
        }
        let params = Json::Object(params).to_string();
        let state_bytes = state.as_ref().map(|s| WeaveBytes::of(s.as_bytes()));
        let mut callbacks = Callbacks { host };
        let whost = WeaveHost {
            ctx: &mut callbacks as *mut Callbacks as *mut c_void,
            status: Some(cb_status),
            progress: Some(cb_progress),
            cancelled: Some(cb_cancelled),
            set_state: Some(cb_set_state),
        };
        let mut filled = Filled { result: WeaveResult::empty(), release: self.calls.release };
        unsafe {
            (self.calls.compute)(
                WeaveBytes::of(kind.as_bytes()),
                if packed.items.is_empty() { std::ptr::null_mut() } else { packed.items.as_mut_ptr() },
                packed.items.len(),
                WeaveBytes::of(params.as_bytes()),
                state_bytes.as_ref().map_or(std::ptr::null(), |s| s as *const WeaveBytes),
                &whost,
                &mut filled.result,
            );
        }
        // What the library did not move out of the inputs is released here.
        drop(packed);
        if filled.result.ok != 1 {
            return Err(filled.text()?);
        }
        unsafe { abi::take_all(filled.result.outputs, filled.result.count) }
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
