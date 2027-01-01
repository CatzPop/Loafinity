//! The box under a chat over a real engine and the fake agent: a picture that is dropped goes along, and what isn't sent is there at the next start.
//! No window comes up: the frames are drawn into nothing. Nothing is sent but to a chat of the fake agent.
//! The windows of the system to pick files in, and what was copied: only on Windows, where nobody sees it (`mod system`).

#[allow(dead_code, reason = "the tests of the view use the rest")]
#[path = "../../view/tests/world/mod.rs"]
mod world;

use egui::{Context, Event, Id, Key, Modifiers, RawInput, Rect, vec2};
use loaf_core::{command::Talk, event::{Attachment, EventBody, TurnEnd}, ids::ChatId};
use loaf_view::{Known, Options, View};
use loaf_window::{App, Engine, Go, SCREEN, Tab};
use std::{sync::Arc, time::{Duration, Instant}};

struct Screen { app: App, ctx: Context, chat: ChatId, began: Instant }

impl Screen {
    /// With this chat open.
    fn new(w: &world::World, chat: ChatId) -> Self {
        let ctx = Context::default();
        loaf_look::apply(&ctx);
        let view = View::start(Options { pipe: w.pipe.clone(), screen: SCREEN.into(), engine: Some(w.engine()) }, || {}).unwrap();
        let mut s = Self { app: App::new(Engine::Real(view)), ctx, chat, began: Instant::now() };
        s.until("the chat comes up", |k| k.settings.is_some() && k.open.get(&chat).is_some_and(|o| o.ready));
        s
    }
    fn frame(&mut self, input: RawInput) -> Arc<Known> {
        let Engine::Real(v) = &self.app.engine else { unreachable!() };
        let known = v.known();
        let input = RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))), time: Some(self.began.elapsed().as_secs_f64()), ..input };
        let _ = self.ctx.run(input, |ctx| self.app.frame(ctx, &known, 0));
        known
    }
    fn events(&mut self, events: Vec<Event>) { self.frame(RawInput { events, ..Default::default() }); }
    fn write(&mut self, words: &str) {
        self.ctx.memory_mut(|m| m.request_focus(Id::new(("message", self.chat))));
        self.events(vec![]);
        self.events(vec![Event::Text(words.into())]);
    }
    fn enter(&mut self) { self.events(vec![Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]); }
    /// On a PC at 100% one start of a program can take half a minute.
    fn until(&mut self, what: &str, f: impl Fn(&Known) -> bool) {
        let began = Instant::now();
        loop {
            let k = self.frame(RawInput::default());
            if f(&k) { return; }
            assert!(began.elapsed() < Duration::from_secs(120), "never: {what}\nlink {:?}\nsettings {:?}\nasked {:?}\nopen {:?}", k.link, k.settings, k.asked.values().map(|a| &a.how).collect::<Vec<_>>(), k.open);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
/// The files that went with this message.
fn with(k: &Known, words: &str) -> Option<Vec<Attachment>> { k.open.values().flat_map(|o| o.events.iter()).find_map(|e| match &e.body { EventBody::MessageAdded { text, attachments, .. } if text == words => Some(attachments.clone()), _ => None }) }
fn draft(k: &Known, chat: ChatId) -> Option<String> { k.settings.as_ref()?.get(&format!("draft {chat}"))?["text"].as_str().map(String::from) }

#[test]
fn a_picture_goes_along_and_what_is_not_sent_comes_back() {
    let w = world::World::new(Talk::Claude, &serde_json::json!({}));
    let chat = w.old_chat(vec![EventBody::TurnStarted, EventBody::TurnEnded { end: TurnEnd::Finished, need: None }]);
    let (shot, note) = (w.shop().join("shot.png"), w.shop().join("note.txt"));
    image::RgbaImage::new(300, 200).save(&shot).unwrap();
    std::fs::write(&note, "hello").unwrap();

    let mut s = Screen::new(&w, chat);
    s.write("look at these");
    s.frame(RawInput { dropped_files: [&shot, &note].map(|p| egui::DroppedFile { path: Some(p.clone()), ..Default::default() }).into(), ..Default::default() });
    s.enter();
    // The user looks at something else before the engine has the picture.
    s.app.go(Go::Tab(chat, Tab::Code), &s.known());
    s.until("it goes out", |k| with(k, "look at these").is_some_and(|a| matches!(&a[..], [Attachment::Path { .. }, Attachment::Image { .. }] | [Attachment::Image { .. }, Attachment::Path { .. }])));
    s.until("the agent answers", |k| k.open[&chat].events.iter().any(|e| matches!(&e.body, EventBody::Text { text, .. } if text.contains("look at these"))));

    // Closed at once after the last letter.
    s.app.go(Go::Tab(chat, Tab::Chat), &s.known());
    s.write("not sent yet");
    s.app.end();
    let mut s = Screen::new(&w, chat);
    assert_eq!(draft(&s.known(), chat).as_deref(), Some("not sent yet"));
    // Another engine has it too, and what is sent doesn't come back.
    assert!(w.kill_engine());
    s.until("the loss is seen", |k| !matches!(k.link, loaf_view::Link::On { .. }));
    s.write("!");
    s.until("it is kept", |k| draft(k, chat).is_some_and(|d| d.contains('!')));
    s.enter();
    s.until("it goes out", |k| k.asked.is_empty() && draft(k, chat).is_none() && k.open[&chat].events.iter().any(|e| matches!(&e.body, EventBody::MessageAdded { text, .. } if text.contains("not sent yet"))));
    s.app.end();
    let s = Screen::new(&w, chat);
    assert_eq!(draft(&s.known(), chat), None);
    s.app.end();
}

impl Screen { fn known(&self) -> Arc<Known> { let Engine::Real(v) = &self.app.engine else { unreachable!() }; v.known() } }

/// The picker comes up on a desktop of its own, so it is never in front of the user. What is copied goes to a window station of its own: that has its own
/// clipboard, so the user's stays as it is. (There the picker doesn't come up at all.)
#[cfg(windows)]
mod system {
    use super::*;
    use egui_kittest::{Harness, kittest::{NodeT, Queryable}};
    use std::{ffi::{OsStr, c_void}, os::windows::{ffi::OsStrExt, io::AsRawHandle, process::CommandExt}, path::{Path, PathBuf}, process::{self, Stdio}, ptr::{null, null_mut}};
    use windows_sys::{Win32::{Foundation::*, System::{StationsAndDesktops::*, Threading::*}, UI::{Input::KeyboardAndMouse::IsWindowEnabled, WindowsAndMessaging::*}}, core::BOOL};

    /// What this start of the test program is for: not there, one of `Own`, or the place it should be in.
    const ALONE: &str = "LOAF_TEST_ALONE";
    #[derive(Clone, Copy, PartialEq)]
    enum Own { Desktop, Clipboard }

    fn wide(s: impl AsRef<OsStr>) -> Vec<u16> { s.as_ref().encode_wide().chain([0]).collect() }
    fn name(of: *mut c_void) -> String {
        let (mut text, mut n) = ([0_u16; 256], 0);
        // SAFETY: it writes at most what fits.
        assert!(unsafe { GetUserObjectInformationW(of, UOI_NAME, text.as_mut_ptr().cast(), size_of_val(&text) as u32, &mut n) } != 0, "{}", std::io::Error::last_os_error());
        String::from_utf16_lossy(&text[..(n as usize / 2).saturating_sub(1)])
    }
    /// The station and the desktop of this thread.
    fn place() -> String { unsafe { format!("{}\\{}", name(GetProcessWindowStation()), name(GetThreadDesktop(GetCurrentThreadId()))) } }

    /// Starts this test again with a desktop or a station of its own, and checks how it ended. `true`: this is that start.
    /// Twice, because only a program that is started there has all its threads there, also those of the system's window.
    fn alone(test: &str, own: Own) -> bool {
        let me = std::env::current_exe().unwrap();
        match std::env::var(ALONE).as_deref() {
            Err(_) => {
                loaf_keeper::hold_all_for_a_test();
                // Windows keeps the size of the picker for each program by its name, and this one's changes with each build.
                let beside = tempfile::tempdir_in(me.parent().unwrap()).unwrap();
                let named = beside.path().join("loaf-window-test.exe");
                std::fs::hard_link(&me, &named).unwrap();
                let mut said = tempfile::NamedTempFile::new().unwrap();
                let out = || Stdio::from(said.as_file().try_clone().unwrap());
                let done = process::Command::new(&named).args([test, "--exact", "--nocapture"]).env(ALONE, "new").creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null()).stdout(out()).stderr(out()).status().unwrap();
                let mut all = String::new();
                std::io::Seek::rewind(&mut said).and_then(|()| std::io::Read::read_to_string(&mut said, &mut all)).unwrap();
                assert!(done.success() && all.contains(DONE), "{done}\n{all}");
                false
            }
            // SAFETY: every text ends with a 0 and lives until the call is over; a thread of a test has no windows.
            Ok("new") => unsafe {
                let fine = |yes: bool| assert!(yes, "{}", std::io::Error::last_os_error());
                if own == Own::Clipboard {
                    let station = CreateWindowStationW(null(), 0, GENERIC_ALL, null());
                    fine(!station.is_null());
                    fine(SetProcessWindowStation(station) != 0);
                }
                let desk = format!("loaf-test-{}", uuid::Uuid::new_v4());
                fine(!CreateDesktopW(wide(&desk).as_ptr(), null(), null(), 0, GENERIC_ALL, null()).is_null());
                let there = format!("{}\\{desk}", name(GetProcessWindowStation()));
                let mut block: Vec<u16> = std::env::vars_os().filter(|(k, _)| k != ALONE).chain([(ALONE.into(), (&there).into())]).flat_map(|(mut k, v)| { k.push("="); k.push(v); wide(k) }).collect();
                block.push(0);
                let (mut desk, mut line) = (wide(&there), wide(format!("compose {test} --exact --nocapture")));
                let start = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, lpDesktop: desk.as_mut_ptr(), dwFlags: STARTF_USESTDHANDLES, hStdOutput: std::io::stdout().as_raw_handle(), hStdError: std::io::stderr().as_raw_handle(), ..std::mem::zeroed() };
                let (mut p, mut code): (PROCESS_INFORMATION, u32) = (std::mem::zeroed(), 1);
                fine(CreateProcessW(wide(me).as_ptr(), line.as_mut_ptr(), null(), null(), 1, CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT, block.as_ptr().cast(), null(), &start, &mut p) != 0);
                WaitForSingleObject(p.hProcess, INFINITE);
                GetExitCodeProcess(p.hProcess, &mut code);
                std::process::exit(code as i32)
            },
            Ok(there) => {
                // Else the user would see it, or lose what they copied: nothing is touched before this. On a new thread, as those that do it are.
                assert_eq!(std::thread::spawn(place).join().unwrap(), there);
                assert!(there.contains("\\loaf-test-") && (own == Own::Desktop || !there.to_lowercase().starts_with("winsta0")), "{there}");
                hush();
                true
            }
        }
    }
    #[link(name = "kernel32")]
    unsafe extern "system" { fn LoadLibraryW(name: *const u16) -> *mut c_void; fn GetProcAddress(dll: *mut c_void, name: *const u8) -> *mut u8; fn VirtualProtect(at: *mut c_void, size: usize, how: u32, was: *mut u32) -> BOOL; }
    /// What is on another desktop isn't seen, but it is heard: the picker beeps with each message, such as that there is no such folder. So in this program
    /// the two functions of Windows that make a sound only say that they were called.
    fn hush() {
        extern "system" fn quiet() -> BOOL { eprintln!("a sound was held back"); 1 }
        if cfg!(not(target_arch = "x86_64")) { return; }
        // mov rax, quiet; jmp rax
        let mut code = [0x48, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xe0];
        code[2..10].copy_from_slice(&(quiet as *const () as u64).to_le_bytes());
        for (dll, sound) in [("user32.dll", c"MessageBeep"), ("winmm.dll", c"PlaySoundW")] {
            // SAFETY: both are longer than this, nothing calls them yet, and only this program sees the change.
            unsafe {
                let (at, mut was) = (GetProcAddress(LoadLibraryW(wide(dll).as_ptr()), sound.as_ptr().cast()), 0);
                assert!(!at.is_null() && VirtualProtect(at.cast(), code.len(), PAGE_EXECUTE_READWRITE, &mut was) != 0, "{sound:?}: {}", std::io::Error::last_os_error());
                at.copy_from(code.as_ptr(), code.len());
                VirtualProtect(at.cast(), code.len(), was, &mut was);
            }
        }
    }
    const PAGE_EXECUTE_READWRITE: u32 = 0x40;
    /// So that a run without any test isn't taken for a good one.
    const DONE: &str = "all of it was tried";

    struct Window { app: App, known: Arc<Known>, set_up: bool }
    type H = Harness<'static, Window>;

    fn window(w: &world::World) -> H {
        let view = View::start(Options { pipe: w.pipe.clone(), screen: SCREEN.into(), engine: Some(w.engine()) }, || {}).unwrap();
        Harness::builder().with_size(vec2(1280.0, 800.0)).with_step_dt(0.05).build_state(|ctx, w: &mut Window| {
            if !std::mem::replace(&mut w.set_up, true) { loaf_look::apply(ctx); return loaf_look::set_less_movement(ctx, true); }
            let Engine::Real(v) = &w.app.engine else { unreachable!() };
            w.known = v.known();
            w.app.frame(ctx, &w.known, 0);
        }, Window { app: App::new(Engine::Real(view)), known: Arc::default(), set_up: false })
    }
    fn until<T>(h: &mut H, what: &str, f: impl Fn(&H) -> Option<T>) -> T {
        let began = Instant::now();
        loop {
            h.step();
            if let Some(t) = f(h) { return t; }
            assert!(began.elapsed() < Duration::from_secs(120), "never: {what}\nthe windows {:?}\nasked {:?}\nseen {:?}", windows(), h.state().known.asked, seen(h));
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    /// All words on the page.
    fn seen(h: &H) -> Vec<String> { h.query_all_by(|n| n.label().is_some_and(|l| !l.is_empty())).filter_map(|n| n.accesskit_node().label()).collect() }
    /// And a moment more: what is new moves the rest a frame later, away from under a click.
    fn see(h: &mut H, words: &str) { until(h, words, |h| h.query_by_label_contains(words).map(|_| ())); h.run_steps(3); }
    fn click(h: &mut H, words: &str) { h.get_by_label(words).click(); h.run_steps(3); }
    fn add(h: &mut H, what: &str) { click(h, "Add"); click(h, what); }

    unsafe extern "system" fn collect(window: HWND, to: LPARAM) -> BOOL {
        // SAFETY: `to` is the list of `within`, which waits for this.
        unsafe { &mut *(to as *mut Vec<HWND>) }.push(window);
        1
    }
    /// The windows of this desktop, or the parts of one.
    fn within(window: Option<HWND>) -> Vec<HWND> {
        let mut all: Vec<HWND> = vec![];
        let to = &raw mut all as LPARAM;
        unsafe { if let Some(w) = window { EnumChildWindows(w, Some(collect), to); } else { EnumDesktopWindows(GetThreadDesktop(GetCurrentThreadId()), Some(collect), to); } }
        all
    }
    fn class(window: HWND) -> String { let mut c = [0_u16; 64]; let n = unsafe { GetClassNameW(window, c.as_mut_ptr(), 64) }; String::from_utf16_lossy(&c[..n as usize]) }
    fn words(window: HWND) -> String { let (mut t, mut n) = ([0_u16; 1024], 0); unsafe { SendMessageTimeoutW(window, WM_GETTEXT, 1024, t.as_mut_ptr() as LPARAM, SMTO_ABORTIFHUNG, 1000, &mut n); } String::from_utf16_lossy(&t[..n.min(1024)]) }
    fn windows() -> Vec<(String, String)> { within(None).into_iter().filter(|w| unsafe { IsWindowVisible(*w) } != 0).map(|w| (class(w), words(w))).collect() }
    fn picker(title: &str) -> Option<HWND> { within(None).into_iter().find(|w| unsafe { IsWindowVisible(*w) } != 0 && class(*w) == "#32770" && words(*w) == title) }

    /// Opens a picker with these clicks, types this into its box for a name and says OK, or Cancel without any.
    fn pick(h: &mut H, title: &str, typed: Option<&str>, clicks: impl Fn(&mut H)) {
        let began = Instant::now();
        loop {
            // The last one may be gone from the screen up to half a second before the page hears of it, and until then a click does nothing: so again.
            clicks(h);
            let clicked = Instant::now();
            while picker(title).is_none() && clicked.elapsed() < Duration::from_secs(2) { h.step(); std::thread::sleep(Duration::from_millis(5)); }
            if let Some(window) = picker(title) && answer(h, window, title, typed) { return; }
            assert!(began.elapsed() < Duration::from_secs(120), "never: {title}\nthe windows {:?}\nseen {:?}", windows(), seen(h));
        }
    }
    /// `false`: it was cancelled, as it went wrong.
    ///
    /// OK takes the folder the picker is in when the box for a name is empty, as it is until it is ready. With the path of a folder it goes there, puts the name of
    /// the folder in the box, and OK takes it. One more OK on the way there leaves the path in the box, and then OK only goes there again, for ever.
    /// One that comes before it is quite there brings a message that there is no such folder.
    fn answer(h: &mut H, window: HWND, title: &str, typed: Option<&str>) -> bool {
        let folder = typed.map(Path::new).filter(|t| t.is_dir()).and_then(|t| t.file_name()?.to_str());
        let (began, mut said, mut went_wrong, mut arrived) = (Instant::now(), None::<(bool, Instant)>, false, false);
        while picker(title).is_some() {
            assert!(began.elapsed() < Duration::from_secs(120), "it stays: {:?}\n{:?}", windows(), within(Some(window)).into_iter().map(|w| (class(w), unsafe { GetDlgCtrlID(w) }, words(w))).collect::<Vec<_>>());
            let name = within(Some(window)).into_iter().find(|w| class(*w) == "Edit" && unsafe { IsWindowVisible(*w) } != 0);
            // While it shows a message it can't be answered, and each OK would bring one more. The message has one button.
            if unsafe { IsWindowEnabled(window) } == 0 {
                for w in within(None).into_iter().filter(|w| unsafe { GetWindow(*w, GW_OWNER) == window && IsWindowVisible(*w) != 0 }) { println!("a message: {:?}", words(w)); went_wrong = true; unsafe { PostMessageW(w, TDM_CLICK_BUTTON, IDOK as WPARAM, 0); } }
            }
            else if let Some(typed) = typed && !went_wrong {
                let now = name.map(words).unwrap_or_default();
                let there = folder.is_some() && within(Some(window)).into_iter().any(|w| class(w) == "ToolbarWindow32" && words(w).ends_with(typed));
                // For when it fails.
                println!("{title}, {:?}: {now:?} in the box, there: {there}, OK was said: {said:?}", began.elapsed());
                let waits = said.is_some_and(|(_, at)| at.elapsed() < Duration::from_secs(10));
                let settled = std::mem::replace(&mut arrived, there && Some(&*now) == folder) && arrived;
                if arrived { if settled && (!waits || said.is_some_and(|s| !s.0)) { say(window, IDOK); said = Some((true, Instant::now())); } }
                else if waits {}
                else if there { went_wrong = true; }
                // What is typed before it is ready is gone again, so OK comes a round later.
                else if now == typed { say(window, IDOK); said = Some((false, Instant::now())); }
                else if let Some(name) = name { let mut n = 0; unsafe { SendMessageTimeoutW(name, WM_SETTEXT, 0, wide(typed).as_ptr() as LPARAM, SMTO_ABORTIFHUNG, 5000, &mut n); } }
            } else { say(window, IDCANCEL); }
            for _ in 0..20 { h.step(); std::thread::sleep(Duration::from_millis(25)); }
        }
        !went_wrong
    }
    const TDM_CLICK_BUTTON: u32 = WM_USER + 102;
    fn say(window: HWND, what: i32) { unsafe { PostMessageW(window, WM_COMMAND, what as WPARAM, 0); } }
    fn same(a: impl AsRef<Path>, b: &Path) -> bool { a.as_ref().canonicalize().unwrap() == b.canonicalize().unwrap() }

    /// With a chat open whose agent takes pictures.
    fn chat(w: &world::World) -> H {
        let chat = w.old_chat(vec![EventBody::TurnStarted, EventBody::TurnEnded { end: TurnEnd::Finished, need: None }]);
        let mut h = window(w);
        until(&mut h, "the chat comes up", |h| { let k = &h.state().known; (k.settings.is_some() && k.open.get(&chat).is_some_and(|o| o.ready)).then_some(()) });
        h
    }
    /// What goes out now, with this text.
    fn send(h: &mut H, words: &str) -> Vec<Attachment> {
        let k = h.state().known.clone();
        let id = Id::new(("message", *k.open.keys().next().unwrap()));
        h.ctx.memory_mut(|m| m.request_focus(id));
        h.run_steps(1);
        h.event(Event::Text(words.into()));
        h.run_steps(1);
        click(h, "Send");
        until(h, "it goes out", |h| with(&h.state().known, words))
    }

    #[test]
    fn what_is_picked_goes_along() {
        if !alone("system::what_is_picked_goes_along", Own::Desktop) { return; }
        let w = world::World::new(Talk::Claude, &serde_json::json!({}));
        let (shot, note, far) = (w.shop().join("shot.png"), w.shop().join("note.txt"), w.shop().with_file_name("far"));
        image::RgbaImage::new(300, 200).save(&shot).unwrap();
        std::fs::write(&note, "hello").unwrap();
        std::fs::create_dir(&far).unwrap();
        // Without the short names of old, as the picker shows it.
        let far = PathBuf::from(far.canonicalize().unwrap().to_str().unwrap().trim_start_matches(r"\\?\"));
        let mut h = chat(&w);

        // Cancel brings nothing, and the next one still opens. It begins in the folder of the project.
        pick(&mut h, "Add files", None, |h| add(h, "Files"));
        pick(&mut h, "Add files", Some("\"shot.png\" \"note.txt\""), |h| add(h, "Files"));
        see(&mut h, "shot.png  ×");
        see(&mut h, "note.txt  ×");
        pick(&mut h, "Add folders", Some(far.to_str().unwrap()), |h| add(h, "Folder"));
        see(&mut h, "far  ×");
        // One it may work in too, that is gone when the user says so, and then there again.
        let extra = far.with_file_name("extra");
        std::fs::create_dir(&extra).unwrap();
        pick(&mut h, "A folder the agent may work in", Some(extra.to_str().unwrap()), |h| { click(h, "Extra folders"); click(h, "Add a folder it may work in"); });
        see(&mut h, "Do you trust");
        std::fs::remove_dir(&extra).unwrap();
        click(&mut h, "I trust it");
        see(&mut h, "extra can't be trusted: there is no such folder.");
        // Not as the second half of a double click: that takes more than a second.
        h.run_steps(25);
        std::fs::create_dir(&extra).unwrap();
        click(&mut h, "Try again");
        until(&mut h, "it may work there", |h| h.state().known.chats.values().any(|c| c.folders.iter().any(|f| same(f, &extra))).then_some(()));
        let went = send(&mut h, "picked");
        let paths: Vec<_> = went.iter().filter_map(|a| if let Attachment::Path { path } = a { Some(path) } else { None }).collect();
        assert!(went.len() == 3 && paths.len() == 2 && same(paths[0], &note) && same(paths[1], &far), "{went:?}");
        println!("{DONE}");
    }

    /// The page for a new chat, over a real engine.
    fn new_chat(w: &world::World) -> H {
        let mut h = window(w);
        until(&mut h, "the engine is there", |h| { let k = &h.state().known; (k.told && k.settings.is_some() && k.agents.iter().all(|a| a.found.is_some())).then_some(()) });
        h.key_press_modifiers(Modifiers::COMMAND, Key::N); h.run_steps(3);
        h
    }

    #[test]
    fn a_new_chat_gets_the_folder_and_the_files_that_are_picked() {
        if !alone("system::a_new_chat_gets_the_folder_and_the_files_that_are_picked", Own::Desktop) { return; }
        let w = world::World::new(Talk::Claude, &serde_json::json!({}));
        let garden = w.shop().join("garden");
        std::fs::create_dir(&garden).unwrap();
        std::fs::write(w.shop().join("note.txt"), "hello").unwrap();
        let garden = PathBuf::from(garden.canonicalize().unwrap().to_str().unwrap().trim_start_matches(r"\\?\"));
        let mut h = new_chat(&w);
        // Cancel changes nothing, and the next one still opens.
        for typed in [None, Some(garden.to_str().unwrap())] {
            pick(&mut h, "Choose a folder to work in", typed, |h| { h.get_by_value("shop").click(); h.run_steps(3); click(h, "Another folder"); });
            if typed.is_none() { h.run_steps(3); h.get_by_value("shop"); }
        }
        until(&mut h, "it is chosen", |h| h.query_by_value("garden").map(|_| ()));
        assert!(h.state().known.projects.values().any(|p| same(&p.folder, &garden)));
        pick(&mut h, "Add files", Some(w.shop().join("note.txt").to_str().unwrap()), |h| click(h, "Add file"));
        see(&mut h, "note.txt");
        println!("{DONE}");
    }

    /// A window station of its own can't be seen, and only for one that can does Windows open its Terminal instead of the plain console (`_shouldAttemptHandoff`
    /// in the source of the console). So this one never comes up in front of the user.
    #[test]
    fn a_sign_in_opens_a_terminal_and_looks_again_after_it() {
        if !alone("system::a_sign_in_opens_a_terminal_and_looks_again_after_it", Own::Clipboard) { return; }
        let mut flags = USEROBJECTFLAGS { fInherit: 0, fReserved: 0, dwFlags: 0 };
        // SAFETY: it writes at most what fits.
        assert!(unsafe { GetUserObjectInformationW(GetProcessWindowStation(), UOI_FLAGS, (&raw mut flags).cast(), size_of::<USEROBJECTFLAGS>() as u32, null_mut()) } != 0 && flags.dwFlags & WSF_VISIBLE as u32 == 0, "it could be seen");
        let w = world::World::new(Talk::Claude, &serde_json::json!({}));
        // It writes down with which words it was started, and is no agent.
        let (program, said) = (w.shop().join("claude.cmd"), w.shop().join("said.txt"));
        std::fs::write(&program, "@echo got %*>>\"%~dp0said.txt\"\r\n").unwrap();
        // Not through the engine, which takes only one that answers.
        let data = w.engine().env.into_iter().find(|e| e.0 == "LOAF_DATA").unwrap().1;
        let mine = loaf_core::command::AgentSetup { id: "mine".into(), name: "Mine".into(), talk: Talk::Claude, program, args: vec![], env: Default::default() };
        loaf_store::Store::open(Path::new(&data).join("history.db")).unwrap().write(|w| w.save_agent(&mine)).unwrap();
        let mut h = new_chat(&w);
        until(&mut h, "the agent is there", |h| h.state().known.agents.iter().any(|a| a.id.0 == "mine" && a.found == Some(true)).then_some(()));
        h.run_steps(3);
        h.get_by_value("Fake").click(); h.run_steps(3);
        click(&mut h, "Mine");
        see(&mut h, "Sign in");
        click(&mut h, "Sign in");
        let read = || std::fs::read_to_string(&said).unwrap_or_default();
        until(&mut h, "it was started with its words", |_| read().contains("got auth login").then_some(()));
        // It stays open, so that it can be read, and once it is closed the agent is asked again. (Where nobody can see it, a console makes no window to close.)
        let before = read().lines().count();
        h.run_steps(20);
        assert!(h.query_by_label_contains("Looking what").is_none() && read().lines().count() == before);
        let script = format!("$all = @(Get-CimInstance Win32_Process -Filter \"Name='cmd.exe'\" | ? {{ $_.CommandLine -like '*{}*auth login*' }}); $all | % {{ Stop-Process -Force -Id $_.ProcessId }}; $all.Count", w.shop().display());
        let ended = process::Command::new("powershell.exe").args(["-NoProfile", "-Command", &script]).creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null()).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&ended.stdout).trim(), "1", "{ended:?}");
        until(&mut h, "it is asked again", |_| (read().lines().count() > before).then_some(()));
        println!("{DONE}");
    }

    fn paste(h: &mut H) {
        let id = Id::new(("message", *h.state().known.open.keys().next().unwrap()));
        h.ctx.memory_mut(|m| m.request_focus(id));
        h.run_steps(1);
        h.event(Event::Key { key: Key::V, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::COMMAND });
        h.run_steps(1);
    }
    /// Of base64.
    fn bytes(text: &str) -> Vec<u8> {
        let six = |c: u8| match c { b'A'..=b'Z' => c - b'A', b'a'..=b'z' => c - b'a' + 26, b'0'..=b'9' => c - b'0' + 52, b'+' => 62, _ => 63 };
        text.trim_end_matches('=').as_bytes().chunks(4).flat_map(|four| { let n = four.iter().fold(0u32, |n, c| n << 6 | u32::from(six(*c))) << (6 * (4 - four.len())); n.to_be_bytes()[1..four.len()].to_vec() }).collect()
    }
    #[link(name = "user32")]
    unsafe extern "system" { fn OpenClipboard(window: HWND) -> BOOL; fn EmptyClipboard() -> BOOL; fn SetClipboardData(kind: u32, data: *mut c_void) -> *mut c_void; fn CloseClipboard() -> BOOL; }
    #[link(name = "kernel32")]
    unsafe extern "system" { fn GlobalAlloc(how: u32, size: usize) -> *mut c_void; fn GlobalLock(data: *mut c_void) -> *mut u8; fn GlobalUnlock(data: *mut c_void) -> BOOL; }
    /// Copies one column of pixels as a plain bitmap, whose fourth byte means nothing and is 0.
    fn old_bitmap(pixels: &[[u8; 4]]) {
        let mut all: Vec<u8> = [40_u32, 1, pixels.len() as u32, 1 | 32 << 16, 0, 4 * pixels.len() as u32, 0, 0, 0, 0].iter().flat_map(|n| n.to_le_bytes()).collect();
        // The lowest row comes first.
        for [r, g, b, _] in pixels.iter().rev() { all.extend([*b, *g, *r, 0]); }
        // SAFETY: as much is written as there is room for, and from then on it is the clipboard's.
        unsafe {
            let data = GlobalAlloc(2, all.len());
            GlobalLock(data).copy_from(all.as_ptr(), all.len());
            GlobalUnlock(data);
            assert!(OpenClipboard(null_mut()) != 0 && EmptyClipboard() != 0 && !SetClipboardData(8, data).is_null() && CloseClipboard() != 0, "{}", std::io::Error::last_os_error());
        }
    }

    #[test]
    fn what_was_copied_goes_along() {
        if !alone("system::what_was_copied_goes_along", Own::Clipboard) { return; }
        let w = world::World::new(Talk::Claude, &serde_json::json!({}));
        let note = w.shop().join("note.txt");
        std::fs::write(&note, "hello").unwrap();
        let mut h = chat(&w);
        let mut board = arboard::Clipboard::new().unwrap();
        let nothing = "No file or picture was copied.";

        board.set_text("only words").unwrap();
        add(&mut h, "What was copied");
        see(&mut h, nothing);
        click(&mut h, "OK");
        board.set().file_list(&[&note]).unwrap();
        add(&mut h, "What was copied");
        see(&mut h, "note.txt  ×");
        // Ctrl+V. Without words the window only gets the end of it.
        let [red, blue] = [[200, 10, 20, 255], [5, 30, 220, 255]];
        let picture = |pixels: [[u8; 4]; 2]| image::RgbaImage::from_raw(1, 2, pixels.concat()).unwrap();
        board.set_image(arboard::ImageData { width: 1, height: 2, bytes: picture([red, blue]).into_raw().into() }).unwrap();
        paste(&mut h);
        see(&mut h, "Picture  ×");
        let first = send(&mut h, "copied");
        // As Paint or an old program copies it.
        old_bitmap(&[red, blue]);
        paste(&mut h);
        see(&mut h, "Picture  ×");
        let second = send(&mut h, "old");

        assert!(matches!(&first[..], [Attachment::Path { path }, Attachment::Image { .. }] if same(path, &note)), "{first:?}");
        assert!(w.kill_engine());
        let data = w.engine().env.into_iter().find(|e| e.0 == "LOAF_DATA").unwrap().1;
        let store = loaf_store::Store::open(Path::new(&data).join("history.db")).unwrap();
        for (what, how) in [(&first[1], "png"), (&second[0], "bitmap")] {
            let Attachment::Image { name, .. } = what else { panic!("{second:?}") };
            assert_eq!(image::load_from_memory(&bytes(&store.image(name).unwrap().unwrap().base64)).unwrap().into_rgba8(), picture([red, blue]), "{how}");
        }
        println!("{DONE}");
    }
}
