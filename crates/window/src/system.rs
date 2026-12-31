//! What the window has with the system: tray, sound, one copy at a time, starting with the computer, closing and quitting.
//!
//! All of it only after [`begin`], which only the program calls. So a test or a picture has no tray, makes no sound and changes nothing on this PC, also
//! with a real engine behind it.
//!
//! Closing the window puts it in the tray; without a tray, or where a window can't be hidden (Wayland), the program ends. Chats go on either way.
//! A hidden window gets no frames from Windows, so a timer gives it one when something changed: the sound and the tray need them.
//!
//! The window can be another one after a while, when the graphics card was lost (`main.rs`): what is in here goes on, and so does the icon in the tray.

use crate::{here::*, settings};
use anyhow::{Context as _, Result, bail};
use egui::{Context, ViewportCommand};
use loaf_core::{command::{ChatLine, Command}, ids::{AskId, ChatId}, status::ChatState};
use loaf_view::{How, Known, Link};
use std::{collections::BTreeMap, fs::{File, OpenOptions, TryLockError}, sync::{Mutex, MutexGuard, OnceLock, PoisonError, atomic::{AtomicBool, Ordering}}, time::{Duration, Instant}};

/// The name of the window, of the tray icon and of what starts at login.
const NAME: &str = "Loafinity";
/// What the program is started with at login. `main.rs` knows it.
const AT_LOGIN: &str = "--at-login";
/// So long a quit without an engine to talk with is waited for.
const QUITS_WITHIN: Duration = Duration::from_secs(10);

/// What the user asked for outside the window: in the tray, or by starting the program again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Want { Open, Quit { stop_chats: bool } }

/// Whether the program starts with the computer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Login { #[default] NotKnown, Is(bool), Trouble(String) }

struct Outside { /** Held as long as there is a window, or one may come. */ lock: Option<File>, at_login: bool, ctx: Mutex<Option<Context>>, wants: Mutex<Vec<Want>>, login: Mutex<Login>, /** From here on another copy may start. */ leaving: AtomicBool, /** The next copy listens instead of this one. */ given_up: tokio::sync::Notify }
static OUTSIDE: OnceLock<Outside> = OnceLock::new();

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> { m.lock().unwrap_or_else(PoisonError::into_inner) }

impl Outside {
    fn wake(&self) { if let Some(ctx) = &*held(&self.ctx) { ctx.request_repaint(); } }
    fn want(&self, w: Want) { held(&self.wants).push(w); self.wake(); }
}

/// Before there is a window. `false`: another copy runs and was called forward, so this one has to end.
/// `folder`: of the app's data, `pipe`: the engine's. One copy runs for each of them.
pub fn begin(at_login: bool, folder: &std::path::Path, pipe: &str) -> Result<bool> {
    let pipe = format!("{pipe}-window");
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let lock = match only_one(folder, || at_login || runtime.block_on(call(&pipe))) {
        Ok(Some(lock)) => Some(lock),
        Ok(None) => return Ok(false),
        // Better two windows than none.
        Err(NoLock::Cannot(e)) => { tracing::warn!("can't see whether another copy runs: {e}"); None }
        Err(NoLock::Silent) => bail!("Loafinity runs already, and doesn't answer"),
    };
    OUTSIDE.set(Outside { lock, at_login, ctx: Mutex::default(), wants: Mutex::default(), login: Mutex::default(), leaving: AtomicBool::new(false), given_up: tokio::sync::Notify::new() }).ok().context("begun twice")?;
    let outside = OUTSIDE.get().context("not begun")?;
    std::thread::Builder::new().name("one copy".into()).spawn(move || if let Err(e) = runtime.block_on(listen(&pipe, || !outside.leaving.load(Ordering::Relaxed), || outside.want(Want::Open), &outside.given_up)) { tracing::warn!("another copy can't call this one: {e}"); })?;
    login(None);
    Ok(true)
}

#[derive(Debug)]
enum NoLock { Cannot(std::io::Error), Silent }

