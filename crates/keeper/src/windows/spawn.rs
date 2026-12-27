//! Starts the agent's program. Not with Rust's own `Command`: that one can't start a program in a list of jobs yet (`spawn_with_attributes`). Put in them
//! after its start, an agent would stay behind when the keeper is ended just before that.

use crate::job::ok;
use std::{
    collections::BTreeMap, env, ffi::{OsStr, OsString}, fs::File, io, mem::{size_of, size_of_val, zeroed}, os::windows::{ffi::{OsStrExt, OsStringExt}, io::{AsRawHandle, FromRawHandle, OwnedHandle}},
    path::{Path, PathBuf, absolute}, ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0},
    System::{
        Pipes::CreatePipe, SystemInformation::GetSystemDirectoryW,
        Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
            InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW,
            TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
};

/// `file` is a full path with its ending. `env` is added to what this program has itself.
pub(crate) struct Program<'a> { pub file: &'a Path, pub args: &'a [String], pub env: &'a BTreeMap<String, String>, pub cwd: &'a Path }

/// Waits before its first step, until `go`.
pub(crate) struct Agent { pub pid: u32, process: OwnedHandle, thread: OwnedHandle }
/// The agent's input, output and errors.
pub(crate) type Lines = (File, File, File);

impl Agent {
    pub fn go(&self) -> io::Result<()> { if unsafe { ResumeThread(self.thread.as_raw_handle()) } == u32::MAX { Err(io::Error::last_os_error()) } else { Ok(()) } }
    pub fn kill(&self) { unsafe { TerminateProcess(self.process.as_raw_handle(), 1) }; }
    /// Until it has ended.
    pub fn wait(&self) { unsafe { WaitForSingleObject(self.process.as_raw_handle(), INFINITE) }; }
    /// Only after its end.
    pub fn code(&self) -> Option<i32> {
        let mut code = 0;
        let known = unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) == WAIT_OBJECT_0 && GetExitCodeProcess(self.process.as_raw_handle(), &mut code) != 0 };
        known.then_some(code.cast_signed())
    }
}

/// Windows takes `Path` and `PATH` for the same.
pub(crate) fn is_path(name: &str) -> bool { name.eq_ignore_ascii_case("path") }

/// The program in the first of these folders that has it. A name without an ending gets those that can be started.
pub(crate) fn find_in(folders: &[PathBuf], program: &Path) -> Option<PathBuf> {
    let endings: &[&str] = if program.extension().is_some_and(|e| ["exe", "com", "cmd", "bat"].iter().any(|k| e.eq_ignore_ascii_case(k))) { &[""] } else { &[".exe", ".com", ".cmd", ".bat"] };
    folders.iter().flat_map(|f| endings.iter().map(move |e| { let mut p = f.join(program).into_os_string(); p.push(e); PathBuf::from(p) })).find(|p| p.is_file())
}

/// On Mac and Linux a file must be allowed to.
pub(crate) fn may_run(_: &Path) -> bool { true }

