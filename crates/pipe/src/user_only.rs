//! The one place that asks Windows to let nobody but this user near a pipe.

use std::{ffi::c_void, io, os::windows::io::AsRawHandle, ptr::null_mut};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, LocalFree},
    Security::{
        Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT},
        GetTokenInformation, OWNER_SECURITY_INFORMATION, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

/// Memory Windows gave us and wants back.
struct Local(*mut c_void);
impl Drop for Local { fn drop(&mut self) { unsafe { LocalFree(self.0 as _); } } }

struct Token(HANDLE);
impl Drop for Token { fn drop(&mut self) { unsafe { CloseHandle(self.0); } } }

fn ok(result: i32) -> io::Result<()> { if result == 0 { Err(io::Error::last_os_error()) } else { Ok(()) } }

unsafe fn len_of(text: *const u16) -> usize { (0..).take_while(|&i| unsafe { *text.add(i) } != 0).count() }

/// Whether the pipe we connected to was made by this user. Someone else on this PC could have made one under our name first; they
/// can't make us its owner.
pub(crate) fn is_ours(pipe: &impl AsRawHandle) -> io::Result<bool> {
    unsafe {
        let (mut owner, mut descriptor) = (null_mut(), null_mut());
        match GetSecurityInfo(pipe.as_raw_handle() as HANDLE, SE_KERNEL_OBJECT, OWNER_SECURITY_INFORMATION, &mut owner, null_mut(), null_mut(), null_mut(), &mut descriptor) {
            0 => {}
            e => return Err(io::Error::from_raw_os_error(e as i32)),
        }
        let _free = Local(descriptor);
        let mut text: *mut u16 = null_mut();
        ok(ConvertSidToStringSidW(owner, &mut text))?;
        let _free = Local(text.cast());
        Ok(String::from_utf16_lossy(std::slice::from_raw_parts(text, len_of(text))) == user_sid()?)
    }
}

/// This user's number, such as `S-1-5-21-…`.
pub(crate) fn user_sid() -> io::Result<String> {
    unsafe {
        let mut token: HANDLE = null_mut();
        ok(OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token))?;
        let token = Token(token);
        let mut size = 0;
        GetTokenInformation(token.0, TokenUser, null_mut(), 0, &mut size);
        // In u64s, because TOKEN_USER starts with a pointer.
        let mut room = vec![0u64; (size as usize).div_ceil(8).max(1)];
        ok(GetTokenInformation(token.0, TokenUser, room.as_mut_ptr().cast(), size, &mut size))?;
        let user = &*room.as_ptr().cast::<TOKEN_USER>();
        let mut text: *mut u16 = null_mut();
        ok(ConvertSidToStringSidW(user.User.Sid, &mut text))?;
        let _free = Local(text.cast());
        Ok(String::from_utf16_lossy(std::slice::from_raw_parts(text, len_of(text))))
    }
}

pub(crate) fn create(options: &ServerOptions, name: &str) -> io::Result<NamedPipeServer> {
    // This user owns it. Protected (nothing inherited), and one line: this user may do all. Whoever isn't named may do nothing.
    let me = user_sid()?;
    let rule: Vec<u16> = format!("O:{me}D:P(A;;GA;;;{me})").encode_utf16().chain([0]).collect();
    unsafe {
        let mut descriptor = null_mut();
        ok(ConvertStringSecurityDescriptorToSecurityDescriptorW(rule.as_ptr(), SDDL_REVISION_1, &mut descriptor, null_mut()))?;
        let descriptor = Local(descriptor);
        let mut attributes = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor.0, bInheritHandle: 0 };
        options.create_with_security_attributes_raw(name, (&raw mut attributes).cast())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Security::{Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW, DACL_SECURITY_INFORMATION};

    /// A handle to something that Windows itself owns stands in for a stranger's pipe.
    #[tokio::test]
    async fn a_strangers_pipe_is_noticed() {
        let name = format!(r"\\.\pipe\loaf-test-{}", uuid::Uuid::new_v4());
        let mut o = ServerOptions::new();
        o.first_pipe_instance(true);
        assert!(is_ours(&create(&o, &name).unwrap()).unwrap());
        let theirs = std::fs::File::open(format!(r"{}\System32\kernel32.dll", std::env::var("SystemRoot").unwrap())).unwrap();
        assert!(!is_ours(&theirs).unwrap());
    }

    /// Asks Windows who may open the pipe.
    #[tokio::test]
    async fn nobody_else_is_let_in() {
        let mut o = ServerOptions::new();
        o.first_pipe_instance(true);
        let pipe = create(&o, &format!(r"\\.\pipe\loaf-test-{}", uuid::Uuid::new_v4())).unwrap();
        let text = |d: &Local| unsafe {
            let (mut text, mut len) = (null_mut::<u16>(), 0u32);
            ok(ConvertSecurityDescriptorToStringSecurityDescriptorW(d.0, SDDL_REVISION_1, DACL_SECURITY_INFORMATION, &mut text, &mut len)).unwrap();
            let _free = Local(text.cast());
            String::from_utf16_lossy(std::slice::from_raw_parts(text, len as usize)).trim_end_matches('\0').to_string()
        };
        let rule = unsafe {
            let mut d = null_mut();
            assert_eq!(GetSecurityInfo(pipe.as_raw_handle() as HANDLE, SE_KERNEL_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), null_mut(), null_mut(), &mut d), 0);
            text(&Local(d))
        };
        // Windows writes some users in two letters instead of a number, so it is asked how it writes this one.
        let ours = unsafe {
            let mut d = null_mut();
            let rule: Vec<u16> = format!("D:P(A;;FA;;;{})", user_sid().unwrap()).encode_utf16().chain([0]).collect();
            ok(ConvertStringSecurityDescriptorToSecurityDescriptorW(rule.as_ptr(), SDDL_REVISION_1, &mut d, null_mut())).unwrap();
            text(&Local(d))
        };
        assert_eq!(rule, ours);
    }
}