/// The lock, or `None` when the copy that has it was called. That one may just be ending, so both are tried for a while.
fn only_one(folder: &std::path::Path, mut call: impl FnMut() -> bool) -> std::result::Result<Option<File>, NoLock> {
    std::fs::create_dir_all(folder).map_err(NoLock::Cannot)?;
    let lock = OpenOptions::new().create(true).truncate(false).write(true).open(folder.join("window.lock")).map_err(NoLock::Cannot)?;
    let since = Instant::now();
    while since.elapsed() < Duration::from_secs(10) {
        match lock.try_lock() { Ok(()) => return Ok(Some(lock)), Err(TryLockError::WouldBlock) => {} Err(TryLockError::Error(e)) => return Err(NoLock::Cannot(e)) }
        if call() { return Ok(None); }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(NoLock::Silent)
}

const SHOW: &str = "show";

/// Whether the other copy said that it comes forward.
async fn call(pipe: &str) -> bool {
    let ask = async { let (mut from, mut to) = loaf_pipe::connect(pipe, Duration::from_millis(100)).await.ok()?; to.send(&SHOW).await.ok()?; from.next::<bool>().await.ok()? };
    tokio::time::timeout(Duration::from_secs(2), ask).await.ok().flatten() == Some(true)
}

async fn listen(pipe: &str, stays: impl Fn() -> bool, show: impl Fn(), given_up: &tokio::sync::Notify) -> std::io::Result<()> {
    let since = Instant::now();
    // The copy before this one may not be done with it yet.
    let mut l = loop {
        match loaf_pipe::Listener::bind(pipe) { Ok(l) => break l, Err(e) if since.elapsed() > Duration::from_secs(10) => return Err(e), Err(_) => tokio::time::sleep(Duration::from_millis(100)).await }
    };
    loop {
        let next = tokio::select! { n = l.accept() => n, () = given_up.notified() => return Ok(()) };
        let Ok((mut from, mut to)) = next else { tokio::time::sleep(Duration::from_millis(100)).await; continue };
        let one = async {
            if !matches!(from.next::<String>().await, Ok(Some(w)) if w == SHOW) { return; }
            let stays = stays();
            // First the window: the other one ends at the answer, and with it goes its right to bring something forward.
            if stays { show(); }
            // Its `None` says that it has read the answer.
            if to.send(&stays).await.is_ok() { from.next::<bool>().await.ok(); }
        };
        tokio::time::timeout(Duration::from_secs(2), one).await.ok();
    }
}

/// `None`: this is no program that has a say in it, but a test or a picture.
pub(crate) fn at_login() -> Option<Login> { OUTSIDE.get().map(|o| held(&o.login).clone()) }

/// Looks whether the program starts with the computer, after changing it to `on`. Beside the window: it is a file or the registry.
pub(crate) fn login(on: Option<bool>) {
    let Some(o) = OUTSIDE.get() else { return };
    std::thread::spawn(move || {
        // One after the other, so the last click counts.
        static ONE: Mutex<()> = Mutex::new(());
        let _one = held(&ONE);
        let done = (|| {
            let program = std::env::current_exe()?;
            let mut b = auto_launch::AutoLaunchBuilder::new();
            b.set_app_name(NAME).set_app_path(program.to_str().context("the folder of the program has a name that can't be written down")?).set_args(&[AT_LOGIN]);
            b.set_windows_enable_mode(auto_launch::WindowsEnableMode::CurrentUser).set_macos_launch_mode(auto_launch::MacOSLaunchMode::LaunchAgent).set_linux_launch_mode(auto_launch::LinuxLaunchMode::XdgAutostart);
            let auto = b.build()?;
            match on { Some(true) => auto.enable()?, Some(false) => auto.disable()?, None => {} }
            anyhow::Ok(auto.is_enabled()?)
        })();
        *held(&o.login) = match done { Ok(on) => Login::Is(on), Err(e) => Login::Trouble(format!("{e:#}")) };
        o.wake();
    });
}

/// There is a window, or another one than before. From here on [`wake`] is for this one.
pub fn drawn_by(ctx: &Context) { if let Some(o) = OUTSIDE.get() { *held(&o.ctx) = Some(ctx.clone()); } }

/// Something changed that the window has to show.
pub fn wake() { if let Some(o) = OUTSIDE.get() { o.wake(); } }

/// The user closed the window, or quit.
pub fn leaves() -> bool { OUTSIDE.get().is_some_and(|o| o.leaving.load(Ordering::Relaxed)) }

/// There will be no window: from here on another copy may try it. Gives whether the user asked for it meanwhile, and was told that it comes.
pub fn give_up() -> bool {
    let Some(o) = OUTSIDE.get() else { return false };
    o.leaving.store(true, Ordering::Relaxed);
    o.given_up.notify_one();
    if let Some(Err(e)) = o.lock.as_ref().map(File::unlock) { tracing::warn!("another copy can't start yet: {e}"); }
    held(&o.wants).contains(&Want::Open)
}

/// Ends the program, whatever the engine says.
pub(crate) fn leave(ctx: &Context) {
    if let Some(o) = OUTSIDE.get() { o.leaving.store(true, Ordering::Relaxed); }
    ctx.send_viewport_cmd(ViewportCommand::Close);
    ctx.request_repaint();
}

/// The quit that was asked and isn't done yet.
pub(crate) fn quitting(known: &Known) -> Option<(loaf_core::ids::CommandId, bool, &loaf_view::Asked)> {
    known.asked.iter().rev().find_map(|(id, a)| match a.command { Command::Quit { stop_chats } if !matches!(a.how, How::Done(_)) => Some((*id, stop_chats, &**a)), _ => None })
}

#[derive(Default)]
pub struct State {
    tray: tray::Tray,
    /// What the sound goes by; `None`: nothing was known yet, and what is so at the start makes no sound.
    heard: Option<Heard>,
    ended: bool,
    /** For tests: as if there was one. */ no_icon: bool,
    /** Not in the tray yet, but it belongs there: started at login, or the window before this one was there. */ to_hide: bool,
    hidden: bool,
    window: Option<Context>,
    told_of_quit: bool,
}

impl State {
    /// Before anything is drawn.
    pub fn frame(&mut self, ctx: &Context, here: &mut Here) {
        if let Some(size) = settings::text_size(here.known) && ctx.zoom_factor() != size.factor() { size.set(ctx); }
        let Some(o) = OUTSIDE.get() else { return };
        if self.window.as_ref() != Some(ctx) {
            let first = self.window.replace(ctx.clone()).is_none();
            if first {
                // For tests: also from a desktop nobody sees it would be in the tray of the user.
                match std::env::var_os("LOAF_TRAY") { Some(t) if t == "off" => {} Some(t) if t == "unseen" => self.no_icon = true, _ => self.tray.begin(o) }
            }
            self.to_hide = if first { o.at_login } else { self.hidden || self.to_hide };
        }
        self.tray.show(here.known.list.your_turn.len());

        let now = Heard::of(here.known);
        if let Some(now) = now {
            let looks_at = here.open.filter(|_| ctx.input(|i| i.focused));
            if let Some(sound) = self.heard.as_ref().and_then(|h| now.since(h, looks_at)) && settings::sound(here.known) { chime(sound); }
            self.heard = Some(now);
        }

        for w in std::mem::take(&mut *held(&o.wants)) {
            match w { Want::Open => self.open(ctx), Want::Quit { stop_chats } => { here.tell(Command::Quit { stop_chats }); } }
        }
        self.quit(ctx, here);
        let (there, leaving) = ((self.no_icon || self.tray.there()) && can_hide(), o.leaving.load(Ordering::Relaxed));
        if ctx.input(|i| i.viewport().close_requested()) {
            if there && !leaving { ctx.send_viewport_cmd(ViewportCommand::CancelClose); self.hide(ctx); }
            else { o.leaving.store(true, Ordering::Relaxed); vanish(ctx); }
        } else if self.to_hide && !leaving {
            // Once: each time asks for another frame.
            if there { self.hide(ctx); self.to_hide = false; } else if self.tray.none() || !can_hide() { self.to_hide = false; }
        }
    }

    fn hide(&mut self, ctx: &Context) { tracing::debug!("to the tray"); self.hidden = true; frames::keep(true); ctx.send_viewport_cmd(ViewportCommand::Visible(false)); }

    fn open(&mut self, ctx: &Context) {
        tracing::debug!("out of the tray");
        (self.to_hide, self.hidden) = (false, false);
        frames::keep(false);
        for c in [ViewportCommand::Visible(true), ViewportCommand::Minimized(false), ViewportCommand::Focus] { ctx.send_viewport_cmd(c); }
    }

    fn quit(&mut self, ctx: &Context, here: &mut Here) {
        let ended = here.known.link == Link::Ended;
        if ended && !std::mem::replace(&mut self.ended, ended) { return leave(ctx); }
        self.ended = ended;
        let Some((_, stop_chats, asked)) = quitting(here.known) else { self.told_of_quit = false; return };
        let refused = asked.how != How::OnItsWay;
        // With nobody to talk with, chats go on by themselves, as the user wants. To stop them takes an engine.
        let alone = !matches!(here.known.link, Link::On { .. });
        if !refused && !alone { return; }
        if !refused {
            let left = QUITS_WITHIN.saturating_sub(asked.since.elapsed());
            if left > Duration::ZERO { ctx.request_repaint_after(left); return; }
            if !stop_chats { return leave(ctx); }
        }
        // Asked in the tray, it must be seen that it didn't work.
        if !std::mem::replace(&mut self.told_of_quit, true) { self.open(ctx); here.go(Go::Page(Page::Settings)); }
    }
}

/// For a window that closes: gone at once, as what still has to end can take a while on a busy PC. Not on Linux: one that is hidden there no longer
/// knows that it filled the screen, and its place is only kept after this.
pub fn vanish(ctx: &Context) { if !cfg!(target_os = "linux") { ctx.send_viewport_cmd(ViewportCommand::Visible(false)); } }

/// Wayland lets no program hide its window.
fn can_hide() -> bool { !cfg!(target_os = "linux") || std::env::var_os("WAYLAND_DISPLAY").is_none_or(|w| w.is_empty()) }

// Sound

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Sound { Finished, YourTurn }

/// The chats that want the user, with their questions, and those that finished and weren't looked at.
#[derive(Debug, Default, PartialEq)]
struct Heard { wants: BTreeMap<ChatId, Vec<AskId>>, finished: Vec<ChatId> }

impl Heard {
    fn of(known: &Known) -> Option<Self> {
        if !known.told { return None; }
        let all = || known.chats.values().filter(|c| !c.paused);
        let finished = |c: &&std::sync::Arc<ChatLine>| c.unseen && matches!(c.state, ChatState::Done | ChatState::Stopped);
        Some(Self { wants: all().filter(|c| c.state == ChatState::YourTurn).map(|c| (c.id, c.asks.iter().map(|a| a.id.clone()).collect())).collect(), finished: all().filter(finished).map(|c| c.id).collect() })
    }
    /// What there is to hear since `old`. A chat that finishes under the eyes of the user makes no sound, one that asks always does.
    fn since(&self, old: &Self, looks_at: Option<ChatId>) -> Option<Sound> {
        if self.wants.iter().any(|(c, asks)| old.wants.get(c).is_none_or(|o| asks.iter().any(|a| !o.contains(a)))) { return Some(Sound::YourTurn); }
        self.finished.iter().any(|c| !old.finished.contains(c) && looks_at != Some(*c)).then_some(Sound::Finished)
    }
}

/// Of the setting: how it sounds, when it is put on.
pub(crate) fn sample() { if OUTSIDE.get().is_some() { chime(Sound::YourTurn); } }

const RATE: u32 = 44_100;

/// Soft notes that ring out: two that rise when the user is wanted, one when something is finished.
fn notes(sound: Sound) -> Vec<f32> {
    let notes: &[(f32, f32)] = match sound { Sound::YourTurn => &[(0.0, 587.33), (0.16, 880.0)], Sound::Finished => &[(0.0, 587.33)] };
    let long = notes.last().map_or(0.0, |n| n.0) + 0.9;
    (0..(long * RATE as f32) as usize).map(|n| {
        let t = n as f32 / RATE as f32;
        let one = |&(from, tone): &(f32, f32)| {
            let t = t - from;
            if t < 0.0 { return 0.0; }
            let wave = |by: f32| (std::f32::consts::TAU * tone * by * t).sin();
            // Neither begins nor ends with a click.
            (t / 0.012).min(1.0) * (-t * 6.0).exp() * (wave(1.0) + 0.18 * wave(2.0))
        };
        0.11 * notes.iter().map(one).sum::<f32>() * ((long - t) / 0.05).min(1.0)
    }).collect()
}

/// On a thread of its own, one at a time. Without a sound device there is none.
fn chime(sound: Sound) {
    static PLAYS: AtomicBool = AtomicBool::new(false);
    if PLAYS.swap(true, Ordering::Relaxed) { return; }
    std::thread::spawn(move || {
        let play = || -> Result<()> {
            let mut out = rodio::DeviceSinkBuilder::open_default_sink()?;
            out.log_on_drop(false);
            let one = std::num::NonZero::new(1).context("no channel")?;
            let player = rodio::Player::connect_new(out.mixer());
            player.append(rodio::buffer::SamplesBuffer::new(one, std::num::NonZero::new(RATE).context("no rate")?, notes(sound)));
            player.sleep_until_end();
            Ok(())
        };
        if let Err(e) = play() { tracing::info!("no sound: {e:#}"); }
        PLAYS.store(false, Ordering::Relaxed);
    });
}

// Tray

const OPEN: &str = "Open Loafinity";
const QUIT: &str = "Quit (chats go on)";
const QUIT_ALL: &str = "Quit and stop all chats";

fn says(your_turn: usize) -> String { match your_turn { 0 => NAME.into(), 1 => format!("{NAME}: 1 chat waits for you"), n => format!("{NAME}: {n} chats wait for you") } }

const ICON: u32 = 32;
/// A ring with a dot in it, as RGBA; amber when a chat waits for the user, as in the list.
fn icon(your_turn: bool) -> Vec<u8> {
    let c = if your_turn { loaf_look::AMBER } else { loaf_look::BUTTON };
    let middle = (ICON as f32 - 1.0) / 2.0;
    (0..ICON * ICON).flat_map(|n| {
        let far = ((n % ICON) as f32 - middle).hypot((n / ICON) as f32 - middle);
        let ring = 2.2 - (far - 12.3).abs();
        let part = ring.max(6.3 - far).clamp(0.0, 1.0);
        [c.r(), c.g(), c.b(), (part * 255.0) as u8]
    }).collect()
}

#[cfg(any(windows, target_os = "macos"))]
mod tray {
    use super::*;
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent, menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem}};

    #[derive(Default)]
    pub struct Tray { icon: Option<TrayIcon>, shown: Option<usize> }

    impl Tray {
        pub fn begin(&mut self, o: &'static Outside) {
            let build = || -> Result<TrayIcon> {
                let item = |words: &str| MenuItem::with_id(words, words, true, None);
                let menu = Menu::with_items(&[&item(OPEN), &PredefinedMenuItem::separator(), &item(QUIT), &item(QUIT_ALL)])?;
                MenuEvent::set_event_handler(Some(move |e: MenuEvent| match e.id.0.as_str() { OPEN => o.want(Want::Open), QUIT => o.want(Want::Quit { stop_chats: false }), QUIT_ALL => o.want(Want::Quit { stop_chats: true }), _ => {} }));
                TrayIconEvent::set_event_handler(Some(move |e| if cfg!(windows) && matches!(e, TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }) { o.want(Want::Open); }));
                // On a Mac a click opens the menu, as with every other icon there.
                Ok(TrayIconBuilder::new().with_menu(Box::new(menu)).with_menu_on_left_click(!cfg!(windows)).with_tooltip(NAME).with_icon(Icon::from_rgba(icon(false), ICON, ICON)?).build()?)
            };
            self.icon = build().inspect_err(|e| tracing::warn!("no tray icon: {e:#}")).ok();
        }
        pub fn there(&self) -> bool { self.icon.is_some() }
        /// There is none, and none will come.
        pub fn none(&self) -> bool { !self.there() }
        pub fn show(&mut self, your_turn: usize) {
            let Some(i) = &self.icon else { return };
            if self.shown.replace(your_turn) == Some(your_turn) { return; }
            i.set_tooltip(Some(says(your_turn))).ok();
            i.set_icon(Icon::from_rgba(icon(your_turn > 0), ICON, ICON).ok()).ok();
        }
    }
}

