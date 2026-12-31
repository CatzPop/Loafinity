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

    fn start(&self, w: &World, more: &[(&str, &str)]) -> Program<'_> { self.start_with(w, more, "") }
    fn start_with(&self, w: &World, more: &[(&str, &str)], args: &str) -> Program<'_> {
        let engine = w.engine();
        let mut env: Vec<(OsString, OsString)> = engine.env;
        env.extend([("LOAF_PIPE".into(), (&w.pipe).into()), ("LOAF_ENGINE".into(), engine.program.into()), ("LOAF_TRAY".into(), "off".into())]);
        // The first of two would count.
        env.retain(|(k, _)| !more.iter().any(|(n, _)| k == *n));
        env.extend(more.iter().map(|(k, v)| (k.into(), v.into())));
        let old = std::env::vars_os().filter(|(k, _)| !env.iter().any(|(n, _)| n.eq_ignore_ascii_case(k)));
        let mut block: Vec<u16> = old.chain(env.iter().cloned()).flat_map(|(mut k, v)| { k.push("="); k.push(v); wide(k) }).collect();
        block.push(0);
        let (program, mut desk, mut line) = (wide(env!("CARGO_BIN_EXE_loaf-window")), wide(&self.name), wide(format!("loaf-window {args}")));
        // SAFETY: every text ends with a 0 and lives until the call is over.
        unsafe {
            let start = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, lpDesktop: desk.as_mut_ptr(), ..std::mem::zeroed() };
            let mut p: PROCESS_INFORMATION = std::mem::zeroed();
            let done = CreateProcessW(program.as_ptr(), line.as_mut_ptr(), null(), null(), 0, CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT, block.as_ptr().cast(), null(), &start, &mut p);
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

struct Look { pid: u32, class: Option<&'static str>, visible: bool, found: HWND }
unsafe extern "system" fn look(window: HWND, to: LPARAM) -> BOOL {
    // SAFETY: `to` is the `Look` of `Program::find`, which waits for this.
    let to = unsafe { &mut *(to as *mut Look) };
    let (mut pid, mut class) = (0, [0_u16; 64]);
    let n = unsafe { GetWindowThreadProcessId(window, &mut pid); GetClassNameW(window, class.as_mut_ptr(), 64) };
    let there = pid == to.pid && (unsafe { IsWindowVisible(window) } != 0) == to.visible && to.class.is_none_or(|c| String::from_utf16_lossy(&class[..n as usize]) == c) && if to.visible { !words(window).is_empty() } else { words(window) == "Loafinity" };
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
    fn find(&self, class: Option<&'static str>) -> Option<HWND> { self.find_one(class, true) }
    fn find_one(&self, class: Option<&'static str>, visible: bool) -> Option<HWND> {
        let mut l = Look { pid: self.pid, class, visible, found: null_mut() };
        // SAFETY: `look` writes to `l`, during this call only.
        unsafe { EnumDesktopWindows(self.desk.desk, Some(look), &raw mut l as LPARAM); }
        (!l.found.is_null()).then_some(l.found)
    }
    fn window(&self) -> HWND { until("its window", || { assert!(self.runs(), "it ended"); self.find(None) }) }
    /// Another one than before.
    fn next_window(&self, before: HWND, visible: bool) -> HWND { until("another window", || { assert!(self.runs(), "it ended"); self.find_one(None, visible).filter(|w| *w != before) }) }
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
        if std::thread::panicking() {
            for visible in [true, false] { if let Some(w) = self.find_one(None, visible) { eprintln!("---- its window: visible {visible}, hangs {}", unsafe { IsHungAppWindow(w) != 0 }); } }
            eprintln!("---- the window's log\n{}", std::fs::read_to_string(&self.log).unwrap_or_default());
        }
        // SAFETY: the handle is its own.
        unsafe { if self.runs() { TerminateProcess(self.process, 1); WaitForSingleObject(self.process, 5000); } CloseHandle(self.process); }
    }
}

fn place(window: HWND) -> [i32; 4] { let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 }; unsafe { GetWindowRect(window, &mut r); } [r.left, r.top, r.right, r.bottom] }

fn press(window: HWND, key: usize) { unsafe { PostMessageW(window, WM_KEYDOWN, key, 0x0040_0001); PostMessageW(window, WM_KEYUP, key, 0xC040_0001_u32 as LPARAM); } }
/// As when the user clicks on it. This desktop never gets the keyboard, so it is only told so.
fn come_to(window: HWND) { unsafe { PostMessageW(window, WM_NCACTIVATE, 1, 0); PostMessageW(window, WM_SETFOCUS, 0, 0); } }
fn fills(window: HWND) -> bool { unsafe { IsZoomed(window) != 0 } }
/// The place of one that fills the screen goes by where it would go back to.
fn before_it_filled(window: HWND) -> [i32; 4] { unsafe { let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..std::mem::zeroed() }; GetWindowPlacement(window, &mut p); let r = p.rcNormalPosition; [r.left, r.top, r.right, r.bottom] } }

