// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The child-process provider: a kernel crate built as an executable that
//! speaks `process.md` (weave-node 1.1) over a pipe.
//!
//! Crash-isolated: a kernel that crashes takes its process down, not
//! Weave. The compute fails with the exit status and the next one starts a
//! new process. Several evaluations run at once, each in a process of its
//! own (idle processes are kept for the next). Large arrays travel through
//! shared memory (see [`weave_protocol::wire`]). A reload starts the new
//! build's processes from a versioned copy and stops the old ones once
//! their last evaluation ends.
//!
//! **Python workers** (P5). An artefact that is a `.py` file is a Python
//! node file: each process is `python -m weave_node.worker FILE`, run by the
//! interpreter [`set_python`] names (Weave's own, when Python starts the
//! host; else `$WEAVE_PYTHON`, else `python3`). It runs the file where it
//! is, so it can import its neighbours, and a reload starts new processes
//! on the file as it is then -- Python's only safe reload. A worker holds
//! one thread of the budget (the GIL).
//!
//! The module is [`WORKER_MODULE`], unless the interpreter only holds the
//! 0.2 `weave-node-py`, whose worker lives in `weave.sdk.worker`: that is
//! probed once per interpreter and warned about, so an upgrade of Weave
//! does not break the Python plugins already installed (0.3.0 keeps the
//! old name for one minor release).
//!
//! **JavaScript workers.** An artefact that is a `.js`, `.mjs`, `.cjs`,
//! `.ts` or `.mts` file runs as `node FILE` (the Node.js [`nodejs`] names;
//! `.ts` needs Node 23.6 or later, which strips the types). Like a Python
//! file it runs where it is and holds one thread. `weave-dev scaffold ts`
//! writes one, with the protocol in `weave_node.ts`.
//!
//! **Resident kinds** (weave-node 1.2-draft). A process that says hello
//! with 1.2 or later keeps live instances: a kind declared `resident`
//! (a `NodeDef` with `resident = True`) is computed with the node's
//! number (`"instance"`), always on the same process, which builds the
//! instance once and keeps it -- a loaded model, an open file -- for later
//! computes. Each such node has a process of its own; when the node goes
//! ([`Backend::release`]) the process gets `release` and `bye`. A process
//! that dies loses its instances; the node's next compute starts a new
//! one from the saved state. A 1.1 process computes every kind fresh.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value as Json};
use weave_core::declaration::Declaration;
use weave_protocol::wire::{self, Outgoing};
use weave_protocol::{Host, UiEffect, Value};

use crate::backend::{read_declarations, versioned_copy, Backend, HookOutcome};

type Frame = (Json, Vec<u8>);

/// The interpreter (and `PYTHONPATH`) Python workers run with.
static PYTHON: std::sync::RwLock<Option<(PathBuf, Option<std::ffi::OsString>)>> =
    std::sync::RwLock::new(None);

/// Run Python workers with *exe*, and *path* as their `PYTHONPATH` (so
/// they import the Weave that started them).
pub fn set_python(exe: PathBuf, path: Option<std::ffi::OsString>) {
    *PYTHON.write().unwrap_or_else(|e| e.into_inner()) = Some((exe, path));
}

/// The interpreter Python workers run with now.
pub fn python() -> (PathBuf, Option<std::ffi::OsString>) {
    if let Some(p) = PYTHON.read().unwrap_or_else(|e| e.into_inner()).clone() {
        return p;
    }
    (
        std::env::var_os("WEAVE_PYTHON").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(DEFAULT_PYTHON)),
        None,
    )
}

/// The interpreter's name on `PATH` when nothing else names one. On
/// Windows `python3` is usually the Store's installer stub, not Python.
const DEFAULT_PYTHON: &str = if cfg!(windows) { "python" } else { "python3" };

