//! The box under a chat.
//! Only a beginning: board step 3.8 builds it.

use crate::here::*;
use egui::Ui;
use loaf_look::*;
use loaf_core::command::ChatLine;
/// What it keeps between two frames.
#[derive(Default)]
pub struct State {}

impl State {
    pub fn show(&mut self, ui: &mut Ui, here: &mut Here, line: &ChatLine) {
        let _ = here;
        column(ui, |ui| Input { id: egui::Id::new(("message", line.id)), hint: "Write a message", lines: 1, enter_ends: true }.show(ui, &mut String::new()));
        ui.add_space(18.0);
    }
}
