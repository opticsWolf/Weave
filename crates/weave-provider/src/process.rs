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
//! probed once per interpreter -- outside any lock, and under a
//! [`PROBE_TIMEOUT`] -- and warned about, so an upgrade of Weave does not
//! break the Python plugins already installed (0.3.0 keeps the old name for
//! one minor release). Every spawn that arrives for the same interpreter
//! while that probe runs waits for it rather than starting one of its own. A
//! worker that fails to start because a **worker** module is missing drops
//! the answer and asks once more -- once per interpreter until a start
//! succeeds -- so `pip install -U weave-node-py` takes effect under a running
//! Weave, while an artefact's own missing import (`No module named 'numpy'`)
//! costs nothing.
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
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};
use weave_core::declaration::Declaration;
use weave_protocol::wire::{self, Outgoing};
use weave_protocol::{HookKind, Host, UiEffect, Value};

use crate::backend::{Backend, ComputeReply, HookOutcome, LiveCompute, read_declarations, versioned_program};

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
/// `weave_node.worker` says hello with its `REVISION` (`weave-node 2.0`).
pub const WORKER_REVISION: &str = "weave-node 2.0";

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

/// What a worker is started by, and what a probe of it depends on: an
/// interpreter and the `PYTHONPATH` it gets.
///
/// `PYTHONPATH` is part of the key because it decides what the interpreter
/// can import: the same `python` under another `PYTHONPATH` (a bundled app's
/// `site-packages`) is a different answer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ProbeKey {
    python: PathBuf,
    path: Option<OsString>,
}

impl ProbeKey {
    fn of(python: &Path, path: Option<&OsString>) -> ProbeKey {
        ProbeKey { python: python.to_path_buf(), path: path.cloned() }
    }
}

/// One [`ProbeKey`]'s probe: the answer once a probe has found it, and that
/// probe itself -- so every caller that arrives while it runs waits for the
/// one answer instead of starting an interpreter of its own (`N9`).
///
/// The whole `Arc<Probe>` is replaced, never the answer inside it, when a
/// start failure asks again (`D2`): the callers already waiting on the old
/// one keep the answer it finds.
#[derive(Default)]
struct Probe {
    /// The module the interpreter imports, once it has been asked. The
    /// caller that fills it ran the probe; the others block in
    /// [`OnceLock::get_or_init`] and take its answer.
    module: OnceLock<&'static str>,
    /// Whether a missing worker module has already bought this key its one
    /// re-probe since its last successful start (`N8`): a worker module that
    /// is really gone is asked once, not on every start.
    reprobed: AtomicBool,
}

/// The probe each [`ProbeKey`] has: its answer while it holds, and the one
/// probe in flight for it while it does not.
static WORKER_MODULES: OnceLock<Mutex<HashMap<ProbeKey, Arc<Probe>>>> = OnceLock::new();

/// Whether the legacy warning has been printed, so it is printed once.
static WARNED_LEGACY: AtomicBool = AtomicBool::new(false);

/// How long a probe may take before its interpreter is taken for one that
/// cannot answer: a `site-packages` import can block on a network share, a
/// `.pth` hook or an antivirus scan, and the host must not wait with it.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// How often a running probe is looked at: a Python that answers in 30 ms is
/// not slept past, and a hung one costs a few wake-ups a second.
const PROBE_POLL: Duration = Duration::from_millis(5);

/// How much of a Python worker's stderr is kept: enough for the traceback a
/// `ModuleNotFoundError` arrives in.
const STDERR_TAIL: usize = 8 * 1024;

/// How long a start failure waits for its worker's stderr to reach its end (the
/// process has gone and its pipe is closed): a cold interpreter or a scanner can
/// be slow to flush the line that says why it failed, but a reader that will not
/// end must not hold a start for good.
const STDERR_EOF_TIMEOUT: Duration = Duration::from_millis(500);

/// Whether *python* imports *module*, run as a worker runs it: *path* as its
/// `PYTHONPATH`.
fn imports_module(python: &Path, path: Option<&OsStr>, module: &str) -> bool {
    let mut cmd = Command::new(python);
    cmd.arg("-c")
        .arg(format!("import {module}"))
        .envs(path.map(|p| ("PYTHONPATH", p)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    probe(cmd, python, module, PROBE_TIMEOUT)
}

/// Run the probe *cmd* to its end, but for *timeout*: one that outlives it is
/// killed, and its interpreter is taken for one that cannot answer.
fn probe(mut cmd: Command, python: &Path, module: &str, timeout: Duration) -> bool {
    let Ok(mut child) = cmd.spawn() else { return false };
    let deadline = Instant::now() + timeout;
    let answered = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) => {}
            Err(_) => break false,
        }
        if Instant::now() >= deadline {
            eprintln!(
                "weave-provider: `{}` did not answer `import {module}` within {} s; taking it for one that cannot",
                python.display(),
                timeout.as_secs_f32()
            );
            break false;
        }
        std::thread::sleep(PROBE_POLL);
    };
    if !answered {
        let _ = child.kill();
    }
    let _ = child.wait();
    answered
}

/// The worker module [`ProbeKey`]'s interpreter imports, asked afresh: the
/// caller holds no lock, so an interpreter that is slow to answer holds
/// nothing else up (`D1`).
fn probe_worker_module(key: &ProbeKey) -> &'static str {
    let path = key.path.as_deref();
    if imports_module(&key.python, path, WORKER_MODULE) {
        return WORKER_MODULE;
    }
    if imports_module(&key.python, path, LEGACY_WORKER_MODULE) {
        if !WARNED_LEGACY.swap(true, Ordering::Relaxed) {
            eprintln!("{LEGACY_WORKER_WARNING}");
        }
        return LEGACY_WORKER_MODULE;
    }
    WORKER_MODULE
}

fn worker_modules() -> &'static Mutex<HashMap<ProbeKey, Arc<Probe>>> {
    WORKER_MODULES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The probe *key* has, made for it when this is the first ask about it: the
