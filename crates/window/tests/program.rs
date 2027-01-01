//! The program itself, with a real engine: it starts, closes and comes back. On a desktop of its own, that nobody sees, so nothing is in front of the user.
//! Mostly without an icon in the tray, so closing the window ends the program; [`Taskbar`] stands for the user's own where there is one. Nobody hears
//! a sound: each chat that works is with `LOAF_SOUND=unheard`. Only Windows has such desktops.
#![cfg(windows)]

#[allow(dead_code, reason = "the tests of the view use the rest")]
#[path = "../../view/tests/world/mod.rs"]
mod world;

use loaf_core::{command::{Command, Talk, When}, event::{Attachment, EventBody, Permissions}, ids::{ChatId, MessageId}, status::ChatState};
use loaf_view::{Known, Options, View};
use loaf_window::SCREEN;
use serde_json::{Value, json};
use std::{cell::RefCell, ffi::{OsStr, OsString}, os::windows::ffi::OsStrExt, path::PathBuf, ptr::{null, null_mut}, sync::{Arc, Mutex, mpsc}, time::{Duration, Instant}};
use windows_sys::{Win32::{Foundation::*, Graphics::{Dwm::*, Gdi::*}, System::{DataExchange::COPYDATASTRUCT, Pipes::GetNamedPipeServerProcessId, ProcessStatus::*, StationsAndDesktops::*, Threading::*}, UI::{Accessibility::*, HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*}}, core::BOOL};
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
        env.extend([("LOAF_PIPE".into(), (&w.pipe).into()), ("LOAF_ENGINE".into(), engine.program.into()), ("LOAF_TRAY".into(), "off".into()), ("LOAF_SOUND".into(), "unheard".into())]);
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

