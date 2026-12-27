//! A Windows "job" holds the agent and all it starts, so they end together, and also when this keeper ends in whatever way.

use std::{ffi::c_void, io, mem::{size_of, zeroed}, os::windows::io::AsRawHandle, process::Child, ptr::{null, null_mut}, sync::Once};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        IsProcessInJob, OpenJobObjectW, SetInformationJobObject, TerminateJobObject,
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

/// `JOB_OBJECT_QUERY`: only to see that it is there.
const QUERY: u32 = 4;
fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }
fn own_name(pid: u32) -> String { format!("loaf-keeper-{pid}-was-free") }
/// Whether the only job of this keeper is the one it made for itself.
pub(crate) fn only_its_own(pid: u32) -> bool {
    let job = unsafe { OpenJobObjectW(QUERY, 0, wide(&own_name(pid)).as_ptr()) };
    !job.is_null() && { unsafe { CloseHandle(job) }; true }
}

impl Job {
    // Leaving is allowed for who asks for it. Else an engine or an app that an agent starts for the user would end with this chat.
    pub fn new() -> io::Result<Self> { Self::make(None, JOB_OBJECT_LIMIT_BREAKAWAY_OK) }
    fn make(name: Option<&str>, more: u32) -> io::Result<Self> {
        let name = name.map(wide);
        unsafe {
            let job = CreateJobObjectW(null(), name.as_ref().map_or(null(), |n| n.as_ptr()));
            if job.is_null() { return Err(io::Error::last_os_error()); }
            let job = Self(job);
            let mut i: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            i.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | more;
            ok(SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, (&raw const i).cast(), size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32))?;
            Ok(job)
        }
    }

    /// Puts this program itself in one, for as long as it runs. A child is in it from its very beginning, so it ends with this program also when that
    /// is ended before `take`: else the child would wait for its first step for good.
    pub fn hold_this_program() -> io::Result<()> {
        // Whoever started it may only now come to ask whether it is in a job. The name says that this one is its only one.
        let mut in_job = 0;
        let free = unsafe { IsProcessInJob(GetCurrentProcess(), null_mut(), &mut in_job) } != 0 && in_job == 0;
        Self::make(free.then(|| own_name(std::process::id())).as_deref(), JOB_OBJECT_LIMIT_BREAKAWAY_OK)?.hold_me()
    }
    fn hold_me(self) -> io::Result<()> {
        ok(unsafe { AssignProcessToJobObject(self.0, GetCurrentProcess()) })?;
        // Closing it would end this program.
        std::mem::forget(self);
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

/// For tests and trials: all this program starts from now on, keepers and their agents too, ends with it, however it ends. No keeper can go free then.
pub fn hold_all_for_a_test() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| Job::make(None, 0).and_then(Job::hold_me).expect("a job for what this test starts"));
}

fn ok(answer: i32) -> io::Result<()> { if answer == 0 { Err(io::Error::last_os_error()) } else { Ok(()) } }