/// See `lose_for_a_test` in `main.rs`. All of it at once: the program may look at any moment.
fn take_card(lose: &std::path::Path, how: &str) { let new = lose.with_extension("new"); std::fs::write(&new, how).unwrap(); std::fs::rename(new, lose).unwrap(); }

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
            press(window, F6);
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
    assert!(all.iter().any(|t| t.contains("Loafinity can't show its window: ")), "{all:?}");
    // While the box is there the user may try again: that one says it too.
    let second = desk.start(&w, &[("WGPU_BACKEND", "none")]);
    until("the box of the second", || { assert!(second.runs(), "it ended without a word"); second.find(Some("#32770")) });
    unsafe { PostMessageW(said, WM_CLOSE, 0, 0); }
    until("its end", || (!p.runs()).then_some(()));
    let log = std::fs::read_to_string(log(&w)).unwrap();
    assert!(log.contains("no window: "), "{log}");
}

#[test]
fn one_that_fails_at_login_says_so_when_the_user_starts_it_meanwhile() {
    let w = World::new(Talk::Claude, &json!({}));
    let desk = Desktop::new();
    let p = desk.start_with(&w, &[("WGPU_BACKEND", "none")], "--at-login");
    until("its second try", || { assert!(p.runs(), "it gave up already"); std::fs::read_to_string(log(&w)).ok().filter(|l| l.contains("made anew")) });
    // It is told that the first one comes forward, and ends. On a slow PC it comes too late for that, and has a box of its own.
    let second = desk.start(&w, &[("WGPU_BACKEND", "none")]);
    until("a box of one of them", || { assert!(p.runs() || second.runs(), "both ended without a word"); p.find(Some("#32770")).or_else(|| second.find(Some("#32770"))) });
}

#[test]
fn a_window_that_filled_the_screen_does_so_again_and_goes_back_to_its_place() {
    let w = World::new(Talk::Claude, &json!({}));
    let desk = Desktop::new();
    let p = desk.start(&w, &[]);
    let window = p.window();
    unsafe { SetWindowPos(window, null_mut(), 70, 50, 910, 630, SWP_NOZORDER | SWP_NOACTIVATE); ShowWindow(window, SW_MAXIMIZE); }
    until("it fills the screen", || fills(window).then_some(()));
    let stood = before_it_filled(window);
    p.close(window);

    let p = desk.start(&w, &[]);
    let window = p.window();
    until("it fills the screen again", || fills(window).then_some(()));
    let kept = std::fs::read_to_string(log(&w).with_file_name("window.ron")).unwrap();
    assert_eq!(before_it_filled(window), stood, "{kept}");
    p.close(window);

    // At login nobody asked for it, so it fills the screen only when the user goes to it.
    let p = desk.start_with(&w, &[], "--at-login");
    let window = p.window();
    std::thread::sleep(Duration::from_secs(1));
    assert!(!fills(window) && place(window) == stood, "{:?}", place(window));
    come_to(window);
    until("it fills the screen for the user", || fills(window).then_some(()));
    assert_eq!(before_it_filled(window), stood);
    p.close(window);
}

#[test]
fn a_lost_graphics_card_gives_a_new_window() {
    let w = World::new(Talk::Claude, &json!({}));
    let desk = Desktop::new();
    let lose = w.shop().join("lose");
    let env = [("LOAF_LOSE_CARD", lose.to_str().unwrap()), ("LOAF_TRAY", "unseen")];
    let log = || std::fs::read_to_string(log(&w)).unwrap();
    let p = desk.start(&w, &env);
    let mut window = p.window();
    unsafe { SetWindowPos(window, null_mut(), 80, 60, 920, 640, SWP_NOZORDER | SWP_NOACTIVATE); }
    let stood = place(window);
    // It is kept after two seconds.
    std::thread::sleep(Duration::from_secs(4));
    // It finds out while it draws, which panics; then it is told. The second time the card isn't trusted any more.
    for (how, by) in [("", "drawn by the Card"), ("seen", "drawn by the Processor")] {
        take_card(&lose, how);
        press(window, F6);
        window = p.next_window(window, true);
        assert_eq!(place(window), stood);
        assert!(log().contains(by), "{by}\n{}", log());
    }

    // In the tray, where a second start still opens the window.
    unsafe { PostMessageW(window, WM_CLOSE, 0, 0); }
    until("it is hidden", || p.find(None).is_none().then_some(()));
    assert!(p.runs());
    let second = desk.start(&w, &env);
    until("it is open again", || p.find(None));
    until("the second one ends", || (!second.runs()).then_some(()));
}

