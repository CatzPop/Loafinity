//! The program itself, with a real engine: it starts, closes and comes back. On a desktop of its own, that nobody sees, so nothing is in front of the user.
//! Without an icon in the tray, as that would be in the user's own; so closing the window ends the program. Only Windows has such desktops.
#![cfg(windows)]

#[allow(dead_code, reason = "the tests of the view use the rest")]
#[path = "../../view/tests/world/mod.rs"]
mod world;

use loaf_core::{command::{Command, Talk}, event::EventBody, ids::{ChatId, MessageId}};
use loaf_view::{Known, Options, View};
use loaf_window::SCREEN;
use serde_json::{Value, json};
use std::{ffi::{OsStr, OsString}, os::windows::ffi::OsStrExt, path::PathBuf, ptr::{null, null_mut}, sync::Arc, time::{Duration, Instant}};
use windows_sys::{Win32::{Foundation::*, System::{StationsAndDesktops::*, Threading::*}, UI::WindowsAndMessaging::*}, core::BOOL};
use world::World;

/// On a PC at 100% one start of a program can take half a minute.
const LONG: Duration = Duration::from_secs(120);
const F6: usize = 0x75;

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> { s.as_ref().encode_wide().chain([0]).collect() }
fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let began = Instant::now();
    loop {
        if let Some(t) = f() { return t; }
        assert!(began.elapsed() < LONG, "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Desktop { name: String, desk: HDESK }

impl Desktop {
    /// From here on this thread belongs to it: messages only go to windows of the own desktop.
    fn new() -> Self {
        let name = format!("loaf-test-{}", uuid::Uuid::new_v4());
        // SAFETY: the name ends with a 0; a thread of a test has no windows.
        let desk = unsafe { CreateDesktopW(wide(&name).as_ptr(), null(), null(), 0, GENERIC_ALL, null()) };
        assert!(!desk.is_null(), "no desktop: {}", std::io::Error::last_os_error());
        assert!(unsafe { SetThreadDesktop(desk) } != 0, "{}", std::io::Error::last_os_error());
        Self { name, desk }
    }

    fn start(&self, w: &World, more: &[(&str, &str)]) -> Program<'_> {
        let engine = w.engine();
        let mut env: Vec<(OsString, OsString)> = engine.env;
        env.extend([("LOAF_PIPE".into(), (&w.pipe).into()), ("LOAF_ENGINE".into(), engine.program.into()), ("LOAF_TRAY".into(), "off".into())]);
        env.extend(more.iter().map(|(k, v)| (k.into(), v.into())));
        let old = std::env::vars_os().filter(|(k, _)| !env.iter().any(|(n, _)| n.eq_ignore_ascii_case(k)));
        let mut block: Vec<u16> = old.chain(env.iter().cloned()).flat_map(|(mut k, v)| { k.push("="); k.push(v); wide(k) }).collect();
        block.push(0);
        let (program, mut desk) = (wide(env!("CARGO_BIN_EXE_loaf-window")), wide(&self.name));
        // SAFETY: every text ends with a 0 and lives until the call is over.
        unsafe {
            let start = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, lpDesktop: desk.as_mut_ptr(), ..std::mem::zeroed() };
            let mut p: PROCESS_INFORMATION = std::mem::zeroed();
            let done = CreateProcessW(program.as_ptr(), null_mut(), null(), null(), 0, CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT, block.as_ptr().cast(), null(), &start, &mut p);
            assert!(done != 0, "{}", std::io::Error::last_os_error());
            CloseHandle(p.hThread);
            Program { desk: self, process: p.hProcess, pid: p.dwProcessId, log: log(w) }
        }
    }
}
// SAFETY: the handle is its own.
impl Drop for Desktop { fn drop(&mut self) { unsafe { CloseDesktop(self.desk); } } }

struct Program<'a> { desk: &'a Desktop, process: HANDLE, pid: u32, log: PathBuf }

fn log(w: &World) -> PathBuf { PathBuf::from(&w.engine().env.iter().find(|e| e.0 == "LOAF_DATA").unwrap().1).join("window.log") }

struct Look { pid: u32, class: Option<&'static str>, found: HWND }
unsafe extern "system" fn look(window: HWND, to: LPARAM) -> BOOL {
    // SAFETY: `to` is the `Look` of `Program::find`, which waits for this.
    let to = unsafe { &mut *(to as *mut Look) };
    let (mut pid, mut class) = (0, [0_u16; 64]);
    let n = unsafe { GetWindowThreadProcessId(window, &mut pid); GetClassNameW(window, class.as_mut_ptr(), 64) };
    let there = pid == to.pid && unsafe { IsWindowVisible(window) } != 0 && to.class.is_none_or(|c| String::from_utf16_lossy(&class[..n as usize]) == c) && !words(window).is_empty();
    if there { to.found = window; }
    i32::from(!there)
}
/// What stands in a window, or in a part of one. Asked with a message, as a part of another program tells it only so.
fn words(window: HWND) -> String {
    let (mut text, mut n) = ([0_u16; 1024], 0);
    unsafe { SendMessageTimeoutW(window, WM_GETTEXT, 1024, text.as_mut_ptr() as LPARAM, SMTO_ABORTIFHUNG, 1000, &mut n); }
    String::from_utf16_lossy(&text[..n.min(1024)])
}

impl Program<'_> {
    fn find(&self, class: Option<&'static str>) -> Option<HWND> {
        let mut l = Look { pid: self.pid, class, found: null_mut() };
        // SAFETY: `look` writes to `l`, during this call only.
        unsafe { EnumDesktopWindows(self.desk.desk, Some(look), &raw mut l as LPARAM); }
        (!l.found.is_null()).then_some(l.found)
    }
    fn window(&self) -> HWND { until("its window", || { assert!(self.runs(), "it ended"); self.find(None) }) }
    fn runs(&self) -> bool { unsafe { WaitForSingleObject(self.process, 0) == WAIT_TIMEOUT } }
    /// As a click on the cross. Gives how long it took, and with which code it ended.
    fn close(self, window: HWND) -> Duration {
        let began = Instant::now();
        let mut code = 0;
        unsafe {
            assert!(PostMessageW(window, WM_CLOSE, 0, 0) != 0);
            assert_eq!(WaitForSingleObject(self.process, LONG.as_millis() as u32), WAIT_OBJECT_0, "it doesn't end");
            GetExitCodeProcess(self.process, &mut code);
        }
        let took = began.elapsed();
        assert_eq!(code, 0, "after {took:?}");
        took
    }
}
impl Drop for Program<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() { eprintln!("---- the window's log\n{}", std::fs::read_to_string(&self.log).unwrap_or_default()); }
        // SAFETY: the handle is its own.
        unsafe { if self.runs() { TerminateProcess(self.process, 1); WaitForSingleObject(self.process, 5000); } CloseHandle(self.process); }
    }
}

