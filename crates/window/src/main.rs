//! The window: `loaf-window`. It takes `LOAF_DATA`, `LOAF_PIPE` and `LOAF_ENGINE` as the engine does, `LOAF_TRAY=off` for no icon in the tray, and logs to `window.log` in the data folder.
//! `--shot <file> --scene <name>`: a picture of it as a PNG with made-up chats, without opening one.

// No console beside it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// The same log as the engine has, under another name.
#[path = "../../engine/src/log_file.rs"]
mod log_file;

use anyhow::{Context as _, Result, anyhow};
use clap::Parser;
use loaf_view::{Options, View};
use loaf_window::{App, Engine, SCREEN, scene, shot::{self, Shot}};
use serde::{Deserialize, Serialize};
use std::{env, path::PathBuf, process::ExitCode, sync::Mutex, time::{Duration, SystemTime, UNIX_EPOCH}};
use tracing_subscriber::fmt::writer::MakeWriterExt;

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
    let says = cli.shot.is_none() && !cli.at_login;
    let Err(e) = run(cli) else { return ExitCode::SUCCESS };
    eprintln!("{e:#}");
    // The box can stay for long, and the user may start it again meanwhile.
    loaf_window::give_up();
    // The program has no console that shows it.
    if says { rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("Loafinity").set_description(format!("Loafinity can't start: {e:#}\n\nYour chats go on.")).show(); }
    ExitCode::FAILURE
}

fn run(cli: Cli) -> Result<()> {
    let Some(file) = cli.shot else { return window(cli.at_login).inspect_err(|e| tracing::error!("the window can't start: {e:#}")) };
    let (mut app, known) = scene::open(&cli.scene).context("there is no such scene")?;
    let ctx = egui::Context::default();
    loaf_look::apply(&ctx);
    shot::save(&Shot { width: cli.width, height: cli.height, scale: cli.scale, ..Shot::default() }, &ctx, &file, |ctx| app.frame(ctx, &known, scene::NOW))
}

fn var(name: &str) -> Option<std::ffi::OsString> { env::var_os(name).filter(|v| !v.is_empty()) }

fn window(at_login: bool) -> Result<()> {
    let folder = std::path::absolute(match var("LOAF_DATA") { Some(d) => d.into(), None => dirs::data_local_dir().context("the system names no folder for the data of apps")?.join("Loafinity") })?;
    log(&folder);
    let pipe = var("LOAF_PIPE").and_then(|p| p.into_string().ok()).unwrap_or_else(loaf_view::default_pipe);
    if !loaf_window::begin(at_login, &folder, &pipe)? { return Ok(()); }
    let options = eframe::NativeOptions { persistence_path: Some(folder.join("window.ron")), window_builder: at_login.then_some(Box::new(quiet) as _), viewport: egui::ViewportBuilder::default().with_title("Loafinity").with_app_id("loafinity").with_inner_size([1280.0, 800.0]).with_min_inner_size([640.0, 400.0]).with_active(!at_login), ..Default::default() };
    eframe::run_native("Loafinity", options, Box::new(|c| {
        let ctx = c.egui_ctx.clone();
        loaf_look::apply(&ctx);
        let options = Options { pipe, screen: SCREEN.into(), engine: Some(loaf_view::Engine::beside()?) };
        let view = View::start(options, move || ctx.request_repaint())?;
        let place: Option<Place> = c.storage.and_then(|s| eframe::get_value(s, PLACE));
        Ok(Box::new(Window { app: Some(App::new(Engine::Real(view))), focused: false, ctx: c.egui_ctx.clone(), to_fill: at_login && place.as_ref().is_some_and(|p| p.maximized), place, seen: None, moved: false }))
    })).map_err(|e| anyhow!("no window: {e}"))
}

/// To the file and to a console, if there is one. A window without a log is better than none.
fn log(folder: &std::path::Path) {
    let level = tracing_subscriber::EnvFilter::try_from_env("LOAF_LOG").unwrap_or_else(|_| "warn".into());
    let to = tracing_subscriber::fmt().with_env_filter(level).with_ansi(false);
    match std::fs::create_dir_all(folder).and_then(|()| log_file::LogFile::open(folder.join("window.log"))) {
        Ok(file) => to.with_writer(Mutex::new(file).and(std::io::stderr)).init(),
        Err(e) => { to.with_writer(std::io::stderr).init(); tracing::warn!("no log file: {e}"); }
    }
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| { tracing::error!("{p}"); usual(p); }));
}

