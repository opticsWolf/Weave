// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! What every provider of this crate is to the host: a [`Backend`].

use std::path::{Path, PathBuf};

use serde_json::Value as Json;
use sha2::{Digest, Sha256};
use weave_core::declaration::Declaration;
use weave_core::node::LiveHandle;
use weave_protocol::{HookKind, Host, UiEffect, Value};

/// Effects and optional state delta returned by a 1.3 `on_action` or `on_finished` hook.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HookOutcome {
    pub effects: Vec<UiEffect>,
    pub state: Option<String>,
}

pub struct LiveCompute<'a> {
    pub instance: u64,
    pub kind: &'a str,
    pub inputs: Vec<(String, Value)>,
    pub params: serde_json::Map<String, Json>,
    pub state: Option<String>,
    pub live: Option<LiveHandle>,
}

pub enum ComputeReply {
    Outputs(Vec<(String, Value)>),
    Detached,
}

/// One loaded artefact (a component, a library, an executable): its
/// declarations, and the calls the contract has.
pub trait Backend: Send + Sync {
    fn service_endpoint(&self) -> Option<crate::process::ServiceEndpoint> {
        None
    }

    /// End a set's service even when open nodes retain its backend.
    fn stop_service(&self) {}

    /// Pause a service while staging its replacement, or resume on rollback.
    fn pause_service(&self, _pause: bool) {}

    /// `"library libdemo_kernels-3.so"`: for messages.
    fn describe(&self) -> String;
    /// The contract revision it was bound under (`"weave-node 1.1"`).
    fn revision(&self) -> &str;
    /// Every kind it provides.
    fn declarations(&self) -> &[Declaration];
    /// One evaluation of *kind*.
    fn compute(
        &self,
        kind: &str,
        inputs: Vec<(String, Value)>,
        params: serde_json::Map<String, Json>,
        state: Option<String>,
        host: &mut dyn Host,
    ) -> Result<Vec<(String, Value)>, String>;
    /// One evaluation of *kind* for node *instance* (a number the node's
    /// kernel keeps for its lifetime). A backend that keeps live instances
    /// (a resident kind in a Python worker, weave-node 1.2-draft) runs it
    /// on that node's own instance; every other one runs [`compute`].
    ///
    /// [`compute`]: Backend::compute
    fn compute_for(
        &self,
        instance: u64,
        kind: &str,
        inputs: Vec<(String, Value)>,
        params: serde_json::Map<String, Json>,
        state: Option<String>,
        host: &mut dyn Host,
    ) -> Result<Vec<(String, Value)>, String> {
        let _ = instance;
        self.compute(kind, inputs, params, state, host)
    }
    fn compute_live(&self, call: LiveCompute<'_>, host: &mut dyn Host) -> Result<ComputeReply, String> {
        self.compute_for(call.instance, call.kind, call.inputs, call.params, call.state, host)
            .map(ComputeReply::Outputs)
    }

    fn cancel_detached(&self, _instance: u64) {}

    /// Node *instance* is gone: drop whatever live instance is kept for it.
    fn release(&self, instance: u64) {
        let _ = instance;
    }
    /// Whether calls carry the node's document uid as the parameter
    /// [`UID_PARAM`](crate::kernel::UID_PARAM). True for a resident service: its panels and events
    /// name nodes by document uid, so it has to know which node is calling.
    fn wants_uid(&self) -> bool {
        false
    }
    /// Whether this backend supports `weave-node` 1.3+ / 2.0 interactive and dynamic hooks.
    fn supports_hooks(&self) -> bool {
        false
    }
    /// Reduce dynamic `structure_keys` values to JSON facts (1.3).
    fn facts(
        &self,
        kind: &str,
        _values: Vec<(String, Value)>,
        _state: Option<String>,
    ) -> Result<Json, String> {
        Err(format!("{kind} ({}) does not support facts", self.revision()))
    }
    /// Compute variable `Structure` JSON (`{"inputs", "outputs", "controls"}`) from *facts* (1.3).
    fn structure(&self, kind: &str, _facts: &Json, _state: Option<String>) -> Result<Json, String> {
        Err(format!("{kind} ({}) does not support structure", self.revision()))
    }
    /// Invoke *hook* -- an `Action` press or `on_finished` -- on *kind* (1.3).
    fn on_hook(
        &self,
        kind: &str,
        _instance: Option<u64>,
        hook: HookKind<'_>,
        _params: serde_json::Map<String, Json>,
        _cached: Vec<(String, Value)>,
        _state: Option<String>,
    ) -> Result<HookOutcome, String> {
        Err(format!("{kind} ({}) does not support {}", self.revision(), hook.op()))
    }
    /// Bring *state* of *kind* from state api *from*.
    fn migrate(&self, kind: &str, from: u32, state: &str) -> Result<String, String>;
    /// The threads one evaluation uses: its allowance, reserved from the
    /// budget while it runs (1 for WASM: one core per instance).
    fn threads(&self) -> usize;
}

/// Declarations as a kernel's `declarations` call gives them: a JSON list
/// of `weave-declaration-2` objects. The provider and language are set
/// here, and the state signature computed where the guest left it empty.
pub fn read_declarations(text: &str, provider: &str) -> Result<Vec<Declaration>, String> {
    let mut decls = weave_lint::parse_declarations(text)?;
    for d in &mut decls {
        d.provider = provider.to_string();
        if d.language.is_empty() {
            d.language = "rust".into();
        }
        if d.format.is_empty() {
            d.format = weave_core::declaration::FORMAT.into();
        }
        if d.state.signature.is_empty() {
            d.state.signature = d.signature();
        }
    }
    Ok(decls)
}

/// The SHA-256 of a file, hex.
pub fn file_digest(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect())
}