/// `winit` goes by the place of the key on the keyboard.
fn press(window: HWND, key: usize) { unsafe { let at = MapVirtualKeyW(key as u32, MAPVK_VK_TO_VSC) << 16; PostMessageW(window, WM_KEYDOWN, key, (at | 1) as LPARAM); PostMessageW(window, WM_KEYUP, key, (at | 0xC000_0001) as LPARAM); } }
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
        let mut pressed = None::<Instant>;
        until("both chats are open again", || {
            // Each press goes back to the other one, and only what stays for a second is kept: on a busy PC a press each second undid the one before for ever.
            if pressed.is_none_or(|p| p.elapsed() > Duration::from_secs(20)) { press(window, F6); pressed = Some(Instant::now()); }
            std::thread::sleep(Duration::from_millis(500));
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

// The tray

/// What an icon is in it: how it was told, whose it is, its words and its colours.
#[derive(Clone, Debug)]
struct Icon { window: usize, id: u32, words: String, colours: Vec<[u8; 3]> }
#[derive(Default)]
struct Shown { /** Else it answers as while it only starts. */ takes: bool, icon: Option<Icon>, asked: usize }

/// Stands for the taskbar: Windows sends all icons to the window of this class on the desktop of the program, so none comes in the user's own.
struct Taskbar { shown: Arc<Mutex<Shown>>, window: usize, thread: Option<std::thread::JoinHandle<()>> }
thread_local! { static SHOWN: RefCell<Option<Arc<Mutex<Shown>>>> = const { RefCell::new(None) }; }

unsafe extern "system" fn taskbar(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message != WM_COPYDATA { return unsafe { if message == WM_DESTROY { PostQuitMessage(0); } DefWindowProcW(window, message, w, l) }; }
    // SAFETY: Windows gives a copy that lives as long as this call.
    let (what, data) = unsafe { let c = &*(l as *const COPYDATASTRUCT); (c.dwData, std::slice::from_raw_parts(c.lpData.cast::<u8>(), c.cbData as usize)) };
    let at = |n: usize| data.get(n..n + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
    SHOWN.with_borrow(|s| {
        let mut s = s.as_ref().unwrap().lock().unwrap();
        match what {
            // An icon: a mark, what to do with it, and `NOTIFYICONDATAW` as a program of 32 bits has it.
            1 => {
                s.asked += 1;
                let (does, window, id, flags) = (at(4), at(12) as usize, at(16), at(20));
                if !s.takes { return 0; }
                if does == NIM_DELETE { return LRESULT::from(s.icon.take_if(|i| (i.window, i.id) == (window, id)).is_some()); }
                if does == NIM_ADD { s.icon = Some(Icon { window, id, words: String::new(), colours: Vec::new() }); }
                let Some(i) = s.icon.as_mut().filter(|i| (i.window, i.id) == (window, id)) else { return 0 };
                if flags & NIF_TIP != 0 { let t: Vec<u16> = data[32..].as_chunks::<2>().0.iter().take(128).map(|b| u16::from_le_bytes(*b)).take_while(|c| *c != 0).collect(); i.words = String::from_utf16_lossy(&t); }
                if flags & NIF_ICON != 0 { i.colours = colours(at(28) as usize as HICON); }
                1
            }
            // Where it stands: first its left top, then its right bottom.
            3 => if at(4) == 1 { 0x0010_0010 } else { 0x0020_0020 },
            _ => 0,
        }
    })
}
/// Of all that isn't see-through in it; none when it can't be read.
fn colours(icon: HICON) -> Vec<[u8; 3]> {
    unsafe {
        let mut i: ICONINFO = std::mem::zeroed();
        if GetIconInfo(icon, &mut i) == 0 { return Vec::new(); }
        let mut b = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: 32, biHeight: -32, biPlanes: 1, biBitCount: 32, ..std::mem::zeroed() }, ..std::mem::zeroed() };
        let (screen, mut all) = (GetDC(null_mut()), vec![[0_u8; 4]; 32 * 32]);
        let lines = GetDIBits(screen, i.hbmColor, 0, 32, all.as_mut_ptr().cast(), &mut b, DIB_RGB_COLORS);
        ReleaseDC(null_mut(), screen); DeleteObject(i.hbmColor); DeleteObject(i.hbmMask);
        all.iter().filter(|p| lines == 32 && p[3] == 255).map(|p| [p[2], p[1], p[0]]).collect()
    }
}

impl Taskbar {
    /// Before any program starts there.
    fn new(desk: &Desktop) -> Self {
        let shown = Arc::<Mutex<Shown>>::default();
        let (tell, told) = mpsc::channel();
        let (own, name) = (shown.clone(), desk.name.clone());
        let thread = std::thread::spawn(move || unsafe {
            let desk = OpenDesktopW(wide(&name).as_ptr(), 0, 0, GENERIC_ALL);
            assert!(SetThreadDesktop(desk) != 0);
            SHOWN.set(Some(own));
            let class = wide("Shell_TrayWnd");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(taskbar), lpszClassName: class.as_ptr(), ..std::mem::zeroed() });
            tell.send(CreateWindowExW(0, class.as_ptr(), null(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), null_mut(), null()) as usize).unwrap();
            let mut m: MSG = std::mem::zeroed();
            while GetMessageW(&mut m, null_mut(), 0, 0) > 0 { DispatchMessageW(&m); }
        });
        let window = told.recv().unwrap();
        let bar = Self { shown, window, thread: Some(thread) };
        // Taking away an icon that isn't there does nothing anywhere. It comes here, so what the program tells does too.
        unsafe { Shell_NotifyIconW(NIM_DELETE, &NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: window as HWND, uID: 77, ..std::mem::zeroed() }); }
        assert_eq!(bar.shown.lock().unwrap().asked, 1, "Windows tells it another taskbar: don't start a program with an icon");
        bar
    }
    fn takes(&self) { self.shown.lock().unwrap().takes = true; }
    /// As the taskbar tells all windows when it comes.
    fn comes(&self, p: &Program) {
        self.takes();
        let w = until("the window of the icon", || p.part("tray_icon_app"));
        unsafe { PostMessageW(w, RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()), 0, 0); }
    }
    fn icon(&self) -> Option<Icon> { self.shown.lock().unwrap().icon.clone() }
    /// As the menu tells it. Windows opens none on a desktop that nobody sees, and tells no place of the mouse, so a click can't be tried.
    fn pick(&self, what: usize) { let i = until("the icon", || self.icon()); unsafe { PostMessageW(i.window as HWND, WM_COMMAND, what, 0); } }
}
/// The menu in `system.rs`, as `muda` numbers what stands in it, the line between too.
const OPEN: usize = 1000;
const QUIT: usize = 1002;
const QUIT_ALL: usize = 1003;
impl Drop for Taskbar { fn drop(&mut self) { unsafe { PostMessageW(self.window as HWND, WM_CLOSE, 0, 0); } if let Some(t) = self.thread.take() { t.join().ok(); } } }

