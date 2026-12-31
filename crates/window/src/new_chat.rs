//! The page for a new chat, and the first start (Here::first).
//! Only a beginning: board step 3.10 builds it.

use crate::here::*;
use egui::Ui;
use loaf_look::*;

/// What it keeps between two frames.
#[derive(Default)]
pub struct State {}

impl State {
    pub fn show(&mut self, ui: &mut Ui, here: &mut Here) {
        ui.add_space(EDGES);
        column(ui, |ui| ui.label(title(if here.first { "Pick a folder to work in" } else { "New chat" })));
    }
}