/// Where versioned copies of loaded artefacts go: one folder per process.
///
/// The first call in a process sweeps the folders of processes that have
/// ended (a folder cannot go with its own process: a loaded library is
/// locked on Windows), so the cache holds what live processes loaded.
pub fn cache_dir() -> PathBuf {
    static SWEPT: std::sync::Once = std::sync::Once::new();
    let root = std::env::temp_dir().join("weave-plugin-cache");
    SWEPT.call_once(|| sweep_cache(&root));
    let dir = root.join(std::process::id().to_string());
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Remove the folders under *root* whose process is gone.
fn sweep_cache(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    let own = std::process::id();
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        if pid != own && !process_alive(pid, &entry.path()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(target_os = "linux")]
fn process_alive(pid: u32, _dir: &Path) -> bool {
    Path::new("/proc").join(pid.to_string()).exists()
}

/// A process that cannot be asked (another user's) counts as alive.
#[cfg(windows)]
fn process_alive(pid: u32, _dir: &Path) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    // SAFETY: plain calls; the handle is closed before returning.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return GetLastError() != ERROR_INVALID_PARAMETER;
        }
        let ended = WaitForSingleObject(handle, 0) == WAIT_OBJECT_0;
        CloseHandle(handle);
        !ended
    }
}

/// Without a process table to ask: a folder untouched for a week is stale.
#[cfg(not(any(target_os = "linux", windows)))]
fn process_alive(_pid: u32, dir: &Path) -> bool {
    let week = std::time::Duration::from_secs(7 * 24 * 3600);
    std::fs::metadata(dir)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_none_or(|age| age < week)
}

/// Copy *path* to a new, versioned name in [`cache_dir`] and return it.
///
/// Every build gets its own file: Windows locks a loaded library and macOS
/// caches libraries by path, so a reload must never load from the name a
/// running build was loaded from, and a rebuild must never write over a
/// loaded file.
pub fn versioned_copy(path: &Path) -> Result<PathBuf, String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let digest = file_digest(path)?;
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("artefact");
    let ext = path.extension().and_then(|s| s.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
    let n = N.fetch_add(1, Ordering::Relaxed);
    let target = cache_dir().join(format!("{stem}-{n}-{}{ext}", &digest[..12]));
    copy_file(path, &target)?;
    Ok(target)
}

/// Copy the executable at *path* into a new folder of [`cache_dir`], with
/// the shared libraries beside it, and return the copy.
///
/// A program finds its libraries next to itself. Without them the system's
/// search goes on, and may find another version of the same name: Windows
/// has an old `onnxruntime.dll` of its own in `System32`.
pub fn versioned_program(path: &Path) -> Result<PathBuf, String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let digest = file_digest(path)?;
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("artefact");
    let name = path.file_name().ok_or_else(|| format!("{}: no file name", path.display()))?;
    let n = N.fetch_add(1, Ordering::Relaxed);
    let folder = cache_dir().join(format!("{stem}-{n}-{}", &digest[..12]));
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let beside = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let entries = std::fs::read_dir(beside).map_err(|e| format!("{}: {e}", beside.display()))?;
    for entry in entries.flatten() {
        let library = entry.file_name().to_str().is_some_and(is_shared_library);
        if library && entry.path().is_file() {
            copy_file(&entry.path(), &folder.join(entry.file_name()))?;
        }
    }
    let target = folder.join(name);
    copy_file(path, &target)?;
    Ok(target)
}

fn copy_file(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::copy(from, to).map(|_| ()).map_err(|e| format!("{} -> {}: {e}", from.display(), to.display()))
}

/// `x.dll`, `libx.dylib`, `libx.so` and `libx.so.1.28.0`.
fn is_shared_library(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let versioned = name.split_once(".so.").is_some_and(|(_, version)| {
        !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    });
    versioned || [".dll", ".dylib", ".so"].iter().any(|end| name.ends_with(end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cache_sweep_keeps_live_processes_folders_only() {
        let root = std::env::temp_dir().join(format!("weave-cache-sweep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let own = root.join(std::process::id().to_string());
        // A pid above any the kernel hands out (pid_max is at most 2^22).
        let gone = root.join("4194304999");
        let other = root.join("not-a-pid");
        for d in [&own, &gone, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        sweep_cache(&root);
        assert!(own.is_dir(), "this process's folder stays");
        assert!(other.is_dir(), "only pid folders are swept");
        #[cfg(any(target_os = "linux", windows))]
        assert!(!gone.exists(), "an ended process's folder goes");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_programs_copy_has_the_libraries_that_were_beside_it() {
        let set = std::env::temp_dir().join(format!("weave-program-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&set);
        std::fs::create_dir_all(set.join("lib.dll")).unwrap();
        let program = set.join("tool.exe");
        for name in ["tool.exe", "onnxruntime.dll", "libonnxruntime.so.1.28.0", "libz.dylib"] {
            std::fs::write(set.join(name), name).unwrap();
        }
        for name in ["other.exe", "notes.txt", "tool.so.txt"] {
            std::fs::write(set.join(name), name).unwrap();
        }

        let (first, second) = (versioned_program(&program).unwrap(), versioned_program(&program).unwrap());
        assert_ne!(first, second, "every load gets its own copy");
        assert_eq!(first.file_name(), program.file_name());
        let mut names: Vec<String> = std::fs::read_dir(first.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["libonnxruntime.so.1.28.0", "libz.dylib", "onnxruntime.dll", "tool.exe"]);
        let library = first.with_file_name("onnxruntime.dll");
        assert_eq!(std::fs::read_to_string(library).unwrap(), "onnxruntime.dll");
        for copy in [first, second] {
            let _ = std::fs::remove_dir_all(copy.parent().unwrap());
        }
        let _ = std::fs::remove_dir_all(&set);
    }
}
