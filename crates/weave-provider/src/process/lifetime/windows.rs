// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Create a child directly in its job. A host exit during process creation
//! cannot leave a running child between spawn and job assignment.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::marker::PhantomData;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::ExitStatusExt;
use std::process::{Command, ExitStatus};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    DuplicateHandle, SetHandleInformation, DUPLICATE_SAME_ACCESS, HANDLE, HANDLE_FLAG_INHERIT,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess, GetExitCodeProcess,
    InitializeProcThreadAttributeList, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
    CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, INFINITE, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
    STARTF_USESTDHANDLES, STARTUPINFOEXW,
};

pub(in crate::process) type ChildInput = File;

pub(in crate::process) struct ManagedChild {
    process: OwnedHandle,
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

    pub fn kill(&self) -> io::Result<()> {
        check(unsafe { TerminateProcess(self.process.as_raw_handle(), 1) })
    }

    pub fn try_wait(&self) -> io::Result<Option<ExitStatus>> {
        self.wait_for(0)
    }

    pub fn wait(&self) -> io::Result<ExitStatus> {
        self.wait_for(INFINITE)?.ok_or_else(|| io::Error::other("process wait timed out"))
    }

    fn wait_for(&self, timeout: u32) -> io::Result<Option<ExitStatus>> {
        match unsafe { WaitForSingleObject(self.process.as_raw_handle(), timeout) } {
            WAIT_OBJECT_0 => {
                let mut code = 0;
                check(unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) })?;
                Ok(Some(ExitStatus::from_raw(code)))
            }
            WAIT_TIMEOUT => Ok(None),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

pub(in crate::process) fn spawn(command: Command, pipe_stderr: bool) -> io::Result<ManagedChild> {
    let job = job()?;
    let (child_in, parent_in) = pipe(false)?;
    let (parent_out, child_out) = pipe(true)?;
    let (parent_err, child_err) = if pipe_stderr {
        let (parent, child) = pipe(true)?;
        (Some(parent), child)
    } else {
        (None, inherit_stderr()?)
    };
    let jobs = [job.as_raw_handle()];
    let inherited = [child_in.as_raw_handle(), child_out.as_raw_handle(), child_err.as_raw_handle()];
    let attributes = Attributes::new(&jobs, &inherited)?;
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = std::mem::size_of_val(&startup) as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    [startup.StartupInfo.hStdInput, startup.StartupInfo.hStdOutput, startup.StartupInfo.hStdError] =
        inherited;
    startup.lpAttributeList = attributes.ptr;
    let mut process = PROCESS_INFORMATION::default();
    let mut arguments = command_line(&command)?;
    let environment = environment(&command);
    check(unsafe {
        CreateProcessW(
            null(),
            arguments.as_mut_ptr(),
            null(),
            null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
            environment.as_ptr().cast(),
            null(),
            &startup.StartupInfo,
            &mut process,
        )
    })?;
    let process_handle = unsafe { OwnedHandle::from_raw_handle(process.hProcess) };
    drop(unsafe { OwnedHandle::from_raw_handle(process.hThread) });
    Ok(ManagedChild {
        process: process_handle,
        _job: job,
        pid: process.dwProcessId,
        stdin: Some(parent_in.into()),
        stdout: Some(parent_out.into()),
        stderr: parent_err.map(File::from),
    })
}

fn job() -> io::Result<OwnedHandle> {
    let raw = unsafe { CreateJobObjectW(null(), null()) };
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

fn pipe(parent_reads: bool) -> io::Result<(OwnedHandle, OwnedHandle)> {
    let mut read = null_mut();
    let mut write = null_mut();
    let inherit = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    check(unsafe { CreatePipe(&mut read, &mut write, &inherit, 0) })?;
    let read = unsafe { OwnedHandle::from_raw_handle(read) };
    let write = unsafe { OwnedHandle::from_raw_handle(write) };
    let parent = if parent_reads { &read } else { &write };
    check(unsafe { SetHandleInformation(parent.as_raw_handle(), HANDLE_FLAG_INHERIT, 0) })?;
    Ok((read, write))
}

fn inherit_stderr() -> io::Result<OwnedHandle> {
    let stderr = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    let null_file;
    let stderr = if stderr.is_null() || stderr == INVALID_HANDLE_VALUE {
        null_file = OpenOptions::new().write(true).open("NUL")?;
        null_file.as_raw_handle()
    } else {
        stderr
    };
    let this = unsafe { GetCurrentProcess() };
    let mut duplicate = null_mut();
    check(unsafe { DuplicateHandle(this, stderr, this, &mut duplicate, 0, 1, DUPLICATE_SAME_ACCESS) })?;
    Ok(unsafe { OwnedHandle::from_raw_handle(duplicate) })
}

struct Attributes<'a> {
    _storage: Vec<usize>,
    _handles: PhantomData<&'a [HANDLE]>,
    ptr: LPPROC_THREAD_ATTRIBUTE_LIST,
}

impl<'a> Attributes<'a> {
    fn new(jobs: &'a [HANDLE], inherited: &'a [HANDLE]) -> io::Result<Self> {
        let mut bytes = 0;
        // The size query is expected to return ERROR_INSUFFICIENT_BUFFER.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes) };
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![0usize; bytes.div_ceil(std::mem::size_of::<usize>())];
        let ptr = storage.as_mut_ptr().cast();
        check(unsafe { InitializeProcThreadAttributeList(ptr, 2, 0, &mut bytes) })?;
        let list = Self { _storage: storage, _handles: PhantomData, ptr };
        list.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, jobs)?;
        list.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, inherited)?;
        Ok(list)
    }

    fn set(&self, attribute: u32, handles: &'a [HANDLE]) -> io::Result<()> {
        check(unsafe {
            UpdateProcThreadAttribute(
                self.ptr,
                0,
                attribute as usize,
                handles.as_ptr().cast(),
                std::mem::size_of_val(handles),
                null_mut(),
                null(),
            )
        })
    }
}

impl Drop for Attributes<'_> {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.ptr) };
    }
}

fn command_line(command: &Command) -> io::Result<Vec<u16>> {
    const QUOTE: u16 = b'"' as u16;
    const SLASH: u16 = b'\\' as u16;
    let mut quoted = Vec::new();
    for argument in std::iter::once(command.get_program()).chain(command.get_args()) {
        if !quoted.is_empty() {
            quoted.push(b' ' as u16);
        }
        quoted.push(QUOTE);
        let mut slashes = 0;
        for unit in argument.encode_wide() {
            match unit {
                0 => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "a process argument contains NUL",
                    ))
                }
                SLASH => slashes += 1,
                _ => {
                    if unit == QUOTE {
                        slashes = 2 * slashes + 1;
                    }
                    quoted.resize(quoted.len() + slashes, SLASH);
                    slashes = 0;
                    quoted.push(unit);
                }
            }
        }
        quoted.resize(quoted.len() + 2 * slashes, SLASH);
        quoted.push(QUOTE);
    }
    quoted.push(0);
    Ok(quoted)
}

fn environment(command: &Command) -> Vec<u16> {
    let key = |name: &OsStr| name.to_string_lossy().to_uppercase();
    let mut inherited =
        std::env::vars_os().map(|(name, value)| (key(&name), (name, value))).collect::<BTreeMap<_, _>>();
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => {
                inherited.insert(key(name), (name.to_owned(), value.to_owned()));
            }
            None => {
                inherited.remove(&key(name));
            }
        }
    }
    let mut block = Vec::new();
    for (name, value) in inherited.into_values() {
        block.extend(name.encode_wide());
        block.push(b'=' as u16);
        block.extend(value.encode_wide());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
