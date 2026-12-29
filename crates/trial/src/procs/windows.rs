//! Everything the trial asks of Windows: ending and freezing the programs it started itself.

use std::{mem::zeroed, os::windows::{io::AsRawHandle, process::CommandExt}, path::Path, process::Command, ptr::null_mut, time::Duration};
use loaf_core::Millis;
use windows_sys::Win32::{Foundation::{CloseHandle, ERROR_PIPE_BUSY, FILETIME, HANDLE, WAIT_TIMEOUT}, System::{Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS}, Pipes::GetNamedPipeServerProcessId, Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SUSPEND_RESUME, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject}}};

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtSuspendProcess(process: HANDLE) -> i32;
    fn NtResumeProcess(process: HANDLE) -> i32;
}

/// No window comes up.
pub fn hide(p: &mut Command) -> &mut Command { p.creation_flags(0x0800_0000) }

/// A program of this trial. Frozen, it goes on when this is dropped.
pub struct Proc { pid: u32, handle: HANDLE, /** In milliseconds since 1970. */ began: Millis, frozen: bool }

impl Proc {
    /// Who holds the agent of this log.
    pub fn keeper(log: &Path) -> Option<Self> { Self::behind(&format!("loaf-keeper-{}", log.file_stem()?.to_str()?), "loaf-keeper-") }
    /// `pid`: what the log says, and when it said so. `None`: it is gone.
    pub fn agent(_: &Path, pid: u32, at: Millis) -> Option<Self> { Self::open(pid, "trial-agent", at) }
    /// An agent that is still there after its keeper was ended. The keeper's number isn't given out again while this is open, so every child of it is
    /// meant, also one it had only just made. `there`: as in `open`.
    pub fn left(&self, there: Millis) -> Option<Self> { self.child("trial-agent", there) }

    /// `None`: it is gone. Windows gives out the number of a program that ended again, maybe to the same program of a run beside this one. So its
    /// name is looked at, and that it began before `there`, when it was seen to be there.
    fn open(pid: u32, name: &str, there: Millis) -> Option<Self> {
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE | PROCESS_SUSPEND_RESUME | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid);
            if handle.is_null() { return None; }
            let mut p = Self { pid, handle, began: 0, frozen: false };
            // One that has ended stays in the lists of Windows as long as any program looks at it.
            if !p.is_there() { return None; }
            let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
            let [began, ended, kernel, user] = &mut t;
            if GetProcessTimes(handle, began, ended, kernel, user) == 0 { return None; }
            // Counted from 1601, in ten millionths of a second.
            let began = ((u64::from(began.dwHighDateTime) << 32 | u64::from(began.dwLowDateTime)) / 10_000).saturating_sub(11_644_473_600_000);
            p.began = began as Millis;
            if p.began > there { return None; }
            let (mut path, mut len) = ([0u16; 1024], 1024);
            if QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut len) == 0 { return None; }
            let path = String::from_utf16_lossy(&path[..len as usize]);
            path.rsplit('\\').next().is_some_and(|f| f.starts_with(name)).then_some(p)
        }
    }
    /// A program this one started that is still there. `there`: as in `open`. One without a parent keeps the number of its parent for good, and this one
    /// may have got that number since. So a program that is older isn't meant.
    fn child(&self, name: &str, there: Millis) -> Option<Self> {
        let mut found = None;
        unsafe {
            let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            let mut e: PROCESSENTRY32W = zeroed();
            e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(all, &mut e);
            while more != 0 && found.is_none() {
                if e.th32ParentProcessID == self.pid { found = Self::open(e.th32ProcessID, name, there).filter(|p| p.began >= self.began); }
                more = Process32NextW(all, &mut e);
            }
            CloseHandle(all);
        }
        found
    }
    /// Who listens on this pipe.
    fn behind(pipe: &str, name: &str) -> Option<Self> {
        let mut tries = 0;
        let pipe = loop {
            match std::fs::File::options().read(true).write(true).open(format!(r"\\.\pipe\{pipe}")) {
                Ok(p) => break p,
                // Somebody else is just being let in: it is there.
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.cast_signed()) && tries < 1000 => { tries += 1; std::thread::sleep(Duration::from_millis(1)); }
                Err(_) => return None,
            }
        };
        let mut pid = 0;
        if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } == 0 { return None; }
        // It listens now, so it can't be another one.
        Self::open(pid, name, Millis::MAX)
    }
    pub fn is_there(&self) -> bool { unsafe { WaitForSingleObject(self.handle, 0) == WAIT_TIMEOUT } }
    /// `false`: it had ended already.
    pub fn kill(&self) -> bool { unsafe { TerminateProcess(self.handle, 1) != 0 } }
    /// Until it is really gone, and holds no file any more.
    pub fn wait(&self) { unsafe { WaitForSingleObject(self.handle, 5000); } }
    pub fn freeze(mut self) -> Self { self.frozen = unsafe { NtSuspendProcess(self.handle) } >= 0; self }
}
impl Drop for Proc {
    fn drop(&mut self) {
        unsafe { if self.frozen { NtResumeProcess(self.handle); } CloseHandle(self.handle); }
        self.handle = null_mut();
    }
}
