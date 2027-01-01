//! What the window has with the system: tray, sound, one copy at a time, starting with the computer, closing and quitting.
//!
//! All of it only after [`begin`], which only the program calls. So a test or a picture has no tray, makes no sound and changes nothing on this PC, also
//! with a real engine behind it.
//!
//! Closing the window puts it in the tray; without a tray, or where a window can't be hidden (Wayland), the program ends. Chats go on either way.
//! A hidden window gets no frames from Windows, so a timer gives it one when something changed: the sound and the tray need them. In those nothing is
//! drawn (`App::frame`), else each mark that moves would cost a whole picture that nobody sees.
//!
//! The window can be another one after a while, when the graphics card was lost (`main.rs`): what is in here goes on, and so does the icon in the tray.

use crate::{here::*, settings};
use anyhow::{Context as _, Result, bail};
use egui::{Context, ViewportCommand};
use loaf_core::{command::{ChatLine, Command}, ids::{AskId, ChatId, CommandId}, status::ChatState};
use loaf_view::{How, Known, Link};
use std::{collections::BTreeMap, fs::{File, OpenOptions, TryLockError}, sync::{Mutex, MutexGuard, OnceLock, PoisonError, atomic::{AtomicBool, Ordering}}, time::{Duration, Instant}};

/// The name of the window, of the tray icon and of what starts at login.
const NAME: &str = "Loafinity";
/// What the program is started with at login. `main.rs` knows it.
const AT_LOGIN: &str = "--at-login";
/// So long a quit without an engine to talk with is waited for.
const QUITS_WITHIN: Duration = Duration::from_secs(10);
/// So many seconds sounds wait for the settings, which may not come at all. After that a question is heard.
const UNREAD: f64 = 2.0;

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
    /// Another copy asks for the window. In one go with [`give_up`]: whoever is told that it comes is counted there.
    fn comes(&self) -> bool {
        let mut wants = held(&self.wants);
        if self.leaving.load(Ordering::Relaxed) { return false; }
        wants.push(Want::Open);
        drop(wants);
        self.wake();
        true
    }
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
    std::thread::Builder::new().name("one copy".into()).spawn(move || if let Err(e) = runtime.block_on(listen(&pipe, || outside.comes(), &outside.given_up)) { tracing::warn!("another copy can't call this one: {e}"); })?;
    // One that the system started is where it should be.
    login(if at_login || cfg!(debug_assertions) { Start::Look } else { Start::Renew });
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

/// `comes`: shows the window, or says that it can't any more.
async fn listen(pipe: &str, comes: impl Fn() -> bool, given_up: &tokio::sync::Notify) -> std::io::Result<()> {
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
            // First the window: the other one ends at the answer, and with it goes its right to bring something forward.
            let comes = comes();
            // Its `None` says that it has read the answer.
            if to.send(&comes).await.is_ok() { from.next::<bool>().await.ok(); }
        };
        tokio::time::timeout(Duration::from_secs(2), one).await.ok();
    }
}

/// `None`: this is no program that has a say in it, but a test or a picture.
pub(crate) fn at_login() -> Option<Login> { OUTSIDE.get().map(|o| held(&o.login).clone()) }

/// What to do about starting with the computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Start { Look, /** When it is on: from now on this program, as an older one may be moved or gone. */ Renew, Set(bool) }

/// Does it for the program of this name, and gives whether it starts now.
fn start_with_computer(name: &str, what: Start) -> Result<bool> {
    let program = std::env::current_exe()?;
    let mut b = auto_launch::AutoLaunchBuilder::new();
    b.set_app_name(name).set_app_path(program.to_str().context("the folder of the program has a name that can't be written down")?).set_args(&[AT_LOGIN]);
    b.set_windows_enable_mode(auto_launch::WindowsEnableMode::CurrentUser).set_macos_launch_mode(auto_launch::MacOSLaunchMode::LaunchAgent).set_linux_launch_mode(auto_launch::LinuxLaunchMode::XdgAutostart);
    let auto = b.build()?;
    let on = || -> Result<bool> { Ok(auto.is_enabled()? && !put_off(name)) };
    match what { Start::Set(true) => auto.enable()?, Start::Set(false) => auto.disable()?, Start::Renew if on()? => auto.enable()?, Start::Renew | Start::Look => {} }
    on()
}