fn is_script(file: &Path) -> bool { file.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat")) }

impl Program<'_> {
    pub fn start(&self, jobs: &[HANDLE]) -> io::Result<(Agent, Lines)> {
        let mut more = self.env.clone();
        // A `.cmd` starts others by their bare names, and Windows would look for those in the project folder first.
        if is_script(self.file) { more.entry("NoDefaultCurrentDirectoryInExePath".into()).or_insert_with(|| "1".into()); }
        let (program, mut line) = if is_script(self.file) { (system_folder()?.join("cmd.exe").into_os_string(), for_script(self.file, self.args)?) } else { (long(self.file), for_program(self.file, self.args)) };
        let (program, cwd, env) = (wide(&program)?, wide(&plain(self.cwd))?, environment(&more)?);
        no_zero(&line)?;
        line.push(0);
        let ((its_in, our_in), (our_out, its_out), (our_err, its_err)) = (pipe()?, pipe()?, pipe()?);
        let its = [&its_in, &its_out, &its_err].map(|h| h.as_raw_handle());
        for h in its { ok(unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) })?; }
        unsafe {
            let mut more = Attributes::new(2)?;
            more.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, jobs)?;
            // Only these, whatever else there is to inherit.
            more.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &its)?;
            let mut s: STARTUPINFOEXW = zeroed();
            s.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            s.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            [s.StartupInfo.hStdInput, s.StartupInfo.hStdOutput, s.StartupInfo.hStdError] = its;
            s.lpAttributeList = more.0.as_mut_ptr().cast();
            let mut p: PROCESS_INFORMATION = zeroed();
            let flags = CREATE_NO_WINDOW | CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT;
            ok(CreateProcessW(program.as_ptr(), line.as_mut_ptr(), null(), null(), 1, flags, env.as_ptr().cast(), cwd.as_ptr(), &s.StartupInfo, &mut p))?;
            let agent = Agent { pid: p.dwProcessId, process: OwnedHandle::from_raw_handle(p.hProcess), thread: OwnedHandle::from_raw_handle(p.hThread) };
            Ok((agent, (our_in.into(), our_out.into(), our_err.into())))
        }
    }
}

/// What a program can be started with beside the usual. What is put in must stay where it is until then.
struct Attributes(Vec<usize>);
impl Attributes {
    unsafe fn new(count: u32) -> io::Result<Self> {
        let mut size = 0;
        unsafe {
            // Fails, and says how much it needs.
            InitializeProcThreadAttributeList(null_mut(), count, 0, &mut size);
            let mut list = vec![0usize; size.div_ceil(size_of::<usize>())];
            ok(InitializeProcThreadAttributeList(list.as_mut_ptr().cast(), count, 0, &mut size))?;
            Ok(Self(list))
        }
    }
    unsafe fn set(&mut self, what: u32, to: &[HANDLE]) -> io::Result<()> { ok(unsafe { UpdateProcThreadAttribute(self.0.as_mut_ptr().cast(), 0, what as usize, to.as_ptr().cast(), size_of_val(to), null_mut(), null()) }) }
}
impl Drop for Attributes { fn drop(&mut self) { unsafe { DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast()) } } }

/// The end to read from and the one to write to. Nobody inherits them yet.
fn pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (mut from, mut to) = (null_mut(), null_mut());
    unsafe {
        ok(CreatePipe(&mut from, &mut to, null(), 64 << 10))?;
        Ok((OwnedHandle::from_raw_handle(from), OwnedHandle::from_raw_handle(to)))
    }
}

fn system_folder() -> io::Result<std::path::PathBuf> {
    let mut path = [0u16; 1024];
    let len = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    if len == 0 || len > path.len() { return Err(io::Error::last_os_error()); }
    Ok(OsString::from_wide(&path[..len]).into())
}

/// Windows would take only what stands before it.
fn no_zero(text: &[u16]) -> io::Result<()> { if text.contains(&0) { Err(io::Error::new(io::ErrorKind::InvalidInput, "there is a zero character in how it is started")) } else { Ok(()) } }
fn wide(s: &OsStr) -> io::Result<Vec<u16>> {
    let mut w: Vec<u16> = s.encode_wide().collect();
    no_zero(&w)?;
    w.push(0);
    Ok(w)
}