/// The Python runtime an installed app carries next to its executable
/// (RUST_APP_PLAN M2, M8), as `(interpreter, PYTHONPATH)`, or `None` when
/// *app_dir* has none:
///
/// ```text
/// <app_dir>/runtime/python/python.exe        (Windows; python-build-standalone)
/// <app_dir>/runtime/python/bin/python3       (elsewhere)
/// <app_dir>/runtime/site-packages/           (Weave and the node sets' packages)
/// ```
///
/// `site-packages` goes on `PYTHONPATH` when it is there, so the workers
/// import the Weave the app ships, not one a system Python has.
///
/// The standard Weave installers ship **no** bundled Python runtime: a
/// system Python (or `$WEAVE_PYTHON`) runs the workers, and this returns
/// `None`. `<app_dir>/runtime/python` is an optional custom/enterprise
/// override for a host that must not depend on one.
pub fn bundled_python(app_dir: &Path) -> Option<(PathBuf, Option<std::ffi::OsString>)> {
    let runtime = app_dir.join("runtime");
    let exe = if cfg!(windows) {
        runtime.join("python").join("python.exe")
    } else {
        runtime.join("python").join("bin").join("python3")
    };
    if !exe.is_file() {
        return None;
    }
    let site = runtime.join("site-packages");
    Some((exe, site.is_dir().then(|| site.into_os_string())))
}

/// The revision a Python set's worker component is bound under.
/// `weave_node.worker` says hello with 1.2 (its `REVISION`): a newer minor
/// serves an older one, as a minor revision only adds.
pub const WORKER_REVISION: &str = "weave-node 1.1";

/// The module a worker process is started with (`-m`), from `weave-node-py`
/// 0.3.0 on: a regular package of its own, so it shares no name with PyPI's
/// Weights & Biases `weave`.
pub const WORKER_MODULE: &str = "weave_node.worker";

/// The worker module of a `weave-node-py` 0.2 install, kept working for one
/// minor release (W3.3): a host upgraded ahead of its Python plugins still
/// serves them, with [`LEGACY_WORKER_WARNING`] on stderr.
pub const LEGACY_WORKER_MODULE: &str = "weave.sdk.worker";

/// What a host prints, once, when it falls back to [`LEGACY_WORKER_MODULE`].
pub const LEGACY_WORKER_WARNING: &str = "weave.sdk.worker is deprecated; upgrade weave-node-py >= 0.3.0";

/// What a worker is started by: an interpreter, and the `PYTHONPATH` it gets.
type Interpreter = (PathBuf, Option<OsString>);

/// The module each [`Interpreter`] was probed to hold.
///
/// `PYTHONPATH` is part of the key because it decides what the interpreter
/// can import: the same `python` under another `PYTHONPATH` (a bundled app's
/// `site-packages`) is a different answer.
static WORKER_MODULES: std::sync::OnceLock<Mutex<HashMap<Interpreter, &'static str>>> =
    std::sync::OnceLock::new();

/// Whether the legacy warning has been printed, so it is printed once.
static WARNED_LEGACY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether *python* imports *module*, run with *path* as its `PYTHONPATH`.
fn imports_module(python: &Path, path: Option<&OsStr>, module: &str) -> bool {
    Command::new(python)
        .arg("-c")
        .arg(format!("import {module}"))
        .envs(path.map(|p| ("PYTHONPATH", p)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// The worker module to run under *python*: [`WORKER_MODULE`] when the
/// interpreter imports it, else [`LEGACY_WORKER_MODULE`] when it only has the
/// 0.2 name (with one [`LEGACY_WORKER_WARNING`] on stderr), else
/// [`WORKER_MODULE`] again -- so a host with neither installed fails saying
/// `No module named weave_node`, which names what to install.
pub fn worker_module(python: &Path, path: Option<&OsString>) -> &'static str {
    let key = (python.to_path_buf(), path.cloned());
    let modules = WORKER_MODULES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = modules.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(module) = cache.get(&key) {
        return module;
    }
    let module = if imports_module(python, path.map(OsString::as_os_str), WORKER_MODULE) {
        WORKER_MODULE
    } else if imports_module(python, path.map(OsString::as_os_str), LEGACY_WORKER_MODULE) {
        if !WARNED_LEGACY.swap(true, std::sync::atomic::Ordering::Relaxed) {
            eprintln!("{LEGACY_WORKER_WARNING}");
        }
        LEGACY_WORKER_MODULE
    } else {
        WORKER_MODULE
    };
    cache.insert(key, module);
    module
}

/// The command line that runs *file* in a worker under *python*.
fn worker_command(python: &Path, path: Option<&OsString>, file: &Path) -> Command {
    let mut cmd = Command::new(python);
    cmd.args(["-m", worker_module(python, path)]).arg(file);
    if let Some(path) = path {
        cmd.env("PYTHONPATH", path);
    }
    cmd.env("PYTHONUNBUFFERED", "1");
    // No .pyc files: a worker restarted on a rewritten neighbour module
    // must read its source, not a cache written a moment before.
    cmd.env("PYTHONDONTWRITEBYTECODE", "1");
    cmd
}

/// The minor revision from which a process keeps resident instances.
const RESIDENT_MINOR: u32 = 2;
/// The minor revision from which a process supports 1.3 hooks and extended host ops.
const HOOKS_MINOR: u32 = 3;

/// Whether *path* is a Python node file (served by [`WORKER_MODULE`]).
pub fn is_python(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "py")
}

/// Whether *path* is a JavaScript or TypeScript node file, run by Node.js
/// (`node FILE`; Node 23.6 and later run `.ts` by stripping its types).
pub fn is_javascript(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e, "js" | "mjs" | "cjs" | "ts" | "mts"))
}

