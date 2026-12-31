//! Mac and Linux: starts a keeper's program so that nothing that ends the engine reaches it.
//!
//! In a session of its own, so a terminal that closes doesn't end it, nor a Mac's login item, which ends its group. And not as a child of the engine but
//! of the system: whoever takes that over also takes it from the list after its end, so none stays there as a "zombie".

use crate::{spawn::{keep_files_from_new_programs, ok, spawn, usual_signals}, start::Started, together::Together};
use std::{io::{self, Read}, os::{fd::AsRawFd, unix::process::CommandExt}, path::Path, process::{Command, Stdio}};

/// Both paths are full ones.
pub(crate) fn launch(program: &Path, spec: &Path, together: Option<&Together>) -> io::Result<Started> {
    let held = service::ends_us();
    let shared = together.filter(|_| held || service::is_users());
    let moves = held || shared.is_some();
    let mut c = Command::new(program);
    c.arg(spec).stdin(if moves { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::null()).stderr(Stdio::null());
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
    // It takes its first step when its input ends, so nothing it starts is left behind in the service, or outside of the limit.
    let free = !moves || service::take(pid, shared, KEEPER) || !held;
    drop(input);
    Ok(Started { pid: pid.cast_unsigned(), free })
}

/// What systemd calls a program we take out of a service: the begin of the name, and in words.
type Called<'a> = (&'a str, &'a str);
const KEEPER: Called = ("loaf-keeper", "A chat of Loafinity");

/// For an engine that a window has started: takes it out of the systemd service that the window is in, or it would end with that. `false`: it still would.
///
/// It can take seconds. The engine may be at work already: what it has started by then stays behind, but a keeper is taken out by [`launch`] itself.
pub fn free_engine(pid: u32) -> bool { !service::ends_us() || service::take(pid.cast_signed(), None, ("loaf-engine", "The engine of Loafinity")) }

#[cfg(target_os = "linux")]
mod service {
    //! A systemd service ends all it started, whatever session it is in. Only systemd itself can take a program out of it, into a "scope" of its own.
    //!
    //! The scopes of an engine's keepers lie in one "slice", and all in there together get no more than so much memory. When that is used up, the system
    //! ends the biggest program in it. That is never a keeper as long as an agent is there, so they can be in it too.

    use super::Called;
    use crate::together::Together;
    use std::{env, fs, path::Path, process::{Command, Stdio}, thread::sleep, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};

    const WITHIN: Duration = Duration::from_secs(5);

    pub fn ends_us() -> bool { ends("self") }

    /// Whether this user's systemd holds us already, as it does an app from the menu and most terminals. Else, as after a login without a desktop, a
    /// keeper that is taken there would end with the last logout, and where it is now it may live on: a chat that goes on is worth more than the limit.
    pub fn is_users() -> bool { is_users_own(&cgroup("self"), unsafe { libc::geteuid() }) }

    fn is_users_own(cgroup: &str, user: u32) -> bool { cgroup.lines().filter_map(|l| l.strip_prefix("0::")).any(|p| p.contains(&format!("/user@{user}.service/"))) }

    /// Where systemd has put it. Empty when it is gone.
    fn cgroup(pid: &str) -> String { fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default() }

    fn ends(pid: &str) -> bool { is_service(&cgroup(pid)) }

    /// The innermost unit counts. A terminal and an app from the menu are in a scope, and that one goes on as long as something runs in it.
    fn is_service(cgroup: &str) -> bool {
        let path = cgroup.lines().find_map(|l| l.strip_prefix("0::").filter(|p| *p != "/").or_else(|| l.split_once(":name=systemd:").map(|(_, p)| p)));
        path.is_some_and(|p| p.rsplit('/').find(|u| u.ends_with(".service") || u.ends_with(".scope")).is_some_and(|u| u.ends_with(".service")))
    }

    /// Asks this user's systemd to take the program out, and in with those it shares its memory with. `false`: it is still in the service, so it ends with
    /// that. Without the limit it is free all the same.
    pub fn take(pid: i32, shared: Option<&Together>, called: Called) -> bool {
        // Where it is counts, not the answer: that can come too late.
        let is = |f: &dyn Fn(&str) -> bool| { let c = cgroup(&pid.to_string()); !c.is_empty() && f(&c) };
        // When there is no memory left, only the program that took it ends, and not all of the chat. Older ones don't know that word for a scope.
        let policy = ["OOMPolicy", "s", "continue"];
        if let Some(slice) = shared.and_then(limit) {
            let (place, there) = (["Slice", "s", slice.as_str()], || is(&|c| c.contains(&format!("/{slice}/"))));
            if scope(pid, called, &[place, policy], &there) || scope(pid, called, &[place], &there) { return true; }
        }
        let out = || is(&|c| !is_service(c));
        out() || scope(pid, called, &[policy], &out) || scope(pid, called, &[], &out)
    }

    /// Gives all of them so much memory, those that run already too. Its name for systemd; `None`: it doesn't do that.
    fn limit(t: &Together) -> Option<String> {
        let slice = format!("{}.slice", t.name);
        // Without a limit for what goes to the disk (swap) all of that would be used up first, and the PC is hardly of use meanwhile. None at all would be
        // wrong too: an idle agent is what should make room for the user's own programs.
        call(&["SetUnitProperties", "sba(sv)", &slice, "true", "2", "MemoryMax", "t", &t.memory.to_string(), "MemorySwapMax", "t", &(t.memory / 4).to_string()], Instant::now() + WITHIN).then_some(slice)
    }

    /// Until it is `there`.
    fn scope(pid: i32, (name, words): Called, more: &[[&str; 3]], there: &dyn Fn() -> bool) -> bool {
        let unit = format!("{name}-{pid}-{}.scope", SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        let (count, pid) = ((3 + more.len()).to_string(), pid.to_string());
        let mut args = vec!["StartTransientUnit", "ssa(sv)a(sa(sv))", &unit, "fail", &count, "PIDs", "au", "1", &pid, "Description", "s", words, "CollectMode", "s", "inactive-or-failed"];
        args.extend(more.as_flattened());
        args.push("0");
        let until = Instant::now() + WITHIN;
        let answer = call(&args, until);
        // It answers before it is done.
        while answer && !there() { if Instant::now() > until { break; } sleep(Duration::from_millis(5)); }
        there()
    }

    /// Asks this user's systemd to do something. `false`: it didn't, or it didn't say so in time.
    fn call(args: &[&str], until: Instant) -> bool {
        let mut c = Command::new("busctl");
        c.args(["--user", "--quiet", "call", "org.freedesktop.systemd1", "/org/freedesktop/systemd1", "org.freedesktop.systemd1.Manager"]).args(args);
        // A service of the whole system isn't told where this user's systemd is.
        let home = format!("/run/user/{}", unsafe { libc::geteuid() });
        if env::var_os("XDG_RUNTIME_DIR").is_none() && Path::new(&home).is_dir() { c.env("XDG_RUNTIME_DIR", home); }
        let Ok(mut ask) = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return false };
        loop {
            match ask.try_wait() { Ok(None) if Instant::now() < until => sleep(Duration::from_millis(5)), Ok(None) | Err(_) => { ask.kill().ok(); ask.wait().ok(); return false } Ok(Some(s)) => return s.success() }
        }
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

    /// Who would end with the last logout there, and doesn't here, isn't taken there.
    #[cfg(test)]
    #[test]
    fn knows_what_the_users_systemd_holds() {
        for (cgroup, is) in [
            ("0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-loaf-12.scope\n", true),
            ("0::/user.slice/user-1000.slice/user@1000.service/loaf.slice/loaf-agents.slice/loaf-agents-1.slice/loaf-keeper-7-1.scope\n", true),
            ("0::/user.slice/user-1000.slice/session-3.scope\n", false),
            ("0::/user.slice/user-1001.slice/user@1001.service/app.slice/x.scope\n", false),
            // Such an older one can't limit the memory for a user.
            ("4:memory:/user.slice/user-1000.slice/user@1000.service\n1:name=systemd:/user.slice/user-1000.slice/user@1000.service/x.scope\n", false),
            ("", false),
        ] { assert_eq!(is_users_own(cgroup, 1000), is, "{cgroup}"); }
    }
}

/// A Mac ends the group of a login item, and the keeper isn't in that.
#[cfg(not(target_os = "linux"))]
mod service {
    pub fn ends_us() -> bool { false }
    pub fn is_users() -> bool { false }
    pub fn take(_: i32, _: Option<&crate::together::Together>, _: super::Called) -> bool { true }
}