/// map's lock is held long enough to find or insert the entry, never across
/// the interpreter's own answer (`D1`, `N9`).
fn probe_state(key: &ProbeKey) -> Arc<Probe> {
    let mut modules = worker_modules().lock().unwrap_or_else(|e| e.into_inner());
    modules.entry(key.clone()).or_default().clone()
}

/// What *key* was probed to hold, while its probe has an answer: never
/// starts one.
fn cached_worker_module(key: &ProbeKey) -> Option<&'static str> {
    worker_modules().lock().unwrap_or_else(|e| e.into_inner()).get(key).and_then(|p| p.module.get().copied())
}

/// The worker module to run under *python*, with *path* as its `PYTHONPATH`:
/// [`WORKER_MODULE`] when the interpreter imports it, else
/// [`LEGACY_WORKER_MODULE`] when it only has the 0.2 name (with one
/// [`LEGACY_WORKER_WARNING`] on stderr), else [`WORKER_MODULE`] again -- so a
/// host with neither installed fails saying `No module named weave_node`,
/// which names what to install.
///
/// The probe runs with **no lock held** (`D1`): the cache is read, the
/// interpreter is asked outside it, and the answer is stored back -- so a
/// bundled interpreter's slow `site-packages` import cannot hold every later
/// worker spawn behind it. Callers that arrive for the *same* key while that
/// probe runs wait for its answer instead of starting one each (`N9`), and a
/// different interpreter probes beside it.
pub fn worker_module(python: &Path, path: Option<&OsString>) -> &'static str {
    let key = ProbeKey::of(python, path);
    if let Some(module) = cached_worker_module(&key) {
        return module;
    }
    let probe = probe_state(&key);
    probe.module.get_or_init(|| probe_worker_module(&key))
}

/// Whether a Python worker that failed with *stderr* says a **worker**
/// module is missing, and *key* has its one re-probe left: then the
/// interpreter is asked again, and the caller's next start has something new
/// to run (`D2`). Any other failure -- an artefact's own missing import among
/// them -- buys nothing (`N8`).
fn reprobe_after_failure(python: &Path, path: Option<&OsString>, stderr: &str) -> bool {
    if !says_missing_module(stderr) || !claim_reprobe(&ProbeKey::of(python, path)) {
        return false;
    }
    // The claim dropped the answer, so this asks the interpreter again --
    // and every caller that arrives meanwhile waits for this one probe.
    worker_module(python, path);
    true
}

/// Claim *key*'s one re-probe: `false` when it has already had it since its
/// last successful start. The answer it holds is dropped -- a probe left in
/// flight still answers the callers already waiting on it -- and the entry
/// stays, marked, so the next start failure does not claim again (`N8`).
fn claim_reprobe(key: &ProbeKey) -> bool {
    let mut modules = worker_modules().lock().unwrap_or_else(|e| e.into_inner());
    let Some(probe) = modules.get_mut(key) else {
        // Nothing was cached: the start that failed asked this interpreter
        // already, so the one it gets now is its re-probe.
        modules.insert(key.clone(), Arc::new(Probe { reprobed: AtomicBool::new(true), ..Probe::default() }));
        return true;
    };
    if probe.reprobed.swap(true, Ordering::Relaxed) {
        return false;
    }
    *probe = Arc::new(Probe { reprobed: AtomicBool::new(true), ..Probe::default() });
    true
}

/// *key*'s worker started: what was probed for it holds, so a later missing
/// worker module gets its one re-probe again (`N8`).
fn clear_reprobe(key: &ProbeKey) {
    if let Some(probe) = worker_modules().lock().unwrap_or_else(|e| e.into_inner()).get(key) {
        probe.reprobed.store(false, Ordering::Relaxed);
    }
}

/// Whether a worker's *stderr* says a **worker** module is not there: a
/// `weave-node-py` that changed under a running Weave says
/// `No module named weave_node` (or `weave.sdk.worker`), both in the quoted
/// form an `import` failure takes and the unquoted one `-m` takes.
///
/// Only the worker's own modules count (`N8`): an artefact that imports a
/// package nobody installed says `No module named 'numpy'`, which says
/// nothing about what was probed -- taking it as a missing worker would
/// forget the cache and pay for two probes and a second spawn on *every*
/// start, and repair nothing.
fn says_missing_module(stderr: &str) -> bool {
    const NAMED: &str = "No module named";
    let mut rest = stderr;
    while let Some(at) = rest.find(NAMED) {
        rest = &rest[at + NAMED.len()..];
        let name = rest.trim_start().trim_start_matches(['\'', '"']);
        let end = name.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')).unwrap_or(name.len());
        if is_worker_module(&name[..end]) {
            return true;
        }
    }
    false
}

/// Whether *name* -- the module a `ModuleNotFoundError` names -- belongs to
/// the worker: `weave_node`, `weave_node.worker`, `weave`, `weave.sdk`,
/// `weave.sdk.worker`. A name that merely starts with those letters
/// (`weave_stuck`) or a user's own import (`numpy`) does not.
fn is_worker_module(name: &str) -> bool {
    matches!(name.split('.').next().unwrap_or_default(), "weave_node" | "weave")
}

/// The command line that runs *file* in a worker under *python*, with *path*
/// as its `PYTHONPATH`.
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

fn script_path(path: &Path) -> std::io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    #[cfg(windows)]
    if let Some(text) = path.to_str() {
        if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
            return Ok(PathBuf::from(format!(r"\\{unc}")));
        }
        if let Some(disk) = text.strip_prefix(r"\\?\") {
            return Ok(PathBuf::from(disk));
        }
    }
    Ok(path)
}

/// The Node.js that runs JavaScript node files: `$WEAVE_NODEJS`, else
/// `node` on `PATH`.
pub fn nodejs() -> PathBuf {
    std::env::var_os("WEAVE_NODEJS").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("node"))
}

/// A process contract revision: major and minor.
pub(crate) type Version = (u32, u32);

