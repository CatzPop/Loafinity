//! Windows "jobs". One holds the agent and all it starts, so they end together, and also when this keeper ends in whatever way. Another one holds the
//! agents of all keepers of an engine: together they get no more than so much memory, and what the user does goes first.
//!
//! The keeper itself is in neither. Under the limit it would end with its chat as soon as the agents have used up everything.

use crate::{spawn::{Agent, Lines, Program}, together::Together};
use loaf_core::ids::RunId;
use std::{io, mem::{size_of, zeroed}, ptr::{null, null_mut}, sync::Once};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ACCESS_DENIED, ERROR_COMMITMENT_LIMIT, HANDLE},
    System::{
        Console::SetConsoleCtrlHandler,
        Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode},
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, OpenJobObjectW, JOB_OBJECT_LIMIT, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOB_OBJECT_LIMIT_PRIORITY_CLASS, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
        },
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::{BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess},
    },
};

/// The PC's memory in bytes; 0: not known.
pub(crate) fn all_memory() -> u64 {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 { 0 } else { m.ullTotalPhys }
}

/// Before anything else, and for the agent too, which inherits it.
pub(crate) fn settle() {
    // Windows would show a message when an agent crashes.
    unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
    // Whoever started us may have switched Ctrl+C off. The agent couldn't stop what it runs that way.
    unsafe { SetConsoleCtrlHandler(None, 0) };
}

/// The job that holds the agent of this run and all it starts. An engine of another version looks for it, so this never changes.
pub(crate) fn own_job(run: RunId) -> String { format!("loaf-agent-{run}") }

pub(crate) struct Job(pub HANDLE);
// The handle is only ever passed to Windows, which takes it from any thread.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}
impl Drop for Job {
    fn drop(&mut self) { unsafe { CloseHandle(self.0) }; }
}

impl Job {
    /// With a name: the one that is there, if there is one.
    fn new(name: Option<&str>) -> io::Result<Self> {
        let name: Option<Vec<u16>> = name.map(|n| n.encode_utf16().chain([0]).collect());
        let job = unsafe { CreateJobObjectW(null(), name.as_ref().map_or(null(), |n| n.as_ptr())) };
        if job.is_null() { Err(io::Error::last_os_error()) } else { Ok(Self(job)) }
    }
    /// Only to look what is in it. Not held for long: what is in it ends when its last holder is gone, and that is to be the keeper.
    pub fn open(name: &str) -> io::Result<Self> {
        const JOB_OBJECT_QUERY: u32 = 4;
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let job = unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, 0, name.as_ptr()) };
        if job.is_null() { Err(io::Error::last_os_error()) } else { Ok(Self(job)) }
    }
    fn set(self, flags: JOB_OBJECT_LIMIT, memory: Option<u64>) -> io::Result<Self> { self.change(flags, memory).map(|()| self) }
    fn change(&self, flags: JOB_OBJECT_LIMIT, memory: Option<u64>) -> io::Result<()> {
        unsafe {
            let mut i: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            i.BasicLimitInformation.LimitFlags = flags;
            if let Some(m) = memory {
                i.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_PRIORITY_CLASS;
                i.BasicLimitInformation.PriorityClass = BELOW_NORMAL_PRIORITY_CLASS;
                i.JobMemoryLimit = usize::try_from(m).unwrap_or(usize::MAX);
            }
            ok(SetInformationJobObject(self.0, JobObjectExtendedLimitInformation, (&raw const i).cast(), size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32))
        }
    }
}

// Leaving is allowed for who asks for it. Else an engine or an app that an agent starts for the user would end with this chat.
const OWN: JOB_OBJECT_LIMIT = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;

/// The jobs an agent is born in.
pub(crate) struct Jobs { own: Job, /** Held as long as this keeper lives: with its last holder its name goes too. */ shared: Option<Job>, memory: Option<u64> }

impl Jobs {
    pub fn new(run: RunId, together: Option<&Together>) -> io::Result<Self> {
        let memory = together.map(|t| t.memory);
        // Never ends what is in it: other chats are.
        let shared = together.and_then(|t| Job::new(Some(&t.job(in_a_job()))).and_then(|j| j.set(JOB_OBJECT_LIMIT_BREAKAWAY_OK, memory)).ok());
        let jobs = Self { own: Job::new(Some(&own_job(run)))?.set(OWN, None)?, shared, memory };
        if jobs.shared.is_none() { jobs.limit_own(); }
        Ok(jobs)
    }

    /// The agent is in them from its very beginning. So it ends with this keeper, also when that is ended before the agent's first step.
    pub fn start(&self, p: &Program) -> io::Result<(Agent, Lines)> {
        if let Some(shared) = &self.shared {
            // From the outside in.
            match p.start(&[shared.0, self.own.0]) {
                // The shared one lies in another job than this keeper, or the program itself may not be started: that is found out here again.
                Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => self.limit_own(),
                r => return r,
            }
        }
        p.start(&[self.own.0])
    }

    /// Who can't be in the shared one gets the same limits for itself alone. A chat without them is better than none.
    fn limit_own(&self) { if self.memory.is_some() { self.own.change(OWN, self.memory).ok(); } }

    /// For people. Windows itself would talk of its paging file.
    pub fn why_not(&self, e: &io::Error) -> String {
        match self.memory {
            Some(m) if e.raw_os_error() == Some(ERROR_COMMITMENT_LIMIT as i32) => format!("there is no memory left for another agent (all of them together may take {} MB)", m >> 20),
            _ => e.to_string(),
        }
    }

    pub fn end_all(&self) { unsafe { TerminateJobObject(self.own.0, 1) }; }

    /// After the agent has ended: what it started and left behind goes too. Its code.
    pub fn over(&self, agent: &Agent) -> Option<i32> { self.end_all(); agent.code() }
}

fn in_a_job() -> bool {
    let mut held = 0;
    unsafe { IsProcessInJob(GetCurrentProcess(), null_mut(), &mut held) == 0 || held != 0 }
}

/// For tests and trials: all this program starts from now on, keepers and their agents too, ends with it, however it ends. No keeper can go free then.
pub fn hold_all_for_a_test() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let job = Job::new(None).and_then(|j| j.set(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, None)).expect("a job for what this test starts");
        ok(unsafe { AssignProcessToJobObject(job.0, GetCurrentProcess()) }).expect("this test is in it");
        // Closing it would end this program.
        std::mem::forget(job);
    });
}

pub(crate) fn ok(answer: i32) -> io::Result<()> { if answer == 0 { Err(io::Error::last_os_error()) } else { Ok(()) } }
