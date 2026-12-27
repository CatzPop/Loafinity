//! Windows: starts a keeper's program outside of the engine's job and terminal.

use crate::{start::Started, together::Together};
use std::{io, mem::{size_of, zeroed}, os::windows::ffi::OsStrExt, path::Path, ptr::{null, null_mut}};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ACCESS_DENIED},
    System::{JobObjects::IsProcessInJob, Threading::{CREATE_BREAKAWAY_FROM_JOB, CreateProcessW, DETACHED_PROCESS, PROCESS_INFORMATION, STARTUPINFOW}},
};

/// Both paths are full ones.
pub(crate) fn launch(program: &Path, spec: &Path, together: Option<&Together>) -> io::Result<Started> {
    // In a job (of a terminal, or of a program that started the engine) it would end with that job. Not every job lets it go.
    match create(program, spec, together, CREATE_BREAKAWAY_FROM_JOB) {
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => create(program, spec, together, 0),
        r => r,
    }
}

/// Not with Rust's own `Command`: that one hands down every handle that can be inherited. The keeper would then keep, for example, the
/// pipe of `loaf | more` open for as long as the chat lives.
fn create(program: &Path, spec: &Path, together: Option<&Together>, more: u32) -> io::Result<Started> {
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
    // No path holds a `"`, and neither ends in a `\`.
    let mut line = std::ffi::OsString::from("\"");
    line.push(program);
    line.push("\" \"");
    line.push(spec);
    line.push("\"");
    // Without a space or a `"` in the name.
    if let Some(t) = together { line.push(format!(" {} {} {}", t.name, t.memory, t.engine)); }
    let mut line = wide(&line);
    // Not in a folder of the user, or that one couldn't be deleted.
    let home = program.parent().map(|p| wide(p.as_os_str()));
    unsafe {
        let start = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..zeroed() };
        let mut p: PROCESS_INFORMATION = zeroed();
        // Detached: without a console, so none can flash up and closing a terminal doesn't reach it.
        let done = CreateProcessW(wide(program.as_os_str()).as_ptr(), line.as_mut_ptr(), null(), null(), 0, DETACHED_PROCESS | more, null(), home.as_ref().map_or(null(), |h| h.as_ptr()), &start, &mut p);
        if done == 0 { return Err(io::Error::last_os_error()); }
        // Jobs can lie within jobs, and it only leaves those that allow it.
        let mut in_job = 0;
        let known = IsProcessInJob(p.hProcess, null_mut(), &mut in_job) != 0;
        CloseHandle(p.hThread);
        CloseHandle(p.hProcess);
        Ok(Started { pid: p.dwProcessId, free: known && in_job == 0 })
    }
}