/// The process revision a process's *hello* says it speaks, when that
/// serves *bound* (the revision its manifest entry names): the same
/// contract and major, and the same minor or a newer one -- a minor
/// revision only adds.
fn speaks(hello: &Json, bound: &str) -> Option<Version> {
    if hello["op"] != "hello" {
        return None;
    }
    let said: weave_contracts::ContractRef = hello["revision"].as_str()?.parse().ok()?;
    let bound: weave_contracts::ContractRef = bound.parse().ok()?;
    (said.contract == bound.contract && said.major == bound.major && said.minor >= bound.minor)
        .then_some((said.major, said.minor))
}

/// Whether a process revision keeps resident instances and has the
/// extended host ops, hooks and dynamic structure of 2.0 (and 1.3+).
fn has_hooks(major: u32, minor: u32) -> bool {
    major > 1 || (major == 1 && minor >= HOOKS_MINOR)
}

fn has_residents(major: u32, minor: u32) -> bool {
    major > 1 || (major == 1 && minor >= RESIDENT_MINOR)
}

struct Worker {
    child: lifetime::ManagedChild,
    stdin: BufWriter<lifetime::ChildInput>,
    frames: Receiver<Frame>,
    /// The tail of what a Python worker said on stderr: where a
    /// `ModuleNotFoundError` names a module the cache has wrong (`D2`). A
    /// kernel keeps Weave's own stderr and has none.
    stderr: Option<StderrTail>,
    pid: u32,
    /// The contract revision (major, minor) the process said hello with.
    version: Version,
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

    /// What the process said on stderr so far (the tail of it): a Python
    /// worker that cannot import its module says why there.
    fn stderr_text(&self) -> String {
        self.stderr.as_ref().map(StderrTail::text).unwrap_or_default()
    }

    /// Why a process that never greeted its host failed, with what it said.
    /// It waits for the stderr reader to reach the end of what the process
    /// wrote -- bounded by [`STDERR_EOF_TIMEOUT`] -- rather than sleeping a
    /// fixed while: the process's end and its last line are a moment apart, and
    /// a slow interpreter's `No module named 'weave_node'` arrives after the
    /// process has gone, where a fixed 20 ms missed it (`P14`).
    fn start_failure(&self, message: String) -> StartFailure {
        if let Some(stderr) = &self.stderr {
            stderr.wait_for_end();
        }
        StartFailure { message, stderr: self.stderr_text() }
    }
}

/// A process that failed to start: why, and what it said on stderr (empty
/// for a kernel that keeps Weave's own stderr).
struct StartFailure {
    message: String,
    stderr: String,
}

/// The tail of what a worker said on stderr, and whether its reader has reached
/// the end: a start-up failure waits for the end before it reads the tail, so a
/// slow flush does not lose the line that says why (`P14`).
struct StderrTail {
    bytes: Arc<Mutex<Vec<u8>>>,
    /// Ends when the reader reached the end of the stream: the sender leaves
    /// with the reader thread, so the channel's end is the stream's, however
    /// long the process took to close it. (Nothing is ever sent.)
    ended: Receiver<()>,
}

impl StderrTail {
    /// Read *stderr* on a thread of its own: forward it to Weave's own as it
    /// comes, and keep the last [`STDERR_TAIL`] bytes.
    fn watch<R: std::io::Read + Send + 'static>(stderr: R) -> StderrTail {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let (ended, ended_at) = mpsc::channel();
        let kept = bytes.clone();
        std::thread::spawn(move || read_stderr(stderr, kept, ended));
        StderrTail { bytes, ended: ended_at }
    }

    /// What was said so far, the last [`STDERR_TAIL`] bytes of it.
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes.lock().unwrap_or_else(|e| e.into_inner())).into_owned()
    }

    /// Wait, bounded by [`STDERR_EOF_TIMEOUT`], for the reader to reach the end
    /// of what the worker wrote. It returns at once when stderr has already
    /// closed, and gives up rather than hold a start for good.
    fn wait_for_end(&self) {
        let _ = self.ended.recv_timeout(STDERR_EOF_TIMEOUT);
    }
}

/// Read *stderr* to its end, forwarding it to Weave's own as it comes and
/// keeping its tail in *kept*. *_ended* is held only for its leaving: the reader
/// dropping the sender is how [`StderrTail::wait_for_end`] learns that there is
/// nothing more to read.
fn read_stderr<R: std::io::Read>(stderr: R, kept: Arc<Mutex<Vec<u8>>>, _ended: mpsc::Sender<()>) {
    let mut reader = BufReader::new(stderr);
    let mut line = Vec::new();
    while let Ok(n) = reader.read_until(b'\n', &mut line) {
        if n == 0 {
            break;
        }
        let mut out = std::io::stderr();
        let _ = out.write_all(&line);
        let _ = out.flush();
        let mut kept = kept.lock().unwrap_or_else(|e| e.into_inner());
        kept.extend_from_slice(&line);
        if kept.len() > STDERR_TAIL {
            let cut = kept.len() - STDERR_TAIL;
            kept.drain(..cut);
        }
        line.clear();
    }
}

#[derive(Clone)]
struct Launch {
    source: PathBuf,
    /// The set's folder, told to the process.
    set_dir: Option<PathBuf>,
    exe: PathBuf,
    revision: String,
    threads: usize,
    args: Vec<String>,
    service: bool,
    contracts: std::collections::BTreeMap<String, String>,
    /// An RPC written to a service child as soon as it starts (and again on
    /// every automatic restart); its answer is ignored.
    startup_rpc: Option<(String, Json)>,
}

pub struct ProcessBackend {
    launch: Launch,
    version: Version,
    declarations: Vec<Declaration>,
    resident: Vec<String>,
    transport: ProcessTransport,
}

/// Routes exchanges to either the set's service or its on-demand workers.
struct ProcessTransport {
    pool: WorkerPool,
    service: Option<service::Service>,
}

impl ProcessTransport {
    fn open(launch: &Launch, service_set: Option<&str>) -> Result<(Self, Version, Vec<Declaration>), String> {
        let pool = WorkerPool::default();
        if let Some(set) = service_set {
            let (service, version, declarations) = service::Service::start(set, launch.clone())?;
            Ok((Self { pool, service: Some(service) }, version, declarations))
        } else {
            let (worker, declarations) = launch.describe()?;
            let version = worker.version;
            pool.give_back(worker);
            Ok((Self { pool, service: None }, version, declarations))
        }
    }