/// Whether the user put it off in the settings of the desktop: on Linux those may leave its file there, with a line more. `auto-launch` looks only for the file.
fn put_off(name: &str) -> bool { cfg!(target_os = "linux") && dirs::home_dir().and_then(|h| std::fs::read_to_string(h.join(".config/autostart").join(format!("{name}.desktop"))).ok()).is_some_and(|f| says_off(&f)) }
fn says_off(file: &str) -> bool { file.lines().filter_map(|l| l.split_once('=')).any(|(k, v)| matches!((k.trim(), v.trim()), ("Hidden", "true") | ("X-GNOME-Autostart-enabled", "false"))) }

/// Looks whether the program starts with the computer, or changes it first. Beside the window: it is a file or the registry.
pub(crate) fn login(what: Start) {
    let Some(o) = OUTSIDE.get() else { return };
    std::thread::spawn(move || {
        // One after the other, so the last click counts.
        static ONE: Mutex<()> = Mutex::new(());
        let _one = held(&ONE);
        *held(&o.login) = match start_with_computer(NAME, what) { Ok(on) => Login::Is(on), Err(e) => Login::Trouble(format!("{e:#}")) };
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
    let asked = { let wants = held(&o.wants); o.leaving.store(true, Ordering::Relaxed); wants.contains(&Want::Open) };
    o.given_up.notify_one();
    if let Some(Err(e)) = o.lock.as_ref().map(File::unlock) { tracing::warn!("another copy can't start yet: {e}"); }
    asked
}

/// Ends the program, whatever the engine says.
pub(crate) fn leave(ctx: &Context) {
    if let Some(o) = OUTSIDE.get() { o.leaving.store(true, Ordering::Relaxed); }
    ctx.send_viewport_cmd(ViewportCommand::Close);
    ctx.request_repaint();
}

/// The quit that was asked and isn't done yet.
pub(crate) fn quitting(known: &Known) -> Option<(CommandId, bool, &loaf_view::Asked)> {
    known.asked.iter().rev().find_map(|(id, a)| match a.command { Command::Quit { stop_chats } if !matches!(a.how, How::Done(_)) => Some((*id, stop_chats, &**a)), _ => None })
}

#[derive(Default)]
pub struct State {
    tray: tray::Tray,
    /// What the sound goes by; `None`: nothing was known yet, and what is so at the start makes no sound.
    heard: Option<Heard>,
    /// Since when the settings are not known.
    unread: Option<f64>,
    ended: bool,
    /** For tests: as if there was one. */ no_icon: bool,
    /** Not in the tray yet, but it belongs there: started at login, or the window before this one was there. */ to_hide: bool,
    hidden: bool,
    window: Option<Context>,
    /// The refused quit the window came up for.
    told_of_quit: Option<CommandId>,
}

impl State {
    /// In the tray: nothing has to be drawn.
    pub fn hidden(&self) -> bool { self.hidden }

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
            // eframe shows each window after its first frame, before it hears that it has to hide.
            if self.to_hide { frames::unseen(true); }
        }
        // Without a taskbar, as just after the login, it doesn't take it.
        if !self.tray.show(here.known.list.your_turn.len()) { ctx.request_repaint_after(Duration::from_secs(2)); }

        let looks_at = here.open.filter(|_| ctx.input(|i| i.focused));
        let on = self.wants_sound(ctx, here.known);
        if let Some(sound) = self.hear(here.known, on, looks_at) { chime(sound); }

        for w in std::mem::take(&mut *held(&o.wants)) {
            match w { Want::Open => self.open(ctx), Want::Quit { stop_chats } => here.go(Go::Quit { stop_chats }) }
        }
        self.quit(ctx, here);
        let (there, leaving) = ((self.no_icon || self.tray.there()) && can_hide(), o.leaving.load(Ordering::Relaxed));
        if ctx.input(|i| i.viewport().close_requested()) {
            if there && !leaving { ctx.send_viewport_cmd(ViewportCommand::CancelClose); self.hide(ctx); }
            else { o.leaving.store(true, Ordering::Relaxed); vanish(ctx); }
        } else if self.to_hide && !leaving {
            // Once: each time asks for another frame.
            if there { self.hide(ctx); self.to_hide = false; } else if self.tray.none() || !can_hide() { self.stay(); }
        }
    }

    fn hide(&mut self, ctx: &Context) { tracing::debug!("to the tray"); self.hidden = true; frames::keep(true);
        // `winit` believes that it stays so while it is hidden, and wouldn't do it again.
        if cfg!(target_os = "linux") { ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false)); }
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
    }

    fn open(&mut self, ctx: &Context) {
        tracing::debug!("out of the tray");
        self.stay();
        for c in [ViewportCommand::Visible(true), ViewportCommand::Minimized(false), ViewportCommand::Focus] { ctx.send_viewport_cmd(c); }
    }

    /// Not in the tray, and not on the way there.
    fn stay(&mut self) { (self.to_hide, self.hidden) = (false, false); frames::keep(false); frames::unseen(false); }

    /// `None`: nobody knows yet.
    fn wants_sound(&mut self, ctx: &Context, known: &Known) -> Option<bool> {
        let on = settings::sound(known);
        if on.is_some() || !known.told { self.unread = None; return on; }
        let time = ctx.input(|i| i.time);
        let left = UNREAD - (time - *self.unread.get_or_insert(time));
        if left > 0.0 { ctx.request_repaint_after(Duration::from_secs_f64(left)); return None; }
        Some(true)
    }

    /// What sounds now. While `on` isn't known it waits, and comes after that.
    fn hear(&mut self, known: &Known, on: Option<bool>, looks_at: Option<ChatId>) -> Option<Sound> {
        let now = Heard::of(known)?;
        let Some(old) = &self.heard else { self.heard = Some(now); return None };
        let on = on?;
        let sound = now.since(old, looks_at);
        self.heard = Some(now);
        // The user may have put them off: without the settings only a question is worth it.
        sound.filter(|s| on && (*s == Sound::YourTurn || settings::sound(known).is_some()))
    }

    fn quit(&mut self, ctx: &Context, here: &mut Here) {
        let ended = here.known.link == Link::Ended;
        if ended && !std::mem::replace(&mut self.ended, ended) { return leave(ctx); }
        self.ended = ended;
        let Some((id, stop_chats, asked)) = quitting(here.known) else { return };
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
        if self.told_of_quit.replace(id) != Some(id) { self.open(ctx); here.go(Go::Page(Page::Settings)); }
    }
}

