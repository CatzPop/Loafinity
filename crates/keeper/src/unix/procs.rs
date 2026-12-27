//! Mac and Linux: which programs there are, which of them belong to an agent, and ending those.
//!
//! An agent runs in a session of its own. To it belong all that are in that session, and all that come from it as long as each one's parent still
//! runs, with their sessions. So a program that wants to stay can: it takes a session of its own, and the one that started it ends, as `launch.rs`
//! does it. The other side of that: a command with a session of its own stays also when the agent itself ended first.

use crate::programs::{Proc, SEARCH};
use loaf_core::{Millis, ids::RunId};
use std::{collections::HashSet, io, path::PathBuf};
use system::all;
pub(crate) use system::my_beginning;

/// `started`: only to compare it with others of the same look, until `system::clock` makes a time of it.
#[derive(Clone, Debug)]
struct Seen { pid: i32, parent: i32, session: i32, started: Millis, name: String }

/// Those of them that belong to this agent, itself first. Empty when nothing of it runs.
fn belong(all: &[Seen], agent: i32) -> Vec<&Seen> {
    let (mut found, mut rest): (Vec<_>, Vec<_>) = all.iter().partition(|p| p.pid == agent || p.session == agent);
    found.sort_by_key(|p| p.pid != agent);
    let mut pids: HashSet<i32> = found.iter().map(|p| p.pid).chain([agent]).collect();
    loop {
        let (more, others): (Vec<_>, Vec<_>) = rest.into_iter().partition(|p| pids.contains(&p.parent) || pids.contains(&p.session));
        if more.is_empty() { return found; }
        pids.extend(more.iter().map(|p| p.pid));
        found.extend(more);
        rest = others;
    }
}

/// Ends the agent and all that belongs to it. Only while its number can't be a stranger's: the agent runs, or nobody has asked for its end yet.
///
/// Also called in a copy of this program that `fork` made, see `job.rs`.
pub(crate) fn end_tree(agent: i32) {
    let send = |pid: i32, signal: i32| { unsafe { libc::kill(pid, signal) }; };
    let mut held = HashSet::new();
    let mut look = || -> Vec<i32> { all().map(|a| belong(&a, agent).iter().map(|p| p.pid).filter(|p| held.insert(*p)).collect()).unwrap_or_default() };
    // First they are all held, or one would start another behind our back. There is an end to it, also if one is faster than we are.
    let mut found = vec![];
    for _ in 0..50 {
        let new = look();
        if new.is_empty() { break; }
        for p in &new { send(*p, libc::SIGSTOP); }
        found.extend(new);
    }
    for p in found { send(p, libc::SIGKILL); }
    // One that was just being started when its parent was held; and if there was nothing to look with, at least the agent's own group.
    for p in look() { send(p, libc::SIGKILL); }
    send(-agent, libc::SIGKILL);
}

/// The agent of a run, and all that would end with it. An error when that agent doesn't run any more.
pub(crate) fn of_agent(_: RunId, agent: u32) -> io::Result<Vec<Proc>> {
    let (all, agent) = (all()?, agent.cast_signed());
    // Its number is a stranger's by now, unless that one is the first of a session too.
    if !all.iter().any(|p| p.pid == agent && p.session == agent) { return Err(io::Error::new(io::ErrorKind::NotFound, "the agent doesn't run any more")); }
    let found = belong(&all, agent);
    // By name only if the system doesn't tell the file: one may have been started through a link.
    let same = |a: &Seen, b: &Seen| match (system::file(a.pid), system::file(b.pid)) { (Some(a), Some(b)) => a == b, _ => !a.name.is_empty() && a.name == b.name };
    let helper = |p: &Seen| found.iter().any(|up| up.pid == p.parent && same(p, up)) && system::args(p.pid).is_some_and(|a| a.iter().any(|w| w == SEARCH));
    let when = system::clock();
    Ok(found.iter().map(|p| Proc { pid: p.pid.cast_unsigned(), parent: p.parent.cast_unsigned(), started: when(p.started), name: p.name.clone(), helper: helper(p) }).collect())
}

