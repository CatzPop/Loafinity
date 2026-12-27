//! Everything the trial asks of Windows: ending and freezing the programs it started itself.

use std::{os::windows::io::AsRawHandle, ptr::null_mut};
use windows_sys::Win32::{Foundation::{CloseHandle, HANDLE}, System::{Pipes::GetNamedPipeServerProcessId, Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SUSPEND_RESUME, PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess}}};

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtSuspendProcess(process: HANDLE) -> i32;
    fn NtResumeProcess(process: HANDLE) -> i32;
}

/// A program of this trial. Frozen, it goes on when this is dropped.
pub struct Proc { handle: HANDLE, frozen: bool }

impl Proc {
    /// `None`: it is gone. Windows gives out the number of a program that ended again, so its name is looked at first.
    pub fn open(pid: u32, name: &str) -> Option<Self> {
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE | PROCESS_SUSPEND_RESUME | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() { return None; }
            let p = Self { handle, frozen: false };
            let (mut path, mut len) = ([0u16; 1024], 1024);
            if QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut len) == 0 { return None; }
            let path = String::from_utf16_lossy(&path[..len as usize]);
            path.rsplit('\\').next().is_some_and(|f| f.starts_with(name)).then_some(p)
        }
    }
    /// Who listens on this pipe.
    pub fn behind(pipe: &str, name: &str) -> Option<Self> {
        let pipe = std::fs::File::options().read(true).write(true).open(format!(r"\\.\pipe\{pipe}")).ok()?;
        let mut pid = 0;
        if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } == 0 { return None; }
        Self::open(pid, name)
    }
    /// `false`: it had ended already.
    pub fn kill(&self) -> bool { unsafe { TerminateProcess(self.handle, 1) != 0 } }
    pub fn freeze(mut self) -> Self { self.frozen = unsafe { NtSuspendProcess(self.handle) } >= 0; self }
}
impl Drop for Proc {
    fn drop(&mut self) {
        unsafe { if self.frozen { NtResumeProcess(self.handle); } CloseHandle(self.handle); }
        self.handle = null_mut();
    }
}