/// For a window that closes: gone at once, as what still has to end can take a while on a busy PC. Not on Wayland, which hides none. How it stood is
/// taken before this (`Window::stands` in `main.rs`).
pub fn vanish(ctx: &Context) { ctx.send_viewport_cmd(ViewportCommand::Visible(false)); }

/// Whether this window of X11 fills the screen without a title, also when the desktop did that. `None`: X11 doesn't say.
#[cfg(target_os = "linux")]
pub fn full_screen(window: u32) -> Option<bool> {
    use x11rb::{connection::Connection as _, protocol::xproto::{AtomEnum, ConnectionExt as _}, rust_connection::RustConnection};
    static X11: OnceLock<Option<RustConnection>> = OnceLock::new();
    let x = X11.get_or_init(|| x11rb::connect(None).ok().map(|c| c.0)).as_ref()?;
    let atom = |name: &[u8]| Some(x.intern_atom(false, name).ok()?.reply().ok()?.atom);
    let (state, full) = (atom(b"_NET_WM_STATE")?, atom(b"_NET_WM_STATE_FULLSCREEN")?);
    x.flush().ok()?;
    let all = x.get_property(false, window, state, AtomEnum::ATOM, 0, 64).ok()?.reply().ok()?;
    Some(all.value32().is_some_and(|mut a| a.any(|a| a == full)))
}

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
        let all = || known.chats.values();
        let finished = |c: &&std::sync::Arc<ChatLine>| !c.paused && c.unseen && matches!(c.state, ChatState::Done | ChatState::Stopped);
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

