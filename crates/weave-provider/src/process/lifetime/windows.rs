// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Create a child directly in its job. A host exit during process creation
//! cannot leave a running child between spawn and job assignment.
//!
//! The child is spawned suspended through `std::process::Command` (so the
//! command's own `current_dir`, environment and `env_clear` are honoured
//! exactly as the standard library resolves them), assigned to the job,
//! then resumed. A host exit before the job assignment leaves only a
//! suspended process, never a running one.

use std::fs::File;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};

const CREATE_SUSPENDED: u32 = 0x0000_0004;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtResumeProcess(process_handle: HANDLE) -> i32;
}

pub(in crate::process) type ChildInput = File;

pub(in crate::process) struct ManagedChild {
    child: Child,
    _job: OwnedHandle,
    pid: u32,
    pub stdin: Option<File>,
    pub stdout: Option<File>,
    pub stderr: Option<File>,
}

impl ManagedChild {
    pub fn id(&self) -> u32 {
        self.pid
    }

    pub fn kill(&mut self) -> io::Result<()> {
        self.child.kill()
    }

    pub fn try_wait(&mut self) -> io::Result<Option<std::process::ExitStatus>> {
        self.child.try_wait()
    }

    pub fn wait(&mut self) -> io::Result<std::process::ExitStatus> {
        self.child.wait()
    }
}

pub(in crate::process) fn spawn(mut command: Command, pipe_stderr: bool) -> io::Result<ManagedChild> {
    let job = job()?;
    // `CommandExt::creation_flags` replaces flags because `std::process::Command`
    // exposes no getter on Windows; callers of `lifetime::spawn` must not
    // pre-set custom creation flags (if needed later, pass them in to OR with
    // `CREATE_SUSPENDED`).
    command
        .creation_flags(CREATE_SUSPENDED)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(if pipe_stderr { Stdio::piped() } else { Stdio::inherit() });
    let mut child = command.spawn()?;
    let process = child.as_raw_handle();
    if let Err(error) = check(unsafe { AssignProcessToJobObject(job.as_raw_handle(), process) }) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    let status = unsafe { NtResumeProcess(process) };
    if status < 0 {
        let _ = child.kill();
        let _ = child.wait();
        return Err(io::Error::other(format!("could not resume the child process (NTSTATUS {status:#x})")));
    }
    let pid = child.id();
    let stdin = child.stdin.take().map(|input| File::from(OwnedHandle::from(input)));
    let stdout = child.stdout.take().map(|output| File::from(OwnedHandle::from(output)));
    let stderr = child.stderr.take().map(|errors| File::from(OwnedHandle::from(errors)));
    Ok(ManagedChild { child, _job: job, pid, stdin, stdout, stderr })
}

fn job() -> io::Result<OwnedHandle> {
    let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
    check(unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&limits) as u32,
        )
    })?;
    Ok(job)
}

fn check(result: i32) -> io::Result<()> {
    if result == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn run(command: Command) -> String {
        let mut child = spawn(command, false).expect("spawn");
        let mut out = String::new();
        child.stdout.take().expect("piped stdout").read_to_string(&mut out).expect("read stdout");
        let status = child.wait().expect("wait");
        assert!(status.success(), "{status}: {out}");
        out
    }

    #[test]
    fn spawn_honours_current_dir_and_env_clear() {
        let dir = std::env::temp_dir().join(format!("weave-windows-spawn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut cd = Command::new("cmd");
        cd.args(["/C", "cd"]);
        cd.current_dir(&dir).env_clear();
        let shown = run(cd);
        let want = dir.to_string_lossy().to_lowercase();
        assert!(shown.to_lowercase().contains(&want), "current_dir {want:?} not in {shown:?}");

        let mut set = Command::new("cmd");
        set.args(["/C", "set"]);
        set.env_clear().env("ONLY_VAR", "yes");
        let listed = run(set);
        assert!(listed.lines().any(|line| line == "ONLY_VAR=yes"), "{listed:?}");
        assert!(
            !listed.lines().any(|line| line.to_ascii_uppercase().starts_with("PATH=")),
            "env_clear inherited PATH: {listed:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
