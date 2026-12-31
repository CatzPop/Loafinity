//! The settings, with the table of shortcuts (keys::ALL).
//! Only a beginning: board step 3.11 builds it.

use crate::here::*;
use egui::Ui;
use loaf_look::*;

/// What it keeps between two frames.
#[derive(Default)]
pub struct State {}

impl State {
    pub fn show(&mut self, ui: &mut Ui, here: &mut Here) {
        let _ = here;
        ui.add_space(EDGES);
        column(ui, |ui| ui.label(title("Settings")));
    }
}
