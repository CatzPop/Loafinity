//! Mac and Linux: the agent and all it starts end together, and also when this keeper ends in whatever way.
//!
//! Nothing here holds a tree of programs together as a Windows "job" does. So beside each keeper runs a watcher: a copy of the keeper that `fork` makes
//! before there is a second thread. It has one open file, the end of a line from the keeper, and closes all others: also the lock of the name the keeper
//! listens on. The agent writes its number into that line before it runs. When the line closes the keeper is gone, and the watcher ends what is left.
//!
//! What this can't do: whoever kills the watcher too, by force, keeps the agent. It then only gets the end of its input, and has to end by itself.

use crate::{procs::end_tree, spawn::{Agent, Lines, Program, close_files_but, ok, usual_signals}, together::Together};
use loaf_core::ids::RunId;
use std::{env, fs::File, io::{self, Read, Write}, os::fd::{AsRawFd, OwnedFd}, sync::{Mutex, MutexGuard}, thread, time::Duration};

/// The PC's memory in bytes; 0: not known.
pub(crate) fn all_memory() -> u64 {
    let ask = |what| u64::try_from(unsafe { libc::sysconf(what) }).unwrap_or(0);
    ask(libc::_SC_PHYS_PAGES) * ask(libc::_SC_PAGESIZE)
}

/// Before anything else. Whoever starts a keeper may want to put it in its place first, and keeps the input open until then (`launch.rs`).
pub(crate) fn settle() { io::stdin().lock().read_to_end(&mut Vec::new()).ok(); }

pub(crate) struct Jobs { /** Until it is taken from the system's list, so its number is never a stranger's. */ agent: Mutex<Option<i32>>, watcher: File, below: bool }

impl Jobs {
    /// Before this program has other threads: the watcher is a copy of it.
    pub fn new(_: RunId, together: Option<&Together>) -> io::Result<Self> {
        let jobs = Self { agent: Mutex::new(None), watcher: watcher()?, below: together.is_some() };
        end_with_the_test();
        Ok(jobs)
    }

    pub fn start(&self, p: &Program) -> io::Result<(Agent, Lines)> {
        let started = p.start(self.watcher.as_raw_fd(), self.below);
        match &started { Ok((a, _)) => *self.agent() = Some(a.pid.cast_signed()), Err(_) => self.tell_nobody() }
        started
    }

    pub fn why_not(&self, e: &io::Error) -> String { e.to_string() }

    pub fn end_all(&self) { if let Some(a) = *self.agent() { end_tree(a); } }

    /// After the agent has ended: what it started and left behind goes too. Its code.
    pub fn over(&self, agent: &Agent) -> Option<i32> {
        self.end_all();
        let mut a = self.agent();
        self.tell_nobody();
        *a = None;
        agent.code()
    }

    fn agent(&self) -> MutexGuard<'_, Option<i32>> { self.agent.lock().unwrap_or_else(|e| e.into_inner()) }
    /// The watcher has nobody to end now.
    fn tell_nobody(&self) { (&self.watcher).write_all(&0i32.to_ne_bytes()).ok(); }
}

/// Starts it, and gives the line to it.
fn watcher() -> io::Result<File> {
    let (mut from, to) = io::pipe()?;
    if ok(unsafe { libc::fork() })? > 0 { return Ok(OwnedFd::from(to).into()); }
    // From here on this is the watcher. It must never go back to what the keeper does.
    unsafe {
        // Not in reach of what is sent to the keeper's group, and only force ends it.
        libc::setsid();
        usual_signals();
        let mut all = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
        libc::sigfillset(all.as_mut_ptr());
        libc::sigprocmask(libc::SIG_SETMASK, all.as_ptr(), std::ptr::null_mut());
        close_files_but(from.as_raw_fd());
    }
    let (mut agent, mut next) = (0, [0; 4]);
    // An error is its end too: without a line nobody can be watched.
    while from.read_exact(&mut next).is_ok() { agent = i32::from_ne_bytes(next); }
    if agent > 0 { end_tree(agent); }
    unsafe { libc::_exit(0) }
}

/// The number of the test that this keeper ends with.
const TEST: &str = "LOAF_ENDS_WITH_TEST";

/// For tests and trials: all keepers this program starts from now on, and their agents, end with it, however it ends. Their agents' keepers too.
pub fn hold_all_for_a_test() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: a test reads its environment through Rust only, and that takes turns.
    ONCE.call_once(|| unsafe { env::set_var(TEST, std::process::id().to_string()) });
}

fn end_with_the_test() {
    let Some(test) = env::var(TEST).ok().and_then(|t| t.parse::<i32>().ok()).filter(|t| *t > 0) else { return };
    // The watcher ends the agent then.
    thread::spawn(move || { while unsafe { libc::kill(test, 0) } == 0 { thread::sleep(Duration::from_millis(100)); } std::process::exit(1) });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, path::Path};

    fn start(jobs: &Jobs, script: &str) -> (Agent, Lines) {
        jobs.start(&Program { file: Path::new("/bin/sh"), args: &["-c".into(), script.into()], env: &BTreeMap::new(), cwd: Path::new("/") }).unwrap()
    }

    /// Also one that a Mac just opened, or that whoever started us left open.
    #[test]
    fn an_agent_gets_no_open_file_but_its_own() {
        let jobs = Jobs::new(RunId::new(), None).unwrap();
        let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
        ok(unsafe { libc::fcntl(a.as_raw_fd(), libc::F_SETFD, 0) }).unwrap();
        let (agent, (_in, mut out, _err)) = start(&jobs, "for f in /dev/fd/*; do n=${f##*/}; if [ $n -gt 2 ] && (: <&$n) 2>/dev/null; then echo has $n; fi; done; echo ready");
        let mut text = String::new();
        out.read_to_string(&mut text).unwrap();
        // The shell may have opened the folder it lists, but not under the number of ours.
        assert!(text.ends_with("ready\n") && !text.contains(&format!("has {}\n", a.as_raw_fd())), "{text}");
        agent.wait();
        assert_eq!(jobs.over(&agent), Some(0));
    }

    /// A program can be stopped for a while, by a person or a debugger. It hasn't ended then, or the chat would be cut off.
    #[test]
    fn an_agent_that_is_stopped_has_not_ended() {
        let jobs = Jobs::new(RunId::new(), None).unwrap();
        let (agent, (mut to, _out, _err)) = start(&jobs, "read x; exit 7");
        thread::scope(|s| {
            let waits = s.spawn(|| agent.wait());
            thread::sleep(Duration::from_millis(200));
            let send = |signal| ok(unsafe { libc::kill(agent.pid.cast_signed(), signal) }).unwrap();
            send(libc::SIGSTOP);
            thread::sleep(Duration::from_millis(500));
            let over = waits.is_finished();
            send(libc::SIGCONT);
            to.write_all(b"go\n").unwrap();
            assert!(!over, "it was taken for ended");
        });
        assert_eq!(jobs.over(&agent), Some(7));
    }

    #[test]
    fn says_how_it_ended() {
        let jobs = Jobs::new(RunId::new(), None).unwrap();
        for (script, code) in [("exit 7", 7), ("kill -SEGV $$", 128 + libc::SIGSEGV)] {
            let (agent, _lines) = start(&jobs, script);
            agent.wait();
            assert_eq!(jobs.over(&agent), Some(code));
        }
        // Its number may be a stranger's now.
        assert_eq!(*jobs.agent(), None);
    }
}
