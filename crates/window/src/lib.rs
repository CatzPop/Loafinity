//! The window. It only draws what `loaf-view` knows, with the parts of `loaf-look`.

pub mod shot;

// For the screens to come. Without this cargo calls them unused; a line goes when its library is used, or turns out not to be needed.
use auto_launch as _;
use eframe as _;
use jiff as _;
#[cfg(target_os = "linux")]
use ksni as _;
use loaf_view as _;
use pulldown_cmark as _;
use rfd as _;
use rodio as _;
use tracing_subscriber as _;
#[cfg(any(windows, target_os = "macos"))]
use tray_icon as _;

/// One frame. Only a beginning: the screens come in here.
pub fn frame(ctx: &egui::Context) {
    egui::CentralPanel::default().frame(egui::Frame::new().fill(loaf_look::BACK).inner_margin(24.0)).show(ctx, |ui| {
        ui.label(egui::RichText::new("Loafinity").color(loaf_look::TEXT).size(22.0));
    });
}