struct Part { pid: u32, class: &'static str, found: HWND }
unsafe extern "system" fn part(window: HWND, to: LPARAM) -> BOOL {
    // SAFETY: as in `look`.
    let to = unsafe { &mut *(to as *mut Part) };
    let (mut pid, mut class) = (0, [0_u16; 64]);
    let n = unsafe { GetWindowThreadProcessId(window, &mut pid); GetClassNameW(window, class.as_mut_ptr(), 64) };
    if pid == to.pid && String::from_utf16_lossy(&class[..n as usize]) == to.class { to.found = window; }
    i32::from(to.found.is_null())
}
impl Program<'_> {
    /// Any window of it, whatever stands in it.
    fn part(&self, class: &'static str) -> Option<HWND> { let mut l = Part { pid: self.pid, class, found: null_mut() }; unsafe { EnumDesktopWindows(self.desk.desk, Some(part), &raw mut l as LPARAM); } (!l.found.is_null()).then_some(l.found) }
    fn ends(&self) { until("it ends", || (!self.runs()).then_some(())); }
    /// How long the processor worked for it.
    fn worked(&self) -> Duration { worked(self.process) }
    /// A question was played to its end, or there is nothing on this PC to play it with.
    fn sounded(&self) -> bool { let s = self.said(); s.contains("it sounded: YourTurn") || s.contains("sound: YourTurn") && s.contains("no sound: ") }
    fn said(&self) -> String { std::fs::read_to_string(&self.log).unwrap_or_default() }
}

/// The pid of the engine that runs.
fn engine(w: &World) -> u32 {
    use std::os::windows::io::AsRawHandle;
    let pipe = until("the engine", || std::fs::File::options().read(true).write(true).open(format!(r"\\.\pipe\{}", w.pipe)).ok());
    let mut pid = 0;
    assert!(unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } != 0);
    pid
}
fn worked(process: HANDLE) -> Duration { unsafe { let mut t: [FILETIME; 4] = std::mem::zeroed(); let [a, b, c, d] = &mut t; GetProcessTimes(process, a, b, c, d); Duration::from_nanos([t[2], t[3]].iter().map(|t| (u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)) * 100).sum()) } }

#[link(name = "ntdll")]
unsafe extern "system" { fn NtSuspendProcess(process: HANDLE) -> i32; fn NtResumeProcess(process: HANDLE) -> i32; }
/// A program that stands still until this is dropped. What is posted to its window meanwhile waits.
struct Still(HANDLE);
impl Still {
    fn new(pid: u32) -> Self {
        assert!(pid != 0 && pid != std::process::id());
        // SAFETY: a program of this test; the handle is its own.
        unsafe { let p = OpenProcess(PROCESS_SUSPEND_RESUME, 0, pid); assert!(!p.is_null() && NtSuspendProcess(p) >= 0); Self(p) }
    }
    fn window(w: HWND) -> Self { let mut pid = 0; unsafe { GetWindowThreadProcessId(w, &mut pid); } Self::new(pid) }
    fn engine(w: &World) -> Self { Self::new(engine(w)) }
}
impl Drop for Still { fn drop(&mut self) { unsafe { NtResumeProcess(self.0); CloseHandle(self.0); } } }

/// In points from the left top of what is in the window, without the user's mouse. All of it at once: as that is elsewhere, Windows tells the window right after the
/// move that the mouse left it, and a click after that counts nowhere. A box that is clicked so takes only what is typed at once: `egui` takes the keyboard out of it
/// when the mouse leaves in the same frame.
fn click(window: HWND, x: i32, y: i32) {
    let _still = Still::window(window);
    let at = |n: i32| n * unsafe { GetDpiForWindow(window) } as i32 / 96;
    // A move to where it was already isn't told on.
    for (m, w, x) in [(WM_MOUSEMOVE, 0, x + 1), (WM_MOUSEMOVE, 0, x), (WM_LBUTTONDOWN, 1, x), (WM_LBUTTONUP, 0, x)] { unsafe { PostMessageW(window, m, w, (at(y) << 16 | at(x)) as LPARAM); } }
}
/// In points too. A small screen leaves less than the usual 1280 by 800, so what is to be clicked is counted from here.
fn right_bottom(window: HWND) -> (i32, i32) { let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 }; let of = unsafe { GetClientRect(window, &mut r); GetDpiForWindow(window) } as i32; (r.right * 96 / of, r.bottom * 96 / of) }
fn middle(window: HWND) -> (i32, i32) { let (x, y) = right_bottom(window); (x / 2, y / 2) }
/// As a screen keyboard types: the key says nothing, and the letter comes with it. Of a real key Windows puts the letter behind all that is posted, also behind the end of
/// that key, and then `winit` drops it.
/// It stands still meanwhile: when it looks between the key and its letter, `winit` drops the letter.
fn write(window: HWND, words: &str) { let _still = Still::window(window); for c in words.encode_utf16() { for (m, w, l) in [(WM_KEYDOWN, VK_PACKET.into(), 1), (WM_CHAR, c.into(), 1), (WM_KEYUP, VK_PACKET.into(), 0xC000_0001_u32 as LPARAM)] { unsafe { PostMessageW(window, m, w, l); } } } }
/// What stands in the box of one of the chats, as the engine has it.
fn draft(k: &Known) -> Option<String> { Some(k.settings.as_ref()?.iter().find(|(n, _)| n.starts_with("draft "))?.1["text"].as_str()?.to_owned()) }

