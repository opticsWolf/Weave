// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Graphs whose nodes are still Qt node classes (V6 nodes): only a Qt
//! canvas builds those, so the window opens them on one, offscreen, in a
//! Python process of its own (`python -m weave.control serve --canvas`,
//! `weave.control.canvas_host`), and talks to it over TCP as `--connect`
//! does. [`QtHost::start`] starts that host and waits for its address;
//! `weave-gpui --legacy` does this for the window. The host stops once
//! the window has gone (or when the [`QtHost`] is dropped).
//!
//! Until M4 converts these nodes.

use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// What the host prints, with its address, once it listens
/// (`weave.control.canvas_host.LISTENING`).
pub const LISTENING: &str = "weave-control: listening on";

/// How long the host may take to start (Qt, the node suites).
pub const START_TIMEOUT: Duration = Duration::from_secs(120);

/// What to start the host with.
#[derive(Clone, Debug, Default)]
pub struct HostOptions {
    /// The interpreter: one with PySide6, `weave_rs` and Weave.
    pub python: OsString,
    /// Modules to import for their node classes (`--load`), besides
    /// Weave's own suites.
    pub load: Vec<String>,
    /// Plugin roots the host serves `plugins.*` over.
    pub plugins: Vec<std::path::PathBuf>,
    pub project: Option<std::path::PathBuf>,
    pub grant_new: bool,
    /// The folder it runs in (`python -m` imports from it too: a checkout
    /// of Weave there is the one it runs); by default this process's.
    pub dir: Option<std::path::PathBuf>,
}

impl HostOptions {
    /// The interpreter from *explicit* (`--python`), else `$WEAVE_PYTHON`,
    /// else `python` on `PATH`.
    pub fn python_from(explicit: Option<std::path::PathBuf>) -> OsString {
        explicit
            .map(Into::into)
            .or_else(|| std::env::var_os("WEAVE_PYTHON"))
            .unwrap_or_else(|| "python".into())
    }

    /// The host's command line after the interpreter.
    pub fn args(&self) -> Vec<OsString> {
        let mut a: Vec<OsString> = ["-m", "weave.control", "serve", "--canvas", "--bundled"].map(Into::into).to_vec();
        for m in &self.load {
            a.extend(["--load".into(), m.into()]);
        }
        for r in &self.plugins {
            a.extend(["--plugins".into(), r.into()]);
        }
        if let Some(p) = &self.project {
            a.extend(["--project".into(), p.into()]);
        }
        if self.grant_new {
            a.push("--grant-new".into());
        }
        a
    }
}

/// The address in one of the host's lines, if it is the one saying so.
pub fn listening_address(line: &str) -> Option<&str> {
    line.trim().strip_prefix(LISTENING).map(str::trim).filter(|a| !a.is_empty())
}

/// A running Qt-canvas host.
pub struct QtHost {
    child: Child,
    /// Where it listens (`HOST:PORT`).
    pub addr: String,
}

impl QtHost {
    /// Start a host and wait (up to [`START_TIMEOUT`]) until it listens.
    /// What it printed before failing is in the error.
    pub fn start(options: &HostOptions) -> Result<QtHost, String> {
        let python = options.python.to_string_lossy().into_owned();
        let mut command = Command::new(&options.python);
        if let Some(dir) = &options.dir {
            command.current_dir(dir);
        }
        let mut child = command
            .args(options.args())
            .env("QT_QPA_PLATFORM", "offscreen")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start {python}: {e}"))?;
        let stderr = child.stderr.take().expect("piped");
        // One thread reads the host's standard error for as long as it
        // runs (a pipe left unread would stop it once full): the address,
        // then the rest, dropped.
        let (tx, rx) = mpsc::channel::<Result<String, String>>();
        std::thread::spawn(move || {
            let mut tail: Vec<String> = Vec::new();
            let mut lines = BufReader::new(stderr).lines();
            for line in lines.by_ref() {
                let Ok(line) = line else { break };
                if let Some(addr) = listening_address(&line) {
                    let _ = tx.send(Ok(addr.to_string()));
                    for _ in lines.by_ref() {}
                    return;
                }
                tail.push(line);
                if tail.len() > 20 {
                    tail.remove(0);
                }
            }
            let _ = tx.send(Err(tail.join("\n")));
        });
        let fail = |child: &mut Child, why: String| {
            let _ = child.kill();
            let _ = child.wait();
            why
        };
        match rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(addr)) => Ok(QtHost { child, addr }),
            Ok(Err(tail)) => Err(fail(&mut child, format!("the Qt canvas host ({python}) stopped before it listened:\n{tail}"))),
            Err(_) => Err(fail(&mut child, format!("the Qt canvas host ({python}) did not listen within {}s", START_TIMEOUT.as_secs()))),
        }
    }

    /// Whether it still runs.
    pub fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Wait up to *timeout* for it to stop on its own (it does once its
    /// last client has gone); whether it did.
    pub fn wait_exit(&mut self, timeout: Duration) -> bool {
        let until = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < until {
            if !self.running() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }
}

impl Drop for QtHost {
    fn drop(&mut self) {
        if self.running() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hosts_command_line_and_address_line() {
        let o = HostOptions {
            python: "py".into(),
            load: vec!["weave.plugins.silk".into()],
            plugins: vec!["sets".into()],
            project: None,
            grant_new: true,
            dir: None,
        };
        let args: Vec<String> = o.args().iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(
            args,
            ["-m", "weave.control", "serve", "--canvas", "--bundled", "--load", "weave.plugins.silk", "--plugins", "sets", "--grant-new"]
        );
        assert_eq!(listening_address("weave-control: listening on 127.0.0.1:5000\r\n"), Some("127.0.0.1:5000"));
        assert_eq!(listening_address("RuntimeWarning: listening on"), None);
    }
}
