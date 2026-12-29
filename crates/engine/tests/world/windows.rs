//! What the tests do in Windows' own way.

use super::*;
use std::{ffi::c_void, fs::File, os::windows::{fs::OpenOptionsExt, io::{AsRawHandle, FromRawHandle, OwnedHandle}, process::CommandExt}};
use windows_sys::Win32::{Foundation::{CloseHandle, ERROR_PIPE_BUSY}, System::{JobObjects::CreateJobObjectW, Pipes::GetNamedPipeServerProcessId, Threading::{OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject}}};

const NO_WINDOW: u32 = 0x0800_0000;
pub fn hide(p: &mut Program) -> &mut Program { p.creation_flags(NO_WINDOW) }

/// Reads all it is given, and says nothing before its end.
pub fn deaf() -> PathBuf { PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/sort.exe") }

/// Runs one test again as a child of the desktop, where an engine and its keepers are in no job, as for a user. `false`: this is that run. The same as in
/// `crates/keeper/tests/keeper/windows.rs`.
pub fn again_outside_of_cargo(test: &str) -> bool {
    use windows_sys::Win32::{Foundation::WAIT_OBJECT_0, System::Threading::*, UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId}};
    if is_outside() { return false; }
    let line = format!("\"{}\" --exact {test} --skip outside", std::env::current_exe().unwrap().display());
    let mut line: Vec<u16> = line.encode_utf16().chain([0]).collect();
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetShellWindow(), &mut pid);
        let desktop = OpenProcess(PROCESS_CREATE_PROCESS, 0, pid);
        assert!(!desktop.is_null(), "this test needs a desktop");
        let mut size = 0;
        InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
        let mut list = vec![0usize; size.div_ceil(size_of::<usize>())];
        let mut start: STARTUPINFOEXW = std::mem::zeroed();
        start.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        start.lpAttributeList = list.as_mut_ptr().cast();
        assert!(InitializeProcThreadAttributeList(start.lpAttributeList, 1, 0, &mut size) != 0);
        assert!(UpdateProcThreadAttribute(start.lpAttributeList, 0, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize, (&raw const desktop).cast(), size_of_val(&desktop), std::ptr::null_mut(), std::ptr::null()) != 0);
        let mut p: PROCESS_INFORMATION = std::mem::zeroed();
        let done = CreateProcessW(std::ptr::null(), line.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0, NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT, std::ptr::null(), std::ptr::null(), &start.StartupInfo, &mut p);
        assert!(done != 0, "{}", std::io::Error::last_os_error());
        let mut code = 1;
        if WaitForSingleObject(p.hProcess, 300_000) == WAIT_OBJECT_0 { GetExitCodeProcess(p.hProcess, &mut code); } else { TerminateProcess(p.hProcess, 1); }
        for h in [p.hThread, p.hProcess, desktop] { CloseHandle(h); }
        assert_eq!(code, 0, "it failed outside of cargo; to see why, start {} {test} from a terminal", std::env::current_exe().unwrap().display());
    }
    true
}

fn open(run: &str) -> std::io::Result<File> { File::options().read(true).write(true).open(format!(r"\\.\pipe\loaf-keeper-{run}")) }
/// Also when it lets nobody in just now.
pub fn keeper_is_there(run: &str) -> bool { !matches!(open(run), Err(e) if e.kind() == std::io::ErrorKind::NotFound) }

/// Until it is gone. `false`: it wasn't there, or this test plays it itself.
pub fn end_keeper(run: &str) -> bool {
    let mut tries = 0;
    let pipe = loop {
        match open(run) {
            Ok(p) => break p,
            // Somebody else is just being let in: it is there.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.cast_signed()) && tries < 1000 => { tries += 1; std::thread::sleep(Duration::from_millis(1)); }
            Err(_) => return false,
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

/// The agent of a keeper that a test plays, for an engine that looks whether it left a program running: the job a keeper has.
pub struct PlayedAgent(#[allow(dead_code, reason = "held until it is dropped")] OwnedHandle);
impl PlayedAgent {
    pub fn new(run: RunId) -> Self {
        let name: Vec<u16> = format!("loaf-agent-{run}\0").encode_utf16().collect();
        Self(unsafe { OwnedHandle::from_raw_handle(CreateJobObjectW(std::ptr::null(), name.as_ptr()).cast::<c_void>()) })
    }
    pub fn pid(&self) -> u32 { NOBODY }
}

/// Another program has the file open, and lets nobody delete it until this is dropped.
pub fn hold(file: &Path) -> impl Drop + use<> {
    struct Held(#[allow(dead_code, reason = "held until it is dropped")] File);
    impl Drop for Held { fn drop(&mut self) {} }
    Held(File::options().write(true).create(true).truncate(true).share_mode(1).open(file).unwrap())
}
