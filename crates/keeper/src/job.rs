//! A Windows "job" holds the agent and all it starts, so they end together, and also when this keeper ends in whatever way.

use std::{ffi::c_void, io, mem::{size_of, zeroed}, os::windows::io::AsRawHandle, process::Child, ptr::null};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    },
    System::Threading::GetCurrentProcess,
};

pub struct Job(HANDLE);
// The handle is only ever passed to Windows, which takes it from any thread.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}
impl Drop for Job {
    fn drop(&mut self) { unsafe { CloseHandle(self.0) }; }
}

impl Job {
    pub fn new() -> io::Result<Self> {
        unsafe {
            let job = CreateJobObjectW(null(), null());
            if job.is_null() { return Err(io::Error::last_os_error()); }
            let job = Self(job);
            let mut i: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            // Leaving is allowed for who asks for it. Else an engine or an app that an agent starts for the user would end with this chat.
            i.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
            ok(SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, (&raw const i).cast(), size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32))?;
            Ok(job)
        }
    }

    /// Puts this program itself in one, for as long as it runs. A child is in it from its very beginning, so it ends with this program also when that
    /// is ended before `take`: else the child would wait for its first step for good.
    pub fn hold_this_program() -> io::Result<()> {
        let job = Self::new()?;
        ok(unsafe { AssignProcessToJobObject(job.0, GetCurrentProcess()) })?;
        // Closing it would end this program.
        std::mem::forget(job);
        Ok(())
    }

    /// For a child made with `CREATE_SUSPENDED`: puts it in the job and only then lets it run, so nothing it starts escapes.
    pub fn take(&self, child: &Child) -> io::Result<()> {
        #[link(name = "ntdll", kind = "raw-dylib")]
        unsafe extern "system" {
            fn NtResumeProcess(process: *mut c_void) -> i32;
        }
        unsafe {
            ok(AssignProcessToJobObject(self.0, child.as_raw_handle()))?;
            match NtResumeProcess(child.as_raw_handle()) { s if s < 0 => Err(io::Error::other(format!("it doesn't run (0x{s:x})"))), _ => Ok(()) }
        }
    }

    pub fn end_all(&self) { unsafe { TerminateJobObject(self.0, 1) }; }
}

fn ok(answer: i32) -> io::Result<()> { if answer == 0 { Err(io::Error::last_os_error()) } else { Ok(()) } }
