//! What still runs in an agent's job beside the agent itself. A server or a game that it started for the user would end together with it.

use crate::job::{Job, own_job};
use loaf_core::{Millis, ids::RunId};
use std::{collections::HashMap, io, mem::{size_of, size_of_val, zeroed}, os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle}, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::{ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, FILETIME, HANDLE, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS},
        JobObjects::{IsProcessInJob, JobObjectBasicProcessIdList, QueryInformationJobObject},
        Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    },
};

/// Claude Code's own search runs as a second Claude with this word, and starts late.
const SEARCH: &str = "--ant-search-server";

/// `helper`: started by the same program as itself, with `SEARCH`. A field that Windows didn't tell is empty or 0.
#[derive(Clone, Debug, Default)]
struct Proc { pid: u32, parent: u32, started: Millis, name: String, helper: bool }

/// The name of a program that the agent of this run seems to have started for the user, and that still runs. `first_turn` and `first_tool`: when this run
/// began with them. An error when it can't be told, as with a keeper from before the job had a name.
pub fn left_running(run: RunId, agent: u32, first_turn: Option<Millis>, first_tool: Option<Millis>) -> io::Result<Option<String>> {
    Ok(not_its_own(&in_job(&Job::open(&own_job(run))?)?, agent, first_turn, first_tool))
}

/// Its own are the agent, console windows, its search, and its tool servers: what it started before the first turn, with what those started before the first
/// tool. (Claude starts a tool only after it has told of it.) Everything else counts, also one whose parent is gone: any doubt keeps the agent.
fn not_its_own(all: &[Proc], agent: u32, first_turn: Option<Millis>, first_tool: Option<Millis>) -> Option<String> {
    let by: HashMap<u32, &Proc> = all.iter().map(|p| (p.pid, p)).collect();
    // When the child of the agent began that this one comes from, or is.
    let top = |p: &Proc| {
        let mut p = *by.get(&p.pid)?;
        for _ in 0..by.len() {
            // A "parent" that began later only got the number of the real one.
            let up = *by.get(&p.parent).filter(|up| up.started > 0 && up.started <= p.started)?;
            if up.pid == agent { return Some(p.started); }
            p = up;
        }
        None
    };
    let own = |p: &Proc| p.pid == agent || p.name == "conhost.exe" || top(p).is_some_and(|t| p.helper || first_turn.is_some_and(|f| t < f) && first_tool.is_none_or(|f| p.started < f));
    all.iter().find(|p| !own(p)).map(|p| if p.name.is_empty() { format!("process {}", p.pid) } else { p.name.clone() })
}

fn in_job(job: &Job) -> io::Result<Vec<Proc>> {
    // Two u32 (how many there are, how many are here), and then the numbers.
    let mut ids = vec![0usize; 256];
    while unsafe { QueryInformationJobObject(job.0, JobObjectBasicProcessIdList, ids.as_mut_ptr().cast(), size_of_val(&ids[..]) as u32, null_mut()) } == 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() != Some(ERROR_MORE_DATA.cast_signed()) || ids.len() > 1 << 16 { return Err(e); }
        ids = vec![0; ids.len() * 4];
    }
    let count = unsafe { *ids.as_ptr().cast::<u32>().add(1) } as usize;
    let from = parents()?;
    let (mut found, mut open) = (vec![], HashMap::new());
    for pid in ids[1..].iter().take(count).map(|p| *p as u32) {
        let (parent, name) = from.get(&pid).cloned().unwrap_or_default();
        let mut p = Proc { pid, parent, name, ..Proc::default() };
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() {
            // It has ended since.
            if io::Error::last_os_error().raw_os_error() == Some(ERROR_INVALID_PARAMETER.cast_signed()) { continue; }
        } else {
            let h = unsafe { OwnedHandle::from_raw_handle(h) };
            let mut ours = 1;
            // Its number is a stranger's by now.
            if unsafe { IsProcessInJob(h.as_raw_handle(), job.0, &mut ours) } != 0 && ours == 0 { continue; }
            p.started = began(h.as_raw_handle()).unwrap_or(0);
            open.insert(pid, h);
        }
        found.push(p);
    }
    let names: HashMap<u32, String> = found.iter().map(|p| (p.pid, p.name.clone())).collect();
    for p in &mut found {
        p.helper = !p.name.is_empty() && names.get(&p.parent) == Some(&p.name) && open.get(&p.pid).and_then(|h| command_line(h.as_raw_handle())).is_some_and(|c| c.split_whitespace().any(|w| w == SEARCH));
    }
    Ok(found)
}