    fn request(
        &self,
        launch: &Launch,
        resident: Option<u64>,
        header: &Json,
        payload: &[u8],
        host: Option<&mut dyn Host>,
    ) -> Result<Frame, String> {
        if let Some(service) = &self.service {
            service.request((header.clone(), payload.to_vec()), host, None)
        } else {
            self.pool.request(resident, launch, header, payload, host)
        }
    }

    fn release(&self, instance: u64) {
        if let Some(service) = &self.service {
            service.write((json!({"op":"release","instance":instance}), Vec::new()));
        } else {
            self.pool.release(instance);
        }
    }

    fn stop_service(&self) {
        if let Some(service) = &self.service {
            service.stop();
        }
    }

    fn pause_service(&self, pause: bool) {
        if let Some(service) = &self.service {
            service.pause(pause);
        }
    }

    fn cancel_detached(&self, instance: u64) {
        if let Some(service) = &self.service {
            service.write((json!({"op":"cancel","instance":instance}), Vec::new()));
        }
    }
}

mod detached;
mod lifetime;
mod service;
pub use service::{ControlMessage, ControlPeer, ServiceEndpoint};

impl ProcessBackend {
    /// Start the executable at *path* (a copy of it) for contract
    /// *revision*, with a thread allowance of *threads*, and read its kinds.
    pub fn open(path: &Path, revision: &str, threads: usize) -> Result<ProcessBackend, String> {
        Self::open_component(path, None, revision, threads, &[], None, Default::default(), None)
    }

    /// [`ProcessBackend::open`] for a component of the set in *set_dir*,
    /// which the process finds in `WEAVE_PLUGIN_DIR`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_component(
        path: &Path,
        set_dir: Option<&Path>,
        revision: &str,
        threads: usize,
        args: &[String],
        service_set: Option<&str>,
        contracts: std::collections::BTreeMap<String, String>,
        startup_rpc: Option<(String, Json)>,
    ) -> Result<ProcessBackend, String> {
        let mut launch = Launch::new(path, revision, threads, args, service_set.is_some(), contracts)?;
        launch.set_dir =
            set_dir.map(script_path).transpose().map_err(|e| format!("{}: {e}", path.display()))?;
        launch.startup_rpc = startup_rpc;
        let (transport, version, declarations) = ProcessTransport::open(&launch, service_set)?;
        let resident = if has_residents(version.0, version.1) {
            declarations.iter().filter(|d| d.resident).map(|d| d.kind.clone()).collect()
        } else {
            Vec::new()
        };
        Ok(ProcessBackend { launch, version, declarations, resident, transport })
    }
}

impl Launch {
    fn new(
        path: &Path,
        revision: &str,
        threads: usize,
        args: &[String],
        service: bool,
        contracts: std::collections::BTreeMap<String, String>,
    ) -> Result<Self, String> {
        let script = is_script(path);
        let exe = if script {
            // Node.js needs the ordinary Windows path spelling for its entry point.
            if !path.is_file() {
                return Err(format!("{}: no such script", path.display()));
            }
            script_path(path).map_err(|e| format!("{}: {e}", path.display()))?
        } else {
            versioned_program(path)?
        };
        Ok(Self {
            source: path.to_path_buf(),
            set_dir: None,
            exe,
            revision: revision.to_string(),
            threads: if script { 1 } else { threads.max(1) },
            args: args.to_vec(),
            service,
            contracts,
            startup_rpc: None,
        })
    }

    fn command(&self) -> Command {
        let mut cmd = if is_javascript(&self.exe) {
            let mut cmd = Command::new(nodejs());
            cmd.arg(&self.exe);
            cmd
        } else if is_python(&self.exe) {
            let (python, path) = python();
            worker_command(&python, path.as_ref(), &self.exe)
        } else {
            Command::new(&self.exe)
        };
        cmd.args(&self.args);
        if self.service {
            cmd.env("WEAVE_NODE_SERVICE", "1");
        }
        // The program runs from a copy, so its own path does not lead to the
        // set's other files.
        match &self.set_dir {
            Some(dir) => cmd.env("WEAVE_PLUGIN_DIR", dir),
            None => cmd.env_remove("WEAVE_PLUGIN_DIR"),
        };
        cmd
    }

    fn describe(&self) -> Result<(Worker, Vec<Declaration>), String> {
        let mut worker = self.spawn()?;
        let read = (|| {
            worker.send(&json!({"op": "describe"}), &[])?;
            let (header, _) =
                worker.recv(Duration::from_secs(30))?.ok_or("timed out waiting for describe")?;
            // A program that cannot run here says why, in its own words.
            if let (Some("error"), Some(why)) = (header["op"].as_str(), header["message"].as_str()) {
                return Err(why.to_string());
            }
            if header["op"] != "declarations" {
                return Err(format!("describe: {header}"));
            }
            read_declarations(&header["declarations"].to_string(), "process")
        })();
        match read {
            Ok(declarations) => Ok((worker, declarations)),
            Err(error) => {
                worker.stop();
                Err(error)
            }
        }
    }

    /// Start a process. A Python worker whose start-up failed because a
    /// worker module is not there -- `weave-node-py` upgraded under a running
    /// Weave -- drops the cached answer, is probed once more, and is started
    /// again (`D2`); the re-probe is one per key until a start succeeds
    /// (`N8`), so a module that is really gone costs one, not one per start.
    fn spawn(&self) -> Result<Worker, String> {
        match self.spawn_once() {
            Ok(w) => {
                self.started();
                Ok(w)
            }
            Err(failure) => {
                if !self.missing_worker_module(&failure) {
                    return Err(failure.message);
                }
                match self.spawn_once() {
                    Ok(w) => {
                        self.started();
                        Ok(w)
                    }
                    Err(failure) => Err(failure.message),
                }
            }
        }
    }

    /// Whether *failure* says the cached worker module is not there, and, if
    /// so and *key* has its re-probe left, ask the interpreter again: `true`
    /// means the caller's one more start has something new to run.
    fn missing_worker_module(&self, failure: &StartFailure) -> bool {
        if !is_python(&self.exe) {
            return false;
        }
        let (python, path) = python();
        reprobe_after_failure(&python, path.as_ref(), &failure.stderr)
    }

