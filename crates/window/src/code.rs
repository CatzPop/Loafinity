//! The tabs Code (which files changed, and how) and Console (which commands ran, and what they said).
//! Only a beginning: board step 3.9 builds it.

use crate::here::*;
use egui::Ui;
use loaf_look::*;
use loaf_core::command::ChatLine;
/// What it keeps between two frames.
#[derive(Default)]
pub struct State {}

impl State {
    pub fn show(&mut self, ui: &mut Ui, here: &mut Here, line: &ChatLine, tab: Tab) {
        let _ = (here, line);
        ui.add_space(EDGES);
        column(ui, |ui| ui.label(side(tab.word())));
    }
}