/// Whether *path* is a script an interpreter runs, not an executable: it
/// runs where it is (so it imports its neighbours) and holds one thread.
pub fn is_script(path: &Path) -> bool {
    is_python(path) || is_javascript(path)
}

/// The Node.js that runs JavaScript node files: `$WEAVE_NODEJS`, else
/// `node` on `PATH`.
pub fn nodejs() -> PathBuf {
    std::env::var_os("WEAVE_NODEJS").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("node"))
}

/// The minor revision a process's *hello* says it speaks, when that serves
/// *bound* (the revision its manifest entry names): the same contract and
/// major, and the same minor or a newer one -- a minor revision only adds.
fn speaks(hello: &Json, bound: &str) -> Option<u32> {
    if hello["op"] != "hello" {
        return None;
    }
    let said: weave_contracts::ContractRef = hello["revision"].as_str()?.parse().ok()?;
    let bound: weave_contracts::ContractRef = bound.parse().ok()?;
    (said.contract == bound.contract && said.major == bound.major && said.minor >= bound.minor)
        .then_some(said.minor)
}

struct Worker {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    frames: Receiver<Frame>,
    pid: u32,
    /// The minor revision of the contract the process said hello with.
    minor: u32,
}

impl Worker {
    fn send(&mut self, header: &Json, payload: &[u8]) -> Result<(), String> {
        wire::write_frame(&mut self.stdin, header, payload).map_err(|e| format!("the process's pipe: {e}"))
    }

