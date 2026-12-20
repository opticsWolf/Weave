// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

use std::io;
use std::ops::{Deref, DerefMut};
use std::process::{Child, Command};

pub(super) struct ManagedChild {
    child: Child,
    #[cfg(windows)]
    _job: std::os::windows::io::OwnedHandle,
}

impl Deref for ManagedChild {
    type Target = Child;

    fn deref(&self) -> &Child {
        &self.child
    }
}

impl DerefMut for ManagedChild {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(super) fn spawn(mut command: Command) -> io::Result<ManagedChild> {
    Ok(ManagedChild { child: command.spawn()? })
}

#[cfg(target_os = "linux")]
pub(super) fn spawn(mut command: Command) -> io::Result<ManagedChild> {
    use std::os::unix::process::CommandExt;
    use std::sync::{mpsc, OnceLock};

    // Linux monitors the thread that forks, so launch from a thread whose life
    // spans the host, even when the caller belongs to a short-lived job.
    type Request = (Command, mpsc::SyncSender<io::Result<Child>>);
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
    Ok(ManagedChild { child: child.recv().map_err(io::Error::other)?? })
}

#[cfg(windows)]
pub(super) fn spawn(mut command: Command) -> io::Result<ManagedChild> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
    };

    // The job handle is owned by the host and never inherited. The direct
    // child joins it, and its own children automatically break away.
    let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
    let configured = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&limits) as u32,
        )
    };
    if configured == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut child = command.spawn()?;
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0 {
        let error = io::Error::last_os_error();
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    Ok(ManagedChild { child, _job: job })
}
