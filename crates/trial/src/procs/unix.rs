//! Everything the trial asks of Mac and Linux: ending and freezing the programs it started itself.
//!
//! The system's own `ps` tells what runs. A program is known by its command, not by its number alone: a keeper's names the file of its run, an agent's
//! the folder of its chat, and no other run of the trial has the same. `ps` takes long beside a message on its way, so what is known already is looked
//! at without it.

use loaf_core::Millis;
use std::{path::Path, process::Command, thread::sleep, time::{Duration, Instant}};
use system::look;

/// Windows would open a window for it.
pub fn hide(p: &mut Command) -> &mut Command { p }

/// What the system says of one program. `began` in whatever way it counts: with the number it names this program and no other.
#[derive(Clone, Copy, PartialEq)]
struct Look { began: u64, stands: bool }

#[cfg(target_os = "linux")]
mod system {
    /// `None`: it has ended.
    pub fn look(pid: i32) -> Option<super::Look> {
        let text = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
        let text = String::from_utf8_lossy(&text);
        // The name before it stands in brackets, and can hold some itself.
        let rest: Vec<&str> = text[text.rfind(')')? + 1..].split_whitespace().collect();
        let state = *rest.first()?;
        if matches!(state, "Z" | "X") { return None; }
        Some(super::Look { began: rest.get(19)?.parse().ok()?, stands: state == "T" })
    }
}

#[cfg(target_vendor = "apple")]
mod system {
    /// `None`: it has ended.
    pub fn look(pid: i32) -> Option<super::Look> {
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let size = size_of::<libc::proc_bsdinfo>() as i32;
        if unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, info.as_mut_ptr().cast(), size) } != size { return None; }
        // SAFETY: all of it was written.
        let i = unsafe { info.assume_init() };
        if i.pbi_status == libc::SZOMB { return None; }
        Some(super::Look { began: i.pbi_start_tvsec * 1_000_000 + i.pbi_start_tvusec, stands: i.pbi_status == libc::SSTOP })
    }
}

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
pub struct Proc { pid: i32, began: u64, /** What its command and its agent's are known by. */ run: Run, frozen: bool }

#[derive(Clone)]
struct Run { spec: String, agent: String }
impl Run {
    /// Of a log in `data/runs`.
    fn of(log: &Path) -> Option<Self> { Some(Self { spec: format!("{}.spec", log.file_stem()?.to_str()?), agent: format!("--dir {} ", log.ancestors().nth(3)?.join("agent").display()) }) }
    fn proc(&self, p: &Seen) -> Option<Proc> { Some(Proc { pid: p.pid, began: look(p.pid)?.began, run: self.clone(), frozen: false }) }
}

impl Proc {
    /// Who holds the agent of this log. Beside it is its watcher, which looks the same but is the first of a session, and for an instant a copy of it
    /// that is about to become the agent.
    pub fn keeper(log: &Path) -> Option<Self> {
        let run = Run::of(log)?;
        let ours: Vec<_> = all().into_iter().filter(|p| p.command.contains(&run.spec)).collect();
        run.proc(ours.iter().find(|p| !p.stat.contains('s') && !ours.iter().any(|up| up.pid == p.parent))?)
    }
    /// `pid`: what the log says. `None`: it is gone.
    pub fn agent(log: &Path, pid: u32, _: Millis) -> Option<Self> {
        let run = Run::of(log)?;
        run.proc(all().iter().find(|p| p.pid == pid.cast_signed() && p.command.contains(&run.agent))?)
    }
    /// What a keeper that was ended has left: its watcher, which first ends the agent, or an agent without a keeper. By its parent an agent can't be
    /// told any more, the system gave it another. One that the engine has started since then has its own keeper.
    pub fn left(&self, _: Millis) -> Option<Self> {
        let all = all();
        let kept = |p: &Seen| all.iter().any(|up| up.pid == p.parent && up.command.contains(".spec"));
        // One that ends just now is looked at by the next one who asks: `None` means that there is none.
        all.iter().filter(|p| p.pid != self.pid && (p.command.contains(&self.run.spec) || p.command.contains(&self.run.agent) && !kept(p))).find_map(|p| self.run.proc(p))
    }

    fn look(&self) -> Option<Look> { look(self.pid).filter(|l| l.began == self.began) }
    pub fn is_there(&self) -> bool { self.look().is_some() }
    fn send(&self, signal: i32) -> bool { self.is_there() && unsafe { libc::kill(self.pid, signal) } == 0 }
    /// Looks until it is so, but not for ever.
    fn until(&self, f: impl Fn(Option<Look>) -> bool) {
        let began = Instant::now();
        while !f(self.look()) && began.elapsed() < Duration::from_secs(5) { sleep(Duration::from_millis(1)); }
    }
    /// `false`: it had ended already.
    pub fn kill(&self) -> bool { self.send(libc::SIGKILL) }
    /// Until it is really gone, and holds no file any more.
    pub fn wait(&self) { self.until(|p| p.is_none()); }
    /// The signal alone says nothing: it may still do something for an instant.
    pub fn freeze(mut self) -> Self {
        self.frozen = self.send(libc::SIGSTOP);
        self.until(|l| l.is_none_or(|l| l.stands));
        self
    }
}
impl Drop for Proc { fn drop(&mut self) { if self.frozen { self.send(libc::SIGCONT); } } }