#[cfg(target_os = "linux")]
mod tray {
    use super::*;
    use ksni::blocking::{Handle, TrayMethods};
    use std::sync::Arc;

    struct Item { o: &'static Outside, your_turn: usize }
    impl ksni::Tray for Item {
        fn id(&self) -> String { "loafinity".into() }
        fn title(&self) -> String { says(self.your_turn) }
        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            // It wants ARGB.
            let data = icon(self.your_turn > 0).as_chunks::<4>().0.iter().flat_map(|p| [p[3], p[0], p[1], p[2]]).collect();
            vec![ksni::Icon { width: ICON as i32, height: ICON as i32, data }]
        }
        fn activate(&mut self, _: i32, _: i32) { self.o.want(Want::Open); }
        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            let item = |words: &str, w| ksni::menu::StandardItem { label: words.into(), activate: Box::new(move |t: &mut Self| t.o.want(w)), ..Default::default() }.into();
            vec![item(OPEN, Want::Open), ksni::MenuItem::Separator, item(QUIT, Want::Quit { stop_chats: false }), item(QUIT_ALL, Want::Quit { stop_chats: true })]
        }
    }

    /// `None` in it: this desktop has no tray. Asking takes a moment, so it is done beside the window.
    #[derive(Default)]
    pub struct Tray { icon: Arc<OnceLock<Option<Handle<Item>>>>, shown: Option<usize> }

    impl Tray {
        pub fn begin(&mut self, o: &'static Outside) {
            let icon = self.icon.clone();
            std::thread::spawn(move || {
                let made = Item { o, your_turn: 0 }.spawn().inspect_err(|e| tracing::info!("no tray icon: {e}")).ok();
                icon.set(made).ok();
                o.wake();
            });
        }
        fn handle(&self) -> Option<&Handle<Item>> { self.icon.get()?.as_ref().filter(|h| !h.is_closed()) }
        pub fn there(&self) -> bool { self.handle().is_some() }
        /// There is none, and none will come.
        pub fn none(&self) -> bool { self.icon.get().is_some() && !self.there() }
        pub fn show(&mut self, your_turn: usize) {
            let Some(h) = self.handle().cloned() else { return };
            if self.shown.replace(your_turn) == Some(your_turn) { return; }
            // It waits for the tray's own thread.
            std::thread::spawn(move || { h.update(|i| i.your_turn = your_turn); });
        }
    }
}

