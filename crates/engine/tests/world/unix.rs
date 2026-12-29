//! What the tests do in the way of Mac and Linux.

use super::*;
use std::{fs::Permissions as Mode, os::unix::{fs::PermissionsExt, process::CommandExt}};

pub fn hide(p: &mut Program) -> &mut Program { p }

/// Reads all it is given, and says nothing before its end.
pub fn deaf() -> PathBuf { "/usr/bin/sort".into() }

/// The keeper of this run and the watcher beside it, which looks the same: number and parent, from the system's own tool. A keeper that a test plays isn't
/// among them.
fn keeper(run: &str) -> Vec<(i32, i32)> {
    let out = Program::new("ps").args(["-Awwo", "pid=,ppid=,command="]).output().unwrap();
    let file = format!("{run}.spec");
    String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.contains(&file)).filter_map(|l| { let mut w = l.split_whitespace(); Some((w.next()?.parse().ok()?, w.next()?.parse().ok()?)) }).collect()
}
pub fn keeper_is_there(run: &str) -> bool { !keeper(run).is_empty() }

/// Until it is gone, and its watcher too, which ends the agent. `false`: it wasn't there, or this test plays it itself.
pub fn end_keeper(run: &str) -> bool {
    let all = keeper(run);
    // Not the watcher: that one is a child of the other.
    let Some((pid, _)) = all.iter().find(|(_, parent)| !all.iter().any(|(pid, _)| pid == parent)) else { return false };
    let ended = unsafe { libc::kill(*pid, libc::SIGKILL) } == 0;
    let began = Instant::now();
    while keeper_is_there(run) && began.elapsed() < Duration::from_secs(5) { std::thread::sleep(Duration::from_millis(20)); }
    ended
}

/// The agent of a keeper that a test plays, for an engine that looks whether it left a program running: one that is the first of its session.
pub struct PlayedAgent(Child);
impl PlayedAgent {
    pub fn new(_: RunId) -> Self {
        let mut p = Program::new("sleep");
        p.arg("600").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        // SAFETY: needs no memory and no lock.
        unsafe { p.pre_exec(|| if libc::setsid() < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }) };
        Self(p.spawn().unwrap())
    }
    pub fn pid(&self) -> u32 { self.0.id() }
}
impl Drop for PlayedAgent { fn drop(&mut self) { self.0.kill().ok(); self.0.wait().ok(); } }

/// Nobody can delete the file until this is dropped: that is up to its folder. (Not so for root.)
pub fn hold(file: &Path) -> impl Drop + use<> {
    struct Held(PathBuf);
    impl Drop for Held { fn drop(&mut self) { std::fs::set_permissions(&self.0, Mode::from_mode(0o700)).ok(); } }
    std::fs::write(file, "").unwrap();
    let folder = file.parent().unwrap();
    std::fs::set_permissions(folder, Mode::from_mode(0o500)).unwrap();
    Held(folder.into())
}

pub fn script(file: &Path, text: &str) {
    std::fs::write(file, format!("#!/bin/sh\nhere=$(dirname \"$0\")\n{text}")).unwrap();
    std::fs::set_permissions(file, Mode::from_mode(0o755)).unwrap();
}
