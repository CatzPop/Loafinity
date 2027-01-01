//! The window: `loaf-window`. It takes `LOAF_DATA`, `LOAF_PIPE` and `LOAF_ENGINE` as the engine does, `LOAF_TRAY=off` for no icon in the tray, and logs to `window.log` in the data folder.
//!
//! A graphics card can be lost: it is full, its driver starts again, or it is taken out. eframe then draws on with what is gone, and that panics. So the
//! window is made anew, and what it shows ([`App`]) goes on in the new one: first with the card, and drawn by the processor when that doesn't hold.
//! The panic is caught before it reaches `winit` ([`Guarded`]): on Linux its loop would go on as if there still was a window, and never make another.
//!
//! `--shot <file> --scene <name>`: a picture of it as a PNG with made-up chats, without opening one.

// No console beside it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// The same log as the engine has, under another name.
#[path = "../../engine/src/log_file.rs"]
mod log_file;

use anyhow::{Context as _, Result, anyhow};
use clap::Parser;
use loaf_view::{Options, View};
use eframe::{EframeWinitApplication, UserEvent, egui_wgpu::{SurfaceErrorAction, WgpuConfiguration, WgpuSetupCreateNew, wgpu}};
use loaf_window::{App, Engine, SCREEN, scene, shot::{self, Shot}};
use serde::{Deserialize, Serialize};
use std::{any::Any, cell::{Cell, RefCell}, env, panic::{AssertUnwindSafe, catch_unwind, resume_unwind}, path::{Path, PathBuf}, process::ExitCode, sync::{Arc, Mutex, PoisonError, atomic::{AtomicBool, Ordering}}, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};
#[cfg(windows)]
use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
use tracing_subscriber::{Layer, filter::LevelFilter, fmt::writer::{BoxMakeWriter, MakeWriterExt}, layer::SubscriberExt, util::SubscriberInitExt};
use winit::{application::ApplicationHandler, event::{DeviceEvent, DeviceId, StartCause, WindowEvent}, event_loop::{ActiveEventLoop, EventLoop}, platform::run_on_demand::EventLoopExtRunOnDemand, window::WindowId};

#[derive(Parser)]
#[command(name = "loaf-window", version, about = "The window of Loafinity")]
struct Cli {
    /// Save a picture of the window as a PNG and end, without opening a window
    #[arg(long, value_name = "FILE")]
    shot: Option<PathBuf>,
    /// Which made-up situation the picture shows
    #[arg(long, default_value = scene::ALL[0], value_parser = clap::builder::PossibleValuesParser::new(scene::ALL), requires = "shot")]
    scene: String,
    /// Width of the picture in points
    #[arg(long, default_value_t = Shot::default().width, requires = "shot")]
    width: u32,
    /// Height of the picture in points
    #[arg(long, default_value_t = Shot::default().height, requires = "shot")]
    height: u32,
    /// Pixels for each point: 2 for a sharp screen
    #[arg(long, default_value_t = Shot::default().scale, requires = "shot")]
    scale: f32,
    /// Started with the computer: stay in the tray, if there is one
    #[arg(long, conflicts_with = "shot")]
    at_login: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // Nobody asked for the one at login, so it says nothing in front of the user: the next start by hand does.
    let (shot, at_login, goes) = (cli.shot.is_some(), cli.at_login, Goes::default());
    let Err(e) = run(cli, &goes) else { return ExitCode::SUCCESS };
    eprintln!("{e:#}");
    // The box can stay for long, and the user may start it again meanwhile. One who did so before this was told that a window comes.
    let asked = loaf_window::give_up();
    // The program has no console that shows it.
    if !shot && (!at_login || asked || goes.came.get()) { rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("Loafinity").set_description(format!("Loafinity can't show its window: {e:#}\n\nYour chats go on.")).show(); }
    ExitCode::FAILURE
}

fn run(cli: Cli, goes: &Goes) -> Result<()> {
    let Some(file) = cli.shot else { return window(cli.at_login, goes).inspect_err(|e| tracing::error!("no window: {e:#}")) };
    let (mut app, known) = scene::open(&cli.scene).context("there is no such scene")?;
    let ctx = egui::Context::default();
    loaf_look::apply(&ctx);
    shot::save(&Shot { width: cli.width, height: cli.height, scale: cli.scale, ..Shot::default() }, &ctx, &file, |ctx| app.frame(ctx, &known, scene::NOW))
}