/// On the screen, if the desktop was one that is seen: shown, and not cloaked by itself.
fn seen(window: HWND) -> bool { let mut cloaked = 0_u32; unsafe { DwmGetWindowAttribute(window, DWMWA_CLOAKED as u32, (&raw mut cloaked).cast(), 4); IsWindowVisible(window) != 0 && cloaked & DWM_CLOAKED_APP == 0 } }
/// Of all windows on this desktop.
fn has_keyboard(window: HWND) -> bool { unsafe { let mut g = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..std::mem::zeroed() }; GetGUIThreadInfo(GetWindowThreadProcessId(window, null_mut()), &mut g) != 0 && g.hwndActive == window } }
fn message() -> Vec<EventBody> { vec![EventBody::MessageAdded { message: MessageId::new(), text: "one".into(), attachments: vec![] }] }
fn start(w: &World, text: &str) -> Command { Command::Start { agent: "fake".into(), folder: w.shop(), text: Some(text.into()), attachments: vec![], model: None, effort: None, permissions: Permissions::AskFirst, folders: vec![] } }
fn one_opened(w: &World) { asks(w, "the first chat comes up", vec![], |k| k.settings.as_ref()?.get("open").map(|_| ())); }
/// Tells the engine, and waits until it is so.
fn tells(w: &World, what: &str, tell: Command, f: impl Fn(&Known) -> bool) {
    let v = View::start(Options { pipe: w.pipe.clone(), screen: SCREEN.into(), engine: None }, || {}).unwrap();
    until("the engine", || v.known().told.then_some(()));
    v.tell(tell);
    until(what, || f(&v.known()).then_some(()));
    v.finish(Duration::from_secs(10));
}
fn working(k: &Known) -> bool { k.chats.values().any(|c| c.state == ChatState::Working) }

#[test]
fn at_login_nothing_is_seen_until_the_user_wants_it() {
    let w = World::new(Talk::Claude, &json!({}));
    let desk = Desktop::new();
    let env = [("LOAF_TRAY", "unseen"), ("LOAF_LOG", "warn,loaf_window=debug")];
    let watch = Watch::new(&desk);
    let p = desk.start_with(&w, &env, "--at-login");
    // As fast as it can: a flash is a few milliseconds.
    let mut since = None::<Instant>;
    let window = until("it is in the tray", || {
        let began = Instant::now();
        while began.elapsed() < Duration::from_millis(100) {
            let Some(w) = p.part("Window Class").filter(|w| unsafe { IsWindowVisible(*w) } != 0) else { continue };
            assert!(!seen(w), "it flashed up");
        }
        if p.said().contains("to the tray") { since.get_or_insert_with(Instant::now); }
        p.find_one(None, false).filter(|_| since.is_some_and(|s| s.elapsed() > Duration::from_secs(2)))
    });
    println!("the keyboard is at it: {}", has_keyboard(window));
    let all = watch.of(window);
    println!("{all:?}");
    // It has to be shown, else this proves nothing, and only while it is cloaked.
    let shown = all.iter().position(|e| *e == EVENT_OBJECT_SHOW).expect("it was never shown");
    let last = |e| all[..shown].iter().rposition(|x| *x == e);
    assert!(last(EVENT_OBJECT_CLOAKED).is_some() && last(EVENT_OBJECT_CLOAKED) > last(EVENT_OBJECT_UNCLOAKED), "it flashed up: {all:?}");
    let second = desk.start(&w, &env);
    until("it is open", || seen(window).then_some(()));
    second.ends();
    // The keyboard is in the box of the page for a new chat, though the window was drawn before it was seen.
    asks(&w, "it is known what the agent can do", vec![], |k| k.agents.iter().any(|a| a.id.0 == "fake" && a.abilities.images).then_some(()));
    write(window, "go");
    std::thread::sleep(Duration::from_secs(1));
    let (x, y) = middle(window);
    click(window, x - 205, y + 98);
    asks(&w, "it starts with what was typed", vec![], |k| (!k.chats.is_empty()).then_some(()));
    drop(p);
    // Of a program that was ended by force Windows frees the lock only a moment later, and one at login ends at once when there is another.
    let lock = std::fs::File::options().write(true).open(log(&w).with_file_name("window.lock")).unwrap();
    until("the first one is gone", || lock.try_lock().ok());
    drop(lock);
    // Without a tray it has to be seen.
    let p = desk.start_with(&w, &[], "--at-login");
    until("it is there without a tray", || { assert!(p.runs(), "it ended"); p.find(None).filter(|w| seen(*w)) });
}