/// Windows brings a window that is made this big to the front, also a hidden one. At login it gets big when the user opens it.
fn quiet(b: egui::ViewportBuilder) -> egui::ViewportBuilder { b.with_maximized(false).with_fullscreen(false) }

/// Under this name eframe keeps where the window stood, written as [`Place`]. It reads it before there is a window.
const PLACE: &str = "window";
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Place { inner_position_pixels: Option<egui::Pos2>, outer_position_pixels: Option<egui::Pos2>, fullscreen: bool, maximized: bool, inner_size_points: Option<egui::Vec2> }

impl Place {
    /// What is worth keeping of how the window stands. `zoom`: of the text; eframe measures with it, but makes the next window before it is known.
    fn keep(self, before: Option<&Self>, zoom: f32) -> Self {
        // Minimized on Windows: it has no size, and stands far outside of every screen.
        let Some(size) = self.inner_size_points.filter(|s| s.x > 0.0 && s.y > 0.0) else { return before.cloned().unwrap_or_default() };
        if !self.maximized && !self.fullscreen { return Self { inner_size_points: Some(size * zoom), ..self }; }
        // One that fills the screen goes back to the size it had. Its frame lies a bit outside, on the screen beside it, where it would come back.
        let usual = before.and_then(|b| b.inner_size_points).unwrap_or(size * zoom);
        Self { inner_size_points: Some(usual), outer_position_pixels: self.inner_position_pixels.or(self.outer_position_pixels), ..self }
    }
}

/// `place`: as it was kept last. `seen`: where the window stood in the last frame, and `moved`: that isn't kept yet. `to_fill`: it filled the
/// screen, and does so again when the user opens it.
struct Window { app: Option<App>, focused: bool, ctx: egui::Context, place: Option<Place>, seen: Option<Seen>, moved: bool, to_fill: bool }
/// On Wayland no window knows where it is.
type Seen = (Option<egui::Rect>, egui::Vec2, Option<bool>);

/// So long after it was moved the place is kept.
const SETTLES: Duration = Duration::from_secs(2);

impl eframe::App for Window {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        // The user may have changed it in the system's settings.
        if std::mem::replace(&mut self.focused, ctx.input(|i| i.focused)) != self.focused && self.focused { loaf_look::follow_system(ctx); }
        if self.focused && std::mem::take(&mut self.to_fill) { ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true)); }
        // One that is minimized has no place.
        let seen = ctx.input(|i| { let v = i.viewport(); (v.minimized != Some(true)).then(|| (v.outer_rect, i.viewport_rect().size(), v.maximized)) });
        if seen.is_some() && std::mem::replace(&mut self.seen, seen) != seen { self.moved = true; ctx.request_repaint_after(SETTLES + Duration::from_millis(100)); }
        let Some(app) = &mut self.app else { return };
        let Engine::Real(view) = &app.engine else { return };
        let known = view.known();
        app.frame(ctx, &known, SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64));
    }
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.moved = false;
        let Some(now) = eframe::get_value::<Place>(storage, PLACE) else { return };
        let mut place = now.keep(self.place.as_ref(), self.ctx.zoom_factor());
        place.maximized |= self.to_fill;
        eframe::set_value(storage, PLACE, &place);
        self.place = Some(place);
    }
    /// Only when there is something new. When it ends, it is saved anyway.
    fn auto_save_interval(&self) -> Duration { if self.moved { SETTLES } else { Duration::MAX } }
    /// What is open is kept by the engine.
    fn persist_egui_memory(&self) -> bool { false }
    fn on_exit(&mut self) { if let Some(app) = self.app.take() { app.end(); } }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2};

    #[test]
    fn a_place_is_kept_as_the_window_had_it_last() {
        let at = |x: f32, w: f32| Place { outer_position_pixels: Some(pos2(x, 50.0)), inner_size_points: Some(vec2(w, 600.0)), ..Place::default() };
        // With large text it counts in larger points.
        let kept = at(100.0, 1000.0).keep(None, 1.2);
        assert_eq!(kept.inner_size_points, Some(vec2(1200.0, 720.0)));
        assert_eq!(at(-32000.0, 0.0).keep(Some(&kept), 1.2), kept, "minimized");
        assert_eq!(at(-32000.0, 0.0).keep(None, 1.0), Place::default());
        let full = Place { maximized: true, inner_position_pixels: Some(pos2(0.0, 23.0)), ..at(-8.0, 2560.0) }.keep(Some(&kept), 1.2);
        assert_eq!((full.maximized, full.outer_position_pixels, full.inner_size_points), (true, Some(pos2(0.0, 23.0)), kept.inner_size_points), "not on the screen beside it");
    }
}
