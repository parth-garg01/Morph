//! Windows process control: a Job Object per run.
//!
//! The child starts suspended, joins a job created with
//! `KILL_ON_JOB_CLOSE`, and only then resumes, so every process it ever
//! starts is in the job. Terminating the job ends the whole tree, and if
//! Morph itself dies the job handle closes and Windows kills the tree.
//! (`taskkill /T` misses grandchildren whose parent already exited.)
#![allow(unsafe_code)]

use std::os::windows::io::AsRawHandle;
use std::process::Child;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
    TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

/// `CREATE_SUSPENDED | CREATE_NEW_PROCESS_GROUP`, for `CommandExt::creation_flags`.
pub const SPAWN_FLAGS: u32 = 0x0000_0004 | 0x0000_0200;

/// A job that owns one run's process tree.
pub struct Job(HANDLE);

// SAFETY: a job handle may be used from any thread.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

impl Job {
    /// Create the job and put the (suspended) child in it, then resume it.
    pub fn adopt(child: &Child) -> std::io::Result<Self> {
        // SAFETY: plain Win32 calls on handles we own; every pointer passed
        // points to a live, correctly sized local value.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let job = Job(job);
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                return Err(std::io::Error::last_os_error());
            }
            if AssignProcessToJobObject(job.0, child.as_raw_handle() as HANDLE) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            resume_threads(child.id());
            Ok(job)
        }
    }

    /// End every process in the job.
    pub fn terminate(&self) {
        // SAFETY: the handle is valid for the job's lifetime.
        unsafe {
            TerminateJobObject(self.0, 1);
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: closing our own handle once. With KILL_ON_JOB_CLOSE this
        // also ends anything still running in the job.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// Resume every thread of a process that was created suspended.
unsafe fn resume_threads(pid: u32) {
    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
    if snap == INVALID_HANDLE_VALUE {
        return;
    }
    let mut entry: THREADENTRY32 = std::mem::zeroed();
    entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
    let mut ok = Thread32First(snap, &mut entry);
    while ok != 0 {
        if entry.th32OwnerProcessID == pid {
            let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
            if !thread.is_null() {
                ResumeThread(thread);
                CloseHandle(thread);
            }
        }
        ok = Thread32Next(snap, &mut entry);
    }
    CloseHandle(snap);
}