fn var(name: &str) -> Option<std::ffi::OsString> { env::var_os(name).filter(|v| !v.is_empty()) }

/// What goes on when the window has to be made anew.
#[derive(Default)]
struct Goes {
    app: RefCell<Option<App>>,
    /// There was a window.
    came: Cell<bool>,
    /// It was closed as it should be.
    ended: Cell<bool>,
    /// Our own code runs: a panic now has nothing to do with the graphics card.
    ours: Cell<bool>,
    focused: Cell<bool>,
    /// Of the last frame. The next window goes on from here, as what is shown counts with it.
    time: Cell<f64>,
    /// Why there can be no window at all, whatever draws it.
    failed: RefCell<Option<anyhow::Error>>,
    /// Of this window, and before it those of the windows that were lost: work that began there, as a file picker, still asks them for a frame.
    windows: RefCell<Vec<egui::Context>>,
}

impl Goes {
    fn ours<T>(&self, f: impl FnOnce() -> T) -> T { self.ours.set(true); let t = f(); self.ours.set(false); t }
    fn end(&self) { let app = self.app.borrow_mut().take(); if let Some(app) = app { app.end(); } }
    fn another(&self, ctx: &egui::Context) {
        let mut all = self.windows.borrow_mut();
        if let Some(old) = all.last() { pass_on(old, loaf_window::wake); }
        all.push(ctx.clone());
    }
    /// Before a frame, which shows what they were asked for.
    fn hear_the_old(&self) { let all = self.windows.borrow(); all.iter().rev().skip(1).for_each(heard); }
}

/// A frame that is asked of `old` is one for the window there is now.
fn pass_on(old: &egui::Context, wake: impl Fn() + Send + Sync + 'static) { old.set_request_repaint_callback(move |_| wake()); }
/// It tells only the first wish until it had its frame. The first one after a wish wants another.
fn heard(old: &egui::Context) { for _ in 0..3 { if !old.has_requested_repaint() { return; } let _ = old.run(egui::RawInput::default(), |_| {}); } }

#[derive(Clone, Copy, Debug, PartialEq)]
enum Draws { Card, Processor }

/// A window that held for so long may have the card again.
const HOLDS: Duration = Duration::from_secs(300);
/// A driver that starts again needs a moment.
const RESTS: Duration = Duration::from_secs(1);

/// What draws the next window, after one that held so long. `None`: nothing more to try. `tried`: the card was lost before.
fn next(by: Draws, held: Option<Duration>, tried: bool) -> Option<Draws> {
    match (by, held) {
        (_, Some(h)) if h >= HOLDS || !tried => Some(Draws::Card),
        (Draws::Card, _) => Some(Draws::Processor),
        (Draws::Processor, _) => None,
    }
}

fn window(at_login: bool, goes: &Goes) -> Result<()> {
    let folder = std::path::absolute(match var("LOAF_DATA") { Some(d) => d.into(), None => dirs::data_local_dir().context("the system names no folder for the data of apps")?.join("Loafinity") })?;
    log(&folder);
    let pipe = var("LOAF_PIPE").and_then(|p| p.into_string().ok()).unwrap_or_else(loaf_view::default_pipe);
    if !loaf_window::begin(at_login, &folder, &pipe)? { return Ok(()); }
    // One for all windows: the system gives a program no second one.
    let mut events = EventLoop::<UserEvent>::with_user_event().build()?;
    let (mut by, mut tried) = (Draws::Card, false);
    loop {
        // One that comes back doesn't push itself in front.
        let quiet = if goes.came.get() { !goes.focused.get() } else { at_login };
        let (began, came) = (Instant::now(), goes.came.replace(false));
        let done = one_window(&mut events, goes, &folder, &pipe, by, quiet, came);
        let up = goes.came.replace(came || goes.came.get());
        if let Some(e) = goes.failed.take() { return Err(e); }
        let e = match done {
            Ok(()) if goes.ended.get() => return Ok(()),
            Ok(()) => anyhow!("the graphics card was lost"),
            Err(Over::Trouble(e)) => e,
            Err(Over::Broke(p)) if goes.ours.get() => resume_unwind(p),
            Err(Over::Broke(p)) => anyhow!("{}", words(&*p)),
        };
        // Closed already; only its end went wrong.
        if loaf_window::leaves() { tracing::warn!("while it closed: {e:#}"); goes.end(); return Ok(()); }
        let Some(then) = next(by, up.then(|| began.elapsed()), tried) else { goes.end(); return Err(e) };
        tracing::warn!("the window is made anew, drawn by the {then:?}: {e:#}");
        (by, tried) = (then, true);
        std::thread::sleep(RESTS);
    }
}

fn words(panic: &(dyn Any + Send)) -> &str { panic.downcast_ref::<String>().map(String::as_str).or_else(|| panic.downcast_ref::<&str>().copied()).unwrap_or("it broke off") }

enum Over { Trouble(anyhow::Error), Broke(Box<dyn Any + Send>) }

/// The window as eframe runs it, ended when that panics.
struct Guarded<'a> { window: Option<EframeWinitApplication<'a>>, broke: Option<Box<dyn Any + Send>> }