#[test]
fn the_icon_opens_the_window_counts_the_questions_and_quits() {
    let w = World::new(Talk::Claude, &json!({ "turns": [{ "when": "ask", "do": [{ "question": { "text": "Which colour?", "options": ["Red", "Blue"] } }, { "text": "thanks" }] }] }));
    w.old_chat(message());
    let desk = Desktop::new();
    let bar = Taskbar::new(&desk);
    let env = [("LOAF_TRAY", "on"), ("LOAF_LOG", "warn,loaf_window=debug")];
    let p = desk.start_with(&w, &env, "--at-login");
    until("it is in the tray", || p.said().contains("to the tray").then_some(()));
    // What is so at its start makes no sound.
    one_opened(&w);
    // The taskbar comes only now, as after a login. Then all is there that changed before.
    tells(&w, "it asks", start(&w, "ask me"), |k| k.list.your_turn.len() == 1);
    until("it is heard", || p.sounded().then_some(()));
    assert!(bar.icon().is_none());
    bar.comes(&p);
    let amber = loaf_look::AMBER.to_array();
    until("the icon is amber and counts", || bar.icon().filter(|i| i.words == "Loafinity: 1 chat waits for you" && i.colours.contains(&[amber[0], amber[1], amber[2]])));

    bar.pick(OPEN);
    let window = p.window();
    until("it is open", || seen(window).then_some(()));
    unsafe { PostMessageW(window, WM_CLOSE, 0, 0); }
    until("it is hidden", || p.find(None).is_none().then_some(()));
    bar.pick(OPEN);
    until("it is open again", || p.find(None));

    bar.pick(QUIT);
    p.ends();
    assert!(bar.icon().is_none(), "it takes its icon with it");
    w.engine_ends();
}

#[test]
fn quitting_stops_the_chats_only_when_the_user_says_so() {
    let w = World::new(Talk::Claude, &json!({ "turns": [{ "when": "stay", "do": [{ "text": "here I stay" }, { "hang": "quiet" }] }] }));
    let desk = Desktop::new();
    let bar = Taskbar::new(&desk);
    bar.takes();
    let env = [("LOAF_TRAY", "on")];
    let p = desk.start(&w, &env);
    p.window();
    tells(&w, "it works", start(&w, "stay"), working);
    bar.pick(QUIT);
    p.ends();
    w.engine_ends();
    let p = desk.start(&w, &env);
    p.window();
    assert!(asks(&w, "the chat", vec![], |k| Some(working(k))), "it goes on");
    bar.pick(QUIT_ALL);
    p.ends();
    w.engine_ends();
    let p = desk.start(&w, &env);
    p.window();
    assert!(!asks(&w, "the chat", vec![], |k| Some(working(k))), "it is stopped");
}

#[test]
fn without_an_engine_a_quit_that_can_not_be_is_said_each_time() {
    let w = World::new(Talk::Claude, &json!({}));
    let desk = Desktop::new();
    let bar = Taskbar::new(&desk);
    bar.takes();
    let p = desk.start_with(&w, &[("LOAF_TRAY", "on"), ("LOAF_LOG", "warn,loaf_window=debug"), ("LOAF_ENGINE", "no-such-engine.exe")], "--at-login");
    until("it is in the tray", || p.said().contains("to the tray").then_some(()));
    for _ in 0..2 {
        until("it is hidden", || p.find(None).is_none().then_some(()));
        let began = Instant::now();
        bar.pick(QUIT_ALL);
        let window = p.window();
        println!("it came up after {:?}", began.elapsed());
        std::thread::sleep(Duration::from_secs(1));
        assert!(p.runs() && seen(window));
        unsafe { PostMessageW(window, WM_CLOSE, 0, 0); }
    }
    // One "Stay" is enough for both: else the engine that comes now is told to quit.
    until("it is hidden", || p.find(None).is_none().then_some(()));
    bar.pick(OPEN);
    let window = p.window();
    std::thread::sleep(Duration::from_secs(1));
    let (x, y) = middle(window);
    click(window, x + 244, y - 30);
    std::thread::sleep(Duration::from_secs(1));
    w.engine_alone();
    assert!(!asks(&w, "the chats", vec![], |k| Some(working(k))));
    std::thread::sleep(Duration::from_secs(8));
    assert!(p.runs(), "it quit after all");
    bar.pick(QUIT);
    p.ends();
}

