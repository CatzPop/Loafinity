//! Every part in every state on one page: `cargo run -p loaf-look --example gallery -- --shot <file>`. The names and texts are made up.

use anyhow::{Result, anyhow, bail};
use clap::Parser;
use loaf_look::TextSize;
use loaf_window::shot::{self, Shot};
use std::path::PathBuf;
// Only the tests need it.
use egui_kittest as _;
// Only `loaf-look` itself needs these.
use fontdb as _;
#[cfg(windows)]
use windows_sys as _;

mod page;

#[derive(Parser)]
#[command(name = "gallery", about = "Every part of the window in every state, on one page")]
struct Cli {
    /// Save the page as a PNG
    #[arg(long, value_name = "FILE")]
    shot: Option<PathBuf>,
    /// The moment of the picture in seconds, for everything that moves
    #[arg(long, default_value_t = 0.3)]
    time: f64,
    /// Pixels for each point
    #[arg(long, default_value_t = 1.0)]
    scale: f32,
    /// small, normal or large
    #[arg(long, default_value = "normal")]
    text: String,
    /// As when the system asks for less movement
    #[arg(long)]
    less_movement: bool,
    /// Open it in a window, on top of what you are doing
    #[arg(long, conflicts_with = "shot")]
    window: bool,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let size = TextSize::ALL.into_iter().find(|t| t.name().eq_ignore_ascii_case(&cli.text)).ok_or_else(|| anyhow!("--text is small, normal or large"))?;
    let set_up = |ctx: &egui::Context| {
        loaf_look::apply(ctx);
        loaf_look::set_less_movement(ctx, cli.less_movement);
        size.set(ctx);
    };
    if let Some(file) = &cli.shot {
        let ctx = egui::Context::default();
        set_up(&ctx);
        let [width, height] = page::SIZE.map(|n| (n * size.factor()).ceil() as u32);
        let mut state = page::State::default();
        return shot::save(&Shot { width, height, scale: cli.scale, time: cli.time }, &ctx, file, |ctx| page::draw(ctx, &mut state));
    }
    if !cli.window { bail!("--shot <file> for a picture, or --window to click in it"); }
    let mut state = page::State::default();
    set_up_window(set_up, move |ctx| page::draw(ctx, &mut state))
}

fn set_up_window(set_up: impl FnOnce(&egui::Context), draw: impl FnMut(&egui::Context)) -> Result<()> {
    struct App<F>(F);
    impl<F: FnMut(&egui::Context)> eframe::App for App<F> {
        fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) { (self.0)(ctx) }
    }
    let options = eframe::NativeOptions { viewport: egui::ViewportBuilder::default().with_inner_size([page::SIZE[0] + 10.0, 900.0]), ..Default::default() };
    eframe::run_native("Gallery", options, Box::new(|c| { set_up(&c.egui_ctx); Ok(Box::new(App(draw))) })).map_err(|e| anyhow!("no window: {e}"))
}