// Frames for a window that is hidden

#[cfg(windows)]
mod frames {
    use super::{NAME, OUTSIDE, held};
    use windows_sys::{Win32::{Foundation::{HWND, LPARAM}, System::Threading::GetCurrentThreadId, UI::WindowsAndMessaging::*}, core::BOOL};

    const TIMER: usize = 0x10AF;
    const EVERY_MS: u32 = 200;

    unsafe extern "system" fn find(window: HWND, found: LPARAM) -> BOOL {
        let mut name = [0_u16; 32];
        // SAFETY: `name` is as long as is said, and `found` is the pointer `keep` gives, which outlives this call.
        unsafe {
            let n = GetWindowTextW(window, name.as_mut_ptr(), name.len() as i32);
            if String::from_utf16_lossy(&name[..n.max(0) as usize]) != NAME { return 1; }
            *(found as *mut HWND) = window;
        }
        0
    }

    unsafe extern "system" fn tick(window: HWND, _: u32, _: usize, _: u32) {
        let wants = OUTSIDE.get().and_then(|o| held(&o.ctx).clone()).is_some_and(|c| c.has_requested_repaint_for(&egui::ViewportId::ROOT));
        // SAFETY: a message to a window of this thread, which only makes it draw.
        if wants { unsafe { PostMessageW(window, WM_PAINT, 0, 0); } }
    }