#[test]
fn what_is_split_and_typed_just_before_a_quit_is_there_again() {
    let w = World::new(Talk::Claude, &json!({}));
    for _ in 0..2 { w.old_chat(message()); }
    let desk = Desktop::new();
    let bar = Taskbar::new(&desk);
    bar.takes();
    let p = desk.start(&w, &[("LOAF_TRAY", "on")]);
    let window = p.window();
    one_opened(&w);
    // "Split", and the box on the right, as fast as a user could.
    let (x, y) = right_bottom(window);
    click(window, x - 100, 25);
    std::thread::sleep(Duration::from_millis(300));
    click(window, x - 240, y - 75);
    let began = Instant::now();
    write(window, "abc");
    bar.pick(QUIT);
    println!("asked to quit after {:?}", began.elapsed());
    p.ends();
    w.engine_ends();

    let p = desk.start(&w, &[]);
    p.window();
    let there = asks(&w, "the settings", vec![], |k| Some((draft(k), k.settings.as_ref()?.get("open")?["panes"]["all"].as_array()?.len())));
    assert_eq!(there, (Some("abc".into()), 2));
}

#[test]
fn in_the_tray_it_costs_nothing_and_the_keyboard_comes_back() {
    let count = json!({ "when": "count", "do": [{ "count": { "to": 100_000, "per_block": 1000 } }] });
    let ask = json!({ "when": "ask", "do": [{ "question": { "text": "Which colour?", "options": ["Red", "Blue"] } }, { "text": "thanks" }] });
    let w = World::new(Talk::Claude, &json!({ "every_ms": 50, "turns": [count, ask] }));
    w.old_chat(message());
    let desk = Desktop::new();
    let env = [("LOAF_TRAY", "unseen"), ("LOAF_LOG", "warn,loaf_window=debug")];
    let p = desk.start(&w, &env);
    let window = p.window();
    one_opened(&w);
    let (x, y) = right_bottom(window);
    // With nothing in it, "Send" gives the box the keyboard.
    let mut clicked = None::<Instant>;
    until("the keyboard is in the box", || {
        if clicked.is_none_or(|c| c.elapsed() > Duration::from_secs(20)) { click(window, x - 133, y - 41); std::thread::sleep(Duration::from_millis(500)); write(window, "ab"); clicked = Some(Instant::now()); }
        asks(&w, "the settings", vec![], |k| k.settings.as_ref().map(|_| draft(k))).filter(|d| d == "ab")
    });
    let to_the_tray = || { unsafe { PostMessageW(window, WM_CLOSE, 0, 0); } until("it is hidden", || p.find(None).is_none().then_some(())); std::thread::sleep(Duration::from_secs(1)); };
    let back = || { let second = desk.start(&w, &env); until("it is open", || p.find(None)); second.ends(); };
    to_the_tray();
    back();
    write(window, "cd");
    asks(&w, "the keyboard is in the box again", vec![], |k| draft(k).filter(|d| d == "abcd"));

    tells(&w, "it works", start(&w, "count"), working);
    // Of one processor. `LOAF_LONG`: over half a minute.
    let part = |secs| { let (at, before) = (Instant::now(), p.worked()); std::thread::sleep(Duration::from_secs(secs)); (p.worked() - before).as_secs_f64() / at.elapsed().as_secs_f64() };
    let open = part(5);
    to_the_tray();
    let hidden = part(if std::env::var_os("LOAF_LONG").is_some() { 30 } else { 8 });
    println!("of one processor: open {open:.3}, in the tray {hidden:.3}");
    assert!(hidden < 0.05 && hidden < open / 2.0, "open {open}, in the tray {hidden}");
    assert!(asks(&w, "the chat", vec![], |k| Some(working(k))), "it still works");

    back();
    unsafe { ShowWindow(window, SW_SHOWMINNOACTIVE); }
    until("it is minimized", || (unsafe { IsIconic(window) } != 0).then_some(()));
    tells(&w, "it asks", start(&w, "ask me"), |k| k.list.your_turn.len() == 1);
    until("a question is heard while it is minimized", || p.sounded().then_some(()));
}