#[cfg(target_os = "linux")]
mod system {
    use super::*;
    use std::fs;

    /// All that run. Not those that have ended and are only still in the list.
    pub fn all() -> io::Result<Vec<Seen>> { Ok(fs::read_dir("/proc")?.flatten().filter_map(|e| one(e.file_name().to_str()?.parse().ok()?)).collect()) }

    /// `started` is in ticks since the start of the PC.
    pub fn one(pid: i32) -> Option<Seen> {
        let text = fs::read(format!("/proc/{pid}/stat")).ok()?;
        let text = String::from_utf8_lossy(&text);
        // The name stands in brackets, and can hold some itself.
        let (begin, end) = (text.find('(')?, text.rfind(')')?);
        let rest: Vec<&str> = text[end + 1..].split_whitespace().collect();
        if matches!(*rest.first()?, "Z" | "X") { return None; }
        let number = |i: usize| rest.get(i)?.parse::<i32>().ok();
        Some(Seen { pid, parent: number(1)?, session: number(3)?, started: rest.get(19)?.parse().ok()?, name: name(pid, &text[begin + 1..end]) })
    }

    /// The program's file, links followed. After an update the system says of the old one that it is deleted.
    pub fn file(pid: i32) -> Option<PathBuf> {
        let file = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
        Some(file.to_str().and_then(|f| f.strip_suffix(" (deleted)")).map(PathBuf::from).unwrap_or(file))
    }

    /// Linux cuts a name after 15 letters.
    pub fn name(pid: i32, short: &str) -> String {
        let file = || Some(file(pid)?.file_name()?.to_str()?.to_string()).filter(|f| f.starts_with(short));
        if short.len() < 15 { short.into() } else { file().unwrap_or_else(|| short.into()) }
    }

    /// Can hold keys: never log or keep it.
    pub fn args(pid: i32) -> Option<Vec<String>> { Some(fs::read(format!("/proc/{pid}/cmdline")).ok()?.strip_suffix(b"\0")?.split(|b| *b == 0).map(|a| String::from_utf8_lossy(a).into_owned()).collect()) }

    /// Makes a time of `started`.
    pub fn clock() -> impl Fn(Millis) -> Millis {
        let mut up = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        let known = unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut up) } == 0;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as Millis);
        let boot = now.saturating_sub(up.tv_sec as u64 * 1000 + up.tv_nsec as u64 / 1_000_000);
        let per_second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
        move |ticks| if known { boot + ticks * 1000 / per_second } else { 0 }
    }

    /// Together with this program's number it names this program and no other.
    pub fn my_beginning() -> Option<Millis> { one(std::process::id().cast_signed()).map(|p| p.started) }
}

#[cfg(target_vendor = "apple")]
mod system {
    use super::*;
    use std::{ffi::{c_char, c_int}, mem::{MaybeUninit, size_of, size_of_val}, os::unix::ffi::OsStringExt, ptr::null_mut};

