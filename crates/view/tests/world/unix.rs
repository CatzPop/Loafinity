//! What these tests do in the way of Mac and Linux.

use std::{path::{Path, PathBuf}, process::Command, time::{Duration, Instant}};

/// `ps` tells the name a program was started by, and other tests start the same one.
pub fn own_name(program: &Path, folder: &Path) -> PathBuf {
    let own = folder.join("own-engine");
    std::os::unix::fs::symlink(program, &own).unwrap();
    own
}

pub fn hide(p: &mut Command) -> &mut Command { p }

/// Number and parent of all that have this in their command, from the system's own tool. Not those that have ended and are only still in the list.
fn all(command: &str) -> Vec<(i32, i32)> {
    let out = Command::new("ps").args(["-Awwo", "pid=,ppid=,stat=,command="]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.contains(command)).filter_map(|l| { let mut w = l.split_whitespace(); Some((w.next()?.parse().ok()?, w.next()?.parse().ok()?, w.next()?)) }).filter(|p| !p.2.starts_with('Z')).map(|p| (p.0, p.1)).collect()
}

/// Number and parent of whoever has this in its command. Not its child: beside a keeper is its watcher, which looks the same and ends the agent.
pub fn first(command: &str) -> Option<(i32, i32)> {
    let there = all(command);
    there.iter().find(|(_, parent)| !there.iter().any(|(pid, _)| pid == parent)).copied()
}

pub fn runs(_: &str, command: &str) -> bool { !all(command).is_empty() }

/// Whoever has this in its command, until it is gone. `false`: nobody has.
pub fn end(_: &str, command: &str) -> bool {
    let Some((pid, _)) = first(command) else { return false };
    let ended = unsafe { libc::kill(pid, libc::SIGKILL) } == 0;
    let began = Instant::now();
    while !all(command).is_empty() && began.elapsed() < Duration::from_secs(5) { std::thread::sleep(Duration::from_millis(20)); }
    ended
}