impl<'a> Guarded<'a> {
    fn does(&mut self, events: &ActiveEventLoop, f: impl FnOnce(&mut EframeWinitApplication<'a>)) {
        let Some(window) = &mut self.window else { return };
        let Err(p) = catch_unwind(AssertUnwindSafe(|| f(window))) else { return };
        self.broke = Some(p);
        // What is left of it may break off too. That is in the log.
        let window = self.window.take();
        catch_unwind(AssertUnwindSafe(|| drop(window))).ok();
        events.exit();
    }
}

impl ApplicationHandler<UserEvent> for Guarded<'_> {
    fn new_events(&mut self, events: &ActiveEventLoop, cause: StartCause) { self.does(events, |w| w.new_events(events, cause)); }
    fn resumed(&mut self, events: &ActiveEventLoop) { self.does(events, |w| w.resumed(events)); }
    fn user_event(&mut self, events: &ActiveEventLoop, e: UserEvent) { self.does(events, |w| w.user_event(events, e)); }
    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, e: WindowEvent) { self.does(events, |w| w.window_event(events, id, e)); }
    fn device_event(&mut self, events: &ActiveEventLoop, id: DeviceId, e: DeviceEvent) { self.does(events, |w| w.device_event(events, id, e)); }
    fn about_to_wait(&mut self, events: &ActiveEventLoop) { self.does(events, |w| w.about_to_wait(events)); }
    fn suspended(&mut self, events: &ActiveEventLoop) { self.does(events, |w| w.suspended(events)); }
    fn exiting(&mut self, events: &ActiveEventLoop) { self.does(events, |w| w.exiting(events)); }
    fn memory_warning(&mut self, events: &ActiveEventLoop) { self.does(events, |w| w.memory_warning(events)); }
}