/// What plays, and what comes after it.
#[derive(Default)]
struct Plays { now: Option<Sound>, then: Option<Sound> }
impl Plays {
    /// `true`: it can begin. Else it comes later, when it says more than the one that plays.
    fn wants(&mut self, s: Sound) -> bool {
        let Some(now) = self.now else { self.now = Some(s); return true };
        if s > now { self.then = Some(s); }
        false
    }
    fn next(&mut self) -> Option<Sound> { self.now = self.then.take(); self.now }
}

/// On a thread of its own, one at a time. Without a sound device there is none.
fn chime(sound: Sound) {
    static PLAYS: Mutex<Plays> = Mutex::new(Plays { now: None, then: None });
    tracing::debug!("sound: {sound:?}");
    if !held(&PLAYS).wants(sound) { return; }
    // For tests: all of it, but nobody hears it.
    let loud = if std::env::var_os("LOAF_SOUND").is_some_and(|s| s == "unheard") { 0.0 } else { 1.0 };
    std::thread::spawn(move || {
        let play = |sound| -> Result<()> {
            let mut out = rodio::DeviceSinkBuilder::open_default_sink()?;
            out.log_on_drop(false);
            let one = std::num::NonZero::new(1).context("no channel")?;
            let player = rodio::Player::connect_new(out.mixer());
            player.append(rodio::buffer::SamplesBuffer::new(one, std::num::NonZero::new(RATE).context("no rate")?, notes(sound).into_iter().map(|n| n * loud).collect::<Vec<_>>()));
            player.sleep_until_end();
            Ok(())
        };
        let mut next = Some(sound);
        while let Some(s) = next {
            match play(s) { Ok(()) => tracing::debug!("it sounded: {s:?}"), Err(e) => tracing::info!("no sound: {e:#}") }
            next = held(&PLAYS).next();
        }
    });
}

// Tray

const OPEN: &str = "Open Loafinity";
const QUIT: &str = "Quit (chats go on)";
const QUIT_ALL: &str = "Quit and stop all chats";

fn says(your_turn: usize) -> String { match your_turn { 0 => NAME.into(), 1 => format!("{NAME}: 1 chat waits for you"), n => format!("{NAME}: {n} chats wait for you") } }

const ICON: u32 = 32;
/// The logo, as RGBA; with an amber dot in its corner when a chat waits for the user, as in the list.
fn icon(your_turn: bool) -> Vec<u8> {
    const DOT: (f32, f32) = (23.5, 7.0);
    let mut all = eframe::icon_data::from_png_bytes(include_bytes!("../assets/tray.png")).expect("the logo is a picture").rgba;
    if !your_turn { return all; }
    let c = loaf_look::AMBER;
    for (n, p) in (0..).zip(all.as_chunks_mut::<4>().0) {
        let far = ((n % ICON) as f32 - DOT.0).hypot((n / ICON) as f32 - DOT.1);
        // Cut free of the logo, which has nearly the same colour.
        let (dot, rest) = ((7.5 - far).clamp(0.0, 1.0), (far - 8.5).clamp(0.0, 1.0));
        *p = if dot > 0.0 { [c.r(), c.g(), c.b(), (dot * 255.0) as u8] } else { [p[0], p[1], p[2], (f32::from(p[3]) * rest) as u8] };
    }
    all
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
        /// `false`: try again later.
        pub fn show(&mut self, your_turn: usize) -> bool {
            let Some(i) = &self.icon else { return true };
            if self.shown == Some(your_turn) { return true; }
            let done = i.set_tooltip(Some(says(your_turn))).is_ok() && i.set_icon(Icon::from_rgba(icon(your_turn > 0), ICON, ICON).ok()).is_ok();
            if done { self.shown = Some(your_turn); }
            done
        }
    }
}

