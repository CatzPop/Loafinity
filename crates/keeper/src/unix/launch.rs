//! Mac and Linux: starts a keeper's program so that nothing that ends the engine reaches it.
//!
//! In a session of its own, so a terminal that closes doesn't end it, nor a Mac's login item, which ends its group. And not as a child of the engine but
//! of the system: whoever takes that over also takes it from the list after its end, so none stays there as a "zombie".

use crate::{spawn::{keep_files_from_new_programs, ok, spawn, usual_signals}, start::Started, together::Together};
use std::{io::{self, Read}, os::{fd::AsRawFd, unix::process::CommandExt}, path::Path, process::{Command, Stdio}};

/// Both paths are full ones.
pub(crate) fn launch(program: &Path, spec: &Path, together: Option<&Together>) -> io::Result<Started> {
    let held = service::ends_us();
    let mut c = Command::new(program);
    c.arg(spec).stdin(if held { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(t) = together { c.args([&t.name, &t.memory.to_string(), &t.engine]); }
    // Not in a folder of the user, or that disk couldn't be taken out.
    if let Some(home) = program.parent() { c.current_dir(home); }
    let (mut from, to) = io::pipe()?;
    let tell = to.as_raw_fd();
    // SAFETY: between `fork` and `exec`, so only what needs no memory and no lock.
    unsafe { c.pre_exec(move || {
        ok(libc::setsid())?;
        // This one ends at once, and the keeper is the system's child. It also can't get a terminal any more: it isn't the first of its session.
        if ok(libc::fork())? > 0 { libc::_exit(0) }
        let me = libc::getpid().to_ne_bytes();
        if libc::write(tell, me.as_ptr().cast(), me.len()) != me.len() as isize { return Err(io::Error::last_os_error()); }
        usual_signals();
        keep_files_from_new_programs();
        Ok(())
    }) };
    let mut child = spawn(&mut c)?;
    drop(to);
    // All of it is there by now: one number for each try, and the last one counts. Not read to its end: another program that was started in this instant
    // may hold it open. There is room for more tries than `spawn` makes.
    let mut told = [0; 4096];
    let len = loop { match from.read(&mut told) { Err(e) if e.kind() == io::ErrorKind::Interrupted => {} r => break r? } };
    let pid = i32::from_ne_bytes(*told[..len].last_chunk().ok_or(io::ErrorKind::UnexpectedEof)?);
    // Else `wait` closes it.
    let input = child.stdin.take();
    child.wait()?;
    // It takes its first step when its input ends, so nothing it starts is left behind in the service.
    let free = !held || service::leave(pid);
    drop(input);
    Ok(Started { pid: pid.cast_unsigned(), free })
}

#[cfg(target_os = "linux")]
mod service {
    //! A systemd service ends all it started, whatever session it is in. Only systemd itself can take a program out of it, into a "scope" of its own.

    use std::{env, fs, path::Path, process::{Command, Stdio}, thread::sleep, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};

    const WITHIN: Duration = Duration::from_secs(5);

    pub fn ends_us() -> bool { ends("self") }

    fn ends(pid: &str) -> bool { fs::read_to_string(format!("/proc/{pid}/cgroup")).is_ok_and(|c| is_service(&c)) }

    /// The innermost unit counts. A terminal and an app from the menu are in a scope, and that one goes on as long as something runs in it.
    fn is_service(cgroup: &str) -> bool {
        let path = cgroup.lines().find_map(|l| l.strip_prefix("0::").filter(|p| *p != "/").or_else(|| l.split_once(":name=systemd:").map(|(_, p)| p)));
        path.is_some_and(|p| p.rsplit('/').find(|u| u.ends_with(".service") || u.ends_with(".scope")).is_some_and(|u| u.ends_with(".service")))
    }

    /// Asks this user's systemd to take the program out. `false`: it is still in there, so it ends with the service.
    pub fn leave(pid: i32) -> bool {
        // Where it is counts, not the answer: that can come too late.
        let out = || !ends(&pid.to_string()) && Path::new(&format!("/proc/{pid}")).exists();
        // When the PC has no memory left, only the program that took it ends, and not all of the chat. Older ones don't know that word for a scope.
        ask(pid, &["OOMPolicy", "s", "continue"]) || out() || ask(pid, &[]) || out()
    }

    fn ask(pid: i32, more: &[&str]) -> bool {
        let unit = format!("loaf-keeper-{pid}-{}.scope", SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        let mut c = Command::new("busctl");
        c.args(["--user", "--quiet", "call", "org.freedesktop.systemd1", "/org/freedesktop/systemd1", "org.freedesktop.systemd1.Manager", "StartTransientUnit", "ssa(sv)a(sa(sv))"]);
        c.args([unit.as_str(), "fail", if more.is_empty() { "3" } else { "4" }, "PIDs", "au", "1", &pid.to_string(), "Description", "s", "A chat of Loafinity", "CollectMode", "s", "inactive-or-failed"]).args(more).arg("0");
        // A service of the whole system isn't told where this user's systemd is.
        let home = format!("/run/user/{}", unsafe { libc::geteuid() });
        if env::var_os("XDG_RUNTIME_DIR").is_none() && Path::new(&home).is_dir() { c.env("XDG_RUNTIME_DIR", home); }
        let until = Instant::now() + WITHIN;
        let Ok(mut ask) = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return false };
        let answer = loop {
            match ask.try_wait() { Ok(None) if Instant::now() < until => sleep(Duration::from_millis(5)), Ok(None) | Err(_) => { ask.kill().ok(); ask.wait().ok(); break false } Ok(Some(s)) => break s.success() }
        };
        // It answers before it is done.
        while answer && ends(&pid.to_string()) { if Instant::now() > until { return false; } sleep(Duration::from_millis(5)); }
        answer && Path::new(&format!("/proc/{pid}")).exists()
    }

    #[cfg(test)]
    #[test]
    fn knows_a_service() {
        for (cgroup, is) in [
            ("0::/system.slice/loaf.service\n", true),
            ("0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-loaf@autostart.service\n", true),
            ("0::/user.slice/user-1000.slice/user@1000.service/app.slice/loaf.service/inner\n", true),
            ("0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-loaf-12.scope\n", false),
            ("0::/user.slice/user-1000.slice/session-3.scope\n", false),
            ("12:pids:/x.service\n1:name=systemd:/system.slice/loaf.service\n0::/\n", true),
            ("0::/\n", false),
            ("", false),
        ] { assert_eq!(is_service(cgroup), is, "{cgroup}"); }
    }
}

/// A Mac ends the group of a login item, and the keeper isn't in that.
#[cfg(not(target_os = "linux"))]
mod service {
    pub fn ends_us() -> bool { false }
    pub fn leave(_: i32) -> bool { true }
}