/// Until it is closed, or can't go on. `again`: there was one before it.
fn one_window(events: &mut EventLoop<UserEvent>, goes: &Goes, folder: &Path, pipe: &str, by: Draws, quiet: bool, again: bool) -> Result<(), Over> {
    let lost = Arc::new(AtomicBool::new(false));
    let viewport = egui::ViewportBuilder::default().with_title("Loafinity").with_app_id("loafinity").with_inner_size([1280.0, 800.0]).with_min_inner_size([640.0, 400.0]).with_active(!quiet).with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../assets/window.png")).expect("the logo is a picture"));
    let options = eframe::NativeOptions { persistence_path: Some(folder.join("window.ron")), window_builder: (quiet || cfg!(windows)).then_some(Box::new(small) as _), viewport, wgpu_options: graphics(by, &lost), ..Default::default() };
    let window = eframe::create_native("Loafinity", options, Box::new(|c| goes.ours(|| {
        let ctx = c.egui_ctx.clone();
        loaf_look::apply(&ctx);
        loaf_window::drawn_by(&ctx);
        goes.another(&ctx);
        if let Some(r) = &c.wgpu_render_state {
            let lost = lost.clone();
            r.device.set_device_lost_callback(move |why, words| { tracing::warn!("the graphics card was lost ({why:?}): {words}"); lost.store(true, Ordering::Relaxed); loaf_window::wake(); });
        }
        if goes.app.borrow().is_none() {
            let start = || anyhow::Ok(View::start(Options { pipe: pipe.into(), screen: SCREEN.into(), engine: Some(loaf_view::Engine::beside()?) }, loaf_window::wake)?);
            match start() {
                Ok(view) => *goes.app.borrow_mut() = Some(App::new(Engine::Real(view))),
                Err(e) => { let words = format!("{e:#}"); *goes.failed.borrow_mut() = Some(e); return Err(words.into()); }
            }
        }
        let place: Option<Place> = c.storage.and_then(|s| eframe::get_value(s, PLACE));
        #[cfg(windows)]
        {
            if let Ok(RawWindowHandle::Win32(w)) = c.window_handle().map(|w| w.as_raw()) { loaf_window::place::is(w.hwnd.get()); }
            if let Some(at) = place.as_ref().and_then(|p| p.pixels) { loaf_window::place::put(at); }
            if again && quiet { loaf_window::place::below(); }
        }
        #[cfg(not(windows))]
        let _ = again;
        goes.came.set(true);
        let full = place.as_ref().is_some_and(|p| p.fullscreen);
        Ok(Box::new(Window { goes, lost, focused: false, ctx, from: goes.time.get(), asked: !quiet, to_fill: (quiet || cfg!(windows)) && place.as_ref().is_some_and(|p| p.maximized), place, seen: None, moved: false, gone: false, to_full: quiet && full, hid: None, #[cfg(target_os = "linux")] x11: x11(c) }) as _)
    })), events);
    TROUBLE.lock().unwrap_or_else(PoisonError::into_inner).take();
    let mut window = Guarded { window: Some(window), broke: None };
    let done = events.run_app_on_demand(&mut window);
    if let Some(p) = window.broke { return Err(Over::Broke(p)); }
    done.map_err(|e| Over::Trouble(e.into()))?;
    TROUBLE.lock().unwrap_or_else(PoisonError::into_inner).take().map_or(Ok(()), |why| Err(Over::Trouble(anyhow!(why))))
}

/// `lost` is set when the card can't go on.
fn graphics(by: Draws, lost: &Arc<AtomicBool>) -> WgpuConfiguration {
    let mut setup = WgpuSetupCreateNew::default();
    let usual = setup.device_descriptor.clone();
    // It takes memory in pieces of 8 MB instead of 256.
    setup.device_descriptor = Arc::new(move |a| wgpu::DeviceDescriptor { memory_hints: wgpu::MemoryHints::MemoryUsage, ..usual(a) });
    if by == Draws::Processor {
        setup.native_adapter_selector = Some(Arc::new(|all, surface| {
            all.iter().find(|a| a.get_info().device_type == wgpu::DeviceType::Cpu && surface.is_none_or(|s| a.is_surface_supported(s))).cloned().ok_or_else(|| "there is no graphics card that works, and nothing that draws without one".into())
        }));
    }
    let lost = lost.clone();
    let on_surface_error = Arc::new(move |e| {
        // Minimized, on Windows: nothing to draw.
        if e == wgpu::SurfaceError::Outdated { return SurfaceErrorAction::SkipFrame; }
        tracing::warn!("a frame wasn't drawn: {e}");
        if matches!(e, wgpu::SurfaceError::OutOfMemory | wgpu::SurfaceError::Other) { lost.store(true, Ordering::Relaxed); }
        // What it had to show may be a question.
        loaf_window::wake();
        if e == wgpu::SurfaceError::Lost { SurfaceErrorAction::RecreateSurface } else { SurfaceErrorAction::SkipFrame }
    });
    WgpuConfiguration { wgpu_setup: setup.into(), on_surface_error, ..Default::default() }
}

/// To the file and to a console, if there is one. A window without a log is better than none.
fn log(folder: &std::path::Path) {
    let level = tracing_subscriber::EnvFilter::try_from_env("LOAF_LOG").unwrap_or_else(|_| "warn".into());
    let (to, none) = match std::fs::create_dir_all(folder).and_then(|()| log_file::LogFile::open(folder.join("window.log"))) {
        Ok(file) => (BoxMakeWriter::new(Mutex::new(file).and(std::io::stderr)), None),
        Err(e) => (BoxMakeWriter::new(std::io::stderr), Some(e)),
    };
    let lines = tracing_subscriber::fmt::layer().with_ansi(false).with_writer(to).with_filter(level);
    tracing_subscriber::registry().with(lines).with(Trouble.with_filter(LevelFilter::ERROR)).init();
    if let Some(e) = none { tracing::warn!("no log file: {e}"); }
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| { tracing::error!("{p}"); usual(p); }));
}

/// Why eframe ended the window. It tells that only the log, when it doesn't have the loop of events for itself.
static TROUBLE: Mutex<Option<String>> = Mutex::new(None);
struct Trouble;
impl<S: tracing::Subscriber> Layer<S> for Trouble {
    fn on_event(&self, e: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        #[derive(Default)]
        struct Said { by: String, what: String }
        impl tracing::field::Visit for Said {
            fn record_str(&mut self, f: &tracing::field::Field, v: &str) { if f.name() == "log.target" { self.by = v.into(); } }
            fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) { if f.name() == "message" { self.what = format!("{v:?}"); } }
        }
        let mut said = Said::default();
        e.record(&mut said);
        if said.by == "eframe::native::run" { *TROUBLE.lock().unwrap_or_else(PoisonError::into_inner) = Some(said.what.trim_start_matches("Exiting because of error: ").into()); }
    }
}

