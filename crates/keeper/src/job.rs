//! Windows "jobs". One holds the agent and all it starts, so they end together, and also when this keeper ends in whatever way. Another one holds the
//! agents of all keepers of an engine: together they get no more than so much memory, and what the user does goes first.
//!
//! The keeper itself is in neither. Under the limit it would end with its chat as soon as the agents have used up everything.

use crate::{programs::began, spawn::{Agent, Lines, Program}};
use loaf_core::ids::RunId;
use std::{fs, io, mem::{size_of, zeroed}, path::Path, ptr::{null, null_mut}, sync::Once};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ACCESS_DENIED, ERROR_COMMITMENT_LIMIT, HANDLE},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, OpenJobObjectW, JOB_OBJECT_LIMIT, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOB_OBJECT_LIMIT_PRIORITY_CLASS, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
        },
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::{BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess},
    },
};

/// What all agents of an engine share, also after it was started again (but see [`Together::job`]): the job goes on as long as one of its keepers does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Together { pub name: String, /** In bytes, all of them together. The newest keeper's counts. */ pub memory: u64, /** Its process, and when that began: Windows gives out the number again. */ pub engine: String }

impl Together {
    /// For this program, an engine that keeps its history in `data`. Another folder, another job.
    pub fn new(data: &Path, memory: u64) -> Self {
        // However it is written. The sum is written out here, because another version of the engine must come to the same name: Rust's own may change.
        let data = fs::canonicalize(data).unwrap_or_else(|_| data.into()).to_string_lossy().to_lowercase();
        let sum = data.bytes().fold(0xcbf2_9ce4_8422_2325, |h: u64, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
        Self { name: format!("loaf-agents-{sum:016x}"), memory, engine: format!("{}-{}", std::process::id(), began(unsafe { GetCurrentProcess() }).unwrap_or(0)) }
    }
    /// The job's name. `held`: the keeper is in a job itself. The first one of these puts the shared job inside of that, for good, and whoever joins it
    /// would end with that job. So the free ones stay among themselves, and so do the held ones of each engine: only those are in the same jobs for sure.
    /// The price: when a held engine starts again, its new agents have a limit of their own beside that of the old ones, until those end.
    /// Nobody can tell whether the new engine is in the same jobs as the old one, and a chat that ends with a stranger is worse than too much memory.
    pub fn job(&self, held: bool) -> String { if held { format!("{}-{}", self.name, self.engine) } else { self.name.clone() } }
}

/// Three quarters of the PC's memory, and at least 4 GB.
pub fn usual_memory() -> u64 {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    let all = if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 { 0 } else { m.ullTotalPhys };
    (all / 4 * 3).max(4 << 30)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Else a chat could come into the jobs of an engine that ended long ago, and end with them.
    #[test]
    fn a_held_engine_shares_with_no_other() {
        let t = Together::new("x".as_ref(), 1);
        assert_eq!(t, Together::new("x".as_ref(), 1), "all its keepers are told the same");
        let (pid, time) = t.engine.split_once('-').unwrap();
        assert_eq!(pid.parse(), Ok(std::process::id()));
        assert!(time.parse::<u64>().unwrap() > 0);
        let later = Together { engine: format!("{pid}-{time}1"), ..t.clone() };
        assert!(later.job(true) != t.job(true) && later.job(false) == t.job(false));
    }

    #[test]
    fn one_name_per_folder() {
        let dir = tempfile::tempdir().unwrap();
        let name = |p: &str| Together::new(p.as_ref(), 1).name;
        let path = dir.path().to_str().unwrap();
        assert_eq!(name(path), name(&path.to_uppercase()));
        assert_eq!(name(path), name(&format!("{path}\\.\\")));
        assert_ne!(name(path), name(&format!("{path}\\other")));
        // Never changes: an engine of another version must find the job of the one before.
        assert_eq!(name(r"no:such\Folder"), "loaf-agents-44cf37cccf04d401");
    }
}
