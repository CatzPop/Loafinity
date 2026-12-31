//! Starting the engine, so that it lives on without the screen that started it.

use std::{env, ffi::OsString, io, path::PathBuf};

/// The program, and what is added to the environment it gets.
#[derive(Clone, Debug)]
pub struct Engine { pub program: PathBuf, pub env: Vec<(OsString, OsString)> }

impl Engine {
    /// The one that lies beside this program, or the one `LOAF_ENGINE` names.
    pub fn beside() -> io::Result<Self> {
        let named = env::var_os("LOAF_ENGINE").filter(|p| !p.is_empty()).map(PathBuf::from);
        let program = match named { Some(p) => std::path::absolute(p)?, None => env::current_exe()?.with_file_name(format!("loaf-engine{}", env::consts::EXE_SUFFIX)) };
        Ok(Self { program, env: vec![] })
    }

    /// One that finds another at work ends by itself.
    pub(crate) fn start(&self, pipe: &str) -> io::Result<()> {
        if !self.program.is_file() { return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} isn't there", self.program.display()))); }
        let mut env = self.env.clone();
        env.push(("LOAF_PIPE".into(), pipe.into()));
        start(&self.program, &env)
    }
}

/// Not with Rust's own `Command`: that one hands down every handle that can be inherited, and the engine would keep them open. See `launch.rs` of the keeper.
#[cfg(windows)]
fn start(program: &std::path::Path, more: &[(OsString, OsString)]) -> io::Result<()> {
    use std::{os::windows::ffi::OsStrExt, ptr::null};
    use windows_sys::Win32::{Foundation::{CloseHandle, ERROR_ACCESS_DENIED}, System::Threading::{CREATE_BREAKAWAY_FROM_JOB, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DETACHED_PROCESS, PROCESS_INFORMATION, STARTUPINFOW}};
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
    let is_new = |k: &OsString| more.iter().any(|(n, _)| n.eq_ignore_ascii_case(k));
    let mut env: Vec<u16> = vec![];
    for (k, v) in env::vars_os().filter(|(k, _)| !is_new(k)).chain(more.iter().cloned()) {
        env.extend(k.encode_wide().chain([u16::from(b'=')]).chain(v.encode_wide()).chain([0]));
    }
    env.push(0);
    let mut quoted = OsString::from("\"");
    quoted.push(program);
    quoted.push("\"");
    // Not in a folder of the user, or that one couldn't be deleted.
    let home = program.parent().map(|p| wide(p.as_os_str()));
    let create = |free: u32| {
        let mut line = wide(&quoted);
        // SAFETY: every text ends with a 0 and lives until the call is over.
        unsafe {
            let start = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..std::mem::zeroed() };
            let mut p: PROCESS_INFORMATION = std::mem::zeroed();
            let done = CreateProcessW(wide(program.as_os_str()).as_ptr(), line.as_mut_ptr(), null(), null(), 0, DETACHED_PROCESS | CREATE_UNICODE_ENVIRONMENT | free, env.as_ptr().cast(), home.as_ref().map_or(null(), |h| h.as_ptr()), &start, &mut p);
            if done == 0 { return Err(io::Error::last_os_error()); }
            CloseHandle(p.hThread);
            CloseHandle(p.hProcess);
        }
        Ok(())
    };
    // In a job, as of a terminal, it would end with that job. Not every job lets it go.
    match create(CREATE_BREAKAWAY_FROM_JOB) { Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => create(0), r => r }
}

/// In a session of its own, so a terminal that closes doesn't end it; nor does the systemd service that this program may be in.
#[cfg(unix)]
fn start(program: &std::path::Path, more: &[(OsString, OsString)]) -> io::Result<()> {
    use std::{os::unix::process::CommandExt, process::{Command, Stdio}};
    let mut c = Command::new(program);
    c.envs(more.iter().cloned()).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(home) = program.parent() { c.current_dir(home); }
    // Open files of this program that Rust didn't open would stay open as long as the engine lives, as in `spawn.rs` of the keeper.
    let mut most = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: it only writes in there.
    let most = if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut most) } == 0 { most.rlim_cur.min(1 << 16) as i32 } else { 1 << 16 };
    // SAFETY: needs no memory and no lock.
    unsafe { c.pre_exec(move || {
        for f in 3..most { libc::fcntl(f, libc::F_SETFD, libc::FD_CLOEXEC); }
        if libc::setsid() < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }) };
    let mut child = c.spawn()?;
    std::thread::spawn(move || {
        // Not waited for: systemd can take seconds.
        if !loaf_keeper::free_engine(child.id()) && matches!(child.try_wait(), Ok(None)) { tracing::warn!("systemd doesn't let the engine out of the service this program is in, so it ends with that"); }
        // Else it stays in the system's list after its end, for as long as this program runs.
        child.wait()
    });
    Ok(())
}
