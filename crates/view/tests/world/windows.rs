//! What these tests do in Windows' own way.

use std::{io::ErrorKind, os::windows::{io::AsRawHandle, process::CommandExt}, path::{Path, PathBuf}, process::Command, time::Duration};
use windows_sys::Win32::{Foundation::{CloseHandle, ERROR_PIPE_BUSY}, System::{Pipes::GetNamedPipeServerProcessId, Threading::{OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject}}};

/// A program is known by its pipe, so it needs no name of its own.
pub fn own_name(program: &Path, _: &Path) -> PathBuf { program.into() }

pub fn hide(p: &mut Command) -> &mut Command { p.creation_flags(0x0800_0000) }

pub fn runs(pipe: &str, _: &str) -> bool { !std::fs::File::options().read(true).write(true).open(format!(r"\\.\pipe\{pipe}")).is_err_and(|e| e.kind() == ErrorKind::NotFound) }

/// Whoever listens on this pipe, until it is gone. `false`: nobody does.
pub fn end(pipe: &str, _: &str) -> bool {
    let mut tries = 0;
    let pipe = loop {
        match std::fs::File::options().read(true).write(true).open(format!(r"\\.\pipe\{pipe}")) {
            Ok(p) => break p,
            Err(e) if e.kind() == ErrorKind::NotFound => return false,
            // Somebody else is just being let in: it is there.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.cast_signed()) && tries < 1000 => { tries += 1; std::thread::sleep(Duration::from_millis(1)); }
            Err(e) => panic!("{pipe}: {e}"),
        }
    };
    let mut pid = 0;
    unsafe {
        if GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) == 0 || pid == std::process::id() { return false; }
        let h = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
        if h.is_null() { return false; }
        let ended = TerminateProcess(h, 1) != 0;
        WaitForSingleObject(h, 5000);
        CloseHandle(h);
        ended
    }
}
