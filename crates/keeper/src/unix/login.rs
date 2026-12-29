//! Mac and Linux: where the user's own shell looks for programs. An app that was started from the Dock or a menu isn't told that: there the PATH lacks
//! Homebrew, npm and `~/.local/bin`, and so most agents.
//!
//! The shell is started as a terminal does it, so it reads the user's own files, and those can do anything: write a greeting, wait for somebody, end the
//! shell. Unless it answers with one PATH and nothing else, there is no answer.

use crate::{procs::end_tree, spawn::{keep_files_from_new_programs, ok, spawn, usual_signals}};
use std::{
    env, ffi::{CStr, OsStr}, io::{self, Read}, mem::{MaybeUninit, zeroed}, os::{fd::AsRawFd, unix::{ffi::OsStrExt, process::CommandExt}}, path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, ExitStatus, Stdio}, sync::{Mutex, MutexGuard, TryLockError, atomic::{AtomicBool, Ordering::SeqCst}}, thread::sleep, time::{Duration, Instant},
};

/// The PC can be busy, as right after the login. But `loaf` is told after 10 seconds that the agents are still being looked for.
const WITHIN: Duration = Duration::from_secs(8);
/// For what takes no time, unless a network drive is gone: the start of a program, and the end of one that was ended.
const MOMENT: Duration = Duration::from_secs(1);
/// Any shell can run this. `sh` writes the PATH, because not every shell writes its own the same way; and it is started through `env`, because it isn't in
/// the same place everywhere. The marks show whether something else was written, also without a line end.
const TELL: &str = r#"/usr/bin/env sh -c 'printf "<loaf:%s>\n" "$PATH"'"#;
/// No PATH is that long.
const MOST: usize = 128 << 10;

/// The folders where the user's login shell looks for programs, and those this program has besides. `None`: this program has them all already.
///
/// Takes as long as the shell does, at most 8 seconds and a moment. After [`stop_login_path`] it asks nobody any more.
pub fn login_path() -> io::Result<Option<String>> {
    let shell = env::var_os("SHELL").map(PathBuf::from).filter(|s| s.is_absolute()).or_else(listed_shell).ok_or_else(|| io::Error::other("the system names no shell for this user"))?;
    let home = env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_dir());
    let theirs = ASKING.ask(&shell, home.as_deref(), WITHIN).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", shell.display())))?;
    join(env::var_os("PATH").as_deref(), &theirs)
}

/// What the system's list of users says.
fn listed_shell() -> Option<PathBuf> {
    let (mut entry, mut found, mut room) = (MaybeUninit::<libc::passwd>::uninit(), std::ptr::null_mut(), vec![0; 64 << 10]);
    // SAFETY: `room` is as long as it says, and `found` leads to `entry` or nowhere. The text lies in `room`.
    if unsafe { libc::getpwuid_r(libc::geteuid(), entry.as_mut_ptr(), room.as_mut_ptr(), room.len(), &mut found) } != 0 || found.is_null() { return None; }
    Some(PathBuf::from(OsStr::from_bytes(unsafe { CStr::from_ptr((*found).pw_shell) }.to_bytes()))).filter(|s| s.is_absolute())
}

/// A short PATH, as an app gets it, gives way to the shell's: then the same `git` or `python` runs as in the terminal. Who has a folder that the shell
/// lacks was given that on purpose, so there ours go first. Only full paths: the others would mean the project folder, where nothing is looked for.
fn join(ours: Option<&OsStr>, theirs: &str) -> io::Result<Option<String>> {
    let full = |p: &OsStr| env::split_paths(p).filter(|f| f.is_absolute()).collect::<Vec<_>>();
    let (ours, theirs) = (ours.map(full).unwrap_or_default(), full(theirs.as_ref()));
    if theirs.iter().all(|f| ours.contains(f)) { return Ok(None); }
    let all = if ours.iter().all(|f| theirs.contains(f)) { theirs } else { let more: Vec<_> = theirs.into_iter().filter(|f| !ours.contains(f)).collect(); [ours, more].concat() };
    env::join_paths(all).map_err(io::Error::other)?.into_string().map(Some).map_err(|_| io::Error::other("the PATH is no text"))
}

/// Before this program ends: a shell that hangs would stay for good, because nobody else ends it. Takes a moment at most, whatever the shell does.
pub fn stop_login_path() { ASKING.stop(); }

static ASKING: Asking = Asking::new();