/// Windows brings a window that is made this big to the front, also a hidden one. One nobody asked for gets big when the user goes to it.
fn small(b: egui::ViewportBuilder) -> egui::ViewportBuilder { b.with_maximized(false).with_fullscreen(false) }

/// Under this name eframe keeps where the window stood, written as [`Place`]. It reads it before there is a window.
const PLACE: &str = "window";
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Place { inner_position_pixels: Option<egui::Pos2>, outer_position_pixels: Option<egui::Pos2>, fullscreen: bool, maximized: bool, inner_size_points: Option<egui::Vec2>, /** Our own, only on Windows: see `loaf_window::place`. */ pixels: Option<[i32; 4]> }

impl Place {
    /// How the window stands in this frame, as eframe itself would write it. `None`: it is minimized.
    fn seen(ctx: &egui::Context) -> Option<Self> {
        let (scale, size) = (ctx.pixels_per_point(), ctx.input(|i| i.viewport_rect().size()));
        ctx.input(|i| {
            let v = i.viewport();
            let at = |r: Option<egui::Rect>| r.map(|r| (r.min * scale).round());
            (v.minimized != Some(true)).then(|| Self { inner_position_pixels: at(v.inner_rect), outer_position_pixels: at(v.outer_rect), fullscreen: v.fullscreen == Some(true), maximized: v.maximized == Some(true), inner_size_points: Some(size), pixels: None })
        })
    }
    /// What is worth keeping of how the window stands. `zoom`: of the text; eframe measures with it, but makes the next window before it is known.
    fn keep(self, before: Option<&Self>, zoom: f32) -> Self {
        // Minimized on Windows: it has no size, and stands far outside of every screen.
        let Some(size) = self.inner_size_points.filter(|s| s.x > 0.0 && s.y > 0.0) else { return before.cloned().unwrap_or_default() };
        if !self.maximized && !self.fullscreen { return Self { inner_size_points: Some(size * zoom), ..self }; }
        // One that fills the screen goes back to the size it had. Its frame lies a bit outside, on the screen beside it, where it would come back.
        let usual = before.and_then(|b| b.inner_size_points).unwrap_or(size * zoom);
        // Not on a Mac: there it has no such frame, and would come back lower by its title.
        let inner = self.inner_position_pixels.filter(|_| !cfg!(target_os = "macos"));
        Self { inner_size_points: Some(usual), outer_position_pixels: inner.or(self.outer_position_pixels), ..self }
    }
}

/// `place`: as it was kept last. `seen`: where the window stood in the last frame, and `moved`: that isn't kept yet. `to_fill`: it filled the
/// screen, and does so again when the user opens it. `from`: its clock begins here. `asked`: the user started it.
/// On Windows it always fills the screen only now: one that is made so doesn't always keep the place to go back to.
struct Window<'a> { goes: &'a Goes, lost: Arc<AtomicBool>, from: f64, asked: bool, focused: bool, ctx: egui::Context, place: Option<Place>, seen: Option<Seen>, moved: bool, to_fill: bool, /** The same for one without its title bar, on Mac and Linux. */ to_full: bool, /** The card is lost, and it closes itself. */ gone: bool, /** On Linux: how it stood just before it was hidden. */ hid: Option<Place>, /** Its number there. */ #[cfg(target_os = "linux")] x11: Option<u32> }
/// On Wayland no window knows where it is.
type Seen = (Option<egui::Rect>, egui::Vec2, Option<bool>);