    /// On the thread of the window.
    pub fn keep(on: bool) {
        let Some(window) = mine() else { return };
        // SAFETY: the timer goes with its window.
        unsafe { if on { SetTimer(window, TIMER, EVERY_MS, Some(tick)); } else { KillTimer(window, TIMER); } }
    }

    /// The window of this thread.
    pub(super) fn mine() -> Option<HWND> {
        let mut window: HWND = std::ptr::null_mut();
        // SAFETY: `find` writes only to `window`, during this call.
        unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(find), &raw mut window as LPARAM); }
        (!window.is_null()).then_some(window)
    }
}
/// The other systems give frames to a hidden window too.
#[cfg(not(windows))]
mod frames { pub fn keep(_on: bool) {} }

// Where the window stands, in pixels

/// eframe counts in points, and takes the scale of the wrong screen when two differ. Pixels are the same on all of them.
#[cfg(windows)]
pub mod place {
    use super::frames::mine;
    use windows_sys::Win32::{Foundation::RECT, Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromRect}, UI::WindowsAndMessaging::*};

    /// The screen that has most of `r`: all of it, and without the taskbar.
    fn screen(r: &RECT, or: u32) -> Option<(RECT, RECT)> {
        // SAFETY: plain questions; the struct is as big as it says.
        unsafe {
            let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..std::mem::zeroed() };
            let m = MonitorFromRect(r, or);
            (!m.is_null() && GetMonitorInfoW(m, &mut i) != 0).then_some((i.rcMonitor, i.rcWork))
        }
    }

    /// Whether the user can take hold of the title of a window at `to`. Windows counts a border of about 8 pixels with it that nobody sees.
    fn in_reach(to: &RECT, work: &RECT) -> bool {
        let wide = (to.right - 8).min(work.right) - (to.left + 8).max(work.left);
        let high = (to.top + 24).min(work.bottom) - to.top.max(work.top);
        wide >= 100 && high >= 12
    }

    /// Left, top, right, bottom; of a window that fills the screen: where it stood before. `None`: it is minimized.
    pub fn of() -> Option<[i32; 4]> {
        let window = mine()?;
        // SAFETY: plain questions about a window; both structs are as big as they say.
        let r = unsafe {
            if IsIconic(window) != 0 { return None; }
            if IsZoomed(window) != 0 {
                let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..std::mem::zeroed() };
                if GetWindowPlacement(window, &mut p) == 0 { return None; }
                // This one counts from the corner of the screen the taskbar leaves free.
                let mut r = p.rcNormalPosition;
                let (all, work) = screen(&r, MONITOR_DEFAULTTONEAREST)?;
                let (x, y) = (work.left - all.left, work.top - all.top);
                (r.left, r.top, r.right, r.bottom) = (r.left + x, r.top + y, r.right + x, r.bottom + y);
                r
            } else {
                let mut r: RECT = std::mem::zeroed();
                if GetWindowRect(window, &mut r) == 0 { return None; }
                r
            }
        };
        (r.right > r.left && r.bottom > r.top).then_some([r.left, r.top, r.right, r.bottom])
    }

    /// Puts it there, as [`of`] gave it; one that has to fill the screen does so after this. Nothing happens when its title would be out of reach, as of
    /// a screen that is gone: eframe has put it on one that is there.
    pub fn put([left, top, right, bottom]: [i32; 4]) {
        let Some(window) = mine() else { return };
        let to = RECT { left, top, right, bottom };
        if !screen(&RECT { bottom: top + 24, ..to }, MONITOR_DEFAULTTONULL).is_some_and(|(_, work)| in_reach(&to, &work)) { return; }
        // Twice: on a screen with another scale it gets another size on the way.
        // SAFETY: only moves a window of this thread.
        for _ in 0..2 { unsafe { SetWindowPos(window, std::ptr::null_mut(), left, top, right - left, bottom - top, SWP_NOZORDER | SWP_NOACTIVATE); } }
    }

    /// Below the windows of other programs.
    pub fn below() {
        let Some(window) = mine() else { return };
        // SAFETY: only the order of a window of this thread.
        unsafe { SetWindowPos(window, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE); }
    }

    #[test]
    fn a_window_is_in_reach_when_its_title_can_be_taken_hold_of() {
        let r = |left, top, right, bottom| RECT { left, top, right, bottom };
        let work = r(0, 0, 1920, 1032);
        assert!(in_reach(&r(100, 50, 1000, 700), &work) && in_reach(&r(-7, 0, 967, 1039), &work), "also at the edge");
        assert!(in_reach(&r(1800, 50, 2700, 700), &work), "partly on a screen that is gone");
        assert!(!in_reach(&r(1913, 0, 2887, 1039), &work), "only the border nobody sees");
        assert!(!in_reach(&r(100, 1030, 1000, 1700), &work), "below the taskbar");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene;
    use std::sync::{Arc, atomic::AtomicUsize};

    fn change(known: &mut Known, n: usize, how: impl FnOnce(&mut ChatLine)) { how(Arc::make_mut(Arc::make_mut(&mut known.chats).get_mut(&scene::chat(n)).unwrap())); }

    #[test]
    fn it_sounds_when_a_chat_wants_the_user_or_is_finished() {
        let mut known = scene::known(false);
        assert_eq!(Heard::of(&Known::default()), None, "nothing known is not the same as no chats");
        let mut old = Heard::of(&known).unwrap();
        let mut next = |known: &Known, looks_at| { let now = Heard::of(known).unwrap(); let s = now.since(&old, looks_at); old = now; s };
        assert_eq!(next(&known, None), None, "what was so already");
        change(&mut known, 2, |c| { c.state = ChatState::Done; c.unseen = true; });
        assert_eq!(next(&known, None), Some(Sound::Finished));
        assert_eq!(next(&known, None), None, "once");
        change(&mut known, 2, |c| c.unseen = false);
        assert_eq!(next(&known, None), None, "looked at");
        change(&mut known, 2, |c| c.unseen = true);
        assert_eq!(next(&known, Some(scene::chat(2))), None, "under the eyes of the user");
        change(&mut known, 3, |c| c.unseen = true);
        assert_eq!(next(&known, None), None, "it still waits for something, so it isn't finished");
        change(&mut known, 3, |c| c.state = ChatState::YourTurn);
        assert_eq!(next(&known, Some(scene::chat(3))), Some(Sound::YourTurn));
        let ask = known.chats[&scene::chat(0)].asks[0].clone();
        change(&mut known, 0, |c| c.asks = vec![loaf_core::event::Ask { id: "ask-again".into(), ..ask }]);
        assert_eq!(next(&known, None), Some(Sound::YourTurn), "another question in the same chat");
        change(&mut known, 0, |c| c.asks.clear());
        assert_eq!(next(&known, None), None);
    }

    #[test]
    fn the_notes_are_soft_and_have_no_clicks() {
        for s in [Sound::Finished, Sound::YourTurn] {
            let n = notes(s);
            assert!(n.iter().all(|v| v.abs() < 0.25) && n.iter().any(|v| v.abs() > 0.05));
            assert!(n[0].abs() < 0.001 && n[n.len() - 1].abs() < 0.001);
            assert!(n.windows(2).all(|w| (w[1] - w[0]).abs() < 0.05));
        }
    }

    #[test]
    fn a_second_copy_calls_the_first_and_ends() {
        let folder = tempfile::tempdir().unwrap();
        let pipe = format!("loaf-test-{}", uuid::Uuid::new_v4());
        let first = only_one(folder.path(), || panic!("nobody to call")).unwrap().expect("the first one has it");
        let (shown, stays) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(true)));
        let runtime = || tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        std::thread::spawn({ let (p, n, s) = (pipe.clone(), shown.clone(), stays.clone()); move || runtime().block_on(listen(&p, || s.load(Ordering::Relaxed), || { n.fetch_add(1, Ordering::Relaxed); }, &tokio::sync::Notify::new())) });
        let here = runtime();
        for n in 1..=3 {
            assert!(only_one(folder.path(), || here.block_on(call(&pipe))).unwrap().is_none());
            assert_eq!(shown.load(Ordering::Relaxed), n);
        }
        // The first one is on its way out: the second waits for its lock.
        stays.store(false, Ordering::Relaxed);
        let mut first = Some(first);
        let mut tries = 0;
        let lock = only_one(folder.path(), || { let called = here.block_on(call(&pipe)); tries += 1; if tries == 2 { first.take(); } called }).unwrap();
        assert!(lock.is_some() && tries == 2);
        assert_eq!(shown.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn a_copy_that_gave_up_lets_the_next_one_answer() {
        let pipe = format!("loaf-test-{}", uuid::Uuid::new_v4());
        let runtime = || tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let given_up = Arc::new(tokio::sync::Notify::new());
        // The box with the error is still there, but nobody listens to it any more.
        let first = std::thread::spawn({ let (p, g) = (pipe.clone(), given_up.clone()); move || runtime().block_on(listen(&p, || false, || {}, &g)) });
        let here = runtime();
        let since = Instant::now();
        let calls = |wanted| while here.block_on(call(&pipe)) != wanted { assert!(since.elapsed() < Duration::from_secs(30)); std::thread::sleep(Duration::from_millis(20)); };
        calls(false);
        std::thread::spawn({ let p = pipe.clone(); move || runtime().block_on(listen(&p, || true, || {}, &tokio::sync::Notify::new())) });
        std::thread::sleep(Duration::from_millis(300));
        given_up.notify_one();
        first.join().unwrap().unwrap();
        calls(true);
    }

    #[test]
    fn nothing_outside_happens_in_a_test() {
        assert!(OUTSIDE.get().is_none());
        assert_eq!(at_login(), None);
        login(Some(true));
        assert_eq!(at_login(), None);
    }

    #[test]
    fn the_icon_is_amber_only_for_your_turn() {
        let colour = |on| icon(on).as_chunks::<4>().0.iter().max_by_key(|p| p[3]).map(|p| [p[0], p[1], p[2]]).unwrap();
        assert_eq!(colour(true), loaf_look::AMBER.to_array()[..3]);
        assert_eq!(colour(false), loaf_look::BUTTON.to_array()[..3]);
        assert_eq!(icon(true).len(), (ICON * ICON * 4) as usize);
    }
}