/// What the window costs, with 200 old chats. `cargo build --release -p loaf-window --examples`, then
/// `cargo test --release -p loaf-window --test program -- --ignored --nocapture what_it_costs`; the last numbers are in `docs/look/README.md`.
#[test]
#[ignore = "it measures, and only a release build tells"]
fn what_it_costs() {
    let w = World::new(Talk::Claude, &json!({ "every_ms": 50, "turns": [{ "when": "count", "do": [{ "count": { "to": 1_000_000, "per_block": 1000 } }] }] }));
    for _ in 0..200 { w.old_chat(message()); }
    let desk = Desktop::new();
    // A window is shown with its first picture in it.
    let start_it = || { let at = Instant::now(); let p = desk.start(&w, &[]); let window = until("its window", || p.find(None)); (p, window, at.elapsed()) };
    let (p, window, first) = start_it();
    one_opened(&w);
    p.close(window);
    let (p, window, again) = start_it();
    println!("the first picture, after {first:?} without an engine, {again:?} with one");
    come_to(window);
    std::thread::sleep(Duration::from_secs(3));

    let mb = |p: HANDLE| unsafe { let mut m: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed(); m.cb = size_of_val(&m) as u32; assert!(K32GetProcessMemoryInfo(p, (&raw mut m).cast(), m.cb) != 0); (m.PrivateUsage >> 20, m.WorkingSetSize >> 20) };
    let engine = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, engine(&w)) };
    let part = |what: &str| {
        let (at, one, two) = (Instant::now(), worked(p.process), worked(engine));
        std::thread::sleep(Duration::from_secs(10));
        let of = |now: Duration, before: Duration| (now - before).as_secs_f64() / at.elapsed().as_secs_f64();
        let (one, two) = (of(worked(p.process), one), of(worked(engine), two));
        println!("{what}: of one processor {one:.4}, its engine {two:.4}; memory of its own and in use, MB: {:?}, its engine {:?}", mb(p.process), mb(engine));
        one
    };
    let rest = part("at rest");
    let open = asks(&w, "the open chat", vec![], |k| k.chats.keys().max().copied());
    let send = Command::Send { chat: open, text: "count".into(), attachments: vec![], when: When::Soon };
    let work = |k: &Known| k.chats.values().filter(|c| c.state == ChatState::Working).count();
    tells(&w, "the open one works", send, |k| work(k) == 1);
    for n in 2..=10 { tells(&w, "one more works", start(&w, "count"), |k| work(k) == n); }
    let ten = part("ten chats work");
    unsafe { CloseHandle(engine); }
    assert!(rest < 0.01 && ten < 1.0, "at rest {rest}, with ten chats {ten}");
}