/// So long after it was moved the place is kept.
const SETTLES: Duration = Duration::from_secs(2);

#[cfg(target_os = "linux")]
fn x11(c: &eframe::CreationContext<'_>) -> Option<u32> {
    use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    match c.window_handle().ok()?.as_raw() { RawWindowHandle::Xlib(w) => u32::try_from(w.window).ok(), RawWindowHandle::Xcb(w) => Some(w.window.get()), _ => None }
}

impl Window<'_> {
    /// `known`: what `winit` says.
    fn full(&self, known: bool) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(full) = self.x11.and_then(loaf_window::full_screen) { return full; }
        known
    }
    /// Taken before it is hidden: on Linux one that is hidden no longer knows that it filled the screen, nor always where it stood.
    fn stands(&self, ctx: &egui::Context) -> Option<Place> {
        if !cfg!(target_os = "linux") { return None; }
        Some(Place::seen(ctx).map_or_else(|| self.place.clone().unwrap_or_default(), |p| Place { fullscreen: self.full(p.fullscreen), ..p }.keep(self.place.as_ref(), ctx.zoom_factor())))
    }
    fn show(&mut self, ctx: &egui::Context) {
        ctx.input(|i| { self.goes.focused.set(i.focused); self.goes.time.set(i.time); });
        // The user may have changed it in the system's settings.
        if std::mem::replace(&mut self.focused, ctx.input(|i| i.focused)) != self.focused && self.focused { loaf_look::follow_system(ctx); }
        let wanted = (self.focused || self.asked) && self.hid.is_none();
        if wanted && std::mem::take(&mut self.to_fill) { ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true)); }
        if wanted && std::mem::take(&mut self.to_full) { ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true)); }
        // One that is minimized has no place.
        let seen = ctx.input(|i| { let v = i.viewport(); (v.minimized != Some(true)).then(|| (v.outer_rect, i.viewport_rect().size(), v.maximized)) });
        if seen.is_some() && std::mem::replace(&mut self.seen, seen) != seen { self.moved = true; }
        // Each time: a frame in between forgets the wish of the one before.
        if self.moved { ctx.request_repaint_after(SETTLES + Duration::from_millis(100)); }
        let mut app = self.goes.app.borrow_mut();
        let Some(app) = &mut *app else { return };
        let Engine::Real(view) = &app.engine else { return };
        let known = view.known();
        app.frame(ctx, &known, SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64));
        // What was asked of the window in this frame happens only after it.
        if app.hidden() || loaf_window::leaves() { self.hid = self.hid.take().or_else(|| self.stands(ctx)); }
        else if let Some(p) = self.hid.take() { (self.to_fill, self.to_full) = (self.to_fill || p.maximized, self.to_full || p.fullscreen); ctx.request_repaint(); }
    }
}

impl eframe::App for Window<'_> {
    fn raw_input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) { input.time = input.time.map(|t| t + self.from); }
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let goes = self.goes;
        #[cfg(debug_assertions)]
        lose_for_a_test(frame);
        let _ = frame;
        // Nothing is drawn any more: that would panic. But the user can close it just now, and then it must not come back.
        if self.lost.load(Ordering::Relaxed) {
            let closes = ctx.input(|i| i.viewport().events.iter().filter(|e| **e == egui::ViewportEvent::Close).count());
            if closes <= usize::from(self.gone) {
                self.gone = true;
                self.hid = self.hid.take().or_else(|| self.stands(ctx));
                // Its end can take seconds, in which nobody should click on it.
                if closes == 0 { ctx.send_viewport_cmd(egui::ViewportCommand::Close); } else { loaf_window::vanish(ctx); }
                return ctx.request_repaint();
            }
        }
        goes.hear_the_old();
        goes.ours(|| self.show(ctx));
    }
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        // Also when the card is lost: eframe wrote its own over what was kept.
        self.moved = false;
        let Some(now) = eframe::get_value::<Place>(storage, PLACE) else { return };
        let mut place = self.hid.clone().unwrap_or_else(|| Place { fullscreen: self.full(now.fullscreen), ..now }.keep(self.place.as_ref(), self.ctx.zoom_factor()));
        place.maximized |= self.to_fill;
        place.fullscreen |= self.to_full;
        #[cfg(windows)]
        // One that will fill the screen only later stands where it stood before that.
        { place.pixels = loaf_window::place::of().or(self.place.as_ref().and_then(|p| p.pixels)); }
        eframe::set_value(storage, PLACE, &place);
        self.place = Some(place);
    }
    /// Only when there is something new. When it ends, it is saved anyway.
    fn auto_save_interval(&self) -> Duration { if self.moved { SETTLES } else { Duration::MAX } }
    /// What is open is kept by the engine.
    fn persist_egui_memory(&self) -> bool { false }
    fn on_exit(&mut self) {
        if self.lost.load(Ordering::Relaxed) && !loaf_window::leaves() { return; }
        self.goes.ours(|| self.goes.end());
        self.goes.ended.set(true);
    }
}

