//! The program itself on Linux, with a real engine, on a screen of its own (Xvfb) that nobody sees: what `program.rs` does on Windows.
//! Needs Xvfb, openbox, wmctrl, xprop and xdotool. Without them nothing is tried, but on GitHub that is a fault.
#![cfg(target_os = "linux")]

#[allow(dead_code, reason = "the tests of the view use the rest")]
#[path = "../../view/tests/world/mod.rs"]
mod world;

use loaf_core::command::Talk;
use serde_json::json;
use std::{io::{BufRead, BufReader}, path::{Path, PathBuf}, process::{Child, Command, Stdio}, time::{Duration, Instant}};
use world::World;

const LONG: Duration = Duration::from_secs(60);
const FILLS: &str = "MAXIMIZED_VERT";
const FULL: &str = "FULLSCREEN";

fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let began = Instant::now();
    loop {
        if let Some(t) = f() { return t; }
        assert!(began.elapsed() < LONG, "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Ends(Child);
impl Drop for Ends { fn drop(&mut self) { self.0.kill().ok(); self.0.wait().ok(); } }

/// A screen with a program that manages its windows.
struct Screen { name: String, _manager: Ends, _screen: Ends }
impl Screen {
    fn new() -> Option<Self> {
        let there = |p: &&str| std::env::split_paths(&std::env::var_os("PATH").unwrap()).any(|d| d.join(p).is_file());
        if let Some(p) = ["Xvfb", "openbox", "wmctrl", "xprop", "xdotool"].iter().find(|p| !there(p)) { assert!(std::env::var_os("CI").is_none(), "{p} isn't there"); println!("not tried: {p} isn't there"); return None; }
        // It says on its output which number it took.
        let mut screen = Command::new("Xvfb").args(["-displayfd", "1", "-screen", "0", "1600x1000x24", "-nolisten", "tcp"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let mut number = String::new();
        BufReader::new(screen.stdout.take().unwrap()).read_line(&mut number).unwrap();
        let name = format!(":{}", number.trim());
        let manager = Command::new("openbox").env("DISPLAY", &name).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let s = Self { name, _manager: Ends(manager), _screen: Ends(screen) };
        until("the window manager", || s.says("xprop", &["-root", "_NET_SUPPORTING_WM_CHECK"]).contains("window id").then_some(()));
        Some(s)
    }
    fn says(&self, program: &str, args: &[&str]) -> String { String::from_utf8_lossy(&Command::new(program).args(args).env("DISPLAY", &self.name).output().unwrap().stdout).into_owned() }
    fn start(&self, w: &World, more: &[(&str, &str)], args: &[&str]) -> Program<'_> {
        let engine = w.engine();
        let mut c = Command::new(env!("CARGO_BIN_EXE_loaf-window"));
        c.args(args).envs(engine.env).env("LOAF_PIPE", &w.pipe).env("LOAF_ENGINE", engine.program).env("DISPLAY", &self.name).env_remove("WAYLAND_DISPLAY").env("LOAF_TRAY", "off").env("LOAF_SOUND", "unheard").env("LOAF_LOG", "warn,loaf_window=debug").envs(more.iter().copied());
        Program { screen: self, child: c.stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap(), folder: folder(w) }
    }
}
fn folder(w: &World) -> PathBuf { PathBuf::from(&w.engine().env.iter().find(|e| e.0 == "LOAF_DATA").unwrap().1) }

struct Program<'a> { screen: &'a Screen, child: Child, folder: PathBuf }
impl Program<'_> {
    fn runs(&mut self) -> bool { self.child.try_wait().unwrap().is_none() }
    fn log(&self) -> String { std::fs::read_to_string(self.folder.join("window.log")).unwrap_or_default() }
    /// The one that is seen. The window manager lists only those.
    fn find(&self) -> Option<String> {
        let pid = self.child.id().to_string();
        self.screen.says("wmctrl", &["-lp"]).lines().map(|l| l.split_whitespace().collect::<Vec<_>>()).find(|l| l.get(2) == Some(&pid.as_str())).map(|l| l[0].to_owned())
    }
    fn window(&mut self) -> String { until("its window", || { assert!(self.runs(), "it ended"); self.find() }) }
    fn next(&mut self, before: &str) -> String { until("another window", || { assert!(self.runs(), "it ended"); self.find().filter(|w| w != before) }) }
    fn hidden(&mut self) { until("it is hidden", || self.find().is_none().then_some(())); std::thread::sleep(Duration::from_secs(1)); assert!(self.runs() && self.find().is_none(), "it stays in the tray"); }
    fn tell(&self, window: &str, what: &[&str]) { self.screen.says("wmctrl", &[&["-i", "-r", window], what].concat()); }
    /// What is in the window, without its title: left, top, width, height.
    fn stands(&self, window: &str) -> [i32; 4] {
        let said = self.screen.says("xdotool", &["getwindowgeometry", "--shell", window]);
        ["X", "Y", "WIDTH", "HEIGHT"].map(|n| said.lines().find_map(|l| l.strip_prefix(n)?.strip_prefix('=')?.parse().ok()).unwrap_or(-1))
    }
    fn is(&self, window: &str, state: &str) -> bool { self.screen.says("xprop", &["-id", window, "_NET_WM_STATE"]).contains(state) }
    /// Puts it somewhere, and waits until it stands still and that is kept.
    fn put(&self, window: &str) -> [i32; 4] {
        self.tell(window, &["-e", "0,140,90,900,620"]);
        until("it has its size", || (self.stands(window)[2..] == [900, 620]).then_some(()));
        std::thread::sleep(Duration::from_secs(4));
        self.stands(window)
    }
    fn fill(&self, window: &str, state: &str) {
        self.tell(window, &["-b", if state == FULL { "add,fullscreen" } else { "add,maximized_vert,maximized_horz" }]);
        until("it fills the screen", || self.is(window, state).then_some(()));
        // It has to hear of it.
        std::thread::sleep(Duration::from_secs(1));
    }
    fn click_cross(&self, window: &str) { self.screen.says("wmctrl", &["-i", "-c", window]); }
    /// Gives how long it was still seen.
    fn close(mut self, window: &str) -> Duration {
        let began = Instant::now();
        self.click_cross(window);
        until("it is gone", || self.find().is_none().then_some(()));
        let seen = began.elapsed();
        until("it ends", || (!self.runs()).then_some(()));
        assert!(self.child.wait().unwrap().success(), "{}", self.log());
        println!("seen for {seen:?}, ended after {:?}", began.elapsed());
        seen
    }
    /// Another start by the user calls it out of the tray.
    fn called(&mut self, w: &World, env: &[(&str, &str)]) -> String {
        let mut second = self.screen.start(w, env, &[]);
        until("the second one ends", || (!second.runs()).then_some(()));
        self.window()
    }
}
impl Drop for Program<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() { eprintln!("---- the window's log\n{}\n---- its place\n{}", self.log(), std::fs::read_to_string(self.folder.join("window.ron")).unwrap_or_default()); }
        self.child.kill().ok();
        self.child.wait().ok();
    }
}
/// The title of a window may be counted or not when it comes back.
fn near(a: [i32; 4], b: [i32; 4]) -> bool { a[2..] == b[2..] && (a[0] - b[0]).abs() <= 2 && (a[1] - b[1]).abs() <= 2 }
fn take_card(lose: &Path, how: &str) { let new = lose.with_extension("new"); std::fs::write(&new, how).unwrap(); std::fs::rename(new, lose).unwrap(); }
fn world() -> World { World::new(Talk::Claude, &json!({})) }