fn place(window: HWND) -> [i32; 4] { let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 }; unsafe { GetWindowRect(window, &mut r); } [r.left, r.top, r.right, r.bottom] }

/// Another screen of the same kind, for a look at what the engine has. It starts none.
fn asks<T>(w: &World, what: &str, tell: Vec<Command>, f: impl Fn(&Known) -> Option<T>) -> T {
    until(what, || {
        let v = View::start(Options { pipe: w.pipe.clone(), screen: SCREEN.into(), engine: None }, || {}).unwrap();
        let k: Arc<Known> = until("the engine goes on", || { let k = v.known(); (k.told && k.settings.is_some()).then_some(k) });
        for c in tell.clone() { v.tell(c); }
        let r = f(&k);
        v.finish(Duration::from_secs(10));
        r
    })
}
fn keep(name: &str, value: Value) -> Command { Command::KeepSetting { screen: SCREEN.into(), name: name.into(), value: Some(value) } }

#[test]
fn it_starts_the_engine_ends_at_once_and_comes_back_as_it_was() {
    let w = World::new(Talk::Claude, &json!({}));
    let chats: Vec<ChatId> = ["one", "two"].iter().map(|t| w.old_chat(vec![EventBody::MessageAdded { message: MessageId::new(), text: (*t).into(), attachments: vec![] }])).collect();
    let desk = Desktop::new();

    let p = desk.start(&w, &[]);
    let window = p.window();
    let opened = asks(&w, "it keeps the chat that came up", vec![], |k| k.settings.as_ref()?.get("open")?["panes"]["all"].as_array().map(Vec::len));
    assert_eq!(opened, 1);
    // Larger text too: the size must not change with each start.
    let both = json!({ "panes": { "all": chats.iter().map(|c| json!({ "chat": c, "tab": "chat", "share": 1.0 })).collect::<Vec<_>>(), "on": 0 }, "list": 300.0 });
    unsafe { SetWindowPos(window, null_mut(), 60, 40, 900, 620, SWP_NOZORDER | SWP_NOACTIVATE); }
    let stood = place(window);
    let took = p.close(window);
    println!("it ended after {took:?}");
    assert!(took < Duration::from_secs(10), "{took:?}");

    asks(&w, "the engine goes on without it", vec![keep("open", both), keep("text_size", "large".into())], |_| Some(()));
    for round in 0..2 {
        let p = desk.start(&w, &[]);
        let window = p.window();
        assert_eq!(place(window), stood, "start {round}");
        // F6 goes to the next pane, so it is seen that there are two.
        let on = 1 - round;
        until("both chats are open again", || {
            unsafe { PostMessageW(window, WM_KEYDOWN, F6, 0x0040_0001); PostMessageW(window, WM_KEYUP, F6, 0xC040_0001_u32 as LPARAM); }
            std::thread::sleep(Duration::from_millis(1500));
            let panes = asks(&w, "", vec![], |k| Some(k.settings.as_ref()?.get("open")?["panes"].clone()));
            assert_eq!(panes["all"].as_array().unwrap().iter().map(|p| p["chat"].as_str().unwrap().to_owned()).collect::<Vec<_>>(), chats.iter().map(|c| c.0.to_string()).collect::<Vec<_>>());
            (panes["on"] == on).then_some(())
        });
        p.close(window);
    }
}

#[test]
fn a_start_that_fails_says_why() {
    let w = World::new(Talk::Claude, &json!({}));
    let desk = Desktop::new();
    // No graphics card that it could use.
    let p = desk.start(&w, &[("WGPU_BACKEND", "none")]);
    let said = until("the box", || { assert!(p.runs(), "it ended without a word"); p.find(Some("#32770")) });
    let mut part = null_mut();
    let mut all = vec![];
    loop { part = unsafe { FindWindowExW(said, part, null(), null()) }; if part.is_null() { break; } all.push(words(part)); }
    assert!(all.iter().any(|t| t.contains("Loafinity can't start: ")), "{all:?}");
    // While the box is there the user may try again: that one says it too.
    let second = desk.start(&w, &[("WGPU_BACKEND", "none")]);
    until("the box of the second", || { assert!(second.runs(), "it ended without a word"); second.find(Some("#32770")) });
    unsafe { PostMessageW(said, WM_CLOSE, 0, 0); }
    until("its end", || (!p.runs()).then_some(()));
    let log = std::fs::read_to_string(log(&w)).unwrap();
    assert!(log.contains("the window can't start"), "{log}");
}