/// `pid`: the shell that is being asked, 0 if there is none. It is in the system's list as long as its number is here, so that is no stranger's.
///
/// Whoever starts a shell holds `pid` until the number is in, and nobody holds it while waiting for a shell's end.
struct Asking { stopped: AtomicBool, pid: Mutex<i32> }

impl Asking {
    const fn new() -> Self { Self { stopped: AtomicBool::new(false), pid: Mutex::new(0) } }

    fn pid(&self) -> MutexGuard<'_, i32> { self.pid.lock().unwrap_or_else(|e| e.into_inner()) }

    fn stop(&self) {
        // First: then either no shell is started any more, or its number is there as soon as `pid` is free.
        self.stopped.store(true, SeqCst);
        let until = Instant::now() + MOMENT;
        let pid = loop {
            match self.pid.try_lock() {
                Ok(p) => break p,
                Err(TryLockError::Poisoned(e)) => break e.into_inner(),
                // Its start hangs. If it does start after all, `listen` ends it, but only while this program still runs.
                Err(TryLockError::WouldBlock) if Instant::now() > until => return,
                Err(TryLockError::WouldBlock) => sleep(Duration::from_millis(10)),
            }
        };
        if *pid > 0 { end_tree(*pid); }
    }

    fn ask(&self, shell: &Path, home: Option<&Path>, within: Duration) -> io::Result<String> {
        let mut c = Command::new(shell);
        // As a person's (`-i`) too: `.zshrc` is read only then, and most installers write there.
        c.args(["-ilc", TELL]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        if let Some(h) = home { c.env("HOME", h).current_dir(h); }
        // SAFETY: between `fork` and `exec`, so only what needs no memory and no lock.
        unsafe { c.pre_exec(|| {
            // Without a terminal it can't take that of whoever started us, and can't ask there either.
            ok(libc::setsid())?;
            usual_signals();
            keep_files_from_new_programs();
            Ok(())
        }) };
        let mut child = {
            let mut pid = self.pid();
            if self.stopped.load(SeqCst) { return Err(stopped()); }
            let child = spawn(&mut c)?;
            *pid = child.id().cast_signed();
            child
        };
        let pid = child.id().cast_signed();
        let said = child.stdout.take().ok_or_else(|| io::Error::other("it has no output")).and_then(|out| self.listen(out, pid, within));
        // Also what its files started and left behind, as if the terminal was closed. It is still in the system's list, so its number is no stranger's.
        end_tree(pid);
        let status = self.end_of(&mut child, MOMENT);
        let said = said?;
        let status = status?.ok_or_else(|| io::Error::other("it can't be ended"))?;
        if !status.success() { return Err(io::Error::other(format!("it ended with an error ({status})"))); }
        only_a_path(said).ok_or_else(|| io::Error::other("it says something else than its PATH"))
    }

    /// `None`: it hasn't ended within this time. A program that waits for a network drive that is gone doesn't, whatever it is sent. Its number stays here
    /// then, so a stop tries once more.
    fn end_of(&self, child: &mut Child, within: Duration) -> io::Result<Option<ExitStatus>> {
        let until = Instant::now() + within;
        // An error: there is no such child, and then `wait` doesn't wait either.
        while matches!(has_ended(child.id().cast_signed()), Ok(false)) {
            if Instant::now() > until { return Ok(None); }
            sleep(Duration::from_millis(10));
        }
        let mut pid = self.pid();
        *pid = 0;
        child.wait().map(Some)
    }

    /// All it says until it ends. Not until its output is closed: something left behind can hold that open for good.
    fn listen(&self, mut from: ChildStdout, pid: i32, within: Duration) -> io::Result<Vec<u8>> {
        ok(unsafe { libc::fcntl(from.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) })?;
        let until = Instant::now() + within;
        let (mut said, mut next) = (vec![], [0; 4096]);
        loop {
            // Asked first, so what it said last is still read.
            let over = has_ended(pid)?;
            loop {
                match from.read(&mut next) {
                    Ok(0) => break,
                    Ok(n) => said.extend_from_slice(&next[..n]),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
                if said.len() > MOST { return Err(io::Error::other("it says too much")); }
            }
            if over { return Ok(said); }
            if self.stopped.load(SeqCst) { return Err(stopped()); }
            if Instant::now() > until { return Err(io::Error::new(io::ErrorKind::TimedOut, format!("no answer within {within:?}"))); }
            sleep(Duration::from_millis(10));
        }
    }
}

fn stopped() -> io::Error { io::Error::other("nobody needs its answer any more") }

/// It stays in the system's list.
fn has_ended(pid: i32) -> io::Result<bool> {
    // SAFETY: only numbers and pointers, and nothing follows those.
    let mut info: libc::siginfo_t = unsafe { zeroed() };
    match ok(unsafe { libc::waitid(libc::P_PID, pid.cast_unsigned(), &mut info, libc::WEXITED | libc::WNOWAIT | libc::WNOHANG) }) {
        Err(e) if e.kind() == io::ErrorKind::Interrupted => Ok(false),
        r => r.map(|_| info.si_signo != 0),
    }
}

/// With nothing before, behind or in it.
fn only_a_path(said: Vec<u8>) -> Option<String> {
    let text = String::from_utf8(said).ok()?;
    let path = text.strip_prefix("<loaf:")?.strip_suffix(">\n")?;
    (!path.contains(char::is_control)).then(|| path.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    const LONG: Duration = Duration::from_secs(60);

    fn ask(shell: &Path, home: Option<&Path>, within: Duration) -> io::Result<String> { Asking::new().ask(shell, home, within) }
    fn runs(pid: i32) -> bool { unsafe { libc::kill(pid, 0) == 0 } }
    fn until(what: &str, mut f: impl FnMut() -> bool) { let t = Instant::now(); while !f() { assert!(t.elapsed() < LONG, "never: {what}"); sleep(Duration::from_millis(5)); } }

    /// A shell that does this before what it is told to.
    fn shell(dir: &Path, first: &str) -> PathBuf {
        let file = dir.join("shell");
        fs::write(&file, format!("#!/bin/sh\n{first}\n[ \"$1\" = -ilc ] && eval \"$2\"\n")).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        file
    }

    #[test]
    fn a_shell_tells_its_path_or_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let set = "PATH=/made/up:/usr/bin:/bin; export PATH";
        let says = |first: &str| ask(&shell(dir.path(), first), Some(dir.path()), LONG);
        assert_eq!(says(set).unwrap(), "/made/up:/usr/bin:/bin");
        assert_eq!(says(&format!("{set}; echo a complaint >&2")).unwrap(), "/made/up:/usr/bin:/bin");
        assert_eq!(says(&format!("{set}; read line; [ $? = 0 ] || PATH=/nobody:$PATH")).unwrap(), "/nobody:/made/up:/usr/bin:/bin", "it waits for somebody");
        assert_eq!(says("PATH=:bin:/usr/bin:/bin; export PATH").unwrap(), ":bin:/usr/bin:/bin");
        for (first, why) in [
            (format!("{set}; echo Good morning"), "something else"),
            (format!("{set}; printf Hello"), "something else"),
            (format!("{set}; printf '\\033]0;title\\007'"), "something else"),
            (format!("{set}; trap 'echo Bye' EXIT"), "something else"),
            ("PATH=/usr/bin:/bin:$(printf 'a\\nb'); export PATH".into(), "something else"),
            ("exit 0".into(), "something else"),
            ("exit 3".into(), "ended with an error"),
            ("PATH=/none; export PATH".into(), "ended with an error"),
            ("kill -9 $$".into(), "ended with an error"),
            ("while :; do echo more and more and more; done".into(), "too much"),
        ] {
            let e = says(&first).unwrap_err().to_string();
            assert!(e.contains(why), "{first}: {e}");
        }
        assert!(ask(&dir.path().join("none"), None, LONG).is_err());
    }

    /// Neither one that hangs nor what it started stays, nor holds us up.
    #[test]
    fn nothing_of_a_shell_stays() {
        let dir = tempfile::tempdir().unwrap();
        let left = dir.path().join("left");
        let begin = format!("PATH=/usr/bin:/bin; export PATH; sleep 600 & echo $! > '{}'", left.display());
        for hangs in [false, true] {
            let t = Instant::now();
            let r = ask(&shell(dir.path(), &format!("{begin}{}", if hangs { "; wait" } else { "" })), None, if hangs { Duration::from_secs(1) } else { LONG });
            assert!(t.elapsed() < LONG / 2, "it holds us up");
            if hangs { assert_eq!(r.unwrap_err().kind(), io::ErrorKind::TimedOut); } else { assert_eq!(r.unwrap(), "/usr/bin:/bin"); }
            let pid: i32 = fs::read_to_string(&left).unwrap().trim().parse().unwrap();
            until("what it started is gone", || !runs(pid));
        }
    }

    /// The stop comes before the shell is started, while it is, and after that.
    #[test]
    fn a_stop_at_any_moment_leaves_no_shell() {
        let dir = tempfile::tempdir().unwrap();
        let left = dir.path().join("left");
        let hangs = shell(dir.path(), &format!("echo $$ > '{}'; sleep 600", left.display()));
        let (mut none, mut some) = (0, 0);
        for i in 0..60 {
            fs::remove_file(&left).ok();
            let asking = Asking::new();
            std::thread::scope(|s| {
                let asked = s.spawn(|| asking.ask(&hangs, None, LONG));
                sleep(Duration::from_micros(250 * i));
                asking.stop();
                let t = Instant::now();
                asked.join().unwrap().unwrap_err();
                assert!(t.elapsed() < LONG / 2, "{i}: it was still listened to");
            });
            assert_eq!(*asking.pid(), 0, "{i}");
            // The shell writes it at once, or was ended before that.
            match fs::read_to_string(&left).ok().and_then(|p| p.trim().parse().ok()) { Some(pid) => { some += 1; until("the shell is gone", || !runs(pid)); } None => none += 1 }
            assert_eq!(asking.ask(&hangs, None, LONG).unwrap_err().to_string(), stopped().to_string());
        }
        println!("{some} shells had begun, {none} had not");
        let asking = Asking::new();
        asking.stop();
        fs::remove_file(&left).ok();
        asking.ask(&hangs, None, LONG).unwrap_err();
        assert!(!left.exists(), "it was started after the stop");
    }

    /// As on a network drive that is gone: there the start of a program doesn't return, and a program doesn't end. A test can't make such a drive, so
    /// here somebody holds the lock, and nobody ends the program.
    #[test]
    fn a_shell_that_neither_starts_nor_ends_holds_up_no_stop() {
        let asking = Asking::new();
        std::thread::scope(|s| {
            let starting = asking.pid();
            s.spawn(|| asking.stop()).join().unwrap();
            drop(starting);
        });
        // It starts after all.
        let mut child = Command::new("/bin/sh").args(["-c", "sleep 600"]).stdout(Stdio::piped()).process_group(0).spawn().unwrap();
        let pid = child.id().cast_signed();
        *asking.pid() = pid;
        assert_eq!(asking.listen(child.stdout.take().unwrap(), pid, LONG).unwrap_err().to_string(), stopped().to_string());

        assert!(asking.end_of(&mut child, Duration::from_millis(50)).unwrap().is_none());
        assert_eq!(*asking.pid(), pid, "a stop can't try again");
        std::thread::scope(|s| {
            let waits = s.spawn(|| asking.end_of(&mut child, LONG));
            sleep(Duration::from_millis(100));
            asking.stop();
            assert!(!waits.join().unwrap().unwrap().unwrap().success());
        });
        assert_eq!((*asking.pid(), runs(pid)), (0, false));
    }

    /// Those that are there: a Mac has both, on Linux often only `bash` is.
    #[test]
    fn real_shells_read_what_the_user_wrote() {
        let dir = tempfile::tempdir().unwrap();
        for f in [".zshrc", ".bash_profile"] { fs::write(dir.path().join(f), "export PATH=\"$HOME/my own:$PATH\"\n").unwrap(); }
        let mut asked = 0;
        for s in ["/bin/bash", "/bin/zsh"].map(Path::new).into_iter().filter(|s| s.is_file()) {
            let path = ask(s, Some(dir.path()), LONG).unwrap_or_else(|e| panic!("{}: {e}", s.display()));
            assert!(path.starts_with(&format!("{}/my own:/", dir.path().display())), "{}: {path}", s.display());
            asked += 1;
        }
        assert!(asked > 0, "neither is there");
        assert!(listed_shell().is_some_and(|s| s.is_file()));
    }

    #[test]
    fn a_short_path_gives_way_and_one_made_on_purpose_goes_first() {
        let join = |ours: &str, theirs: &str| join(Some(ours.as_ref()), theirs).unwrap();
        let shell = "/opt/brew/bin:/usr/bin:/bin";
        assert_eq!(join("/usr/bin:/bin", shell).as_deref(), Some(shell));
        assert_eq!(join("/mine:/usr/bin", shell).as_deref(), Some("/mine:/usr/bin:/opt/brew/bin:/bin"));
        assert_eq!(join("/mine:/bin:/usr/bin/:/opt/brew/bin", shell), None);
        assert_eq!(join(":.:/bin", "bin::/bin:/more").as_deref(), Some("/bin:/more"));
        assert_eq!(super::join(None, shell).unwrap().as_deref(), Some(shell));
    }
}