#[test]
fn a_closed_window_is_gone_at_once_and_comes_back_as_it_stood() {
    let Some(s) = Screen::new() else { return };
    let w = world();
    let mut p = s.start(&w, &[], &[]);
    let window = p.window();
    let stood = p.put(&window);
    assert!(p.close(&window) < Duration::from_secs(5));
    for _ in 0..2 {
        let mut p = s.start(&w, &[], &[]);
        let window = p.window();
        std::thread::sleep(Duration::from_secs(1));
        assert!(near(p.stands(&window), stood), "{:?} instead of {stood:?}", p.stands(&window));
        p.close(&window);
    }
    for state in [FILLS, FULL] {
        let mut p = s.start(&w, &[], &[]);
        let window = p.window();
        p.fill(&window, state);
        p.close(&window);
        let mut p = s.start(&w, &[], &[]);
        let window = p.window();
        until("it fills the screen again", || p.is(&window, state).then_some(()));
        p.tell(&window, &["-b", "remove,fullscreen"]);
        p.tell(&window, &["-b", "remove,maximized_vert,maximized_horz"]);
        until("it has the size it had", || (p.stands(&window)[2..] == stood[2..]).then_some(()));
        std::thread::sleep(Duration::from_secs(1));
        p.close(&window);
    }
}

