// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(not(windows))]
use std::{io, process::Command};

#[cfg(not(windows))]
pub(super) use std::process::{Child as ManagedChild, ChildStdin as ChildInput};
#[cfg(windows)]
pub(super) use windows::{spawn, ChildInput, ManagedChild};
#[cfg(windows)]
mod windows;

#[cfg(not(any(windows, target_os = "linux")))]
pub(super) fn spawn(mut command: Command, _pipe_stderr: bool) -> io::Result<ManagedChild> {
    command.spawn()
}

#[cfg(target_os = "linux")]
pub(super) fn spawn(mut command: Command, _pipe_stderr: bool) -> io::Result<ManagedChild> {
    use std::os::unix::process::CommandExt;
    use std::sync::{mpsc, OnceLock};

    // Linux monitors the thread that forks, so launch from a thread whose life
    // spans the host, even when the caller belongs to a short-lived job.
    type Request = (Command, mpsc::SyncSender<io::Result<ManagedChild>>);
    static LAUNCHER: OnceLock<Result<mpsc::Sender<Request>, String>> = OnceLock::new();
    let launcher = LAUNCHER.get_or_init(|| {
        let (sender, inbox) = mpsc::channel::<Request>();
        std::thread::Builder::new()
            .name("weave-plugin-launcher".into())
            .spawn(move || {
                while let Ok((mut command, reply)) = inbox.recv() {
                    if let Err(mpsc::SendError(Ok(mut child))) = reply.send(command.spawn()) {
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(sender)
    });
    let launcher = launcher.as_ref().map_err(|error| io::Error::other(error.clone()))?;
    let host = std::process::id();
    // The pre-exec hook calls only async-signal-safe syscalls and checks the
    // parent again after installing the signal to cover a concurrent death.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() as u32 != host {
                libc::_exit(125);
            }
            Ok(())
        });
    }
    let (reply, child) = mpsc::sync_channel(0);
    launcher.send((command, reply)).map_err(io::Error::other)?;
    child.recv().map_err(io::Error::other)?
}