#[cfg(target_os = "linux")]
mod tray {
    use super::*;
    use ksni::blocking::{Handle, TrayMethods};
    use std::sync::{Arc, atomic::AtomicUsize};

    struct Item { o: &'static Outside, your_turn: usize }
    impl ksni::Tray for Item {
        fn id(&self) -> String { "loafinity".into() }
        fn title(&self) -> String { says(self.your_turn) }
        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            // It wants ARGB.
            let data = icon(self.your_turn > 0).as_chunks::<4>().0.iter().flat_map(|p| [p[3], p[0], p[1], p[2]]).collect();
            vec![ksni::Icon { width: ICON as i32, height: ICON as i32, data }]
        }
        fn activate(&mut self, _: i32, _: i32, _: Option<String>) { self.o.want(Want::Open); }
        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            let item = |words: &str, w| ksni::menu::StandardItem { label: words.into(), activate: Box::new(move |t: &mut Self, _| t.o.want(w)), ..Default::default() }.into();
            vec![item(OPEN, Want::Open), ksni::MenuItem::Separator, item(QUIT, Want::Quit { stop_chats: false }), item(QUIT_ALL, Want::Quit { stop_chats: true })]
        }
    }

    /// `None` in it: this desktop has no tray. Asking takes a moment, so it is done beside the window.
    #[derive(Default)]
    pub struct Tray { icon: Arc<OnceLock<Option<Handle<Item>>>>, shown: Option<usize>, newest: Arc<AtomicUsize> }

    impl Tray {
        pub fn begin(&mut self, o: &'static Outside) {
            let icon = self.icon.clone();
            std::thread::spawn(move || {
                let made = Item { o, your_turn: 0 }.spawn().inspect_err(|e| tracing::info!("no tray icon: {e}")).ok();
                icon.set(made).ok();
                o.wake();
            });
        }
        fn handle(&self) -> Option<&Handle<Item>> { self.icon.get()?.as_ref().filter(|h| !h.is_stopped()) }
        pub fn there(&self) -> bool { self.handle().is_some() }
        /// There is none, and none will come.
        pub fn none(&self) -> bool { self.icon.get().is_some() && !self.there() }
        /// `false`: try again later. Here it never has to.
        pub fn show(&mut self, your_turn: usize) -> bool {
            let Some(h) = self.handle().cloned() else { return true };
            if self.shown.replace(your_turn) == Some(your_turn) { return true; }
            self.newest.store(your_turn, Ordering::SeqCst);
            // It waits for the tray's own thread. The threads may come there in another order, so each brings the newest.
            let newest = self.newest.clone();
            std::thread::spawn(move || { h.update(|i| i.your_turn = newest.load(Ordering::SeqCst)); });
            true
        }
    }
}

// Frames for a window that is hidden

#[cfg(windows)]
mod frames {
    use super::{OUTSIDE, held};
    use std::sync::atomic::{AtomicIsize, Ordering};
    use windows_sys::Win32::{Foundation::HWND, Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute}, UI::WindowsAndMessaging::*};

    const TIMER: usize = 0x10AF;
    const EVERY_MS: u32 = 200;

    /// Not looked up by its name: a lost one is only taken away when the next one is there, and has the same.
    static WINDOW: AtomicIsize = AtomicIsize::new(0);
    pub fn is(window: isize) { WINDOW.store(window, Ordering::Relaxed); }
    /// The window there is now.
    pub(super) fn mine() -> Option<HWND> { Some(WINDOW.load(Ordering::Relaxed) as HWND).filter(|w| !w.is_null()) }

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

    /// Nothing of it is on the screen, also when it counts as shown.
    pub fn unseen(on: bool) {
        let (Some(window), on) = (mine(), i32::from(on)) else { return };
        // SAFETY: it reads one number, as long as it says.
        let done = unsafe { DwmSetWindowAttribute(window, DWMWA_CLOAK as u32, (&raw const on).cast(), size_of::<i32>() as u32) };
        if done != 0 { tracing::info!("the window may be seen for a moment: {done:#x}"); }
    }
}
/// The other systems give frames to a hidden window too.
#[cfg(not(windows))]
mod frames { pub fn keep(_on: bool) {} pub fn unseen(_on: bool) {} }

