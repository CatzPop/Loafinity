//! Mac and Linux: starts the agent's program, and what every program started from here needs.

use std::{
    collections::BTreeMap, env, fs::File, io, os::{fd::{OwnedFd, RawFd}, unix::process::{CommandExt, ExitStatusExt}}, path::{Path, PathBuf}, process::{Child, Command, Stdio},
    sync::Mutex, thread::sleep, time::{Duration, Instant},
};

/// `file` is a full path. `env` is added to what this program has itself.
pub(crate) struct Program<'a> { pub file: &'a Path, pub args: &'a [String], pub env: &'a BTreeMap<String, String>, pub cwd: &'a Path }

pub(crate) struct Agent { pub pid: u32, child: Mutex<Child> }
/// The agent's input, output and errors.
pub(crate) type Lines = (File, File, File);

impl Agent {
    /// It runs already: only so is it known whether it can be started at all. What it says waits in its output until the first record is written.
    pub fn go(&self) -> io::Result<()> { Ok(()) }
    pub fn kill(&self) { unsafe { libc::kill(self.pid.cast_signed(), libc::SIGKILL) }; }
    /// Until it has ended. It stays in the system's list, so nobody else gets its number before `code`.
    pub fn wait(&self) {
        // An error: there is no such child, and then `code` doesn't wait either.
        while matches!(has_ended(self.pid, 0), Ok(false)) { sleep(Duration::from_millis(20)); }
    }
    /// Only after its end, and after that its number can be a stranger's. Ended by a signal: 128 and the signal, as a shell says it.
    pub fn code(&self) -> Option<i32> {
        let s = self.child.lock().unwrap_or_else(|e| e.into_inner()).wait().ok()?;
        s.code().or_else(|| s.signal().map(|s| 128 + s))
    }
}

/// Whether this child has ended. It stays in the system's list. Waits for that, unless `how` is `WNOHANG`; `false` can come all the same.
pub(crate) fn has_ended(pid: u32, how: i32) -> io::Result<bool> {
    // SAFETY: only numbers and pointers, and nothing follows those.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    match ok(unsafe { libc::waitid(libc::P_PID, pid, &mut info, libc::WEXITED | libc::WNOWAIT | how) }) {
        Err(e) if e.kind() == io::ErrorKind::Interrupted => Ok(false),
        // A Mac also tells of one that is only stopped.
        r => r.map(|_| info.si_signo != 0 && !matches!(info.si_code, libc::CLD_STOPPED | libc::CLD_CONTINUED | libc::CLD_TRAPPED)),
    }
}

pub(crate) fn is_path(name: &str) -> bool { name == "PATH" }

/// The program in the first of these folders that has it, if the file may be run.
pub(crate) fn find_in(folders: &[PathBuf], program: &Path) -> Option<PathBuf> { folders.iter().map(|f| f.join(program)).find(|p| p.is_file() && may_run(p)) }

pub(crate) fn may_run(file: &Path) -> bool {
    let path = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(file.as_os_str()));
    path.is_ok_and(|p| unsafe { libc::access(p.as_ptr(), libc::X_OK) } == 0)
}

impl Program<'_> {
    /// The new program writes its number to `watcher` before it runs. `below`: what the user does goes first.
    pub fn start(&self, watcher: RawFd, below: bool) -> io::Result<(Agent, Lines)> {
        let mut c = Command::new(self.file);
        c.args(self.args).envs(self.env).current_dir(self.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // An empty entry, or a `.`, means the project folder, and a script starts others by their bare names: a project may not decide what runs.
        if let Some(path) = self.env.get("PATH").map(Into::into).or_else(|| env::var_os("PATH")) && env::split_paths(&path).any(|f| !f.is_absolute()) {
            let good: Vec<_> = env::split_paths(&path).filter(|f| f.is_absolute()).collect();
            if good.is_empty() { c.env_remove("PATH"); } else { c.env("PATH", env::join_paths(good).map_err(io::Error::other)?); }
        }
        // SAFETY: between `fork` and `exec`, so only what needs no memory and no lock.
        unsafe { c.pre_exec(move || {
            ok(libc::setsid())?;
            // Without a watcher this fails, and doesn't end here.
            libc::signal(libc::SIGPIPE, libc::SIG_IGN);
            let me = libc::getpid().to_ne_bytes();
            if libc::write(watcher, me.as_ptr().cast(), me.len()) != me.len() as isize { return Err(io::Error::last_os_error()); }
            usual_signals();
            if below { libc::nice(5); }
            keep_files_from_new_programs();
            Ok(())
        }) };
        let mut child = spawn(&mut c)?;
        let missing = || io::Error::other("the agent has no input or output");
        let (stdin, stdout, stderr) = (child.stdin.take().ok_or_else(missing)?, child.stdout.take().ok_or_else(missing)?, child.stderr.take().ok_or_else(missing)?);
        Ok((Agent { pid: child.id(), child: Mutex::new(child) }, (File::from(OwnedFd::from(stdin)), File::from(OwnedFd::from(stdout)), File::from(OwnedFd::from(stderr)))))
    }
}

/// A file that was just written can't be run while another program that is being started at that moment still has it open.
pub(crate) fn spawn(c: &mut Command) -> io::Result<Child> {
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        match c.spawn() { Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && Instant::now() < until => sleep(Duration::from_millis(10)), r => return r }
    }
}

pub(crate) fn ok(answer: i32) -> io::Result<i32> { if answer < 0 { Err(io::Error::last_os_error()) } else { Ok(answer) } }

// The rest is used between `fork` and `exec`: it needs no memory and no lock.

/// Whoever started us may have switched some off, as `nohup` does, and a new program would inherit that: an agent couldn't stop what it runs then.
pub(crate) fn usual_signals() {
    unsafe {
        for s in 1..32 { libc::signal(s, libc::SIG_DFL); }
        let mut none = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
        libc::sigemptyset(none.as_mut_ptr());
        libc::sigprocmask(libc::SIG_SETMASK, none.as_ptr(), std::ptr::null_mut());
    }
}

/// The program that takes this one's place gets input, output and errors, and no other open file: whoever started us may have left some open, and a
/// Mac can't open a connection that is closed to new programs from its first instant.
pub(crate) fn keep_files_from_new_programs() {
    #[cfg(target_os = "linux")]
    if unsafe { libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, libc::CLOSE_RANGE_CLOEXEC) } == 0 { return; }
    for f in 3..most_files() { unsafe { libc::fcntl(f, libc::F_SETFD, libc::FD_CLOEXEC) }; }
}

/// All but this one.
pub(crate) fn close_files_but(keep: RawFd) {
    #[cfg(target_os = "linux")]
    {
        let close = |from: RawFd, to: u32| unsafe { libc::syscall(libc::SYS_close_range, from.cast_unsigned(), to, 0) } == 0;
        if (keep == 0 || close(0, keep.cast_unsigned() - 1)) && close(keep + 1, u32::MAX) { return; }
    }
    for f in (0..most_files()).filter(|f| *f != keep) { unsafe { libc::close(f) }; }
}

/// New files get the lowest free number, so a keeper or an engine never comes near the upper limit here.
fn most_files() -> RawFd {
    let mut l = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) } != 0 { return 1 << 16; }
    l.rlim_cur.min(1 << 16) as RawFd
}