    /// The next frame, or why there is none.
    fn recv(&mut self, timeout: Duration) -> Result<Option<Frame>, String> {
        match self.frames.recv_timeout(timeout) {
            Ok(f) => Ok(Some(f)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(self.exit_text()),
        }
    }

    fn exit_text(&mut self) -> String {
        let status = match self.child.try_wait() {
            Ok(Some(s)) => Some(s),
            _ => {
                std::thread::sleep(Duration::from_millis(20));
                self.child.try_wait().ok().flatten()
            }
        };
        let what = match status {
            Some(s) => {
                #[cfg(unix)]
                {
                    use std::os::unix::process::ExitStatusExt;
                    if let Some(sig) = s.signal() {
                        format!("was killed by signal {sig}")
                    } else {
                        format!("exited with {s}")
                    }
                }
                #[cfg(not(unix))]
                format!("exited with {s}")
            }
            None => "closed its output".to_string(),
        };
        format!("the kernel process (pid {}) {what}", self.pid)
    }

    fn stop(mut self) {
        let _ = self.send(&json!({"op": "bye"}), &[]);
        drop(self.stdin);
        for _ in 0..50 {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct ProcessBackend {
    source: PathBuf,
    exe: PathBuf,
    revision: String,
    minor: u32,
    threads: usize,
    declarations: Vec<Declaration>,
    idle: Mutex<Vec<Worker>>,
    /// The kinds whose instances live on (declared `resident`, and the
    /// processes speak 1.2 or later).
    resident: Vec<String>,
    /// The process each resident node's instance lives in, by its number;
    /// taken out while it computes.
    pinned: Mutex<HashMap<u64, Worker>>,
}

impl ProcessBackend {
    /// Start the executable at *path* (a copy of it) for contract
    /// *revision*, with a thread allowance of *threads*, and read its kinds.
    pub fn open(path: &Path, revision: &str, threads: usize) -> Result<ProcessBackend, String> {
        let py = is_script(path);
        let exe = if py {
            // Absolute, but not canonical: Windows' `\\?\C:\...` form is
            // one Node.js cannot open as its main module.
            if !path.is_file() {
                return Err(format!("{}: no such script", path.display()));
            }
            std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?
        } else {
            versioned_copy(path)?
        };
        let mut b = ProcessBackend {
            source: path.to_path_buf(),
            exe,
            revision: revision.to_string(),
            minor: 0,
            threads: if py { 1 } else { threads.max(1) },
            declarations: Vec::new(),
            idle: Mutex::new(Vec::new()),
            resident: Vec::new(),
            pinned: Mutex::new(HashMap::new()),
        };
        let mut w = b.spawn()?;
        b.minor = w.minor;
        w.send(&json!({"op": "describe"}), &[])?;
        let (header, _) = Self::wait(&mut w, None)?;
        if header["op"] != "declarations" {
            return Err(format!("describe: {header}"));
        }
        b.declarations = read_declarations(&header["declarations"].to_string(), "process")?;
        if w.minor >= RESIDENT_MINOR {
            b.resident = b.declarations.iter().filter(|d| d.resident).map(|d| d.kind.clone()).collect();
        }
        b.idle.lock().unwrap().push(w);
        Ok(b)
    }

    fn command(&self) -> Command {
        if is_javascript(&self.exe) {
            let mut cmd = Command::new(nodejs());
            cmd.arg(&self.exe);
            return cmd;
        }
        if !is_python(&self.exe) {
            return Command::new(&self.exe);
        }
        let (python, path) = python();
        worker_command(&python, path.as_ref(), &self.exe)
    }

    fn spawn(&self) -> Result<Worker, String> {
        let mut child = self
            .command()
            .env("WEAVE_NODE_THREADS", self.threads.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("{}: {e}", self.source.display()))?;
        let pid = child.id();
        let stdin = BufWriter::new(child.stdin.take().expect("piped stdin"));
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, frames) = mpsc::channel();
        std::thread::Builder::new()
            .name(format!("weave-process-{pid}"))
            .spawn(move || {
                let mut r = BufReader::new(stdout);
                while let Ok(Some(frame)) = wire::read_frame(&mut r) {
                    if tx.send(frame).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        let mut w = Worker { child, stdin, frames, pid, minor: 0 };
        let hello = match w.recv(Duration::from_secs(30))? {
            Some((h, _)) => h,
            None => {
                let _ = w.child.kill();
                return Err(format!("{} sent no hello within 30 s", self.source.display()));
            }
        };
        match speaks(&hello, &self.revision) {
            Some(minor) => w.minor = minor,
            None => {
                w.stop();
                return Err(format!("the process says {hello}; its manifest entry says {}", self.revision));
            }
        }
        Ok(w)
    }

    /// Wait for the reply to a request, passing progress to *host* and a
    /// cancellation from it to the process.
    fn wait(w: &mut Worker, mut host: Option<&mut dyn Host>) -> Result<Frame, String> {
        let mut cancel_sent = false;
        loop {
            match w.recv(Duration::from_millis(10))? {
                None => {
                    if let Some(h) = host.as_deref_mut() {
                        if !cancel_sent && h.cancelled() {
                            w.send(&json!({"op": "cancel"}), &[])?;
                            cancel_sent = true;
                        }
                    }
                }
                Some((header, payload)) => match (header["op"].as_str().unwrap_or(""), host.as_deref_mut()) {
                    ("status", Some(h)) => h.status(header["text"].as_str().unwrap_or("")),
                    ("progress", Some(h)) => {
                        let done = header["done"].as_f64().unwrap_or(0.0) as f32;
                        match header.get("message").and_then(Json::as_str) {
                            Some(msg) => h.progress_labeled(done, Some(msg)),
                            None => h.progress(done),
                        }
                    }
                    ("set_state", Some(h)) => h.set_state(header["state"].as_str().unwrap_or("")),
                    ("display", Some(h)) => {
                        let name = header["name"].as_str().unwrap_or("");
                        let val = wire::read_value(&header["value"], &payload)?;
                        h.display(name, &val);
                    }
                    ("stream", Some(h)) => {
                        let port = header["port"].as_str().unwrap_or("");
                        let val = wire::read_value(&header["value"], &payload)?;
                        h.stream(port, &val);
                    }
                    ("pulse", Some(h)) => {
                        let port = header["port"].as_str().unwrap_or("");
                        h.pulse(port);
                    }
                    ("display" | "stream", None) => {
                        let _ = wire::read_value(&header["value"], &payload);
                    }
                    ("status" | "progress" | "set_state" | "pulse", None) => {}
                    _ => return Ok((header, payload)),
                },
            }
        }
    }

    fn take(&self) -> Result<Worker, String> {
        if let Some(w) = self.idle.lock().unwrap().pop() {
            return Ok(w);
        }
        self.spawn()
    }

    fn give_back(&self, w: Worker) {
        self.idle.lock().unwrap().push(w);
    }

    fn request(&self, header: &Json, payload: &[u8], host: Option<&mut dyn Host>) -> Result<Frame, String> {
        let w = self.take()?;
        let (frame, w) = Self::exchange(w, header, payload, host);
        if let Some(w) = w {
            self.give_back(w);
        }
        frame
    }

    /// Send a request to *w* and wait for its reply. The process comes
    /// back unless it failed: a dead or confused process is not reused.
    fn exchange(
        mut w: Worker,
        header: &Json,
        payload: &[u8],
        host: Option<&mut dyn Host>,
    ) -> (Result<Frame, String>, Option<Worker>) {
        match w.send(header, payload).and_then(|_| Self::wait(&mut w, host)) {
            Ok(frame) => (Ok(frame), Some(w)),
            Err(e) => {
                let _ = w.child.kill();
                let _ = w.child.wait();
                (Err(e), None)
            }
        }
    }

    fn request_for(
        &self,
        instance: Option<u64>,
        kind: &str,
        header: &Json,
        payload: &[u8],
        host: Option<&mut dyn Host>,
    ) -> Result<Frame, String> {
        let Some(inst) = instance.filter(|&id| id != 0 && self.is_resident(kind)) else {
            return self.request(header, payload, host);
        };
        let pinned = self.pinned.lock().unwrap().remove(&inst);
        let w = match pinned {
            Some(w) => w,
            None => self.take()?,
        };
        let (reply, w) = Self::exchange(w, header, payload, host);
        if let Some(w) = w {
            if let Some(other) = self.pinned.lock().unwrap().insert(inst, w) {
                std::thread::spawn(move || other.stop());
            }
        }
        reply
    }

    fn decode_hook_frame((header, payload): Frame) -> Result<HookOutcome, String> {
        match header["op"].as_str() {
            Some("hook_result") => {
                let state = header.get("state").and_then(Json::as_str).map(str::to_string);
                let mut effects = Vec::new();
                if let Some(items) = header.get("effects").and_then(Json::as_array) {
                    for eff in items {
                        let kind = eff.get("kind").and_then(Json::as_str).unwrap_or("");
                        let mapped = match kind {
                            "execute" => UiEffect::Execute,
                            "display" => {
                                let name = eff["name"].as_str().unwrap_or("").to_string();
                                let val = wire::read_value(&eff["value"], &payload)?;
                                UiEffect::Display(name, val)
                            }
                            "set" => {
                                let name = eff["name"].as_str().unwrap_or("").to_string();
                                let val = wire::read_value(&eff["value"], &payload)?;
                                UiEffect::Set(name, val)
                            }
                            "enabled" => UiEffect::Enabled(
                                eff["name"].as_str().unwrap_or("").to_string(),
                                eff["enabled"].as_bool().unwrap_or(false),
                            ),
                            "label" => UiEffect::Label(
                                eff["name"].as_str().unwrap_or("").to_string(),
                                eff["text"].as_str().unwrap_or("").to_string(),
                            ),
                            "busy" => UiEffect::Busy(eff["busy"].as_bool().unwrap_or(false)),
                            "pulse" => {
                                let port = eff["port"].as_str().unwrap_or("").to_string();
                                let val = wire::read_value(&eff["value"], &payload)?;
                                UiEffect::Pulse(port, val)
                            }
                            other => return Err(format!("unknown hook effect kind {other:?}")),
                        };
                        effects.push(mapped);
                    }
                }
                Ok(HookOutcome { effects, state })
            }
            Some("error") => Err(header["message"].as_str().unwrap_or("hook failed").to_string()),
            _ => Err(format!("hook: {header}")),
        }
    }

    /// The outputs a compute's reply carries.
    fn outputs((header, payload): Frame) -> Result<Vec<(String, Value)>, String> {
        match header["op"].as_str() {
            Some("result") => wire::read_values(&header["outputs"], &payload),
            Some("error") => Err(header["message"].as_str().unwrap_or("the kernel failed").to_string()),
            _ => Err(format!("compute: {header}")),
        }
    }

    /// Whether *kind*'s instances live on in their processes.
    pub fn is_resident(&self, kind: &str) -> bool {
        self.resident.iter().any(|k| k == kind)
    }

    /// The pids of the processes resident instances live in, by node number.
    pub fn resident_pids(&self) -> Vec<(u64, u32)> {
        let mut out: Vec<(u64, u32)> = self.pinned.lock().unwrap().iter().map(|(i, w)| (*i, w.pid)).collect();
        out.sort();
        out
    }

    /// The executable copy this backend runs (a Python node file itself).
    pub fn exe(&self) -> &Path {
        &self.exe
    }

    /// The pids of the processes kept idle.
    pub fn idle_pids(&self) -> Vec<u32> {
        self.idle.lock().unwrap().iter().map(|w| w.pid).collect()
    }
}

impl Drop for ProcessBackend {
    fn drop(&mut self) {
        let idle = std::mem::take(&mut *self.idle.lock().unwrap_or_else(|e| e.into_inner()));
        let pinned = std::mem::take(&mut *self.pinned.lock().unwrap_or_else(|e| e.into_inner()));
        for w in idle.into_iter().chain(pinned.into_values()) {
            w.stop();
        }
    }
}

impl Backend for ProcessBackend {
    fn describe(&self) -> String {
        format!("process {} ({})", self.source.display(), self.revision)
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
        let mut out = Outgoing::new();
        let values = out.values(&inputs).inspect_err(|_| out.discard())?;
        let header =
            json!({"op": "compute", "kind": kind, "inputs": values, "params": params, "state": state});
        let reply = self.request(&header, &out.payload, Some(host));
        // The process mapped and unlinked what it read; a file left over is
        // one it never got to.
        out.discard();
        Self::outputs(reply?)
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
        if !self.is_resident(kind) {
            return self.compute(kind, inputs, params, state, host);
        }
        let mut out = Outgoing::new();
        let values = out.values(&inputs).inspect_err(|_| out.discard())?;
        let header = json!({"op": "compute", "kind": kind, "instance": instance, "inputs": values,
                            "params": params, "state": state});
        let reply = self.request_for(Some(instance), kind, &header, &out.payload, Some(host));
        out.discard();
        Self::outputs(reply?)
    }

    fn release(&self, instance: u64) {
        let Some(mut w) = self.pinned.lock().unwrap_or_else(|e| e.into_inner()).remove(&instance) else {
            return;
        };
        // Off the caller's thread: a node's deletion does not wait for the
        // instance's cleanup or the process's exit.
        std::thread::spawn(move || {
            let _ = w.send(&json!({"op": "release", "instance": instance}), &[]);
            w.stop();
        });
    }

    fn supports_hooks(&self) -> bool {
        self.minor >= HOOKS_MINOR
    }

    fn facts(&self, kind: &str, values: Vec<(String, Value)>, state: Option<String>) -> Result<Json, String> {
        if self.minor < HOOKS_MINOR {
            return Err(format!("{kind} ({}) does not support facts", self.revision));
        }
        let mut out = Outgoing::new();
        let encoded = out.values(&values).inspect_err(|_| out.discard())?;
        let header = json!({"op": "facts", "kind": kind, "values": encoded, "state": state});
        let reply = self.request(&header, &out.payload, None);
        out.discard();
        let (resp, _) = reply?;
        match resp["op"].as_str() {
            Some("facts_result") => Ok(resp["facts"].clone()),
            Some("error") => Err(resp["message"].as_str().unwrap_or("facts failed").to_string()),
            _ => Err(format!("facts: {resp}")),
        }
    }

    fn structure(&self, kind: &str, facts: &Json, state: Option<String>) -> Result<Json, String> {
        if self.minor < HOOKS_MINOR {
            return Err(format!("{kind} ({}) does not support structure", self.revision));
        }
        let header = json!({"op": "structure", "kind": kind, "facts": facts, "state": state});
        let (resp, _) = self.request(&header, &[], None)?;
        match resp["op"].as_str() {
            Some("structure_result") => Ok(resp["structure"].clone()),
            Some("error") => Err(resp["message"].as_str().unwrap_or("structure failed").to_string()),
            _ => Err(format!("structure: {resp}")),
        }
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
        if self.minor < HOOKS_MINOR {
            return Err(format!("{kind} ({}) does not support on_action", self.revision));
        }
        let mut out = Outgoing::new();
        let encoded = out.values(&cached).inspect_err(|_| out.discard())?;
        let header = json!({
            "op": "on_action",
            "kind": kind,
            "instance": instance,
            "action": action,
            "params": params,
            "cached": encoded,
            "state": state,
        });
        let reply = self.request_for(instance, kind, &header, &out.payload, None);
        out.discard();
        Self::decode_hook_frame(reply?)
    }

    fn on_finished(
        &self,
        kind: &str,
        instance: Option<u64>,
        params: serde_json::Map<String, Json>,
        cached: Vec<(String, Value)>,
        state: Option<String>,
    ) -> Result<HookOutcome, String> {
        if self.minor < HOOKS_MINOR {
            return Err(format!("{kind} ({}) does not support on_finished", self.revision));
        }
        let mut out = Outgoing::new();
        let encoded = out.values(&cached).inspect_err(|_| out.discard())?;
        let header = json!({
            "op": "on_finished",
            "kind": kind,
            "instance": instance,
            "params": params,
            "cached": encoded,
            "state": state,
        });
        let reply = self.request_for(instance, kind, &header, &out.payload, None);
        out.discard();
        Self::decode_hook_frame(reply?)
    }

    fn migrate(&self, kind: &str, from: u32, state: &str) -> Result<String, String> {
        let (header, _) =
            self.request(&json!({"op": "migrate", "kind": kind, "from": from, "state": state}), &[], None)?;
        match header["op"].as_str() {
            Some("migrated") => Ok(header["state"].as_str().unwrap_or("").to_string()),
            Some("error") => Err(header["message"].as_str().unwrap_or("migrate failed").to_string()),
            _ => Err(format!("migrate: {header}")),
        }
    }

    fn threads(&self) -> usize {
        self.threads
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch folder for one test, removed with it.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("weave-worker-module-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A folder holding *package*, as an install of it puts it on
    /// `PYTHONPATH`: `weave_node/worker.py`, or `weave/sdk/worker.py`.
    fn install(dir: &Path, package: &[&str]) -> PathBuf {
        let root = dir.join("site-packages");
        let module = root.join(package.iter().collect::<PathBuf>()).with_extension("py");
        std::fs::create_dir_all(module.parent().unwrap()).unwrap();
        // Every folder on the way is a package too (`weave/sdk/__init__.py`),
        // but the install root itself is not one.
        for folder in module.ancestors().skip(1).take_while(|p| *p != root && p.starts_with(&root)) {
            std::fs::write(folder.join("__init__.py"), b"").unwrap();
        }
        std::fs::write(&module, b"REVISION = 'weave-node 1.2'\n").unwrap();
        root
    }

    /// The interpreter the default worker runs under, or `None` (and a
    /// note) when this host has none: the probe tests need a real one.
    fn interpreter_or_skip() -> Option<PathBuf> {
        let python = PathBuf::from(DEFAULT_PYTHON);
        if imports_module(&python, None, "sys") {
            return Some(python);
        }
        eprintln!("skipped: no `{DEFAULT_PYTHON}` on this host to probe a worker module with");
        None
    }

    #[test]
    fn a_worker_runs_the_current_module_when_the_interpreter_has_it() {
        let Some(python) = interpreter_or_skip() else { return };
        let dir = scratch("current");
        let path = install(&dir, &["weave_node", "worker"]).into_os_string();
        assert_eq!(worker_module(&python, Some(&path)), WORKER_MODULE);
        // And the command line a `.py` artefact runs is the module it probed.
        let cmd = worker_command(&python, Some(&path), Path::new("nodes.py"));
        assert_eq!(
            cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>(),
            ["-m", WORKER_MODULE, "nodes.py"]
        );
        assert_eq!(
            cmd.get_envs().find(|(k, _)| *k == "PYTHONPATH").and_then(|(_, v)| v),
            Some(path.as_os_str()),
            "the worker imports what the host ships"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_0_2_install_runs_the_legacy_module_after_one_deprecation_warning() {
        let Some(python) = interpreter_or_skip() else { return };
        let dir = scratch("legacy");
        // A `weave-node-py` 0.2 install: `weave/sdk/worker.py`, no
        // `weave_node` -- and, as with W&B's `weave` beside it, a top level
        // `weave` package this host must not confuse with its own.
        let path = install(&dir, &["weave", "sdk", "worker"]).into_os_string();
        WARNED_LEGACY.store(false, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(worker_module(&python, Some(&path)), LEGACY_WORKER_MODULE);
        assert!(WARNED_LEGACY.load(std::sync::atomic::Ordering::Relaxed), "the host says so once");
        assert_eq!(LEGACY_WORKER_WARNING, "weave.sdk.worker is deprecated; upgrade weave-node-py >= 0.3.0");
        let cmd = worker_command(&python, Some(&path), Path::new("nodes.py"));
        assert_eq!(
            cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>(),
            ["-m", LEGACY_WORKER_MODULE, "nodes.py"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_interpreter_with_neither_names_the_current_module() {
        let Some(python) = interpreter_or_skip() else { return };
        let dir = scratch("neither");
        let path = install(&dir, &["other", "worker"]).into_os_string();
        // Neither name imports: the default names the module to install, so
        // the failure a worker start reports is `No module named weave_node`.
        assert_eq!(worker_module(&python, Some(&path)), WORKER_MODULE);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_py_artefact_is_a_python_worker_run_by_the_named_interpreter() {
        assert!(is_python(Path::new("set/nodes.py")) && !is_python(Path::new("set/bin/kernels")));
        assert!(is_javascript(Path::new("set/src/nodes.ts")) && is_javascript(Path::new("set/nodes.mjs")));
        assert!(is_script(Path::new("set/nodes.py")) && !is_script(Path::new("set/bin/kernels.exe")));
        set_python(PathBuf::from("/opt/python/bin/python3"), Some("/a:/b".into()));
        let (exe, path) = python();
        assert_eq!(exe, PathBuf::from("/opt/python/bin/python3"));
        assert_eq!(path.as_deref(), Some(std::ffi::OsStr::new("/a:/b")));
    }

    #[test]
    fn a_hello_serves_its_own_revision_and_older_minors_only() {
        let hello = |rev: &str| json!({"op": "hello", "revision": rev, "pid": 1});
        assert_eq!(speaks(&hello("weave-node 1.1"), "weave-node 1.1"), Some(1));
        assert_eq!(speaks(&hello("weave-node 1.2"), "weave-node 1.1"), Some(2), "a minor only adds");
        assert_eq!(speaks(&hello("weave-node 1.2"), "weave-node 1.2-draft"), Some(2));
        assert_eq!(speaks(&hello("weave-node 1.1"), "weave-node 1.2-draft"), None, "too old");
        assert_eq!(speaks(&hello("weave-node 2.0"), "weave-node 1.1"), None, "another major");
        assert_eq!(speaks(&hello("weave-control 1.1"), "weave-node 1.1"), None);
        assert_eq!(speaks(&json!({"op": "error"}), "weave-node 1.1"), None);
    }

    #[test]
    fn an_app_dir_with_a_runtime_names_its_python_and_site_packages() {
        let dir = std::env::temp_dir().join(format!("weave-bundled-python-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(bundled_python(&dir), None, "no runtime, no bundled Python");

        let exe = if cfg!(windows) {
            dir.join("runtime").join("python").join("python.exe")
        } else {
            dir.join("runtime").join("python").join("bin").join("python3")
        };
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"").unwrap();
        assert_eq!(bundled_python(&dir), Some((exe.clone(), None)), "site-packages is optional");

        let site = dir.join("runtime").join("site-packages");
        std::fs::create_dir_all(&site).unwrap();
        assert_eq!(bundled_python(&dir), Some((exe, Some(site.into_os_string()))));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