/// Of every program on the PC: who started it, and its name.
fn parents() -> io::Result<HashMap<u32, (u32, String)>> {
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if all == INVALID_HANDLE_VALUE { return Err(io::Error::last_os_error()); }
        let all = OwnedHandle::from_raw_handle(all);
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..zeroed() };
        let mut found = HashMap::new();
        let mut more = Process32FirstW(all.as_raw_handle(), &mut e);
        while more != 0 {
            let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            found.insert(e.th32ProcessID, (e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..len]).to_lowercase()));
            more = Process32NextW(all.as_raw_handle(), &mut e);
        }
        Ok(found)
    }
}

pub(crate) fn began(process: HANDLE) -> Option<Millis> {
    let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
    let [began, ended, kernel, user] = &mut t;
    if unsafe { GetProcessTimes(process, began, ended, kernel, user) } == 0 { return None; }
    // Windows counts ten millionths of a second from 1601.
    ((u64::from(began.dwHighDateTime) << 32 | u64::from(began.dwLowDateTime)) / 10_000).checked_sub(11_644_473_600_000)
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" { fn NtQueryInformationProcess(process: HANDLE, class: i32, to: *mut std::ffi::c_void, len: u32, used: *mut u32) -> i32; }
/// Can hold keys: never log or keep it.
fn command_line(process: HANDLE) -> Option<String> {
    const COMMAND_LINE: i32 = 60;
    // A length in bytes, a pointer, and behind them the text it points to, of 64 KB at most.
    let mut buf = vec![0usize; 3 + (1 << 16) / size_of::<usize>()];
    let size = size_of_val(&buf[..]);
    if unsafe { NtQueryInformationProcess(process, COMMAND_LINE, buf.as_mut_ptr().cast(), size as u32, null_mut()) } < 0 { return None; }
    let (len, from) = ((buf[0] & 0xffff) / 2, buf[1].checked_sub(buf.as_ptr() as usize)?);
    if !from.is_multiple_of(2) || from + len * 2 > size { return None; }
    Some(String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u16>().add(from / 2), len) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_for_the_user_is_told_from_the_agents_own() {
        let proc = |pid, parent, started, name: &str| Proc { pid, parent, started, name: name.into(), helper: false };
        // The first turn is at 100, the first tool at 200.
        let quiet = vec![proc(10, 1, 10, "agent.exe"), proc(11, 10, 10, "conhost.exe"), proc(12, 10, 20, "node.exe"), proc(13, 12, 150, "server.exe"), Proc { helper: true, ..proc(14, 10, 400, "agent.exe") }];
        let with = |p: Proc| not_its_own(&[quiet.clone(), vec![p]].concat(), 10, Some(100), Some(200));
        assert_eq!(not_its_own(&quiet, 10, Some(100), Some(200)), None);
        for (what, p) in [
            ("a command", proc(20, 10, 300, "bash.exe")),
            ("a game whose shell has ended", proc(20, 99, 300, "game.exe")),
            ("the same, and another one has that number now", proc(20, 14, 300, "game.exe")),
            ("a browser that a tool server opened", proc(20, 12, 300, "browser.exe")),
            ("begun early, but not by the agent", proc(20, 99, 5, "tool.exe")),
            ("begun in the first turn, before any tool", proc(20, 10, 150, "server.exe")),
        ] { assert_eq!(with(p.clone()), Some(p.name), "{what}"); }
        assert_eq!(with(Proc { pid: 20, ..Proc::default() }), Some("process 20".into()), "one that Windows tells nothing of");
        assert_eq!(not_its_own(&quiet, 10, None, None), Some("node.exe".into()), "without a turn nothing is known");
    }
}