/// Without the `\\?\` that some programs put before a path: no folder to work in may have it, and `cmd` doesn't know it. As it is where that would name
/// something else.
fn plain(path: &Path) -> OsString {
    let text = path.to_string_lossy();
    let short = match text.strip_prefix(r"\\?\UNC\") { Some(p) => format!(r"\\{p}"), None => text.strip_prefix(r"\\?\").unwrap_or_default().into() };
    if Path::new(&short).is_absolute() && absolute(&short).is_ok_and(|p| p.as_os_str() == OsStr::new(&short)) { short.into() } else { path.into() }
}
/// Windows starts a program with a long path only with the `\\?\`.
fn long(path: &Path) -> OsString {
    let text = path.to_string_lossy();
    if path.as_os_str().encode_wide().count() < 248 || text.starts_with(r"\\?\") { return path.into(); }
    let Ok(full) = absolute(path) else { return path.into() };
    let mut out = OsString::from(r"\\?\");
    match full.to_string_lossy().strip_prefix(r"\\") { Some(server) => { out.push(r"UNC\"); out.push(server); } None => out.push(full) }
    out
}

/// Windows takes `Path` and `PATH` for the same, and wants them in order.
fn environment(more: &BTreeMap<String, String>) -> io::Result<Vec<u16>> {
    let mut all: BTreeMap<OsString, (OsString, OsString)> = env::vars_os().map(|(n, v)| (n.to_ascii_uppercase(), (n, v))).collect();
    all.extend(more.iter().map(|(n, v)| (n.to_ascii_uppercase().into(), (n.into(), v.into()))));
    let mut block = vec![];
    for (mut line, value) in all.into_values() {
        line.push("=");
        line.push(value);
        block.extend(wide(&line)?);
    }
    block.push(0);
    Ok(block)
}

// The rules of both are those of Rust's own `Command` (`std/src/sys/args/windows.rs`).

fn for_program(file: &Path, args: &[String]) -> Vec<u16> {
    let mut line = OsString::from("\"");
    line.push(file);
    line.push("\"");
    for a in args {
        line.push(" ");
        let quote = a.is_empty() || a.contains([' ', '\t']);
        line.push(quoted(a, quote, |c, behind| if c == '"' { "\\".repeat(behind + 1) } else { String::new() }));
    }
    line.encode_wide().collect()
}

/// A script is read by `cmd`, which takes many characters for orders.
fn for_script(file: &Path, args: &[String]) -> io::Result<Vec<u16>> {
    let mut line = OsString::from("cmd.exe /e:ON /v:OFF /d /c \"\"");
    line.push(plain(file));
    line.push("\"");
    for a in args {
        // It would end there.
        if a.contains(['\r', '\n']) { return Err(io::Error::new(io::ErrorKind::InvalidInput, "a script can't be started with a text of more than one line")); }
        line.push(" ");
        let quote = a.is_empty() || a.ends_with('\\') || a.contains(|c: char| c.is_control() || c.is_ascii() && !c.is_ascii_alphanumeric() && !r"#$*+-./:?@\_".contains(c));
        // Before a `%` something that comes to nothing: then what follows isn't taken for the name of a variable.
        line.push(quoted(a, quote, |c, behind| match c { '"' => "\\".repeat(behind) + "\"", '%' => "%%cd:~,".into(), _ => String::new() }));
    }
    line.push("\"");
    Ok(line.encode_wide().collect())
}

/// `before`: what must stand before this character, which comes after so many `\`.
fn quoted(arg: &str, quote: bool, before: impl Fn(char, usize) -> String) -> String {
    let (mut out, mut behind) = (String::from(if quote { "\"" } else { "" }), 0);
    for c in arg.chars() {
        out += &before(c, behind);
        behind = if c == '\\' { behind + 1 } else { 0 };
        out.push(c);
    }
    if quote { out += &"\\".repeat(behind); out.push('"'); }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_as_windows_wants_them() {
        for (path, is) in [(r"\\?\C:\a b", r"C:\a b"), (r"\\?\UNC\server\share\a", r"\\server\share\a"), (r"C:\a", r"C:\a"), (r"\\?\C:\a.", r"\\?\C:\a."), (r"\\?\pipe\a", r"\\?\pipe\a")] { assert_eq!(plain(path.as_ref()), is); }
        let deep = "x".repeat(250);
        for (path, is) in [(r"C:\a".to_string(), r"C:\a".to_string()), (format!(r"C:\{deep}"), format!(r"\\?\C:\{deep}")), (format!(r"\\s\a\{deep}"), format!(r"\\?\UNC\s\a\{deep}")), (format!(r"\\?\C:\{deep}"), format!(r"\\?\C:\{deep}"))] { assert_eq!(long(path.as_ref()), *is); }
    }
}
