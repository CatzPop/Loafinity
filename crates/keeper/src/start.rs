//! For the engine: starting a keeper so that it lives on without the engine.

use crate::job::Together;
use std::{fs, hash::Hasher, io, mem::{size_of, zeroed}, os::windows::ffi::OsStrExt, path::{Path, PathBuf, absolute}, ptr::{null, null_mut}};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ACCESS_DENIED},
    System::{JobObjects::IsProcessInJob, Threading::{CREATE_BREAKAWAY_FROM_JOB, CreateProcessW, DETACHED_PROCESS, PROCESS_INFORMATION, STARTUPINFOW}},
};

/// Puts a copy of the keeper's program in `folder`, once per version, and gives its path. A running keeper keeps its file locked, so
/// it runs from the copy and the app itself can be replaced. Copies of other versions go, unless a keeper still runs from them.
pub fn place(folder: &Path, program: &Path) -> io::Result<PathBuf> {
    let bytes = fs::read(program)?;
    let mut hash = std::hash::DefaultHasher::new();
    hash.write(&bytes);
    let name = format!("loaf-keeper-{:016x}.exe", hash.finish());
    let copy = folder.join(&name);
    fs::create_dir_all(folder)?;
    if fs::read(&copy).ok().as_ref() != Some(&bytes) {
        // First under another name, so a half copy is never started.
        let half = folder.join(format!("{name}.{}.tmp", std::process::id()));
        fs::write(&half, &bytes).and_then(|()| fs::rename(&half, &copy)).inspect_err(|_| { fs::remove_file(&half).ok(); })?;
    }
    for e in fs::read_dir(folder)?.flatten() {
        let other = e.file_name();
        if other.to_string_lossy().starts_with("loaf-keeper-") && other != *name { fs::remove_file(e.path()).ok(); }
    }
    Ok(copy)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Started {
    pub pid: u32,
    /// `false`: whatever started the engine may take the keeper down with it, and Windows doesn't let us prevent it.
    pub free: bool,
}

/// How an engine starts its keepers: the program, usually from [`place`], and what their agents share.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program { pub path: PathBuf, pub together: Option<Together> }
impl Program {
    /// As [`start`] does.
    pub fn start(&self, spec: &Path) -> io::Result<Started> { start_with(&self.path, spec, self.together.as_ref()) }
}

/// Starts a keeper with a [`loaf_core::keeper::KeeperSpec`] in a file. The keeper deletes the file once it has read it, because it can hold keys.
///
/// Then connect to its pipe. When nobody answers there and there is no log either, [`why_not_started`] tells more.
pub fn start(program: &Path, spec: &Path) -> io::Result<Started> { start_with(program, spec, None) }

fn start_with(program: &Path, spec: &Path, together: Option<&Together>) -> io::Result<Started> {
    let (program, spec) = (absolute(program)?, absolute(spec)?);
    // In a job (of a terminal, or of a program that started the engine) it would end with that job. Not every job lets it go.
    match launch(&program, &spec, together, CREATE_BREAKAWAY_FROM_JOB) {
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => launch(&program, &spec, together, 0),
        r => r,
    }
}

/// Not with Rust's own `Command`: that one hands down every handle that can be inherited. The keeper would then keep, for example, the
/// pipe of `loaf | more` open for as long as the chat lives.
fn launch(program: &Path, spec: &Path, together: Option<&Together>, more: u32) -> io::Result<Started> {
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

pub(crate) fn failed_file(spec: &Path) -> PathBuf { spec.with_extension("failed") }

/// What a keeper left behind that couldn't even begin its log.
pub fn why_not_started(spec: &Path) -> Option<String> { fs::read_to_string(failed_file(spec)).ok() }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_per_version() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, bin) = (dir.path().join("k.exe"), dir.path().join("bin"));
        fs::write(&exe, "one").unwrap();
        let one = place(&bin, &exe).unwrap();
        assert_eq!((fs::read_to_string(&one).unwrap(), place(&bin, &exe).unwrap()), ("one".into(), one.clone()));
        fs::write(&one, "damaged").unwrap();
        assert_eq!(fs::read_to_string(place(&bin, &exe).unwrap()).unwrap(), "one");
        fs::write(&exe, "two").unwrap();
        let two = place(&bin, &exe).unwrap();
        assert!(two != one && !one.exists());
        assert_eq!(fs::read_dir(&bin).unwrap().count(), 1);
    }
}