/// When the file `LOAF_LOSE_CARD` names is there. With `seen` in it the window is told, as mostly; else it finds out while it draws.
/// With `removed` Windows takes the card from it, as when its driver starts again.
#[cfg(debug_assertions)]
fn lose_for_a_test(frame: &eframe::Frame) {
    let Some(file) = var("LOAF_LOSE_CARD") else { return };
    let (Ok(how), Some(r)) = (std::fs::read_to_string(&file), frame.wgpu_render_state()) else { return };
    if std::fs::remove_file(&file).is_err() { return; }
    #[cfg(windows)]
    if how == "removed" {
        use windows::{Win32::Graphics::Direct3D12::ID3D12Device5, core::Interface as _};
        // SAFETY: as when the driver starts again, only for the device of this window. It stays its own.
        unsafe { r.device.as_hal::<wgpu::hal::api::Dx12>().expect("not drawn with Direct3D").raw_device().cast::<ID3D12Device5>().expect("too old a Windows").RemoveDevice(); }
        return;
    }
    r.device.destroy();
    if how == "seen" { r.device.poll(wgpu::PollType::wait_indefinitely()).ok(); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2};
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn a_card_that_is_lost_is_tried_once_more_and_then_the_processor_draws() {
        let (short, long) = (Some(Duration::from_secs(5)), Some(HOLDS));
        assert_eq!(next(Draws::Card, short, false), Some(Draws::Card));
        assert_eq!(next(Draws::Card, short, true), Some(Draws::Processor));
        assert_eq!(next(Draws::Card, None, false), Some(Draws::Processor), "it never worked");
        assert_eq!((next(Draws::Processor, short, true), next(Draws::Processor, None, true)), (None, None));
        assert_eq!((next(Draws::Card, long, true), next(Draws::Processor, long, true)), (Some(Draws::Card), Some(Draws::Card)));
    }

    #[test]
    fn work_that_began_in_a_lost_window_wakes_the_next() {
        let (old, woken) = (egui::Context::default(), Arc::new(AtomicUsize::new(0)));
        // As the lost one was left: it wanted a frame that never came.
        old.request_repaint();
        pass_on(&old, { let w = woken.clone(); move || { w.fetch_add(1, Ordering::Relaxed); } });
        heard(&old);
        for _ in 0..3 {
            assert!(!old.has_requested_repaint());
            let before = woken.load(Ordering::Relaxed);
            old.request_repaint();
            assert!(woken.load(Ordering::Relaxed) > before);
            heard(&old);
        }
    }

    #[test]
    fn a_place_is_kept_as_the_window_had_it_last() {
        let at = |x: f32, w: f32| Place { outer_position_pixels: Some(pos2(x, 50.0)), inner_size_points: Some(vec2(w, 600.0)), ..Place::default() };
        // With large text it counts in larger points.
        let kept = at(100.0, 1000.0).keep(None, 1.2);
        assert_eq!(kept.inner_size_points, Some(vec2(1200.0, 720.0)));
        assert_eq!(at(-32000.0, 0.0).keep(Some(&kept), 1.2), kept, "minimized");
        assert_eq!(at(-32000.0, 0.0).keep(None, 1.0), Place::default());
        let full = Place { maximized: true, inner_position_pixels: Some(pos2(0.0, 23.0)), ..at(-8.0, 2560.0) }.keep(Some(&kept), 1.2);
        assert_eq!((full.maximized, full.outer_position_pixels, full.inner_size_points), (true, Some(if cfg!(target_os = "macos") { pos2(-8.0, 50.0) } else { pos2(0.0, 23.0) }), kept.inner_size_points), "not on the screen beside it");
    }
}