/// Not `wgpu`'s own end of a card, but the one of Windows, as when the driver starts again. No other program notices.
#[test]
fn a_card_that_windows_takes_away_gives_a_new_window() {
    let w = World::new(Talk::Claude, &json!({}));
    let desk = Desktop::new();
    let lose = w.shop().join("lose");
    let p = desk.start(&w, &[("LOAF_LOSE_CARD", lose.to_str().unwrap()), ("WGPU_BACKEND", "dx12")]);
    let mut window = p.window();
    for by in ["drawn by the Card", "drawn by the Processor"] {
        take_card(&lose, "removed");
        press(window, F6);
        window = p.next_window(window, true);
        let log = std::fs::read_to_string(log(&w)).unwrap();
        assert!(log.contains(by), "{by}\n{log}");
    }
    p.close(window);
}

/// The window can stand there for seconds after the card was lost, and be closed.
#[test]
fn a_window_that_is_closed_as_the_card_is_lost_stays_closed() {
    let w = World::new(Talk::Claude, &json!({}));
    let desk = Desktop::new();
    let lose = w.shop().join("lose");
    let p = desk.start(&w, &[("LOAF_LOSE_CARD", lose.to_str().unwrap()), ("LOAF_TRAY", "unseen")]);
    let window = p.window();
    take_card(&lose, "seen");
    unsafe { PostMessageW(window, WM_CLOSE, 0, 0); }
    let next = until("another window", || { assert!(p.runs(), "it ended"); [true, false].into_iter().find_map(|v| p.find_one(None, v).filter(|w| *w != window)) });
    until("it is in the tray", || { assert!(p.find(None).is_none_or(|w| w == next)); p.find(None).is_none().then_some(()) });
    std::thread::sleep(Duration::from_secs(3));
    assert!(p.find(None).is_none() && p.runs(), "it stays in the tray");
    drop(p);

    // Without a tray it ends.
    let p = desk.start(&w, &[("LOAF_LOSE_CARD", lose.to_str().unwrap())]);
    let window = p.window();
    take_card(&lose, "seen");
    p.close(window);
}

#[test]
fn a_window_that_filled_the_screen_does_so_again_after_a_lost_card() {
    let w = World::new(Talk::Claude, &json!({}));
    let desk = Desktop::new();
    let lose = w.shop().join("lose");
    let p = desk.start(&w, &[("LOAF_LOSE_CARD", lose.to_str().unwrap())]);
    let mut window = p.window();
    unsafe { SetWindowPos(window, null_mut(), 90, 70, 930, 650, SWP_NOZORDER | SWP_NOACTIVATE); ShowWindow(window, SW_MAXIMIZE); }
    until("it fills the screen", || fills(window).then_some(()));
    let stood = before_it_filled(window);
    // The second time it doesn't fill it yet: the user didn't go to it.
    for _ in 0..2 {
        take_card(&lose, "seen");
        press(window, F6);
        window = p.next_window(window, true);
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!((place(window), fills(window)), (stood, false));
    }
    come_to(window);
    until("it fills the screen for the user", || fills(window).then_some(()));
    assert_eq!(before_it_filled(window), stood);
    p.close(window);
}

#[test]
fn a_card_lost_in_the_tray_leaves_the_window_there() {
    let w = World::new(Talk::Claude, &json!({}));
    let chat = w.old_chat(vec![EventBody::MessageAdded { message: MessageId::new(), text: "one".into(), attachments: vec![] }]);
    let desk = Desktop::new();
    let lose = w.shop().join("lose");
    let env = [("LOAF_LOSE_CARD", lose.to_str().unwrap()), ("LOAF_TRAY", "unseen")];
    let p = desk.start_with(&w, &env, "--at-login");
    let window = until("its window", || p.find_one(None, false));
    until("it is hidden", || { let there = p.find(None).is_none() && p.find_one(None, false).is_some() && std::fs::read_to_string(log(&w)).is_ok(); there.then_some(()) });
    std::thread::sleep(Duration::from_secs(3));
    assert!(p.find(None).is_none(), "it stays in the tray");
    take_card(&lose, "");
    // Only what the engine tells gives a hidden window a frame.
    asks(&w, "something new", vec![Command::Rename { chat, title: "Another name".into() }], |_| Some(()));
    p.next_window(window, false);
    std::thread::sleep(Duration::from_secs(3));
    assert!(p.find(None).is_none() && p.runs(), "it went to the tray again");
    let second = desk.start(&w, &env);
    until("it is open", || p.find(None));
    until("the second one ends", || (!second.runs()).then_some(()));
}