    /// All that run and that this user may look at. Not those that have ended and are only still in the list.
    pub fn all() -> io::Result<Vec<Seen>> {
        let mut pids = vec![0i32; 4096];
        loop {
            // How many there are, or as many as there is room for.
            let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size_of_val(&pids[..]) as c_int) };
            if count <= 0 { return Err(io::Error::last_os_error()); }
            if (count as usize) < pids.len() { pids.truncate(count as usize); break; }
            if pids.len() > 1 << 20 { return Err(io::ErrorKind::OutOfMemory.into()); }
            pids = vec![0; pids.len() * 4];
        }
        Ok(pids.into_iter().filter(|p| *p > 0).filter_map(one).collect())
    }

    /// `started` is a time already.
    pub fn one(pid: i32) -> Option<Seen> {
        let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let size = size_of::<libc::proc_bsdinfo>() as c_int;
        if unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, info.as_mut_ptr().cast(), size) } != size { return None; }
        let i = unsafe { info.assume_init() };
        let session = unsafe { libc::getsid(pid) };
        if i.pbi_status == libc::SZOMB || session < 0 { return None; }
        Some(Seen { pid, parent: i.pbi_ppid.cast_signed(), session, started: i.pbi_start_tvsec * 1000 + i.pbi_start_tvusec / 1000, name: name(&i.pbi_name, &i.pbi_comm) })
    }

    /// The program's file, links followed.
    pub fn file(pid: i32) -> Option<PathBuf> {
        let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        let len = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
        path.truncate(usize::try_from(len).ok().filter(|l| *l > 0)?);
        Some(PathBuf::from(std::ffi::OsString::from_vec(path)))
    }

    pub fn name(long: &[c_char], short: &[c_char]) -> String {
        let text = |c: &[c_char]| String::from_utf8_lossy(&c.iter().take_while(|c| **c != 0).map(|c| c.cast_unsigned()).collect::<Vec<u8>>()).into_owned();
        if long.first().is_some_and(|c| *c != 0) { text(long) } else { text(short) }
    }

    /// Can hold keys: never log or keep it.
    pub fn args(pid: i32) -> Option<Vec<String>> {
        let mut what = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        let mut buf = vec![0u8; 1 << 20];
        let mut size = buf.len();
        if unsafe { libc::sysctl(what.as_mut_ptr(), 3, buf.as_mut_ptr().cast(), &mut size, null_mut(), 0) } != 0 { return None; }
        // How many there are, the program's path, zeros, and then each with a zero behind it.
        let (count, rest) = buf.get(..size)?.split_first_chunk::<4>()?;
        let rest = &rest[rest.iter().position(|b| *b == 0)?..];
        let rest = &rest[rest.iter().position(|b| *b != 0)?..];
        Some(rest.split(|b| *b == 0).take(usize::try_from(i32::from_ne_bytes(*count)).ok()?).map(|a| String::from_utf8_lossy(a).into_owned()).collect())
    }

    pub fn clock() -> impl Fn(Millis) -> Millis { |t| t }

    /// Together with this program's number it names this program and no other.
    pub fn my_beginning() -> Option<Millis> { one(std::process::id().cast_signed()).map(|p| p.started) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_belongs_to_an_agent() {
        let p = |pid, parent, session| Seen { pid, parent, session, started: 0, name: String::new() };
        // The agent, a child, one with a session of its own and its child, one in each session whose parent is gone; and a daemon, the keeper and a stranger.
        let all = [p(12, 11, 11), p(11, 5, 10), p(14, 13, 13), p(13, 10, 13), p(10, 5, 10), p(15, 1, 10), p(16, 1, 13), p(20, 1, 20), p(5, 1, 4), p(21, 20, 20)];
        let of = |agent| belong(&all, agent).iter().map(|p| p.pid).collect::<Vec<_>>();
        let mut found = of(10);
        assert_eq!(found[0], 10);
        found.sort();
        assert_eq!(found, [10, 11, 12, 13, 14, 15, 16]);
        assert_eq!(of(99), [0; 0]);
    }

    #[test]
    fn this_program_is_seen_as_it_is() {
        let me = std::process::id().cast_signed();
        let all = all().unwrap();
        let p = all.iter().find(|p| p.pid == me).unwrap();
        assert_eq!((p.parent, p.session), unsafe { (libc::getppid(), libc::getsid(0)) });
        assert_eq!(p.name, std::env::current_exe().unwrap().file_name().unwrap().to_str().unwrap()[..p.name.len()]);
        assert!(p.name.len() > 15);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as Millis;
        let began = system::clock()(p.started);
        assert!(began <= now + 1000 && now < began + 600_000, "{began} is not shortly before {now}");
        assert_eq!(system::args(me).unwrap(), std::env::args().collect::<Vec<_>>());
        assert_eq!(system::file(me), std::fs::canonicalize(std::env::current_exe().unwrap()).ok());
        assert!(system::one(me).is_some() && my_beginning().is_some());
    }
}