#[test]
fn a_window_that_filled_the_screen_does_so_again_out_of_the_tray() {
    let Some(s) = Screen::new() else { return };
    let w = world();
    let env = [("LOAF_TRAY", "unseen")];
    let mut p = s.start(&w, &env, &[]);
    let mut window = p.window();
    let stood = p.put(&window);
    p.click_cross(&window);
    p.hidden();
    window = p.called(&w, &env);
    std::thread::sleep(Duration::from_secs(1));
    assert!(near(p.stands(&window), stood), "{:?} instead of {stood:?}", p.stands(&window));
    for state in [FILLS, FULL] {
        p.fill(&window, state);
        p.click_cross(&window);
        p.hidden();
        window = p.called(&w, &env);
        until("it fills the screen again", || p.is(&window, state).then_some(()));
    }
    // The second time the program did it itself.
    p.click_cross(&window);
    p.hidden();
    window = p.called(&w, &env);
    until("it fills the screen each time", || p.is(&window, FULL).then_some(()));
    p.click_cross(&window);
    p.hidden();
    drop(p);

    // At login too, after one that was ended in the tray.
    let mut p = s.start(&w, &env, &["--at-login"]);
    until("it is in the tray", || (p.log().matches("to the tray").count() == 6).then_some(()));
    p.hidden();
    let window = p.called(&w, &env);
    until("it fills the screen after a login", || p.is(&window, FULL).then_some(()));
}

#[test]
fn a_lost_graphics_card_gives_a_new_window() {
    let Some(s) = Screen::new() else { return };
    let w = world();
    let lose = w.shop().join("lose");
    let env = [("LOAF_LOSE_CARD", lose.to_str().unwrap())];
    let mut p = s.start(&w, &env, &[]);
    let mut window = p.window();
    let stood = p.put(&window);
    for (how, by) in [("", "drawn by the Card"), ("seen", "drawn by the Processor")] {
        take_card(&lose, how);
        s.says("xdotool", &["mousemove", "400", "300", "mousemove", "420", "310"]);
        window = p.next(&window);
        std::thread::sleep(Duration::from_secs(1));
        assert!(p.log().contains(by), "{by}");
        assert!(near(p.stands(&window), stood), "{:?} instead of {stood:?}", p.stands(&window));
    }
    p.close(&window);

    let mut p = s.start(&w, &env, &[]);
    let window = p.window();
    p.fill(&window, FILLS);
    take_card(&lose, "seen");
    s.says("xdotool", &["mousemove", "500", "300", "mousemove", "520", "310"]);
    let window = p.next(&window);
    s.says("wmctrl", &["-i", "-a", &window]);
    until("it fills the screen again", || p.is(&window, FILLS).then_some(()));
    p.close(&window);
}