// Where the window stands, in pixels

/// eframe counts in points, and takes the scale of the wrong screen when two differ. Pixels are the same on all of them.
#[cfg(windows)]
pub mod place {
    use super::frames::mine;
    use windows_sys::Win32::{Foundation::RECT, Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromRect}, UI::WindowsAndMessaging::*};

    pub use super::frames::is;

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
        change(&mut known, 4, |c| { c.paused = true; c.unseen = true; });
        assert_eq!(next(&known, None), None, "a pause isn't the end");
        change(&mut known, 4, |c| c.state = ChatState::YourTurn);
        assert_eq!(next(&known, None), Some(Sound::YourTurn), "a question in a pause is one too");
    }

    #[test]
    fn a_question_is_heard_also_when_the_settings_never_come() {
        let mut known = scene::known(false);
        known.settings = None;
        let (mut s, ctx) = (State::default(), Context::default());
        let mut at = |known: &Known, time| { let _ = ctx.run(egui::RawInput { time: Some(time), ..Default::default() }, |_| {}); let on = s.wants_sound(&ctx, known); s.hear(known, on, None) };
        assert_eq!(at(&known, 1.0), None, "what was so already");
        change(&mut known, 3, |c| c.state = ChatState::YourTurn);
        assert_eq!(at(&known, 2.0), None, "they may still come");
        assert_eq!(at(&known, 3.1), Some(Sound::YourTurn));
        assert_eq!(at(&known, 3.2), None, "once");
        change(&mut known, 2, |c| { c.state = ChatState::Done; c.unseen = true; });
        assert_eq!(at(&known, 3.3), None, "the user may have put sounds off");
    }

    #[test]
    fn what_the_user_put_off_in_the_settings_of_the_desktop_stays_off() {
        let file = "[Desktop Entry]\nName=Loafinity\nExec=/opt/loaf-window --at-login\nTerminal=false";
        assert!(!says_off(file) && !says_off(&format!("{file}\nHidden=false\nX-GNOME-Autostart-enabled=true\n")));
        assert!(says_off(&format!("{file}\nHidden=true\n")) && says_off(&format!("{file}\nX-GNOME-Autostart-enabled = false")));
    }

    #[test]
    fn a_question_sounds_after_what_plays_and_nothing_twice() {
        let mut p = Plays::default();
        assert!(p.wants(Sound::Finished) && !p.wants(Sound::Finished) && !p.wants(Sound::YourTurn) && !p.wants(Sound::YourTurn));
        assert_eq!((p.next(), p.next()), (Some(Sound::YourTurn), None));
        assert!(p.wants(Sound::YourTurn) && !p.wants(Sound::Finished));
        assert_eq!(p.next(), None);
    }

    /// In a program of its own, whose registry is a key that goes away again: nothing on this PC starts at login after it.
    #[cfg(windows)]
    #[test]
    fn it_starts_with_the_computer_when_the_user_wants() {
        use windows_sys::Win32::System::Registry::*;
        const ALONE: &str = "LOAF_TEST_LOGIN";
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let Some(key) = std::env::var(ALONE).ok() else {
            let key = format!("Software\\loaf-test-{}", uuid::Uuid::new_v4());
            let done = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", "system::tests::it_starts_with_the_computer_when_the_user_wants", "--nocapture"]).env(ALONE, &key).output().unwrap();
            // SAFETY: only the key of this test.
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(&key).as_ptr()); }
            assert!(done.status.success(), "{}{}", String::from_utf8_lossy(&done.stdout), String::from_utf8_lossy(&done.stderr));
            return;
        };
        let mut own = std::ptr::null_mut();
        // SAFETY: the texts end with a 0. From here on this program takes `own` for the user's registry.
        unsafe {
            assert_eq!(RegCreateKeyExW(HKEY_CURRENT_USER, wide(&key).as_ptr(), 0, std::ptr::null(), 0, KEY_ALL_ACCESS, std::ptr::null(), &mut own, std::ptr::null_mut()), 0);
            assert_eq!(RegOverridePredefKey(HKEY_CURRENT_USER, own), 0);
        }
        let run = wide("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Run");
        let name = format!("{NAME} test");
        let command = || { let (mut b, mut n) = ([0_u16; 2048], 4096_u32); let r = unsafe { RegGetValueW(own, run.as_ptr(), wide(&name).as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), b.as_mut_ptr().cast(), &mut n) }; (r == 0).then(|| String::from_utf16_lossy(&b[..n as usize / 2 - 1])) };
        let does = |what| start_with_computer(&name, what).unwrap();
        assert!(!does(Start::Look) && !does(Start::Renew) && command().is_none(), "nothing changes that by itself");
        assert!(does(Start::Set(true)));
        let mine = command().unwrap();
        assert!(mine.contains(std::env::current_exe().unwrap().to_str().unwrap()) && mine.ends_with(AT_LOGIN), "{mine}");
        let old = wide("C:\\gone\\old.exe");
        unsafe { assert_eq!(RegSetKeyValueW(own, run.as_ptr(), wide(&name).as_ptr(), REG_SZ, old.as_ptr().cast(), old.len() as u32 * 2), 0); }
        assert!(does(Start::Look) && command().unwrap().contains("gone") && does(Start::Renew));
        assert_eq!(command().unwrap(), mine);
        assert!(!does(Start::Set(false)) && command().is_none());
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
        std::thread::spawn({ let (p, n, s) = (pipe.clone(), shown.clone(), stays.clone()); move || runtime().block_on(listen(&p, || { let s = s.load(Ordering::Relaxed); if s { n.fetch_add(1, Ordering::Relaxed); } s }, &tokio::sync::Notify::new())) });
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
        let first = std::thread::spawn({ let (p, g) = (pipe.clone(), given_up.clone()); move || runtime().block_on(listen(&p, || false, &g)) });
        let here = runtime();
        let since = Instant::now();
        // A call says no too while nobody listens yet.
        while here.block_on(loaf_pipe::connect(&pipe, Duration::from_millis(100))).is_err() { assert!(since.elapsed() < Duration::from_secs(30)); }
        let calls = |wanted| while here.block_on(call(&pipe)) != wanted { assert!(since.elapsed() < Duration::from_secs(30)); std::thread::sleep(Duration::from_millis(20)); };
        calls(false);
        std::thread::spawn({ let p = pipe.clone(); move || runtime().block_on(listen(&p, || true, &tokio::sync::Notify::new())) });
        std::thread::sleep(Duration::from_millis(300));
        given_up.notify_one();
        first.join().unwrap().unwrap();
        calls(true);
    }

    #[test]
    fn nothing_outside_happens_in_a_test() {
        assert!(OUTSIDE.get().is_none());
        assert_eq!(at_login(), None);
        login(Start::Set(true));
        assert_eq!(at_login(), None);
    }

    #[test]
    fn the_icon_is_amber_only_for_your_turn() {
        let amber = |on| icon(on).as_chunks::<4>().0.iter().filter(|p| **p == loaf_look::AMBER.to_array()).count();
        assert!(amber(true) > 100);
        assert_eq!(amber(false), 0);
        assert_eq!(icon(true).len(), (ICON * ICON * 4) as usize);
    }
}