/// The engine stands still, so it takes the picture only when the window is in the tray.
#[test]
fn a_new_chat_that_waits_for_its_picture_starts_in_the_tray() {
    let w = World::new(Talk::Claude, &json!({}));
    let shot = w.shop().join("shot.png");
    image::RgbaImage::new(300, 200).save(&shot).unwrap();
    let desk = Desktop::new();
    let p = desk.start(&w, &[("LOAF_TRAY", "unseen"), ("LOAF_LOG", "warn,loaf_window=debug")]);
    let window = p.window();
    // The page for a new chat comes by itself, as there is no chat.
    asks(&w, "it is known what the agent can do", vec![], |k| k.agents.iter().any(|a| a.id.0 == "fake" && a.abilities.images).then_some(()));
    let (x, y) = middle(window);
    // The keyboard is in the box already.
    write(window, "go");
    // In one frame with the click after it the box would lose the keyboard before it takes them.
    std::thread::sleep(Duration::from_secs(1));
    let mut clicked = None::<Instant>;
    let picker = until("the picker", || {
        if clicked.is_none_or(|c| c.elapsed() > Duration::from_secs(3)) { click(window, x - 125, y + 98); clicked = Some(Instant::now()); }
        p.find(Some("#32770"))
    });
    // What is typed before it is ready is gone again.
    let name = shot.to_str().unwrap();
    let still = RefCell::new(None);
    let mut typed = None::<Instant>;
    until("it is picked", || {
        if p.find(Some("#32770")).is_none() { return Some(()); }
        if typed.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) { return None; }
        let mut edit: HWND = null_mut();
        unsafe extern "system" fn edits(w: HWND, to: LPARAM) -> BOOL { let mut c = [0_u16; 8]; unsafe { let n = GetClassNameW(w, c.as_mut_ptr(), 8); if String::from_utf16_lossy(&c[..n as usize]) == "Edit" && IsWindowVisible(w) != 0 { *(to as *mut HWND) = w; return 0; } } 1 }
        unsafe { EnumChildWindows(picker, Some(edits), &raw mut edit as LPARAM); }
        if edit.is_null() { return None; }
        if words(edit) == name { still.borrow_mut().get_or_insert_with(|| Still::engine(&w)); unsafe { PostMessageW(picker, WM_COMMAND, IDOK as WPARAM, 0); } }
        else { let mut n = 0; unsafe { SendMessageTimeoutW(edit, WM_SETTEXT, 0, wide(name).as_ptr() as LPARAM, SMTO_ABORTIFHUNG, 5000, &mut n); } }
        typed = Some(Instant::now());
        None
    });
    std::thread::sleep(Duration::from_millis(500));
    // "Start" stays where it is when the file comes above it.
    // Both in one frame, as on a slow PC: the click counts all the same.
    let both = Still::window(window);
    click(window, x - 205, y + 98);
    unsafe { PostMessageW(window, WM_CLOSE, 0, 0); }
    drop(both);
    until("it is hidden", || p.find(None).is_none().then_some(()));
    drop(still);
    let v = View::start(Options { pipe: w.pipe.clone(), screen: SCREEN.into(), engine: None }, || {}).unwrap();
    let chat = until("it starts", || v.known().chats.keys().next().copied());
    v.show([chat]);
    let with = until("its message", || v.known().open.get(&chat).and_then(|o| o.events.iter().find_map(|e| match &e.body { EventBody::MessageAdded { text, attachments, .. } => Some((text.clone(), attachments.clone())), _ => None })));
    assert!(with.0 == "go" && matches!(with.1[..], [Attachment::Image { .. }]), "{with:?}");
    assert!(p.find(None).is_none(), "it stays in the tray");
    v.finish(Duration::from_secs(10));
}

/// Which window, and what.
type Happened = Vec<(usize, u32)>;
/// What happens to the windows of a desktop, in its order: a flash can be too short to be met by looking.
struct Watch { all: Arc<Mutex<Happened>>, thread: u32, over: Option<std::thread::JoinHandle<()>> }
thread_local! { static HAPPENS: RefCell<Arc<Mutex<Happened>>> = RefCell::default(); }
unsafe extern "system" fn happens(_: HWINEVENTHOOK, event: u32, window: HWND, object: i32, child: i32, _: u32, _: u32) { if (object, child) == (OBJID_WINDOW, 0) { HAPPENS.with_borrow(|h| h.lock().unwrap().push((window as usize, event))); } }
impl Watch {
    fn new(desk: &Desktop) -> Self {
        let (tell, told) = mpsc::channel();
        let (all, name) = (Arc::<Mutex<Vec<_>>>::default(), desk.name.clone());
        let own = all.clone();
        let over = std::thread::spawn(move || unsafe {
            assert!(SetThreadDesktop(OpenDesktopW(wide(&name).as_ptr(), 0, 0, GENERIC_ALL)) != 0);
            HAPPENS.set(own);
            let hook = SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED, null_mut(), Some(happens), 0, 0, WINEVENT_OUTOFCONTEXT);
            assert!(!hook.is_null());
            let mut m: MSG = std::mem::zeroed();
            // Makes the queue that `drop` writes to.
            PeekMessageW(&mut m, null_mut(), 0, 0, PM_NOREMOVE);
            tell.send(GetCurrentThreadId()).unwrap();
            while GetMessageW(&mut m, null_mut(), 0, 0) > 0 { DispatchMessageW(&m); }
            UnhookWinEvent(hook);
        });
        Self { all, thread: told.recv().unwrap(), over: Some(over) }
    }
    fn of(&self, window: HWND) -> Vec<u32> { self.all.lock().unwrap().iter().filter(|(w, e)| *w == window as usize && [EVENT_OBJECT_SHOW, EVENT_OBJECT_HIDE, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED].contains(e)).map(|e| e.1).collect() }
}
impl Drop for Watch { fn drop(&mut self) { unsafe { PostThreadMessageW(self.thread, WM_QUIT, 0, 0); } if let Some(t) = self.over.take() { t.join().ok(); } } }
