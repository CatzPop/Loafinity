//! `loaf-window --shot <file>`: a picture of the window as a PNG, without opening one.

use anyhow::{Result, bail};
use clap::Parser;
use loaf_window::shot::{self, Shot};
use std::{path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(name = "loaf-window", version, about = "The window of Loafinity")]
struct Cli {
    /// Save a picture of the window as a PNG and end, without opening a window
    #[arg(long, value_name = "FILE")]
    shot: Option<PathBuf>,
    /// Width of the picture in points
    #[arg(long, default_value_t = Shot::default().width, requires = "shot")]
    width: u32,
    /// Height of the picture in points
    #[arg(long, default_value_t = Shot::default().height, requires = "shot")]
    height: u32,
    /// Pixels for each point: 2 for a sharp screen
    #[arg(long, default_value_t = Shot::default().scale, requires = "shot")]
    scale: f32,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => { eprintln!("{e:#}"); ExitCode::FAILURE }
    }
}

fn run(cli: Cli) -> Result<()> {
    let Some(file) = cli.shot else { bail!("there is no window yet, only pictures of it: --shot <file>") };
    shot::save(&Shot { width: cli.width, height: cli.height, scale: cli.scale, ..Shot::default() }, &egui::Context::default(), &file, loaf_window::frame)
}
