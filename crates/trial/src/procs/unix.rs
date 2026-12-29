//! Everything the trial asks of Mac and Linux: ending and freezing the programs it started itself.
//!
//! The system's own `ps` tells what runs. A program is known by its command, not by its number alone: a keeper's names the file of its run, an agent's
//! the folder of its chat, and no other run of the trial has the same.

use loaf_core::Millis;
use std::{path::Path, process::Command, thread::sleep, time::{Duration, Instant}};

/// Windows would open a window for it.
pub fn hide(p: &mut Command) -> &mut Command { p }

/// A line of `ps`. `stat`: what it does, and whether it is the first of its session.
struct Seen { pid: i32, parent: i32, stat: String, command: String }

/// All that run. Not those that have ended and are only still in the list.
fn all() -> Vec<Seen> {
    let out = Command::new("ps").args(["-Awwo", "pid=,ppid=,stat=,command="]).output().expect("ps can't be started");
    assert!(out.status.success(), "ps failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| {
        let (pid, rest) = l.trim_start().split_once(' ')?;
        let (parent, rest) = rest.trim_start().split_once(' ')?;
        let (stat, command) = rest.trim_start().split_once(' ')?;
        Some(Seen { pid: pid.parse().ok()?, parent: parent.parse().ok()?, stat: stat.into(), command: command.trim().into() })
    }).filter(|p| !p.stat.starts_with('Z')).collect()
}

/// A program of this trial. Frozen, it goes on when this is dropped.
pub struct Proc { pid: i32, command: String, /** What its command and its agent's are known by. */ run: Run, frozen: bool }

#[derive(Clone)]
struct Run { spec: String, agent: String }
impl Run {
    /// Of a log in `data/runs`.
    fn of(log: &Path) -> Option<Self> { Some(Self { spec: format!("{}.spec", log.file_stem()?.to_str()?), agent: format!("--dir {} ", log.ancestors().nth(3)?.join("agent").display()) }) }
    fn proc(&self, p: Seen) -> Proc { Proc { pid: p.pid, command: p.command, run: self.clone(), frozen: false } }
}

impl Proc {
    /// Who holds the agent of this log. Beside it is its watcher, which looks the same but is the first of a session, and for an instant a copy of it
    /// that is about to become the agent.
    pub fn keeper(log: &Path) -> Option<Self> {
        let run = Run::of(log)?;
        let ours: Vec<_> = all().into_iter().filter(|p| p.command.contains(&run.spec)).collect();
        let at = ours.iter().position(|p| !p.stat.contains('s') && !ours.iter().any(|up| up.pid == p.parent))?;
        ours.into_iter().nth(at).map(|p| run.proc(p))
    }
    /// `pid`: what the log says. `None`: it is gone.
    pub fn agent(log: &Path, pid: u32, _: Millis) -> Option<Self> {
        let run = Run::of(log)?;
        all().into_iter().find(|p| p.pid == pid.cast_signed() && p.command.contains(&run.agent)).map(|p| run.proc(p))
    }
    /// What a keeper that was ended has left: its watcher, which first ends the agent, or an agent without a keeper. By its parent an agent can't be
    /// told any more, the system gave it another. One that the engine has started since then has its own keeper.
    pub fn left(&self, _: Millis) -> Option<Self> {
        let all = all();
        let kept = |p: &Seen| all.iter().any(|up| up.pid == p.parent && up.command.contains(".spec"));
        let at = all.iter().position(|p| p.pid != self.pid && (p.command.contains(&self.run.spec) || p.command.contains(&self.run.agent) && !kept(p)))?;
        all.into_iter().nth(at).map(|p| self.run.proc(p))
    }

    fn seen(&self) -> Option<Seen> { all().into_iter().find(|p| p.pid == self.pid && p.command == self.command) }
    fn send(&self, signal: i32) -> bool { self.seen().is_some() && unsafe { libc::kill(self.pid, signal) } == 0 }
    /// Looks until it is so, but not for ever.
    fn until(&self, f: impl Fn(Option<Seen>) -> bool) {
        let began = Instant::now();
        while !f(self.seen()) && began.elapsed() < Duration::from_secs(5) { sleep(Duration::from_millis(5)); }
    }
    /// `false`: it had ended already.
    pub fn kill(&self) -> bool { self.send(libc::SIGKILL) }
    /// Until it is really gone, and holds no file any more.
    pub fn wait(&self) { self.until(|p| p.is_none()); }
    /// The signal alone says nothing: it may still do something for an instant.
    pub fn freeze(mut self) -> Self {
        self.frozen = self.send(libc::SIGSTOP);
        self.until(|p| p.is_none_or(|p| p.stat.starts_with('T')));
        self
    }
}
impl Drop for Proc { fn drop(&mut self) { if self.frozen { self.send(libc::SIGCONT); } } }
