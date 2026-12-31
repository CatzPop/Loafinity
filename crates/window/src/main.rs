//! The window: `loaf-window`. `--shot <file> --scene <name>`: a picture of it as a PNG with made-up chats, without opening one.

// No console beside it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::{Context as _, Result, anyhow};
use clap::Parser;
use loaf_view::{Options, View};
use loaf_window::{App, Engine, SCREEN, scene, shot::{self, Shot}};
use std::{path::PathBuf, process::ExitCode, time::{SystemTime, UNIX_EPOCH}};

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
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => { eprintln!("{e:#}"); ExitCode::FAILURE }
    }
}

fn run(cli: Cli) -> Result<()> {
    let Some(file) = cli.shot else { return window(cli.at_login) };
    let (mut app, known) = scene::open(&cli.scene).context("there is no such scene")?;
    let ctx = egui::Context::default();
    loaf_look::apply(&ctx);
    shot::save(&Shot { width: cli.width, height: cli.height, scale: cli.scale, ..Shot::default() }, &ctx, &file, |ctx| app.frame(ctx, &known, scene::NOW))
}

fn window(at_login: bool) -> Result<()> {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_env("LOAF_LOG").unwrap_or_else(|_| "warn".into())).with_writer(std::io::stderr).init();
    if !loaf_window::begin(at_login)? { return Ok(()); }
    let options = eframe::NativeOptions { viewport: egui::ViewportBuilder::default().with_title("Loafinity").with_app_id("loafinity").with_inner_size([1280.0, 800.0]).with_min_inner_size([640.0, 400.0]).with_active(!at_login), ..Default::default() };
    eframe::run_native("Loafinity", options, Box::new(|c| {
        let ctx = c.egui_ctx.clone();
        loaf_look::apply(&ctx);
        let options = Options { pipe: loaf_view::default_pipe(), screen: SCREEN.into(), engine: Some(loaf_view::Engine::beside()?) };
        let view = View::start(options, move || ctx.request_repaint())?;
        Ok(Box::new(Window { app: Some(App::new(Engine::Real(view))), focused: false }))
    })).map_err(|e| anyhow!("no window: {e}"))
}

struct Window { app: Option<App>, focused: bool }

impl eframe::App for Window {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        // The user may have changed it in the system's settings.
        if std::mem::replace(&mut self.focused, ctx.input(|i| i.focused)) != self.focused && self.focused { loaf_look::follow_system(ctx); }
        let Some(app) = &mut self.app else { return };
        let Engine::Real(view) = &app.engine else { return };
        let known = view.known();
        app.frame(ctx, &known, SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64));
    }
    fn on_exit(&mut self) { if let Some(app) = self.app.take() { app.end(); } }
}
