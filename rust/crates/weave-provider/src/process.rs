// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The child-process provider: a kernel crate built as an executable that
//! speaks `process.md` (weave-node 1.1) over a pipe.
//!
//! Crash-isolated: a kernel that crashes takes its process down, not
//! Weave. The compute fails with the exit status and the next one starts a
//! new process. Several evaluations run at once, each in a process of its
//! own (idle processes are kept for the next). Large arrays travel through
//! shared memory (see [`weave_node::wire`]). A reload starts the new
//! build's processes from a versioned copy and stops the old ones once
//! their last evaluation ends.
//!
//! **Python workers** (P5). An artefact that is a `.py` file is a Python
//! node file: each process is `python -m weave.sdk.worker FILE`, run by the
//! interpreter [`set_python`] names (Weave's own, when Python starts the
//! host; else `$WEAVE_PYTHON`, else `python3`). It runs the file where it
//! is, so it can import its neighbours, and a reload starts new processes
//! on the file as it is then -- Python's only safe reload. A worker holds
//! one thread of the budget (the GIL).

use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value as Json};
use weave_core::declaration::Declaration;
use weave_node::wire::{self, Outgoing};
use weave_node::{Host, Value};

use crate::backend::{read_declarations, versioned_copy, Backend};

type Frame = (Json, Vec<u8>);

/// The interpreter (and `PYTHONPATH`) Python workers run with.
static PYTHON: std::sync::RwLock<Option<(PathBuf, Option<std::ffi::OsString>)>> = std::sync::RwLock::new(None);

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
    (std::env::var_os("WEAVE_PYTHON").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(DEFAULT_PYTHON)), None)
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

/// The revision `weave.sdk.worker` speaks (its `REVISION`).
pub const WORKER_REVISION: &str = "weave-node 1.1";

/// Whether *path* is a Python node file (served by `weave.sdk.worker`).
pub fn is_python(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "py")
}

struct Worker {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    frames: Receiver<Frame>,
    pid: u32,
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
    threads: usize,
    declarations: Vec<Declaration>,
    idle: Mutex<Vec<Worker>>,
}

impl ProcessBackend {
    /// Start the executable at *path* (a copy of it) for contract
    /// *revision*, with a thread allowance of *threads*, and read its kinds.
    pub fn open(path: &Path, revision: &str, threads: usize) -> Result<ProcessBackend, String> {
        let py = is_python(path);
        let exe = if py {
            std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?
        } else {
            versioned_copy(path)?
        };
        let mut b = ProcessBackend {
            source: path.to_path_buf(),
            exe,
            revision: revision.to_string(),
            threads: if py { 1 } else { threads.max(1) },
            declarations: Vec::new(),
            idle: Mutex::new(Vec::new()),
        };
        let mut w = b.spawn()?;
        w.send(&json!({"op": "describe"}), &[])?;
        let (header, _) = Self::wait(&mut w, None)?;
        if header["op"] != "declarations" {
            return Err(format!("describe: {header}"));
        }
        b.declarations = read_declarations(&header["declarations"].to_string(), "process")?;
        b.idle.lock().unwrap().push(w);
        Ok(b)
    }

    fn command(&self) -> Command {
        if !is_python(&self.exe) {
            return Command::new(&self.exe);
        }
        let (python, path) = python();
        let mut cmd = Command::new(python);
        cmd.args(["-m", "weave.sdk.worker"]).arg(&self.exe);
        if let Some(path) = path {
            cmd.env("PYTHONPATH", path);
        }
        cmd.env("PYTHONUNBUFFERED", "1");
        // No .pyc files: a worker restarted on a rewritten neighbour module
        // must read its source, not a cache written a moment before.
        cmd.env("PYTHONDONTWRITEBYTECODE", "1");
        cmd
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
        let mut w = Worker { child, stdin, frames, pid };
        let hello = match w.recv(Duration::from_secs(30))? {
            Some((h, _)) => h,
            None => {
                let _ = w.child.kill();
                return Err(format!("{} sent no hello within 30 s", self.source.display()));
            }
        };
        let built = hello["revision"].as_str().unwrap_or("");
        if hello["op"] != "hello" || built != self.revision.trim_end_matches("-draft") {
            w.stop();
            return Err(format!("the process says {hello}; its manifest entry says {}", self.revision));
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
                    ("progress", Some(h)) => h.progress(header["done"].as_f64().unwrap_or(0.0) as f32),
                    ("set_state", Some(h)) => h.set_state(header["state"].as_str().unwrap_or("")),
                    ("status" | "progress" | "set_state", None) => {}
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
        let mut w = self.take()?;
        let reply = w.send(header, payload).and_then(|_| Self::wait(&mut w, host));
        match reply {
            Ok(frame) => {
                self.give_back(w);
                Ok(frame)
            }
            Err(e) => {
                // A dead or confused process is not reused.
                let _ = w.child.kill();
                let _ = w.child.wait();
                Err(e)
            }
        }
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
        for w in idle {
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
        let header = json!({"op": "compute", "kind": kind, "inputs": values, "params": params, "state": state});
        let reply = self.request(&header, &out.payload, Some(host));
        // The process mapped and unlinked what it read; a file left over is
        // one it never got to.
        out.discard();
        let (header, payload) = reply?;
        match header["op"].as_str() {
            Some("result") => wire::read_values(&header["outputs"], &payload),
            Some("error") => Err(header["message"].as_str().unwrap_or("the kernel failed").to_string()),
            _ => Err(format!("compute: {header}")),
        }
    }

    fn migrate(&self, kind: &str, from: u32, state: &str) -> Result<String, String> {
        let (header, _) = self.request(&json!({"op": "migrate", "kind": kind, "from": from, "state": state}), &[], None)?;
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

    #[test]
    fn a_py_artefact_is_a_python_worker_run_by_the_named_interpreter() {
        assert!(is_python(Path::new("set/nodes.py")) && !is_python(Path::new("set/bin/kernels")));
        set_python(PathBuf::from("/opt/python/bin/python3"), Some("/a:/b".into()));
        let (exe, path) = python();
        assert_eq!(exe, PathBuf::from("/opt/python/bin/python3"));
        assert_eq!(path.as_deref(), Some(std::ffi::OsStr::new("/a:/b")));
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