    /// A worker started: what was probed for it holds, so a later missing
    /// worker module gets its re-probe again (`N8`).
    fn started(&self) {
        if !is_python(&self.exe) {
            return;
        }
        let (python, path) = python();
        clear_reprobe(&ProbeKey::of(&python, path.as_ref()));
    }

    fn spawn_once(&self) -> Result<Worker, StartFailure> {
        let python = is_python(&self.exe);
        let mut command = self.command();
        command
            .env("WEAVE_NODE_THREADS", self.threads.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // A kernel shows its own stderr; a Python worker's is read here
            // (and forwarded) so a failed start can name its missing module.
            .stderr(if python { Stdio::piped() } else { Stdio::inherit() });
        let mut child = lifetime::spawn(command, python).map_err(|e| StartFailure {
            message: format!("{}: {e}", self.source.display()),
            stderr: String::new(),
        })?;
        let pid = child.id();
        // A kernel shows its own stderr, so only a Python worker's is piped,
        // and only a worker has a tail to read and an end to wait for.
        let stderr = child.stderr.take().map(StderrTail::watch);
        let stdin = BufWriter::new(child.stdin.take().expect("piped stdin"));
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, frames) = mpsc::channel();
        let reader = std::thread::Builder::new().name(format!("weave-process-{pid}")).spawn(move || {
            let mut r = BufReader::new(stdout);
            while let Ok(Some(frame)) = wire::read_frame(&mut r) {
                if tx.send(frame).is_err() {
                    break;
                }
            }
        });
        if let Err(error) = reader {
            let _ = child.kill();
            let _ = child.wait();
            return Err(StartFailure { message: error.to_string(), stderr: String::new() });
        }
        let mut w = Worker { child, stdin, frames, stderr, pid, version: (0, 0) };
        let hello = match w.recv(Duration::from_secs(30)) {
            Ok(Some(h)) => h.0,
            Ok(None) => {
                let failure = w.start_failure(format!("{} sent no hello within 30 s", self.source.display()));
                let _ = w.child.kill();
                let _ = w.child.wait();
                return Err(failure);
            }
            Err(e) => {
                let failure = w.start_failure(e);
                let _ = w.child.kill();
                let _ = w.child.wait();
                return Err(failure);
            }
        };
        match speaks(&hello, &self.revision) {
            Some(version) => w.version = version,
            None => {
                let failure = w.start_failure(format!(
                    "the process says {hello}; its manifest entry says {}",
                    self.revision
                ));
                w.stop();
                return Err(failure);
            }
        }
        for (contract, expected) in &self.contracts {
            let have = if contract == "weave-node" {
                hello["revision"].as_str().and_then(|revision| revision.strip_prefix("weave-node "))
            } else {
                hello["contracts"][contract].as_str()
            };
            if !have.is_some_and(|have| weave_plugin::provision::compatible_revision(expected, have)) {
                let message = format!(
                    "{} requires {contract} {expected}, child declares {contract} {}",
                    self.source.display(),
                    have.unwrap_or("undeclared")
                );
                w.stop();
                return Err(StartFailure { message, stderr: String::new() });
            }
        }
        Ok(w)
    }
}

/// Owns the on-demand children and their resident instance assignments.
/// Service children have a separate lifetime and never enter this pool.
#[derive(Default)]
struct WorkerPool {
    idle: Mutex<Vec<Worker>>,
    pinned: Mutex<HashMap<u64, Worker>>,
}

impl WorkerPool {
    /// Wait for the reply to a request, passing progress to *host* and a
    /// cancellation from it to the process.
    fn wait(w: &mut Worker, mut host: Option<&mut dyn Host>) -> Result<Frame, String> {
        let mut cancel_sent = false;
        loop {
            match w.recv(Duration::from_millis(10))? {
                None => {
                    if let Some(h) = host.as_deref_mut()
                        && !cancel_sent
                        && h.cancelled()
                    {
                        w.send(&json!({"op": "cancel"}), &[])?;
                        cancel_sent = true;
                    }
                }
                Some(frame) => {
                    if let Some(reply) = io_result(frame, &mut host)? {
                        return Ok(reply);
                    }
                }
            }
        }
    }

    fn take(&self, launch: &Launch) -> Result<Worker, String> {
        if let Some(w) = self.idle.lock().unwrap().pop() {
            return Ok(w);
        }
        launch.spawn()
    }

    fn give_back(&self, w: Worker) {
        self.idle.lock().unwrap().push(w);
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

    fn request(
        &self,
        instance: Option<u64>,
        launch: &Launch,
        header: &Json,
        payload: &[u8],
        host: Option<&mut dyn Host>,
    ) -> Result<Frame, String> {
        let Some(inst) = instance else {
            let (reply, worker) = Self::exchange(self.take(launch)?, header, payload, host);
            if let Some(worker) = worker {
                self.give_back(worker);
            }
            return reply;
        };
        let pinned = self.pinned.lock().unwrap().remove(&inst);
        let w = match pinned {
            Some(w) => w,
            None => self.take(launch)?,
        };
        let (reply, w) = Self::exchange(w, header, payload, host);
        if let Some(w) = w
            && let Some(other) = self.pinned.lock().unwrap().insert(inst, w)
        {
            std::thread::spawn(move || other.stop());
        }
        reply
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

impl ProcessBackend {
    fn request(&self, header: &Json, payload: &[u8], host: Option<&mut dyn Host>) -> Result<Frame, String> {
        self.request_for(None, "", header, payload, host)
    }

    fn request_for(
        &self,
        instance: Option<u64>,
        kind: &str,
        header: &Json,
        payload: &[u8],
        host: Option<&mut dyn Host>,
    ) -> Result<Frame, String> {
        let resident = instance.filter(|&id| id != 0 && self.is_resident(kind));
        self.transport.request(&self.launch, resident, header, payload, host)
    }

    /// Whether *kind*'s instances live on in their processes.
    pub fn is_resident(&self, kind: &str) -> bool {
        self.resident.iter().any(|k| k == kind)
    }

    /// The pids of the processes resident instances live in, by node number.
    pub fn resident_pids(&self) -> Vec<(u64, u32)> {
        let mut out: Vec<(u64, u32)> =
            self.transport.pool.pinned.lock().unwrap().iter().map(|(i, w)| (*i, w.pid)).collect();
        out.sort();
        out
    }

    /// The executable copy this backend runs (a Python node file itself).
    pub fn exe(&self) -> &Path {
        &self.launch.exe
    }

    /// The pids of the processes kept idle.
    pub fn idle_pids(&self) -> Vec<u32> {
        self.transport.pool.idle.lock().unwrap().iter().map(|w| w.pid).collect()
    }
}

fn io_result((header, payload): Frame, host: &mut Option<&mut dyn Host>) -> Result<Option<Frame>, String> {
    match (header["op"].as_str().unwrap_or(""), host.as_deref_mut()) {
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
        ("pulse", Some(h)) => h.pulse(header["port"].as_str().unwrap_or("")),
        ("display" | "stream", None) => {
            let _ = wire::read_value(&header["value"], &payload);
        }
        ("status" | "progress" | "set_state" | "pulse", None) => {}
        _ => return Ok(Some((header, payload))),
    }
    Ok(None)
}

impl Drop for WorkerPool {
    fn drop(&mut self) {
        let idle = std::mem::take(&mut *self.idle.lock().unwrap_or_else(|e| e.into_inner()));
        let pinned = std::mem::take(&mut *self.pinned.lock().unwrap_or_else(|e| e.into_inner()));
        for w in idle.into_iter().chain(pinned.into_values()) {
            w.stop();
        }
    }
}

impl Backend for ProcessBackend {
    fn service_endpoint(&self) -> Option<ServiceEndpoint> {
        self.transport.service.as_ref().map(service::Service::endpoint)
    }

    fn stop_service(&self) {
        self.transport.stop_service();
    }

    fn pause_service(&self, pause: bool) {
        self.transport.pause_service(pause);
    }

    fn describe(&self) -> String {
        format!("process {} ({})", self.launch.source.display(), self.launch.revision)
    }

    fn revision(&self) -> &str {
        &self.launch.revision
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
        outputs(reply?)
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
        if !self.is_resident(kind) && self.transport.service.is_none() {
            return self.compute(kind, inputs, params, state, host);
        }
        let mut out = Outgoing::new();
        let values = out.values(&inputs).inspect_err(|_| out.discard())?;
        let header = json!({"op": "compute", "kind": kind, "instance": instance, "inputs": values,
                            "params": params, "state": state});
        let reply = self.request_for(Some(instance), kind, &header, &out.payload, Some(host));
        out.discard();
        outputs(reply?)
    }

    fn compute_live(&self, call: LiveCompute<'_>, host: &mut dyn Host) -> Result<ComputeReply, String> {
        let Some(service) = &self.transport.service else {
            return self
                .compute_for(call.instance, call.kind, call.inputs, call.params, call.state, host)
                .map(ComputeReply::Outputs);
        };
        let mut out = Outgoing::new();
        let values = out.values(&call.inputs).inspect_err(|_| out.discard())?;
        let header = json!({
            "op": "compute", "kind": call.kind, "instance": call.instance, "inputs": values,
            "params": call.params, "state": call.state, "can_detach": call.live.is_some(),
        });
        let reply = service.request((header, std::mem::take(&mut out.payload)), Some(host), call.live);
        out.discard();
        let reply = reply?;
        if reply.0["op"] == "detached" {
            Ok(ComputeReply::Detached)
        } else {
            outputs(reply).map(ComputeReply::Outputs)
        }
    }

    fn cancel_detached(&self, instance: u64) {
        self.transport.cancel_detached(instance);
    }

    fn release(&self, instance: u64) {
        self.transport.release(instance);
    }

    fn wants_uid(&self) -> bool {
        self.transport.service.is_some()
    }

    fn supports_hooks(&self) -> bool {
        has_hooks(self.version.0, self.version.1)
    }

    fn facts(&self, kind: &str, values: Vec<(String, Value)>, state: Option<String>) -> Result<Json, String> {
        if !has_hooks(self.version.0, self.version.1) {
            return Err(format!("{kind} ({}) does not support facts", self.launch.revision));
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
        if !has_hooks(self.version.0, self.version.1) {
            return Err(format!("{kind} ({}) does not support structure", self.launch.revision));
        }
        let header = json!({"op": "structure", "kind": kind, "facts": facts, "state": state});
        let (resp, _) = self.request(&header, &[], None)?;
        match resp["op"].as_str() {
            Some("structure_result") => Ok(resp["structure"].clone()),
            Some("error") => Err(resp["message"].as_str().unwrap_or("structure failed").to_string()),
            _ => Err(format!("structure: {resp}")),
        }
    }

    fn on_hook(
        &self,
        kind: &str,
        instance: Option<u64>,
        hook: HookKind<'_>,
        params: serde_json::Map<String, Json>,
        cached: Vec<(String, Value)>,
        state: Option<String>,
    ) -> Result<HookOutcome, String> {
        if !has_hooks(self.version.0, self.version.1) {
            return Err(format!("{kind} ({}) does not support {}", self.launch.revision, hook.op()));
        }
        let mut out = Outgoing::new();
        let encoded = out.values(&cached).inspect_err(|_| out.discard())?;
        let mut header = json!({
            "op": hook.op(),
            "kind": kind,
            "instance": instance,
            "params": params,
            "cached": encoded,
            "state": state,
        });
        if let Some(action) = hook.action() {
            header["action"] = json!(action);
        }
        let reply = self.request_for(instance, kind, &header, &out.payload, None);
        out.discard();
        decode_hook_frame(reply?)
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
        self.launch.threads
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_told_where_its_set_is() {
        let me = std::env::current_exe().unwrap();
        let mut launch = Launch::new(&me, "weave-node 2.0", 1, &[], false, Default::default()).unwrap();
        let told = |launch: &Launch| {
            let command = launch.command();
            let mut vars = command.get_envs().filter(|(name, _)| *name == "WEAVE_PLUGIN_DIR");
            vars.next().map(|(_, value)| value.map(PathBuf::from))
        };
        assert_eq!(told(&launch), Some(None), "a stray value is not passed on");
        launch.set_dir = Some("sets/demo".into());
        assert_eq!(told(&launch), Some(Some("sets/demo".into())));
        let _ = std::fs::remove_dir_all(launch.exe.parent().unwrap());
    }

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
    fn a_worker_that_cannot_import_its_module_forgets_the_cached_answer() {
        let Some(python) = interpreter_or_skip() else { return };
        let dir = scratch("evict");
        // A `weave-node-py` 0.2 install, probed and kept.
        let path = install(&dir, &["weave", "sdk", "worker"]).into_os_string();
        WARNED_LEGACY.store(false, std::sync::atomic::Ordering::Relaxed);
        let key = ProbeKey::of(&python, Some(&path));
        assert_eq!(worker_module(&python, Some(&path)), LEGACY_WORKER_MODULE);
        assert_eq!(cached_worker_module(&key), Some(LEGACY_WORKER_MODULE));

        // The venv is upgraded under a running Weave: `weave_node` is there
        // now, and the 0.2 name is gone.
        let root = dir.join("site-packages");
        std::fs::remove_dir_all(root.join("weave")).unwrap();
        install(&dir, &["weave_node", "worker"]);

        // The worker says what a missing worker module says, and what
        // anything else says is not that.
        assert!(says_missing_module("ModuleNotFoundError: No module named 'weave'\n"));
        assert!(says_missing_module("/usr/bin/python3: No module named weave_node\n"));
        assert!(says_missing_module("ModuleNotFoundError: No module named 'weave.sdk.worker'\n"));
        assert!(!says_missing_module("Traceback (most recent call last):\n  exit status: 1\n"));

        // So the answer is forgotten and asked again: the upgrade is taken up
        // without a restart, and it stays.
        assert!(reprobe_after_failure(
            &python,
            Some(&path),
            "ModuleNotFoundError: No module named 'weave'\n"
        ));
        assert_eq!(cached_worker_module(&key), Some(WORKER_MODULE));
        assert_eq!(worker_module(&python, Some(&path)), WORKER_MODULE);

        // And a key gets one re-probe until a start succeeds (`N8`): a worker
        // module that is really gone is not asked again on every failure.
        assert!(
            !reprobe_after_failure(&python, Some(&path), "No module named weave_node\n"),
            "the key has had its one re-probe"
        );
        assert_eq!(cached_worker_module(&key), Some(WORKER_MODULE), "and the cache keeps its answer");
        // A start that works gives it back.
        clear_reprobe(&key);
        assert!(
            reprobe_after_failure(&python, Some(&path), "No module named weave_node\n"),
            "a start that succeeded buys the next re-probe"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_artefacts_own_missing_import_evicts_nothing_and_reprobes_nothing() {
        let Some(python) = interpreter_or_skip() else { return };
        let dir = scratch("user-import");
        // A worker module the probe finds, and the cache keeps.
        let path = install(&dir, &["weave_node", "worker"]).into_os_string();
        let key = ProbeKey::of(&python, Some(&path));
        assert_eq!(worker_module(&python, Some(&path)), WORKER_MODULE);
        assert_eq!(cached_worker_module(&key), Some(WORKER_MODULE));

        // A node file that imports a package nobody installed fails with this
        // (`N8`). It says nothing about the worker the probe asked about, so
        // it neither evicts the answer nor buys a re-probe -- which, on every
        // start, would cost two interpreters and a second spawn and repair
        // nothing. A name that only starts with the worker's letters is not
        // the worker either.
        let artefact = concat!(
            "Traceback (most recent call last):\n",
            "  File \"nodes.py\", line 1, in <module>\n",
            "    import numpy\n",
            "ModuleNotFoundError: No module named 'numpy'\n"
        );
        assert!(!says_missing_module(artefact), "a user's own import is not a worker module");
        assert!(!says_missing_module("ModuleNotFoundError: No module named 'weave_stuck'\n"));
        assert!(!reprobe_after_failure(&python, Some(&path), artefact), "so it buys no re-probe");
        assert_eq!(cached_worker_module(&key), Some(WORKER_MODULE), "and the answer stays cached");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_probe_holds_no_cache_lock_and_outlives_its_budget_never() {
        let Some(python) = interpreter_or_skip() else { return };
        let dir = scratch("unlocked");
        // A worker module that takes a while to import.
        let slow = dir.join("site-packages").join("weave_node").join("worker.py");
        std::fs::create_dir_all(slow.parent().unwrap()).unwrap();
        std::fs::write(dir.join("site-packages").join("weave_node").join("__init__.py"), b"").unwrap();
        std::fs::write(&slow, b"import time\ntime.sleep(0.6)\n").unwrap();
        let path = dir.join("site-packages").into_os_string();

        // The probe runs outside the cache's lock: another interpreter does
        // not wait behind it (`D1`).
        let (began, started) = std::sync::mpsc::channel();
        let thread = {
            let (python, path) = (python.clone(), path.clone());
            std::thread::spawn(move || {
                began.send(()).unwrap();
                worker_module(&python, Some(&path))
            })
        };
        started.recv().unwrap();
        // How long the cache's lock takes to come free while the probe runs:
        // the whole probe, on an interpreter that is asked under it.
        let mut worst = Duration::ZERO;
        for _ in 0..10 {
            let at = Instant::now();
            let held = worker_modules().lock().unwrap_or_else(|e| e.into_inner());
            worst = worst.max(at.elapsed());
            drop(held);
            std::thread::sleep(Duration::from_millis(30));
        }
        assert_eq!(thread.join().unwrap(), WORKER_MODULE, "the slow module is the current one");
        assert!(
            worst < Duration::from_millis(300),
            "the cache's lock is not held across a probe: waited {worst:?}"
        );

        // A probe that blocks is killed at its deadline, not waited on.
        let stuck = dir.join("site-packages").join("weave_stuck.py");
        std::fs::write(&stuck, b"import time\ntime.sleep(30)\n").unwrap();
        let mut cmd = Command::new(&python);
        cmd.arg("-c")
            .arg("import weave_stuck")
            .env("PYTHONPATH", &path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let started = Instant::now();
        assert!(!probe(cmd, &python, "weave_stuck", Duration::from_millis(300)));
        assert!(started.elapsed() < Duration::from_secs(10), "the probe did not wait for the interpreter");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn spawns_of_one_interpreter_that_arrive_together_start_one_probe() {
        let Some(python) = interpreter_or_skip() else { return };
        let dir = scratch("in-flight");
        // A worker module slow enough that every spawn below is waiting while
        // the first probe runs, and that says how often it was imported.
        let package = dir.join("site-packages").join("weave_node");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("__init__.py"), b"").unwrap();
        std::fs::write(
            package.join("worker.py"),
            concat!(
                "import os, time\n",
                "here = os.path.dirname(os.path.abspath(__file__))\n",
                "with open(os.path.join(here, '..', '..', 'probes.txt'), 'a') as f:\n",
                "    f.write('x')\n",
                "time.sleep(0.4)\n",
            ),
        )
        .unwrap();
        let path = dir.join("site-packages").into_os_string();
        let counted = dir.join("probes.txt");

        // Eight spawns of the same interpreter at once: the map holds the
        // probe, not the answer, so the eight wait for one (`N9`) instead of
        // starting an interpreter each.
        let spawns: Vec<_> = (0..8)
            .map(|_| {
                let (python, path) = (python.clone(), path.clone());
                std::thread::spawn(move || worker_module(&python, Some(&path)))
            })
            .collect();
        for spawn in spawns {
            assert_eq!(spawn.join().unwrap(), WORKER_MODULE, "the module the probe found");
        }
        let probes = std::fs::read_to_string(&counted).map(|t| t.matches('x').count()).unwrap_or(0);
        assert_eq!(probes, 1, "eight spawns of one interpreter are one probe, not {probes}");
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
        assert_eq!(speaks(&hello("weave-node 1.1"), "weave-node 1.1"), Some((1, 1)));
        assert_eq!(speaks(&hello("weave-node 1.2"), "weave-node 1.1"), Some((1, 2)), "a minor only adds");
        assert_eq!(speaks(&hello("weave-node 1.2"), "weave-node 1.2-draft"), Some((1, 2)));
        assert_eq!(speaks(&hello("weave-node 1.1"), "weave-node 1.2-draft"), None, "too old");
        assert_eq!(speaks(&hello("weave-node 2.0"), "weave-node 2.0"), Some((2, 0)));
        assert_eq!(speaks(&hello("weave-node 2.1"), "weave-node 2.0"), Some((2, 1)), "a minor only adds");
        assert_eq!(speaks(&hello("weave-node 2.0"), "weave-node 1.1"), None, "another major");
        assert_eq!(speaks(&hello("weave-node 1.1"), "weave-node 2.0"), None, "too old");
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

    /// A reader that hands out *text* a line at a time, pausing *pause* before
    /// each line after the first: an interpreter whose traceback arrives in
    /// pieces, or (with `stuck`) one that says its line and then hangs with its
    /// stderr open.
    struct SlowLines {
        text: Vec<u8>,
        at: usize,
        served: usize,
        pause: Duration,
        stuck: bool,
    }

    impl SlowLines {
        fn new(text: &str, pause: Duration) -> SlowLines {
            SlowLines { text: text.as_bytes().to_vec(), at: 0, served: 0, pause, stuck: false }
        }

        /// One that writes *text* and never closes its stderr.
        fn stuck(text: &str) -> SlowLines {
            SlowLines { stuck: true, ..SlowLines::new(text, Duration::ZERO) }
        }
    }

    impl std::io::Read for SlowLines {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.at >= self.text.len() {
                if self.stuck {
                    std::thread::sleep(Duration::from_secs(30));
                }
                return Ok(0);
            }
            if self.served > 0 {
                std::thread::sleep(self.pause);
            }
            self.served += 1;
            let line = self.text[self.at..]
                .iter()
                .position(|b| *b == b'\n')
                .map_or(self.text.len(), |i| self.at + i + 1);
            let n = (line - self.at).min(buf.len());
            buf[..n].copy_from_slice(&self.text[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    #[test]
    fn a_start_failure_reads_a_slow_traceback_to_its_end() {
        // A traceback written a line at a time, 60 ms apart: later than the
        // 20 ms a fixed pause gave it. The reader's end is what `start_failure`
        // waits on, so the tail is whole however slow the flush (`P14`).
        let traceback = concat!(
            "Traceback (most recent call last):\n",
            "  File \"nodes.py\", line 1, in <module>\n",
            "ModuleNotFoundError: No module named 'weave_node'\n"
        );
        let tail = StderrTail::watch(SlowLines::new(traceback, Duration::from_millis(60)));
        tail.wait_for_end();
        assert_eq!(tail.text(), traceback, "the whole tail is read, not what a pause caught");
        assert!(says_missing_module(&tail.text()), "so the one re-probe N8 kept still fires");

        // An ended stream is not waited for again: a normal start pays nothing.
        let at = Instant::now();
        tail.wait_for_end();
        assert!(
            at.elapsed() < Duration::from_millis(50),
            "an ended stderr returns at once: {:?}",
            at.elapsed()
        );
    }

    #[test]
    fn a_stderr_that_never_ends_is_waited_for_but_not_forever() {
        // A worker that hangs with its stderr open: the wait gives up at
        // STDERR_EOF_TIMEOUT rather than hold the start for good, and keeps
        // what did arrive.
        let tail = StderrTail::watch(SlowLines::stuck("a line\n"));
        let at = Instant::now();
        tail.wait_for_end();
        let waited = at.elapsed();
        assert!(waited >= STDERR_EOF_TIMEOUT, "it waits as long as it may: {waited:?}");
        assert!(waited < STDERR_EOF_TIMEOUT * 6, "and gives up after it: {waited:?}");
        assert_eq!(tail.text(), "a line\n");
    }
}
